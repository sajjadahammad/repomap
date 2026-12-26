//! Applies a parsed patch to the workspace, all or nothing.
//!
//! Every result is computed in memory first, so conflicts are found before
//! anything is written. Originals are kept so that an I/O failure part way
//! through, or a later explicit rollback, restores the tree.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::patch::{FilePatch, Hunk, Tag};
use crate::error::{CtxError, Result};
use crate::workspace::Workspace;

#[derive(Clone)]
struct Contents {
    bytes: Vec<u8>,
    permissions: Option<fs::Permissions>,
    executable: Option<bool>,
}

/// An applied patch that can still be undone.
pub struct Applied {
    /// Workspace-relative paths that were written, created, or deleted.
    pub files: Vec<String>,
    originals: Vec<(PathBuf, Option<Contents>)>,
    created_dirs: Vec<PathBuf>,
}

pub fn apply(ws: &Workspace, patches: &[FilePatch]) -> Result<Applied> {
    let mut originals: BTreeMap<String, (PathBuf, Option<Contents>)> = BTreeMap::new();
    let mut state: BTreeMap<String, Option<Contents>> = BTreeMap::new();

    for patch in patches {
        for rel in [&patch.old, &patch.new].into_iter().flatten() {
            if !state.contains_key(rel) {
                let target = ws.resolve_write_target(rel)?;
                let current = read(&target, rel)?;
                state.insert(rel.clone(), current.clone());
                originals.insert(rel.clone(), (target, current));
            }
        }
        let base = match &patch.old {
            Some(old) => state[old]
                .clone()
                .ok_or_else(|| CtxError::PatchFailed(format!("{old}: file does not exist")))?,
            None => Contents {
                bytes: Vec::new(),
                permissions: None,
                executable: None,
            },
        };
        let label = patch.new.as_ref().or(patch.old.as_ref());
        let label = label.map_or("", String::as_str);
        // On a case-insensitive disk `user.ts` and `User.ts` are one file. Under
        // its new name it does not exist yet, whatever the disk says.
        if let (Some(old), Some(new)) = (&patch.old, &patch.new)
            && old != new
            && same_file(&originals[old].0, &originals[new].0)
        {
            state.insert(new.clone(), None);
            if let Some(original) = originals.get_mut(new) {
                original.1 = None;
            }
        }
        if patch.new.is_some() && patch.new != patch.old && state[label].is_some() {
            return Err(CtxError::PatchFailed(format!(
                "{label}: file already exists"
            )));
        }
        let text = String::from_utf8(base.bytes)
            .map_err(|_| CtxError::PatchFailed(format!("{label}: not a UTF-8 text file")))?;
        let bytes = patch_text(&text, &patch.hunks, label)?.into_bytes();
        if let Some(old) = &patch.old {
            state.insert(old.clone(), None);
        }
        match &patch.new {
            Some(new) => {
                let contents = Contents {
                    bytes,
                    permissions: base.permissions,
                    executable: patch.executable.or(base.executable),
                };
                state.insert(new.clone(), Some(contents));
            }
            None if !bytes.is_empty() => {
                return Err(CtxError::PatchFailed(format!(
                    "{label}: deletion does not cover the whole file"
                )));
            }
            None => {}
        }
    }

    let mut applied = Applied {
        files: state.keys().cloned().collect(),
        originals: originals.into_values().collect(),
        created_dirs: Vec::new(),
    };
    // Deletions first: a case-only rename deletes and creates the same path.
    let (writes, deletions): (Vec<_>, Vec<_>) = state.iter().partition(|(_, c)| c.is_some());
    for (rel, contents) in deletions.into_iter().chain(writes) {
        let target = ws.root().join(rel);
        if let Err(e) = write(&target, contents.as_ref(), &mut applied.created_dirs) {
            let undo = applied.rollback();
            let note = if undo.is_err() {
                " (rollback also failed)"
            } else {
                ""
            };
            return Err(CtxError::io(format!("cannot write {rel}{note}"), e));
        }
    }
    Ok(applied)
}

