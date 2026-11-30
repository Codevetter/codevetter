//! Explicit, bounded recorder ingestion. Never discovers a personal ledger or
//! follows metadata receipt paths. Unix directory descriptors anchor all reads.
use super::invocation_events::{
    project_invocation_events, repository_identity, valid_pointer, InvocationEventsReceipt,
    InvocationFilter, InvocationProjection, InvocationSession, ReceiptIntegrity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_ASSESSMENTS: usize = 100;
const MAX_METADATA: usize = 16 * 1024;
const MAX_RECEIPT: usize = 2 * 1024 * 1024;
const MAX_ISSUE_DETAILS: usize = 200;
const LOCAL_SESSIONS: usize = 20_000;
const MCP_SESSIONS: usize = 1_000;

struct ReadBudget {
    sessions: usize,
    metadata_bytes: usize,
    receipt_bytes: usize,
    assessment_bytes: usize,
    assessment_files: usize,
}

const LOCAL_BUDGET: ReadBudget = ReadBudget {
    sessions: LOCAL_SESSIONS,
    metadata_bytes: LOCAL_SESSIONS * MAX_METADATA + 1,
    receipt_bytes: 512 * 1024 * 1024,
    assessment_bytes: 32 * 1024 * 1024,
    assessment_files: 30_000,
};

// A server request shares a worker pool. Keep it within the original ledger
// entry and byte limits and bound small assessment-file opens separately.
const MCP_BUDGET: ReadBudget = ReadBudget {
    sessions: MCP_SESSIONS,
    metadata_bytes: MCP_SESSIONS * MAX_METADATA + 1,
    receipt_bytes: 12 * 1024 * 1024,
    assessment_bytes: 4 * 1024 * 1024,
    assessment_files: 2_000,
};

#[derive(Debug, Clone)]
pub struct InvocationLedgerSource {
    pub path: PathBuf,
    pub synthetic_fixture: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InvocationLedgerReceipt {
    #[serde(flatten)]
    pub projection: InvocationEventsReceipt,
    pub evidence_origin: String,
    /// Fixed error codes only: no stderr, argument values, or file contents.
    pub ingestion_issues: Vec<IngestionIssue>,
    #[serde(default)]
    pub ingestion_issue_count: usize,
    /// Failures whose repository cannot be identified, separate from scoped issues.
    pub unattributed_ingestion_issues: Vec<IngestionIssue>,
    #[serde(default)]
    pub unattributed_ingestion_issue_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IngestionIssue {
    pub invocation_id: Option<String>,
    pub code: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InvocationReceiptView {
    pub schema_version: String,
    pub invocation_id: String,
    pub repo_path: String,
    pub receipt_sha256: String,
    pub json_pointer: Option<String>,
    pub value: Value,
    pub evidence_origin: String,
    pub limitations: Vec<String>,
}

/// Explicit single-session content access, separate from the content-free index.
/// Reads only anchored fixed filenames, never the metadata's receipt path.
pub fn read_invocation_receipt(
    source: &InvocationLedgerSource,
    repo_path: &str,
    invocation_id: &str,
    pointer: Option<&str>,
) -> Result<InvocationReceiptView, String> {
    let identity = canonical_id(invocation_id).ok_or("invalid_invocation_identity")?;
    if pointer
        .is_some_and(|text| !text.starts_with('/') || text.len() > 512 || !valid_pointer(text))
    {
        return Err("invalid_receipt_pointer".into());
    }
    let filter = InvocationFilter {
        repo_path: Some(repo_path.into()),
        ..Default::default()
    };
    project_invocation_events(&[], &filter, 0, 1)?;
    let root = directory(&source.path)?;
    let session = child(&root, &identity, true).map_err(|_| "unsafe_session_directory")?;
    let mut budget = MAX_METADATA + MAX_RECEIPT + 1;
    let metadata = json_file(&session, "invocation.json", &mut budget)?;
    if metadata.get("invocation_id").and_then(Value::as_str) != Some(&identity)
        || repository_identity(&metadata) != Some(repo_path)
    {
        return Err("invocation_scope_or_identity_mismatch".into());
    }
    let raw = bytes(&session, "receipt.json", MAX_RECEIPT, &mut budget)?;
    let supplied = InvocationSession {
        invocation: metadata,
        assessments: vec![],
        receipt_bytes: Some(raw.clone()),
    };
    let projection = project_invocation_events(&[supplied], &filter, 0, 1)?;
    let event = projection
        .invocations
        .first()
        .filter(|event| event.receipt_integrity == ReceiptIntegrity::HashMatched)
        .ok_or("receipt_unavailable_changed_or_invalid")?;
    let receipt: Value = serde_json::from_slice(&raw).map_err(|_| "invalid_receipt_json")?;
    let value = match pointer {
        Some(pointer) => receipt
            .pointer(pointer)
            .cloned()
            .ok_or("receipt_pointer_not_found")?,
        None => receipt,
    };
    Ok(InvocationReceiptView {
        schema_version: "codevetter.invocation-receipt/v1".into(),
        invocation_id: identity,
        repo_path: repo_path.into(),
        receipt_sha256: event
            .receipt_sha256
            .clone()
            .ok_or("receipt_hash_not_recorded")?,
        json_pointer: pointer.map(str::to_owned),
        value,
        evidence_origin: if source.synthetic_fixture {
            "synthetic_fixture"
        } else {
            "unqualified_local_ledger"
        }
        .into(),
        limitations: vec![
            "Receipt integrity identifies captured bytes, not correctness or causal agent benefit. Only the selected session's fixed receipt.json was read; recorded paths were not followed.".into(),
        ],
    })
}

pub fn read_invocation_ledger(
    source: &InvocationLedgerSource,
    filter: &InvocationFilter,
    offset: usize,
    limit: usize,
) -> Result<InvocationLedgerReceipt, String> {
    read_ledger(source, filter, offset, limit, LOCAL_BUDGET)
}

pub(crate) fn read_mcp_invocation_ledger(
    source: &InvocationLedgerSource,
    filter: &InvocationFilter,
    offset: usize,
    limit: usize,
) -> Result<InvocationLedgerReceipt, String> {
    read_ledger(source, filter, offset, limit, MCP_BUDGET)
}

fn read_ledger(
    source: &InvocationLedgerSource,
    filter: &InvocationFilter,
    offset: usize,
    limit: usize,
    mut budget: ReadBudget,
) -> Result<InvocationLedgerReceipt, String> {
    // Reject invalid requests before any filesystem access.
    let mut projection = InvocationProjection::new(filter, offset, limit)?;
    let root = directory(&source.path)?;
    let mut issues = Vec::new();
    let mut unattributed_issues = Vec::new();
    let mut issue_count = 0;
    let mut unattributed_issue_count = 0;
    let mut verification_limited = false;
    for name in names(&root, budget.sessions)? {
        let mut session_issues = Vec::new();
        let mut receipt_limited = false;
        let mut assessment_limited = false;
        let id = canonical_id(&name);
        let mut session = InvocationSession {
            invocation: Value::Null,
            assessments: vec![],
            receipt_bytes: None,
        };
        let loaded = id
            .as_ref()
            .ok_or("invalid_session_identity")
            .and_then(|id| {
                let dir = child(&root, id, true).map_err(|_| "unsafe_session_directory")?;
                session.invocation =
                    json_file(&dir, "invocation.json", &mut budget.metadata_bytes)?;
                if filter
                    .repo_path
                    .as_deref()
                    .is_some_and(|repo| repository_identity(&session.invocation) != Some(repo))
                {
                    return Ok(());
                }
                if session
                    .invocation
                    .get("invocation_id")
                    .and_then(Value::as_str)
                    != Some(id)
                {
                    if let Some(metadata) = session.invocation.as_object_mut() {
                        metadata.insert("invocation_id".into(), Value::Null);
                    } else {
                        session.invocation = Value::Null;
                    }
                    return Err("session_identity_mismatch");
                }
                if !matches_metadata_filters(&session.invocation, filter) {
                    return Ok(());
                }
                // Fixed filename, never the recorded receipt_path. Missing captures
                // are normal for failed launches; declared captures are unavailable.
                if !session
                    .invocation
                    .get("receipt_path")
                    .unwrap_or(&Value::Null)
                    .is_null()
                {
                    match bytes(&dir, "receipt.json", MAX_RECEIPT, &mut budget.receipt_bytes) {
                        Ok(raw) => session.receipt_bytes = Some(raw),
                        Err("byte_budget_exceeded") => {
                            verification_limited = true;
                            receipt_limited = true;
                            session_issues
                                .push(issue(Some(id.clone()), "receipt_scan_budget_exceeded"));
                        }
                        Err(code) => session_issues.push(issue(Some(id.clone()), code)),
                    }
                }
                match child(&dir, "assessments", true) {
                    Ok(_) if budget.assessment_files == 0 || budget.assessment_bytes == 0 => {
                        assessment_limited = true;
                        session_issues
                            .push(issue(Some(id.clone()), "assessment_scan_budget_exceeded"));
                    }
                    Ok(assessments) => {
                        let entries = match names(&assessments, MAX_ASSESSMENTS) {
                            Ok(entries) => entries,
                            Err(_) => {
                                assessment_limited = true;
                                session_issues.push(issue(
                                    Some(id.clone()),
                                    "assessment_scan_limit_or_error",
                                ));
                                return Ok(());
                            }
                        };
                        for name in entries {
                            if budget.assessment_files == 0 {
                                assessment_limited = true;
                                session_issues.push(issue(
                                    Some(id.clone()),
                                    "assessment_scan_budget_exceeded",
                                ));
                                break;
                            }
                            budget.assessment_files -= 1;
                            let value = canonical_id(name.strip_suffix(".json").unwrap_or(""))
                                .ok_or("invalid_assessment_identity")
                                .and_then(|assessment_id| {
                                    let value = json_file(
                                        &assessments,
                                        &name,
                                        &mut budget.assessment_bytes,
                                    )?;
                                    if value.get("assessment_id").and_then(Value::as_str)
                                        != Some(&assessment_id)
                                    {
                                        return Err("assessment_identity_mismatch");
                                    }
                                    Ok(value)
                                });
                            match value {
                                Ok(value) => session.assessments.push(value),
                                Err("byte_budget_exceeded") => {
                                    assessment_limited = true;
                                    session_issues.push(issue(
                                        Some(id.clone()),
                                        "assessment_scan_budget_exceeded",
                                    ));
                                    break;
                                }
                                Err(code) => {
                                    session.assessments.push(Value::Null);
                                    session_issues.push(issue(Some(id.clone()), code));
                                }
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => {
                        session.assessments.push(Value::Null);
                        session_issues.push(issue(Some(id.clone()), "unsafe_assessment_directory"));
                    }
                }
                Ok(())
            });
        if let Err(code) = loaded {
            session_issues.push(issue(id, code));
        }
        verification_limited |= assessment_limited;
        if budget.metadata_bytes == 0 {
            return Err("invocation_ledger_byte_budget_exceeded".into());
        }
        if let Some(repo) = filter.repo_path.as_deref() {
            match repository_identity(&session.invocation) {
                Some(identity) if identity != repo => continue,
                None => {
                    if session_issues.is_empty() {
                        session_issues.push(issue(None, "unknown_repository_identity"));
                    }
                    for issue in &mut session_issues {
                        issue.invocation_id = None;
                    }
                    retain_issues(
                        &mut unattributed_issues,
                        session_issues,
                        &mut unattributed_issue_count,
                    );
                    projection.push(&session, false);
                    continue;
                }
                _ => {}
            }
        }
        retain_issues(&mut issues, session_issues, &mut issue_count);
        // Each valid directory name is unique and is checked against its
        // metadata above. Drop the receipt bytes before opening the next one.
        let assessments_complete =
            !assessment_limited && (!receipt_limited || session.assessments.is_empty());
        projection.push_with_assessments(&session, false, assessments_complete);
    }
    let mut projection = projection.finish();
    projection.limitations.push("Explicit local ledger only; recorded receipt paths are informational. Concurrent recordings are a read snapshot, not a transaction. Hash-bound receipts and agent observations do not establish independent benefit.".into());
    if verification_limited {
        projection.limitations.push(
            "Receipt or assessment verification reached the scan budget. Affected evidence is unavailable and observation totals and filters can be incomplete.".into()
        );
    }
    let omitted_issue_details =
        (issue_count - issues.len()) + (unattributed_issue_count - unattributed_issues.len());
    if omitted_issue_details > 0 {
        projection.limitations.push(format!(
            "{omitted_issue_details} ingestion issue details were omitted after reaching the display limit."
        ));
    }
    Ok(InvocationLedgerReceipt {
        projection,
        evidence_origin: if source.synthetic_fixture {
            "synthetic_fixture"
        } else {
            "unqualified_local_ledger"
        }
        .into(),
        ingestion_issues: issues,
        ingestion_issue_count: issue_count,
        unattributed_ingestion_issues: unattributed_issues,
        unattributed_ingestion_issue_count: unattributed_issue_count,
    })
}

fn retain_issues(output: &mut Vec<IngestionIssue>, issues: Vec<IngestionIssue>, total: &mut usize) {
    let available = MAX_ISSUE_DETAILS.saturating_sub(output.len());
    *total += issues.len();
    output.extend(issues.into_iter().take(available));
}

fn matches_metadata_filters(record: &Value, filter: &InvocationFilter) -> bool {
    [
        ("task_id", filter.task_id.as_deref()),
        ("skill", filter.skill.as_deref()),
        ("state", filter.state.as_deref()),
    ]
    .into_iter()
    .all(|(field, expected)| {
        expected.is_none_or(|expected| record[field].as_str() == Some(expected))
    })
}

fn issue(invocation_id: Option<String>, code: &str) -> IngestionIssue {
    IngestionIssue {
        invocation_id,
        code: code.into(),
    }
}
fn canonical_id(text: &str) -> Option<String> {
    uuid::Uuid::parse_str(text)
        .ok()
        .filter(|id| id.to_string() == text)
        .map(|_| text.into())
}

fn json_file(dir: &File, name: &str, budget: &mut usize) -> Result<Value, &'static str> {
    serde_json::from_slice(&bytes(dir, name, MAX_METADATA, budget)?).map_err(|_| "malformed_json")
}

fn bytes(
    dir: &File,
    name: &str,
    maximum: usize,
    budget: &mut usize,
) -> Result<Vec<u8>, &'static str> {
    let file = child(dir, name, false).map_err(|_| "unavailable_or_unsafe_file")?;
    let metadata = file.metadata().map_err(|_| "unavailable_file_metadata")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err("hard_linked_file");
        }
    }
    if !metadata.is_file() {
        return Err("non_regular_file");
    }
    if metadata.len() > maximum as u64 {
        return Err("file_size_limit");
    }
    if metadata.len() >= *budget as u64 {
        *budget = 0;
        return Err("byte_budget_exceeded");
    }
    let mut raw = Vec::new();
    file.take((maximum + 1).min(*budget) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| "file_read_failed")?;
    *budget = budget.saturating_sub(raw.len());
    if raw.len() > maximum {
        return Err("file_size_limit");
    }
    Ok(raw)
}

#[cfg(unix)]
fn directory(path: &Path) -> Result<File, String> {
    use std::os::unix::fs::OpenOptionsExt;
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir))
    {
        return Err("unsafe_ledger_path".into());
    }
    // Only the fixed filesystem root or current directory is opened by path.
    // Every caller-supplied component is opened relative to its live parent.
    let mut dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(if path.is_absolute() { "/" } else { "." })
        .map_err(|_| "unavailable_or_unsafe_ledger_directory".to_string())?;
    for part in path.components() {
        if let Component::Normal(name) = part {
            let name = name.to_str().ok_or("unsafe_ledger_path")?;
            dir = child(&dir, name, true)
                .map_err(|_| "unavailable_or_unsafe_ledger_directory".to_string())?;
        }
    }
    Ok(dir)
}

#[cfg(unix)]
fn child(dir: &File, name: &str, is_dir: bool) -> std::io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = std::ffi::CString::new(name).map_err(|_| std::io::ErrorKind::InvalidInput)?;
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | if is_dir { libc::O_DIRECTORY } else { 0 };
    // Names are fixed filenames or validated UUIDs, and the parent descriptor
    // stays alive. No intermediate path components or symlinks are followed.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn names(dir: &File, maximum: usize) -> Result<Vec<String>, String> {
    use std::os::fd::AsRawFd;
    // dup ownership transfers to fdopendir; closed on every exit by guard.
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err("ledger_directory_read_failed".into());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        unsafe {
            libc::close(fd);
        }
        return Err("ledger_directory_read_failed".into());
    }
    struct Guard(*mut libc::DIR);
    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                libc::closedir(self.0);
            }
        }
    }
    let guard = Guard(stream);
    let mut result = Vec::new();
    loop {
        // errno distinguishes EOF from readdir failure on supported Unix hosts.
        #[cfg(target_os = "macos")]
        unsafe {
            *libc::__error() = 0;
        }
        #[cfg(target_os = "linux")]
        unsafe {
            *libc::__errno_location() = 0;
        }
        let entry = unsafe { libc::readdir(guard.0) };
        if entry.is_null() {
            if std::io::Error::last_os_error().raw_os_error().unwrap_or(0) != 0 {
                return Err("ledger_directory_read_failed".into());
            }
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }
            .to_str()
            .map_err(|_| "invalid_ledger_entry_name")?;
        if name == "." || name == ".." {
            continue;
        }
        if result.len() == maximum {
            return Err("ledger_entry_limit_exceeded".into());
        }
        result.push(name.into());
    }
    result.sort();
    Ok(result)
}

#[cfg(not(unix))]
fn directory(_: &Path) -> Result<File, String> {
    Err("safe_ledger_ingestion_requires_unix".into())
}
#[cfg(not(unix))]
fn child(_: &File, _: &str, _: bool) -> std::io::Result<File> {
    Err(std::io::ErrorKind::Unsupported.into())
}
#[cfg(not(unix))]
fn names(_: &File, _: usize) -> Result<Vec<String>, String> {
    Err("safe_ledger_ingestion_requires_unix".into())
}

#[cfg(test)]
#[path = "invocation_ledger_tests.rs"]
mod tests;
