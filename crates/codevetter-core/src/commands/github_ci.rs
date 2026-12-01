use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

use super::trex_preview::{
    parse_owner_repo, require_sha, resolve_ci_change, run_bounded_command, TrexChangeKind,
    TrexSourceReceipt,
};

const SCHEMA: &str = "codevetter.github-ci/v1";
const POLICY_PATH: &str = ".github/codevetter-ci.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiAction {
    Inspect { run_id: Option<u64> },
    Dispatch { expected_head: String },
    Retry { expected_head: String, run_id: u64 },
}

#[derive(Debug, Serialize)]
pub struct CiReceipt {
    pub schema_version: &'static str,
    pub repo_path: String,
    pub repository: String,
    pub source: TrexSourceReceipt,
    pub pull_request: Option<u64>,
    pub test_workflow: Option<String>,
    pub dispatch_workflow: Option<String>,
    pub runs: Vec<CiRun>,
    pub jobs: Vec<CiJob>,
    pub jobs_issue: Option<&'static str>,
    pub jobs_run_id: Option<u64>,
    pub can_retry: bool,
    pub action_run_id: Option<u64>,
    pub action_issue: Option<&'static str>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CiRun {
    pub id: u64,
    pub name: String,
    pub path: String,
    pub head_sha: String,
    pub head_branch: Option<String>,
    pub display_title: Option<String>,
    #[serde(skip_deserializing)]
    pub requested_sha: Option<String>,
    pub event: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub run_attempt: u32,
    pub created_at: String,
    pub run_started_at: Option<String>,
    #[serde(default)]
    pub pull_requests: Vec<CiPullRequest>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CiPullRequest {
    pub number: u64,
    pub base: Option<CiPullRequestBase>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CiPullRequestBase {
    pub sha: String,
}

type SelectedPullRequest<'a> = Option<(u64, &'a str)>;

impl CiRun {
    fn matches_selection(&self, selected_pr: SelectedPullRequest<'_>) -> bool {
        selected_pr.is_none_or(|(number, base_sha)| {
            self.event != "pull_request"
                || self.pull_requests.iter().any(|pull| {
                    pull.number == number
                        && pull.base.as_ref().is_some_and(|base| base.sha == base_sha)
                })
        })
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CiJob {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub started_at: Option<String>,
    pub runner_name: Option<String>,
    #[serde(default)]
    pub steps: Vec<CiStep>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CiStep {
    pub name: String,
    pub conclusion: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TestWorkflowPolicy {
    workflow: String,
    dispatch_workflow: Option<String>,
}

struct Dispatcher {
    workflow: String,
    default_branch: String,
}

impl Dispatcher {
    fn run_endpoint(&self, endpoint: &str) -> String {
        format!(
            "{endpoint}/actions/workflows/{}/runs?branch={}&event=workflow_dispatch&per_page=20",
            self.workflow, self.default_branch
        )
    }

    fn identifies(&self, run: &CiRun) -> bool {
        run.event == "workflow_dispatch"
            && run.head_branch.as_deref() == Some(&self.default_branch)
            && workflow_path_matches(&self.workflow, &run.path)
            && run.path.split_once('@').is_none_or(|(_, reference)| {
                reference.strip_prefix("refs/heads/") == Some(self.default_branch.as_str())
            })
    }
}

fn admit_run(
    mut run: CiRun,
    head: &str,
    selected_pr: SelectedPullRequest<'_>,
    dispatcher: Option<&Dispatcher>,
) -> Option<CiRun> {
    if let Some(dispatcher) =
        dispatcher.filter(|dispatcher| workflow_path_matches(&dispatcher.workflow, &run.path))
    {
        if !dispatcher.identifies(&run)
            || run
                .display_title
                .as_deref()?
                .strip_prefix("CodeVetter tests ")
                != Some(head)
        {
            return None;
        }
        run.requested_sha = Some(head.to_owned());
        return Some(run);
    }
    (run.head_sha == head && run.matches_selection(selected_pr)).then_some(run)
}

#[derive(Deserialize)]
struct RunList {
    workflow_runs: Vec<CiRun>,
}

#[derive(Deserialize)]
struct JobList {
    jobs: Vec<CiJob>,
}

pub async fn run_ci(repo: &Path, change: &str, action: CiAction) -> Result<CiReceipt, String> {
    let repo = repo
        .canonicalize()
        .map_err(|_| "The selected repository is unavailable.")?;
    let repo_path = repo
        .to_str()
        .ok_or("The repository path is not valid UTF-8.")?;
    let remote = run_bounded_command("git", &["remote", "get-url", "origin"], repo_path).await?;
    let (owner, name) = parse_owner_repo(&remote.stdout)
        .filter(|_| remote.status_success)
        .ok_or("The selected repository needs a GitHub origin.")?;
    let repository = format!("{owner}/{name}");
    let endpoint = format!("repos/{repository}");
    let source = resolve_ci_change(repo_path, change).await?;
    let pull_request = if source.kind == TrexChangeKind::PullRequest {
        Some(
            source
                .input
                .rsplit('/')
                .next()
                .and_then(|part| part.parse().ok())
                .ok_or("Cannot identify the selected pull request.")?,
        )
    } else {
        None
    };
    let selected_pr = pull_request.map(|number| (number, source.base_sha.as_str()));
    let policy = load_policy(repo_path, &endpoint).await;
    let dispatcher = load_dispatcher(repo_path, &endpoint, policy.as_ref()).await;
    let watched_run_id = match action {
        CiAction::Inspect { run_id } => run_id,
        _ => None,
    };
    let action_run_id = change_ci_run(
        repo_path,
        &endpoint,
        &source.head_sha,
        selected_pr,
        policy.as_ref(),
        dispatcher.as_ref(),
        action,
    )
    .await?
    .or(watched_run_id);
    // Dispatch success is a separate event from subsequent GitHub readback. Preserve its ID
    // even if the newly queued run is not visible to the list endpoint yet.
    let runs = list_runs(repo_path, &endpoint, &source.head_sha).await;
    let runs = match (runs, action_run_id) {
        (Ok(runs), _) => runs,
        (Err(_), Some(_)) => Vec::new(),
        (Err(error), None) => return Err(error),
    };
    let mut runs: Vec<_> = runs
        .into_iter()
        .filter_map(|run| admit_run(run, &source.head_sha, selected_pr, dispatcher.as_ref()))
        .collect();
    if let Some(dispatcher) = &dispatcher {
        let manual: Result<RunList, _> =
            github_get(repo_path, &dispatcher.run_endpoint(&endpoint)).await;
        if let Ok(manual) = manual {
            let admitted = manual.workflow_runs.into_iter().filter_map(|run| {
                dispatcher
                    .identifies(&run)
                    .then(|| admit_run(run, &source.head_sha, selected_pr, Some(dispatcher)))
                    .flatten()
            });
            for run in admitted {
                if !runs.iter().any(|known| known.id == run.id) {
                    runs.push(run);
                }
            }
        }
    }
    let mut action_issue = None;
    if let Some(id) = action_run_id.filter(|&id| !runs.iter().any(|run| run.id == id)) {
        let result: Result<CiRun, _> =
            github_get(repo_path, &format!("{endpoint}/actions/runs/{id}")).await;
        match result {
            Ok(run) => match admit_run(run, &source.head_sha, selected_pr, dispatcher.as_ref()) {
                Some(run) if run.id == id => runs.insert(0, run),
                _ => {
                    action_issue =
                        Some("This CI run does not match the selected commit or pull request.")
                }
            },
            Err(_) => action_issue = Some("Waiting for GitHub to report the run and its commit."),
        }
    }
    let selected = if let Some(id) = action_run_id {
        runs.iter().find(|run| run.id == id)
    } else {
        let mut defaults = runs
            .iter()
            .filter(|run| pull_request.is_none() || run.event == "pull_request");
        defaults
            .clone()
            .find(|run| policy.as_ref().is_some_and(|p| p.matches(run)))
            .or_else(|| {
                defaults
                    .clone()
                    .find(|run| run.name.eq_ignore_ascii_case("ci"))
            })
            .or_else(|| defaults.next())
    };
    let jobs_run_id = selected.map(|run| run.id);
    let can_retry = selected_pr.is_some()
        && selected.is_some_and(|run| policy.as_ref().is_some_and(|p| p.can_retry(run)));
    let (jobs, jobs_issue) = if let Some(run) = selected {
        let jobs: Result<JobList, _> = github_get(
            repo_path,
            &format!("{endpoint}/actions/runs/{}/jobs?per_page=20", run.id),
        )
        .await;
        match jobs {
            Ok(list) => (list.jobs, None),
            Err(_) => (Vec::new(), Some("Could not load jobs for this GitHub run.")),
        }
    } else {
        (Vec::new(), None)
    };
    Ok(CiReceipt {
        schema_version: SCHEMA,
        repo_path: repo_path.to_owned(),
        repository,
        source,
        pull_request,
        test_workflow: policy.map(|p| p.workflow),
        dispatch_workflow: dispatcher.map(|dispatcher| dispatcher.workflow),
        runs,
        jobs,
        jobs_issue,
        jobs_run_id,
        can_retry,
        action_run_id,
        action_issue,
    })
}

async fn change_ci_run(
    repo: &str,
    endpoint: &str,
    head: &str,
    pull_request: SelectedPullRequest<'_>,
    policy: Option<&TestWorkflowPolicy>,
    dispatcher: Option<&Dispatcher>,
    action: CiAction,
) -> Result<Option<u64>, String> {
    let expected = match &action {
        CiAction::Inspect { .. } => return Ok(None),
        CiAction::Dispatch { expected_head, .. } | CiAction::Retry { expected_head, .. } => {
            expected_head
        }
    };
    if require_sha(expected)? != head {
        return Err("The selected revision changed. Refresh GitHub CI before running it.".into());
    }
    let policy =
        policy.ok_or("This repository has no approved CI workflow on its default branch.")?;
    match action {
        CiAction::Dispatch { .. } => {
            let dispatcher = dispatcher
                .ok_or("No default-branch dispatcher is configured for this repository.")?;
            dispatch(repo, endpoint, dispatcher, head).await
        }
        CiAction::Retry { run_id, .. } => {
            let selected_pr =
                pull_request.ok_or("Select a GitHub pull request before retrying CI.")?;
            verify_workflow_definition(repo, endpoint, policy, head, selected_pr.1).await?;
            retry(repo, endpoint, policy, head, selected_pr, run_id).await
        }
        CiAction::Inspect { .. } => Ok(None),
    }
}

async fn dispatch(
    repo: &str,
    endpoint: &str,
    dispatcher: &Dispatcher,
    head: &str,
) -> Result<Option<u64>, String> {
    let commit: Value = github_get(repo, &format!("{endpoint}/commits/{head}"))
        .await
        .map_err(|_| "The selected commit is unavailable to GitHub. Push it before running CI.")?;
    if commit.get("sha").and_then(Value::as_str) != Some(head) {
        return Err("GitHub could not verify the selected commit.".into());
    }
    let path = format!(
        "{endpoint}/actions/workflows/{}/dispatches",
        dispatcher.workflow
    );
    let reference = format!("ref={}", dispatcher.default_branch);
    let expected = format!("inputs[expected_head_sha]={head}");
    let body = github(
        repo,
        &[
            "-X",
            "POST",
            &path,
            "-f",
            &reference,
            "-f",
            &expected,
            "-F",
            "return_run_details=true",
        ],
    )
    .await?;
    let id = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| value.get("workflow_run_id").and_then(Value::as_u64))
        .ok_or("GitHub did not return a run ID. Refresh CI before trying again.")?;
    Ok(Some(id))
}

async fn retry(
    repo: &str,
    endpoint: &str,
    policy: &TestWorkflowPolicy,
    head: &str,
    pull_request: (u64, &str),
    id: u64,
) -> Result<Option<u64>, String> {
    let path = format!("{endpoint}/actions/runs/{id}");
    let run: CiRun = github_get(repo, &path).await?;
    if run.head_sha != head || !run.matches_selection(Some(pull_request)) || !policy.can_retry(&run)
    {
        return Err(
            "Only failed PR jobs from the approved workflow and selected commit can be retried."
                .into(),
        );
    }
    github(repo, &["-X", "POST", &format!("{path}/rerun-failed-jobs")]).await?;
    Ok(Some(id))
}

async fn list_runs(repo: &str, endpoint: &str, head: &str) -> Result<Vec<CiRun>, String> {
    let run_list: RunList = github_get(
        repo,
        &format!("{endpoint}/actions/runs?head_sha={head}&per_page=20"),
    )
    .await?;
    Ok(run_list
        .workflow_runs
        .into_iter()
        .filter(|run| run.head_sha == head)
        .collect())
}

async fn load_policy(repo: &str, endpoint: &str) -> Option<TestWorkflowPolicy> {
    let body = github(
        repo,
        &[
            "-H",
            "Accept: application/vnd.github.raw+json",
            &format!("{endpoint}/contents/{POLICY_PATH}"),
        ],
    )
    .await
    .ok()?;
    let policy: TestWorkflowPolicy = serde_json::from_str(&body).ok()?;
    (safe_workflow(&policy.workflow)
        && policy
            .dispatch_workflow
            .as_ref()
            .is_none_or(|name| safe_workflow(name) && name != &policy.workflow))
    .then_some(policy)
}

async fn load_dispatcher(
    repo: &str,
    endpoint: &str,
    policy: Option<&TestWorkflowPolicy>,
) -> Option<Dispatcher> {
    let workflow = policy?.dispatch_workflow.clone()?;
    let metadata: Value = github_get(repo, endpoint).await.ok()?;
    let default_branch = metadata.get("default_branch").and_then(Value::as_str)?;
    safe_branch(default_branch).then(|| Dispatcher {
        workflow,
        default_branch: default_branch.into(),
    })
}

fn safe_workflow(workflow: &str) -> bool {
    workflow
        .strip_suffix(".yml")
        .or_else(|| workflow.strip_suffix(".yaml"))
        .is_some_and(|stem| {
            !stem.is_empty()
                && stem.len() <= 80
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn workflow_path_matches(workflow: &str, path: &str) -> bool {
    path.split('@').next() == Some(format!(".github/workflows/{workflow}").as_str())
}

impl TestWorkflowPolicy {
    fn path(&self) -> String {
        format!(".github/workflows/{}", self.workflow)
    }

    fn matches(&self, run: &CiRun) -> bool {
        workflow_path_matches(&self.workflow, &run.path)
    }

    fn can_retry(&self, run: &CiRun) -> bool {
        self.matches(run)
            && run.event == "pull_request"
            && run.status == "completed"
            && matches!(
                run.conclusion.as_deref(),
                Some("failure" | "timed_out" | "cancelled")
            )
    }
}

async fn verify_workflow_definition(
    repo: &str,
    endpoint: &str,
    policy: &TestWorkflowPolicy,
    head: &str,
    base: &str,
) -> Result<(), String> {
    let path = format!("{endpoint}/contents/{}", policy.path());
    let approved: Value = github_get(repo, &path).await?;
    for revision in [head, base] {
        let selected: Value = github_get(repo, &format!("{path}?ref={revision}")).await?;
        if approved["sha"].as_str().is_none() || approved["sha"] != selected["sha"] {
            return Err("The pull request workflow differs from the approved version on the default branch.".into());
        }
    }
    Ok(())
}

fn safe_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && !branch.starts_with('-')
        && branch.split('/').all(|segment| {
            !segment.is_empty()
                && !segment.contains("..")
                && !segment.starts_with('.')
                && !segment.ends_with('.')
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
}

async fn github_get<T: serde::de::DeserializeOwned>(repo: &str, path: &str) -> Result<T, String> {
    let body = github(repo, &[path]).await?;
    serde_json::from_str(&body).map_err(|_| "GitHub returned an invalid CI response.".into())
}

async fn github(repo: &str, args: &[&str]) -> Result<String, String> {
    let mut arguments = vec![
        "api",
        "--hostname",
        "github.com",
        "-H",
        "X-GitHub-Api-Version: 2026-03-10",
    ];
    arguments.extend_from_slice(args);
    let response = run_bounded_command("gh", &arguments, repo).await?;
    if response.status_success {
        Ok(response.stdout)
    } else {
        Err("GitHub CI request failed. Check GitHub CLI authentication, repository access, and Actions permissions.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_is_limited_to_failed_pull_request_jobs_in_the_configured_workflow() {
        let policy = TestWorkflowPolicy {
            workflow: "ci.yml".into(),
            dispatch_workflow: None,
        };
        let mut run: CiRun = serde_json::from_value(serde_json::json!({
            "id": 7, "name": "CI", "path": ".github/workflows/ci.yml@refs/heads/main",
            "head_sha": "a".repeat(40), "head_branch": "test", "event": "pull_request",
            "status": "completed", "conclusion": "failure", "run_attempt": 1,
            "created_at": "2026-12-01T00:00:00Z"
        }))
        .unwrap();
        assert!(policy.can_retry(&run));
        run.event = "workflow_dispatch".into();
        assert!(!policy.can_retry(&run));
        run.event = "pull_request".into();
        run.path = ".github/workflows/release.yml".into();
        assert!(!policy.can_retry(&run));
    }

    #[test]
    fn branch_argument_is_a_single_github_branch_path() {
        for allowed in ["main", "agent/testing-actions", "release/v1.16.10"] {
            assert!(safe_branch(allowed), "{allowed}");
        }
        for rejected in [
            "--flag",
            "../main",
            "a//b",
            "main?x=y",
            "a%2fb",
            "a/.hidden",
            "a/",
        ] {
            assert!(!safe_branch(rejected), "{rejected}");
        }
    }
}
