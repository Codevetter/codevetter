use crate::{
    commands::{
        business_rule_archaeology::read::ArchaeologyReadRequest,
        history_graph::HistoryLandmarkKind,
        history_read::{contributors::HistoryContributorScope, HistorySearchKind},
        structural_graph::query::GraphQueryFilter,
    },
    mcp::{
        contracts::tool_fields,
        limits::{MAX_HOPS, MAX_PAGE_SIZE},
    },
};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct McpHistoryFilter {
    kinds: Vec<HistorySearchKind>,
    from: Option<String>,
    to: Option<String>,
}

impl McpHistoryFilter {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let from = self.from.as_deref().map(parse_filter_time).transpose()?;
        let to = self.to.as_deref().map(parse_filter_time).transpose()?;
        if from.zip(to).is_some_and(|(from, to)| from > to) {
            return Err("History filter 'from' must not be after 'to'".to_string());
        }
        Ok(())
    }

    pub(crate) fn includes_kind(&self, kind: &HistorySearchKind) -> bool {
        self.kinds.is_empty() || self.kinds.contains(kind)
    }

    pub(crate) fn includes_time(&self, value: Option<&str>) -> bool {
        let Some(value) = value.and_then(|value| parse_filter_time(value).ok()) else {
            return self.from.is_none() && self.to.is_none();
        };
        let after_start = self
            .from
            .as_deref()
            .and_then(|value| parse_filter_time(value).ok())
            .is_none_or(|from| value >= from);
        let before_end = self
            .to
            .as_deref()
            .and_then(|value| parse_filter_time(value).ok())
            .is_none_or(|to| value <= to);
        after_start && before_end
    }
}

fn parse_filter_time(value: &str) -> Result<crate::timeutil::Rfc3339Order, String> {
    crate::timeutil::rfc3339_order(value)
        .map_err(|_| "History filter dates must be RFC 3339 timestamps".to_string())
}

pub(super) fn is_full_commit_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn validate_tool_arguments(
    name: &str,
    arguments: &Map<String, Value>,
) -> Result<(), String> {
    let allowed = tool_fields(name).ok_or_else(|| "Unknown CodeVetter history tool".to_string())?;
    if let Some(field) = arguments
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        return Err(format!("Unknown '{field}' argument for {name}"));
    }

    for field in [
        "query",
        "node",
        "from",
        "to",
        "entity",
        "review_id",
        "run_id",
        "task",
        "change",
        "scope_value",
        "fix_completed_at",
        "task_id",
        "skill",
        "state",
        "assessment",
    ] {
        if let Some(value) = arguments.get(field) {
            let maximum = match field {
                "run_id" => 128,
                "change" | "scope_value" => 512,
                _ => 4_096,
            };
            let text = value
                .as_str()
                .filter(|text| text.len() <= maximum)
                .ok_or_else(|| format!("'{field}' must be a bounded string"))?;
            if text.trim().is_empty() {
                return Err(format!("'{field}' must not be empty"));
            }
        }
    }
    if let Some(run_id) = arguments.get("run_id").and_then(Value::as_str) {
        if !run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
        {
            return Err(
                "'run_id' may contain only ASCII letters, numbers, dash, underscore, dot, or colon"
                    .to_string(),
            );
        }
    }
    for field in ["base_sha", "head_sha"] {
        if let Some(value) = arguments.get(field) {
            if !value.as_str().is_some_and(is_full_commit_id) {
                return Err(format!("'{field}' must be a full Git commit ID"));
            }
        }
    }
    if let Some(value) = arguments.get("cursor") {
        value
            .as_str()
            .filter(|cursor| cursor.len() <= 2_048)
            .ok_or_else(|| "'cursor' must be a bounded string".to_string())?;
    }
    validate_integer(arguments, "limit", 1, MAX_PAGE_SIZE)?;
    validate_integer(arguments, "offset", 0, 1_000_000)?;
    validate_integer(arguments, "depth", 1, MAX_HOPS)?;

    if name == "resolve_evidence_scope" {
        let consumer = arguments
            .get("consumer")
            .and_then(Value::as_str)
            .filter(|value| matches!(*value, "testing" | "performance"))
            .ok_or_else(|| "'consumer' must be testing or performance".to_string())?;
        let _ = consumer;
        let kind = arguments
            .get("scope_kind")
            .and_then(Value::as_str)
            .filter(|value| matches!(*value, "flow" | "change" | "codebase"))
            .ok_or_else(|| "'scope_kind' must be flow, change, or codebase".to_string())?;
        match (kind, arguments.get("scope_value")) {
            ("codebase", None) => {}
            ("codebase", Some(_)) => {
                return Err("'scope_value' must be omitted for codebase scope".to_string())
            }
            (_, Some(_)) => {}
            (_, None) => {
                return Err("'scope_value' is required for flow and change scope".to_string())
            }
        }
    }

    if name == "qa_workspace_inspect" {
        if arguments
            .get("include_recent_previews")
            .is_some_and(|value| !value.is_boolean())
        {
            return Err("'include_recent_previews' must be a boolean".to_string());
        }
        if let Some(value) = arguments.get("fix_completed_at").and_then(Value::as_str) {
            crate::timeutil::parse_rfc3339(value)
                .map_err(|_| "'fix_completed_at' must be an RFC3339 timestamp".to_string())?;
        }
    }

    if name.starts_with("graph_") {
        if let Some(value) = arguments.get("filter") {
            validate_object_keys(value, "filter", &["node_kinds", "edge_kinds", "trust"])?;
            let filter: GraphQueryFilter = serde_json::from_value(value.clone())
                .map_err(|_| "'filter' has an invalid shape".to_string())?;
            if filter.node_kinds.len() > 32
                || filter.edge_kinds.len() > 32
                || filter.trust.len() > 4
            {
                return Err("'filter' exceeds its bounded arrays".to_string());
            }
        }
    }
    if let Some(value) = arguments.get("history_filter") {
        validate_object_keys(value, "history_filter", &["kinds", "from", "to"])?;
        let filter: McpHistoryFilter = serde_json::from_value(value.clone())
            .map_err(|_| "'history_filter' has an invalid shape".to_string())?;
        if filter.kinds.len() > 5 {
            return Err("'history_filter.kinds' exceeds 5 values".to_string());
        }
        filter.validate()?;
    }
    if let Some(value) = arguments.get("landmark_kind") {
        serde_json::from_value::<HistoryLandmarkKind>(value.clone())
            .map_err(|_| "'landmark_kind' is invalid".to_string())?;
    }
    if let Some(value) = arguments.get("contributor_scope") {
        let scope: HistoryContributorScope = serde_json::from_value(value.clone())
            .map_err(|_| "'contributor_scope' has an invalid shape".to_string())?;
        match scope {
            HistoryContributorScope::ReleaseCycleThrough { tag, to_inclusive } => {
                if tag.trim().is_empty() || tag.len() > 256 {
                    return Err("'contributor_scope.tag' must be a bounded string".to_string());
                }
                validate_optional_full_sha(
                    to_inclusive.as_deref(),
                    "contributor_scope.to_inclusive",
                )?;
            }
            HistoryContributorScope::ExactInterval {
                from_exclusive,
                to_inclusive,
            } => {
                validate_optional_full_sha(
                    from_exclusive.as_deref(),
                    "contributor_scope.from_exclusive",
                )?;
                validate_optional_full_sha(Some(&to_inclusive), "contributor_scope.to_inclusive")?;
            }
        }
    }
    for field in ["reference", "before", "after"] {
        if let Some(value) = arguments.get(field) {
            if name == "archaeology_compare_temporal" {
                continue;
            }
            validate_tagged_selector(
                value,
                field,
                &[("revision", "revision"), ("release", "tag"), ("date", "at")],
            )?;
        }
    }
    if let Some(value) = arguments.get("selector") {
        validate_tagged_selector(
            value,
            "selector",
            &[
                ("event", "event_id"),
                ("entity", "entity_id"),
                ("revision", "revision"),
                ("release", "tag"),
                ("episode_key", "key"),
            ],
        )?;
    }
    if let Some(evidence) = arguments.get("evidence") {
        let count = evidence
            .as_array()
            .map(Vec::len)
            .filter(|count| (1..=crate::mcp::limits::MAX_EVIDENCE_IDS).contains(count))
            .ok_or_else(|| "'evidence' must be a bounded non-empty array".to_string())?;
        let _ = count;
    }
    let _ = archaeology_request(name, arguments, "mcp-validation-scope")?;
    Ok(())
}

