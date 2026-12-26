//! `ctxctl bundle`: task-specific context pack.

use std::collections::HashSet;

use clap::Args;
use serde::{Deserialize, Serialize};

use super::{DEFAULT_MAX_TOKENS, default_max_tokens, map::by_importance};
use crate::error::{CtxError, Result};
use crate::index::{FileRow, Index, text};
use crate::lang::outline;
use crate::output::Output;
use crate::tokens::Budget;
use crate::workspace::Workspace;
use crate::workspace::walker::is_test_path;

/// Query matches treated as primary files.
const QUERY_HITS: usize = 5;

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BundleArgs {
    /// File to start from (repeatable)
    #[arg(long)]
    #[serde(default)]
    pub entry: Vec<String>,

    /// Task description used to find relevant files
    #[arg(long)]
    pub query: Option<String>,

    /// Hard ceiling on the size of the result
    #[arg(long, default_value_t = DEFAULT_MAX_TOKENS)]
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,

    /// How many import hops to follow
    #[arg(long, default_value_t = 2)]
    #[serde(default = "default_hops")]
    pub hops: usize,

    /// Also list the files that import the primary files, i.e. what a change
    /// to them could break
    #[arg(long)]
    #[serde(default)]
    pub include_dependents: bool,
}

fn default_hops() -> usize {
    2
}

#[derive(Serialize)]
struct BundleFile {
    path: String,
    /// `entry`, `match`, `dependent`, or `dependency`
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    /// Signature-only skeleton, `"<line> <signature>"` per row.
    #[serde(skip_serializing_if = "Option::is_none")]
    outline: Option<String>,
}

pub fn run(ws: &Workspace, args: &BundleArgs) -> Result<Output> {
    let mut budget = Budget::new(args.max_tokens)?;
    if args.entry.is_empty() && args.query.is_none() {
        return Err(CtxError::InvalidArgs(
            "provide an entry file or a query".into(),
        ));
    }
    if args
        .query
        .as_ref()
        .is_some_and(|q| text::match_query(q).is_none())
    {
        return Err(CtxError::InvalidArgs(
            "the query has no searchable words".into(),
        ));
    }
    let index = Index::synced(ws)?;

    let mut primary: Vec<(String, &'static str)> = Vec::new();
    for entry in &args.entry {
        primary.push((ws.resolve_file(entry)?, "entry"));
    }
    if let Some(query) = &args.query {
        let hits = search(&index, query)?;
        primary.extend(hits.into_iter().map(|f| (f.path, "match")));
    }
    let mut seen = HashSet::new();
    primary.retain(|(path, _)| seen.insert(path.clone()));
    if primary.is_empty() {
        return Err(CtxError::NotFound("no files match the query".into()));
    }

    let mut files = Vec::new();
    let mut omitted = Vec::new();
    // Beyond the first file, leave a quarter of the budget for dependencies.
    let shared = budget.capacity() / 4;
    for (i, (path, role)) in primary.iter().enumerate() {
        let ceiling = match i {
            0 => usize::MAX,
            _ => budget.remaining().saturating_sub(shared),
        };
        let full = BundleFile {
            path: path.clone(),
            role,
            code: Some(ws.read_text(path)?),
            outline: None,
        };
        if budget.try_add_within(&full, ceiling) {
            files.push(full);
            continue;
        }
        // Too big to include whole: show all symbols, private ones included,
        // so the agent can `slice` what it needs.
        match index.file(path)? {
            Some(row) => match skeleton(&index, &row, role, false)? {
                Some(s) if budget.try_add(&s) => files.push(s),
                _ => omitted.push(path.clone()),
            },
            None => omitted.push(path.clone()),
        }
    }

    // Asked for explicitly, so dependents get space before dependencies.
    let mut shown = HashSet::new();
    if args.include_dependents {
        for row in dependents(&index, &primary)? {
            shown.insert(row.id);
            // Private symbols count too: they may be the callers. If they do
            // not fit, the path alone still says the file is affected.
            let bare = BundleFile {
                path: row.path.clone(),
                role: "dependent",
                code: None,
                outline: None,
            };
            let detailed = skeleton(&index, &row, "dependent", false)?;
            match detailed.filter(|d| budget.try_add(d)) {
                Some(d) => files.push(d),
                None if budget.try_add(&bare) => files.push(bare),
                None => omitted.push(row.path),
            }
        }
    }

    for row in dependencies(&index, &primary, args.hops)? {
        if shown.contains(&row.id) {
            continue; // import cycle: already listed as a dependent
        }
        // Files that export nothing have no skeleton worth showing.
        if let Some(s) = skeleton(&index, &row, "dependency", true)? {
            if budget.try_add(&s) {
                files.push(s);
            } else {
                omitted.push(row.path);
            }
        }
    }
    let data = serde_json::json!({ "files": files });
    Ok(Output::new(data)?.with_truncated(omitted, args.max_tokens))
}

/// BM25 hits re-weighted by centrality, with tests demoted unless asked for.
fn search(index: &Index, query: &str) -> Result<Vec<FileRow>> {
    let wants_tests = query.to_lowercase().contains("test");
    let mut hits = index.search(query, 50)?;
    for (file, score) in &mut hits {
        *score *= 1.0 + 0.25 * file.centrality;
        if !wants_tests && is_test_path(&file.path) {
            *score *= 0.4;
        }
    }
    hits.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.path.cmp(&b.0.path)));
    // Weak tail matches cost tokens without helping.
    let floor = hits.first().map_or(0.0, |h| h.1 * 0.3);
    Ok(hits
        .into_iter()
        .take_while(|h| h.1 >= floor)
        .take(QUERY_HITS)
        .map(|h| h.0)
        .collect())
}

fn skeleton(
    index: &Index,
    row: &FileRow,
    role: &'static str,
    exported_only: bool,
) -> Result<Option<BundleFile>> {
    let mut symbols = index.symbols_in(row.id)?;
    symbols.retain(|s| s.exported || !exported_only);
    Ok((!symbols.is_empty()).then(|| BundleFile {
        path: row.path.clone(),
        role,
        code: None,
        outline: Some(outline(&symbols)),
    }))
}

/// Direct importers of the primary files, excluding the primary files.
fn dependents(index: &Index, primary: &[(String, &'static str)]) -> Result<Vec<FileRow>> {
    let mut ids = Vec::new();
    for (path, _) in primary {
        ids.extend(index.file(path)?.map(|f| f.id));
    }
    let mut seen: HashSet<i64> = ids.iter().copied().collect();
    let mut found = Vec::new();
    for id in ids {
        found.extend(
            index
                .dependents(id)?
                .into_iter()
                .filter(|f| seen.insert(f.id)),
        );
    }
    found.sort_by_cached_key(by_importance);
    Ok(found)
}

/// Breadth-first over imports: nearer files first, central files first within
/// a hop.
fn dependencies(
    index: &Index,
    primary: &[(String, &'static str)],
    hops: usize,
) -> Result<Vec<FileRow>> {
    let mut frontier = Vec::new();
    for (path, _) in primary {
        frontier.extend(index.file(path)?.map(|f| f.id));
    }
    let mut seen: HashSet<i64> = frontier.iter().copied().collect();
    let mut found = Vec::new();
    for _ in 0..hops {
        let mut level = Vec::new();
        for id in &frontier {
            for dep in index.dependencies(*id)? {
                if seen.insert(dep.id) {
                    level.push(dep);
                }
            }
        }
        if level.is_empty() {
            break;
        }
        level.sort_by_cached_key(by_importance);
        frontier = level.iter().map(|f| f.id).collect();
        found.extend(level);
    }
    Ok(found)
}
