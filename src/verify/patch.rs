//! Unified diff parser (plain and git flavoured).
//!
//! Strict on purpose: a diff whose hunk headers disagree with its body is
//! rejected instead of guessed at, because a wrong guess corrupts source.

use crate::error::{CtxError, Result};

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Tag {
    Context,
    Remove,
    Add,
}

#[derive(Debug)]
pub struct Line {
    pub tag: Tag,
    /// Without its line terminator.
    pub text: String,
    /// The patch spells this line with a CRLF ending.
    pub crlf: bool,
    /// Followed by `\ No newline at end of file`.
    pub no_newline: bool,
}

#[derive(Debug)]
pub struct Hunk {
    /// 1-based line in the old file (0 for an empty old side).
    pub old_start: usize,
    pub lines: Vec<Line>,
}

/// Change to one file. `old: None` creates it, `new: None` deletes it, and
/// differing paths rename it.
#[derive(Debug, Default)]
pub struct FilePatch {
    pub old: Option<String>,
    pub new: Option<String>,
    pub executable: Option<bool>,
    pub hunks: Vec<Hunk>,
}

fn bad(msg: impl std::fmt::Display) -> CtxError {
    CtxError::PatchFailed(format!("malformed patch: {msg}"))
}

pub fn parse(input: &str) -> Result<Vec<FilePatch>> {
    let raw: Vec<&str> = input.split('\n').collect();
    let crlf: Vec<bool> = raw.iter().map(|l| l.ends_with('\r')).collect();
    let lines: Vec<&str> = raw
        .iter()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut patches = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(header) = lines[i].strip_prefix("diff --git ") {
            i += 1;
            patches.push(git_section(&lines, &crlf, &mut i, header)?);
        } else if is_file_header(&lines, i) {
            let mut patch = FilePatch::default();
            file_header(&lines, &mut i, &mut patch)?;
            hunks(&lines, &crlf, &mut i, &mut patch)?;
            patches.push(patch);
        } else if lines[i].starts_with("@@ ") {
            return Err(bad(format!("line {}: hunk without a file header", i + 1)));
        } else {
            i += 1; // commit message or other preamble
        }
    }
    if patches.is_empty() {
        return Err(bad("no file changes found"));
    }
    Ok(patches)
}

fn is_file_header(lines: &[&str], i: usize) -> bool {
    lines[i].starts_with("--- ") && lines.get(i + 1).is_some_and(|l| l.starts_with("+++ "))
}

fn git_section(lines: &[&str], crlf: &[bool], i: &mut usize, header: &str) -> Result<FilePatch> {
    // Without ---/+++ lines the header is the only source of the path; it is
    // unambiguous because both halves are then the same.
    let half = header.len() / 2;
    let path = header
        .is_char_boundary(half)
        .then(|| (&header[..half], header[half..].trim_start()))
        .and_then(|(a, b)| Some((a.strip_prefix("a/")?, b.strip_prefix("b/")?)))
        .filter(|(a, b)| a == b)
        .map(|(a, _)| a.to_string());
    let mut patch = FilePatch {
        old: path.clone(),
        new: path,
        ..Default::default()
    };
    let (mut created, mut deleted) = (false, false);
    while *i < lines.len() {
        let line = lines[*i];
        if let Some(mode) = line.strip_prefix("new file mode ") {
            created = true;
            patch.executable = file_mode(mode)?;
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            patch.executable = file_mode(mode)?.or(Some(false));
        } else if line.starts_with("deleted file mode ") {
            deleted = true;
        } else if let Some(p) = line.strip_prefix("rename from ") {
            patch.old = Some(plain_path(p)?);
        } else if let Some(p) = line.strip_prefix("rename to ") {
            patch.new = Some(plain_path(p)?);
        } else if line.starts_with("copy from ") {
            return Err(bad("copy patches are not supported"));
        } else if line.starts_with("GIT binary patch") || line.starts_with("Binary files ") {
            return Err(bad("binary patches are not supported"));
        } else if is_file_header(lines, *i) {
            file_header(lines, i, &mut patch)?;
            hunks(lines, crlf, i, &mut patch)?;
            break;
        } else if line.starts_with("diff --git ") {
            break;
        }
        *i += 1;
    }
    if created {
        patch.old = None;
    }
    if deleted {
        patch.new = None;
    }
    if patch.old.is_none() && patch.new.is_none() {
        return Err(bad(format!("cannot determine the path in '{header}'")));
    }
    Ok(patch)
}

