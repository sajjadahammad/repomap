//! Read side of the index.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, Row, params};

use super::{Index, text};
use crate::error::Result;
use crate::graph::git;
use crate::lang::Symbol;
use crate::workspace::Workspace;

#[derive(Debug, Clone)]
pub struct FileRow {
    pub id: i64,
    pub path: String,
    pub lang: String,
    pub lines: u32,
    pub centrality: f64,
}

/// A symbol together with the file it lives in.
#[derive(Debug, Clone)]
pub struct Located {
    pub path: String,
    pub symbol: Symbol,
}

const FILE_COLUMNS: &str = "f.id, f.path, f.lang, f.lines, f.centrality";
const SYMBOL_COLUMNS: &str = "s.name, s.kind, s.parent, s.signature, s.doc, s.start_line, \
                              s.end_line, s.depth, s.exported";

fn file_row(r: &Row) -> rusqlite::Result<FileRow> {
    Ok(FileRow {
        id: r.get(0)?,
        path: r.get(1)?,
        lang: r.get(2)?,
        lines: r.get(3)?,
        centrality: r.get(4)?,
    })
}

/// Reads [`SYMBOL_COLUMNS`] starting at column 1.
fn symbol_row(r: &Row) -> rusqlite::Result<Symbol> {
    Ok(Symbol {
        name: r.get(1)?,
        kind: r.get(2)?,
        parent: r.get(3)?,
        signature: r.get(4)?,
        doc: r.get(5)?,
        start_line: r.get(6)?,
        end_line: r.get(7)?,
        depth: r.get(8)?,
        exported: r.get(9)?,
    })
}

impl Index {
    pub fn files(&self) -> Result<Vec<FileRow>> {
        let sql = format!("SELECT {FILE_COLUMNS} FROM files f ORDER BY f.path");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], file_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn file(&self, path: &str) -> Result<Option<FileRow>> {
        let sql = format!("SELECT {FILE_COLUMNS} FROM files f WHERE f.path = ?1");
        Ok(self.conn.query_row(&sql, [path], file_row).optional()?)
    }

    /// Symbols of one file in source order.
    pub fn symbols_in(&self, file_id: i64) -> Result<Vec<Symbol>> {
        let sql =
            format!("SELECT 0, {SYMBOL_COLUMNS} FROM symbols s WHERE s.file_id = ?1 ORDER BY s.id");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([file_id], symbol_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Declarations called `name`, optionally restricted to an owning type.
    /// `impl` blocks are not declarations of the type they extend.
    pub fn definitions(&self, name: &str, parent: Option<&str>) -> Result<Vec<Located>> {
        let sql = format!(
            "SELECT f.path, {SYMBOL_COLUMNS} FROM symbols s JOIN files f ON f.id = s.file_id
             WHERE s.name = ?1 AND s.kind != 'impl' AND (?2 IS NULL OR s.parent = ?2)
             ORDER BY s.exported DESC, f.centrality DESC, f.path, s.start_line"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![name, parent], |r| {
            Ok(Located {
                path: r.get(0)?,
                symbol: symbol_row(r)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Names resembling `name`, for "did you mean" hints.
    pub fn similar_names(&self, name: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT name FROM symbols
             WHERE kind != 'impl' AND instr(lower(name), lower(?1)) > 0
             ORDER BY length(name), name LIMIT 5",
        )?;
        let rows = stmt.query_map([name], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Files whose text contains `ident` as a token: a superset of the files
    /// with real references, to be confirmed against the AST.
    pub fn files_mentioning(&self, ident: &str) -> Result<Vec<FileRow>> {
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM fts JOIN files f ON f.id = fts.rowid
             WHERE fts MATCH ?1 ORDER BY f.path"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let phrase = format!("body : \"{}\"", ident.replace('"', "\"\""));
        let rows = stmt.query_map([phrase], file_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// BM25 search, best first. The returned score is positive.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<(FileRow, f64)>> {
        let Some(expr) = text::match_query(query) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            "SELECT {FILE_COLUMNS}, -bm25(fts, 4.0, 6.0, 1.0) AS score
             FROM fts JOIN files f ON f.id = fts.rowid
             WHERE fts MATCH ?1 ORDER BY score DESC, f.path LIMIT ?2"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![expr, limit as i64], |r| {
            Ok((file_row(r)?, r.get(5)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Files directly imported by `file_id`, most central first.
    pub fn dependencies(&self, file_id: i64) -> Result<Vec<FileRow>> {
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM edges e JOIN files f ON f.id = e.dst
             WHERE e.src = ?1 ORDER BY f.centrality DESC, f.path"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([file_id], file_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Files that directly import `file_id`, most central first.
    pub fn dependents(&self, file_id: i64) -> Result<Vec<FileRow>> {
        let sql = format!(
            "SELECT {FILE_COLUMNS} FROM edges e JOIN files f ON f.id = e.src
             WHERE e.dst = ?1 ORDER BY f.centrality DESC, f.path"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([file_id], file_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn count(&self, table: Table) -> Result<i64> {
        let sql = format!("SELECT count(*) FROM {}", table.name());
        Ok(self.conn.query_row(&sql, [], |r| r.get(0))?)
    }

    pub fn files_by_lang(&self) -> Result<Vec<(String, i64)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT lang, count(*) FROM files GROUP BY lang ORDER BY lang")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Git activity per file, cached until HEAD moves.
    pub fn recency(&self, ws: &Workspace) -> Result<HashMap<String, f64>> {
        let stamp = git::head_stamp(ws.root());
        if let Some(stamp) = &stamp
            && self.meta("git_head")?.as_ref() == Some(stamp)
            && let Some(cached) = self.meta("git_recency")?
        {
            return Ok(serde_json::from_str(&cached)?);
        }
        let scores = git::recency(ws.root());
        if let Some(stamp) = &stamp {
            // Only a cache: on a read-only index it is recomputed every time.
            let json = serde_json::to_string(&scores)?;
            let _ = self
                .set_meta("git_recency", &json)
                .and_then(|()| self.set_meta("git_head", stamp));
        }
        Ok(scores)
    }

    pub(super) fn meta(&self, key: &str) -> Result<Option<String>> {
        let sql = "SELECT value FROM meta WHERE key = ?1";
        Ok(self.conn.query_row(sql, [key], |r| r.get(0)).optional()?)
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .execute("INSERT OR REPLACE INTO meta VALUES (?1, ?2)", [key, value])?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Table {
    Files,
    Symbols,
    Edges,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Symbols => "symbols",
            Self::Edges => "edges",
        }
    }
}
