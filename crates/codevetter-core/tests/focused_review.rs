#![cfg(all(unix, feature = "browser-agent"))]

use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn focused_review_executes_correctness_skips_measurement_and_blocks_recursive_review() {
    let root = tempfile::tempdir().expect("fixture");
    let repo = root.path().join("repo");
    let bin = root.path().join("bin");
    let shadow = root.path().join("shadow");
    std::fs::create_dir_all(repo.join("test")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&shadow).unwrap();
    std::fs::write(shadow.join("codex"), "not executable").unwrap();
    std::fs::write(repo.join("source.mjs"), "export const value = 1;\n").unwrap();
    std::fs::write(repo.join("test/source.test.mjs"),
        "import test from 'node:test'; import assert from 'node:assert/strict'; import {value} from '../source.mjs'; test('candidate value', () => assert.equal(value, 2));\n").unwrap();
    std::fs::write(repo.join("test/source.performance.test.mjs"),
        "import {writeFileSync} from 'node:fs'; writeFileSync('PERF_RAN', 'unexpected'); throw new Error('must not profile');\n").unwrap();
    git(&repo, &["init", "--initial-branch", "main"]);
    git(&repo, &["config", "user.name", "Fixture"]);
    git(&repo, &["config", "user.email", "fixture@example.test"]);
    let outside = root.path().join("outside.mjs");
    std::fs::write(&outside, "outside data fixture\n").unwrap();
    std::os::unix::fs::symlink(&outside, repo.join("linked.mjs")).unwrap();
    std::fs::write(repo.join(".gitattributes"), "source.mjs filter=fixture\n").unwrap();
    std::fs::write(
        repo.join(".gitignore"),
        "ignored-review-input\nignored.md\n",
    )
    .unwrap();
    std::fs::write(repo.join("ignored.md"), "ignored draft\n").unwrap();
    std::fs::write(
        repo.join("approved.md"),
        "### Requirement: candidate-value\nPreserve the candidate value.\n",
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "baseline"]);
    std::fs::write(repo.join("source.mjs"), "export const value = 2;\n").unwrap();
    git(&repo, &["add", "source.mjs"]);
    git(&repo, &["commit", "-m", "candidate"]);
    git(&repo, &["config", "diff.context", "0"]);

    git(&repo, &["config", "filter.fixture.clean", "cat"]);
    git(&repo, &["config", "filter.fixture.smudge", "false"]);
    git(&repo, &["config", "filter.fixture.required", "true"]);

    // A local fixture executor verifies the worker role without any provider call.
    let calls = root.path().join("provider-calls");
    let fake = bin.join("codex");
    std::fs::write(&fake, r#"#!/bin/sh
[ "$CODEVETTER_REVIEWER" = "1" ] || exit 19
printf 'called\n' >> "$CODEVETTER_TEST_CALLS"
if [ -n "$CV_REVIEW_READY" ]; then
    pwd -P > "$CV_REVIEW_READY"
    count=0
    while [ ! -e "$CV_REVIEW_RESUME" ]; do
        [ "$count" -lt 200 ] || exit 22
        sleep 0.1
        count=$((count + 1))
    done
    grep -Fxq 'export const value = 2;' source.mjs || exit 23
    [ ! -L linked.mjs ] || exit 24
    grep -Fxq "$CV_OUTSIDE_PATH" linked.mjs || exit 25
fi
if [ -n "$CV_REVIEW_MUTATE" ]; then
    if [ -z "$CV_REVIEW_GATE" ]; then
        printf 'mutated\n' > ignored-review-input
    elif mkdir "$CV_REVIEW_GATE" 2>/dev/null; then
        git config diff.context 0
    else
        sleep 0.3
    fi
fi
if [ -n "$CV_REPORT_LINK" ]; then
    printf '%s\n' '{"findings":[{"filePath":"linked.mjs","line":1,"title":"Fixture source link","summary":"Check committed link qualification","severity":"medium"}],"score":100,"summary":"Fixture review complete"}'
    exit 0
fi
printf '%s\n' '{"findings":[],"score":100,"summary":"Fixture review complete","talk":{"files_read":["source.mjs"],"files_modified":[],"actions_summary":"Read fixture","unfinished_work":null,"key_decisions":"No defects","recommended_next_steps":"None"}}'
"#).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let unexpected = bin.join("claude");
    std::fs::write(
        &unexpected,
        "#!/bin/sh\nprintf 'unexpected Claude invocation\\n' >&2\nexit 21\n",
    )
    .unwrap();
    std::fs::set_permissions(&unexpected, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths([shadow, bin].into_iter().chain(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    )))
    .unwrap();
    let command = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_codevetter"));
        // This isolated author fixture uses only the fake executor above. The
        // blocked cases explicitly restore the worker marker below.
        cmd.current_dir(&repo)
            .env_remove("CODEVETTER_REVIEWER")
            .env("PATH", &path)
            .env("CODEVETTER_APP_DATA_DIR", root.path().join("data"))
            .env("CODEVETTER_TEST_CALLS", &calls)
            .env("CV_OUTSIDE_PATH", &outside)
            .args([
                "check",
                "--range",
                "HEAD^..HEAD",
                "--task",
                "Preserve the candidate value",
                "--test-adapter",
                "node-test",
                "--test-target",
                "test/source.test.mjs",
                "--skip-performance",
                "--json",
            ]);
        cmd
    };
    let plan = command().arg("--preflight").output().expect("check plan");
    assert!(plan.status.success());
    let plan: Value = serde_json::from_slice(&plan.stdout).expect("canonical plan");
    let approved_spec = command()
        .env("GIT_DIR", root.path().join("unrelated-git-dir"))
        .env("GIT_WORK_TREE", root.path().join("shadow"))
        .args([
            "--preflight",
            "--spec",
            "approved.md",
            "--requirement",
            "candidate-value",
        ])
        .output()
        .unwrap();
    assert!(approved_spec.status.success());
    let approved_spec: Value = serde_json::from_slice(&approved_spec.stdout).unwrap();
    assert_eq!(
        approved_spec["spec_coverage"]["sources"][0]["path"],
        "approved.md"
    );
    let rejected_spec = command()
        .args(["--preflight", "--spec", "ignored.md"])
        .output()
        .unwrap();
    assert!(!rejected_spec.status.success());
    assert!(String::from_utf8_lossy(&rejected_spec.stderr).contains("approved commit"));
    assert!(!calls.exists());
    let backslash_spec = command()
        .args(["--preflight", "--spec", "draft\\approved.md"])
        .output()
        .unwrap();
    assert!(!backslash_spec.status.success());
    assert!(String::from_utf8_lossy(&backslash_spec.stderr).contains("forward-slash"));
    let planned_source = format!(
        "{}..{}",
        plan["source"]["base_sha"].as_str().unwrap(),
        plan["source"]["head_sha"].as_str().unwrap()
    );
    let ready = root.path().join("review-checkout");
    let resume = root.path().join("resume-review");
    let child = command()
        .args(["--expect-source", &planned_source])
        .env("CV_REVIEW_READY", &ready)
        .env("CV_REVIEW_RESUME", &resume)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start focused check");
    let deadline = Instant::now() + Duration::from_secs(15);
    let checkout = loop {
        if let Ok(checkout) = std::fs::read_to_string(&ready) {
            if !checkout.trim().is_empty() {
                break checkout.trim().to_owned();
            }
        }
        assert!(
            Instant::now() < deadline,
            "reviewer did not reach the detached checkout"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_ne!(Path::new(&checkout), repo.canonicalize().unwrap());
    std::fs::write(repo.join("source.mjs"), "export const value = 99;\n").unwrap();
    std::fs::write(&resume, "").unwrap();
    let output = child.wait_with_output().expect("focused check");
    assert_eq!(
        std::fs::read_to_string(repo.join("source.mjs")).unwrap(),
        "export const value = 99;\n"
    );
    std::fs::write(repo.join("source.mjs"), "export const value = 2;\n").unwrap();
    assert!(
        !Path::new(&checkout).exists(),
        "owned review checkout should be cleaned up"
    );
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let receipt: Value = serde_json::from_slice(&output.stdout).expect("canonical receipt");
    assert_eq!(
        receipt["repo_path"],
        repo.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(receipt["verdict"], "passed_with_limits");
    assert_eq!(receipt["stages"]["correctness"]["status"], "passed");
    assert_eq!(receipt["stages"]["review"]["evidence"]["agent"], "codex");
    assert_eq!(receipt["stages"]["review"]["evidence"]["findings_count"], 0);
    assert_eq!(receipt["stages"]["performance"]["status"], "skipped");
    assert_eq!(receipt["stages"]["optimization"]["status"], "skipped");
    assert!(receipt["stages"]["performance"]["target"].is_null());
    assert!(!repo.join("PERF_RAN").exists());
    let prior_calls = std::fs::read(&calls).expect("fixture review executed");
    assert!(!prior_calls.is_empty());

    let mutated = command()
        .args(["--task", "Test detached source integrity"])
        .env("CV_REVIEW_MUTATE", "1")
        .output()
        .unwrap();
    let receipt: Value = serde_json::from_slice(&mutated.stdout).unwrap();
    let review = &receipt["stages"]["review"];
    assert_eq!(review["status"], "no_confidence");
    assert!(review["limitations"]
        .to_string()
        .contains("Detached review source changed"));
    assert_eq!(
        std::fs::read_to_string(repo.join("source.mjs")).unwrap(),
        "export const value = 2;\n"
    );
    let prior_calls = std::fs::read(&calls).unwrap();

    let blocked = command().env("CODEVETTER_REVIEWER", "1").output().unwrap();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("cannot launch nested"));
    assert_eq!(std::fs::read(&calls).unwrap(), prior_calls);

    let fix_data = root.path().join("blocked-fix-data");
    let blocked_fix = Command::new(env!("CARGO_BIN_EXE_codevetter"))
        .current_dir(&repo)
        .env("PATH", &path)
        .env("CODEVETTER_APP_DATA_DIR", &fix_data)
        .env("CODEVETTER_TEST_CALLS", &calls)
        .env("CODEVETTER_REVIEWER", "1")
        .args([
            "fix",
            "--operation",
            "execute",
            "--run-id",
            "fixture-run",
            "--finding",
            "fixture-finding",
            "--agent",
            "codex",
            "--confirm-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!blocked_fix.status.success());
    assert!(String::from_utf8_lossy(&blocked_fix.stderr).contains("cannot launch nested"));
    assert!(
        !fix_data.exists(),
        "guard must precede database/worktree creation"
    );
    assert_eq!(std::fs::read(&calls).unwrap(), prior_calls);

    std::fs::write(repo.join("source.mjs"), "export const value = 3;\n").unwrap();
    git(&repo, &["commit", "-am", "moved head"]);
    let stale_plan = command()
        .args(["--expect-source", &planned_source])
        .output()
        .unwrap();
    assert!(!stale_plan.status.success());
    assert!(String::from_utf8_lossy(&stale_plan.stderr).contains("source changed after planning"));
    assert_eq!(std::fs::read(&calls).unwrap(), prior_calls);

    std::fs::create_dir(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/auth.ts"), "export const session = false;\n").unwrap();
    git(&repo, &["add", "src/auth.ts"]);
    git(&repo, &["commit", "-m", "sensitive change"]);
    let queued = command()
        .args(["--task", "Verify queued specialists stop on drift"])
        .env("CV_REVIEW_MUTATE", "1")
        .env("CV_REVIEW_GATE", root.path().join("queue-mutation"))
        .output()
        .unwrap();
    let queued: Value = serde_json::from_slice(&queued.stdout).unwrap();
    assert_eq!(queued["stages"]["review"]["status"], "no_confidence");
    let after = std::fs::read(&calls).unwrap();
    let additional = after[prior_calls.len()..]
        .split_inclusive(|byte| *byte == b'\n')
        .count();
    assert!(
        (1..=3).contains(&additional),
        "queued reviewer ran after drift"
    );

    std::fs::remove_file(repo.join("linked.mjs")).unwrap();
    std::os::unix::fs::symlink(
        root.path().join("different-target"),
        repo.join("linked.mjs"),
    )
    .unwrap();
    git(&repo, &["add", "linked.mjs"]);
    git(&repo, &["commit", "-m", "change link"]);
    let link_only = command().output().unwrap();
    let link_only: Value = serde_json::from_slice(&link_only.stdout).unwrap();
    assert!(link_only["stages"]["review"]["limitations"]
        .to_string()
        .contains("Only symbolic links changed"));

    std::fs::write(repo.join("source.mjs"), "export const value = 2;\n").unwrap();
    git(
        &repo,
        &["commit", "--amend", "-am", "change source and link"],
    );
    let link = command()
        .args([
            "--task",
            "Qualify review coverage for a changed symbolic link",
        ])
        .env("CV_REPORT_LINK", "1")
        .output()
        .unwrap();
    let link: Value = serde_json::from_slice(&link.stdout).unwrap();
    let evidence = &link["stages"]["review"]["evidence"];
    assert_eq!(
        evidence["findings_count"], 0,
        "review: {}",
        link["stages"]["review"]
    );
    assert_eq!(evidence["review_manifest"]["complete_coverage"], false);
    assert!(evidence["review_readiness"]["limitations"]
        .to_string()
        .contains("symbolic links"));
}
