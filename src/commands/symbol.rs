//! `ctxctl symbol`: definitions, references, and source slices.

use std::collections::BTreeMap;

use clap::{Args, Subcommand};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{DEFAULT_MAX_TOKENS, default_max_tokens};
use crate::error::{CtxError, Result};
use crate::index::{Index, Located};
use crate::lang::{Lang, Symbol, refs};
use crate::output::Output;
use crate::tokens::{self, Budget};
use crate::workspace::Workspace;
use crate::workspace::walker::is_test_path;

#[derive(Debug, Subcommand)]
pub enum SymbolCommand {
    /// Where a symbol is declared, with signature and docs
    Def(NameArgs),
    /// AST-verified usages, ignoring comments and strings
    Refs(NameArgs),
    /// Source of a single symbol instead of its whole file
    Slice(SliceArgs),
}

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NameArgs {
    /// Symbol name, optionally qualified: `load`, `User.load`, `User::load`
    pub name: String,

    /// Hard ceiling on the size of the result
    #[arg(long, default_value_t = DEFAULT_MAX_TOKENS)]
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
}

#[derive(Debug, Args, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceArgs {
    /// File that contains the symbol
    pub file: String,

    /// Symbol name, optionally qualified
    #[arg(long)]
    pub symbol: String,

    /// Extra lines to include above and below
    #[arg(long, default_value_t = 0)]
    #[serde(default)]
    pub context_lines: u32,

    /// Hard ceiling on the size of the result
    #[arg(long, default_value_t = DEFAULT_MAX_TOKENS)]
    #[serde(default = "default_max_tokens")]
    pub max_tokens: usize,
}

pub fn run(ws: &Workspace, command: &SymbolCommand) -> Result<Output> {
    match command {
        SymbolCommand::Def(a) => def(ws, a),
        SymbolCommand::Refs(a) => refs(ws, a),
        SymbolCommand::Slice(a) => slice(ws, a),
    }
}

/// Split `Owner.name` / `Owner::name` into its last owner and the name.
fn split_name(input: &str) -> Result<(Option<&str>, &str)> {
    let input = input.trim();
    let (owner, name) = match input.rfind(['.', ':']) {
        Some(i) => (
            Some(input[..i].trim_end_matches([':', '.'])),
            &input[i + 1..],
        ),
        None => (None, input),
    };
    if name.is_empty() {
        return Err(CtxError::InvalidArgs("symbol name is empty".into()));
    }
    let owner = owner.and_then(|o| o.rsplit(['.', ':']).next());
    Ok((owner.filter(|o| !o.is_empty()), name))
}

/// Whether `owner` names the module or package that `path` implements, as in
/// `conf::go` for a free function in `conf.rs` or `conf/mod.rs`.
fn is_module(owner: &str, path: &str) -> bool {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = file.split('.').next().unwrap_or(file);
    matches!(owner, "crate" | "self" | "super")
        || stem == owner
        || dir.rsplit('/').next() == Some(owner)
}

#[derive(Serialize)]
struct Definition<'a> {
    path: &'a str,
    lines: [u32; 2],
    kind: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<&'a str>,
    signature: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc: Option<&'a str>,
    exported: bool,
}

pub fn def(ws: &Workspace, args: &NameArgs) -> Result<Output> {
    let mut budget = Budget::new(args.max_tokens)?;
    let (owner, name) = split_name(&args.name)?;
    let index = Index::synced(ws)?;
    let mut found = index.definitions(name, owner)?;
    if let (true, Some(owner)) = (found.is_empty(), owner) {
        found = index.definitions(name, None)?;
        found.retain(|d| d.symbol.parent.is_none() && is_module(owner, &d.path));
    }
    if found.is_empty() {
        return Err(not_found(&index, &args.name, name)?);
    }
    let mut kept = Vec::new();
    let mut omitted = Vec::new();
    for Located { path, symbol: s } in &found {
        let entry = Definition {
            path,
            lines: [s.start_line, s.end_line],
            kind: &s.kind,
            parent: s.parent.as_deref(),
            signature: &s.signature,
            doc: s.doc.as_deref(),
            exported: s.exported,
        };
        if budget.try_add(&entry) {
            kept.push(entry);
        } else {
            omitted.push(format!("{path}:{}", s.start_line));
        }
    }
    let data = serde_json::json!({ "definitions": kept });
    Ok(Output::new(data)?.with_truncated(omitted, args.max_tokens))
}

