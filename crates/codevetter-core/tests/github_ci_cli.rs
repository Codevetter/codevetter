#![cfg(all(unix, feature = "browser-agent"))]

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

#[test]
fn dispatch_uses_default_branch_and_retry_requires_the_selected_pull_request() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let bin = fixture.path().join("bin");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&bin).unwrap();
    git(&repo, &["init", "-q", "-b", "candidate-branch"]);
    git(&repo, &["config", "user.name", "Fixture"]);
    git(&repo, &["config", "user.email", "fixture@example.invalid"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["commit", "--allow-empty", "-qm", "Base"]);
    fs::write(repo.join("file.txt"), "candidate").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(&repo, &["commit", "-qm", "Candidate"]);
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/example/project.git",
        ],
    );
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let calls = fixture.path().join("writes");
    let gh = bin.join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
  *"POST repos/example/project/actions/workflows/tests.yml/dispatches -f ref=main -f inputs[expected_head_sha]=$FIXTURE_HEAD "*)
    printf '%s\n' dispatched >> "$FIXTURE_WRITES"
    printf '%s' '{"workflow_run_id":73}' ;;
  *"POST repos/example/project/actions/runs/74/rerun-failed-jobs")
    printf '%s\n' retried >> "$FIXTURE_WRITES" ;;
  */contents/.github/codevetter-ci.json)
    printf '%s' '{"workflow":"ci.yml","dispatch_workflow":"tests.yml"}' ;;
  */contents/.github/workflows/ci.yml?ref=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa)
    printf '{"sha":"%s"}' "${FIXTURE_BASE_WORKFLOW:-approved}" ;;
  */contents/.github/workflows/ci.yml?ref=*)
    printf '{"sha":"%s"}' "${FIXTURE_WORKFLOW:-approved}" ;;
  */contents/.github/workflows/ci.yml) printf '%s' '{"sha":"approved"}' ;;
  *" repos/example/project") printf '%s' '{"default_branch":"main"}' ;;
  */commits/*) printf '{"sha":"%s"}' "${FIXTURE_REMOTE_SHA:-$FIXTURE_HEAD}" ;;
  */pulls/1) printf '{"base":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"head":{"sha":"%s"},"commits":99999,"changed_files":99999}' "$FIXTURE_HEAD" ;;
  */actions/workflows/tests.yml/runs?*) printf '%s' '{"workflow_runs":[]}' ;;
  */actions/runs?head_sha=*) printf '%s' '{"workflow_runs":[]}' ;;
  */actions/runs/*/jobs*) printf '%s' '{"jobs":[]}' ;;
  */actions/runs/73)
    printf '{"id":73,"name":"Tests","path":".github/workflows/tests.yml","head_sha":"%s","head_branch":"%s","display_title":"CodeVetter tests %s","event":"workflow_dispatch","status":"queued","run_attempt":1,"created_at":"2026-12-01T00:00:00Z"}' "${FIXTURE_DISPATCH_HEAD:-cccccccccccccccccccccccccccccccccccccccc}" "${FIXTURE_DISPATCH_BRANCH:-main}" "${FIXTURE_REQUESTED_SHA:-$FIXTURE_HEAD}" ;;
  */actions/runs/74)
    printf '{"id":74,"name":"CI","path":".github/workflows/ci.yml","head_sha":"%s","event":"pull_request","pull_requests":[{"number":%s,"base":{"sha":"%s"}}],"status":"completed","conclusion":"failure","run_attempt":1,"created_at":"2026-12-01T00:00:00Z"}' "$FIXTURE_HEAD" "${FIXTURE_PR:-2}" "${FIXTURE_PR_BASE:-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}" ;;
  *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run_change =
        |action: &str, change: &str, options: &[&str], overrides: &[(&str, &str)]| -> Output {
            Command::new(env!("CARGO_BIN_EXE_codevetter"))
                .current_dir(&repo)
                .env("PATH", &path)
                .env("FIXTURE_HEAD", &head)
                .env("FIXTURE_WRITES", &calls)
                .envs(overrides.iter().copied())
                .args(["ci", action, "--change", change, "--json"])
                .args(options)
                .output()
                .unwrap()
        };

    let run = |action: &str, options: &[&str], overrides: &[(&str, &str)]| -> Output {
        run_change(
            action,
            "https://github.com/example/project/pull/1",
            options,
            overrides,
        )
    };

    let dispatch = ["--expect-head", &head];
    assert!(
        !run("dispatch", &dispatch, &[("FIXTURE_REMOTE_SHA", "missing")])
            .status
            .success()
    );
    assert!(!calls.exists());
    let output = run("dispatch", &dispatch, &[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(receipt["action_run_id"], 73);
    assert_eq!(receipt["runs"][0]["requested_sha"], head);
    assert_ne!(receipt["runs"][0]["head_sha"], head);
    assert!(receipt["action_issue"].is_null());

    let different_sha = "f".repeat(40);
    let invalid_title = [("FIXTURE_REQUESTED_SHA", different_sha.as_str())];
    let untrusted_branch = [
        ("FIXTURE_DISPATCH_BRANCH", "candidate-branch"),
        ("FIXTURE_DISPATCH_HEAD", head.as_str()),
    ];
    for overrides in [invalid_title.as_slice(), untrusted_branch.as_slice()] {
        let output = run("inspect", &["--run-id", "73"], overrides);
        assert!(output.status.success());
        let receipt: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(receipt["runs"].as_array().unwrap().len(), 0);
        assert!(receipt["action_issue"]
            .as_str()
            .unwrap()
            .contains("does not match"));
    }

    let retry = ["--expect-head", &head, "--run-id", "74"];
    assert!(!run("retry", &retry, &[]).status.success());
    assert!(!run(
        "retry",
        &retry,
        &[("FIXTURE_PR", "1"), ("FIXTURE_WORKFLOW", "changed")]
    )
    .status
    .success());
    assert!(!run(
        "retry",
        &retry,
        &[("FIXTURE_PR", "1"), ("FIXTURE_PR_BASE", "old-base")]
    )
    .status
    .success());
    assert!(!run(
        "retry",
        &retry,
        &[("FIXTURE_PR", "1"), ("FIXTURE_BASE_WORKFLOW", "changed")]
    )
    .status
    .success());
    let range = format!("{}..{head}", git(&repo, &["rev-parse", "HEAD^"]));
    let range_inspect = run_change("inspect", &range, &["--run-id", "74"], &[]);
    assert!(range_inspect.status.success());
    let range_receipt: Value = serde_json::from_slice(&range_inspect.stdout).unwrap();
    assert_eq!(range_receipt["can_retry"], false);
    assert!(!run_change("retry", &range, &retry, &[]).status.success());
    assert_eq!(fs::read_to_string(&calls).unwrap(), "dispatched\n");
    let retried = run("retry", &retry, &[("FIXTURE_PR", "1")]);
    assert!(
        retried.status.success(),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    let prior_writes = fs::read_to_string(&calls).unwrap();
    assert!(prior_writes.ends_with("retried\n"));

    let inspected = run("inspect", &["--run-id", "74"], &[]);
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let receipt: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(receipt["source"]["head_sha"], head);
    assert_eq!(receipt["source"]["changed_paths"], serde_json::json!([]));
    assert_eq!(receipt["runs"].as_array().unwrap().len(), 0);
    assert_eq!(fs::read_to_string(&calls).unwrap(), prior_writes);
}
