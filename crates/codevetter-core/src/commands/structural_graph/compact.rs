//! Portable structural navigation projection. Binary ordinals and location
//! deltas retain identity and source coordinates without retaining evidence text.
mod wire;

use super::types::{
    stable_graph_id, GraphOrigin, GraphSourceAnchor, GraphTrust, StructuralGraphCoverage,
    StructuralGraphEdge, StructuralGraphEngineInfo, StructuralGraphNode, StructuralGraphSnapshot,
    STRUCTURAL_GRAPH_SCHEMA_VERSION,
};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use wire::{frame, invalid, read_columns, signed, varint, write_columns, Reader, Result};

pub use wire::MAX_FILE_BYTES;
pub const PROFILE: &str = "structural_navigation";
const MAX_NODES: usize = 500_000;
const MAX_EDGES: usize = 1_000_000;
const MAX_ANCHORS: usize = 2_000_000;
const MAX_DICTIONARY_ENTRIES: usize = 1_000_000;
const MAX_CANDIDATE_LIST_BYTES: usize = 64 * 1024;
const MAX_EXPANDED_STRING_BYTES: usize = 192 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactGraphMetadata {
    pub schema_version: i64,
    pub snapshot_id: String,
    pub repo_path: String,
    pub repo_head: Option<String>,
    pub source_cursor: Option<String>,
    pub engine: StructuralGraphEngineInfo,
    pub coverage: StructuralGraphCoverage,
    pub created_at: String,
    pub truncated: bool,
    pub nodes: usize,
    pub edges: usize,
    pub anchors: usize,
}

pub struct CompactGraph {
    pub metadata: CompactGraphMetadata,
    pub snapshot: StructuralGraphSnapshot,
}

#[derive(Default)]
struct Dictionary {
    names: Vec<String>,
    ordinals: HashMap<String, u64>,
}

impl Dictionary {
    fn key(&mut self, value: Option<&str>) -> u64 {
        let Some(value) = value else { return 0 };
        if let Some(ordinal) = self.ordinals.get(value) {
            return *ordinal;
        }
        self.names.push(value.into());
        let ordinal = self.names.len() as u64;
        self.ordinals.insert(value.into(), ordinal);
        ordinal
    }
}

struct Vocabulary<'a> {
    names: Vec<&'a str>,
    remaining_string_bytes: Cell<usize>,
}

impl<'a> Vocabulary<'a> {
    fn open(input: &mut Reader<'a>) -> Result<Self> {
        let count =
            usize::try_from(input.varint()?).map_err(|_| invalid("dictionary too large"))?;
        if count > MAX_DICTIONARY_ENTRIES {
            return Err(invalid("dictionary too large"));
        }
        let mut names = Vec::new();
        for _ in 0..count {
            names.push(
                std::str::from_utf8(input.frame()?)
                    .map_err(|_| invalid("invalid dictionary text"))?,
            );
        }
        Ok(Self {
            names,
            remaining_string_bytes: Cell::new(MAX_EXPANDED_STRING_BYTES),
        })
    }

    fn copy(&self, value: &str) -> Result<String> {
        self.charge(value.len())?;
        Ok(value.into())
    }

    fn charge(&self, bytes: usize) -> Result<()> {
        let remaining = self
            .remaining_string_bytes
            .get()
            .checked_sub(bytes)
            .ok_or_else(|| invalid("expanded strings exceed the navigation limit"))?;
        self.remaining_string_bytes.set(remaining);
        Ok(())
    }

    fn optional(&self, reader: &mut Reader<'_>) -> Result<Option<String>> {
        match reader.varint()? {
            0 => Ok(None),
            n => {
                let index = usize::try_from(n - 1)
                    .map_err(|_| invalid("string ordinal is out of range"))?;
                let value = self
                    .names
                    .get(index)
                    .ok_or_else(|| invalid("string ordinal is out of range"))?;
                self.copy(value).map(Some)
            }
        }
    }

