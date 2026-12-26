//! The workspace root: every path the tool touches is resolved through here.

pub mod secrets;
pub mod walker;

use std::path::{Component, Path, PathBuf};

use crate::error::{CtxError, Result};

pub const DEFAULT_MAX_FILE_BYTES: u64 = 1024 * 1024;
pub const STATE_DIR: &str = ".ctxctl";

#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    pub max_file_bytes: u64,
}

impl Workspace {
    pub fn open(root: &Path, max_file_bytes: u64) -> Result<Self> {
        let canonical = root.canonicalize().map_err(|e| {
            CtxError::InvalidArgs(format!("invalid workspace root {}: {e}", root.display()))
        })?;
        if !canonical.is_dir() {
            return Err(CtxError::InvalidArgs(format!(
                "workspace root is not a directory: {}",
                root.display()
            )));
        }
        Ok(Self {
            root: canonical,
            max_file_bytes,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve user input to an existing, non-secret file and return its
    /// `/`-separated path relative to the root.
    pub fn resolve_file(&self, input: &str) -> Result<String> {
        let joined = self.root.join(input);
        let canonical = match joined.canonicalize() {
            Ok(p) => p,
            Err(_) if self.escapes_lexically(input) => {
                return Err(CtxError::OutsideWorkspace(input.into()));
            }
            Err(_) => return Err(CtxError::NotFound(format!("file not found: {input}"))),
        };
        let rel = canonical
            .strip_prefix(&self.root)
            .map_err(|_| CtxError::OutsideWorkspace(input.into()))?;
        let rel = to_slash(rel);
        // Judge both the name that was asked for and what it points to, so
        // that a symlink can disguise neither.
        let asked = joined.strip_prefix(&self.root).map(to_slash);
        let blocked = |p: &str| secrets::is_secret(p) || is_protected(p);
        if blocked(&rel) || asked.is_ok_and(|a| blocked(&a)) {
            return Err(CtxError::Blocked(input.into()));
        }
        if !canonical.is_file() {
            return Err(CtxError::NotFound(format!("not a file: {input}")));
        }
        Ok(rel)
    }

    /// Resolve a path that a patch wants to write. The target may not exist,
    /// but its nearest existing ancestor must be inside the root, and neither
    /// symlinks nor tool/VCS metadata may be written through.
    pub fn resolve_write_target(&self, rel: &str) -> Result<PathBuf> {
        let path = Path::new(rel);
        if rel.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(CtxError::OutsideWorkspace(rel.into()));
        }
        if is_protected(rel) {
            return Err(CtxError::Blocked(rel.into()));
        }
        let target = self.root.join(path);
        if target.is_symlink() {
            return Err(CtxError::Blocked(format!("{rel} (symlink)")));
        }
        let ancestor = target
            .ancestors()
            .skip(1)
            // `symlink_metadata` so that a dangling symlink counts as existing.
            .find(|p| p.symlink_metadata().is_ok())
            .unwrap_or(&self.root);
        let real = ancestor.canonicalize().ok();
        match real.as_ref().and_then(|r| r.strip_prefix(&self.root).ok()) {
            // A symlinked directory may lead into `.git` under another name.
            Some(real) if is_protected(&to_slash(real)) => Err(CtxError::Blocked(rel.into())),
            Some(_) => Ok(target),
            None => Err(CtxError::OutsideWorkspace(rel.into())),
        }
    }

    /// Read an indexed or resolved file, enforcing the size cap.
    pub fn read_text(&self, rel: &str) -> Result<String> {
        let path = self.root.join(rel);
        let size = path
            .metadata()
            .map_err(|e| CtxError::io(format!("cannot stat {rel}"), e))?
            .len();
        if size > self.max_file_bytes {
            return Err(CtxError::InvalidArgs(format!(
                "{rel} is {size} bytes, over the --max-file-bytes limit of {}",
                self.max_file_bytes
            )));
        }
        let bytes =
            std::fs::read(&path).map_err(|e| CtxError::io(format!("cannot read {rel}"), e))?;
        if bytes.contains(&0) {
            return Err(CtxError::InvalidArgs(format!("{rel} is a binary file")));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn escapes_lexically(&self, input: &str) -> bool {
        let path = Path::new(input);
        if path.is_absolute() {
            return !path.starts_with(&self.root);
        }
        let mut depth = 0i32;
        for c in path.components() {
            match c {
                Component::ParentDir => depth -= 1,
                Component::Normal(_) => depth += 1,
                _ => {}
            }
            if depth < 0 {
                return true;
            }
        }
        false
    }
}

/// Version control and tool metadata: never shown (it can hold credentials) and
/// never written (hooks and config can execute code).
fn is_protected(rel: &str) -> bool {
    rel.split('/')
        .any(|part| part.eq_ignore_ascii_case(".git") || part.eq_ignore_ascii_case(STATE_DIR))
}

/// `/`-separated form of a relative path, identical on every platform.
pub fn to_slash(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.ts"), "x").unwrap();
        std::fs::write(dir.path().join(".env"), "KEY=1").unwrap();
        let ws = Workspace::open(dir.path(), DEFAULT_MAX_FILE_BYTES).unwrap();
        (dir, ws)
    }

    #[test]
    fn resolves_and_rejects_reads() {
        let (_d, ws) = ws();
        assert_eq!(ws.resolve_file("src/../src/a.ts").unwrap(), "src/a.ts");
        assert_eq!(ws.resolve_file("../nope").unwrap_err().exit_code(), 2);
        assert_eq!(ws.resolve_file("/etc/hosts").unwrap_err().exit_code(), 2);
        assert_eq!(ws.resolve_file(".env").unwrap_err().code(), "blocked_path");
        assert_eq!(ws.resolve_file("src/b.ts").unwrap_err().exit_code(), 3);
    }

    #[test]
    fn rejects_unsafe_write_targets() {
        let (_d, ws) = ws();
        assert!(ws.resolve_write_target("src/new/deep.ts").is_ok());
        for bad in ["../x", "/etc/x", "src/../../x", ".git/hooks/pre-commit", ""] {
            assert!(ws.resolve_write_target(bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escapes() {
        let (_d, ws) = ws();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("f.ts"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.root().join("link")).unwrap();
        assert!(ws.resolve_write_target("link/f.ts").is_err());
        assert!(ws.resolve_file("link/f.ts").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn git_metadata_is_off_limits_even_through_symlinks() {
        use std::os::unix::fs::symlink;
        let (_d, ws) = ws();
        std::fs::create_dir_all(ws.root().join(".git/hooks")).unwrap();
        std::fs::write(ws.root().join(".git/config"), "url = https://u:tok@h").unwrap();
        symlink(".git/hooks", ws.root().join("link")).unwrap();
        symlink(".git/config", ws.root().join("conf.txt")).unwrap();
        symlink("src/a.ts", ws.root().join("prod.env")).unwrap();
        for path in ["link/pre-commit", "link/new/x", ".GIT/config"] {
            let e = ws.resolve_write_target(path).unwrap_err();
            assert_eq!(e.code(), "blocked_path", "{path}");
        }
        for path in [".git/config", "conf.txt", "src/../.git/config", "prod.env"] {
            let e = ws.resolve_file(path).unwrap_err();
            assert_eq!(e.code(), "blocked_path", "{path}");
        }
    }
}
