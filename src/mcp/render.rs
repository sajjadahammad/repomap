//! Plain-text form of query results for agents.
//!
//! The same data as the CLI's JSON, without quoting, escaped newlines, or
//! repeated keys, which cost tokens and make source code harder to read.

use std::fmt::Write;

use serde_json::Value;

use crate::output::Output;
use crate::workspace::walker::is_test_path;

/// `None` for results that are better left as JSON, such as `verify` reports.
pub fn render(tool: &str, output: &Output) -> Option<String> {
    let data = &output.data;
    let mut out = String::new();
    match tool {
        "map" => {
            for f in list(&data["files"]) {
                let _ = writeln!(out, "{} ({} lines)", text(&f["path"]), f["lines"]);
                block(&mut out, &f["outline"]);
            }
        }
        "bundle" => {
            for f in list(&data["files"]) {
                let _ = writeln!(out, "=== {} ({})", text(&f["path"]), text(&f["role"]));
                block(&mut out, &f["code"]);
                block(&mut out, &f["outline"]);
            }
        }
        "symbol_def" => {
            for d in list(&data["definitions"]) {
                let (path, lines) = (text(&d["path"]), &d["lines"]);
                let owner = d["parent"].as_str().map(|p| format!(" [in {p}]"));
                let _ = writeln!(
                    out,
                    "{path}:{}-{} {}{}",
                    lines[0],
                    lines[1],
                    text(&d["signature"]),
                    owner.unwrap_or_default()
                );
                block(&mut out, &d["doc"]);
            }
        }
        "symbol_slice" => {
            for s in list(&data["slices"]) {
                let (path, lines) = (text(&data["path"]), &s["lines"]);
                let _ = writeln!(out, "{path}:{}-{}", lines[0], lines[1]);
                block(&mut out, &s["code"]);
            }
        }
        "symbol_refs" => references(&mut out, data),
        _ => return None,
    }
    if let Some(t) = &output.truncated {
        let _ = writeln!(out, "[{} omitted: {}]", t.count, t.items.join(", "));
    }
    Some(out)
}

/// Production code line by line; tests only as counts, since they are usually
/// numerous and rarely what the question is about.
fn references(out: &mut String, data: &Value) {
    let mut tests = Vec::new();
    for (path, refs) in data["files"].as_object().into_iter().flatten() {
        let refs = list(refs);
        if is_test_path(path) {
            tests.push(format!("{path} ({})", refs.len()));
            continue;
        }
        let _ = writeln!(out, "{path}");
        for r in refs {
            let within = r["in"].as_str().map(|n| format!(" in {n}"));
            let _ = writeln!(
                out,
                "  {} {}{}: {}",
                r["line"],
                text(&r["kind"]),
                within.unwrap_or_default(),
                text(&r["text"])
            );
        }
    }
    if !tests.is_empty() {
        let _ = writeln!(out, "tests (reference counts): {}", tests.join(", "));
    }
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn block(out: &mut String, value: &Value) {
    let text = text(value).trim_end();
    if !text.is_empty() {
        out.push_str(text);
        out.push('\n');
    }
}