pub(crate) fn archaeology_request(
    name: &str,
    arguments: &Map<String, Value>,
    repository_id: &str,
) -> Result<Option<ArchaeologyReadRequest>, String> {
    let operation = match name {
        "archaeology_list_rules" => "list_rules",
        "archaeology_list_domains" => "list_domains",
        "archaeology_get_rule" => "get_rule",
        "archaeology_reverse_source" => "reverse_source",
        "archaeology_list_relations" => "list_relations",
        "archaeology_compare_temporal" => "compare_temporal",
        "archaeology_hydrate_evidence" => "hydrate_evidence",
        _ => return Ok(None),
    };
    let mut request = arguments.clone();
    request.insert("operation".into(), Value::String(operation.into()));
    request.insert(
        "repository_id".into(),
        Value::String(repository_id.to_string()),
    );
    serde_json::from_value(Value::Object(request))
        .map(Some)
        .map_err(|_| format!("Arguments for '{name}' have an invalid shape"))
}

fn validate_integer(
    arguments: &Map<String, Value>,
    field: &str,
    minimum: usize,
    maximum: usize,
) -> Result<(), String> {
    let Some(value) = arguments.get(field) else {
        return Ok(());
    };
    let value = value
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
        .filter(|value| (*value >= minimum) && (*value <= maximum))
        .ok_or_else(|| format!("'{field}' must be between {minimum} and {maximum}"))?;
    let _ = value;
    Ok(())
}

fn validate_optional_full_sha(value: Option<&str>, field: &str) -> Result<(), String> {
    if value.is_some_and(|value| {
        !matches!(value.len(), 40 | 64) || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }) {
        return Err(format!("'{field}' must be a full Git SHA"));
    }
    Ok(())
}

fn validate_object_keys(value: &Value, field: &str, allowed: &[&str]) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("'{field}' must be an object"))?;
    if object.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("'{field}' contains an unknown field"));
    }
    Ok(())
}

fn validate_tagged_selector(
    value: &Value,
    field: &str,
    variants: &[(&str, &str)],
) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("'{field}' must be an object"))?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("'{field}.kind' is required"))?;
    let payload = variants
        .iter()
        .find_map(|(variant, payload)| (*variant == kind).then_some(*payload))
        .ok_or_else(|| format!("'{field}.kind' is invalid"))?;
    if object.len() != 2 || object.keys().any(|key| key != "kind" && key != payload) {
        return Err(format!("'{field}' contains an unknown field"));
    }
    object
        .get(payload)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty() && value.len() <= 4_096)
        .ok_or_else(|| format!("'{field}.{payload}' must be a bounded string"))?;
    Ok(())
}