    fn required(&self, reader: &mut Reader<'_>) -> Result<String> {
        self.optional(reader)?
            .ok_or_else(|| invalid("missing string"))
    }

    fn trust(&self, reader: &mut Reader<'_>) -> Result<GraphTrust> {
        let value = self.required(reader)?;
        let trust = GraphTrust::from_storage(&value);
        (trust.as_str() == value)
            .then_some(trust)
            .ok_or_else(|| invalid("unknown trust"))
    }

    fn origin(&self, reader: &mut Reader<'_>) -> Result<GraphOrigin> {
        let value = self.required(reader)?;
        let origin = GraphOrigin::from_storage(&value);
        (origin.as_str() == value)
            .then_some(origin)
            .ok_or_else(|| invalid("unknown origin"))
    }

    fn candidates(&self, reader: &mut Reader<'_>) -> Result<Vec<String>> {
        let Some(value) = self.optional(reader)? else {
            return Ok(Vec::new());
        };
        if value.len() > MAX_CANDIDATE_LIST_BYTES {
            return Err(invalid("candidate list exceeds the format limit"));
        }
        let candidates: Vec<String> = parse_json(value.as_bytes())?;
        self.charge(value.len() + candidates.capacity() * size_of::<String>())?;
        Ok(candidates)
    }
}

pub fn pack(snapshot: &StructuralGraphSnapshot) -> Result<Vec<u8>> {
    check_schema(snapshot.schema_version)?;
    let anchors = snapshot
        .nodes
        .iter()
        .map(|node| node.sources.len())
        .chain(snapshot.edges.iter().map(|edge| edge.sources.len()))
        .sum();
    check_counts(snapshot.nodes.len(), snapshot.edges.len(), anchors)?;
    let metadata = CompactGraphMetadata {
        schema_version: snapshot.schema_version,
        snapshot_id: snapshot.id.clone(),
        repo_path: snapshot.repo_path.clone(),
        repo_head: snapshot.repo_head.clone(),
        source_cursor: snapshot.cursor.clone(),
        engine: snapshot.engine.clone(),
        coverage: snapshot.coverage.clone(),
        created_at: snapshot.created_at.clone(),
        truncated: snapshot.truncated,
        nodes: snapshot.nodes.len(),
        edges: snapshot.edges.len(),
        anchors,
    };
    let mut nodes: Vec<_> = snapshot.nodes.iter().collect();
    nodes.sort_unstable_by_key(|node| {
        (
            &node.path,
            node.sources.first().and_then(|anchor| anchor.start_line),
            &node.id,
        )
    });
    let ordinals: HashMap<_, _> = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    if ordinals.len() != nodes.len() {
        return Err(invalid("duplicate node identity"));
    }
    let mut edges = snapshot
        .edges
        .iter()
        .map(|edge| {
            let from = ordinals
                .get(edge.from.as_str())
                .ok_or_else(|| invalid("missing edge source"))?;
            let to = ordinals
                .get(edge.to.as_str())
                .ok_or_else(|| invalid("missing edge target"))?;
            Ok((*to, *from, edge))
        })
        .collect::<Result<Vec<_>>>()?;
    edges.sort_unstable_by_key(|&(to, from, edge)| (to, from, &edge.kind, &edge.id));

    let mut dictionary = Dictionary::default();
    let mut records = Vec::new();
    pack_nodes(&mut records, &mut dictionary, &nodes)?;
    pack_edges(&mut records, &mut dictionary, &nodes, &edges)?;
    let mut payload = Vec::new();
    frame(&mut payload, &json(&metadata)?)?;
    if dictionary.names.len() > MAX_DICTIONARY_ENTRIES {
        return Err(invalid("dictionary too large"));
    }
    varint(&mut payload, dictionary.names.len() as u64);
    for name in &dictionary.names {
        frame(&mut payload, name.as_bytes())?;
    }
    payload.extend(records);
    let file = wire::encode(&payload)?;
    decode_payload(&payload)?;
    Ok(file)
}

