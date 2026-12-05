use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);
const EXPECTED_TOOL_COUNT: usize = 31;

#[test]
#[cfg(feature = "browser-agent")]
fn fresh_cli_history_index_enables_a_working_mcp_scope_without_the_app() {
    let root = tempfile::tempdir().expect("fixture");
    let repo = root.path().join("repo");
    let data = root.path().join("fresh-data");
    fs::create_dir(&repo).expect("repo");
    git(&repo, &["init"]);
    git(&repo, &["config", "user.email", "fixture@codevetter.local"]);
    git(&repo, &["config", "user.name", "CodeVetter Fixture"]);
    fs::write(repo.join("README.md"), "# Fresh MCP fixture\n").expect("file");
    fs::write(
        repo.join("graph_fixture.rs"),
        "pub fn fixture_graph_symbol() -> bool { true }\n",
    )
    .expect("graph source file");
    git(&repo, &["add", "README.md", "graph_fixture.rs"]);
    git(&repo, &["commit", "-m", "fixture"]);
    let invoke = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_codevetter"))
            .args(["mcp", "--repo", repo.to_str().expect("repo path"), "--json"])
            .args(flags)
            .env("CODEVETTER_APP_DATA_DIR", &data)
            .output()
            .expect("CLI")
    };
    assert!(
        !invoke(&["--enable"]).status.success(),
        "Unindexed scope must remain disabled"
    );
    let indexed = invoke(&["--index-history"]);
    assert!(
        indexed.status.success(),
        "{}",
        String::from_utf8_lossy(&indexed.stderr)
    );
    let indexed: Value = serde_json::from_slice(&indexed.stdout).expect("index receipt");
    assert_eq!(indexed["settings"]["indexed"], true);
    assert_eq!(
        indexed["settings"]["enabled"], false,
        "Indexing is not access consent"
    );
    let graph_index = invoke(&["--index-graph"]);
    assert!(
        graph_index.status.success(),
        "{}",
        String::from_utf8_lossy(&graph_index.stderr)
    );
    let graph_index: Value = serde_json::from_slice(&graph_index.stdout).expect("graph receipt");
    assert_eq!(graph_index["settings"]["enabled"], false);
    assert!(
        graph_index["structural_graph"]["node_count"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    let enabled = invoke(&["--index-history", "--enable"]);
    assert!(
        enabled.status.success(),
        "{}",
        String::from_utf8_lossy(&enabled.stderr)
    );
    let enabled: Value = serde_json::from_slice(&enabled.stdout).expect("enable receipt");
    let repo_id = enabled["settings"]["repo_id"]
        .as_str()
        .expect("opaque scope");
    let mut sidecar = McpProcess::spawn(&data.join("codevetter.db"), repo_id);
    let initialized = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "fresh-cli-fixture", "version": "1"}}
    }));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    sidecar.notify(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = sidecar.request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    assert!(tools["result"]["tools"].as_array().expect("tools").len() >= 28);
    let catalog = sidecar.call_tool(3, "capability_catalog", json!({}));
    assert_ne!(catalog["result"]["isError"], true, "{catalog}");
    let graph = sidecar.call_tool(4, "graph_query", json!({"query": "fixture_graph_symbol"}));
    assert_ne!(graph["result"]["isError"], true, "{graph}");
    let hits = graph["result"]["structuredContent"]["data"]["data"]["hits"]
        .as_array()
        .expect("graph hits");
    assert!(
        hits.iter()
            .any(|hit| hit["node"]["label"] == "fixture_graph_symbol"),
        "{graph}"
    );
    assert!(invoke(&["--disable"]).status.success());
    let rejected = invoke(&["--index-history", "--disable"]);
    assert!(
        !rejected.status.success(),
        "Contradictory operation must fail"
    );
    assert!(!invoke(&["--index-graph", "--clear-audit"]).status.success());
    sidecar.close();
}

#[test]
fn stdio_requires_initialize_before_2026_inline_requests() {
    assert_inline_requires_initialize("2026-07-28");
}

#[test]
fn stdio_requires_initialize_before_2025_inline_requests() {
    assert_inline_requires_initialize("2025-11-25");
}

fn assert_inline_requires_initialize(version: &str) {
    let fixture = McpFixture::new();
    let mut sidecar = McpProcess::spawn(&fixture.database, fixture.repo_id);
    let response = sidecar.request(inline_request(1, "tools/list", version));
    assert!(
        response.get("result").is_none(),
        "inline {version}: {response}"
    );
    let expected_code = if version == "2026-07-28" {
        -32022
    } else {
        -32600
    };
    assert_eq!(
        response["error"]["code"], expected_code,
        "inline {version}: {response}"
    );
    if version == "2025-11-25" {
        sidecar.notify(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let spoofed = sidecar.request(json!({
            "jsonrpc": "2.0", "id": 2, "method": "initialize",
            "params": {"protocolVersion": version, "capabilities": {},
                "clientInfo": {"name": "inline-fixture", "version": "1"}}
        }));
        assert!(spoofed.get("result").is_none(), "{spoofed}");
        let retry = sidecar.request(inline_request(3, "tools/list", version));
        assert!(retry.get("result").is_none(), "{retry}");
    }
}

#[test]
fn stdio_discovery_does_not_open_a_lifecycle_or_expose_capabilities() {
    let fixture = McpFixture::new();
    let mut sidecar = McpProcess::spawn(&fixture.database, fixture.repo_id);
    let ping = sidecar.request(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}));
    assert_eq!(ping["result"], json!({}), "{ping}");
    for (index, version) in ["2026-07-28", "2025-11-25"].into_iter().enumerate() {
        let response = sidecar.request(inline_request(
            index as i64 + 10,
            "server/discover",
            version,
        ));
        assert_eq!(response["error"]["code"], -32601, "{response}");
        assert!(response.get("result").is_none(), "{response}");
    }
    let initialized = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 20, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "lifecycle-fixture", "version": "1"}}
    }));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    sidecar.notify(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let tools = sidecar.request(json!({"jsonrpc": "2.0", "id": 21, "method": "tools/list"}));
    assert_eq!(
        tools["result"]["tools"].as_array().map(Vec::len),
        Some(EXPECTED_TOOL_COUNT)
    );
    let discovery = sidecar.request(inline_request(23, "server/discover", "2025-11-25"));
    assert_eq!(discovery["error"]["code"], -32601, "{discovery}");
    assert!(discovery.get("result").is_none(), "{discovery}");
    let unsupported = sidecar.request(inline_request(22, "tools/list", "2026-07-28"));
    assert!(unsupported.get("result").is_none(), "{unsupported}");
    assert_eq!(unsupported["error"]["code"], -32022, "{unsupported}");
    sidecar.close();
}

#[test]
fn stdio_initialize_negotiates_supported_and_fallback_versions() {
    let fixture = McpFixture::new();
    for (requested, expected) in [
        ("2024-11-05", "2024-11-05"),
        ("2025-06-18", "2025-06-18"),
        ("2025-11-25", "2025-11-25"),
        ("2026-07-28", "2025-11-25"),
        ("2099-01-01", "2025-11-25"),
    ] {
        let mut sidecar = McpProcess::spawn(&fixture.database, fixture.repo_id);
        let initialized = sidecar.request(json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": requested, "capabilities": {},
                "clientInfo": {"name": "negotiation-fixture", "version": "1"}}
        }));
        assert_eq!(
            initialized["result"]["protocolVersion"], expected,
            "{initialized}"
        );
        sidecar.notify(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let tools = sidecar.request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
        assert_eq!(
            tools["result"]["tools"].as_array().map(Vec::len),
            Some(EXPECTED_TOOL_COUNT)
        );
        if requested == "2026-07-28" {
            let renegotiated = sidecar.request(json!({
                "jsonrpc": "2.0", "id": 3, "method": "initialize",
                "params": {"protocolVersion": requested, "capabilities": {},
                    "clientInfo": {"name": "negotiation-fixture", "version": "1"}}
            }));
            assert_eq!(renegotiated["result"]["protocolVersion"], expected);
            let tools = sidecar.request(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list"}));
            assert_eq!(
                tools["result"]["tools"].as_array().map(Vec::len),
                Some(EXPECTED_TOOL_COUNT)
            );
            assert!(
                tools["result"].get("resultType").is_none(),
                "fallback retained a newer response shape: {tools}"
            );
        }
        sidecar.close();
    }
}

