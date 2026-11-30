use std::io::{BufReader, BufWriter, Read, Write};
use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use rusqlite::{
    params, Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior,
};
use tokio::sync::Semaphore;

use super::storage::{clear_snapshot_rows, load_snapshot_by_id, storage_error};
use super::types::{
    StructuralGraphError, StructuralGraphSnapshot, STRUCTURAL_GRAPH_SCHEMA_VERSION,
};

const ENCODING: &str = "zlib-json-v1";
const MAX_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
const CODEC_BUFFER_BYTES: usize = 64 * 1024;
const ARCHIVE_BATCH_SIZE: u32 = 8;
static ARCHIVE_WORKER: Semaphore = Semaphore::const_new(1);

struct BoundedEncoder {
    encoder: ZlibEncoder<Vec<u8>>,
    bytes_written: usize,
    capacity_exceeded: bool,
}

impl Write for BoundedEncoder {
    fn write(&mut self, input: &[u8]) -> std::io::Result<usize> {
        if input.len() > MAX_UNCOMPRESSED_BYTES - self.bytes_written {
            self.capacity_exceeded = true;
            return Err(std::io::Error::other(
                "structural graph archive exceeds its size limit",
            ));
        }
        let written = self.encoder.write(input)?;
        self.bytes_written += written;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.encoder.flush()
    }
}

pub(super) fn schedule_archive(connection: &Connection, repo_path: &str) {
    let Some(database_path) = connection.path().filter(|path| !path.is_empty()) else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let Ok(permit) = ARCHIVE_WORKER.try_acquire() else {
        return;
    };
    let database_path = database_path.to_owned();
    let repo_path = repo_path.to_owned();
    runtime.spawn_blocking(move || {
        let _permit = permit;
        if let Err(error) = archive_in_background(&database_path, &repo_path) {
            log::warn!("Structural graph archiving deferred: {error}");
        }
    });
}

