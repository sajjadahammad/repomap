//! Extracts structured errors from compiler, linter, and test output.
//!
//! Every parser runs over the whole log, so chained commands such as
//! `tsc --noEmit && eslint .` need no tool detection.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct Diagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub errors: Vec<Diagnostic>,
    pub warnings: usize,
}

/// Enough to see what differs without letting one snapshot fill the budget.
const MAX_DIFF_LINES: usize = 12;

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

// src/a.ts(3,5): error TS2322: message
pattern!(
    TSC,
    r"^(?P<file>\S.*?)\((?P<line>\d+),(?P<col>\d+)\): (?P<sev>error|warning) (?P<code>TS\d+): (?P<msg>.+)$"
);
// src/a.ts:3:5 - error TS2322: message
pattern!(
    TSC_PRETTY,
    r"^(?P<file>\S.*?):(?P<line>\d+):(?P<col>\d+) - (?P<sev>error|warning) (?P<code>TS\d+): (?P<msg>.+)$"
);
// error TS5083: message (configuration errors have no location)
pattern!(TSC_GLOBAL, r"^(?P<sev>error) (?P<code>TS\d+): (?P<msg>.+)$");
// error[E0308]: message, followed by `  --> src/a.rs:3:5`
pattern!(
    RUSTC,
    r"^(?P<sev>error|warning)(?:\[(?P<code>[\w:]+)\])?: (?P<msg>.+)$"
);
pattern!(
    RUSTC_AT,
    r"^\s*--> (?P<file>.+?):(?P<line>\d+):(?P<col>\d+)$"
);
// thread 'x' (123) panicked at src/a.rs:3:5:
pattern!(
    PANIC,
    r"^thread '(?P<code>[^']*)'(?: \(\d+\))? panicked at (?P<file>.+?):(?P<line>\d+):(?P<col>\d+):$"
);
//   3:5  error  message  rule-name
pattern!(
    ESLINT,
    r"^\s+(?P<line>\d+):(?P<col>\d+)\s+(?P<sev>error|warning)\s+(?P<msg>.+?)(?:\s{2,}(?P<code>[@\w/-]+))?$"
);
//  FAIL  src/a.test.ts > suite > case
pattern!(
    VITEST,
    r"^\s*FAIL\s+(?P<file>\S+\.[cm]?[jt]sx?)(?: > (?P<code>.+))?$"
);
pattern!(
    VITEST_AT,
    r"^\s*❯ (?:.+ )?\(?(?P<file>[^\s()]+?):(?P<line>\d+):(?P<col>\d+)\)?$"
);
// FAIL src/a.test.ts (5.1 s), then one `  ● suite › case` block per failure
pattern!(
    JEST_FILE,
    r"^\s*FAIL\s+(?:\S+ )?(?P<file>\S+\.[cm]?[jt]sx?)(?: \([\d.]+ m?s\))?$"
);
pattern!(JEST_CASE, r"^\s+● (?P<code>.+)$");
pattern!(JEST_END, r"^\s*(?:FAIL|PASS|Test Suites:)\s");
//   at Object.<anonymous> (src/a.test.ts:4:13)
pattern!(
    JEST_AT,
    r"^\s+at (?:.+ \()?(?P<file>[^\s()][^()]*?):(?P<line>\d+):(?P<col>\d+)\)?$"
);
// Header of the `-`/`+` diff that Jest and Vitest print
pattern!(DIFF_HEADER, r"^[-+] (?:Expected|Received)(?:\s+[-+] \d+)?$");
// Source excerpt below a failure: `  > 2 |   code`
pattern!(CODE_FRAME, r"^\s*(?:> )?\d+\s*\| ?");
// Task runners reporting that a command failed, which says nothing new.
pattern!(
    RUNNER_SUMMARY,
    r#"(?i)^(?:script ".*" (?:exited|was terminated)|(?:command|recipe|process|task)\b.*\b(?:failed|exited|completed)\b.*\b(?:code|status)\b)"#
);
// file:3:5: message / file:3: error: message [code] (go, mypy, ruff, gcc, pytest)
pattern!(
    GENERIC,
    r"^\s*(?P<file>[\w@./\\-][^:\s]*\.\w+):(?P<line>\d+)(?::(?P<col>\d+))?:\s+(?:(?P<sev>error|warning|note|info)(?::\s*|\s+))?(?P<msg>.+?)(?:\s+\[(?P<code>[\w/-]+)\])?$"
);