fn inline_request(id: i64, method: &str, version: &str) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": method,
        "params": {"_meta": {
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientInfo": {"name": "inline-fixture", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {}
        }}
    })
}

#[test]
fn stdio_boundary_is_json_only_scoped_and_paginated() {
    let fixture = McpFixture::new();
    let connection = &fixture.connection;
    let repo_path = fixture.repo_path.as_str();
    let head = fixture.head.as_str();
    let repo_id = fixture.repo_id;
    let mut sidecar = fixture.spawn_initialized();

    let tools = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}
    }));
    let tool_definitions = tools["result"]["tools"].as_array().expect("tools");
    assert_eq!(tool_definitions.len(), EXPECTED_TOOL_COUNT);
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "invocation_list"
            && tool["inputSchema"]["additionalProperties"] == false
            && tool["annotations"]["readOnlyHint"] == true
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "capability_catalog" && tool["inputSchema"]["additionalProperties"] == false
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "resolve_evidence_scope"
            && tool["inputSchema"]["additionalProperties"] == false
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "prepare_review" && tool["inputSchema"]["additionalProperties"] == false
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "verification_get_receipt"
            && tool["inputSchema"]["additionalProperties"] == false
            && tool["annotations"]["readOnlyHint"] == true
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "history_list_landmarks"
            && tool["inputSchema"]["additionalProperties"] == false
    }));
    assert!(tool_definitions.iter().any(|tool| {
        tool["name"] == "history_list_contributors"
            && tool["inputSchema"]["additionalProperties"] == false
    }));

    let resources = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 3, "method": "resources/list", "params": {}
    }));
    let repository_uri = resources["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .find_map(|resource| {
            let uri = resource["uri"].as_str()?;
            uri.contains("/repository/").then(|| uri.to_string())
        })
        .expect("repository resource");
    assert!(!repository_uri.contains(repo_path));

    let resource = sidecar.request(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "resources/read",
        "params": {"uri": repository_uri}
    }));
    assert!(resource["result"]["contents"][0]["text"]
        .as_str()
        .is_some_and(|text| text.contains("schemaVersion")));

    let first_page = sidecar.request(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {"name": "history_list_releases", "arguments": {"limit": 1}}
    }));
    let next_cursor = first_page["result"]["structuredContent"]["data"]["data"]["nextCursor"]
        .as_str()
        .expect("release cursor");
    let second_page = sidecar.request(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "history_list_releases",
            "arguments": {"limit": 1, "cursor": next_cursor}
        }
    }));
    assert_ne!(second_page["result"]["isError"], Value::Bool(true));

    let archaeology_resource_uri = resources["result"]["resources"]
        .as_array()
        .expect("resources")
        .iter()
        .find_map(|resource| {
            let uri = resource["uri"].as_str()?;
            uri.contains("/archaeology-catalog/")
                .then(|| uri.to_string())
        })
        .expect("archaeology catalog resource");
    let archaeology_resource = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 7, "method": "resources/read",
        "params": {"uri": archaeology_resource_uri}
    }));
    assert!(archaeology_resource["result"]["contents"][0]["text"]
        .as_str()
        .is_some_and(|text| text.contains("list_rules")));

    let first_rules = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 8, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {"limit": 1}}
    }));
    let first_structured = &first_rules["result"]["structuredContent"];
    assert_eq!(first_structured["repository"]["id"], repo_id);
    assert_eq!(
        first_structured["data"]["data"]["result"]["context"]["repository_id"],
        repo_id
    );
    assert!(!first_structured
        .to_string()
        .contains("archaeology-repository:internal"));
    let rule_cursor = first_structured["data"]["data"]["result"]["page"]["next_cursor"]
        .as_str()
        .expect("rule cursor");
    let second_rules = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 9, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {"limit": 1, "cursor": rule_cursor}}
    }));
    assert_ne!(second_rules["result"]["isError"], Value::Bool(true));

    let cursor_misuse = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 10, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {
            "limit": 1, "cursor": rule_cursor, "filter": {"query": "different"}
        }}
    }));
    assert_eq!(cursor_misuse["result"]["isError"], true);

    let search = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 11, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {
            "filter": {"query": "claim"}
        }}
    }));
    assert_eq!(
        search["result"]["structuredContent"]["data"]["data"]["result"]["items"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );

    let stable_rule = archaeology_digest('1');
    let detail = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 12, "method": "tools/call",
        "params": {"name": "archaeology_get_rule", "arguments": {"rule_id": stable_rule}}
    }));
    assert_eq!(
        detail["result"]["structuredContent"]["data"]["data"]["operation"],
        "get_rule"
    );
    assert!(!detail.to_string().contains(repo_path));
    assert!(!detail.to_string().contains("fixture@codevetter.local"));
    let detail_freshness =
        &detail["result"]["structuredContent"]["data"]["data"]["result"]["context"]["freshness"];
    assert_eq!(detail_freshness["human_review_decisions_present"], true);
    assert_eq!(detail_freshness["human_review_decisions_stale"], false);

    for (id, name, arguments) in [
        (13, "archaeology_list_domains", json!({"limit": 1})),
        (
            14,
            "archaeology_reverse_source",
            json!({"source": {"kind": "span", "span_id": "span:one"}}),
        ),
        (
            15,
            "archaeology_list_relations",
            json!({"rule_id": archaeology_digest('1'), "kinds": ["depends_on"]}),
        ),
        (
            16,
            "archaeology_compare_temporal",
            json!({
                "before": {"kind": "generation", "generation_id": "archaeology-generation:ready"},
                "after": {"kind": "revision", "revision_sha": head}
            }),
        ),
        (
            17,
            "archaeology_hydrate_evidence",
            json!({
                "rule_id": archaeology_digest('1'),
                "evidence": [
                    {"kind": "fact", "evidence_id": "fact:one"},
                    {"kind": "span", "evidence_id": "span:one"}
                ]
            }),
        ),
    ] {
        let response = sidecar.request(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }));
        assert_ne!(response["result"]["isError"], true, "{name}: {response}");
        if name == "archaeology_compare_temporal" {
            let value = &response["result"]["structuredContent"]["data"]["data"]["result"]["value"];
            assert_eq!(value["coverage"], "complete");
            assert_eq!(value["page"]["total_rows"], 0);
            assert_eq!(
                value["before"]["generation_id"],
                "archaeology-generation:ready"
            );
            assert_eq!(value["after"]["revision_sha"], head);
            assert!(!response.to_string().contains("content_hash"));
        }
    }

    let unknown_field = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 18, "method": "tools/call",
        "params": {"name": "archaeology_reverse_source", "arguments": {
            "source": {"kind": "span", "span_id": "span:one", "absolute_path": repo_path}
        }}
    }));
    assert!(unknown_field.get("error").is_some());

    let unknown_method = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 181, "method": "archaeology/unknown", "params": {}
    }));
    assert_eq!(unknown_method["error"]["code"], -32601);

    let malformed_call = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 182, "method": "tools/call",
        "params": {"name": 7, "arguments": []}
    }));
    assert!(matches!(
        malformed_call["error"]["code"].as_i64(),
        Some(-32601) | Some(-32602)
    ));

    let foreign_repo_id = "repo_fedcba9876543210";
    seed_foreign_scope(connection, fixture.root.path(), foreign_repo_id);
    let foreign_uri = codevetter_core::mcp::uri::HistoryResourceUri::new(
        foreign_repo_id,
        "archaeology-catalog",
        "overview",
    )
    .expect("foreign URI")
    .to_string();
    let cross_scope = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 183, "method": "resources/read",
        "params": {"uri": foreign_uri}
    }));
    assert!(cross_scope.get("error").is_some());
    assert!(!cross_scope.to_string().contains(foreign_repo_id));
    assert!(!cross_scope.to_string().contains(repo_path));

    let foreign_identity = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 19, "method": "tools/call",
        "params": {"name": "archaeology_get_rule", "arguments": {
            "rule_id": archaeology_digest('f')
        }}
    }));
    assert_eq!(foreign_identity["result"]["isError"], true);
    assert!(!foreign_identity.to_string().contains("internal"));

    connection
        .execute(
            "UPDATE archaeology_source_units SET classification='protected'
             WHERE generation_id='archaeology-generation:ready' AND source_unit_id='source-unit:one'",
            [],
        )
        .expect("protect source");
    let protected = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 20, "method": "tools/call",
        "params": {"name": "archaeology_hydrate_evidence", "arguments": {
            "rule_id": archaeology_digest('1'),
            "evidence": [{"kind": "span", "evidence_id": "span:one"}]
        }}
    }));
    assert_eq!(protected["result"]["isError"], true);

    seed_current_input_change(connection, head);
    let parser_stale = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 201, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {}}
    }));
    let parser_freshness = &parser_stale["result"]["structuredContent"]["data"]["data"]["result"]
        ["context"]["freshness"];
    assert_eq!(parser_freshness["stale"], true);
    assert!(parser_freshness["reasons"]
        .as_array()
        .is_some_and(|reasons| reasons
            .iter()
            .any(|reason| reason == "parser_identity_changed")));
    assert!(parser_freshness["reasons"]
        .as_array()
        .is_some_and(|reasons| reasons
            .iter()
            .any(|reason| reason == "config_identity_changed")));

    connection
        .execute(
            "UPDATE history_graph_repositories SET indexed_head='stale-history-head'
             WHERE repo_path=?1",
            [repo_path],
        )
        .expect("stale history");
    let history_stale = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 202, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {}}
    }));
    assert_eq!(
        history_stale["result"]["structuredContent"]["freshness"]["history"]["stale"],
        true
    );

    let repository = Path::new(repo_path);
    fs::write(repository.join("README.md"), "fixture changed\n").expect("change fixture");
    git(repository, &["add", "README.md"]);
    git(repository, &["commit", "-m", "change fixture"]);
    let changed_head = git_output(repository, &["rev-parse", "HEAD"]);
    connection
        .execute(
            "UPDATE archaeology_repositories SET current_revision=?2 WHERE repo_path=?1",
            params![repo_path, changed_head],
        )
        .expect("update archaeology revision");
    // Repository freshness is cached briefly so a burst of MCP reads does not
    // spawn Git for every tool call. Cross the cache boundary before asserting
    // that the sidecar observes the new on-disk HEAD.
    thread::sleep(Duration::from_millis(1_100));
    let stale = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 21, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {}}
    }));
    assert_eq!(
        stale["result"]["structuredContent"]["data"]["data"]["result"]["context"]["freshness"]
            ["stale"],
        true
    );
    assert_eq!(
        stale["result"]["structuredContent"]["data"]["data"]["result"]["context"]["freshness"]
            ["human_review_decisions_stale"],
        true
    );
    assert_eq!(
        stale["result"]["structuredContent"]["data"]["data"]["result"]["context"]["freshness"]
            ["human_review_stale_reasons"][0],
        "repository_revision_changed"
    );

    connection
        .execute(
            "UPDATE mcp_repository_scopes SET enabled=0 WHERE repo_id=?1",
            [repo_id],
        )
        .expect("revoke scope");
    let revoked = sidecar.request(json!({
        "jsonrpc": "2.0", "id": 22, "method": "tools/call",
        "params": {"name": "archaeology_list_rules", "arguments": {}}
    }));
    assert_eq!(revoked["result"]["isError"], true);
    assert_eq!(
        revoked["result"]["structuredContent"]["error"]["code"],
        "permission_denied"
    );
    sidecar.close();
}