fn not_found(index: &Index, asked: &str, name: &str) -> Result<CtxError> {
    let similar = index.similar_names(name)?;
    let hint = if similar.is_empty() {
        String::new()
    } else {
        format!("; similar: {}", similar.join(", "))
    };
    Ok(CtxError::NotFound(format!(
        "symbol not found: {asked}{hint}"
    )))
}

#[derive(Serialize)]
struct Reference {
    line: u32,
    col: u32,
    kind: &'static str,
    /// Innermost declaration containing the reference, i.e. the caller.
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    within: Option<String>,
    text: String,
}

/// Path, file id, and each occurrence with its source line.
type FileHits = (String, i64, Vec<(refs::Occurrence, String)>);

/// References are matched by name: without type information `a.load()` and
/// `b.load()` are indistinguishable, so an owner qualifier is rejected rather
/// than silently ignored.
pub fn refs(ws: &Workspace, args: &NameArgs) -> Result<Output> {
    let mut budget = Budget::new(args.max_tokens)?;
    let (owner, name) = split_name(&args.name)?;
    if owner.is_some() {
        return Err(CtxError::InvalidArgs(format!(
            "refs matches by name only; use '{name}' instead of '{}'",
            args.name
        )));
    }
    let index = Index::synced(ws)?;
    let files = index.files_mentioning(name)?;
    let mut found: Vec<FileHits> = files
        .into_par_iter()
        .filter_map(|f| {
            let text = ws.read_text(&f.path).ok()?;
            let lines: Vec<&str> = text.lines().collect();
            let hits: Vec<_> = refs::find(Lang::from_path(&f.path)?, &text, name)
                .into_iter()
                .map(|o| {
                    let line = lines.get(o.line as usize - 1).map_or("", |l| l.trim());
                    let line: String = line.chars().take(160).collect();
                    (o, line)
                })
                .collect();
            (!hits.is_empty()).then_some((f.path, f.id, hits))
        })
        .collect();
    if found.is_empty() {
        return Err(not_found(&index, &args.name, name)?);
    }

    let total: usize = found.iter().map(|(_, _, hits)| hits.len()).sum();
    // Tests last, so they are what a tight budget drops first.
    found.sort_by_key(|(path, ..)| is_test_path(path));
    let mut files: BTreeMap<String, Vec<Reference>> = BTreeMap::new();
    let mut omitted = Vec::new();
    for (path, id, hits) in found {
        let symbols = index.symbols_in(id)?;
        for (o, text) in hits {
            let entry = Reference {
                line: o.line,
                col: o.col,
                kind: o.kind,
                within: caller(enclosing(&symbols, o.line, name), o.function),
                text,
            };
            let fits = if files.contains_key(&path) {
                budget.try_add(&entry)
            } else {
                budget.try_add(&(&path, &entry))
            };
            if fits {
                files.entry(path.clone()).or_default().push(entry);
            } else {
                omitted.push(format!("{path}:{}", o.line));
            }
        }
    }
    let data = serde_json::json!({ "total": total, "files": files });
    Ok(Output::new(data)?.with_truncated(omitted, args.max_tokens))
}

/// Indexed symbols give a qualified name but stop at top-level declarations
/// and members; the AST knows about functions nested inside them.
fn caller(outer: Option<String>, inner: Option<String>) -> Option<String> {
    match (outer, inner) {
        (Some(o), Some(i)) if o.rsplit('.').next() != Some(&i) => Some(format!("{o} > {i}")),
        (None, inner) => inner,
        (outer, _) => outer,
    }
}

