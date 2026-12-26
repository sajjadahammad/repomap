//! Incremental on-disk index of the workspace.

mod query;
mod schema;
mod sync;
pub mod text;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior};

use crate::error::{CtxError, Result};
use crate::workspace::{STATE_DIR, Workspace};

pub use query::{FileRow, Located, Table};
pub use sync::{Pending, SyncStats};

pub struct Index {
    conn: Connection,
    /// `None` when the workspace is not writable and the index is in memory.
    pub location: Option<PathBuf>,
}

impl Index {
    /// Open the index and bring it up to date with the files on disk.
    pub fn synced(ws: &Workspace) -> Result<Self> {
        Ok(Self::synced_with_stats(ws)?.0)
    }

    pub fn synced_with_stats(ws: &Workspace) -> Result<(Self, SyncStats)> {
        let mut index = Self::open(ws)?;
        match index.sync(ws) {
            // An up-to-date index on a read-only disk is still usable; only a
            // stale one has to be replaced by a temporary one.
            Err(CtxError::Sqlite(e)) if is_unwritable(&e) && index.location.is_some() => {
                index = Self::in_memory()?;
                let stats = index.sync(ws)?;
                Ok((index, stats))
            }
            other => Ok((index, other?)),
        }
    }

    fn in_memory() -> Result<Self> {
        eprintln!("ctxctl: cannot write {STATE_DIR}/, using a temporary in-memory index");
        Ok(Self {
            conn: configure(Connection::open_in_memory()?)?,
            location: None,
        })
    }

    pub fn open(ws: &Workspace) -> Result<Self> {
        let Some(path) = prepare_state_dir(ws.root()) else {
            return Self::in_memory();
        };
        match Connection::open(&path).and_then(configure) {
            Ok(conn) => Ok(Self {
                conn,
                location: Some(path),
            }),
            Err(e) if is_unwritable(&e) => Self::in_memory(),
            Err(e) => Err(e.into()),
        }
    }

    /// Run a read-only operation; if it trips over a damaged index, delete the
    /// index and run it once more. Damage can surface at any point, because
    /// SQLite only checks the pages it touches.
    pub fn with_recovery<T>(ws: &Workspace, run: impl Fn() -> Result<T>) -> Result<T> {
        match run() {
            Err(CtxError::Sqlite(e)) if is_corrupt(&e) => {
                eprintln!("ctxctl: index is damaged ({e}), rebuilding");
                if let Some(path) = prepare_state_dir(ws.root()) {
                    remove_database(&path);
                }
                run()
            }
            other => other,
        }
    }

    /// Size on disk, including the write-ahead log that holds recent changes.
    pub fn disk_bytes(&self) -> Option<u64> {
        let db = self.location.as_ref()?;
        let size = |p: &Path| p.metadata().map_or(0, |m| m.len());
        Some(size(db) + size(&db.with_extension("sqlite-wal")))
    }

    /// Discard everything and index from scratch.
    pub fn rebuild(ws: &Workspace) -> Result<(Self, SyncStats)> {
        let mut index = Self::open(ws)?;
        // Dropping tables (not the file) keeps concurrent readers safe.
        recreate(&index.conn, true)?;
        let stats = index.sync(ws)?;
        Ok((index, stats))
    }
}

/// Create `.ctxctl/` with its own ignore file and return the database path.
fn prepare_state_dir(root: &Path) -> Option<PathBuf> {
    let dir = root.join(STATE_DIR);
    if dir.is_symlink() {
        return None; // would write outside the workspace
    }
    if !dir.exists()
        && let Some(outer) = root
            .ancestors()
            .skip(1)
            .find(|d| d.join(STATE_DIR).is_dir())
    {
        eprintln!(
            "ctxctl: creating a separate index for this root; {} already has one",
            outer.display()
        );
    }
    std::fs::create_dir_all(&dir).ok()?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, "*\n").ok()?;
    }
    let db = dir.join("index.sqlite");
    (!db.is_symlink()).then_some(db)
}

const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

fn configure(conn: Connection) -> rusqlite::Result<Connection> {
    conn.busy_timeout(LOCK_TIMEOUT)?;
    // SQLite ignores the busy timeout while switching to WAL, so processes
    // racing to create the index have to wait for each other here.
    let deadline = Instant::now() + LOCK_TIMEOUT;
    while let Err(e) = conn.execute_batch("PRAGMA journal_mode = WAL") {
        let busy = e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy);
        if !busy || Instant::now() >= deadline {
            return Err(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
    if user_version(&conn)? != schema::VERSION {
        recreate(&conn, false)?;
    }
    Ok(conn)
}

fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
}

/// Drop and recreate all tables. Unless forced, the version is re-checked
/// under the write lock so racing processes do not wipe each other's work.
fn recreate(conn: &Connection, force: bool) -> rusqlite::Result<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if !force && user_version(&tx)? == schema::VERSION {
        return Ok(());
    }
    for table in ["fts", "edges", "imports", "symbols", "files", "meta"] {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))?;
    }
    tx.execute_batch(schema::CREATE)?;
    tx.pragma_update(None, "user_version", schema::VERSION)?;
    tx.commit()
}

fn is_corrupt(e: &rusqlite::Error) -> bool {
    let by_code = matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    );
    // Damage to the schema or the FTS tables surfaces as a generic error.
    let text = e.to_string();
    by_code
        || ["vtable constructor failed", "no such table", "malformed"]
            .iter()
            .any(|m| text.contains(m))
}

fn is_unwritable(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::ReadOnly | ErrorCode::CannotOpen | ErrorCode::PermissionDenied)
    )
}

fn remove_database(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(name);
    }
}