#[test]
fn stdio_archaeology_catalog_is_bounded_at_100000_rules() {
    let fixture = McpFixture::new();
    seed_scale_catalog(&fixture.connection, 100_000);
    let mut sidecar = fixture.spawn_initialized();

    let first = sidecar.call_tool(30, "archaeology_list_rules", json!({"limit": 100}));
    let result = &first["result"]["structuredContent"]["data"]["data"]["result"];
    assert_eq!(result["page"]["total_rows"], 100_000);
    assert_eq!(result["page"]["returned_rows"], 100);
    assert_eq!(result["page"]["truncated"], true);
    assert!(first.to_string().len() < 256 * 1_024);
    let cursor = result["page"]["next_cursor"]
        .as_str()
        .expect("scale cursor");

    let second = sidecar.call_tool(
        31,
        "archaeology_list_rules",
        json!({"limit": 100, "cursor": cursor}),
    );
    let second_result = &second["result"]["structuredContent"]["data"]["data"]["result"];
    assert_eq!(second_result["page"]["total_rows"], 100_000);
    assert_eq!(second_result["page"]["returned_rows"], 100);
    assert_ne!(
        result["items"][0]["rule_id"],
        second_result["items"][0]["rule_id"]
    );

    let search = sidecar.call_tool(
        32,
        "archaeology_list_rules",
        json!({"filter": {"query": "needle100000"}}),
    );
    let matches = &search["result"]["structuredContent"]["data"]["data"]["result"];
    assert_eq!(matches["page"]["total_rows"], 1);
    assert_eq!(matches["items"][0]["rule_id"], scale_rule_identity(100_000));

    let detail = sidecar.call_tool(
        33,
        "archaeology_get_rule",
        json!({"rule_id": scale_rule_identity(100_000)}),
    );
    assert_eq!(
        detail["result"]["structuredContent"]["data"]["data"]["result"]["value"]["rule_id"],
        scale_rule_identity(100_000)
    );
    sidecar.close();
}

#[test]
fn stdio_pipelines_concurrent_requests_and_exits_cleanly_on_eof() {
    let fixture = McpFixture::new();
    let mut sidecar = fixture.spawn_initialized();
    let expected: BTreeSet<i64> = (1000..1012).collect();
    for id in &expected {
        sidecar.write(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": "archaeology_list_rules", "arguments": {"limit": 1}}
        }));
    }
    let mut received = BTreeSet::new();
    for _ in 0..expected.len() {
        let response = sidecar.response();
        assert_ne!(response["result"]["isError"], true, "{response}");
        received.insert(response["id"].as_i64().expect("response id"));
    }
    assert_eq!(received, expected);
    sidecar.close();
}