pub fn unpack(file: &[u8]) -> Result<CompactGraph> {
    let raw = wire::decode(file)?;
    decode_payload(&raw)
}

fn decode_payload(raw: &[u8]) -> Result<CompactGraph> {
    let mut input = Reader::new(raw);
    let header = input.frame()?;
    if header.len() > 256 * 1024 {
        return Err(invalid("metadata exceeds the format limit"));
    }
    let metadata: CompactGraphMetadata = parse_json(header)?;
    check_schema(metadata.schema_version)?;
    check_counts(metadata.nodes, metadata.edges, metadata.anchors)?;
    let dictionary = Vocabulary::open(&mut input)?;
    let mut anchors = metadata.anchors;
    let mut nodes = unpack_nodes(&mut input, &dictionary, metadata.nodes, &mut anchors)?;
    let mut edges = unpack_edges(
        &mut input,
        &dictionary,
        &nodes,
        metadata.edges,
        &mut anchors,
    )?;
    input.finish()?;
    if anchors != 0 {
        return Err(invalid("source anchor count mismatch"));
    }
    nodes.sort_unstable_by(|a, b| (&a.kind, &a.label, &a.id).cmp(&(&b.kind, &b.label, &b.id)));
    edges.sort_unstable_by(|a, b| {
        (&a.kind, &a.from, &a.to, &a.id).cmp(&(&b.kind, &b.from, &b.to, &b.id))
    });
    let snapshot = StructuralGraphSnapshot {
        schema_version: metadata.schema_version,
        id: metadata.snapshot_id.clone(),
        repo_path: metadata.repo_path.clone(),
        repo_head: metadata.repo_head.clone(),
        created_at: metadata.created_at.clone(),
        engine: metadata.engine.clone(),
        coverage: metadata.coverage.clone(),
        truncated: metadata.truncated,
        cursor: metadata.source_cursor.clone(),
        ignore_fingerprint: None,
        nodes: nodes.into(),
        edges,
        diagnostics: Vec::new(),
        communities: Vec::new(),
        files: Vec::new(),
        metrics: Vec::new(),
        clone_groups: Vec::new(),
    };
    Ok(CompactGraph { metadata, snapshot })
}

fn pack_nodes(
    out: &mut Vec<u8>,
    dict: &mut Dictionary,
    nodes: &[&StructuralGraphNode],
) -> Result<()> {
    let mut columns: [Vec<u8>; 11] = std::array::from_fn(|_| Vec::new());
    let mut anchors = AnchorColumns::default();
    for node in nodes {
        let values = [
            Some(node.kind.as_str()),
            Some(&node.label),
            node.path.as_deref(),
            node.qualified_name.as_deref(),
            Some(node.trust.as_str()),
            Some(node.origin.as_str()),
            node.language.as_deref(),
            node.detail.as_deref(),
            node.community_id.as_deref(),
        ];
        for (col, value) in columns[..9].iter_mut().zip(values) {
            varint(col, dict.key(value));
        }
        let hash = compact_node_hash(node);
        if let Some(hash) = hash {
            varint(&mut columns[9], 0);
            columns[10].extend_from_slice(&hash.to_le_bytes());
        } else {
            varint(&mut columns[9], dict.key(Some(&node.id)));
        }
        anchors.push(dict, &node.sources, node.path.as_deref(), 0);
    }
    write_columns(out, columns)?;
    write_columns(out, anchors.0)
}

