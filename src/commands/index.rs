//! `ctxctl index`: explicit control over the on-disk index.

use clap::Subcommand;
use serde_json::{Value, json};

use crate::error::Result;
use crate::index::{Index, Table};
use crate::output::Output;
use crate::workspace::{Workspace, to_slash};

#[derive(Debug, Subcommand)]
pub enum IndexCommand {
    /// Report index contents and pending changes without updating it
    Status,
    /// Discard the index and build it from scratch
    Rebuild,
}

/// With no subcommand, update the index incrementally.
pub fn run(ws: &Workspace, command: Option<&IndexCommand>) -> Result<Output> {
    let (index, key, detail) = match command {
        Some(IndexCommand::Status) => {
            let index = Index::open(ws)?;
            let pending = index.pending(ws)?;
            (index, "pending", json!(pending))
        }
        Some(IndexCommand::Rebuild) => {
            let (index, stats) = Index::rebuild(ws)?;
            (index, "synced", json!(stats))
        }
        None => {
            let mut index = Index::open(ws)?;
            let stats = index.sync(ws)?;
            (index, "synced", json!(stats))
        }
    };
    let mut data = summary(ws, &index)?;
    data[key] = detail;
    Output::new(data)
}

fn summary(ws: &Workspace, index: &Index) -> Result<Value> {
    let languages: serde_json::Map<String, Value> = index
        .files_by_lang()?
        .into_iter()
        .map(|(lang, n)| (lang, json!(n)))
        .collect();
    let location = index.location.as_ref();
    Ok(json!({
        "path": location.map(|p| to_slash(p.strip_prefix(ws.root()).unwrap_or(p))),
        "bytes": index.disk_bytes(),
        "files": index.count(Table::Files)?,
        "symbols": index.count(Table::Symbols)?,
        "import_edges": index.count(Table::Edges)?,
        "languages": languages,
    }))
}