/// `Some(true)` for executables, `None` for regular files.
fn file_mode(mode: &str) -> Result<Option<bool>> {
    match mode.trim() {
        "100755" => Ok(Some(true)),
        "100644" => Ok(None),
        other => Err(bad(format!("unsupported file mode {other}"))),
    }
}

fn plain_path(raw: &str) -> Result<String> {
    if raw.starts_with('"') {
        return Err(bad("quoted paths are not supported"));
    }
    Ok(raw.to_string())
}

fn file_header(lines: &[&str], i: &mut usize, patch: &mut FilePatch) -> Result<()> {
    let path = |raw: &str| -> Result<Option<String>> {
        // A tab separates the path from an optional timestamp.
        let raw = raw.split('\t').next().unwrap_or(raw).trim_end();
        if raw == "/dev/null" {
            return Ok(None);
        }
        plain_path(raw).map(Some)
    };
    let old = path(&lines[*i][4..])?;
    let new = path(&lines[*i + 1][4..])?;
    *i += 2;
    let prefixed = old.as_ref().is_none_or(|p| p.starts_with("a/"))
        && new.as_ref().is_none_or(|p| p.starts_with("b/"));
    let strip = |p: Option<String>| p.map(|p| if prefixed { p[2..].to_string() } else { p });
    (patch.old, patch.new) = (strip(old), strip(new));
    if patch.old.is_none() && patch.new.is_none() {
        return Err(bad("both sides are /dev/null"));
    }
    Ok(())
}

fn hunks(lines: &[&str], crlf: &[bool], i: &mut usize, patch: &mut FilePatch) -> Result<()> {
    while *i < lines.len() && lines[*i].starts_with("@@") {
        let at = *i + 1;
        let (old_start, mut old_left, mut new_left) =
            hunk_header(lines[*i]).ok_or_else(|| bad(format!("line {at}: invalid hunk header")))?;
        *i += 1;
        let mut hunk = Hunk {
            old_start,
            lines: Vec::new(),
        };
        let mismatch = || bad(format!("line {at}: hunk line counts do not match its body"));
        while old_left > 0 || new_left > 0 {
            let raw = *lines.get(*i).ok_or_else(mismatch)?;
            let (tag, text) = match raw.chars().next() {
                Some(' ') => (Tag::Context, &raw[1..]),
                Some('-') => (Tag::Remove, &raw[1..]),
                Some('+') => (Tag::Add, &raw[1..]),
                // Editors like to strip the lone space of blank context lines.
                None if *i + 1 < lines.len() => (Tag::Context, ""),
                Some('\\') => {
                    no_newline(&mut hunk);
                    *i += 1;
                    continue;
                }
                _ => return Err(mismatch()),
            };
            if tag != Tag::Add {
                old_left = old_left.checked_sub(1).ok_or_else(mismatch)?;
            }
            if tag != Tag::Remove {
                new_left = new_left.checked_sub(1).ok_or_else(mismatch)?;
            }
            hunk.lines.push(Line {
                tag,
                text: text.to_string(),
                crlf: crlf[*i],
                no_newline: false,
            });
            *i += 1;
        }
        if lines.get(*i).is_some_and(|l| l.starts_with('\\')) {
            no_newline(&mut hunk);
            *i += 1;
        }
        // Leftover body lines mean the header undercounted; dropping them
        // would silently lose part of the change.
        if let Some(next) = lines.get(*i) {
            let signature = matches!(next.trim_end(), "--");
            if next.starts_with(['+', '-', ' ']) && !signature && !is_file_header(lines, *i) {
                return Err(mismatch());
            }
        }
        patch.hunks.push(hunk);
    }
    Ok(())
}

fn no_newline(hunk: &mut Hunk) {
    if let Some(last) = hunk.lines.last_mut() {
        last.no_newline = true;
    }
}

/// `@@ -a,b +c,d @@` -> `(a, b, d)`
fn hunk_header(line: &str) -> Option<(usize, usize, usize)> {
    let (ranges, _) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |s: &str| -> Option<(usize, usize)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (start, old_len) = range(old)?;
    Some((start, old_len, range(new)?.1))
}
