//! SQLite schema. Bump `VERSION` whenever the tables *or* the extraction
//! logic change; a mismatch discards and rebuilds the cache.

pub const VERSION: i64 = 2;

pub const CREATE: &str = r#"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE files (
    id         INTEGER PRIMARY KEY,
    path       TEXT NOT NULL UNIQUE,
    lang       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    mtime_ns   INTEGER NOT NULL,
    sha256     TEXT NOT NULL,
    lines      INTEGER NOT NULL,
    centrality REAL NOT NULL DEFAULT 0
);

CREATE TABLE symbols (
    id         INTEGER PRIMARY KEY,
    file_id    INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    parent     TEXT,
    signature  TEXT NOT NULL,
    doc        TEXT,
    start_line INTEGER NOT NULL,
    end_line   INTEGER NOT NULL,
    depth      INTEGER NOT NULL,
    exported   INTEGER NOT NULL
);
CREATE INDEX symbols_name ON symbols(name);
CREATE INDEX symbols_file ON symbols(file_id);

CREATE TABLE imports (
    file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    spec    TEXT NOT NULL,
    PRIMARY KEY (file_id, spec)
) WITHOUT ROWID;

CREATE TABLE edges (
    src INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    dst INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    PRIMARY KEY (src, dst)
) WITHOUT ROWID;
CREATE INDEX edges_dst ON edges(dst);

-- Contentless: source text lives on disk, only the inverted index is stored.
CREATE VIRTUAL TABLE fts USING fts5(
    path, symbols, body,
    content = '', contentless_delete = 1,
    tokenize = "porter unicode61 tokenchars '_$'"
);
"#;