fn unpack_nodes(
    input: &mut Reader<'_>,
    dict: &Vocabulary<'_>,
    count: usize,
    remaining: &mut usize,
) -> Result<Vec<StructuralGraphNode>> {
    let mut cols = read_columns::<11>(input)?;
    let mut anchors = read_columns::<6>(input)?;
    let mut nodes = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..count {
        let kind = dict.required(&mut cols[0])?;
        let id = match dict.optional(&mut cols[9])? {
            Some(id) => id,
            None => {
                dict.charge(kind.len() + 17)?;
                format!(
                    "{kind}:{:016x}",
                    u64::from_le_bytes(cols[10].take(8)?.try_into().unwrap())
                )
            }
        };
        if !seen.insert(dict.copy(&id)?) {
            return Err(invalid("duplicate node identity"));
        }
        let path = dict.optional(&mut cols[2])?;
        let sources = read_anchors(dict, &mut anchors, path.as_deref(), 0, remaining)?;
        nodes.push(StructuralGraphNode {
            id,
            kind,
            path,
            sources,
            label: dict.required(&mut cols[1])?,
            qualified_name: dict.optional(&mut cols[3])?,
            trust: dict.trust(&mut cols[4])?,
            origin: dict.origin(&mut cols[5])?,
            language: dict.optional(&mut cols[6])?,
            detail: dict.optional(&mut cols[7])?,
            community_id: dict.optional(&mut cols[8])?,
        });
    }
    finish_columns(cols.into_iter().chain(anchors))?;
    Ok(nodes)
}

fn pack_edges(
    out: &mut Vec<u8>,
    dict: &mut Dictionary,
    nodes: &[&StructuralGraphNode],
    edges: &[(usize, usize, &StructuralGraphEdge)],
) -> Result<()> {
    let mut columns: [Vec<u8>; 7] = std::array::from_fn(|_| Vec::new());
    let mut anchors = AnchorColumns::default();
    let mut prior_to = 0;
    for &(to, from, edge) in edges {
        varint(&mut columns[0], (to - prior_to) as u64);
        varint(&mut columns[1], signed(from as i64 - to as i64));
        prior_to = to;
        let candidates = (!edge.candidates.is_empty())
            .then(|| serde_json::to_string(&edge.candidates))
            .transpose()
            .map_err(|error| error.to_string())?;
        let fallback = (edge.id != canonical_edge_id(&edge.kind, &edge.from, &edge.to))
            .then_some(edge.id.as_str());
        let values = [
            Some(edge.kind.as_str()),
            Some(edge.trust.as_str()),
            Some(edge.origin.as_str()),
            fallback,
            candidates.as_deref(),
        ];
        for (col, value) in columns[2..].iter_mut().zip(values) {
            varint(col, dict.key(value));
        }
        let (path, line) = source_location(nodes[from]);
        anchors.push(dict, &edge.sources, path, line);
    }
    write_columns(out, columns)?;
    write_columns(out, anchors.0)
}

fn unpack_edges(
    input: &mut Reader<'_>,
    dict: &Vocabulary<'_>,
    nodes: &[StructuralGraphNode],
    count: usize,
    remaining: &mut usize,
) -> Result<Vec<StructuralGraphEdge>> {
    let mut cols = read_columns::<7>(input)?;
    let mut anchors = read_columns::<6>(input)?;
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    let mut to = 0_usize;
    for _ in 0..count {
        let step =
            usize::try_from(cols[0].varint()?).map_err(|_| invalid("invalid edge target"))?;
        to = to
            .checked_add(step)
            .ok_or_else(|| invalid("invalid edge target"))?;
        let target = nodes
            .get(to)
            .ok_or_else(|| invalid("invalid edge target"))?;
        let from = to
            .checked_add_signed(
                isize::try_from(cols[1].signed()?).map_err(|_| invalid("invalid edge source"))?,
            )
            .and_then(|value| nodes.get(value))
            .ok_or_else(|| invalid("invalid edge source"))?;
        let kind = dict.required(&mut cols[2])?;
        let id = dict
            .optional(&mut cols[5])?
            .unwrap_or_else(|| canonical_edge_id(&kind, &from.id, &target.id));
        if !seen.insert(dict.copy(&id)?) {
            return Err(invalid("duplicate edge identity"));
        }
        let (path, line) = source_location(from);
        edges.push(StructuralGraphEdge {
            id,
            kind,
            from: dict.copy(&from.id)?,
            to: dict.copy(&target.id)?,

            trust: dict.trust(&mut cols[3])?,
            origin: dict.origin(&mut cols[4])?,
            candidates: dict.candidates(&mut cols[6])?,
            sources: read_anchors(dict, &mut anchors, path, line, remaining)?,
            evidence: String::new(),
        });
    }
    finish_columns(cols.into_iter().chain(anchors))?;
    Ok(edges)
}