pub fn parse(log: &str, root: &Path) -> Report {
    let lines: Vec<&str> = log.lines().collect();
    let mut sink = Sink {
        root,
        seen: HashSet::new(),
        report: Report::default(),
    };
    let mut eslint_file: Option<&str> = None;
    let mut jest_file: Option<String> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if let Some(c) = TSC
            .captures(line)
            .or_else(|| TSC_PRETTY.captures(line))
            .or_else(|| TSC_GLOBAL.captures(line))
        {
            sink.add(&c, None, text(&c, "msg").unwrap_or_default());
        } else if let Some(c) = RUSTC.captures(line) {
            // The location, if any, precedes the next blank line.
            let at = lines[i..]
                .iter()
                .take_while(|l| !l.trim().is_empty())
                .find_map(|l| RUSTC_AT.captures(l));
            let message = text(&c, "msg").unwrap_or_default();
            if at.is_some() || !is_summary(&message) {
                sink.add(&c, at.as_ref(), message);
            }
        } else if let Some(c) = PANIC.captures(line) {
            let mut message = Vec::new();
            while i < lines.len() && message.len() < 8 {
                let l = lines[i].trim_end();
                if l.is_empty() || l.starts_with("note: ") || l.starts_with("stack backtrace") {
                    break;
                }
                message.push(l.trim());
                i += 1;
            }
            sink.add(&c, None, message.join("\n"));
        } else if let Some(c) = JEST_FILE.captures(line).filter(|_| {
            let next = lines[i..].iter().find(|l| !l.trim().is_empty());
            next.is_some_and(|l| JEST_CASE.is_match(l))
        }) {
            jest_file = text(&c, "file").map(|f| sink.relative(&f));
        } else if let (Some(file), Some(c)) = (&jest_file, JEST_CASE.captures(line)) {
            let len = lines[i..]
                .iter()
                .position(|l| JEST_CASE.is_match(l) || JEST_END.is_match(l))
                .unwrap_or(lines.len() - i);
            let block = &lines[i..i + len];
            i += len;
            // `● Console` holds captured logs, not a failure.
            if text(&c, "code").as_deref() != Some("Console") {
                let d = jest_failure(&sink, file, &c, block);
                sink.push(&c, d);
            }
        } else if let Some(c) = VITEST.captures(line) {
            jest_file = None;
            let block = &lines[i..(i + 60).min(lines.len())];
            let end = block
                .iter()
                .position(|l| VITEST.is_match(l))
                .unwrap_or(block.len());
            let block = &block[..end];
            let message = block.iter().map(|l| l.trim()).find(|l| !l.is_empty());
            let at = block.iter().find_map(|l| VITEST_AT.captures(l));
            // The summary repeats each failure as a bare FAIL line.
            if let Some(message) = message {
                let mut message = vec![message.to_string()];
                // Vitest abbreviates long values, so only the diff has them.
                if message[0].contains('…') {
                    message.extend(diff(block));
                }
                sink.add(&c, at.as_ref(), message.join("\n"));
            }
        } else if let Some(c) = ESLINT.captures(line).filter(|_| eslint_file.is_some()) {
            let mut d = sink.build(&c, None, text(&c, "msg").unwrap_or_default());
            d.file = eslint_file.map(|f| sink.relative(f));
            sink.push(&c, d);
        } else if let Some(c) = GENERIC.captures(line) {
            sink.add(&c, None, text(&c, "msg").unwrap_or_default());
        } else if line.trim().is_empty() {
            eslint_file = None;
        } else if !line.starts_with(char::is_whitespace) {
            let next_is_finding = lines.get(i).is_some_and(|l| ESLINT.is_match(l));
            eslint_file = next_is_finding.then(|| line.trim());
        }
    }
    sink.report
}

/// Changed lines of an expected/received diff, without its unchanged context.
fn diff(block: &[&str]) -> Vec<String> {
    let mut changes: Vec<String> = block
        .iter()
        .take_while(|l| !CODE_FRAME.is_match(l) && !JEST_AT.is_match(l) && !VITEST_AT.is_match(l))
        .map(|l| l.trim())
        .skip_while(|l| !DIFF_HEADER.is_match(l))
        .filter(|l| l.starts_with(['-', '+']) && !DIFF_HEADER.is_match(l))
        .map(|l| format!("{} {}", &l[..1], l[1..].trim()))
        .collect();
    if changes.len() > MAX_DIFF_LINES {
        let more = changes.len() - MAX_DIFF_LINES;
        changes.truncate(MAX_DIFF_LINES);
        changes.push(format!("({more} more changed lines)"));
    }
    if !changes.is_empty() {
        changes.insert(0, "- expected, + received:".into());
    }
    changes
}