#[test]
fn invocation_stdio_preserves_validated_command_and_scoped_failure_accounting() {
    let fixture = McpFixture::new();
    let ledger = fixture.root.path().join("invocation-ledger");
    fs::create_dir(&ledger).unwrap();
    // Canonicalize only this explicitly created trusted fixture, never attack paths.
    let ledger = ledger.canonicalize().unwrap();
    for n in 1..=5 {
        let id = format!("00000000-0000-4000-8000-{n:012}");
        let dir = ledger.join(&id);
        fs::create_dir(&dir).unwrap();
        let mut record = json!({"schema_version":"codevetter.skill-invocation/v1",
            "invocation_id":id, "skill":"codevetter-testing", "repo_path":fixture.repo_path,
            "command":if n == 1 {"scope"} else {"check"},
            "started_at":"2026-10-02T12:00:00Z", "state":"failed", "cli_exit_code":1,
            "raw_args":["PRIVATE_SENTINEL"], "stderr":"PRIVATE_SENTINEL"});
        if n == 3 {
            record["repo_path"] = json!("/synthetic/other");
            record["schema_version"] = json!("unsupported");
        } else if n == 4 {
            record.as_object_mut().unwrap().remove("repo_path");
        } else if n == 5 {
            record["schema_version"] = json!("unsupported");
        }
        fs::write(
            dir.join("invocation.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }
    let mut sidecar =
        McpProcess::spawn_with_ledger(&fixture.database, fixture.repo_id, Some(&ledger));
    let initialized = sidecar.request(json!({"jsonrpc":"2.0", "id":1, "method":"initialize",
        "params":{"protocolVersion":"2025-11-25", "capabilities":{},
            "clientInfo":{"name":"invocation-fixture", "version":"1"}}}));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    sidecar.notify(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}));
    let tools = sidecar.request(json!({"jsonrpc":"2.0", "id":2, "method":"tools/list"}));
    assert!(tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "invocation_list"));
    for (request_id, offset, command) in [(3, 0, "check"), (4, 1, "scope")] {
        let response = sidecar.call_tool(
            request_id,
            "invocation_list",
            json!({"state":"failed", "offset":offset, "limit":1}),
        );
        assert_ne!(response["result"]["isError"], true, "{response}");
        let data = &response["result"]["structuredContent"]["data"]["data"];
        assert_eq!(data["schema_version"], "codevetter.invocation-events/v1");
        assert_eq!(data["total"], 2);
        assert_eq!(data["unreadable_records"], 1);
        assert_eq!(data["unattributed_records"], 1);
        assert_eq!(data["evidence_origin"], "synthetic_fixture");
        assert_eq!(data["invocations"][0]["command"], command);
        assert_eq!(
            data["invocations"][0]["command_provenance"],
            "invocation_metadata"
        );
        assert_eq!(data["invocations"][0]["state"], "failed");
        assert_eq!(data["invocations"][0]["cli_exit_code"], 1);
        assert!(data["invocations"][0].get("repo_path").is_none());
        assert_eq!(
            data["unattributed_ingestion_issues"][0]["code"],
            "unknown_repository_identity"
        );
        assert!(data["unattributed_ingestion_issues"][0]["invocation_id"].is_null());
        assert!(!response.to_string().contains("PRIVATE_SENTINEL"));
        assert!(!response.to_string().contains(&fixture.repo_path));
    }
    for (request_id, args) in [
        (5, json!({"repo_path":"/synthetic/other"})),
        (6, json!({"ledger":"/ignored"})),
        (7, json!({"limit":101})),
    ] {
        let response = sidecar.call_tool(request_id, "invocation_list", args);
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(response.get("result").is_none());
    }
    let empty = sidecar.call_tool(8, "invocation_list", json!({"offset":2, "limit":1}));
    assert_eq!(
        empty["result"]["structuredContent"]["data"]["data"]["total"],
        2
    );
    assert_eq!(
        empty["result"]["structuredContent"]["data"]["data"]["invocations"],
        json!([])
    );
    sidecar.close();
}