#[derive(Default)]
struct AnchorColumns([Vec<u8>; 6]);

impl AnchorColumns {
    fn push(
        &mut self,
        dict: &mut Dictionary,
        anchors: &[GraphSourceAnchor],
        path: Option<&str>,
        line: u32,
    ) {
        varint(&mut self.0[0], anchors.len() as u64);
        for anchor in anchors {
            let same_path = Some(anchor.path.as_str()) == path;
            let prior_line = if same_path { line } else { 0 };
            let values = [
                if same_path {
                    0
                } else {
                    dict.key(Some(&anchor.path))
                },
                coordinate_delta(anchor.start_line, prior_line),
                coordinate_delta(anchor.start_column, 0),
                coordinate_delta(anchor.end_line, anchor.start_line.unwrap_or(0)),
                coordinate_delta(anchor.end_column, anchor.start_column.unwrap_or(0)),
            ];
            for (col, value) in self.0[1..].iter_mut().zip(values) {
                varint(col, value);
            }
        }
    }
}

fn read_anchors(
    dict: &Vocabulary<'_>,
    cols: &mut [Reader<'_>; 6],
    path: Option<&str>,
    line: u32,
    remaining: &mut usize,
) -> Result<Vec<GraphSourceAnchor>> {
    let count = usize::try_from(cols[0].varint()?).map_err(|_| invalid("invalid anchor count"))?;
    *remaining = remaining
        .checked_sub(count)
        .ok_or_else(|| invalid("invalid anchor count"))?;
    let mut anchors = Vec::new();
    for _ in 0..count {
        let override_path = dict.optional(&mut cols[1])?;
        let base_line = if override_path.is_none() { line } else { 0 };
        let anchor_path = match override_path {
            Some(path) => path,
            None => dict.copy(path.ok_or_else(|| invalid("missing anchor path"))?)?,
        };
        let start_line = read_coordinate(&mut cols[2], base_line)?;
        let start_column = read_coordinate(&mut cols[3], 0)?;
        anchors.push(GraphSourceAnchor {
            path: anchor_path,
            start_line,
            start_column,
            end_line: read_coordinate(&mut cols[4], start_line.unwrap_or(0))?,
            end_column: read_coordinate(&mut cols[5], start_column.unwrap_or(0))?,
            excerpt: None,
        });
    }
    Ok(anchors)
}

fn coordinate_delta(value: Option<u32>, base: u32) -> u64 {
    value.map_or(0, |value| signed(i64::from(value) - i64::from(base)) + 1)
}

fn read_coordinate(reader: &mut Reader<'_>, base: u32) -> Result<Option<u32>> {
    let value = reader.varint()?;
    if value == 0 {
        return Ok(None);
    }
    let delta = value - 1;
    let signed = (delta >> 1) as i64 ^ -((delta & 1) as i64);
    let coordinate = i64::from(base)
        .checked_add(signed)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| invalid("invalid source coordinate"))?;
    Ok(Some(coordinate))
}

fn source_location(node: &StructuralGraphNode) -> (Option<&str>, u32) {
    node.sources
        .first()
        .map_or((node.path.as_deref(), 0), |anchor| {
            (Some(anchor.path.as_str()), anchor.start_line.unwrap_or(0))
        })
}

fn compact_node_hash(node: &StructuralGraphNode) -> Option<u64> {
    let suffix = node.id.strip_prefix(&node.kind)?.strip_prefix(':')?;
    let hash = u64::from_str_radix(suffix, 16).ok()?;
    (format!("{hash:016x}") == suffix).then_some(hash)
}

