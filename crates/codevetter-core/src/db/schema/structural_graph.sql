-- ================================================================
-- Canonical Structural Repository Graph (schema v3)
-- ================================================================

CREATE TABLE IF NOT EXISTS structural_graph_snapshots (
    id                  TEXT PRIMARY KEY,
    repo_path           TEXT NOT NULL,
    repo_head           TEXT,
    schema_version      INTEGER NOT NULL,
    engine_id           TEXT NOT NULL,
    engine_version      TEXT NOT NULL,
    engine_json         TEXT NOT NULL,
    cursor              TEXT,
    ignore_fingerprint  TEXT,
    coverage_json       TEXT NOT NULL,
    truncated           INTEGER NOT NULL DEFAULT 0,
    status              TEXT NOT NULL DEFAULT 'ready',
    created_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_structural_graph_snapshots_repo_created
    ON structural_graph_snapshots(repo_path, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_structural_graph_snapshots_repo_head
    ON structural_graph_snapshots(repo_path, repo_head);

CREATE TABLE IF NOT EXISTS structural_graph_snapshot_files (
    snapshot_id   TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    path          TEXT NOT NULL,
    language      TEXT,
    content_hash  TEXT,
    disposition   TEXT NOT NULL,
    byte_size     INTEGER NOT NULL DEFAULT 0,
    node_count    INTEGER NOT NULL DEFAULT 0,
    edge_count    INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (snapshot_id, path)
);

CREATE TABLE IF NOT EXISTS structural_graph_nodes (
    snapshot_id     TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    id              TEXT NOT NULL,
    kind            TEXT NOT NULL,
    label           TEXT NOT NULL,
    qualified_name  TEXT,
    path            TEXT,
    detail          TEXT,
    language        TEXT,
    community_id    TEXT,
    trust           TEXT NOT NULL,
    origin          TEXT NOT NULL,
    PRIMARY KEY (snapshot_id, id)
);

CREATE INDEX IF NOT EXISTS idx_structural_graph_nodes_path
    ON structural_graph_nodes(snapshot_id, path);
CREATE INDEX IF NOT EXISTS idx_structural_graph_nodes_kind
    ON structural_graph_nodes(snapshot_id, kind, label);
CREATE TABLE IF NOT EXISTS structural_graph_edges (
    snapshot_id     TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    id              TEXT NOT NULL,
    from_id         TEXT NOT NULL,
    to_id           TEXT NOT NULL,
    kind            TEXT NOT NULL,
    evidence        TEXT NOT NULL,
    trust           TEXT NOT NULL,
    origin          TEXT NOT NULL,
    candidates_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY (snapshot_id, id)
);

CREATE INDEX IF NOT EXISTS idx_structural_graph_edges_kind
    ON structural_graph_edges(snapshot_id, kind);

CREATE TABLE IF NOT EXISTS structural_graph_sources (
    snapshot_id   TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    target_kind   TEXT NOT NULL,
    target_id     TEXT NOT NULL,
    ordinal       INTEGER NOT NULL,
    path          TEXT NOT NULL,
    start_line    INTEGER,
    start_column  INTEGER,
    end_line      INTEGER,
    end_column    INTEGER,
    excerpt       TEXT,
    PRIMARY KEY (snapshot_id, target_kind, target_id, ordinal)
);

CREATE TABLE IF NOT EXISTS structural_graph_metric_facts (
    snapshot_id    TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    id             TEXT NOT NULL,
    node_id        TEXT NOT NULL,
    path           TEXT NOT NULL,
    scope_kind     TEXT NOT NULL,
    language       TEXT NOT NULL,
    public_surface INTEGER NOT NULL DEFAULT 0,
    fact_json      TEXT NOT NULL,
    PRIMARY KEY (snapshot_id, id)
);

CREATE INDEX IF NOT EXISTS idx_structural_graph_metric_facts_path
    ON structural_graph_metric_facts(snapshot_id, path, scope_kind);

CREATE TABLE IF NOT EXISTS structural_graph_clone_groups (
    snapshot_id        TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    id                 TEXT NOT NULL,
    syntax_fingerprint TEXT NOT NULL,
    normalized_tokens  INTEGER NOT NULL,
    group_json         TEXT NOT NULL,
    PRIMARY KEY (snapshot_id, id)
);

CREATE TABLE IF NOT EXISTS structural_graph_communities (
    snapshot_id       TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    id                TEXT NOT NULL,
    label             TEXT NOT NULL,
    member_count      INTEGER NOT NULL,
    hub_node_ids_json TEXT NOT NULL DEFAULT '[]',
    bridge_ids_json   TEXT NOT NULL DEFAULT '[]',
    score             REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (snapshot_id, id)
);

CREATE TABLE IF NOT EXISTS structural_graph_diagnostics (
    snapshot_id  TEXT NOT NULL REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    ordinal      INTEGER NOT NULL,
    severity     TEXT NOT NULL,
    code         TEXT NOT NULL,
    message      TEXT NOT NULL,
    path         TEXT,
    language     TEXT,
    PRIMARY KEY (snapshot_id, ordinal)
);

CREATE TABLE IF NOT EXISTS structural_graph_file_cursors (
    repo_path       TEXT NOT NULL,
    path            TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    language        TEXT,
    engine_version  TEXT NOT NULL,
    indexed_at      TEXT NOT NULL,
    PRIMARY KEY (repo_path, path)
);


-- Graph queries load by snapshot and use the primary keys or retained ordering indexes.
DROP INDEX IF EXISTS idx_structural_graph_nodes_qualified;
DROP INDEX IF EXISTS idx_structural_graph_nodes_community;
DROP INDEX IF EXISTS idx_structural_graph_edges_from;
DROP INDEX IF EXISTS idx_structural_graph_edges_to;
DROP INDEX IF EXISTS idx_structural_graph_sources_path;
DROP INDEX IF EXISTS idx_structural_graph_metric_facts_node;
DROP INDEX IF EXISTS idx_structural_graph_clone_groups_fingerprint;
DROP INDEX IF EXISTS idx_structural_graph_snapshot_files_disposition;
DROP INDEX IF EXISTS idx_structural_graph_file_cursors_repo;

-- Superseded snapshots keep their original ID and exact evidence in this table.
CREATE TABLE IF NOT EXISTS structural_graph_packed_snapshots (
    snapshot_id             TEXT PRIMARY KEY REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    encoding                TEXT NOT NULL,
    payload                 BLOB NOT NULL,
    uncompressed_bytes      INTEGER NOT NULL,
    node_count              INTEGER NOT NULL,
    edge_count              INTEGER NOT NULL,
    diagnostic_count        INTEGER NOT NULL
);

-- The snapshot row is written in the same transaction as its normalized
-- contents. Triggers also cover writers from before packed storage.
CREATE TABLE IF NOT EXISTS structural_graph_snapshot_writes (
    snapshot_id TEXT PRIMARY KEY REFERENCES structural_graph_snapshots(id) ON DELETE CASCADE,
    token BLOB NOT NULL
);

CREATE TRIGGER IF NOT EXISTS structural_graph_snapshot_insert_token
AFTER INSERT ON structural_graph_snapshots BEGIN
    INSERT INTO structural_graph_snapshot_writes (snapshot_id, token) VALUES (NEW.id, randomblob(16))
    ON CONFLICT(snapshot_id) DO UPDATE SET token = excluded.token;
END;

CREATE TRIGGER IF NOT EXISTS structural_graph_snapshot_update_token
AFTER UPDATE ON structural_graph_snapshots BEGIN
    INSERT INTO structural_graph_snapshot_writes (snapshot_id, token) VALUES (NEW.id, randomblob(16))
    ON CONFLICT(snapshot_id) DO UPDATE SET token = excluded.token;
END;
