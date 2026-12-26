//! `ctxctl map`: ranked, signature-only overview of the repository.

use std::cmp::Reverse;

use clap::Args;
use serde::{Deserialize, Serialize};

use super::{DEFAULT_MAX_TOKENS, default_max_tokens};
use crate::error::{CtxError, Result};
use crate::graph::rank;
use crate::index::{FileRow, Index};
use crate::lang::{Lang, outline};
use crate::output::Output;
use crate::tokens::{self, Budget};
use crate::workspace::Workspace;

/// Consecutive files that may fail to fit before the map is considered full.
const MAX_MISSES: usize = 25;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapArgs {
    /// Hard ceiling on the size of the result
    #[arg(long, default_value_t = DEFAULT_MAX_TOKENS)]
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,

    /// Only include these languages, e.g. `ts,rs,py`
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    pub lang: Vec<String>,

    /// Only include files at most this many path components deep
    #[arg(long)]
    pub depth: Option<usize>,
}

#[derive(Serialize)]
struct MapFile<'a> {
    path: &'a str,
    lines: u32,
    /// `"<line> <signature>"` rows, indented by nesting.
    #[serde(skip_serializing_if = "String::is_empty")]
    outline: String,
    /// Members or trailing rows were dropped to save space.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    partial: bool,
}

#[derive(Serialize)]
struct Map<'a> {
    total_files: usize,
    files: Vec<MapFile<'a>>,
}

pub fn run(ws: &Workspace, args: &MapArgs) -> Result<Output> {
    let mut budget = Budget::new(args.max_tokens)?;
    let langs = args
        .lang
        .iter()
        .map(|l| {
            Lang::canonical_name(l)
                .ok_or_else(|| CtxError::InvalidArgs(format!("unknown language: {l}")))
        })
        .collect::<Result<Vec<_>>>()?;

    let index = Index::synced(ws)?;
    let mut files = index.files()?;
    files.retain(|f| {
        (langs.is_empty() || langs.contains(&f.lang.as_str()))
            && args.depth.is_none_or(|d| f.path.split('/').count() <= d)
    });
    sort_by_rank(ws, &index, &mut files)?;

    // No single file may crowd out the rest of the repository.
    let per_file = (budget.capacity() / 4).max(60);
    let mut kept = Vec::new();
    let mut omitted = Vec::new();
    let mut misses = 0;
    for file in &files {
        // A run of misses means the budget is effectively full. Stop querying,
        // or a huge repository would be scanned for the last few tokens.
        let entry = if misses < MAX_MISSES {
            fit(&index, file, &mut budget, per_file)?
        } else {
            None
        };
        match entry {
            Some(entry) => {
                misses = 0;
                kept.push(entry);
            }
            None => {
                misses += 1;
                omitted.push(file.path.clone());
            }
        }
    }
    let map = Map {
        total_files: files.len(),
        files: kept,
    };
    Ok(Output::new(map)?.with_truncated(omitted, args.max_tokens))
}

fn sort_by_rank(ws: &Workspace, index: &Index, files: &mut [FileRow]) -> Result<()> {
    let recency = index.recency(ws)?;
    files.sort_by(|a, b| {
        let score = |f: &FileRow| rank::score(&f.path, f.centrality, &recency);
        score(b)
            .total_cmp(&score(a))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(())
}

/// Most detailed version of `file` that fits: full outline, then top-level
/// declarations only, then as many of those as possible.
fn fit<'a>(
    index: &Index,
    file: &'a FileRow,
    budget: &mut Budget,
    per_file: usize,
) -> Result<Option<MapFile<'a>>> {
    let mut symbols = index.symbols_in(file.id)?;
    symbols.retain(|s| s.exported);
    let mut entry = MapFile {
        path: &file.path,
        lines: file.lines,
        outline: outline(&symbols),
        partial: false,
    };
    if budget.try_add_within(&entry, per_file) {
        return Ok(Some(entry));
    }
    entry.partial = true;
    symbols.retain(|s| s.depth == 0);
    let limit = per_file.min(budget.remaining());
    let mut used = 20 + tokens::estimate(entry.path);
    let rows = symbols
        .iter()
        .take_while(|s| {
            used += tokens::estimate_json(&outline([*s])) + 1;
            used <= limit
        })
        .count();
    symbols.truncate(rows);
    entry.outline = outline(&symbols);
    Ok((rows > 0 && budget.try_add_within(&entry, per_file)).then_some(entry))
}

/// Order used when several secondary files compete for space.
pub(super) fn by_importance(f: &FileRow) -> (Reverse<u64>, String) {
    (Reverse((f.centrality * 1e9) as u64), f.path.clone())
}