/// Message, expectation, and the stack frame nearest to the test.
fn jest_failure(sink: &Sink, file: &str, case: &Captures, block: &[&str]) -> Diagnostic {
    let trimmed = || block.iter().map(|l| l.trim()).filter(|l| !l.is_empty());
    let mut message: Vec<String> = trimmed().take(1).map(String::from).collect();
    let details = trimmed().skip(1);
    let values = details.filter(|l| l.starts_with("Expected") || l.starts_with("Received"));
    message.extend(values.map(String::from));
    message.extend(diff(block));
    let frames: Vec<Diagnostic> = block
        .iter()
        .filter_map(|l| JEST_AT.captures(l))
        .map(|at| sink.build(case, Some(&at), String::new()))
        .collect();
    let ours = |d: &&Diagnostic| d.file.as_deref() == Some(file);
    let local = |d: &&Diagnostic| !d.file.as_ref().is_some_and(|f| f.contains("node_modules"));
    let at = frames
        .iter()
        .find(ours)
        .or_else(|| frames.iter().find(local));
    Diagnostic {
        file: at.map_or_else(|| Some(file.to_string()), |d| d.file.clone()),
        line: at.and_then(|d| d.line),
        col: at.and_then(|d| d.col),
        code: text(case, "code"),
        message: message.join("\n"),
    }
}

fn is_summary(message: &str) -> bool {
    RUNNER_SUMMARY.is_match(message)
        || message.starts_with("could not compile")
        || message.starts_with("aborting due to")
        || message.starts_with("test failed")
        || message.contains("generated ") && message.contains(" warning")
        || message.starts_with("build failed")
}

fn text(c: &Captures, group: &str) -> Option<String> {
    c.name(group).map(|m| m.as_str().trim().to_string())
}

struct Sink<'a> {
    root: &'a Path,
    seen: HashSet<Diagnostic>,
    report: Report,
}