impl Applied {
    /// Restore every touched file to its state before the patch.
    pub fn rollback(&self) -> Result<()> {
        let mut first_error = None;
        let (writes, deletions): (Vec<_>, Vec<_>) =
            self.originals.iter().partition(|(_, o)| o.is_some());
        for (target, original) in deletions.into_iter().chain(writes) {
            if let Err(e) = write(target, original.as_ref(), &mut Vec::new()) {
                first_error.get_or_insert(CtxError::io(
                    format!("cannot restore {}", target.display()),
                    e,
                ));
            }
        }
        for dir in self.created_dirs.iter().rev() {
            let _ = fs::remove_dir(dir); // only succeeds when empty
        }
        first_error.map_or(Ok(()), Err)
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    // Canonical paths carry the spelling on disk, so aliases compare equal.
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn read(target: &Path, rel: &str) -> Result<Option<Contents>> {
    if !target.exists() {
        return Ok(None);
    }
    let fail = |e| CtxError::io(format!("cannot read {rel}"), e);
    Ok(Some(Contents {
        permissions: Some(fs::metadata(target).map_err(fail)?.permissions()),
        bytes: fs::read(target).map_err(fail)?,
        executable: None,
    }))
}

/// Replace `target` via a sibling temp file, or delete it for `None`.
fn write(
    target: &Path,
    contents: Option<&Contents>,
    created_dirs: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let Some(contents) = contents else {
        return match fs::remove_file(target) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let parent = target.parent().unwrap_or(Path::new("."));
    let missing: Vec<_> = parent.ancestors().take_while(|d| !d.exists()).collect();
    for dir in missing.into_iter().rev() {
        fs::create_dir(dir)?;
        created_dirs.push(dir.to_path_buf());
    }
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let temp = parent.join(format!(".{name}.ctxctl-{}", std::process::id()));
    let result = fs::write(&temp, &contents.bytes)
        .and_then(|()| match &contents.permissions {
            Some(p) => fs::set_permissions(&temp, p.clone()),
            None => Ok(()),
        })
        .and_then(|()| set_executable(&temp, contents.executable))
        .and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn set_executable(path: &Path, executable: Option<bool>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Some(on) = executable else {
        return Ok(());
    };
    let mode = fs::metadata(path)?.permissions().mode();
    let mode = if on { mode | 0o111 } else { mode & !0o111 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_executable(_: &Path, _: Option<bool>) -> std::io::Result<()> {
    Ok(())
}

/// Apply hunks to `text`. Hunks may have drifted from their stated line, but
/// their context must match exactly (line endings aside).
fn patch_text(text: &str, hunks: &[Hunk], label: &str) -> Result<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let ending = |eol: &str| lines.iter().filter(|l| l.ends_with(eol)).count();
    let crlf = ending("\r\n") * 2 > ending("\n");
    let eol = if crlf { "\r\n" } else { "\n" };
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut consumed = 0; // lines of the old file already copied
    let mut drift = 0isize;

    for (n, hunk) in hunks.iter().enumerate() {
        let old: Vec<&str> = hunk
            .lines
            .iter()
            .filter(|l| l.tag != Tag::Add)
            .map(|l| l.text.as_str())
            .collect();
        // With no old lines, `old_start` names the line to insert after.
        let stated = if old.is_empty() {
            hunk.old_start
        } else {
            hunk.old_start.saturating_sub(1)
        };
        let expected = stated.saturating_add_signed(drift);
        let at = locate(&lines, &old, expected, consumed).ok_or_else(|| {
            CtxError::PatchFailed(format!(
                "{label}: hunk #{} (line {}) does not match the file",
                n + 1,
                hunk.old_start
            ))
        })?;
        drift = at as isize - stated as isize;
        out.extend(lines[consumed..at].iter().map(|l| l.to_string()));
        // If the hunk spells the old lines exactly as the file does, its line
        // endings are deliberate. Otherwise it was written without regard to
        // them, as hand-made diffs are, and added lines follow the file.
        let old_lines = hunk.lines.iter().filter(|l| l.tag != Tag::Add);
        let exact = old_lines
            .zip(&lines[at..])
            .all(|(l, have)| !have.ends_with('\n') || l.crlf == have.ends_with("\r\n"))
            && (!old.is_empty() || lines.is_empty());
        let mut cursor = at;
        for line in &hunk.lines {
            match line.tag {
                Tag::Context => {
                    out.push(lines[cursor].to_string());
                    cursor += 1;
                }
                Tag::Remove => cursor += 1,
                Tag::Add if line.no_newline => out.push(line.text.clone()),
                Tag::Add => {
                    let eol = match (exact, line.crlf) {
                        (false, _) => eol,
                        (true, true) => "\r\n",
                        (true, false) => "\n",
                    };
                    out.push(format!("{}{eol}", line.text));
                }
            }
        }
        consumed = cursor;
    }
    out.extend(lines[consumed..].iter().map(|l| l.to_string()));

    // Only the final line may lack a terminator.
    let last = out.len().saturating_sub(1);
    for line in &mut out[..last] {
        if !line.ends_with('\n') {
            line.push_str(eol);
        }
    }
    Ok(out.concat())
}

/// Position closest to `expected`, at or after `min`, where `old` matches.
fn locate(lines: &[&str], old: &[&str], expected: usize, min: usize) -> Option<usize> {
    let max = lines.len().checked_sub(old.len())?;
    if old.is_empty() {
        return (min..=max).contains(&expected).then_some(expected);
    }
    let bare = |l: &str| l.trim_end_matches(['\r', '\n']).len();
    let matches = |at: usize| {
        old.iter()
            .zip(&lines[at..])
            .all(|(want, have)| want.trim_end_matches('\r') == &have[..bare(have)])
    };
    (min..=max)
        .filter(|at| matches(*at))
        .min_by_key(|at| at.abs_diff(expected))
}

#[cfg(test)]
mod tests {
    use super::super::patch::parse;
    use super::*;

    fn patched(text: &str, diff: &str) -> Result<String> {
        patch_text(text, &parse(diff)?[0].hunks, "f")
    }

    #[test]
    fn applies_with_drift() {
        let text = "new\nnew\na\nb\nc\n";
        let diff = "--- a/f\n+++ b/f\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n";
        assert_eq!(patched(text, diff).unwrap(), "new\nnew\na\nB\nc\n");
    }

    #[test]
    fn preserves_crlf_and_missing_final_newline() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@\n-a\n+A\n b\n";
        assert_eq!(patched("a\r\nb", diff).unwrap(), "A\r\nb");
        let diff = "--- f\n+++ f\n@@ -1 +1,2 @@\n a\n+b\n\\ No newline at end of file\n";
        assert_eq!(patched("a\n", diff).unwrap(), "a\nb");
    }

    #[test]
    fn honours_deliberate_line_endings() {
        let head = "--- a/f\n+++ b/f\n";
        let to_lf = format!("{head}@@ -1,2 +1,2 @@\n-a\r\n-b\r\n+a\n+b\n");
        assert_eq!(patched("a\r\nb\r\n", &to_lf).unwrap(), "a\nb\n");
        let to_crlf = format!("{head}@@ -1 +1 @@\n-a\n+a\r\n");
        assert_eq!(patched("a\n", &to_crlf).unwrap(), "a\r\n");
        let new = "--- /dev/null\n+++ b/f\n@@ -0,0 +1 @@\n+a\r\n";
        assert_eq!(patched("", new).unwrap(), "a\r\n");
        // A diff mangled to CRLF as a whole must not convert an LF file.
        let mangled = format!("{head}@@ -1 +1 @@\n-a\n+b\n").replace('\n', "\r\n");
        assert_eq!(patched("a\n", &mangled).unwrap(), "b\n");
    }

    #[test]
    fn pure_insertion_uses_the_stated_line() {
        let diff = "--- a/f\n+++ b/f\n@@ -1,0 +2 @@\n+x\n";
        assert_eq!(patched("a\nb\n", diff).unwrap(), "a\nx\nb\n");
    }

    #[test]
    fn rejects_conflicts_and_miscounted_hunks() {
        let conflict = "--- a/f\n+++ b/f\n@@ -1 +1 @@\n-zzz\n+y\n";
        assert_eq!(patched("a\n", conflict).unwrap_err().exit_code(), 4);
        for body in ["@@ -1 +1 @@\n-a\n+b\n+c\n", "@@ -1,5 +1,5 @@\n-a\n+b\n"] {
            let diff = format!("--- a/f\n+++ b/f\n{body}");
            assert!(patched("a\n", &diff).is_err(), "{body}");
        }
    }

    #[test]
    fn parses_git_sections() {
        let diff = "diff --git a/old.txt b/new.txt\nsimilarity index 100%\nrename from old.txt\nrename to new.txt\n\
                    diff --git a/empty b/empty\nnew file mode 100755\nindex 0000000..e69de29\n\
                    diff --git a/gone b/gone\ndeleted file mode 100644\n--- a/gone\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n-- \n2.50.0\n";
        let p = parse(diff).unwrap();
        assert_eq!(
            (p[0].old.as_deref(), p[0].new.as_deref()),
            (Some("old.txt"), Some("new.txt"))
        );
        assert_eq!(
            (p[1].old.as_deref(), p[1].new.as_deref()),
            (None, Some("empty"))
        );
        assert_eq!(p[1].executable, Some(true));
        assert_eq!(
            (p[2].old.as_deref(), p[2].new.as_deref()),
            (Some("gone"), None)
        );
    }
}
