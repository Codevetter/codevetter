use crate::{commands::local_check::LocalCheckVerdict, timeutil::normalize_rfc3339_utc};
use rusqlite::{params, Connection, Row};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

const LIST_UNAVAILABLE: &str = "Saved local verification receipts are unavailable";

#[derive(Serialize)]
pub(super) struct LocalReceiptSummary {
    run_id: String,
    base_sha: String,
    head_sha: String,
    verdict: LocalCheckVerdict,
    ran_at: String,
}

fn commit_sha(value: String) -> Option<String> {
    (matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(value)
}

fn read_summary(row: &Row<'_>) -> Option<LocalReceiptSummary> {
    let run_id = row.get::<_, String>(0).ok()?;
    let identity = run_id.strip_prefix("local-check-")?;
    let id = Uuid::try_parse(identity).ok()?;
    if id.hyphenated().to_string() != identity {
        return None;
    }
    Some(LocalReceiptSummary {
        run_id,
        base_sha: commit_sha(row.get(1).ok()?)?,
        head_sha: commit_sha(row.get(2).ok()?)?,
        verdict: serde_json::from_value(Value::String(row.get(3).ok()?)).ok()?,
        ran_at: normalize_rfc3339_utc(&row.get::<_, String>(4).ok()?)?,
    })
}

pub(super) fn recent_local_checks(
    connection: &Connection,
    repo_path: &str,
    limit: usize,
) -> Result<Vec<LocalReceiptSummary>, String> {
    let mut statement = connection
        .prepare(
            "SELECT run_id, base_sha, head_sha, verdict, ran_at
             FROM local_check_runs
             WHERE repo_path = ?1 AND schema_version = 'codevetter.local-check/v1'
             ORDER BY ran_at DESC, run_id DESC LIMIT ?2",
        )
        .map_err(|_| LIST_UNAVAILABLE.to_string())?;
    let mut rows = statement
        .query(params![repo_path, limit as i64])
        .map_err(|_| LIST_UNAVAILABLE.to_string())?;

    let mut receipts = Vec::new();
    while let Some(row) = rows.next().map_err(|_| LIST_UNAVAILABLE.to_string())? {
        if let Some(receipt) = read_summary(row) {
            receipts.push(receipt);
        }
    }
    Ok(receipts)
}