fn enclosing(symbols: &[Symbol], line: u32, name: &str) -> Option<String> {
    symbols
        .iter()
        .filter(|s| (s.start_line..=s.end_line).contains(&line))
        // A declaration does not contain itself.
        .filter(|s| !(s.name == name && s.start_line == line))
        .min_by_key(|s| (s.end_line - s.start_line, std::cmp::Reverse(s.depth)))
        .map(Symbol::qualified)
}

#[derive(Serialize)]
struct Slice {
    symbol: String,
    kind: String,
    /// Range covered by `code`.
    lines: [u32; 2],
    code: String,
}

pub fn slice(ws: &Workspace, args: &SliceArgs) -> Result<Output> {
    let mut budget = Budget::new(args.max_tokens)?;
    let (owner, name) = split_name(&args.symbol)?;
    let path = ws.resolve_file(&args.file)?;
    let text = ws.read_text(&path)?;
    let lang = Lang::from_path(&path)
        .ok_or_else(|| CtxError::InvalidArgs(format!("unsupported language: {path}")))?;
    let mut symbols = lang.analyze(&text).symbols;
    symbols.retain(|s| s.name == name && s.kind != "impl");
    if let Some(owner) = owner {
        let member = |s: &Symbol| s.parent.as_deref() == Some(owner);
        if symbols.iter().any(member) {
            symbols.retain(member);
        } else {
            symbols.retain(|s| s.parent.is_none() && is_module(owner, &path));
        }
    }
    if symbols.is_empty() {
        return Err(CtxError::NotFound(format!(
            "symbol not found in {path}: {}",
            args.symbol
        )));
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut slices = Vec::new();
    let mut omitted = Vec::new();
    for s in &symbols {
        let start = s.start_line.saturating_sub(args.context_lines).max(1);
        let end = s
            .end_line
            .saturating_add(args.context_lines)
            .min(lines.len() as u32);
        let body = &lines[start as usize - 1..end as usize];
        let mut entry = Slice {
            symbol: s.qualified(),
            kind: s.kind.clone(),
            lines: [start, end],
            code: body.join("\n"),
        };
        if !budget.try_add(&entry) {
            // Keep the head of the symbol rather than nothing at all.
            let mut room = budget.remaining().saturating_sub(40);
            let kept = body
                .iter()
                .take_while(|l| {
                    let cost = tokens::estimate_json(l) + 1;
                    let fits = cost <= room;
                    room = room.saturating_sub(cost);
                    fits
                })
                .count();
            let cut = start + kept as u32;
            omitted.push(format!("{path}:{cut}-{end}"));
            if kept == 0 {
                continue;
            }
            entry.lines[1] = cut - 1;
            entry.code = body[..kept].join("\n");
            if !budget.try_add(&entry) {
                continue;
            }
        }
        slices.push(entry);
    }
    let data = serde_json::json!({ "path": path, "slices": slices });
    Ok(Output::new(data)?.with_truncated(omitted, args.max_tokens))
}

#[cfg(test)]
mod tests {
    use super::split_name;

    #[test]
    fn splits_qualified_names() {
        assert_eq!(split_name("load").unwrap(), (None, "load"));
        assert_eq!(split_name("User.load").unwrap(), (Some("User"), "load"));
        assert_eq!(split_name("a::User::load").unwrap(), (Some("User"), "load"));
        assert!(split_name("User.").is_err());
    }

    #[test]
    fn recognises_module_owners() {
        for path in ["src/conf.rs", "src/conf/mod.rs", "conf.py", "pkg/conf/a.go"] {
            assert!(super::is_module("conf", path), "{path}");
        }
        assert!(!super::is_module("conf", "conf/sub/a.rs"));
        assert!(!super::is_module("conf", "src/config.rs"));
    }
}