#[test]
fn verification_run_summaries_route_through_enabled_scope_and_exclude_raw_records() {
    let fixture = McpFixture::new();
    let mut sidecar = fixture.spawn_initialized();
    let tool = "verification_list_runs";
    let read = |message: &Value| message["result"]["structuredContent"]["data"]["data"].clone();
    assert_eq!(
        read(&sidecar.call_tool(401, tool, json!({})))["runs"],
        json!([])
    );

    let prior_time = "2026-01-01T00:00:01Z";
    let latest_time = "2026-01-01T00:00:02Z";
    for (id, repo, time, outcome) in [
        (
            "private-visible-id",
            fixture.repo_path.as_str(),
            prior_time,
            "passed_with_limits",
        ),
        (
            "private-foreign-id",
            "/outside/repository",
            "2026-01-01T00:00:03Z",
            "failed",
        ),
        (
            "private-unrecognized-id",
            fixture.repo_path.as_str(),
            latest_time,
            "private-outcome",
        ),
    ] {
        fixture.connection.execute(
            "INSERT INTO local_check_runs
             (run_id, schema_version, repo_path, base_sha, head_sha, verdict, task, receipt_json, ran_at)
             VALUES (?1, 'codevetter.local-check/v1', ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![id, repo, "a".repeat(40), "b".repeat(40), outcome,
                "private-task", "unparseable-private-receipt", time],
        ).unwrap();
    }
    let response = sidecar.call_tool(402, tool, json!({"limit":2}));
    let data = read(&response);
    assert_eq!(
        data,
        json!({
            "schema_version": "codevetter.verification-run-summaries/v1",
            "authority": "read_only_projection",
            "runs": [
                {"kind":"local_check","recorded_at":"2026-01-01T00:00:02+00:00","outcome":"unknown"},
                {"kind":"local_check","recorded_at":"2026-01-01T00:00:01+00:00","outcome":"passed_with_limits"}
            ],
        })
    );
    assert!(!response.to_string().contains("private-"));
    assert_eq!(
        read(&sidecar.call_tool(403, tool, json!({"limit":1})))["runs"],
        json!([data["runs"][0]])
    );
    for (id, arguments) in [
        (404, json!({"repo_path":"/outside/repository"})),
        (405, json!({"limit":101})),
    ] {
        let invalid = sidecar.call_tool(id, tool, arguments);
        assert_eq!(invalid["error"]["code"], -32602);
    }

    fixture
        .connection
        .execute(
            "UPDATE mcp_repository_scopes SET enabled=0 WHERE repo_id=?1",
            [fixture.repo_id],
        )
        .unwrap();
    let revoked = sidecar.call_tool(406, tool, json!({}));
    assert_eq!(revoked["result"]["isError"], true);
    assert_eq!(
        revoked["result"]["structuredContent"]["error"]["code"],
        "permission_denied"
    );
    sidecar.close();
}

#[test]
fn saved_local_check_receipts_are_discoverable_by_exact_source_only_in_repository_scope() {
    let fixture = McpFixture::new();
    let mut sidecar = fixture.spawn_initialized();
    let empty = sidecar.call_tool(70, "verification_list_receipts", json!({}));
    assert_eq!(
        empty["result"]["structuredContent"]["data"]["data"]["receipts"],
        json!([])
    );
    let repo_path = &fixture.repo_path;
    let foreign_repo = format!("{repo_path}-other");
    let mut run_ids = Vec::new();
    let private_task = "private-fixture-task-must-not-appear-in-discovery";
    let stored =
        serde_json::from_str::<Value>(include_str!("fixtures/surface-parity/local-check-v1.json"))
            .unwrap();
    let base = stored["canonical_receipt"]["source"]["base_sha"]
        .as_str()
        .unwrap();
    let head = stored["canonical_receipt"]["source"]["head_sha"]
        .as_str()
        .unwrap();
    let another_base = "c".repeat(40);
    let another_head = "d".repeat(40);
    for (index, (stored_repo, base, head)) in [
        (repo_path, base, head),
        (repo_path, another_base.as_str(), head),
        (repo_path, base, another_head.as_str()),
        (&foreign_repo, base, head),
    ]
    .into_iter()
    .enumerate()
    {
        let run_id = format!(
            "local-check-{}",
            uuid::Uuid::from_u128(0xb5e0_0000_0000_4000_8000_0000_0000_0000 + index as u128)
        );
        let ran_at = format!("2026-01-01T00:00:0{index}Z");
        let mut receipt = stored["canonical_receipt"].clone();
        receipt["run_id"] = json!(run_id);
        receipt["repo_path"] = json!(stored_repo);
        receipt["task"] = json!(private_task);
        receipt["source"]["base_sha"] = json!(base);
        receipt["source"]["head_sha"] = json!(head);
        receipt["ran_at"] = json!(ran_at);
        fixture.connection.execute(
            "INSERT INTO local_check_runs (
                run_id, schema_version, repo_path, base_sha, head_sha, verdict, task, receipt_json, ran_at
             ) VALUES (?1, 'codevetter.local-check/v1', ?2, ?3, ?4, 'no_confidence', ?5, ?6, ?7)",
            params![run_id, stored_repo, receipt["source"]["base_sha"].as_str(), receipt["source"]["head_sha"].as_str(),
                private_task, receipt.to_string(), ran_at],
        ).unwrap();
        run_ids.push(run_id);
    }
    let list = sidecar.call_tool(71, "verification_list_receipts", json!({ "limit": 1 }));
    let projection = &list["result"]["structuredContent"]["data"]["data"];
    assert_eq!(
        projection["schema_version"],
        "codevetter.verification-receipt-list/v1"
    );
    assert_eq!(projection["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(projection["receipts"][0]["run_id"], run_ids[2]);
    assert_eq!(projection["receipts"][0]["verdict"], "no_confidence");
    assert!(!list.to_string().contains(private_task));
    assert!(!list.to_string().contains(repo_path));
    let all = sidecar.call_tool(72, "verification_list_receipts", json!({}));
    assert_eq!(
        all["result"]["structuredContent"]["data"]["data"]["receipts"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(!all.to_string().contains(&run_ids[3]));

    for (id, args, expected) in [
        (73, json!({"head_sha":head}), vec![&run_ids[1], &run_ids[0]]),
        (74, json!({"base_sha":base}), vec![&run_ids[2], &run_ids[0]]),
        (
            75,
            json!({"base_sha":base.to_ascii_uppercase(), "head_sha":head, "limit":1}),
            vec![&run_ids[0]],
        ),
        (
            76,
            json!({"base_sha":another_base, "head_sha":another_head}),
            vec![],
        ),
        (77, json!({"head_sha":"a".repeat(64)}), vec![]),
    ] {
        let response = sidecar.call_tool(id, "verification_list_receipts", args);
        let receipts = response["result"]["structuredContent"]["data"]["data"]["receipts"]
            .as_array()
            .unwrap();
        assert_eq!(
            receipts
                .iter()
                .map(|row| row["run_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert!(!response.to_string().contains(&run_ids[3]));
    }
    let retrieved = sidecar.call_tool(78, "verification_get_receipt", json!({"run_id":run_ids[0]}));
    assert_eq!(
        retrieved["result"]["structuredContent"]["data"]["data"]["receipt"]["run_id"],
        run_ids[0]
    );
    for (id, args) in [
        (79, json!({"repo_path":foreign_repo})),
        (80, json!({"head_sha":"main"})),
        (81, json!({"base_sha":null})),
        (82, json!({"base_sha":"a".repeat(39)})),
        (83, json!({"base_sha":"g".repeat(40)})),
    ] {
        let invalid = sidecar.call_tool(id, "verification_list_receipts", args);
        assert_eq!(invalid["error"]["code"], -32602);
    }
    sidecar.close();
}

#[test]
fn saved_trex_previews_are_bounded_and_stay_in_repository_scope() {
    let fixture = McpFixture::new();
    let repo_path = &fixture.repo_path;
    let head = &fixture.head;
    let private_value = "fixture-private-preview-evidence";
    let foreign_repo = format!("{repo_path}-another");
    let mut saved_ids = Vec::new();
    let mut sidecar = fixture.spawn_initialized();
    let empty = sidecar.call_tool(
        21,
        "qa_workspace_inspect",
        json!({"include_recent_previews": true}),
    );
    assert_eq!(
        empty["result"]["structuredContent"]["data"]["data"]["recent_previews"],
        json!([])
    );

    for index in 0..15 {
        let run_id = format!(
            "trex-preview-{}",
            uuid::Uuid::from_u128(0x17bc_912e_16d7_40f8_a48b_0000_0000_0000 + index)
        );
        let stored_repo = if index == 12 {
            &foreign_repo
        } else {
            repo_path
        };
        // This saved row has a payload copied from another scope.
        let receipt_repo = if index == 11 {
            &foreign_repo
        } else {
            stored_repo
        };
        let receipt_json = json!({
            "schema_version": 1,
            "run_id": run_id,
            "repo_path": receipt_repo,
            "source": {"input": private_value},
            "preview": {"final_url": format!("https://private.invalid/{private_value}")},
            "routes": [{"route": private_value}, {"route": "/public"}],
            "journeys": [
                {"pass": true, "screenshot_path": private_value},
                {"pass": false, "trace": {"console_errors": [private_value]}},
            ],
            "limitations": [private_value],
            "summary": private_value
        });
        let ran_at = match index {
            0 => "2026-01-01T12:00:00+12:00".to_string(),
            3 => "2026-01-01T00:00:12-01:00".to_string(),
            _ => format!("2026-01-01T00:00:{index:02}Z"),
        };
        let duration = if index == 13 { -1 } else { 234 };
        let verdict = if index == 14 { private_value } else { "failed" };
        fixture
            .connection
            .execute(
                "INSERT INTO trex_preview_runs (
                    id, repo_path, source_kind, source_input, base_sha, head_sha,
                    preview_url, preview_identity, verdict, summary, receipt_json,
                    duration_ms, ran_at
                ) VALUES (?1, ?2, 'range', ?3, ?4, ?4, ?3, 'verified', ?6,
                          ?3, ?5, ?7, ?8)",
                params![
                    run_id,
                    stored_repo,
                    private_value,
                    head,
                    receipt_json.to_string(),
                    verdict,
                    duration,
                    ran_at,
                ],
            )
            .unwrap();
        saved_ids.push(run_id);
    }

    let tools = sidecar.request(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}));
    let qa_tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "qa_workspace_inspect")
        .unwrap();
    assert_eq!(
        qa_tool["inputSchema"]["properties"]["include_recent_previews"]["type"],
        "boolean"
    );

    let legacy_qa = sidecar.call_tool(3, "qa_workspace_inspect", json!({}));
    let legacy_data = &legacy_qa["result"]["structuredContent"]["data"]["data"];
    assert!(legacy_data.is_object(), "{legacy_qa}");
    assert!(legacy_data.get("recent_previews").is_none());
    let disabled = sidecar.call_tool(
        22,
        "qa_workspace_inspect",
        json!({"include_recent_previews": false}),
    );
    assert_eq!(
        &disabled["result"]["structuredContent"]["data"]["data"],
        legacy_data
    );

    let wrong_type = sidecar.call_tool(
        4,
        "qa_workspace_inspect",
        json!({"include_recent_previews": "true"}),
    );
    assert_eq!(wrong_type["error"]["code"], -32602, "{wrong_type}");

    let list = sidecar.call_tool(
        5,
        "qa_workspace_inspect",
        json!({"include_recent_previews": true}),
    );
    let listed = list["result"]["structuredContent"]["data"]["data"]["recent_previews"]
        .as_array()
        .expect("recent preview list");
    assert_eq!(listed.len(), 10);
    assert_eq!(listed[0]["run_id"], saved_ids[3]);
    assert_eq!(listed[1]["run_id"], saved_ids[11]);
    assert_eq!(listed[9]["run_id"], saved_ids[2]);
    assert!(!list.to_string().contains(private_value));
    assert!(!list.to_string().contains(&foreign_repo));

    let result = sidecar.call_tool(
        6,
        "verification_get_receipt",
        json!({"run_id": saved_ids[1]}),
    );
    let receipt = &result["result"]["structuredContent"]["data"]["data"];
    assert_eq!(
        receipt["schema_version"],
        "codevetter.trex-preview-receipt-projection/v1"
    );
    assert_eq!(receipt["receipt"]["run_id"], saved_ids[1]);
    assert_eq!(receipt["receipt"]["verdict"], "failed");
    assert_eq!(receipt["receipt"]["preview_identity"], "verified");
    assert_eq!(receipt["receipt"]["head_sha"], fixture.head);
    assert_eq!(receipt["receipt"]["duration_ms"], 234);
    assert_eq!(receipt["receipt"]["ran_at"], "2026-01-01T00:00:01+00:00");
    assert_eq!(
        receipt["evidence"],
        json!({
            "route_count": 2, "journey_count": 2, "passed_journey_count": 1, "limitation_count": 1,
        })
    );
    assert!(!result.to_string().contains(private_value));
    assert!(!result.to_string().contains(repo_path));

    fixture
        .connection
        .execute(
            "UPDATE trex_preview_runs
             SET receipt_json=json_set(receipt_json, '$.schema_version', 2) WHERE id=?1",
            [&saved_ids[2]],
        )
        .unwrap();
    let large_id = &saved_ids[4];
    let receipt_json: String = fixture
        .connection
        .query_row(
            "SELECT receipt_json FROM trex_preview_runs WHERE id=?1",
            [large_id],
            |row| row.get(0),
        )
        .unwrap();
    let mut large_receipt: Value = serde_json::from_str(&receipt_json).unwrap();
    large_receipt["summary"] = json!("");
    let fixed_bytes = large_receipt.to_string().len();
    let max_bytes = 8 * 1024 * 1024;
    for bytes in [max_bytes, max_bytes + 1] {
        let padding = bytes - fixed_bytes;
        // The payload stays valid JSON, and the byte and character counts differ.
        large_receipt["summary"] = json!("é".repeat(padding / 2) + &"x".repeat(padding % 2));
        let payload = large_receipt.to_string();
        assert_eq!(payload.len(), bytes);
        fixture
            .connection
            .execute(
                "UPDATE trex_preview_runs SET receipt_json=?1 WHERE id=?2",
                params![payload, large_id],
            )
            .unwrap();
        if bytes == max_bytes {
            let at_limit =
                sidecar.call_tool(23, "verification_get_receipt", json!({"run_id": large_id}));
            assert_eq!(
                at_limit["result"]["structuredContent"]["data"]["data"]["receipt"]["run_id"],
                *large_id
            );
        }
    }

    for (index, run_id) in [
        saved_ids[2].as_str(),
        saved_ids[4].as_str(),
        saved_ids[11].as_str(),
        saved_ids[12].as_str(),
        "trex-preview-invalid",
    ]
    .into_iter()
    .enumerate()
    {
        let denied = sidecar.call_tool(
            7 + index as i64,
            "verification_get_receipt",
            json!({"run_id": run_id}),
        );
        assert_eq!(denied["result"]["isError"], true, "{denied}");
        assert_eq!(
            denied["result"]["structuredContent"]["error"]["message"],
            "T-Rex preview receipt is unavailable for this repository"
        );
    }
    sidecar.close();
}

struct McpFixture {
    root: tempfile::TempDir,
    repo_path: String,
    database: PathBuf,
    connection: Connection,
    head: String,
    repo_id: &'static str,
}

impl McpFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("fixture");
        let repo = root.path().join("repo");
        fs::create_dir(&repo).expect("repo");
        git(&repo, &["init"]);
        git(&repo, &["config", "user.email", "fixture@codevetter.local"]);
        git(&repo, &["config", "user.name", "CodeVetter Fixture"]);
        fs::write(repo.join("README.md"), "fixture\n").expect("file");
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "fixture"]);

        let head = git_output(&repo, &["rev-parse", "HEAD"]);
        let repo_path = repo
            .canonicalize()
            .expect("canonical repo")
            .to_string_lossy()
            .to_string();
        let database = root.path().join("codevetter.db");
        // Match the production database setup, including WAL and the shared
        // busy timeout, before exercising concurrent sidecar reads + audits.
        let connection = codevetter_core::db::init_db(root.path().to_path_buf())
            .expect("production-shaped database");
        connection
            .execute(
                "INSERT INTO history_graph_repositories (
                    repo_path, repository_fingerprint, indexed_head, status,
                    created_at, updated_at
                 ) VALUES (?1, 'fixture', ?2, 'ready', ?3, ?3)",
                params![repo_path, head, "2026-01-01T00:00:00Z"],
            )
            .expect("history repository");
        for (ordinal, sha, committed_at, tag) in [
            (0, "fixture-release-1", "2025-12-01T00:00:00Z", "v0.9.0"),
            (1, "fixture-release-2", "2026-01-01T00:00:00Z", "v1.0.0"),
        ] {
            connection
                .execute(
                    "INSERT INTO history_graph_revisions (
                        repo_path, sha, ordinal, committed_at, author_name, subject,
                        parents_json, tags_json, is_release, is_head, coverage_json
                     ) VALUES (?1, ?2, ?3, ?4, 'Fixture', ?5, '[]', ?6, 1, 0, '{}')",
                    params![
                        repo_path,
                        sha,
                        ordinal,
                        committed_at,
                        format!("Release {tag}"),
                        json!([tag]).to_string()
                    ],
                )
                .expect("release revision");
        }
        let repo_id = "repo_0123456789abcdef";
        connection
            .execute(
                "INSERT INTO mcp_repository_scopes (
                    repo_path, repo_id, enabled, created_at, updated_at
                 ) VALUES (?1, ?2, 1, ?3, ?3)",
                params![repo_path, repo_id, "2026-01-01T00:00:00Z"],
            )
            .expect("scope");
        seed_archaeology_catalog(&connection, &repo_path, &head);
        Self {
            root,
            repo_path,
            database,
            connection,
            head,
            repo_id,
        }
    }

    fn spawn_initialized(&self) -> McpProcess {
        let mut sidecar = McpProcess::spawn(&self.database, self.repo_id);
        let initialized = sidecar.request(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "stdio-fixture", "version": "1"}
            }
        }));
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
        sidecar.notify(json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
        sidecar
    }
}

