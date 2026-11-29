//! Deterministic intent diagnostics for completed reviews.
//!
//! This projection explains what evidence exists around the operator's stated
//! goal. It never closes intent automatically: only an explicit human
//! disposition may make that product claim.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

pub const REVIEW_INTENT_DIAGNOSTIC_SCHEMA: &str = "codevetter.review-intent-diagnostic/v1";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ReviewIntentDiagnostic {
    pub schema_version: String,
    pub intent: IntentCapture,
    pub changed_surfaces: Vec<String>,
    pub signals: IntentSignals,
    pub gaps: Vec<String>,
    pub timeline: Vec<IntentTimelineItem>,
    pub closure: IntentClosure,
    pub limitations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IntentCapture {
    pub summary: String,
    pub status: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IntentSignals {
    pub changed_paths: usize,
    pub findings: usize,
    pub high_risk_findings: usize,
    pub actionable_findings: usize,
    pub qa_runs: usize,
    pub passed_qa_runs: usize,
    pub failed_qa_runs: usize,
    pub unqualified_qa_runs: usize,
    pub qa_artifacts: usize,
    pub complete_review_coverage: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IntentTimelineItem {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IntentClosure {
    pub status: String,
    pub reason: String,
    pub requires_human_disposition: bool,
}

/// Minimum reviewer confidence for a medium finding to require disposition.
const MEDIUM_FINDING_ACTIONABLE_CONFIDENCE: f64 = 0.8;

/// Shared actionability rule for the review intent diagnostic and the local
/// check verdict. Critical and high findings always require disposition. A
/// medium finding also does when it is source-qualified, confident, and
/// anchored in shipped code: reviewers routinely rate real task violations
/// (coercion, dropped arguments, identity loss) as medium, and treating them
/// as advisory hid confirmed defects behind `passed_with_limits` (#458).
/// Medium findings on test files stay advisory; they describe coverage.
pub fn is_actionable_review_finding(finding: &Value) -> bool {
    match finding.get("severity").and_then(Value::as_str) {
        Some("critical" | "high") => true,
        Some("medium") => {
            let qualified = finding
                .pointer("/qualification/state")
                .and_then(Value::as_str)
                == Some("qualified");
            let confident = finding
                .get("confidence")
                .and_then(Value::as_f64)
                .is_some_and(|confidence| confidence >= MEDIUM_FINDING_ACTIONABLE_CONFIDENCE);
            let shipped_code = finding
                .get("filePath")
                .and_then(Value::as_str)
                .is_some_and(|path| !path.trim().is_empty() && !is_test_file_path(path));
            qualified && confident && shipped_code
        }
        _ => false,
    }
}

fn is_test_file_path(path: &str) -> bool {
    let mut segments = path.trim_start_matches("./").rsplit('/').peekable();
    let file_name = segments.next().unwrap_or_default();
    let name = file_name.to_ascii_lowercase();
    let is_swift = name.ends_with(".swift");
    let stem = name
        .rsplit_once('.')
        .map_or(name.as_str(), |(stem, _)| stem);
    while let Some(segment) = segments.next() {
        let lower = segment.to_ascii_lowercase();
        let conventional_test_directory = matches!(
            lower.as_str(),
            "test" | "tests" | "spec" | "__tests__" | "__mocks__" | "fixtures"
        ) || [
            "_tests",
            "-tests",
            ".tests",
            "unittests",
            "integrationtests",
            "e2etests",
            "functionaltests",
            "uitests",
        ]
        .into_iter()
        .any(|suffix| lower.ends_with(suffix));
        if conventional_test_directory {
            return true;
        }
        if is_swift
            && (is_xcode_test_target(segment, segments.peek().copied())
                || (lower == "qa" && (stem.ends_with("test") || stem.ends_with("tests"))))
        {
            return true;
        }
    }
    matches!(name.as_str(), "tests.rs" | "tests.py" | "conftest.py")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.contains(".cy.")
        || name.contains(".e2e.")
        || name.starts_with("test_")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
        || stem.ends_with("_spec")
}

fn is_xcode_test_target(directory: &str, parent: Option<&str>) -> bool {
    let Some(target) = directory.strip_suffix("Tests") else {
        return false;
    };
    // Xcode target folders commonly sit at the project root, under an Apple
    // platform directory, or inside a folder named after the app target.
    parent.is_none_or(|parent| {
        target == parent
            || matches!(
                parent.to_ascii_lowercase().as_str(),
                "ios" | "macos" | "tvos" | "watchos" | "visionos" | "xcode"
            )
    })
}

pub fn build_review_intent_diagnostic(
    change_description: &str,
    changed_files: &[String],
    findings: &[Value],
    qa_runs: &[Value],
    complete_review_coverage: bool,
) -> ReviewIntentDiagnostic {
    let intent_summary = change_description.trim();
    let intent_captured = !intent_summary.is_empty();
    let high_risk_findings = findings
        .iter()
        .filter(|finding| {
            matches!(
                finding.get("severity").and_then(Value::as_str),
                Some("critical" | "high")
            )
        })
        .count();
    let actionable_findings = findings
        .iter()
        .filter(|finding| is_actionable_review_finding(finding))
        .count();
    let passed_qa_runs = qa_runs
        .iter()
        .filter(|run| qa_execution_outcome(run) == Some(true))
        .count();
    let failed_qa_runs = qa_runs
        .iter()
        .filter(|run| qa_execution_outcome(run) == Some(false))
        .count();
    let unqualified_qa_runs = qa_runs.len() - passed_qa_runs - failed_qa_runs;
    let qa_artifacts = qa_runs
        .iter()
        .map(|run| {
            let artifacts = run
                .get("artifacts")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let screenshot = usize::from(
                run.get("screenshot_path")
                    .and_then(Value::as_str)
                    .is_some_and(|path| !path.trim().is_empty()),
            );
            artifacts + screenshot
        })
        .sum();

    let mut gaps = Vec::new();
    if !intent_captured {
        gaps.push("Original task intent was not captured.".to_string());
    }
    if !complete_review_coverage {
        gaps.push("Deterministic source-review coverage is incomplete.".to_string());
    }
    if actionable_findings > 0 {
        gaps.push(format!(
            "{actionable_findings} actionable finding{} awaiting disposition and executable re-check.",
            if actionable_findings == 1 { "" } else { "s" }
        ));
    }
    if qa_runs.is_empty() {
        gaps.push("No synthetic user-flow evidence was recorded.".to_string());
    } else if failed_qa_runs > 0 {
        gaps.push(format!(
            "{failed_qa_runs} recorded synthetic QA run{} did not pass.",
            if failed_qa_runs == 1 { "" } else { "s" }
        ));
    }

    if unqualified_qa_runs > 0 {
        gaps.push(format!(
            "{unqualified_qa_runs} recorded QA run(s) have unqualified execution evidence."
        ));
    }

    let (closure_status, closure_reason) = if !intent_captured {
        (
            "missing_intent",
            "Capture the original goal before judging whether the change satisfies it.",
        )
    } else if !complete_review_coverage || actionable_findings > 0 || failed_qa_runs > 0 {
        (
            "evidence_conflict",
            "Recorded review or runtime evidence still conflicts with the stated intent.",
        )
    } else if qa_runs.is_empty() || unqualified_qa_runs > 0 {
        (
            "insufficient_evidence",
            "Source review is complete, but execution evidence is absent or unqualified.",
        )
    } else {
        (
            "ready_for_human_disposition",
            "Recorded evidence is ready for an explicit human intent disposition.",
        )
    };

    ReviewIntentDiagnostic {
        schema_version: REVIEW_INTENT_DIAGNOSTIC_SCHEMA.into(),
        intent: IntentCapture {
            summary: if intent_captured {
                intent_summary.to_string()
            } else {
                "No explicit task intent captured".into()
            },
            status: if intent_captured {
                "captured"
            } else {
                "missing"
            }
            .into(),
            source: "operator_task".into(),
        },
        changed_surfaces: classify_changed_surfaces(changed_files),
        signals: IntentSignals {
            changed_paths: changed_files.len(),
            findings: findings.len(),
            high_risk_findings,
            actionable_findings,
            qa_runs: qa_runs.len(),
            passed_qa_runs,
            failed_qa_runs,
            unqualified_qa_runs,
            qa_artifacts,
            complete_review_coverage,
        },
        gaps,
        timeline: vec![
            IntentTimelineItem {
                id: "intent".into(),
                label: "Intent captured".into(),
                detail: if intent_captured {
                    intent_summary.to_string()
                } else {
                    "No explicit task goal was supplied.".into()
                },
                status: if intent_captured { "done" } else { "missing" }.into(),
            },
            IntentTimelineItem {
                id: "review".into(),
                label: "Source review".into(),
                detail: format!(
                    "{} findings across {} changed paths; {} actionable.",
                    findings.len(),
                    changed_files.len(),
                    actionable_findings
                ),
                status: if complete_review_coverage && actionable_findings == 0 {
                    "done"
                } else {
                    "warning"
                }
                .into(),
            },
            IntentTimelineItem {
                id: "synthetic_qa".into(),
                label: "Synthetic QA".into(),
                detail: if qa_runs.is_empty() {
                    "No recorded user-flow run.".into()
                } else {
                    format!(
                        "{} passed, {} failed, {} unqualified, {} retained artifact references.",
                        passed_qa_runs, failed_qa_runs, unqualified_qa_runs, qa_artifacts
                    )
                },
                status: if qa_runs.is_empty() {
                    "missing"
                } else if failed_qa_runs > 0 || unqualified_qa_runs > 0 {
                    "warning"
                } else {
                    "done"
                }
                .into(),
            },
            IntentTimelineItem {
                id: "human_disposition".into(),
                label: "Intent disposition".into(),
                detail: "Requires an explicit human decision; CodeVetter does not infer closure."
                    .into(),
                status: "pending".into(),
            },
        ],
        closure: IntentClosure {
            status: closure_status.into(),
            reason: closure_reason.into(),
            requires_human_disposition: true,
        },
        limitations: vec![
            "Intent closure is never inferred from review or test output.".into(),
            "Legacy synthetic QA is recorded evidence and is not assumed revision-exact.".into(),
        ],
    }
}

// Explicit execution status carries more information than the legacy pass flag.
// Unknown or non-terminal statuses must never become fabricated failures.
fn qa_execution_outcome(run: &Value) -> Option<bool> {
    match run.get("evidence_status") {
        Some(Value::String(status)) if status == "pass" => Some(true),
        Some(Value::String(status)) if status == "fail" => Some(false),
        Some(_) => None,
        None => run.get("pass").and_then(Value::as_bool),
    }
}

fn classify_changed_surfaces(changed_files: &[String]) -> Vec<String> {
    let mut surfaces = BTreeSet::new();
    for path in changed_files {
        let path = path.to_ascii_lowercase();
        if path.contains("test") || path.contains("spec.") {
            surfaces.insert("tests".to_string());
        }
        if path.starts_with("docs/") || path.ends_with(".md") {
            surfaces.insert("documentation".to_string());
        }
        if path.ends_with(".tsx")
            || path.ends_with(".jsx")
            || path.ends_with(".css")
            || path.ends_with(".swift")
        {
            surfaces.insert("user_interface".to_string());
        }
        if path.ends_with(".rs")
            || path.ends_with(".ts")
            || path.ends_with(".js")
            || path.contains("src-tauri")
            || path.contains("commands/")
            || path.contains("/api/")
            || path.contains("server")
        {
            surfaces.insert("runtime".to_string());
        }
        if path.starts_with("scripts/") || path.starts_with(".github/") {
            surfaces.insert("automation".to_string());
        }
        if path.ends_with(".sql") || path.contains("migration") {
            surfaces.insert("data".to_string());
        }
    }
    if surfaces.is_empty() && !changed_files.is_empty() {
        surfaces.insert("other".to_string());
    }
    surfaces.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn qualified_medium_runtime_finding_requires_disposition_like_the_verdict() {
        let medium = |path: &str| {
            json!({
                "severity": "medium",
                "confidence": 0.9,
                "filePath": path,
                "qualification": {"state": "qualified"}
            })
        };
        let runtime = build_review_intent_diagnostic(
            "Forward the pagination limit",
            &["list-client.ts".into()],
            &[medium("list-client.ts")],
            &[],
            true,
        );
        assert_eq!(runtime.signals.high_risk_findings, 0);
        assert_eq!(runtime.signals.actionable_findings, 1);
        let test_only = build_review_intent_diagnostic(
            "Forward the pagination limit",
            &["list-client.test.ts".into()],
            &[medium("list-client.test.ts")],
            &[],
            true,
        );
        assert_eq!(test_only.signals.actionable_findings, 0);
    }

    #[test]
    fn failed_runtime_and_high_risk_review_block_intent_disposition() {
        let diagnostic = build_review_intent_diagnostic(
            "Preserve checkout totals",
            &["src/cart.ts".into(), "src/cart.test.ts".into()],
            &[json!({"severity": "high"})],
            &[json!({
                "pass": false,
                "artifacts": ["artifacts/trace.zip"],
                "screenshot_path": "artifacts/failure.png"
            })],
            true,
        );

        assert_eq!(diagnostic.schema_version, REVIEW_INTENT_DIAGNOSTIC_SCHEMA);
        assert_eq!(diagnostic.closure.status, "evidence_conflict");
        assert!(diagnostic.closure.requires_human_disposition);
        assert_eq!(diagnostic.signals.high_risk_findings, 1);
        assert_eq!(diagnostic.signals.failed_qa_runs, 1);
        assert_eq!(diagnostic.signals.qa_artifacts, 2);
        assert_eq!(diagnostic.changed_surfaces, vec!["runtime", "tests"]);
    }

    #[test]
    fn unavailable_performance_is_not_a_failed_execution() {
        let diagnostic = build_review_intent_diagnostic(
            "Correct percentage discount calculation",
            &["discount.mjs".into()],
            &[],
            &[
                json!({"pass": true, "evidence_status": "pass"}),
                json!({"pass": false, "evidence_status": "no_confidence"}),
            ],
            true,
        );
        assert_eq!(diagnostic.signals.passed_qa_runs, 1);
        assert_eq!(diagnostic.signals.failed_qa_runs, 0);
        assert_eq!(diagnostic.closure.status, "insufficient_evidence");
        assert!(diagnostic
            .gaps
            .iter()
            .any(|gap| gap.contains("unqualified")));
    }

    #[test]
    fn execution_status_preserves_failures_and_unknown_evidence() {
        for (run, passed, failed, unqualified) in [
            (json!({"pass": false}), 0, 1, 0),
            (json!({"pass": true}), 1, 0, 0),
            (json!({"pass": true, "evidence_status": "fail"}), 0, 1, 0),
            (
                json!({"pass": true, "evidence_status": "future_status"}),
                0,
                0,
                1,
            ),
            (json!({"evidence_status": null}), 0, 0, 1),
            (json!({}), 0, 0, 1),
        ] {
            let diagnostic =
                build_review_intent_diagnostic("Keep totals correct", &[], &[], &[run], true);
            assert_eq!(diagnostic.signals.passed_qa_runs, passed);
            assert_eq!(diagnostic.signals.failed_qa_runs, failed);
            assert_eq!(diagnostic.signals.unqualified_qa_runs, unqualified);
            assert_eq!(
                diagnostic.closure.status,
                if failed > 0 {
                    "evidence_conflict"
                } else if unqualified > 0 {
                    "insufficient_evidence"
                } else {
                    "ready_for_human_disposition"
                }
            );
        }
    }

    #[test]
    fn source_only_review_stays_insufficient_for_intent_closure() {
        let diagnostic = build_review_intent_diagnostic(
            "Keep settings readable",
            &["src/SettingsView.swift".into()],
            &[],
            &[],
            true,
        );

        assert_eq!(diagnostic.closure.status, "insufficient_evidence");
        assert_eq!(diagnostic.changed_surfaces, vec!["user_interface"]);
        assert!(diagnostic
            .gaps
            .iter()
            .any(|gap| gap.contains("No synthetic user-flow")));
    }

    #[test]
    fn passing_recorded_qa_only_makes_evidence_ready_for_human_disposition() {
        let diagnostic = build_review_intent_diagnostic(
            "Keep the checkout flow working",
            &["src/Checkout.tsx".into()],
            &[],
            &[json!({"pass": true, "artifacts": ["artifacts/checkout.png"]})],
            true,
        );

        assert_eq!(diagnostic.closure.status, "ready_for_human_disposition");
        assert!(diagnostic.closure.requires_human_disposition);
        assert!(diagnostic
            .limitations
            .iter()
            .any(|limitation| limitation.contains("not assumed revision-exact")));
    }
}
