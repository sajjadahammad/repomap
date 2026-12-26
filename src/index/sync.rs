//! Bringing the index in line with the file system.

use std::collections::{HashMap, HashSet};

use rayon::prelude::*;
use rusqlite::{Transaction, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{Index, text};
use crate::error::{CtxError, Result};
use crate::graph::{rank, resolve::Resolver};
use crate::lang::{FileFacts, Lang};
use crate::workspace::Workspace;
use crate::workspace::walker::{self, FileEntry, Walk};

/// Files parsed per batch; bounds how much source is held in memory.
const BATCH: usize = 512;

#[derive(Debug, Default, Serialize)]
pub struct SyncStats {
    pub parsed: usize,
    pub removed: usize,
}

/// Work a sync would do, as reported by `index status`.
#[derive(Debug, Serialize)]
pub struct Pending {
    pub changed: usize,
    pub removed: usize,
}

struct Known {
    id: i64,
    size: u64,
    mtime_ns: i64,
    sha256: String,
}

struct Plan {
    walk: Walk,
    known: HashMap<String, Known>,
    changed: Vec<FileEntry>,
    removed: Vec<i64>,
    manifest_stamp: String,
}

struct Parsed {
    entry: FileEntry,
    sha256: String,
    /// `None` when only the timestamp moved.
    content: Option<(String, FileFacts)>,
}

impl Index {
    pub fn pending(&self, ws: &Workspace) -> Result<Pending> {
        let plan = self.plan(ws)?;
        Ok(Pending {
            changed: plan.changed.len(),
            removed: plan.removed.len(),
        })
    }

    pub fn sync(&mut self, ws: &Workspace) -> Result<SyncStats> {
        let plan = self.plan(ws)?;
        let manifests_changed = self.meta("manifests")?.as_deref() != Some(&plan.manifest_stamp);
        let mut stats = SyncStats {
            parsed: 0,
            removed: plan.removed.len(),
        };
        if plan.changed.is_empty() && plan.removed.is_empty() && !manifests_changed {
            return Ok(stats);
        }
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in &plan.removed {
            delete_file(&tx, *id)?;
        }
        for batch in plan.changed.chunks(BATCH) {
            let parsed: Vec<Parsed> = batch
                .par_iter()
                .filter_map(|entry| parse(ws, entry, plan.known.get(&entry.path)))
                .collect();
            for file in &parsed {
                stats.parsed += usize::from(file.content.is_some());
                store(&tx, file)?;
            }
        }
        if stats.parsed > 0 || stats.removed > 0 || manifests_changed {
            rebuild_graph(&tx, ws, &plan.walk.manifests)?;
            tx.execute(
                "INSERT OR REPLACE INTO meta VALUES ('manifests', ?1)",
                [&plan.manifest_stamp],
            )?;
        }
        tx.commit()?;
        Ok(stats)
    }

    fn plan(&self, ws: &Workspace) -> Result<Plan> {
        let walk = walker::walk(ws);
        let mut stmt = self
            .conn
            .prepare("SELECT path, id, size, mtime_ns, sha256 FROM files")?;
        let known: HashMap<String, Known> = stmt
            .query_map([], |r| {
                let known = Known {
                    id: r.get(1)?,
                    size: r.get::<_, i64>(2)? as u64,
                    mtime_ns: r.get(3)?,
                    sha256: r.get(4)?,
                };
                Ok((r.get(0)?, known))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let changed = walk
            .sources
            .iter()
            .filter(|f| {
                known
                    .get(&f.path)
                    .is_none_or(|k| k.size != f.size || k.mtime_ns != f.mtime_ns)
            })
            .cloned()
            .collect();
        let present: HashSet<&str> = walk.sources.iter().map(|f| f.path.as_str()).collect();
        let removed = known
            .iter()
            .filter(|(path, _)| !present.contains(path.as_str()))
            .map(|(_, k)| k.id)
            .collect();
        let stamp: Vec<String> = walk
            .manifests
            .iter()
            .map(|m| format!("{}:{}:{}", m.path, m.size, m.mtime_ns))
            .collect();
        Ok(Plan {
            manifest_stamp: hex_sha256(stamp.join("\n").as_bytes()),
            walk,
            known,
            changed,
            removed,
        })
    }
}

fn parse(ws: &Workspace, entry: &FileEntry, known: Option<&Known>) -> Option<Parsed> {
    let bytes = std::fs::read(ws.root().join(&entry.path)).ok()?;
    let sha256 = hex_sha256(&bytes);
    let content = if known.is_some_and(|k| k.sha256 == sha256) {
        None
    } else if bytes.contains(&0) {
        Some(Default::default()) // binary data behind a source extension
    } else {
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let facts = Lang::from_path(&entry.path)?.analyze(&text);
        Some((text, facts))
    };
    Some(Parsed {
        entry: entry.clone(),
        sha256,
        content,
    })
}

fn delete_file(tx: &Transaction, id: i64) -> Result<()> {
    tx.prepare_cached("DELETE FROM fts WHERE rowid = ?1")?
        .execute([id])?;
    tx.prepare_cached("DELETE FROM files WHERE id = ?1")?
        .execute([id])?;
    Ok(())
}

fn store(tx: &Transaction, file: &Parsed) -> Result<()> {
    let FileEntry {
        path,
        size,
        mtime_ns,
    } = &file.entry;
    let Some((text, facts)) = &file.content else {
        tx.prepare_cached("UPDATE files SET size = ?2, mtime_ns = ?3 WHERE path = ?1")?
            .execute(params![path, *size as i64, mtime_ns])?;
        return Ok(());
    };
    // Looked up here, not in the plan: another process may have synced since.
    let existing = tx
        .prepare_cached("SELECT id FROM files WHERE path = ?1")?
        .query_map([path], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for id in existing {
        delete_file(tx, id)?;
    }
    let lang = Lang::from_path(path)
        .ok_or_else(|| CtxError::InvalidArgs(format!("unsupported file: {path}")))?;
    tx.prepare_cached(
        "INSERT INTO files (path, lang, size, mtime_ns, sha256, lines) VALUES (?1,?2,?3,?4,?5,?6)",
    )?
    .execute(params![
        path,
        lang.name(),
        *size as i64,
        mtime_ns,
        file.sha256,
        text.lines().count() as i64
    ])?;
    let id = tx.last_insert_rowid();

    let mut insert = tx.prepare_cached(
        "INSERT INTO symbols
         (file_id, name, kind, parent, signature, doc, start_line, end_line, depth, exported)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
    )?;
    for s in &facts.symbols {
        insert.execute(params![
            id,
            s.name,
            s.kind,
            s.parent,
            s.signature,
            s.doc,
            s.start_line,
            s.end_line,
            s.depth,
            s.exported
        ])?;
    }
    let mut insert = tx.prepare_cached("INSERT OR IGNORE INTO imports VALUES (?1, ?2)")?;
    for spec in &facts.imports {
        insert.execute(params![id, spec])?;
    }
    let names: Vec<String> = facts
        .symbols
        .iter()
        .map(|s| text::expand(&s.name))
        .collect();
    tx.prepare_cached("INSERT INTO fts (rowid, path, symbols, body) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![id, text::expand(path), names.join(" "), text])?;
    Ok(())
}

/// Re-resolve all imports. Any added or removed file can change how others
/// resolve, and a full pass is cheap because it is pure in-memory lookup.
fn rebuild_graph(tx: &Transaction, ws: &Workspace, manifests: &[FileEntry]) -> Result<()> {
    let (ids, paths): (Vec<i64>, Vec<String>) = tx
        .prepare("SELECT id, path FROM files ORDER BY path")?
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .unzip();
    let by_id: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let by_path: HashMap<&str, usize> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    let imports: Vec<(i64, String)> = tx
        .prepare("SELECT file_id, spec FROM imports")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;

    let resolver = Resolver::new(ws, &paths, manifests);
    let mut edges: Vec<(usize, usize)> = imports
        .par_iter()
        .flat_map_iter(|(file, spec)| {
            let src = by_id[file];
            resolver
                .resolve(&paths[src], spec)
                .into_iter()
                .filter_map(|dst| by_path.get(dst.as_str()).copied())
                .map(move |dst| (src, dst))
                .collect::<Vec<_>>()
        })
        .collect();
    edges.par_sort_unstable();
    edges.dedup();

    tx.execute("DELETE FROM edges", [])?;
    let mut insert = tx.prepare("INSERT INTO edges VALUES (?1, ?2)")?;
    for (src, dst) in &edges {
        insert.execute([ids[*src], ids[*dst]])?;
    }
    let mut update = tx.prepare("UPDATE files SET centrality = ?2 WHERE id = ?1")?;
    for (id, score) in ids.iter().zip(rank::centrality(ids.len(), &edges)) {
        update.execute(params![id, score])?;
    }
    Ok(())
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
