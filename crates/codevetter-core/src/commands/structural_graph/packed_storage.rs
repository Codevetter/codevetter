use std::io::{BufReader, BufWriter, Read, Write};
use std::time::Duration;

use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use tokio::sync::Semaphore;

use super::storage::{clear_snapshot_rows, load_snapshot_by_id, storage_error};
use super::types::{
    StructuralGraphError, StructuralGraphSnapshot, STRUCTURAL_GRAPH_SCHEMA_VERSION,
};

const ENCODING: &str = "zlib-json-v1";
const MAX_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
const CODEC_BUFFER_BYTES: usize = 64 * 1024;
static ARCHIVE_WORKER: Semaphore = Semaphore::const_new(1);

struct BoundedEncoder {
    encoder: ZlibEncoder<Vec<u8>>,
    bytes_written: usize,
}

impl Write for BoundedEncoder {
    fn write(&mut self, input: &[u8]) -> std::io::Result<usize> {
        if input.len() > MAX_UNCOMPRESSED_BYTES - self.bytes_written {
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
    let transaction = connection
        .unchecked_transaction()
        .map_err(storage_error("start structural graph archive"))?;
    let superseded = transaction
        .query_row(
            "SELECT s.id FROM structural_graph_snapshots s
             WHERE s.repo_path = ?1 AND s.status = 'ready'
               AND s.repo_path NOT LIKE 'history:%'
               AND s.repo_path NOT LIKE '%::codevetter-history'
               AND s.id != (
                 SELECT latest.id FROM structural_graph_snapshots latest
                 WHERE latest.repo_path = s.repo_path AND latest.status = 'ready'
                 ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
               )
               AND NOT EXISTS (SELECT 1 FROM history_graph_checkpoints c WHERE c.snapshot_id = s.id)
               AND NOT EXISTS (SELECT 1 FROM history_graph_snapshot_blobs b WHERE b.snapshot_id = s.id)
             ORDER BY s.created_at DESC, s.id DESC LIMIT 1",
            [repo_path],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(storage_error("select superseded structural graph"))?;
    if let Some(id) = superseded {
        let snapshot = load_snapshot_by_id(&transaction, repo_path, &id)?
            .ok_or_else(|| StructuralGraphError::Storage("Superseded graph disappeared".into()))?;
        store_archive(&transaction, &snapshot)?;
        clear_snapshot_rows(&transaction, &id)?;
        transaction
            .execute(
                "UPDATE structural_graph_snapshots SET status = 'archived' WHERE id = ?1",
                [&id],
            )
            .map_err(storage_error("mark structural graph archived"))?;
    }
    transaction
        .commit()
        .map_err(storage_error("commit structural graph archive"))
}

fn store_archive(
    connection: &Connection,
    snapshot: &StructuralGraphSnapshot,
) -> Result<(), StructuralGraphError> {
    let mut writer = BufWriter::with_capacity(
        CODEC_BUFFER_BYTES,
        BoundedEncoder {
            encoder: ZlibEncoder::new(Vec::new(), Compression::new(4)),
            bytes_written: 0,
        },
    );
    serde_json::to_writer(&mut writer, snapshot).map_err(|error| archive_error("encode", error))?;
    let writer = writer
        .into_inner()
        .map_err(|error| archive_error("flush", error.into_error()))?;
    let payload = writer
        .encoder
        .finish()
        .map_err(|error| archive_error("compress", error))?;
    connection
        .execute(
            "INSERT OR REPLACE INTO structural_graph_packed_snapshots
               (snapshot_id, encoding, payload, uncompressed_bytes, node_count, edge_count, diagnostic_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                snapshot.id,
                ENCODING,
                payload,
                writer.bytes_written as i64,
                snapshot.nodes.len() as i64,
                snapshot.edges.len() as i64,
                snapshot.diagnostics.len() as i64,
            ],
        )
        .map_err(storage_error("write structural graph archive"))?;
    Ok(())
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
