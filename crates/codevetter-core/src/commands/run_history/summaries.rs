//! Project only the run metadata consumed by the repository-scoped MCP ledger.

use super::{filtered_sql, query_rows, RunKind, MAX_RUN_HISTORY_LIMIT};
use rusqlite::Connection;
use serde_json::{json, Value};

// SQL fragments are fixed here. Neither the project nor any caller input chooses
// a table, column, or expression. The order matches the native Runs projection.
const SOURCES: [(RunKind, &str, &str, &str, &str); 7] = [
    (
        RunKind::LocalCheck,
        "local_check_runs",
        "run_id",
        "ran_at",
        "verdict",
    ),
    (
        RunKind::Preview,
        "trex_preview_runs",
        "id",
        "ran_at",
        "verdict",
    ),
    (RunKind::TrexPr, "trex_pr_runs", "id", "ran_at", "verdict"),
    (
        RunKind::SyntheticQa,
        "synthetic_qa_runs",
        "id",
        "created_at",
        "CASE pass WHEN 1 THEN 'passed' WHEN 0 THEN 'failed' ELSE 'unknown' END",
    ),
    (
        RunKind::WarmVerification,
        "warm_verification_runs",
        "id",
        "created_at",
        "outcome",
    ),
    (
        RunKind::DifferentialVerification,
        "differential_verification_runs",
        "id",
        "created_at",
        "classification",
    ),
    (
        RunKind::AudienceValidation,
        "audience_validation_runs",
        "id",
        "created_at",
        "status",
    ),
];

pub(crate) fn list_run_summaries(
    connection: &Connection,
    repo_path: &str,
    limit: usize,
) -> Result<Value, String> {
    let limit = limit.clamp(1, MAX_RUN_HISTORY_LIMIT);
    let mut rows = Vec::new();
    for (kind, table, identity, time, outcome) in SOURCES {
        let base = format!("SELECT {identity}, {time}, {outcome} FROM {table}");
        let sql = filtered_sql(&base, Some(repo_path), time, identity);
        let source_rows = query_rows(connection, &sql, Some(repo_path), limit, table, |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, String>(0)?,
                kind,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.extend(source_rows);
    }
    rows.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    let runs = rows
        .into_iter()
        .take(limit)
        .map(|(recorded_at, _, kind, outcome)| {
            json!({
                "kind": kind,
                "recorded_at": crate::timeutil::normalize_rfc3339_utc(&recorded_at),
                "outcome": public_outcome(kind, &outcome),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "schema_version": "codevetter.verification-run-summaries/v1",
        "authority": "read_only_projection",
        "runs": runs,
    }))
}

fn public_outcome(kind: RunKind, outcome: &str) -> &str {
    let allowed: &[&str] = match kind {
        RunKind::LocalCheck => &[
            "passed_with_limits",
            "needs_attention",
            "failed",
            "no_confidence",
        ],
        RunKind::Preview => &["passed_with_limits", "failed", "no_confidence"],
        RunKind::TrexPr => &["APPROVE", "NEEDS_REVIEW", "BLOCK"],
        RunKind::SyntheticQa => &["passed", "failed"],
        RunKind::WarmVerification => &["passed", "regression", "no_confidence"],
        RunKind::DifferentialVerification => {
            &["regressed", "improved", "unchanged", "incomparable"]
        }
        RunKind::AudienceValidation => &["collecting", "complete", "waived"],
    };
    if allowed.contains(&outcome) {
        outcome
    } else {
        "unknown"
    }
}