struct McpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<Result<String, String>>,
    closed: bool,
}

impl McpProcess {
    fn spawn(database: &std::path::Path, repo_id: &str) -> Self {
        Self::spawn_with_ledger(database, repo_id, None)
    }

    fn spawn_with_ledger(database: &Path, repo_id: &str, ledger: Option<&Path>) -> Self {
        let ledger_args = ledger
            .map(|path| {
                vec![
                    "--invocation-ledger".to_string(),
                    path.to_string_lossy().into_owned(),
                    "--invocation-ledger-fixture".to_string(),
                ]
            })
            .unwrap_or_default();
        let mut child = Command::new(env!("CARGO_BIN_EXE_codevetter-mcp"))
            .args([
                "--database",
                database.to_str().expect("database path"),
                "--repo-id",
                repo_id,
            ])
            .args(ledger_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("ALL_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .env_remove("no_proxy")
            .spawn()
            .expect("spawn sidecar");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let message = line.map_err(|error| error.to_string());
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            let mut stderr = BufReader::new(stderr);
            let mut sink = Vec::new();
            let _ = stderr.read_to_end(&mut sink);
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            stdout: receiver,
            closed: false,
        }
    }

    fn request(&mut self, message: Value) -> Value {
        self.write(message);
        self.response()
    }

    fn call_tool(&mut self, id: i64, name: &str, arguments: Value) -> Value {
        self.request(json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}
        }))
    }

    fn response(&mut self) -> Value {
        let line = self
            .stdout
            .recv_timeout(RESPONSE_TIMEOUT)
            .expect("sidecar response timed out")
            .expect("read sidecar stdout");
        serde_json::from_str(&line).expect("sidecar stdout must contain JSON only")
    }

    fn notify(&mut self, message: Value) {
        self.write(message);
    }

    fn write(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().expect("sidecar stdin");
        writeln!(stdin, "{message}").expect("write request");
        stdin.flush().expect("flush request");
    }

    fn close(mut self) {
        self.stdin.take();
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll sidecar") {
                assert!(status.success(), "sidecar exited with {status}");
                self.closed = true;
                return;
            }
            assert!(Instant::now() < deadline, "sidecar did not exit after EOF");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn git(repo: &std::path::Path, arguments: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .status()
        .expect("git");
    assert!(status.success(), "git {}", arguments.join(" "));
}