fn archive_in_background(database_path: &str, repo_path: &str) -> Result<(), StructuralGraphError> {
    let connection = Connection::open_with_flags(database_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(storage_error("open structural graph archive connection"))?;
    connection
        .busy_timeout(Duration::from_millis(500))
        .map_err(storage_error("set structural graph archive lock timeout"))?;
    archive_superseded_snapshot(&connection, repo_path)?;
    crate::db::reclaim_free_pages(&connection)
        .map_err(storage_error("reclaim archived structural graph pages"))
}

pub(super) fn archive_superseded_snapshot(
    connection: &Connection,
    repo_path: &str,
) -> Result<(), StructuralGraphError> {
    if let Some(archive) = prepare_superseded_archive(connection, repo_path)? {
        commit_archive(connection, archive)?;
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct ArchiveCandidate {
    id: String,
    repo_path: String,
    created_at: String,
    write_token: Option<Vec<u8>>,
}

pub(super) struct PreparedArchive {
    candidate: ArchiveCandidate,
    payload: Vec<u8>,
    uncompressed_bytes: i64,
    node_count: i64,
    edge_count: i64,
    diagnostic_count: i64,
}

const ELIGIBLE_ARCHIVES: &str =
    "SELECT s.id, s.repo_path, s.created_at, writes.token FROM structural_graph_snapshots s
     LEFT JOIN structural_graph_snapshot_writes writes ON writes.snapshot_id = s.id
     WHERE s.status = 'ready' AND s.repo_path NOT LIKE 'history:%'
       AND s.repo_path NOT LIKE '%::codevetter-history'
       AND EXISTS (
         SELECT 1 FROM structural_graph_snapshots newer
         WHERE newer.repo_path = s.repo_path AND newer.status = 'ready'
           AND (newer.created_at, newer.id) > (s.created_at, s.id)
       )
       AND NOT EXISTS (SELECT 1 FROM history_graph_checkpoints c WHERE c.snapshot_id = s.id)
       AND NOT EXISTS (SELECT 1 FROM history_graph_snapshot_blobs b WHERE b.snapshot_id = s.id)";

fn read_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArchiveCandidate> {
    Ok(ArchiveCandidate {
        id: row.get(0)?,
        repo_path: row.get(1)?,
        created_at: row.get(2)?,
        write_token: row.get(3)?,
    })
}

fn candidate_is_current(
    connection: &Connection,
    candidate: &ArchiveCandidate,
) -> Result<bool, StructuralGraphError> {
    let current = connection
        .query_row(
            &format!("{ELIGIBLE_ARCHIVES} AND s.id = ?1 AND s.repo_path = ?2"),
            params![candidate.id, candidate.repo_path],
            read_candidate,
        )
        .optional()
        .map_err(storage_error("recheck superseded structural graph"))?;
    Ok(current.as_ref() == Some(candidate))
}

#[derive(Debug, Default, serde::Serialize, PartialEq, Eq)]
pub struct StructuralGraphPacking {
    pub archived: usize,
    pub changed: usize,
    pub too_large: usize,
    pub packed_bytes: u64,
    pub next_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn decode_cursor(cursor: &str) -> Result<(String, String), StructuralGraphError> {
    let invalid = || StructuralGraphError::Storage("Invalid graph packing continuation".into());
    if cursor.len() > 4096 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

/// Pack a bounded group of superseded graphs. Every write rechecks its
/// source identity and history links in the same transaction as conversion.
pub fn pack_superseded_snapshots(
    connection: &Connection,
    after: Option<&str>,
) -> Result<StructuralGraphPacking, StructuralGraphError> {
    let (created_at, id) = after.map(decode_cursor).transpose()?.unzip();
    let mut query = connection
        .prepare(&format!(
            "{ELIGIBLE_ARCHIVES} AND (?1 IS NULL OR (s.created_at, s.id) > (?1, ?2))
         ORDER BY s.created_at, s.id LIMIT ?3"
        ))
        .map_err(storage_error("prepare superseded structural graphs"))?;
    let candidates = query
        .query_map(
            params![created_at, id, ARCHIVE_BATCH_SIZE + 1],
            read_candidate,
        )
        .map_err(storage_error("select superseded structural graphs"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage_error("read superseded structural graphs"))?;
    drop(query);
    let more = candidates.len() > ARCHIVE_BATCH_SIZE as usize;
    let mut receipt = StructuralGraphPacking {
        next_after: after.map(str::to_string),
        ..Default::default()
    };
    for candidate in candidates.into_iter().take(ARCHIVE_BATCH_SIZE as usize) {
        let tuple = serde_json::to_vec(&(&candidate.created_at, &candidate.id))
            .map_err(|error| archive_error("encode continuation for", error))?;
        if let Err(error) = pack_candidate(connection, candidate, &mut receipt) {
            receipt.error = Some(error.to_string());
            return Ok(receipt);
        }
        receipt.next_after = Some(URL_SAFE_NO_PAD.encode(tuple));
    }
    if !more {
        receipt.next_after = None;
    }
    Ok(receipt)
}

fn pack_candidate(
    connection: &Connection,
    candidate: ArchiveCandidate,
    receipt: &mut StructuralGraphPacking,
) -> Result<(), StructuralGraphError> {
    match prepare_archive(connection, candidate)? {
        ArchivePreparation::Ready(archive) => {
            let bytes = archive.payload.len() as u64;
            if commit_archive(connection, archive)? {
                receipt.archived += 1;
                receipt.packed_bytes += bytes;
            } else {
                receipt.changed += 1;
            }
        }
        ArchivePreparation::Changed => receipt.changed += 1,
        ArchivePreparation::TooLarge => receipt.too_large += 1,
    }
    Ok(())
}

enum ArchivePreparation {
    Ready(PreparedArchive),
    Changed,
    TooLarge,
}

pub(super) fn prepare_superseded_archive(
    connection: &Connection,
    repo_path: &str,
) -> Result<Option<PreparedArchive>, StructuralGraphError> {
    let candidate = connection.query_row(
        &format!("{ELIGIBLE_ARCHIVES} AND s.repo_path = ?1 ORDER BY s.created_at DESC, s.id DESC LIMIT 1"),
        [repo_path],
        read_candidate,
    )
    .optional()
    .map_err(storage_error("select newest superseded structural graph"))?;
    let Some(candidate) = candidate else {
        return Ok(None);
    };
    match prepare_archive(connection, candidate)? {
        ArchivePreparation::Ready(archive) => Ok(Some(archive)),
        ArchivePreparation::Changed => Ok(None),
        ArchivePreparation::TooLarge => Err(StructuralGraphError::Storage(
            "Structural graph archive exceeds its size limit".into(),
        )),
    }
}

fn prepare_archive(
    connection: &Connection,
    candidate: ArchiveCandidate,
) -> Result<ArchivePreparation, StructuralGraphError> {
    let transaction = connection
        .unchecked_transaction()
        .map_err(storage_error("read structural graph archive source"))?;
    if !candidate_is_current(&transaction, &candidate)? {
        return Ok(ArchivePreparation::Changed);
    }
    let snapshot = load_snapshot_by_id(&transaction, &candidate.repo_path, &candidate.id)?
        .ok_or_else(|| StructuralGraphError::Storage("Superseded graph disappeared".into()))?;
    transaction.commit().map_err(storage_error(
        "finish reading structural graph archive source",
    ))?;
    encode_archive(candidate, &snapshot)
}

pub(super) fn commit_archive(
    connection: &Connection,
    archive: PreparedArchive,
) -> Result<bool, StructuralGraphError> {
    // The write transaction starts after compression, so unrelated WAL writes
    // during preparation never require an upgrade of an obsolete read snapshot.
    let transaction = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)
        .map_err(storage_error("start structural graph archive write"))?;
    let eligible = candidate_is_current(&transaction, &archive.candidate)?;
    if eligible {
        let id = &archive.candidate.id;
        transaction
            .execute(
                "INSERT OR REPLACE INTO structural_graph_packed_snapshots
                   (snapshot_id, encoding, payload, uncompressed_bytes, node_count, edge_count, diagnostic_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, ENCODING, archive.payload, archive.uncompressed_bytes,
                        archive.node_count, archive.edge_count, archive.diagnostic_count],
            )
            .map_err(storage_error("write structural graph archive"))?;
        clear_snapshot_rows(&transaction, id)?;
        transaction
            .execute(
                "UPDATE structural_graph_snapshots SET status = 'archived' WHERE id = ?1",
                [id],
            )
            .map_err(storage_error("mark structural graph archived"))?;
    }
    transaction
        .commit()
        .map_err(storage_error("commit structural graph archive"))?;
    Ok(eligible)
}

fn encode_archive(
    candidate: ArchiveCandidate,
    snapshot: &StructuralGraphSnapshot,
) -> Result<ArchivePreparation, StructuralGraphError> {
    let mut writer = BufWriter::with_capacity(
        CODEC_BUFFER_BYTES,
        BoundedEncoder {
            encoder: ZlibEncoder::new(Vec::new(), Compression::new(4)),
            bytes_written: 0,
            capacity_exceeded: false,
        },
    );
    let encoded = serde_json::to_writer(&mut writer, snapshot);
    if writer.get_ref().capacity_exceeded {
        return Ok(ArchivePreparation::TooLarge);
    }
    encoded.map_err(|error| archive_error("encode", error))?;
    let writer = match writer.into_inner() {
        Ok(writer) => writer,
        Err(error) => {
            let detail = archive_error("flush", &error);
            if error.into_inner().get_ref().capacity_exceeded {
                return Ok(ArchivePreparation::TooLarge);
            }
            return Err(detail);
        }
    };
    let payload = writer
        .encoder
        .finish()
        .map_err(|error| archive_error("compress", error))?;
    Ok(ArchivePreparation::Ready(PreparedArchive {
        candidate,
        payload,
        uncompressed_bytes: writer.bytes_written as i64,
        node_count: snapshot.nodes.len() as i64,
        edge_count: snapshot.edges.len() as i64,
        diagnostic_count: snapshot.diagnostics.len() as i64,
    }))
}

pub(super) fn load_if_archived(
    connection: &Connection,
    snapshot_id: &str,
    repo_path: Option<&str>,
) -> Result<Option<StructuralGraphSnapshot>, StructuralGraphError> {
    // Read-only MCP may open a legacy database before the writable startup migrates it.
    let owner = connection
        .query_row(
            "SELECT repo_path FROM structural_graph_snapshots WHERE id = ?1 AND status = 'archived'",
            [snapshot_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(storage_error("check structural graph archive availability"))?;
    let Some(owner) = owner else { return Ok(None) };
    if repo_path.is_some_and(|repo_path| repo_path != owner) {
        return Ok(None);
    }
    let (encoding, payload, declared_size) = connection
        .query_row(
            "SELECT encoding, payload, uncompressed_bytes FROM structural_graph_packed_snapshots
             WHERE snapshot_id = ?1 AND length(payload) <= ?2",
            params![snapshot_id, (MAX_UNCOMPRESSED_BYTES + 1024 * 1024) as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .map_err(storage_error("read structural graph archive"))?;
    let declared_size = usize::try_from(declared_size)
        .ok()
        .filter(|size| *size <= MAX_UNCOMPRESSED_BYTES)
        .ok_or_else(|| archive_error("decode", "invalid uncompressed size"))?;
    if encoding != ENCODING {
        return Err(archive_error("decode", "unsupported encoding"));
    }
    let mut decoder = BufReader::with_capacity(
        CODEC_BUFFER_BYTES,
        ZlibDecoder::new(payload.as_slice()).take(declared_size as u64 + 1),
    );
    let snapshot: StructuralGraphSnapshot =
        serde_json::from_reader(&mut decoder).map_err(|error| archive_error("decode", error))?;
    if decoder.get_ref().limit() != 1 || snapshot.id != snapshot_id || snapshot.repo_path != owner {
        return Err(archive_error("decode", "size or identity mismatch"));
    }
    if snapshot.schema_version != STRUCTURAL_GRAPH_SCHEMA_VERSION {
        return Err(StructuralGraphError::UnsupportedSchema(
            snapshot.schema_version,
        ));
    }
    Ok(Some(snapshot))
}

pub(super) fn archived_counts(
    connection: &Connection,
    snapshot_id: &str,
) -> Result<(i64, i64, i64), StructuralGraphError> {
    connection
        .query_row(
            "SELECT node_count, edge_count, diagnostic_count
             FROM structural_graph_packed_snapshots WHERE snapshot_id = ?1",
            [snapshot_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(storage_error("read structural graph archive counts"))
}

fn archive_error(action: &str, error: impl std::fmt::Display) -> StructuralGraphError {
    StructuralGraphError::Storage(format!("Cannot {action} structural graph archive: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_size_guard_reports_capacity_without_consuming_the_write() {
        let mut writer = BoundedEncoder {
            encoder: ZlibEncoder::new(Vec::new(), Compression::new(4)),
            bytes_written: MAX_UNCOMPRESSED_BYTES - 1,
            capacity_exceeded: false,
        };
        assert!(writer.write_all(&[1, 2]).is_err());
        assert!(writer.capacity_exceeded);
        assert_eq!(writer.bytes_written, MAX_UNCOMPRESSED_BYTES - 1);
    }
}
