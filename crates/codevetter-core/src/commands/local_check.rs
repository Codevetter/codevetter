//! One local, execution-backed assessment for an exact pull request or Git range.
//!
//! The runner composes the existing review and runtime engines. It does not
//! install dependencies, edit source, or mutate the selected checkout.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::process::Command;

use crate::{db, DbState};

use super::cross_review;
use super::evidence_scope::{
    resolve_with_source, test_imports_changed_source, EvidenceScopeCandidate,
    EvidenceScopeConsumer, EvidenceScopeInput, EvidenceScopeKind, EvidenceScopePlan,
};
use super::review::{run_cli_review_core_at, DetachedReviewSource};
use super::spec_coverage::{
    compose_spec_coverage, load_committed_spec_packet, validate_selected_requirements,
    SpecCoverageReceipt, SpecEvidenceReference, SpecExecutionOutcome,
};
use super::trex_preview::{resolve_scope_change, TrexChangeKind, TrexSourceReceipt};

const MAX_RUNTIME_OUTPUT_BYTES: usize = 512 * 1024;
const RUNTIME_DEADLINE: Duration = Duration::from_secs(10 * 60);
const MAX_INDEPENDENT_TESTS: usize = 2;
const INDEPENDENT_TEST_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalCheckStatus {
    Passed,
    Completed,
    Skipped,
    Ready,
    NeedsAttention,
    Failed,
    NoConfidence,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocalCheckVerdict {
    PassedWithLimits,
    NeedsAttention,
    Failed,
    NoConfidence,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalCheckTarget {
    pub adapter: String,
    pub target: String,
    pub name: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "authority", rename_all = "snake_case")]
pub enum CorrectnessSelection {
    Explicit {
        target: LocalCheckTarget,
    },
    Discovered {
        plan_id: String,
        candidate: EvidenceScopeCandidate,
        limitations: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCheckStage {
    pub status: LocalCheckStatus,
    pub duration_ms: u64,
    pub target: Option<LocalCheckTarget>,
    pub evidence: Value,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndependentCorrectnessTarget {
    pub target: LocalCheckTarget,
    pub base_blob: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndependentCorrectnessRun {
    pub base_blob: String,
    #[serde(flatten)]
    pub stage: LocalCheckStage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCheckStages {
    pub review: LocalCheckStage,
    pub correctness: LocalCheckStage,
    pub performance: LocalCheckStage,
    pub optimization: LocalCheckStage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCheckReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correctness_selection: Option<CorrectnessSelection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub independent_correctness: Vec<IndependentCorrectnessRun>,
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub run_id: String,
    pub ran_at: String,
    pub repo_path: String,
    pub task: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standards_pack: Option<String>,
    pub source: TrexSourceReceipt,
    pub stages: LocalCheckStages,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_coverage: Option<SpecCoverageReceipt>,
    pub verdict: LocalCheckVerdict,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalCheckPreflightReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correctness_selection: Option<CorrectnessSelection>,
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub ran_at: String,
    pub repo_path: String,
    pub task: String,
    pub source: TrexSourceReceipt,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_coverage: Option<SpecCoverageReceipt>,
    pub correctness_target: Option<LocalCheckTarget>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub independent_correctness_targets: Vec<IndependentCorrectnessTarget>,
    pub performance_target: Option<LocalCheckTarget>,
    pub status: LocalCheckStatus,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCheckProgress {
    pub stage: &'static str,
    pub state: &'static str,
}

#[derive(Debug, Clone)]
pub struct LocalCheckInput {
    pub repo_path: PathBuf,
    pub change: String,
    pub expected_source: Option<String>,
    pub task: String,
    pub standards_pack: Option<String>,
    pub standards_context: Option<String>,
    pub spec_paths: Vec<PathBuf>,
    pub selected_requirement_ids: Vec<String>,
    pub review_agent: String,
    pub test_target: Option<LocalCheckTarget>,
    pub base_test_targets: Vec<String>,
    pub performance_target: Option<LocalCheckTarget>,
    pub skip_performance: bool,
    pub tests_only: bool,
    pub baseline_repo_path: Option<PathBuf>,
    pub samples: u8,
    pub warmups: u8,
    pub timeout_ms: u64,
}

pub async fn run_local_check(input: LocalCheckInput) -> Result<LocalCheckReceipt, String> {
    run_local_check_with_progress(input, |_| {}).await
}

pub async fn run_local_check_with_progress<F>(
    input: LocalCheckInput,
    mut on_progress: F,
) -> Result<LocalCheckReceipt, String>
where
    F: FnMut(LocalCheckProgress),
{
    on_progress(LocalCheckProgress {
        stage: "preflight",
        state: "running",
    });
    let prepared = prepare_local_check(&input).await?;
    on_progress(LocalCheckProgress {
        stage: "preflight",
        state: "completed",
    });
    let PreparedLocalCheck {
        repo_path,
        repo_text,
        source,
        diff_range,
        spec_packet,
        test_plan,
        correctness_selection,
        performance_plan,
        correctness_target,
        independent_correctness_targets,
        performance_target,
        performance_selection_limitation,
    } = prepared;
    let mut review_task = compose_review_task(&input.task, spec_packet.as_ref());
    if let Some(context) = input
        .standards_context
        .as_deref()
        .map(str::trim)
        .filter(|context| !context.is_empty())
    {
        review_task.push_str("\n\n");
        review_task.push_str(context);
    }
    let app_data_dir = default_app_data_dir()?;
    let connection = db::init_db(app_data_dir.clone())
        .map_err(|error| format!("open CodeVetter database: {error}"))?;
    let db = DbState(std::sync::Arc::new(std::sync::Mutex::new(connection)));

    on_progress(LocalCheckProgress {
        stage: "correctness",
        state: "running",
    });
    let correctness_started = Instant::now();
    let mut independent_correctness = Vec::new();
    for test in independent_correctness_targets {
        independent_correctness
            .push(run_independent_correctness(&repo_path, test, input.timeout_ms).await);
    }
    let primary_correctness = run_runtime_stage(
        &repo_path,
        "run",
        correctness_target.clone(),
        input.samples,
        input.warmups,
        input.timeout_ms,
        None,
        test_plan.err(),
    )
    .await;
    let correctness = combine_correctness(
        &primary_correctness,
        &independent_correctness,
        elapsed_ms(correctness_started),
    );
    on_progress(progress_for_stage("correctness", &correctness));
    let baseline = input
        .baseline_repo_path
        .as_ref()
        .map(|path| canonical_clean_repository(path))
        .transpose()?;
    let performance_operation = if baseline.is_some() {
        "verify-paired-optimization"
    } else {
        "diagnose-performance"
    };
    on_progress(LocalCheckProgress {
        stage: "performance",
        state: if performance_target.is_some() {
            "running"
        } else {
            "skipped"
        },
    });
    let performance = if input.skip_performance {
        skipped_performance_stage()
    } else {
        run_runtime_stage(
            &repo_path,
            performance_operation,
            performance_target.clone(),
            input.samples,
            input.warmups,
            input.timeout_ms,
            baseline.as_deref(),
            performance_plan.err().or(performance_selection_limitation),
        )
        .await
    };
    if !input.skip_performance {
        on_progress(progress_for_stage("performance", &performance));
    }
    let approved = require_checked_out_head(&repo_path, &source.head_sha)
        .and_then(|()| canonical_clean_repository(&repo_path).map(|_| ()));
    let (primary_correctness, correctness, performance) = if let Err(error) = &approved {
        let drifted = |stage: LocalCheckStage| {
            if stage.status == LocalCheckStatus::Skipped {
                return stage;
            }
            let target = stage.target;
            LocalCheckStage {
                status: LocalCheckStatus::NoConfidence,
                duration_ms: stage.duration_ms,
                target,
                evidence: json!({}),
                limitations: vec![format!("Live checkout changed while checks ran: {error}")],
            }
        };
        for run in &mut independent_correctness {
            run.stage = drifted(run.stage.clone());
        }
        (
            drifted(primary_correctness),
            drifted(correctness),
            drifted(performance),
        )
    } else {
        (primary_correctness, correctness, performance)
    };
    let review = if input.tests_only {
        skipped_stage(
            "explicit_tests_only",
            "Code review was skipped for this test run",
        )
    } else {
        let mut review_runtime_context = vec![
            runtime_stage_review_context("correctness", &primary_correctness),
            runtime_stage_review_context("performance", &performance),
        ];
        review_runtime_context.extend(independent_correctness.iter().enumerate().map(
            |(index, run)| {
                runtime_stage_review_context(
                    &format!("independent-correctness-{}", index + 1),
                    &run.stage,
                )
            },
        ));
        on_progress(LocalCheckProgress {
            stage: "review",
            state: "running",
        });
        match approved.and_then(|()| DetachedReviewSource::create(&repo_path, &source.head_sha)) {
            Ok(checkout) => {
                run_review_stage(
                    db,
                    &repo_text,
                    &diff_range,
                    &review_task,
                    &input.review_agent,
                    runtime_context_for_pinned_source(review_runtime_context),
                    &checkout,
                    |stage, state| on_progress(LocalCheckProgress { stage, state }),
                )
                .await
            }
            Err(error) => no_confidence_stage(Instant::now(), None, error),
        }
    };
    on_progress(progress_for_stage("review", &review));
    let optimization = if input.skip_performance {
        skipped_performance_stage()
    } else {
        optimization_stage(
            &repo_path,
            &diff_range,
            &input.task,
            correctness_target.as_ref(),
            performance_target,
            baseline.as_deref(),
            &performance,
            input.samples,
            input.warmups,
            input.timeout_ms,
            &input.spec_paths,
            &input.selected_requirement_ids,
        )
    };
    let stages = LocalCheckStages {
        review,
        correctness,
        performance,
        optimization,
    };
    let spec_coverage = spec_packet.map(|packet| {
        let review_completed = matches!(
            stages.review.status,
            LocalCheckStatus::Completed | LocalCheckStatus::NeedsAttention
        );
        let execution = match primary_correctness.status {
            LocalCheckStatus::Passed => SpecExecutionOutcome::Passed,
            LocalCheckStatus::Failed => SpecExecutionOutcome::Failed,
            _ => SpecExecutionOutcome::Unavailable,
        };
        compose_spec_coverage(
            packet,
            &input.selected_requirement_ids,
            &source.head_sha,
            review_completed,
            execution,
            correctness_spec_evidence(&primary_correctness),
        )
    });
    let verdict = if input.tests_only {
        tests_only_verdict(&stages.correctness, &independent_correctness)
    } else {
        aggregate_verdict(&stages)
    };
    let verdict = apply_spec_confidence(verdict, spec_coverage.as_ref());
    let limitations = collect_limitations(&stages);

    on_progress(LocalCheckProgress {
        stage: "done",
        state: verdict_name(verdict),
    });
    let receipt = LocalCheckReceipt {
        schema_version: "codevetter.local-check/v1".into(),
        correctness_selection,
        independent_correctness,
        request_id: None,
        run_id: format!("local-check-{}", uuid::Uuid::new_v4()),
        ran_at: crate::timeutil::now_rfc3339(),
        repo_path: repo_text,
        task: input.task,
        standards_pack: input.standards_pack,
        source,
        stages,
        spec_coverage,
        verdict,
        limitations,
    };
    let connection = db::init_db(app_data_dir)
        .map_err(|error| format!("reopen CodeVetter database for run receipt: {error}"))?;
    persist_local_check_receipt(&connection, &receipt)?;
    let is_qa = std::env::var("CODEVETTER_USAGE_CLASS").as_deref() == Ok("qa")
        || matches!(std::env::var("CI").as_deref(), Ok("1" | "true"));
    if let Err(error) = record_check_usage(&connection, &receipt.stages.correctness, is_qa) {
        eprintln!("Could not update local check counts: {error}");
    }
    Ok(receipt)
}

fn record_check_usage(
    connection: &rusqlite::Connection,
    correctness: &LocalCheckStage,
    is_qa: bool,
) -> rusqlite::Result<()> {
    if !has_executed_tests(correctness) {
        return Ok(());
    }
    connection.execute(
        "INSERT INTO local_check_usage (day, user_checks, qa_checks)
         SELECT date('now'), ?1, ?2
         WHERE EXISTS (SELECT 1 FROM preferences WHERE key = ?3 AND value = 'true')
         ON CONFLICT(day) DO UPDATE SET
             user_checks = user_checks + excluded.user_checks,
             qa_checks = qa_checks + excluded.qa_checks",
        rusqlite::params![
            !is_qa,
            is_qa,
            super::native_settings::LOCAL_CHECK_USAGE_SETTING
        ],
    )?;
    Ok(())
}

fn has_executed_tests(stage: &LocalCheckStage) -> bool {
    if !matches!(
        stage.status,
        LocalCheckStatus::Passed | LocalCheckStatus::Failed
    ) || stage
        .evidence
        .pointer("/terminal/status")
        .and_then(Value::as_str)
        != Some("exited")
        || stage
            .evidence
            .pointer("/capture/truncated")
            .and_then(Value::as_bool)
            != Some(false)
    {
        return false;
    }
    let selection = &stage.evidence["capture"]["selection"];
    match stage.target.as_ref().map(|target| target.adapter.as_str()) {
        Some("vitest") => selection["executed_tests"].as_u64().unwrap_or(0) > 0,
        Some("node-test") => {
            let matched = &selection["matched"];
            let named = stage
                .target
                .as_ref()
                .is_some_and(|target| target.name.is_some());
            selection["complete"].as_bool() == Some(true)
                && selection["counts"]["cancelled"].as_u64() == Some(0)
                && (matched["passed"].as_u64().unwrap_or(0) > 0
                    || matched["failed"].as_u64().unwrap_or(0) > 0)
                && (!named || matched["tests"].as_u64() == Some(1))
        }
        _ => false,
    }
}

pub fn persist_local_check_receipt(
    connection: &rusqlite::Connection,
    receipt: &LocalCheckReceipt,
) -> Result<(), String> {
    let receipt_json = serde_json::to_string(receipt)
        .map_err(|error| format!("serialize local check receipt for persistence: {error}"))?;
    connection
        .execute(
            "INSERT OR REPLACE INTO local_check_runs(
                run_id, schema_version, repo_path, base_sha, head_sha,
                verdict, task, receipt_json, ran_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                receipt.run_id,
                receipt.schema_version,
                receipt.repo_path,
                receipt.source.base_sha,
                receipt.source.head_sha,
                verdict_name(receipt.verdict),
                receipt.task,
                receipt_json,
                receipt.ran_at,
            ],
        )
        .map_err(|error| format!("persist local check receipt: {error}"))?;
    Ok(())
}

pub fn list_local_check_receipts(
    connection: &rusqlite::Connection,
    repo_path: Option<&str>,
    limit: usize,
) -> Result<Vec<LocalCheckReceipt>, String> {
    let limit = limit.clamp(1, 100) as i64;
    let sql = if repo_path.is_some() {
        "SELECT receipt_json FROM local_check_runs
         WHERE repo_path = ?1 ORDER BY ran_at DESC LIMIT ?2"
    } else {
        "SELECT receipt_json FROM local_check_runs
         ORDER BY ran_at DESC LIMIT ?2"
    };
    let mut statement = connection
        .prepare(sql)
        .map_err(|error| format!("prepare local check history: {error}"))?;
    let decode = |row: &rusqlite::Row<'_>| -> rusqlite::Result<String> { row.get(0) };
    let rows = match repo_path {
        Some(repo_path) => statement.query_map(rusqlite::params![repo_path, limit], decode),
        None => statement.query_map(rusqlite::params![rusqlite::types::Null, limit], decode),
    }
    .map_err(|error| format!("read local check history: {error}"))?;
    rows.map(|row| {
        let json = row.map_err(|error| format!("read local check receipt row: {error}"))?;
        serde_json::from_str(&json)
            .map_err(|error| format!("decode stored local check receipt: {error}"))
    })
    .collect()
}

pub fn get_local_check_receipt(
    connection: &rusqlite::Connection,
    repo_path: &str,
    run_id: &str,
) -> Result<LocalCheckReceipt, String> {
    let receipt_json = connection
        .query_row(
            "SELECT receipt_json FROM local_check_runs
             WHERE repo_path = ?1 AND run_id = ?2",
            rusqlite::params![repo_path, run_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| format!("read local check receipt: {error}"))?
        .ok_or_else(|| "Local-check receipt was not found in this repository scope".to_string())?;
    serde_json::from_str(&receipt_json)
        .map_err(|error| format!("decode stored local check receipt: {error}"))
}

pub async fn preflight_local_check(
    input: &LocalCheckInput,
) -> Result<LocalCheckPreflightReceipt, String> {
    let prepared = prepare_local_check(input).await?;
    let PreparedLocalCheck {
        repo_text,
        source,
        spec_packet,
        test_plan,
        correctness_selection,
        performance_plan,
        correctness_target,
        independent_correctness_targets,
        performance_target,
        performance_selection_limitation,
        ..
    } = prepared;
    let spec_coverage = spec_packet.map(|packet| {
        compose_spec_coverage(
            packet,
            &input.selected_requirement_ids,
            &source.head_sha,
            false,
            SpecExecutionOutcome::Unavailable,
            None,
        )
    });
    let mut limitations = Vec::new();
    let mut prerequisites_ready = true;
    let required_targets = correctness_target
        .iter()
        .chain(performance_target.iter())
        .map(|target| (target, true));
    let independent_targets = independent_correctness_targets
        .iter()
        .map(|test| (&test.target, false));
    for (target, required) in required_targets.chain(independent_targets) {
        let receipt = run_runtime(
            &input.repo_path,
            "preflight",
            target,
            input.samples,
            input.warmups,
            input.timeout_ms,
            None,
        )
        .await;
        if !runtime_prerequisites_ready(receipt.as_ref().ok()) {
            prerequisites_ready &= !required;
            limitations.push(match receipt.as_ref().err() {
                Some(error) => format!(
                    "Executable prerequisites are unavailable for {} ({}): {error}",
                    target.target, target.adapter
                ),
                None => format!(
                    "Executable prerequisites are unavailable for {} ({})",
                    target.target, target.adapter
                ),
            });
        }
    }
    let missing_review_executors = if !input.tests_only && input.review_agent == "cross" {
        cross_review::missing_executors()
    } else {
        Vec::new()
    };
    if !missing_review_executors.is_empty() {
        limitations.push(format!(
            "Cross-review requires both configured executors before either pass starts; missing: {}",
            missing_review_executors.join(", ")
        ));
    }
    if correctness_target.is_none() {
        limitations.push(
            test_plan
                .err()
                .unwrap_or_else(|| "No supported test target was linked to this change. Use the repository’s native test runner or CI.".into()),
        );
    }
    if performance_target.is_none() && !input.tests_only {
        limitations.push(
            performance_plan
                .err()
                .or(performance_selection_limitation)
                .unwrap_or_else(|| {
                    "No dedicated performance workload matched; use explicit --perf-adapter and --perf-target to opt in"
                        .into()
                }),
        );
    }
    if let Some(summary) = spec_coverage.as_ref().map(|coverage| &coverage.summary) {
        if summary.total_requirements == 0 {
            limitations.push(
                "Supplied specs contain no explicit `### Requirement:` sections; review was not started"
                    .into(),
            );
        } else if summary.selected_for_execution == 0 {
            limitations.push(
                "No extracted requirement is bound to correctness; select at least one --requirement before review"
                    .into(),
            );
        }
    }
    let status = if prerequisites_ready
        && missing_review_executors.is_empty()
        && correctness_target.is_some()
        && spec_coverage.as_ref().is_none_or(|coverage| {
            coverage.summary.total_requirements > 0 && coverage.summary.selected_for_execution > 0
        }) {
        LocalCheckStatus::Ready
    } else {
        LocalCheckStatus::NoConfidence
    };

    Ok(LocalCheckPreflightReceipt {
        schema_version: "codevetter.local-check-preflight/v1".into(),
        correctness_selection,
        request_id: None,
        ran_at: crate::timeutil::now_rfc3339(),
        repo_path: repo_text,
        task: input.task.clone(),
        source,
        spec_coverage,
        correctness_target,
        independent_correctness_targets,
        performance_target,
        status,
        limitations,
    })
}

#[derive(Debug)]
struct PreparedLocalCheck {
    repo_path: PathBuf,
    repo_text: String,
    source: TrexSourceReceipt,
    diff_range: String,
    spec_packet: Option<super::spec_coverage::SpecPacket>,
    test_plan: Result<EvidenceScopePlan, String>,
    correctness_selection: Option<CorrectnessSelection>,
    performance_plan: Result<EvidenceScopePlan, String>,
    correctness_target: Option<LocalCheckTarget>,
    independent_correctness_targets: Vec<IndependentCorrectnessTarget>,
    performance_target: Option<LocalCheckTarget>,
    performance_selection_limitation: Option<String>,
}

fn runtime_prerequisites_ready(receipt: Option<&Value>) -> bool {
    receipt.is_some_and(|value| {
        value["schema_version"] == "runtime-prerequisite-preflight/v1" && value["status"] == "ready"
    })
}

async fn prepare_local_check(input: &LocalCheckInput) -> Result<PreparedLocalCheck, String> {
    validate_input(input)?;
    let repo_path = canonical_clean_repository(&input.repo_path)?;
    if let Some(baseline) = input.baseline_repo_path.as_ref() {
        canonical_clean_repository(baseline)?;
    }
    let repo_text = repo_path.to_string_lossy().into_owned();
    let source = resolve_scope_change(&repo_text, &input.change).await?;
    if let Some(expected) = &input.expected_source {
        let resolved = format!("{}..{}", source.base_sha, source.head_sha);
        if *expected != resolved {
            return Err("The source changed after planning. Plan the review again.".into());
        }
    }
    require_checked_out_head(&repo_path, &source.head_sha)?;
    let separator = match source.kind {
        TrexChangeKind::Range if !source.input.contains("...") => "..",
        _ => "...",
    };
    let diff_range = format!("{}{separator}{}", source.base_sha, source.head_sha);
    let spec_packet = load_committed_spec_packet(&repo_path, &source.head_sha, &input.spec_paths)?;
    validate_selected_requirements(spec_packet.as_ref(), &input.selected_requirement_ids)?;
    let test_plan = discover_plan(&repo_text, &source, EvidenceScopeConsumer::Testing).await;
    let performance_plan = if input.skip_performance {
        Err("Performance deliberately skipped; no performance result is claimed".into())
    } else {
        discover_plan(&repo_text, &source, EvidenceScopeConsumer::Performance).await
    };
    let correctness_target = select_target(input.test_target.clone(), test_plan.as_ref().ok());
    let correctness_selection = correctness_selection(
        input.test_target.as_ref(),
        correctness_target.as_ref(),
        test_plan.as_ref().ok(),
    );
    let independent_correctness_targets = select_independent_correctness(
        &repo_path,
        &source,
        correctness_target.as_ref(),
        test_plan.as_ref().ok(),
        &input.base_test_targets,
    )?;
    let (performance_target, performance_selection_limitation) = select_performance_target(
        input.performance_target.clone(),
        performance_plan.as_ref().ok(),
    );

    for target in correctness_target.iter().chain(performance_target.iter()) {
        validate_target_file(&repo_path, target)?;
    }

    Ok(PreparedLocalCheck {
        repo_path,
        repo_text,
        source,
        diff_range,
        spec_packet,
        test_plan,
        correctness_selection,
        performance_plan,
        correctness_target,
        independent_correctness_targets,
        performance_target,
        performance_selection_limitation,
    })
}

fn correctness_selection(
    explicit: Option<&LocalCheckTarget>,
    selected: Option<&LocalCheckTarget>,
    plan: Option<&EvidenceScopePlan>,
) -> Option<CorrectnessSelection> {
    let selected = selected?;
    if explicit.is_some() {
        return Some(CorrectnessSelection::Explicit {
            target: selected.clone(),
        });
    }
    let plan = plan?;
    let candidate = plan.candidates.iter().find(|candidate| {
        candidate.adapter == selected.adapter
            && candidate.target == selected.target
            && candidate.name == selected.name
    })?;
    Some(CorrectnessSelection::Discovered {
        plan_id: plan.plan_id.clone(),
        candidate: candidate.clone(),
        limitations: plan.limitations.clone(),
    })
}

fn apply_spec_confidence(
    verdict: LocalCheckVerdict,
    coverage: Option<&SpecCoverageReceipt>,
) -> LocalCheckVerdict {
    if verdict != LocalCheckVerdict::PassedWithLimits {
        return verdict;
    }
    let Some(summary) = coverage.map(|value| &value.summary) else {
        return verdict;
    };
    if summary.total_requirements == 0
        || summary.selected_for_execution == 0
        || summary.verified + summary.contradicted < summary.selected_for_execution
    {
        LocalCheckVerdict::NoConfidence
    } else {
        verdict
    }
}

fn validate_input(input: &LocalCheckInput) -> Result<(), String> {
    if input.skip_performance
        && (input.performance_target.is_some() || input.baseline_repo_path.is_some())
    {
        return Err("Skipped performance cannot include a performance target or baseline".into());
    }
    if input.task.trim().is_empty() || input.task.len() > 2_000 {
        return Err("Task must contain between 1 and 2,000 characters".into());
    }
    if !matches!(
        input.review_agent.as_str(),
        "claude" | "gemini" | "codex" | "antigravity" | "cross"
    ) {
        return Err(
            "Review agent must be `claude`, `gemini`, `antigravity`, `codex`, or `cross`".into(),
        );
    }
    if !(2..=10).contains(&input.samples) {
        return Err("Performance samples must be between 2 and 10".into());
    }
    if input.warmups > 5 {
        return Err("Performance warmups must be between 0 and 5".into());
    }
    if !(100..=120_000).contains(&input.timeout_ms) {
        return Err("Runtime timeout must be between 100 and 120,000 milliseconds".into());
    }
    if input.spec_paths.is_empty() && !input.selected_requirement_ids.is_empty() {
        return Err("Selected requirements require at least one spec path".into());
    }
    if let Some(target) = input.test_target.as_ref() {
        validate_target(target, false)?;
    }
    if let Some(target) = input.performance_target.as_ref() {
        validate_target(target, true)?;
    }
    Ok(())
}

fn correctness_spec_evidence(stage: &LocalCheckStage) -> Option<SpecEvidenceReference> {
    if !matches!(
        stage.status,
        LocalCheckStatus::Passed | LocalCheckStatus::Failed
    ) {
        return None;
    }
    let target = stage.target.as_ref();
    Some(SpecEvidenceReference {
        stage: "correctness".into(),
        status: match stage.status {
            LocalCheckStatus::Passed => "passed",
            LocalCheckStatus::Failed => "failed",
            _ => unreachable!(),
        }
        .into(),
        adapter: target.map(|value| value.adapter.clone()),
        target: target.map(|value| value.target.clone()),
        source: target.map(|value| value.source.clone()),
    })
}

fn compose_review_task(task: &str, packet: Option<&super::spec_coverage::SpecPacket>) -> String {
    packet
        .filter(|packet| !packet.review_context.is_empty())
        .map(|packet| format!("{task}\n\n{}", packet.review_context))
        .unwrap_or_else(|| task.to_string())
}

fn validate_target(target: &LocalCheckTarget, performance: bool) -> Result<(), String> {
    let path = Path::new(&target.target);
    if target.target.trim().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("Runtime target must be a contained repository-relative path".into());
    }
    let supported: &[&str] = if performance {
        &[
            "node-test",
            "node-script",
            "vitest",
            "playwright",
            "go-bench",
        ]
    } else {
        &["node-test", "vitest", "playwright", "go-test"]
    };
    if !supported.contains(&target.adapter.as_str()) {
        return Err(format!(
            "Unsupported {} adapter `{}`",
            if performance {
                "performance"
            } else {
                "testing"
            },
            target.adapter
        ));
    }
    Ok(())
}

fn validate_target_file(repo: &Path, target: &LocalCheckTarget) -> Result<(), String> {
    let resolved = repo
        .join(&target.target)
        .canonicalize()
        .map_err(|error| format!("Runtime target `{}` is unavailable: {error}", target.target))?;
    if !resolved.starts_with(repo) || !resolved.is_file() {
        return Err(format!(
            "Runtime target `{}` must resolve to a regular file inside the repository",
            target.target
        ));
    }
    Ok(())
}

fn canonical_clean_repository(path: &Path) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("repository {} is unavailable: {error}", path.display()))?;
    if !canonical.is_dir() || !canonical.join(".git").exists() {
        return Err("Local check requires a Git repository root".into());
    }
    let dirty = git_text(
        &canonical,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
    )?;
    if !dirty.is_empty() {
        return Err(
            "Local check requires a clean checkout so evidence maps to one immutable source".into(),
        );
    }
    Ok(canonical)
}

fn require_checked_out_head(repo: &Path, expected: &str) -> Result<(), String> {
    let head = git_text(repo, &["rev-parse", "HEAD"])?;
    if head != expected {
        return Err(format!(
            "Resolved change head {} is not checked out (current HEAD is {}); use a clean local checkout of the PR head",
            short_sha(expected),
            short_sha(&head)
        ));
    }
    Ok(())
}

fn git_text(repo: &Path, arguments: &[&str]) -> Result<String, String> {
    let output = super::deterministic_review::bound_git(repo)
        .args(arguments)
        .current_dir(repo)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not run Git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "Git could not inspect the local checkout: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    String::from_utf8(output.stdout)
        .map(|value| value.trim().to_string())
        .map_err(|_| "Git returned non-UTF-8 checkout evidence".into())
}

async fn run_review_stage<F>(
    db: DbState,
    repo_path: &str,
    diff_range: &str,
    task: &str,
    agent: &str,
    runtime_context: Vec<Value>,
    checkout: &DetachedReviewSource,
    on_cross_progress: F,
) -> LocalCheckStage
where
    F: FnMut(&'static str, &'static str),
{
    let started = Instant::now();
    if agent == "cross" {
        return run_cross_review_stage(
            db,
            repo_path,
            diff_range,
            task,
            runtime_context,
            checkout,
            started,
            on_cross_progress,
        )
        .await;
    }
    match run_cli_review_core_at(
        db,
        repo_path.to_string(),
        diff_range.to_string(),
        "Local repository change".into(),
        task.to_string(),
        Some(agent.to_string()),
        Some(runtime_context),
        None,
        Some(checkout),
    )
    .await
    {
        Ok(evidence) => review_stage_from_evidence(started, evidence),
        Err(error) => no_confidence_stage(started, None, error),
    }
}

async fn run_cross_review_stage<F>(
    db: DbState,
    repo_path: &str,
    diff_range: &str,
    task: &str,
    runtime_context: Vec<Value>,
    checkout: &DetachedReviewSource,
    started: Instant,
    mut on_progress: F,
) -> LocalCheckStage
where
    F: FnMut(&'static str, &'static str),
{
    let missing = cross_review::missing_executors();
    if !missing.is_empty() {
        let receipt = cross_review::incomplete_after_pass(
            None,
            "preflight",
            &format!("missing configured executors: {}", missing.join(", ")),
        );
        return review_stage_from_evidence(started, cross_review::project_stage_evidence(receipt));
    }
    let policy_binding = match cross_review::coordinator_policy_binding(
        repo_path,
        diff_range,
        task,
        &runtime_context,
    ) {
        Ok(binding) => binding,
        Err(error) => {
            return review_stage_from_evidence(
                started,
                cross_review::project_stage_evidence(cross_review::incomplete_after_pass(
                    None,
                    "policy_binding",
                    &error,
                )),
            );
        }
    };
    let run_pass = |agent: &str, db: DbState, context: Vec<Value>| {
        run_cli_review_core_at(
            db,
            repo_path.to_string(),
            diff_range.to_string(),
            "Local repository change".into(),
            task.to_string(),
            Some(agent.to_string()),
            Some(context),
            None,
            Some(checkout),
        )
    };
    on_progress("review_claude", "running");
    let mut claude = match run_pass("claude", db.clone(), runtime_context.clone()).await {
        Ok(evidence) => evidence,
        Err(error) => {
            on_progress("review_claude", "no_confidence");
            let receipt = cross_review::incomplete_after_pass(None, "claude", &error);
            return review_stage_from_evidence(
                started,
                cross_review::project_stage_evidence(receipt),
            );
        }
    };
    if let Err(error) = cross_review::attach_coordinator_binding(&mut claude, &policy_binding) {
        return review_stage_from_evidence(
            started,
            cross_review::project_stage_evidence(cross_review::incomplete_after_pass(
                None,
                "claude_binding",
                &error,
            )),
        );
    }
    on_progress("review_claude", "completed");
    on_progress("review_codex", "running");
    let mut codex = match run_pass("codex", db.clone(), runtime_context).await {
        Ok(evidence) => evidence,
        Err(error) => {
            on_progress("review_codex", "no_confidence");
            let receipt =
                cross_review::incomplete_after_pass(Some(("claude", claude)), "codex", &error);
            return review_stage_from_evidence(
                started,
                cross_review::project_stage_evidence(receipt),
            );
        }
    };
    if let Err(error) = cross_review::attach_coordinator_binding(&mut codex, &policy_binding) {
        return review_stage_from_evidence(
            started,
            cross_review::project_stage_evidence(cross_review::incomplete_after_pass(
                Some(("claude", claude)),
                "codex_binding",
                &error,
            )),
        );
    }
    on_progress("review_codex", "completed");
    let receipt = match cross_review::reconcile_complete(claude, codex) {
        Ok(receipt) => receipt,
        Err(error) => {
            return review_stage_from_evidence(
                started,
                cross_review::project_stage_evidence(cross_review::incomplete_after_pass(
                    None,
                    "reconciliation",
                    &error,
                )),
            );
        }
    };
    let mut evidence = cross_review::project_stage_evidence(receipt);
    if let Err(error) =
        cross_review::persist_composite_review(&db, repo_path, diff_range, None, &mut evidence)
    {
        return no_confidence_stage(
            started,
            None,
            format!("Could not persist the cross-review composite: {error}"),
        );
    }
    review_stage_from_evidence(started, evidence)
}

fn review_stage_from_evidence(started: Instant, evidence: Value) -> LocalCheckStage {
    let readiness_complete = evidence
        .pointer("/review_readiness/status")
        .and_then(Value::as_str)
        == Some("ready")
        && evidence.get("review_status").and_then(Value::as_str) == Some("completed");
    let actionable = evidence
        .get("findings")
        .and_then(Value::as_array)
        .is_some_and(|findings| {
            findings
                .iter()
                .any(crate::commands::review_intent::is_actionable_review_finding)
        });
    let limitations = if readiness_complete {
        Vec::new()
    } else {
        evidence
            .pointer("/review_readiness/limitations")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|values| !values.is_empty())
            .unwrap_or_else(|| {
                vec!["Review context or execution coverage was incomplete".to_string()]
            })
    };
    LocalCheckStage {
        status: if !readiness_complete {
            LocalCheckStatus::NoConfidence
        } else if actionable {
            LocalCheckStatus::NeedsAttention
        } else {
            LocalCheckStatus::Completed
        },
        duration_ms: elapsed_ms(started),
        target: None,
        evidence,
        limitations,
    }
}

fn runtime_stage_review_context(kind: &str, stage: &LocalCheckStage) -> Value {
    let evidence_status = match stage.status {
        LocalCheckStatus::Passed => "pass",
        LocalCheckStatus::Failed => "fail",
        LocalCheckStatus::Completed => "completed",
        LocalCheckStatus::Skipped => "skipped",
        LocalCheckStatus::Ready => "ready",
        LocalCheckStatus::NeedsAttention => "needs_attention",
        LocalCheckStatus::NoConfidence => "no_confidence",
    };
    let adapter = stage
        .target
        .as_ref()
        .map(|target| target.adapter.as_str())
        .unwrap_or("unavailable");
    let raw_notes = if stage.limitations.is_empty() {
        serde_json::to_string(&stage.evidence).unwrap_or_else(|_| "Evidence unavailable".into())
    } else {
        stage.limitations.join("; ")
    };
    let notes = raw_notes.chars().take(1_000).collect::<String>();
    json!({
        "loop_id": format!("local-check-{kind}"),
        "runner_type": adapter,
        "goal": format!("Local-check {kind} evidence for the exact reviewed change"),
        "pass": matches!(stage.status, LocalCheckStatus::Passed),
        "evidence_status": evidence_status,
        "duration_ms": stage.duration_ms,
        "notes": notes,
        "artifacts": [],
    })
}

fn runtime_context_for_pinned_source(mut context: Vec<Value>) -> Vec<Value> {
    for stage in &mut context {
        // Package tools still execute in the primary checkout. Share verdict
        // metadata with reviewers, but do not forward live output as source.
        stage["notes"] =
            json!("Runtime ran in the primary checkout. Raw evidence is retained in the receipt.");
    }
    context
}

async fn discover_plan(
    repo_path: &str,
    source: &TrexSourceReceipt,
    consumer: EvidenceScopeConsumer,
) -> Result<EvidenceScopePlan, String> {
    resolve_with_source(
        EvidenceScopeInput {
            repo_path: repo_path.to_string(),
            kind: EvidenceScopeKind::Change,
            value: Some(source.input.clone()),
            consumer,
        },
        Some(source),
    )
    .await
}

fn select_target(
    explicit: Option<LocalCheckTarget>,
    plan: Option<&EvidenceScopePlan>,
) -> Option<LocalCheckTarget> {
    explicit.or_else(|| plan?.candidates.first().map(candidate_target))
}

fn select_independent_correctness(
    repo: &Path,
    source: &TrexSourceReceipt,
    primary: Option<&LocalCheckTarget>,
    plan: Option<&EvidenceScopePlan>,
    explicit: &[String],
) -> Result<Vec<IndependentCorrectnessTarget>, String> {
    if !explicit.is_empty() {
        if explicit.len() > MAX_INDEPENDENT_TESTS
            || explicit
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != explicit.len()
        {
            return Err("Select at most two unique --base-test-target paths".into());
        }
        return explicit.iter().map(|path| {
            let target = LocalCheckTarget {
                adapter: "node-test".into(),
                target: path.clone(),
                name: None,
                source: "base_revision_explicit".into(),
            };
            qualify_base_test(repo, source, primary, target).ok_or_else(||
                format!("Base test {path:?} must be a separate regular file with unchanged bytes from the base revision")
            )
        }).collect();
    }

    Ok(plan
        .into_iter()
        .flat_map(|plan| &plan.candidates)
        .filter(|candidate| {
            candidate.adapter == "node-test" && !dedicated_performance_candidate(candidate)
        })
        .filter_map(|candidate| {
            let mut target = candidate_target(candidate);
            target.name = None;
            target.source = "base_revision".into();
            let qualified = qualify_base_test(repo, source, primary, target)?;
            test_imports_changed_source(repo, &qualified.target.target, &source.changed_paths)
                .then_some(qualified)
        })
        .take(MAX_INDEPENDENT_TESTS)
        .collect())
}

fn qualify_base_test(
    repo: &Path,
    source: &TrexSourceReceipt,
    primary: Option<&LocalCheckTarget>,
    target: LocalCheckTarget,
) -> Option<IndependentCorrectnessTarget> {
    if target.target.chars().any(char::is_control)
        || source.changed_paths.contains(&target.target)
        || primary.is_some_and(|primary| {
            primary.adapter == target.adapter
                && primary.target == target.target
                && primary.name.is_none()
        })
        || validate_target(&target, false).is_err()
    {
        return None;
    }
    let entry = git_text(
        repo,
        &[
            "--literal-pathspecs",
            "ls-tree",
            &source.base_sha,
            "--",
            &target.target,
        ],
    )
    .ok()?;
    let (metadata, _) = entry.split_once('\t')?;
    let (mode, blob) = metadata.split_once(" blob ")?;
    if !matches!(mode, "100644" | "100755") || !matches_base_test(repo, &target, blob) {
        return None;
    }
    Some(IndependentCorrectnessTarget {
        target,
        base_blob: blob.into(),
    })
}

fn matches_base_test(repo: &Path, target: &LocalCheckTarget, base_blob: &str) -> bool {
    target.adapter == "node-test"
        && target.name.is_none()
        && validate_target(target, false).is_ok()
        && validate_target_file(repo, target).is_ok()
        && std::fs::symlink_metadata(repo.join(&target.target))
            .is_ok_and(|metadata| metadata.is_file())
        && git_text(repo, &["hash-object", "--no-filters", "--", &target.target])
            .is_ok_and(|blob| blob == base_blob)
}

async fn run_independent_correctness(
    repo: &Path,
    test: IndependentCorrectnessTarget,
    timeout_ms: u64,
) -> IndependentCorrectnessRun {
    let mut stage = if matches_base_test(repo, &test.target, &test.base_blob) {
        run_runtime_stage(
            repo,
            "run",
            Some(test.target),
            2,
            0,
            timeout_ms.min(INDEPENDENT_TEST_TIMEOUT_MS),
            None,
            None,
        )
        .await
    } else {
        no_confidence_stage(
            Instant::now(),
            Some(test.target),
            "The test bytes no longer match the base revision".into(),
        )
    };
    let evidence = &stage.evidence;
    let selection = &evidence["capture"]["selection"];
    stage.status = match stage.status {
        LocalCheckStatus::Passed
            if selection["success"] == true
                && selection["matched"]["passed"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
                && selection["counts"]["cancelled"] == 0 =>
        {
            LocalCheckStatus::Passed
        }
        LocalCheckStatus::Failed if evidence["verdict"]["status"] == "failed" => {
            LocalCheckStatus::Failed
        }
        _ => LocalCheckStatus::NoConfidence,
    };
    if stage.status == LocalCheckStatus::NoConfidence && stage.limitations.is_empty() {
        stage
            .limitations
            .push("No completed Node test body was established".into());
    }
    IndependentCorrectnessRun {
        base_blob: test.base_blob,
        stage,
    }
}

fn combine_correctness(
    primary: &LocalCheckStage,
    independent: &[IndependentCorrectnessRun],
    duration_ms: u64,
) -> LocalCheckStage {
    let mut combined = primary.clone();
    combined.duration_ms = duration_ms;
    for run in independent {
        let stage = &run.stage;
        let Some(target) = &stage.target else {
            continue;
        };
        if stage.status == LocalCheckStatus::Failed {
            combined.status = LocalCheckStatus::Failed;
            combined.limitations.push(format!(
                "Base-revision test failed on the candidate checkout: {}",
                target.target
            ));
        }
        if stage.status == LocalCheckStatus::NoConfidence {
            combined.limitations.push(format!(
                "Base-revision test could not be verified: {}",
                target.target
            ));
        }
    }
    combined
}

fn select_performance_target(
    explicit: Option<LocalCheckTarget>,
    plan: Option<&EvidenceScopePlan>,
) -> (Option<LocalCheckTarget>, Option<String>) {
    if let Some(target) = explicit {
        return (Some(target), None);
    }
    let Some(plan) = plan else {
        return (None, None);
    };
    if let Some(candidate) = plan
        .candidates
        .iter()
        .find(|candidate| dedicated_performance_candidate(candidate))
    {
        return (Some(candidate_target(candidate)), None);
    }
    (
        None,
        Some(
            "Discovery found no dedicated performance workload; generic tests require explicit --perf-adapter and --perf-target selection"
                .into(),
        ),
    )
}

fn dedicated_performance_candidate(candidate: &EvidenceScopeCandidate) -> bool {
    if candidate.adapter == "go-bench" || candidate.name.is_some() {
        return true;
    }
    candidate
        .target
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|token| {
            matches!(
                token.to_ascii_lowercase().as_str(),
                "bench" | "benchmark" | "benchmarks" | "perf" | "performance" | "load"
            )
        })
}

fn candidate_target(candidate: &EvidenceScopeCandidate) -> LocalCheckTarget {
    LocalCheckTarget {
        adapter: candidate.adapter.clone(),
        target: candidate.target.clone(),
        name: candidate.name.clone(),
        source: format!("discovered:{}", candidate.id),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_runtime_stage(
    repo_path: &Path,
    operation: &str,
    target: Option<LocalCheckTarget>,
    samples: u8,
    warmups: u8,
    timeout_ms: u64,
    baseline_repo: Option<&Path>,
    discovery_error: Option<String>,
) -> LocalCheckStage {
    let started = Instant::now();
    let Some(target) = target else {
        return no_confidence_stage(
            started,
            None,
            discovery_error
                .unwrap_or_else(|| "No defensible runnable target matched this change".into()),
        );
    };
    match run_runtime(
        repo_path,
        operation,
        &target,
        samples,
        warmups,
        timeout_ms,
        baseline_repo,
    )
    .await
    {
        Ok(evidence) => {
            let status = runtime_stage_status(operation, &evidence);
            LocalCheckStage {
                status,
                duration_ms: elapsed_ms(started),
                target: Some(target),
                limitations: if operation == "run" && status == LocalCheckStatus::Passed {
                    Vec::new()
                } else {
                    evidence_limitations(&evidence)
                },
                evidence,
            }
        }
        Err(error) => no_confidence_stage(started, Some(target), error),
    }
}

pub async fn rerun_fix_correctness(
    repo_path: &Path,
    source: &LocalCheckReceipt,
    timeout_ms: u64,
) -> LocalCheckStage {
    let started = Instant::now();
    let repo_path = match repo_path.canonicalize() {
        Ok(path) => path,
        Err(error) => {
            return no_confidence_stage(
                started,
                source.stages.correctness.target.clone(),
                format!("The isolated fix checkout is unavailable: {error}"),
            );
        }
    };
    let mut independent = Vec::new();
    for original in source
        .independent_correctness
        .iter()
        .take(MAX_INDEPENDENT_TESTS)
    {
        if !matches!(
            original.stage.status,
            LocalCheckStatus::Passed | LocalCheckStatus::Failed
        ) {
            continue;
        }
        let Some(target) = &original.stage.target else {
            return no_confidence_stage(
                started,
                None,
                "The recorded base-revision test has no target to recheck".into(),
            );
        };
        let test = IndependentCorrectnessTarget {
            target: target.clone(),
            base_blob: original.base_blob.clone(),
        };
        independent.push(run_independent_correctness(&repo_path, test, timeout_ms).await);
    }
    let mut primary = run_runtime_stage(
        &repo_path,
        "run",
        source.stages.correctness.target.clone(),
        2,
        0,
        timeout_ms,
        None,
        Some("The source verification receipt has no correctness target to recheck".into()),
    )
    .await;
    if independent.is_empty() {
        return primary;
    }
    // A fix may only claim success when the original executed tests still have evidence.
    if primary.status == LocalCheckStatus::Passed
        && independent
            .iter()
            .any(|run| run.stage.status == LocalCheckStatus::NoConfidence)
    {
        primary.status = LocalCheckStatus::NoConfidence;
    }
    let mut combined = combine_correctness(&primary, &independent, elapsed_ms(started));
    combined.evidence["independent_correctness"] = json!(independent);
    combined
}

fn runtime_stage_status(operation: &str, evidence: &Value) -> LocalCheckStatus {
    if operation == "run" {
        return match evidence
            .get("terminal")
            .and_then(|value| value.get("exit_code"))
            .and_then(Value::as_i64)
        {
            Some(0) => LocalCheckStatus::Passed,
            Some(_) => LocalCheckStatus::Failed,
            None => LocalCheckStatus::NoConfidence,
        };
    }
    match evidence
        .get("verdict")
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("no_confidence")
    {
        "failed" | "regressed" | "rejected" => LocalCheckStatus::Failed,
        "captured" | "confirmed" | "passed" => LocalCheckStatus::Passed,
        "no_confidence" | "inconclusive" | "blocked" => LocalCheckStatus::NoConfidence,
        _ => LocalCheckStatus::Completed,
    }
}

fn evidence_limitations(evidence: &Value) -> Vec<String> {
    evidence
        .get("limitations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(ToOwned::to_owned)
        .take(12)
        .collect()
}

async fn run_runtime(
    repo_path: &Path,
    operation: &str,
    target: &LocalCheckTarget,
    samples: u8,
    warmups: u8,
    timeout_ms: u64,
    baseline_repo: Option<&Path>,
) -> Result<Value, String> {
    let cli = resolve_runtime_cli()?;
    let mut arguments = vec![
        cli.to_string_lossy().into_owned(),
        operation.into(),
        "--repo".into(),
        repo_path.to_string_lossy().into_owned(),
        "--adapter".into(),
        target.adapter.clone(),
        "--target".into(),
        target.target.clone(),
    ];
    if let Some(name) = target.name.as_ref() {
        arguments.extend(["--name".into(), name.clone()]);
    }
    arguments.extend(["--timeout-ms".into(), timeout_ms.to_string()]);
    if operation != "run" && operation != "preflight" {
        arguments.extend([
            "--samples".into(),
            samples.to_string(),
            "--warmups".into(),
            warmups.to_string(),
        ]);
    }
    if let Some(baseline) = baseline_repo {
        arguments.extend([
            "--baseline-repo".into(),
            baseline.to_string_lossy().into_owned(),
        ]);
    }
    arguments.push("--json".into());

    let mut command = Command::new(super::trex_preview::runtime_executable("node"));
    command
        .args(arguments)
        .current_dir(repo_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_clear();
    for name in ["PATH", "HOME", "TMPDIR", "LANG", "LC_ALL", "TERM", "USER"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env("CI", "1");
    let output = tokio::time::timeout(RUNTIME_DEADLINE, command.output())
        .await
        .map_err(|_| "Local runtime exceeded the 10 minute orchestration deadline".to_string())?
        .map_err(|error| runtime_start_error(error.kind()))?;
    if output.stdout.len() > MAX_RUNTIME_OUTPUT_BYTES
        || output.stderr.len() > MAX_RUNTIME_OUTPUT_BYTES
    {
        return Err("Local runtime output exceeded the evidence bound".into());
    }
    // Child stderr can contain checkout paths and arbitrary runner output.
    serde_json::from_slice(&output.stdout).map_err(|_| {
        let exit = output
            .status
            .code()
            .map_or_else(String::new, |code| format!(" (exit code {code})"));
        format!(
            "Local runtime output was not a valid JSON receipt{exit}. Verify the supported Node.js version and reinstall CodeVetter if the problem persists."
        )
    })
}

fn runtime_start_error(kind: std::io::ErrorKind) -> String {
    match kind {
        std::io::ErrorKind::NotFound => {
            "Node.js is unavailable. Install Node.js and ensure that node is on CodeVetter’s PATH."
        }
        std::io::ErrorKind::PermissionDenied => {
            "Could not start Node.js. Verify that node on CodeVetter’s PATH is executable."
        }
        _ => "Could not start the local Node.js runtime.",
    }
    .into()
}

fn resolve_runtime_cli() -> Result<PathBuf, String> {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/runtime-failure-capsule/cli.mjs");
    if source.is_file() {
        return source
            .canonicalize()
            .map_err(|_| "Could not resolve the local runtime source file.".into());
    }
    let executable = std::env::current_exe()
        .map_err(|_| "Could not locate the current CodeVetter executable.")?;
    crate::commands::performance_bridge::resolve_packaged_cli_path(&executable)
}

#[allow(clippy::too_many_arguments)]
fn optimization_stage(
    repo_path: &Path,
    diff_range: &str,
    task: &str,
    correctness_target: Option<&LocalCheckTarget>,
    target: Option<LocalCheckTarget>,
    baseline_repo: Option<&Path>,
    performance: &LocalCheckStage,
    samples: u8,
    warmups: u8,
    timeout_ms: u64,
    spec_paths: &[PathBuf],
    selected_requirement_ids: &[String],
) -> LocalCheckStage {
    let Some(target) = target else {
        return LocalCheckStage {
            status: LocalCheckStatus::NoConfidence,
            duration_ms: 0,
            target: None,
            evidence: json!({"next_action": null}),
            limitations: vec!["Optimization requires a qualified performance target".into()],
        };
    };
    if baseline_repo.is_some() {
        let status = match performance.status {
            LocalCheckStatus::Passed => LocalCheckStatus::Passed,
            LocalCheckStatus::Failed => LocalCheckStatus::Failed,
            _ => LocalCheckStatus::NoConfidence,
        };
        let limitations = if status == LocalCheckStatus::NoConfidence {
            performance
                .evidence
                .get("verdict")
                .and_then(|value| value.get("reason"))
                .and_then(Value::as_str)
                .map(|reason| vec![format!("Paired optimization is inconclusive: {reason}")])
                .unwrap_or_else(|| {
                    vec!["Paired optimization produced no defensible conclusion".into()]
                })
        } else {
            Vec::new()
        };
        return LocalCheckStage {
            status,
            duration_ms: 0,
            target: Some(target),
            evidence: json!({
                "mode": "paired_verification",
                "performance_verdict": performance.evidence.get("verdict")
            }),
            limitations,
        };
    }
    let command = render_candidate_command(
        repo_path,
        diff_range,
        task,
        correctness_target,
        &target,
        samples,
        warmups,
        timeout_ms,
        spec_paths,
        selected_requirement_ids,
    );
    LocalCheckStage {
        status: if matches!(performance.status, LocalCheckStatus::Passed | LocalCheckStatus::Completed) {
            LocalCheckStatus::Ready
        } else {
            LocalCheckStatus::NoConfidence
        },
        duration_ms: 0,
        target: Some(target),
        evidence: json!({
            "mode": "agent_handoff",
            "next_action": "Have a coding agent make one bounded performance edit in an isolated clean checkout, then run paired verification.",
            "candidate_command": command,
            "owner_checkout_mutated": false
        }),
        limitations: vec![
            "CodeVetter diagnoses and verifies optimization candidates; it does not silently edit the selected checkout.".into(),
        ],
    }
}

fn render_candidate_command(
    repo_path: &Path,
    diff_range: &str,
    task: &str,
    correctness_target: Option<&LocalCheckTarget>,
    target: &LocalCheckTarget,
    samples: u8,
    warmups: u8,
    timeout_ms: u64,
    spec_paths: &[PathBuf],
    selected_requirement_ids: &[String],
) -> String {
    let correctness = correctness_target
        .map(|selected| {
            let name = selected
                .name
                .as_ref()
                .map(|value| format!(" --test-name {}", shell_token(value)))
                .unwrap_or_default();
            format!(
                " --test-adapter {} --test-target {}{}",
                shell_token(&selected.adapter),
                shell_token(&selected.target),
                name
            )
        })
        .unwrap_or_default();
    let performance_name = target
        .name
        .as_ref()
        .map(|value| format!(" --perf-name {}", shell_token(value)))
        .unwrap_or_default();
    let specs = spec_paths
        .iter()
        .map(|path| format!(" --spec {}", shell_token(&path.to_string_lossy())))
        .collect::<String>();
    let requirements = selected_requirement_ids
        .iter()
        .map(|id| format!(" --requirement {}", shell_token(id)))
        .collect::<String>();
    let (base, separator) = diff_range
        .split_once("...")
        .map(|(base, _)| (base, "..."))
        .or_else(|| diff_range.split_once("..").map(|(base, _)| (base, "..")))
        .expect("resolved review comparison");
    format!(
        "codevetter check --repo <candidate-worktree> --range {} --task {} --agent {}{}{}{} --perf-adapter {} --perf-target {}{} --baseline-repo {} --samples {} --warmups {} --timeout-ms {}",
        shell_token(&format!("{base}{separator}HEAD")),
        shell_token(task),
        crate::agent::DEFAULT_AGENT_EXECUTOR,
        correctness,
        specs,
        requirements,
        shell_token(&target.adapter),
        shell_token(&target.target),
        performance_name,
        shell_token(&repo_path.to_string_lossy()),
        samples,
        warmups,
        timeout_ms
    )
}

fn shell_token(value: &str) -> String {
    if value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'-' | b'_' | b':')
    }) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn no_confidence_stage(
    started: Instant,
    target: Option<LocalCheckTarget>,
    limitation: String,
) -> LocalCheckStage {
    LocalCheckStage {
        status: LocalCheckStatus::NoConfidence,
        duration_ms: elapsed_ms(started),
        target,
        evidence: json!({"verdict": {"status": "no_confidence"}}),
        limitations: vec![limitation],
    }
}

fn progress_for_stage(stage: &'static str, result: &LocalCheckStage) -> LocalCheckProgress {
    LocalCheckProgress {
        stage,
        state: status_name(result.status),
    }
}

fn status_name(status: LocalCheckStatus) -> &'static str {
    match status {
        LocalCheckStatus::Passed => "passed",
        LocalCheckStatus::Completed => "completed",
        LocalCheckStatus::Skipped => "skipped",
        LocalCheckStatus::Ready => "ready",
        LocalCheckStatus::NeedsAttention => "needs_attention",
        LocalCheckStatus::Failed => "failed",
        LocalCheckStatus::NoConfidence => "no_confidence",
    }
}

fn verdict_name(verdict: LocalCheckVerdict) -> &'static str {
    match verdict {
        LocalCheckVerdict::PassedWithLimits => "passed_with_limits",
        LocalCheckVerdict::NeedsAttention => "needs_attention",
        LocalCheckVerdict::Failed => "failed",
        LocalCheckVerdict::NoConfidence => "no_confidence",
    }
}

fn tests_only_verdict(
    correctness: &LocalCheckStage,
    independent: &[IndependentCorrectnessRun],
) -> LocalCheckVerdict {
    match correctness.status {
        LocalCheckStatus::Failed => LocalCheckVerdict::Failed,
        LocalCheckStatus::Passed
            if independent
                .iter()
                .all(|run| run.stage.status == LocalCheckStatus::Passed) =>
        {
            LocalCheckVerdict::PassedWithLimits
        }
        _ => LocalCheckVerdict::NoConfidence,
    }
}

fn aggregate_verdict(stages: &LocalCheckStages) -> LocalCheckVerdict {
    let statuses = [
        stages.review.status,
        stages.correctness.status,
        stages.performance.status,
        stages.optimization.status,
    ];
    if statuses.contains(&LocalCheckStatus::Failed) {
        LocalCheckVerdict::Failed
    } else if statuses.contains(&LocalCheckStatus::NeedsAttention) {
        LocalCheckVerdict::NeedsAttention
    } else if statuses.contains(&LocalCheckStatus::NoConfidence)
        || stages.review.status == LocalCheckStatus::Skipped
        || stages.correctness.status == LocalCheckStatus::Skipped
    {
        LocalCheckVerdict::NoConfidence
    } else {
        LocalCheckVerdict::PassedWithLimits
    }
}

fn skipped_performance_stage() -> LocalCheckStage {
    skipped_stage(
        "explicit_skip_performance",
        "Performance deliberately skipped; no performance or optimization result is claimed",
    )
}

fn skipped_stage(reason: &str, limitation: &str) -> LocalCheckStage {
    LocalCheckStage {
        status: LocalCheckStatus::Skipped,
        duration_ms: 0,
        target: None,
        evidence: serde_json::json!({
            "schema_version": "codevetter.skipped-check-stage/v1",
            "status": "skipped",
            "reason": reason,
        }),
        limitations: vec![limitation.into()],
    }
}

fn collect_limitations(stages: &LocalCheckStages) -> Vec<String> {
    [
        &stages.review,
        &stages.correctness,
        &stages.performance,
        &stages.optimization,
    ]
    .into_iter()
    .flat_map(|stage| stage.limitations.clone())
    .take(24)
    .collect()
}

fn default_app_data_dir() -> Result<PathBuf, String> {
    if let Some(override_dir) = std::env::var_os("CODEVETTER_APP_DATA_DIR") {
        return Ok(PathBuf::from(override_dir));
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").ok_or_else(|| "HOME is unavailable".to_string())?;
        Ok(PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("com.codevetter.desktop"))
    }
    #[cfg(target_os = "windows")]
    {
        let app_data =
            std::env::var_os("APPDATA").ok_or_else(|| "APPDATA is unavailable".to_string())?;
        Ok(PathBuf::from(app_data).join("com.codevetter.desktop"))
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            return Ok(PathBuf::from(data_home).join("com.codevetter.desktop"));
        }
        let home = std::env::var_os("HOME").ok_or_else(|| "HOME is unavailable".to_string())?;
        Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("com.codevetter.desktop"))
    }
}

fn short_sha(value: &str) -> &str {
    value.get(..12).unwrap_or(value)
}

fn elapsed_ms(started: Instant) -> u64 {
    started.elapsed().as_millis() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_inaccessible_node_has_package_independent_setup_guidance() {
        use std::io::ErrorKind;

        let missing = runtime_start_error(ErrorKind::NotFound);
        assert!(missing.contains("Install Node.js") && missing.contains("PATH"));
        let inaccessible = runtime_start_error(ErrorKind::PermissionDenied);
        assert!(inaccessible.contains("executable") && inaccessible.contains("PATH"));
    }

    #[test]
    fn local_usage_requires_opt_in_and_proven_test_execution() {
        use super::super::{
            native_settings::LOCAL_CHECK_USAGE_SETTING, ops_status::inspect_ops_status,
        };

        let directory = tempfile::tempdir().unwrap();
        let connection = db::init_db(directory.path().to_path_buf()).unwrap();
        let mut stage = LocalCheckStage {
            status: LocalCheckStatus::Failed,
            duration_ms: 100,
            target: Some(LocalCheckTarget {
                adapter: "node-test".into(),
                target: "test/widget.test.js".into(),
                name: Some("widget".into()),
                source: "explicit".into(),
            }),
            evidence: serde_json::json!({
                "terminal": {"status": "exited"},
                "capture": {
                    "truncated": false,
                    "selection": {
                        "complete": true,
                        "counts": {"cancelled": 0},
                        "matched": {"tests": 1, "failed": 1}
                    }
                }
            }),
            limitations: vec![],
        };
        record_check_usage(&connection, &stage, false).unwrap();
        let read_usage = || {
            inspect_ops_status(Some(&connection), 7)
                .unwrap()
                .local_check_usage
                .unwrap()
        };
        assert_eq!(read_usage().user_checks, 0);
        assert!(!read_usage().enabled);

        db::queries::set_preference(&connection, LOCAL_CHECK_USAGE_SETTING, "true").unwrap();
        record_check_usage(&connection, &stage, false).unwrap();
        record_check_usage(&connection, &stage, true).unwrap();
        stage.evidence["capture"]["selection"]["matched"] = serde_json::json!({"tests": 0});
        record_check_usage(&connection, &stage, false).unwrap();
        stage.target.as_mut().unwrap().adapter = "vitest".into();
        stage.evidence["capture"]["selection"] = serde_json::json!({"executed_tests": 0});
        record_check_usage(&connection, &stage, false).unwrap();
        stage.evidence["capture"]["selection"] = serde_json::json!({"executed_tests": 1});
        record_check_usage(&connection, &stage, false).unwrap();
        stage.evidence["capture"]["truncated"] = serde_json::json!(true);
        record_check_usage(&connection, &stage, false).unwrap();
        assert_eq!(read_usage().user_checks, 2);
        assert_eq!(read_usage().qa_checks, 1);
    }

    fn review_finding(severity: &str, confidence: f64, path: &str, state: &str) -> Value {
        serde_json::json!({
            "severity": severity,
            "confidence": confidence,
            "filePath": path,
            "qualification": { "state": state },
        })
    }

    #[test]
    fn qualified_confident_medium_runtime_finding_is_actionable() {
        assert!(
            crate::commands::review_intent::is_actionable_review_finding(&review_finding(
                "medium",
                1.0,
                "src/duration.ts",
                "qualified"
            ))
        );
        assert!(
            crate::commands::review_intent::is_actionable_review_finding(&review_finding(
                "high",
                0.1,
                "a.test.ts",
                "unqualified"
            ))
        );
        assert!(
            crate::commands::review_intent::is_actionable_review_finding(&review_finding(
                "critical", 0.0, "", "stale"
            ))
        );
    }

    #[test]
    fn shipped_code_paths_that_resemble_tests_remain_actionable() {
        for path in [
            "src/contest.ts",
            "src/contests/score.ts",
            "src/features/ABTests/index.ts",
            "apps/macos/Sources/Latest.swift",
            "apps/macos/Sources/Contest.swift",
            "apps/macos/Sources/Network/SpeedTest.swift",
            "apps/macos/Sources/Features/ABTests/Probe.swift",
            "MyApp/Features/ABTests/Probe.swift",
            "MyApp/Screens/ABTests/VariantView.swift",
            "apps/ios/MyApp/SpeedTests/Meter.swift",
            "MyApp/features/ABTests/Probe.swift",
            "src/testing/harness.ts",
            "crates/core/src/latest.rs",
            "apps/macos/Sources/AttestationView.swift",
        ] {
            assert!(
                crate::commands::review_intent::is_actionable_review_finding(&review_finding(
                    "medium",
                    0.9,
                    path,
                    "qualified"
                )),
                "{path}"
            );
        }
    }

    #[test]
    fn medium_findings_stay_advisory_on_tests_low_confidence_or_unqualified_anchor() {
        for finding in [
            review_finding("medium", 1.0, "src/duration.test.ts", "qualified"),
            review_finding("medium", 1.0, "tests/access.rs", "qualified"),
            review_finding("medium", 1.0, "pkg/store_test.go", "qualified"),
            review_finding("medium", 1.0, "src/module/tests.rs", "qualified"),
            review_finding("medium", 1.0, "app/tests.py", "qualified"),
            review_finding("medium", 1.0, "app/conftest.py", "qualified"),
            review_finding("medium", 1.0, "cypress/e2e/login.cy.ts", "qualified"),
            review_finding("medium", 1.0, "e2e/checkout.e2e.ts", "qualified"),
            review_finding("medium", 1.0, "web/__tests__/list.tsx", "qualified"),
            review_finding("medium", 1.0, "__tests__/list.tsx", "qualified"),
            review_finding("medium", 1.0, "src/commands/semantic_tests.rs", "qualified"),
            review_finding(
                "medium",
                1.0,
                "apps/macos/CodeVetterUITests/CodeVetterUITests.swift",
                "qualified",
            ),
            review_finding("medium", 1.0, "Tests/AppTests/FlowTest.swift", "qualified"),
            review_finding("medium", 1.0, "QA/LoginTests.swift", "qualified"),
            review_finding(
                "medium",
                1.0,
                "packages/e2e-tests/src/checkout.ts",
                "qualified",
            ),
            review_finding(
                "medium",
                1.0,
                "crates/foo/integration_tests/helpers.rs",
                "qualified",
            ),
            review_finding("medium", 1.0, "src/unit_tests/util.py", "qualified"),
            review_finding(
                "medium",
                1.0,
                "src/Payments.Tests/RefundService.cs",
                "qualified",
            ),
            review_finding(
                "medium",
                1.0,
                "src/Payments.UnitTests/RefundServiceTests.cs",
                "qualified",
            ),
            review_finding(
                "medium",
                1.0,
                "src/Payments.IntegrationTests/Flow.cs",
                "qualified",
            ),
            review_finding(
                "medium",
                1.0,
                "src/IntegrationTests/checkout.ts",
                "qualified",
            ),
            review_finding("medium", 1.0, "MyAppTests/Flow.swift", "qualified"),
            review_finding(
                "medium",
                1.0,
                "apps/ios/MyAppTests/Support.swift",
                "qualified",
            ),
            review_finding(
                "medium",
                1.0,
                "ios/MyAppTests/LoginTests.swift",
                "qualified",
            ),
            review_finding("medium", 1.0, "lib/parser_spec.rb", "qualified"),
            review_finding("medium", 1.0, "   ", "qualified"),
            review_finding("medium", 0.5, "src/duration.ts", "qualified"),
            review_finding("medium", 1.0, "src/duration.ts", "unqualified"),
            review_finding("low", 1.0, "src/duration.ts", "qualified"),
            serde_json::json!({ "severity": "medium", "filePath": "src/a.ts" }),
        ] {
            assert!(
                !crate::commands::review_intent::is_actionable_review_finding(&finding),
                "{finding}"
            );
        }
    }

    #[test]
    fn medium_runtime_finding_moves_completed_review_to_needs_attention() {
        let evidence = |findings: Value| {
            serde_json::json!({
                "review_status": "completed",
                "review_readiness": { "status": "ready" },
                "findings": findings,
            })
        };
        let flagged = review_stage_from_evidence(
            Instant::now(),
            evidence(serde_json::json!([review_finding(
                "medium",
                0.9,
                "list-client.ts",
                "qualified"
            )])),
        );
        assert_eq!(flagged.status, LocalCheckStatus::NeedsAttention);
        let advisory = review_stage_from_evidence(
            Instant::now(),
            evidence(serde_json::json!([review_finding(
                "medium",
                1.0,
                "list-client.test.ts",
                "qualified"
            )])),
        );
        assert_eq!(advisory.status, LocalCheckStatus::Completed);
    }

    #[tokio::test]
    async fn verification_learning_correctness_selection_survives_preflight_and_persistence() {
        let repo = super::super::evidence_scope::tests::learning_repository();
        std::fs::write(
            repo.path().join("src/risky.mjs"),
            "export function persist() { requireAuth(); writeFile('state','updated'); }",
        )
        .unwrap();
        assert!(std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-am",
                "Changed persistence"
            ])
            .current_dir(repo.path())
            .output()
            .unwrap()
            .status
            .success());
        let mut input = LocalCheckInput {
            repo_path: repo.path().into(),
            change: "HEAD~1..HEAD".into(),
            expected_source: None,
            task: "Preserve persistence".into(),
            standards_pack: None,
            standards_context: None,
            spec_paths: vec![],
            selected_requirement_ids: vec![],
            review_agent: "codex".into(),
            test_target: None,
            base_test_targets: Vec::new(),
            performance_target: None,
            skip_performance: true,
            tests_only: false,
            baseline_repo_path: None,
            samples: 2,
            warmups: 0,
            timeout_ms: 100,
        };
        let prepared = prepare_local_check(&input).await.unwrap();
        let selection = prepared.correctness_selection.unwrap();
        let CorrectnessSelection::Discovered {
            plan_id, candidate, ..
        } = &selection
        else {
            panic!("discovered selection");
        };
        assert_eq!(candidate.target, "tests/zz-risky.test.mjs");
        assert_eq!(candidate.check_priority.as_ref().unwrap().score, 6);
        assert_eq!(plan_id, &prepared.test_plan.unwrap().plan_id);
        let preflight = preflight_local_check(&input).await.unwrap();
        assert_eq!(preflight.correctness_selection.as_ref(), Some(&selection));
        let connection = rusqlite::Connection::open_in_memory().unwrap();
        crate::db::verification_workbench_schema::run_migration(&connection).unwrap();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/surface-parity/local-check-v1.json"
        ))
        .unwrap();
        let mut receipt: LocalCheckReceipt =
            serde_json::from_value(fixture["canonical_receipt"].clone()).unwrap();
        assert!(
            receipt.correctness_selection.is_none(),
            "archived receipts remain readable"
        );
        receipt.correctness_selection = Some(selection);
        persist_local_check_receipt(&connection, &receipt).unwrap();
        let saved =
            get_local_check_receipt(&connection, &receipt.repo_path, &receipt.run_id).unwrap();
        assert_eq!(saved.correctness_selection, receipt.correctness_selection);
        let explicit = LocalCheckTarget {
            adapter: "node-test".into(),
            target: "tests/a00.test.mjs".into(),
            name: None,
            source: "explicit".into(),
        };
        input.test_target = Some(explicit.clone());
        let preflight = preflight_local_check(&input).await.unwrap();
        assert_eq!(preflight.correctness_target, Some(explicit.clone()));
        assert_eq!(
            preflight.correctness_selection,
            Some(CorrectnessSelection::Explicit { target: explicit })
        );
    }

    #[test]
    fn executable_preflight_requires_a_versioned_ready_receipt() {
        assert!(!runtime_prerequisites_ready(None));
        for receipt in [
            json!({}),
            json!({"status": "ready"}),
            json!({"schema_version": "runtime-prerequisite-preflight/v1", "status": "unavailable"}),
        ] {
            assert!(!runtime_prerequisites_ready(Some(&receipt)));
        }
        assert!(runtime_prerequisites_ready(Some(&json!({
            "schema_version": "runtime-prerequisite-preflight/v1", "status": "ready"
        }))));
    }

    fn stage(status: LocalCheckStatus) -> LocalCheckStage {
        LocalCheckStage {
            status,
            duration_ms: 0,
            target: None,
            evidence: json!({}),
            limitations: Vec::new(),
        }
    }

    #[test]
    fn failed_execution_wins_over_review_attention() {
        let stages = LocalCheckStages {
            review: stage(LocalCheckStatus::NeedsAttention),
            correctness: stage(LocalCheckStatus::Failed),
            performance: stage(LocalCheckStatus::Passed),
            optimization: stage(LocalCheckStatus::Ready),
        };
        assert_eq!(aggregate_verdict(&stages), LocalCheckVerdict::Failed);
    }

    #[test]
    fn explicit_skip_is_not_performance_proof_and_preserves_required_checks() {
        let mut stages = LocalCheckStages {
            review: stage(LocalCheckStatus::Completed),
            correctness: stage(LocalCheckStatus::Passed),
            performance: skipped_performance_stage(),
            optimization: skipped_performance_stage(),
        };
        assert_eq!(stages.performance.evidence["status"], "skipped");
        assert_eq!(stages.performance.status, LocalCheckStatus::Skipped);
        assert_eq!(
            serde_json::to_value(&stages.performance).unwrap()["status"],
            "skipped"
        );
        assert_eq!(
            runtime_stage_review_context("performance", &stages.performance)["evidence_status"],
            "skipped"
        );
        assert!(stages.performance.target.is_none());
        assert_eq!(
            aggregate_verdict(&stages),
            LocalCheckVerdict::PassedWithLimits
        );
        stages.correctness.status = LocalCheckStatus::Failed;
        assert_eq!(aggregate_verdict(&stages), LocalCheckVerdict::Failed);
        stages.correctness.status = LocalCheckStatus::Passed;
        stages.review.status = LocalCheckStatus::NoConfidence;
        assert_eq!(aggregate_verdict(&stages), LocalCheckVerdict::NoConfidence);
        stages.review.status = LocalCheckStatus::Skipped;
        assert_eq!(aggregate_verdict(&stages), LocalCheckVerdict::NoConfidence);
    }

    #[test]
    fn missing_performance_is_explicit_no_confidence() {
        let stages = LocalCheckStages {
            review: stage(LocalCheckStatus::Completed),
            correctness: stage(LocalCheckStatus::Passed),
            performance: stage(LocalCheckStatus::NoConfidence),
            optimization: stage(LocalCheckStatus::NoConfidence),
        };
        assert_eq!(aggregate_verdict(&stages), LocalCheckVerdict::NoConfidence);
    }

    #[test]
    fn review_only_spec_coverage_cannot_preserve_a_passing_verdict() {
        let coverage: SpecCoverageReceipt = serde_json::from_value(json!({
            "schema_version": "codevetter.spec-coverage/v1",
            "head_sha": "a".repeat(40),
            "sources": [],
            "requirements": [],
            "summary": {
                "total_requirements": 2,
                "review_input_requirements": 2,
                "selected_for_execution": 0,
                "verified": 0,
                "contradicted": 0,
                "review_only": 2,
                "unverified": 0,
                "review_input_coverage_percent": 100,
                "executable_evidence_coverage_percent": 0,
                "verified_coverage_percent": 0
            },
            "limitations": []
        }))
        .expect("coverage");
        assert_eq!(
            apply_spec_confidence(LocalCheckVerdict::PassedWithLimits, Some(&coverage)),
            LocalCheckVerdict::NoConfidence
        );
        assert_eq!(
            apply_spec_confidence(LocalCheckVerdict::Failed, Some(&coverage)),
            LocalCheckVerdict::Failed
        );
    }

    #[test]
    fn runtime_target_requires_an_existing_contained_regular_file() {
        let directory = tempfile::tempdir().expect("repo");
        let repo = directory.path().canonicalize().expect("canonical repo");
        let mut target = LocalCheckTarget {
            adapter: "node-test".into(),
            target: "absent.test.mjs".into(),
            name: None,
            source: "explicit".into(),
        };
        assert!(validate_target_file(&repo, &target).is_err());
        std::fs::write(repo.join("valid.test.mjs"), "").expect("test file");
        target.target = "valid.test.mjs".into();
        assert!(validate_target_file(&repo, &target).is_ok());
        std::fs::create_dir(repo.join("directory.test.mjs")).expect("directory");
        target.target = "directory.test.mjs".into();
        assert!(validate_target_file(&repo, &target).is_err());
        #[cfg(unix)]
        {
            let outside = tempfile::NamedTempFile::new().expect("outside");
            std::os::unix::fs::symlink(outside.path(), repo.join("escape.test.mjs"))
                .expect("symlink");
            target.target = "escape.test.mjs".into();
            assert!(validate_target_file(&repo, &target).is_err());
        }
    }

    #[test]
    fn rejects_unsafe_relative_targets() {
        let target = LocalCheckTarget {
            adapter: "node-test".into(),
            target: "../outside.test.mjs".into(),
            name: None,
            source: "explicit".into(),
        };
        assert!(validate_target(&target, false).is_err());
    }

    #[test]
    fn passing_correctness_exit_is_passed_even_when_failure_diagnosis_is_empty() {
        let evidence = json!({
            "terminal": {"status": "exited", "exit_code": 0},
            "verdict": {"status": "no_confidence"}
        });
        assert_eq!(
            runtime_stage_status("run", &evidence),
            LocalCheckStatus::Passed
        );
    }

    #[test]
    fn runtime_evidence_is_bounded_and_keeps_no_confidence_distinct_from_failure() {
        let mut source = stage(LocalCheckStatus::NoConfidence);
        source.duration_ms = 42;
        source.limitations = vec![format!("{} unavailable", "x".repeat(2_000))];
        let context = runtime_stage_review_context("correctness", &source);

        assert_eq!(context["evidence_status"], "no_confidence");
        assert_eq!(context["pass"], false);
        assert_eq!(context["duration_ms"], 42);
        assert!(context["notes"]
            .as_str()
            .is_some_and(|notes| notes.len() <= 1_000));
    }

    #[test]
    fn candidate_handoff_preserves_task_and_exact_scopes() {
        let correctness = LocalCheckTarget {
            adapter: "node-test".into(),
            target: "test/parser.test.mjs".into(),
            name: None,
            source: "explicit".into(),
        };
        let performance = LocalCheckTarget {
            adapter: "node-test".into(),
            target: "test/parser.performance.test.mjs".into(),
            name: None,
            source: "explicit".into(),
        };
        let command = render_candidate_command(
            Path::new("/tmp/baseline"),
            &format!("{}..{}", "a".repeat(40), "b".repeat(40)),
            "Preserve parser output",
            Some(&correctness),
            &performance,
            3,
            1,
            30_000,
            &[PathBuf::from("docs/parser.md")],
            &["parser-output-stable".into()],
        );
        assert!(command.contains("--task 'Preserve parser output'"));
        assert!(command.contains("--agent codex"));
        assert!(command.contains(&format!("--range {}..HEAD", "a".repeat(40))));
        assert!(command.contains("--test-target test/parser.test.mjs"));
        assert!(command.contains("--perf-target test/parser.performance.test.mjs"));
        assert!(command.contains("--spec docs/parser.md"));
        assert!(command.contains("--requirement parser-output-stable"));
        assert!(command.contains("--baseline-repo /tmp/baseline"));
    }

    #[test]
    fn review_task_includes_cited_specs_without_calling_them_proof() {
        let repo = tempfile::tempdir().expect("repo");
        let docs = repo.path().join("docs");
        std::fs::create_dir_all(&docs).expect("docs");
        std::fs::write(
            docs.join("product.md"),
            "### Requirement: account-lockout\nLock after five failed attempts.\n",
        )
        .expect("spec");
        let packet = super::super::spec_coverage::load_spec_packet(
            repo.path(),
            &[PathBuf::from("docs/product.md")],
        )
        .expect("packet")
        .expect("some packet");
        let task = compose_review_task("Preserve authentication", Some(&packet));
        assert!(task.starts_with("Preserve authentication"));
        assert!(task.contains("[account-lockout] docs/product.md:1"));
        assert!(task.contains("not executable proof"));
    }

    #[test]
    fn automatic_performance_requires_a_dedicated_workload() {
        let candidate = |target: &str, adapter: &str, name: Option<&str>| EvidenceScopeCandidate {
            id: format!("scope-{target}"),
            adapter: adapter.into(),
            target: target.into(),
            name: name.map(ToOwned::to_owned),
            reason: "fixture".into(),
            source_paths: Vec::new(),
            confidence_milli: 900,
            check_priority: None,
            testing_supported: true,
            performance_supported: true,
        };
        assert!(!dedicated_performance_candidate(&candidate(
            "test/parser.test.ts",
            "vitest",
            None,
        )));
        assert!(dedicated_performance_candidate(&candidate(
            "test/parser.performance.test.ts",
            "vitest",
            None,
        )));
        assert!(dedicated_performance_candidate(&candidate(
            "benchmark_test.go",
            "go-bench",
            Some("BenchmarkParse"),
        )));
    }

    #[test]
    fn explicit_performance_target_bypasses_discovery_filter() {
        let explicit = LocalCheckTarget {
            adapter: "vitest".into(),
            target: "test/parser.test.ts".into(),
            name: None,
            source: "explicit".into(),
        };
        let (selected, limitation) = select_performance_target(Some(explicit.clone()), None);
        assert_eq!(selected, Some(explicit));
        assert!(limitation.is_none());
    }

    #[test]
    fn progress_names_are_stable_and_machine_bounded() {
        assert_eq!(
            progress_for_stage("review", &stage(LocalCheckStatus::NeedsAttention)),
            LocalCheckProgress {
                stage: "review",
                state: "needs_attention",
            }
        );
        assert_eq!(
            verdict_name(LocalCheckVerdict::PassedWithLimits),
            "passed_with_limits"
        );
    }

    #[test]
    fn inconclusive_paired_performance_is_no_confidence() {
        let evidence = json!({"verdict": {"status": "inconclusive"}});
        assert_eq!(
            runtime_stage_status("verify-paired-optimization", &evidence),
            LocalCheckStatus::NoConfidence
        );
    }

    #[test]
    fn persisted_local_checks_round_trip_in_reverse_chronological_order() {
        let connection = rusqlite::Connection::open_in_memory().expect("database");
        crate::db::schema::run_migrations(&connection).expect("schema");
        let receipt = |run_id: &str, repo_path: &str, ran_at: &str| LocalCheckReceipt {
            independent_correctness: Vec::new(),
            schema_version: "codevetter.local-check/v1".into(),
            request_id: None,
            correctness_selection: None,
            run_id: run_id.into(),
            ran_at: ran_at.into(),
            repo_path: repo_path.into(),
            task: format!("Verify {run_id}"),
            standards_pack: None,
            source: TrexSourceReceipt {
                kind: super::super::trex_preview::TrexChangeKind::Range,
                input: "main...HEAD".into(),
                base_sha: "a".repeat(40),
                head_sha: "b".repeat(40),
                commits: vec!["b".repeat(40)],
                changed_paths: vec!["src/main.rs".into()],
            },
            stages: LocalCheckStages {
                review: stage(LocalCheckStatus::Completed),
                correctness: stage(LocalCheckStatus::Passed),
                performance: stage(LocalCheckStatus::NoConfidence),
                optimization: stage(LocalCheckStatus::NoConfidence),
            },
            spec_coverage: None,
            verdict: LocalCheckVerdict::PassedWithLimits,
            limitations: vec!["Fixture limitation".into()],
        };
        persist_local_check_receipt(
            &connection,
            &receipt("run-old", "/tmp/repo", "2026-08-30T00:00:00Z"),
        )
        .expect("old receipt");
        persist_local_check_receipt(
            &connection,
            &receipt("run-new", "/tmp/repo", "2026-08-31T00:00:00Z"),
        )
        .expect("new receipt");
        persist_local_check_receipt(
            &connection,
            &receipt("run-other", "/tmp/other", "2026-09-01T00:00:00Z"),
        )
        .expect("other receipt");

        let rows =
            list_local_check_receipts(&connection, Some("/tmp/repo"), 10).expect("stored history");
        assert_eq!(
            rows.iter()
                .map(|row| row.run_id.as_str())
                .collect::<Vec<_>>(),
            vec!["run-new", "run-old"]
        );
        assert_eq!(rows[0].limitations, vec!["Fixture limitation"]);
    }
}