fn git_output(repo: &std::path::Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(arguments)
        .output()
        .expect("git");
    assert!(output.status.success(), "git {}", arguments.join(" "));
    String::from_utf8(output.stdout)
        .expect("utf8")
        .trim()
        .to_string()
}

fn archaeology_digest(value: char) -> String {
    format!("sha256:{}", value.to_string().repeat(64))
}

fn archaeology_coverage() -> String {
    json!({
        "state": "complete",
        "parser_coverage": "complete",
        "repository_coverage": "complete",
        "temporal_coverage": "unavailable",
        "discovered_source_units": 1,
        "indexed_source_units": 1,
        "discovered_bytes": 100,
        "indexed_bytes": 100,
        "reasons": []
    })
    .to_string()
}

fn scale_rule_identity(ordinal: usize) -> String {
    format!("sha256:{ordinal:064x}")
}

fn seed_scale_catalog(connection: &Connection, rule_count: usize) {
    assert!(rule_count >= 2);
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("scale begin");
    connection
        .execute(
            "WITH RECURSIVE sequence(ordinal) AS (
               SELECT 3 UNION ALL SELECT ordinal + 1 FROM sequence WHERE ordinal < ?1
             )
             INSERT INTO archaeology_rules
               (generation_id,rule_id,repository_id,revision_sha,kind,title,lifecycle,trust,
                confidence,parser_identity,algorithm_identity,coverage_json,created_at,
                identity_schema_version,stable_rule_identity,evidence_identity,
                contradiction_identity,description_identity,continuity_identity,
                parser_compatibility_identity,identity_provenance_json)
             SELECT 'archaeology-generation:ready',printf('occurrence:scale:%06d',ordinal),
                    'archaeology-repository:internal',?2,'validation',
                    printf('Scale claim rule %06d',ordinal),'candidate','deterministic','high',
                    ?3,?4,?5,'2026-01-01T00:00:00Z',2,
                    'sha256:' || printf('%064x',ordinal),?6,?7,?8,?9,?10,'{}'
             FROM sequence",
            params![
                rule_count,
                "scale-revision",
                archaeology_digest('b'),
                archaeology_digest('c'),
                archaeology_coverage(),
                archaeology_digest('3'),
                archaeology_digest('4'),
                archaeology_digest('5'),
                archaeology_digest('6'),
                archaeology_digest('7')
            ],
        )
        .expect("scale rules");
    connection
        .execute(
            "WITH RECURSIVE sequence(ordinal) AS (
               SELECT 3 UNION ALL SELECT ordinal + 1 FROM sequence WHERE ordinal < ?1
             )
             INSERT INTO archaeology_rule_search_manifest
               (generation_id,rule_id,title,clause_text,domain_text)
             SELECT 'archaeology-generation:ready',printf('occurrence:scale:%06d',ordinal),
                    printf('Scale claim rule %06d',ordinal),
                    printf('Bounded catalog qualification needle%06d',ordinal),'Scale'
             FROM sequence",
            [rule_count],
        )
        .expect("scale search manifest");
    connection
        .execute(
            "INSERT INTO archaeology_rule_clauses
               (generation_id,rule_id,clause_id,ordinal,clause_text,trust,confidence,caveats_json)
             VALUES ('archaeology-generation:ready',printf('occurrence:scale:%06d',?1),
                     'clause:scale-detail',0,'The bounded scale rule is inspectable.',
                     'deterministic','high','[]')",
            [rule_count],
        )
        .expect("scale detail clause");
    connection.execute_batch("COMMIT").expect("scale commit");
}

fn seed_foreign_scope(connection: &Connection, root: &Path, repo_id: &str) {
    let repo = root.join("foreign-repo");
    fs::create_dir(&repo).expect("foreign repo");
    git(&repo, &["init"]);
    git(&repo, &["config", "user.email", "foreign@codevetter.local"]);
    git(&repo, &["config", "user.name", "Foreign Fixture"]);
    fs::write(repo.join("README.md"), "foreign\n").expect("foreign file");
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-m", "foreign fixture"]);
    let head = git_output(&repo, &["rev-parse", "HEAD"]);
    let path = repo
        .canonicalize()
        .expect("foreign canonical repo")
        .to_string_lossy()
        .to_string();
    connection
        .execute(
            "INSERT INTO history_graph_repositories
               (repo_path,repository_fingerprint,indexed_head,status,created_at,updated_at)
             VALUES (?1,'foreign-fixture',?2,'ready',?3,?3)",
            params![path, head, "2026-01-01T00:00:00Z"],
        )
        .expect("foreign history repository");
    connection
        .execute(
            "INSERT INTO mcp_repository_scopes
               (repo_path,repo_id,enabled,created_at,updated_at)
             VALUES (?1,?2,1,?3,?3)",
            params![path, repo_id, "2026-01-01T00:00:00Z"],
        )
        .expect("foreign scope");
}

fn seed_current_input_change(connection: &Connection, revision: &str) {
    connection
        .execute(
            "INSERT INTO archaeology_generations
               (generation_id,repository_id,schema_version,revision_sha,source_identity,
                parser_identity,algorithm_identity,config_identity,status,coverage_json,created_at)
             VALUES ('archaeology-generation:staging','archaeology-repository:internal',2,
                     ?1,?2,?3,?4,?5,'staging',?6,'2026-01-01T00:00:03Z')",
            params![
                revision,
                archaeology_digest('a'),
                archaeology_digest('8'),
                archaeology_digest('c'),
                archaeology_digest('9'),
                archaeology_coverage()
            ],
        )
        .expect("staging generation");
    connection
        .execute(
            "INSERT INTO archaeology_jobs
               (job_id,repository_id,generation_id,owner_id,stage,state,updated_at)
             VALUES ('archaeology-job:stale-inputs','archaeology-repository:internal',
                     'archaeology-generation:staging','owner:fixture','parse','running',
                     '2026-01-01T00:00:04Z')",
            [],
        )
        .expect("active archaeology job");
}

