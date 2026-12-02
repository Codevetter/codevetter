use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{de::IgnoredAny, Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) const RUN_PREFIX: &str = "trex-preview-";
const RECENT_PREVIEW_LIMIT: u32 = 10;
const MAX_RECEIPT_BYTES: u32 = 8 * 1024 * 1024;
const PREVIEW_COLUMNS: &str =
    "id, source_kind, base_sha, head_sha, preview_identity, verdict, duration_ms, ran_at";
const UNAVAILABLE: &str = "T-Rex preview receipt is unavailable for this repository";

#[derive(Serialize)]
pub(super) struct PreviewSummary {
    run_id: String,
    source_kind: String,
    base_sha: String,
    head_sha: String,
    preview_identity: String,
    verdict: String,
    duration_ms: u64,
    ran_at: String,
}

impl PreviewSummary {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            run_id: row.get(0)?,
            source_kind: row.get(1)?,
            base_sha: row.get(2)?,
            head_sha: row.get(3)?,
            preview_identity: row.get(4)?,
            verdict: row.get(5)?,
            duration_ms: row.get(6)?,
            ran_at: row.get(7)?,
        })
    }

    fn into_safe_summary(mut self) -> Option<Self> {
        if !is_preview_id(&self.run_id)
            || !matches!(self.source_kind.as_str(), "range" | "pull_request")
            || !matches!(
                self.preview_identity.as_str(),
                "verified" | "claimed" | "mismatched"
            )
            || !matches!(
                self.verdict.as_str(),
                "passed_with_limits" | "failed" | "no_confidence"
            )
            || [&self.base_sha, &self.head_sha].iter().any(|sha| {
                !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
        {
            return None;
        }
        self.ran_at = crate::timeutil::normalize_rfc3339_utc(&self.ran_at)?;
        Some(self)
    }
}

#[derive(Deserialize)]
struct PreviewEvidence {
    schema_version: u32,
    run_id: String,
    repo_path: String,
    routes: Vec<IgnoredAny>,
    journeys: Vec<JourneyOutcome>,
    limitations: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct JourneyOutcome {
    pass: bool,
}

fn is_preview_id(run_id: &str) -> bool {
    run_id.strip_prefix(RUN_PREFIX).is_some_and(|uuid| {
        Uuid::try_parse(uuid).is_ok_and(|id| id.hyphenated().to_string() == uuid)
    })
}

pub(super) fn recent_previews(
    connection: &Connection,
    repo_path: &str,
) -> Result<Vec<PreviewSummary>, String> {
    let mut statement = connection
        .prepare(&format!(
            "SELECT {PREVIEW_COLUMNS} FROM trex_preview_runs
             WHERE repo_path = ?1 ORDER BY ran_at DESC, id DESC LIMIT ?2"
        ))
        .map_err(|_| "Saved T-Rex previews are unavailable".to_string())?;
    let rows = statement
        .query_map(
            params![repo_path, RECENT_PREVIEW_LIMIT],
            PreviewSummary::read,
        )
        .map_err(|_| "Saved T-Rex previews are unavailable".to_string())?;
    let rows = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|_| "Saved T-Rex previews are unavailable".to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(PreviewSummary::into_safe_summary)
        .collect())
}

pub(super) fn preview_receipt(
    connection: &Connection,
    repo_path: &str,
    run_id: &str,
) -> Result<Value, String> {
    read_preview_receipt(connection, repo_path, run_id).ok_or_else(|| UNAVAILABLE.to_string())
}

fn read_preview_receipt(connection: &Connection, repo_path: &str, run_id: &str) -> Option<Value> {
    if !is_preview_id(run_id) {
        return None;
    }
    let (summary, receipt) = connection
        .query_row(
            &format!(
                "SELECT {PREVIEW_COLUMNS}, receipt_json FROM trex_preview_runs
                 WHERE repo_path = ?1 AND id = ?2 AND length(CAST(receipt_json AS BLOB)) <= ?3"
            ),
            params![repo_path, run_id, MAX_RECEIPT_BYTES],
            |row| Ok((PreviewSummary::read(row)?, row.get::<_, String>(8)?)),
        )
        .optional()
        .ok()??;
    let summary = summary.into_safe_summary()?;
    let evidence: PreviewEvidence = serde_json::from_str(&receipt).ok()?;
    if evidence.schema_version != 1 || evidence.run_id != run_id || evidence.repo_path != repo_path
    {
        return None;
    }
    Some(json!({
        "schema_version": "codevetter.trex-preview-receipt-projection/v1",
        "authority": "read_only_projection",
        "receipt": summary,
        "evidence": {
            "route_count": evidence.routes.len(),
            "journey_count": evidence.journeys.len(),
            "passed_journey_count": evidence.journeys.iter().filter(|journey| journey.pass).count(),
            "limitation_count": evidence.limitations.len(),
        },
    }))
}