impl Sink<'_> {
    /// `at` supplies the location when it is on a different line than `c`.
    fn build(&self, c: &Captures, at: Option<&Captures>, message: String) -> Diagnostic {
        let loc = at.unwrap_or(c);
        Diagnostic {
            file: text(loc, "file").map(|f| self.relative(&f)),
            line: text(loc, "line").and_then(|n| n.parse().ok()),
            col: text(loc, "col").and_then(|n| n.parse().ok()),
            code: text(c, "code").filter(|s| !s.is_empty()),
            message,
        }
    }

    fn add(&mut self, c: &Captures, at: Option<&Captures>, message: String) {
        let d = self.build(c, at, message);
        self.push(c, d);
    }

    fn push(&mut self, c: &Captures, d: Diagnostic) {
        match text(c, "sev").as_deref() {
            Some("warning") => self.report.warnings += 1,
            Some("note" | "info") => {}
            _ => {
                if self.seen.insert(d.clone()) {
                    self.report.errors.push(d);
                }
            }
        }
    }

    fn relative(&self, file: &str) -> String {
        let path = Path::new(file.trim_start_matches("./"));
        path.strip_prefix(self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `file:line:col code message` for each error.
    fn errors(log: &str) -> Vec<String> {
        parse(log, Path::new("/repo"))
            .errors
            .iter()
            .map(|d| {
                format!(
                    "{}:{}:{} {} {}",
                    d.file.as_deref().unwrap_or("-"),
                    d.line.unwrap_or(0),
                    d.col.unwrap_or(0),
                    d.code.as_deref().unwrap_or("-"),
                    d.message
                )
            })
            .collect()
    }

    #[test]
    fn tsc() {
        let log = "src/a.ts(3,5): error TS2322: Type 'x' is bad.\nsrc/b.ts:1:2 - error TS1005: ';' expected.\nerror TS5083: Cannot read file.\n";
        assert_eq!(
            errors(log),
            [
                "src/a.ts:3:5 TS2322 Type 'x' is bad.",
                "src/b.ts:1:2 TS1005 ';' expected.",
                "-:0:0 TS5083 Cannot read file.",
            ]
        );
    }

    #[test]
    fn tsc_paths_with_parentheses() {
        let log = "src/(app)/page.tsx(3,5): error TS2322: bad (1,2): x\n";
        assert_eq!(errors(log), ["src/(app)/page.tsx:3:5 TS2322 bad (1,2): x"]);
    }

    #[test]
    fn jest() {
        let log = "PASS src/ok.test.ts\nFAIL src/a.test.ts (5.1 s)\n  ● Console\n\n    console.log\n      src/x.ts:1:1: hi\n\n  ● math › adds\n\n    expect(received).toBe(expected) // Object.is equality\n\n    Expected: 3\n    Received: 2\n\n      3 | x\n\n      at fail (node_modules/expect/index.js:1:1)\n      at Object.<anonymous> (src/a.test.ts:4:13)\n\n  ● math › subs\n\n    boom\n\n      at helper (src/h.ts:2:3)\n      at Object.toBe (/repo/src/a.test.ts:9:13)\n\nTest Suites: 1 failed\n";
        assert_eq!(
            errors(log),
            [
                "src/a.test.ts:4:13 math › adds expect(received).toBe(expected) // Object.is equality\nExpected: 3\nReceived: 2",
                "src/a.test.ts:9:13 math › subs boom",
            ]
        );
    }

    #[test]
    fn object_diffs_are_kept() {
        let jest = "FAIL a.test.js\n  ● subs\n\n    expect(received).toEqual(expected) // deep equality\n\n    - Expected  - 1\n    + Received  + 1\n\n      Object {\n    -   \"a\": 2,\n    +   \"a\": 1,\n      }\n\n    > 4 | - x\n\n      at Object.toEqual (a.test.js:4:22)\n";
        assert_eq!(
            errors(jest),
            [
                "a.test.js:4:22 subs expect(received).toEqual(expected) // deep equality\n- expected, + received:\n- \"a\": 2,\n+ \"a\": 1,"
            ]
        );
        let long = "    + 1\n".repeat(20);
        let block = format!("    - Expected\n    + Received\n\n{long}");
        let lines = diff(&block.lines().collect::<Vec<_>>());
        assert_eq!(lines.len(), MAX_DIFF_LINES + 2);
        assert_eq!(lines.last().unwrap(), "(8 more changed lines)");
        assert!(diff(&["- a list item in a message"]).is_empty());
    }

    #[test]
    fn runner_summaries_are_not_errors() {
        let log = "error: script \"test\" exited with code 1\nerror: Recipe `t` failed on line 2 with exit code 1\nerror: command not allowed\n";
        assert_eq!(errors(log), ["-:0:0 - command not allowed"]);
    }

    #[test]
    fn cargo() {
        let log = "warning: unused variable: `x`\n --> src/a.rs:1:1\n  |\n\nerror[E0308]: mismatched types\n  --> src/main.rs:2:18\n   |\n\nerror: could not compile `x` (bin \"x\") due to 1 previous error\n";
        assert_eq!(errors(log), ["src/main.rs:2:18 E0308 mismatched types"]);
        assert_eq!(parse(log, Path::new("/")).warnings, 1);
    }

    #[test]
    fn rust_panic() {
        let log = "thread 'tests::adds' (42) panicked at src/lib.rs:9:5:\nassertion `left == right` failed\n  left: 1\n right: 2\nnote: run with\n";
        assert_eq!(
            errors(log),
            ["src/lib.rs:9:5 tests::adds assertion `left == right` failed\nleft: 1\nright: 2"]
        );
    }

    #[test]
    fn eslint() {
        let log = "\n/repo/src/a.js\n  1:7   error    'x' is never used  no-unused-vars\n  2:1   warning  Unexpected console  no-console\n\n✖ 2 problems\n";
        assert_eq!(
            errors(log),
            ["src/a.js:1:7 no-unused-vars 'x' is never used"]
        );
    }

    #[test]
    fn vitest() {
        let log = " FAIL  src/a.test.ts > math > adds\nAssertionError: expected 1 to be 2\n ❯ src/a.test.ts:4:13\n      3|\n";
        assert_eq!(
            errors(log),
            ["src/a.test.ts:4:13 math > adds AssertionError: expected 1 to be 2"]
        );
    }

    #[test]
    fn generic() {
        let log = "./main.go:3:2: undefined: foo\napp/m.py:7: error: Bad type  [arg-type]\napp/m.py:8: note: see docs\nok  \texample.com/x\t0.1s\n";
        assert_eq!(
            errors(log),
            [
                "main.go:3:2 - undefined: foo",
                "app/m.py:7:0 arg-type Bad type"
            ]
        );
    }
}
