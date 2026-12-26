//! Parallel, gitignore-aware discovery of source files and project manifests.

use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use ignore::{WalkBuilder, WalkState};

use super::{Workspace, secrets, to_slash};
use crate::lang::Lang;

const SKIP_DIRS: &[&str] = &[
    ".git",
    ".ctxctl",
    "node_modules",
    "target",
    "dist",
    "coverage",
    "__pycache__",
    "venv",
];

/// Files that change how imports resolve but are not indexed themselves.
const MANIFESTS: &[&str] = &["Cargo.toml", "package.json", "tsconfig.json", "go.mod"];

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: String,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Debug, Default)]
pub struct Walk {
    pub sources: Vec<FileEntry>,
    pub manifests: Vec<FileEntry>,
}

pub fn walk(ws: &Workspace) -> Walk {
    let found = Mutex::new(Walk::default());
    let root = ws.root();
    WalkBuilder::new(root)
        .require_git(false)
        .filter_entry(|e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            e.depth() == 0 || !is_dir || !SKIP_DIRS.iter().any(|d| e.file_name() == *d)
        })
        .build_parallel()
        .run(|| {
            Box::new(|entry| {
                // Unreadable entries are skipped: a partial map beats no map.
                let Ok(entry) = entry else {
                    return WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    return WalkState::Continue;
                }
                let Ok(rel) = entry.path().strip_prefix(root) else {
                    return WalkState::Continue;
                };
                let name = entry.file_name().to_string_lossy();
                let is_manifest = MANIFESTS.contains(&name.as_ref());
                let path = to_slash(rel);
                let is_source = Lang::from_path(&path).is_some()
                    && !name.ends_with(".min.js")
                    && !secrets::is_secret(&path);
                if !is_manifest && !is_source {
                    return WalkState::Continue;
                }
                let Ok(meta) = entry.metadata() else {
                    return WalkState::Continue;
                };
                if meta.len() > ws.max_file_bytes {
                    return WalkState::Continue;
                }
                let mtime_ns = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_nanos() as i64);
                let file = FileEntry {
                    path,
                    size: meta.len(),
                    mtime_ns,
                };
                let mut found = found.lock().unwrap();
                if is_manifest {
                    found.manifests.push(file);
                } else {
                    found.sources.push(file);
                }
                WalkState::Continue
            })
        });
    let mut walk = found.into_inner().unwrap();
    walk.sources.sort_by(|a, b| a.path.cmp(&b.path));
    walk.manifests.sort_by(|a, b| a.path.cmp(&b.path));
    walk
}

/// Heuristic used to rank tests, benches, and examples below the code they
/// exercise.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let (dirs, name) = lower.rsplit_once('/').unwrap_or(("", &lower));
    dirs.split('/').any(|d| {
        matches!(
            d,
            "test" | "tests" | "__tests__" | "spec" | "e2e" | "fixtures" | "benches" | "examples"
        )
    }) || name.contains(".test.")
        || name.contains(".spec.")
        || name.starts_with("test_")
        || name.ends_with("_test.go")
        || name.ends_with("_test.py")
        || matches!(name, "conftest.py" | "tests.rs" | "test.rs")
}
