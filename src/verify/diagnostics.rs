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

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

// src/a.ts(3,5): error TS2322: message
pattern!(
    TSC,
    r"^(?P<file>[^\s(][^(]*)\((?P<line>\d+),(?P<col>\d+)\): (?P<sev>error|warning) (?P<code>TS\d+): (?P<msg>.+)$"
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
            if at.is_some() || !is_cargo_summary(&message) {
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
        } else if let Some(c) = VITEST.captures(line) {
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
                sink.add(&c, at.as_ref(), message.to_string());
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

fn is_cargo_summary(message: &str) -> bool {
    message.starts_with("could not compile")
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
