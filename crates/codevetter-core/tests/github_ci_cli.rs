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
fn dispatch_binds_ref_and_action_readback_to_the_selected_commit() {
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let bin = fixture.path().join("bin");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&bin).unwrap();
    git(&repo, &["init", "-q", "-b", "test-branch"]);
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
  */contents/.github/codevetter-ci.json*) printf '%s' '{"workflow":"ci.yml"}' ;;
  */contents/.github/workflows/ci.yml?ref=*)
    printf '{"sha":"%s"}' "${FIXTURE_WORKFLOW:-approved}" ;;
  */contents/.github/workflows/ci.yml*) printf '%s' '{"sha":"approved"}' ;;
  */git/ref/heads/test-branch) printf '{"object":{"sha":"%s"}}' "${FIXTURE_BRANCH:-$FIXTURE_HEAD}" ;;
  *"POST repos/example/project/actions/workflows/ci.yml/dispatches "*)
    printf '%s\n' dispatched >> "$FIXTURE_WRITES"
    printf '%s' '{"workflow_run_id":73}' ;;
  *"POST repos/example/project/actions/runs/73/rerun-failed-jobs")
    printf '%s\n' retried >> "$FIXTURE_WRITES" ;;
  */pulls/1) printf '{"base":{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},"head":{"sha":"%s"},"commits":99999,"changed_files":99999}' "$FIXTURE_HEAD" ;;
  */actions/runs?head_sha=*) printf '%s' '{"workflow_runs":[]}' ;;
  */actions/runs/73/jobs*) printf '%s' '{"jobs":[]}' ;;
  */actions/runs/73)
    printf '{"id":73,"name":"CI","path":".github/workflows/ci.yml","head_sha":"%s","event":"%s","status":"completed","conclusion":"failure","run_attempt":1,"created_at":"2026-12-01T00:00:00Z"}' "${FIXTURE_RUN_HEAD:-$FIXTURE_HEAD}" "${FIXTURE_EVENT:-workflow_dispatch}" ;;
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
    let run = |action: &str, option: &[&str], overrides: &[(&str, &str)]| -> Output {
        Command::new(env!("CARGO_BIN_EXE_codevetter"))
            .current_dir(&repo)
            .env("PATH", &path)
            .env("FIXTURE_HEAD", &head)
            .env("FIXTURE_WRITES", &calls)
            .envs(overrides.iter().copied())
            .args([
                "ci",
                action,
                "--change",
                "HEAD^..HEAD",
                "--expect-head",
                &head,
                "--json",
            ])
            .args(option)
            .output()
            .unwrap()
    };

    let dispatch = ["--branch", "test-branch"];
    for overrides in [
        [("FIXTURE_BRANCH", "moved")],
        [("FIXTURE_WORKFLOW", "changed")],
    ] {
        assert!(!run("dispatch", &dispatch, &overrides).status.success());
        assert!(
            !calls.exists(),
            "no dispatch for a moved branch or changed workflow"
        );
    }
    let successful = run("dispatch", &dispatch, &[]);
    assert!(
        successful.status.success(),
        "{}",
        String::from_utf8_lossy(&successful.stderr)
    );
    let receipt: Value = serde_json::from_slice(&successful.stdout).unwrap();
    assert_eq!(receipt["action_run_id"], 73);
    assert_eq!(receipt["runs"][0]["head_sha"], head);
    assert!(receipt["action_issue"].is_null());

    let different_head = "f".repeat(40);
    let drifted = run(
        "dispatch",
        &dispatch,
        &[("FIXTURE_RUN_HEAD", &different_head)],
    );
    assert!(drifted.status.success());
    let receipt: Value = serde_json::from_slice(&drifted.stdout).unwrap();
    assert_eq!(receipt["action_run_id"], 73);
    assert_eq!(receipt["runs"].as_array().unwrap().len(), 0);
    assert!(receipt["action_issue"]
        .as_str()
        .unwrap()
        .contains("different commit"));
    let retry = ["--run-id", "73"];
    assert!(!run("retry", &retry, &[]).status.success());
    assert!(!fs::read_to_string(&calls).unwrap().contains("retried"));
    let retried = run("retry", &retry, &[("FIXTURE_EVENT", "pull_request")]);
    assert!(
        retried.status.success(),
        "{}",
        String::from_utf8_lossy(&retried.stderr)
    );
    assert!(fs::read_to_string(&calls).unwrap().ends_with("retried\n"));
    let prior_writes = fs::read_to_string(&calls).unwrap();
    let inspected = Command::new(env!("CARGO_BIN_EXE_codevetter"))
        .current_dir(&repo)
        .env("PATH", &path)
        .env("FIXTURE_HEAD", &head)
        .env("FIXTURE_WRITES", &calls)
        .args([
            "ci",
            "inspect",
            "--change",
            "https://github.com/example/project/pull/1",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    let receipt: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(receipt["source"]["head_sha"], head);
    assert_eq!(receipt["source"]["changed_paths"], serde_json::json!([]));
    assert_eq!(fs::read_to_string(&calls).unwrap(), prior_writes);
}