fn canonical_edge_id(kind: &str, from: &str, to: &str) -> String {
    stable_graph_id("edge", &format!("{kind}\0{from}\0{to}"))
}

fn check_counts(nodes: usize, edges: usize, anchors: usize) -> Result<()> {
    if nodes > MAX_NODES || edges > MAX_EDGES || anchors > MAX_ANCHORS {
        return Err(invalid("graph exceeds the navigation limits"));
    }
    Ok(())
}

fn check_schema(schema_version: i64) -> Result<()> {
    if schema_version != STRUCTURAL_GRAPH_SCHEMA_VERSION {
        return Err(invalid("unsupported snapshot schema"));
    }
    Ok(())
}

fn finish_columns<'a>(columns: impl Iterator<Item = Reader<'a>>) -> Result<()> {
    for col in columns {
        col.finish()?;
    }
    Ok(())
}

fn json<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|error| error.to_string())
}

fn parse_json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    serde_json::from_slice(bytes).map_err(|error| invalid(&error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "requires a SQLite copy and snapshot ID in CODEVETTER_COMPACT_GRAPH_{PROBE,SNAPSHOT}"]
    fn compact_navigation_qualifies_existing_fixture() {
        let path = std::env::var_os("CODEVETTER_COMPACT_GRAPH_PROBE").expect("SQLite copy");
        let snapshot_id =
            std::env::var("CODEVETTER_COMPACT_GRAPH_SNAPSHOT").expect("exact snapshot ID");
        let conn =
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .unwrap();
        let repo: String = conn
            .query_row(
                "SELECT repo_path FROM structural_graph_snapshots WHERE id = ?",
                [&snapshot_id],
                |row| row.get(0),
            )
            .unwrap();
        let canonical = super::super::storage::load_snapshot_by_id(&conn, &repo, &snapshot_id)
            .unwrap()
            .unwrap();
        let packed = pack(&canonical).unwrap();
        let opened = unpack(&packed).unwrap();
        assert!(
            packed.len() <= 5_000_000,
            "representative graph exceeded 5 MB"
        );
        assert_eq!(
            (opened.snapshot.nodes.len(), opened.snapshot.edges.len()),
            (canonical.nodes.len(), canonical.edges.len())
        );
        let without_excerpt = |anchors: &mut [GraphSourceAnchor]| {
            for anchor in anchors {
                anchor.excerpt = None;
            }
        };
        for (actual, mut expected) in opened
            .snapshot
            .nodes
            .iter()
            .zip(canonical.nodes.iter().cloned())
        {
            without_excerpt(&mut expected.sources);
            assert_eq!(actual, &expected);
        }
        for (actual, mut expected) in opened
            .snapshot
            .edges
            .iter()
            .zip(canonical.edges.iter().cloned())
        {
            expected.evidence.clear();
            without_excerpt(&mut expected.sources);
            assert_eq!(actual, &expected);
        }
        println!(
            "{}",
            json!({
                "snapshot_id": opened.metadata.snapshot_id,
                "repo_head": opened.metadata.repo_head,
                "file_bytes": packed.len(),
                "exact_node_rows": opened.metadata.nodes,
                "exact_edge_rows": opened.metadata.edges,
                "exact_source_coordinates": opened.metadata.anchors,
            })
        );
    }

    #[test]
    fn navigation_preserves_topology_locations_and_nonderivable_ids() {
        let snapshot: StructuralGraphSnapshot = serde_json::from_value(json!({
            "schema_version": STRUCTURAL_GRAPH_SCHEMA_VERSION,
            "id": "snapshot:fixture",
            "repo_path": "/fixture",
            "repo_head": "abc",
            "cursor": "indexed-tree",
            "created_at": "2026-01-01T00:00:00Z",
            "engine": {"id":"fixture","version":"1","bundled":true,"syntax_aware":true},
            "coverage": StructuralGraphCoverage::default(),
            "truncated": false,
            "nodes": [
                {
                    "id": "function:0000000000000001", "kind": "function", "label": "call",
                    "qualified_name": "crate::call", "path": "src/a.rs", "language": "rust",
                    "trust": "extracted", "origin": "syntax", "detail": "canonical detail",
                    "sources":[{"path":"src/a.rs","start_line":20,"start_column":3,"end_line":21,
                                "end_column":0,"excerpt":"canonical excerpt"}]
                },
                {"id":"imported-B","kind":"function","label":"β","path":"src/b.rs","trust":"legacy",
                 "sources":[{"path":"src/b.rs","start_line":0},{"path":"src/detail.rs","end_line":4}]}
            ],
            "edges": [
                {"id": canonical_edge_id("calls","function:0000000000000001","imported-B"),
                 "from":"function:0000000000000001","to":"imported-B","kind":"calls","evidence":"canonical proof",
                 "trust":"inferred","origin":"resolution","candidates":["imported-B"],
                 "sources":[{"path":"src/a.rs","start_line":17,"start_column":5,"end_line":17,"end_column":7}]},
                {"id":"imported edge","from":"imported-B","to":"function:0000000000000001","kind":"imports",
                 "evidence":"canonical import","origin":"imported_node_link",
                 "sources":[{"path":"src/c.rs","start_line":30}]}
            ]
        })).unwrap();
        let packed = pack(&snapshot).unwrap();
        let opened = unpack(&packed).unwrap();
        assert_eq!(opened.metadata.anchors, 5);
        assert_eq!(opened.snapshot.repo_head, snapshot.repo_head);
        assert_eq!(opened.metadata.source_cursor, snapshot.cursor);
        let mut expected_nodes = snapshot.nodes.clone();
        for node in expected_nodes.iter_mut() {
            for source in &mut node.sources {
                source.excerpt = None;
            }
        }
        let mut expected_edges = snapshot.edges.clone();
        for edge in &mut expected_edges {
            edge.evidence.clear();
        }
        assert_eq!(opened.snapshot.nodes, expected_nodes);
        assert_eq!(opened.snapshot.edges, expected_edges);

        // Warm the index on the same public snapshot with a different order.
        use super::super::query::{resolve_node, search, GraphQueryFilter};
        let mut reversed = snapshot.clone();
        reversed.nodes.reverse();
        let wanted = "function:0000000000000001";
        for view in [&reversed, &opened.snapshot, &reversed] {
            assert_eq!(resolve_node(view, wanted).unwrap().id, wanted);
            let results = search(view, wanted, &GraphQueryFilter::default(), Some(1));
            assert_eq!(results.hits.first().unwrap().node.id, wanted);
        }

        let mut invalid = snapshot.clone();
        invalid.edges.push(invalid.edges[0].clone());
        assert!(pack(&invalid)
            .unwrap_err()
            .contains("duplicate edge identity"));
        invalid.edges.pop();
        invalid.repo_path = "x".repeat(256 * 1024);
        assert!(pack(&invalid).unwrap_err().contains("metadata exceeds"));
        invalid.schema_version += 1;
        assert!(pack(&invalid)
            .unwrap_err()
            .contains("unsupported snapshot schema"));

        let mut corrupt = packed.clone();
        corrupt[8] ^= 1;
        assert!(unpack(&corrupt).is_err());
        assert!(unpack(&packed[..40]).is_err());
        assert!(unpack(&packed[..packed.len() - 1]).is_err());
        assert!(unpack(&packed[..packed.len() - 2]).is_err());
        assert!(unpack(&packed[..packed.len() - 3]).is_err());
        assert!(unpack(&packed[..packed.len() - 4]).is_err());
        let mut trailing = packed;
        trailing.push(0);
        assert!(unpack(&trailing).is_err());
    }
}
