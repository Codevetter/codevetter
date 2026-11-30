use codevetter_core::commands::structural_graph::{
    compact::{self, MAX_FILE_BYTES, PROFILE},
    query::{self, GraphDirection, GraphQueryFilter},
    service::StructuralGraphReadService,
};
use serde_json::json;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const HELP: &str = "codevetter graph-pack export <repository> <file>
codevetter graph-pack inspect <file>
codevetter graph-pack search <file> <text> [--cursor <cursor>]
codevetter graph-pack callers <file> <symbol-or-id>

Navigation files carry one indexed revision, with symbols, relationships and
source coordinates. Export reads the local graph database. The other commands
read the navigation file directly.
Source coordinates refer to indexed content, which can include working-tree edits.
";

pub enum Command {
    Export {
        repo: PathBuf,
        file: PathBuf,
    },
    Inspect(PathBuf),
    Search {
        file: PathBuf,
        text: String,
        cursor: Option<String>,
    },
    Callers {
        file: PathBuf,
        symbol: String,
    },
    Help,
}

pub fn parse(arguments: impl Iterator<Item = String>) -> Result<Command, String> {
    let args: Vec<_> = arguments.collect();
    match args.as_slice() {
        [arg] if matches!(arg.as_str(), "--help" | "-h") => Ok(Command::Help),
        [verb, repo, file] if verb == "export" => Ok(Command::Export {
            repo: repo.into(),
            file: file.into(),
        }),
        [verb, file] if verb == "inspect" => Ok(Command::Inspect(file.into())),
        [verb, file, text] if verb == "search" => Ok(Command::Search {
            file: file.into(),
            text: text.clone(),
            cursor: None,
        }),
        [verb, file, text, flag, cursor] if verb == "search" && flag == "--cursor" => {
            Ok(Command::Search {
                file: file.into(),
                text: text.clone(),
                cursor: Some(cursor.clone()),
            })
        }
        [verb, file, symbol] if verb == "callers" => Ok(Command::Callers {
            file: file.into(),
            symbol: symbol.clone(),
        }),
        [] => Ok(Command::Help),
        _ => Err(HELP.into()),
    }
}

pub fn run(command: Command) -> Result<i32, String> {
    let value = match command {
        Command::Help => {
            print!("{HELP}");
            return Ok(0);
        }
        Command::Export { repo, file } => export(&repo, &file)?,
        Command::Inspect(file) => {
            let (graph, bytes) = open(&file)?;
            json!({"profile": PROFILE, "bytes": bytes, "graph": graph.metadata})
        }
        Command::Search { file, text, cursor } => {
            let (graph, _) = open(&file)?;
            let result = query::search_page(
                &graph.snapshot,
                &text,
                &GraphQueryFilter::default(),
                Some(20),
                cursor.as_deref(),
            )?;
            json!({"profile": PROFILE, "graph": graph.metadata, "result": result})
        }
        Command::Callers { file, symbol } => {
            let (graph, _) = open(&file)?;
            let filter = GraphQueryFilter {
                edge_kinds: vec!["calls".into()],
                ..Default::default()
            };
            let result = query::impact(
                &graph.snapshot,
                &symbol,
                GraphDirection::Incoming,
                Some(1),
                &filter,
                Some(40),
            )?;
            json!({"profile": PROFILE, "graph": graph.metadata, "result": result})
        }
    };
    println!(
        "{}",
        serde_json::to_string(&value).map_err(|error| error.to_string())?
    );
    Ok(0)
}

fn export(repo: &Path, file: &Path) -> Result<serde_json::Value, String> {
    let repo = repo
        .canonicalize()
        .map_err(|error| format!("resolve repository: {error}"))?;
    let repo = repo.to_str().ok_or("repository path must be UTF-8")?;
    let connection =
        super::open_read_only_app_database()?.ok_or("CodeVetter graph database is unavailable")?;
    let graph = StructuralGraphReadService::new(&connection, repo).snapshot()?;
    let bytes = compact::pack(&graph)?;
    let directory = file
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut pending =
        tempfile::NamedTempFile::new_in(directory).map_err(|error| error.to_string())?;
    pending
        .write_all(&bytes)
        .map_err(|error| error.to_string())?;
    pending
        .persist_noclobber(file)
        .map_err(|error| format!("write compact graph: {error}"))?;
    Ok(json!({
        "profile": PROFILE, "file": file, "bytes": bytes.len(), "snapshot_id": graph.id,
        "repo_head": graph.repo_head, "source_cursor": graph.cursor, "indexed_at": graph.created_at,
        "nodes": graph.nodes.len(), "edges": graph.edges.len(),
    }))
}

fn open(file: &Path) -> Result<(compact::CompactGraph, usize), String> {
    let mut bytes = Vec::new();
    File::open(file)
        .map_err(|error| format!("open compact graph: {error}"))?
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok((compact::unpack(&bytes)?, bytes.len()))
}