fn seed_archaeology_catalog(connection: &Connection, repo_path: &str, revision: &str) {
    let repository = "archaeology-repository:internal";
    let generation = "archaeology-generation:ready";
    connection
        .execute(
            "INSERT INTO archaeology_repositories
             (repository_id,repo_path,source_identity,current_revision,ready_generation_id,
              created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?6)",
            params![
                repository,
                repo_path,
                archaeology_digest('a'),
                revision,
                generation,
                "2026-01-01T00:00:00Z"
            ],
        )
        .expect("archaeology repository");
    connection
        .execute(
            "INSERT INTO archaeology_generations
             (generation_id,repository_id,schema_version,revision_sha,source_identity,
              parser_identity,algorithm_identity,config_identity,status,coverage_json,
              created_at,published_at)
             VALUES (?1,?2,2,?3,?4,?5,?6,?7,'ready',?8,?9,?9)",
            params![
                generation,
                repository,
                revision,
                archaeology_digest('a'),
                archaeology_digest('b'),
                archaeology_digest('c'),
                archaeology_digest('d'),
                archaeology_coverage(),
                "2026-01-01T00:00:00Z"
            ],
        )
        .expect("archaeology generation");
    connection
        .execute(
            "INSERT INTO archaeology_source_units
             (generation_id,source_unit_id,path_identity,relative_path,content_hash,
              hash_algorithm,language,dialect,parser_id,parser_version,classification,
              byte_count,line_count,coverage_json)
             VALUES (?1,'source-unit:one','source-path:one','src/claims.cbl',?2,
                     'sha256','cobol','fixed','parser:cobol','1','source',100,10,?3)",
            params![generation, "e".repeat(64), archaeology_coverage()],
        )
        .expect("archaeology source");
    connection
        .execute(
            "INSERT INTO archaeology_source_spans
             (generation_id,span_id,source_unit_id,revision_sha,start_byte,end_byte,
              start_line,start_column,end_line,end_column)
             VALUES (?1,'span:one','source-unit:one',?2,10,30,2,1,3,4)",
            params![generation, revision],
        )
        .expect("archaeology span");
    connection
        .execute(
            "INSERT INTO archaeology_facts
             (generation_id,fact_id,kind,label,parser_id,trust,confidence,attributes_json)
             VALUES (?1,'fact:one','predicate','Claim amount is positive','parser:cobol',
                     'extracted','high','[]')",
            [generation],
        )
        .expect("archaeology fact");
    connection
        .execute(
            "INSERT INTO archaeology_evidence_links
             (generation_id,owner_kind,owner_id,evidence_kind,evidence_id,role)
             VALUES (?1,'fact','fact:one','span','span:one','supporting')",
            [generation],
        )
        .expect("archaeology fact span");

    for (occurrence, stable, title, clause) in [
        (
            "occurrence:one",
            archaeology_digest('1'),
            "Eligible claims are scheduled",
            "clause:one",
        ),
        (
            "occurrence:two",
            archaeology_digest('2'),
            "Positive claims require review",
            "clause:two",
        ),
    ] {
        connection
            .execute(
                "INSERT INTO archaeology_rules
                 (generation_id,rule_id,repository_id,revision_sha,kind,title,lifecycle,trust,
                  confidence,parser_identity,algorithm_identity,coverage_json,created_at,
                  identity_schema_version,stable_rule_identity,evidence_identity,
                  contradiction_identity,description_identity,continuity_identity,
                  parser_compatibility_identity,identity_provenance_json)
                 VALUES (?1,?2,?3,?4,'validation',?5,'candidate','deterministic','high',
                         ?6,?7,?8,?9,2,?10,?11,?12,?13,?14,?15,'{}')",
                params![
                    generation,
                    occurrence,
                    repository,
                    revision,
                    title,
                    archaeology_digest('b'),
                    archaeology_digest('c'),
                    archaeology_coverage(),
                    "2026-01-01T00:00:00Z",
                    stable,
                    archaeology_digest('3'),
                    archaeology_digest('4'),
                    archaeology_digest('5'),
                    archaeology_digest('6'),
                    archaeology_digest('7')
                ],
            )
            .expect("archaeology rule");
        connection
            .execute(
                "INSERT INTO archaeology_rule_search_manifest
                 (generation_id,rule_id,title,clause_text,domain_text)
                 VALUES (?1,?2,?3,'A claim is handled when its amount is positive.','Claims')",
                params![generation, occurrence, title],
            )
            .expect("archaeology search manifest");
        connection
            .execute(
                "INSERT INTO archaeology_rule_clauses
                 (generation_id,rule_id,clause_id,ordinal,clause_text,trust,confidence,caveats_json)
                 VALUES (?1,?2,?3,0,'A claim is handled when its amount is positive.',
                         'deterministic','high','[]')",
                params![generation, occurrence, clause],
            )
            .expect("archaeology clause");
        connection
            .execute(
                "INSERT INTO archaeology_evidence_links
                 (generation_id,owner_kind,owner_id,evidence_kind,evidence_id,role)
                 VALUES (?1,'rule_clause',?2,'fact','fact:one','supporting'),
                        (?1,'rule_clause',?2,'span','span:one','supporting')",
                params![generation, clause],
            )
            .expect("archaeology clause evidence");
        connection
            .execute(
                "INSERT INTO archaeology_rule_domains
                 (generation_id,rule_id,domain_id,domain_label)
                 VALUES (?1,?2,'domain:claims','Claims')",
                params![generation, occurrence],
            )
            .expect("archaeology domain");
    }
    connection
        .execute(
            "INSERT INTO archaeology_rule_relations
             (generation_id,relation_id,from_rule_id,to_rule_id,kind,trust,summary)
             VALUES (?1,'relation:dependency','occurrence:one','occurrence:two',
                     'depends_on','deterministic','Uses the reviewed claim rule')",
            [generation],
        )
        .expect("archaeology relation");
    let candidate_event = archaeology_digest('e');
    connection
        .execute(
            "INSERT INTO archaeology_rule_review_events
             (event_id,repository_id,rule_id,generation_id,decision,reviewer_id,
              evidence_identity,created_at,event_schema_version,event_stream_identity,
              logical_sequence,stable_rule_identity,contradiction_identity,
              description_identity,continuity_identity,parser_identity,actor_kind,
              reviewer_provenance_json,legacy_stale)
             VALUES (?1,?2,'occurrence:one',?3,'candidate','codevetter:local',?4,
                     '2026-01-01T00:00:01Z',2,?5,1,?6,?7,?8,?9,?10,
                     'deterministic_policy','{}',0)",
            params![
                candidate_event,
                repository,
                generation,
                archaeology_digest('3'),
                archaeology_digest('0'),
                archaeology_digest('1'),
                archaeology_digest('4'),
                archaeology_digest('5'),
                archaeology_digest('6'),
                archaeology_digest('b')
            ],
        )
        .expect("candidate review event");
    connection
        .execute(
            "INSERT INTO archaeology_rule_review_events
             (event_id,repository_id,rule_id,generation_id,decision,reviewer_id,
              evidence_identity,created_at,event_schema_version,event_stream_identity,
              logical_sequence,stable_rule_identity,contradiction_identity,
              description_identity,continuity_identity,parser_identity,prior_event_id,
              actor_kind,reviewer_provenance_json,legacy_stale)
             VALUES (?1,?2,'occurrence:one',?3,'accepted','reviewer:local',?4,
                     '2026-01-01T00:00:02Z',2,?5,2,?6,?7,?8,?9,?10,?11,
                     'human','{}',0)",
            params![
                archaeology_digest('f'),
                repository,
                generation,
                archaeology_digest('3'),
                archaeology_digest('0'),
                archaeology_digest('1'),
                archaeology_digest('4'),
                archaeology_digest('5'),
                archaeology_digest('6'),
                archaeology_digest('b'),
                candidate_event
            ],
        )
        .expect("accepted review event");
    connection
        .execute(
            "INSERT INTO archaeology_temporal_generations
             (temporal_generation_identity,repository_id,generation_id,revision_sha,
              source_schema_version,catalog_identity,rule_count,coverage_state,
              coverage_reasons_json,created_at)
             VALUES (?1,?2,?3,?4,2,?5,2,'complete','[]','2026-01-01T00:00:00Z')",
            params![
                archaeology_digest('8'),
                repository,
                generation,
                revision,
                archaeology_digest('9')
            ],
        )
        .expect("archaeology temporal generation");
}
