//! Tool catalogue: descriptions, input schemas, and dispatch.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::commands::{bundle, map, symbol, verify};
use crate::error::{CtxError, Result};
use crate::index::Index;
use crate::output::Output;
use crate::workspace::Workspace;

pub const INSTRUCTIONS: &str = "Token-budgeted code context. Start with `map` for an overview or \
`bundle` for a task, then `symbol_def`, `symbol_refs`, and `symbol_slice` for details instead of \
reading whole files. Outline rows read `<line> <signature>`.";

const WRITE_TOOL: &str = "verify";

pub fn exists(name: &str, read_only: bool) -> bool {
    list(read_only).iter().any(|t| t["name"] == name)
}

pub fn call(ws: &Workspace, name: &str, mut args: Value) -> Result<Output> {
    match name {
        "map" => query(ws, args, map::run),
        "symbol_def" => query(ws, args, symbol::def),
        "symbol_refs" => query(ws, args, symbol::refs),
        "symbol_slice" => query(ws, args, symbol::slice),
        "bundle" => query(ws, args, bundle::run),
        "verify" => {
            // Taken out by hand: serde cannot reject unknown fields, such as a
            // misspelled `rollback_on_fail`, through a flattened struct.
            let patch = args.as_object_mut().and_then(|a| a.remove("patch"));
            let patch: Option<String> = parse(patch.unwrap_or_default())?;
            verify::run(ws, patch.as_deref(), &parse(args)?)
        }
        _ => Err(CtxError::InvalidArgs(format!("unknown tool: {name}"))),
    }
}

fn query<T: DeserializeOwned>(
    ws: &Workspace,
    args: Value,
    run: impl Fn(&Workspace, &T) -> Result<Output>,
) -> Result<Output> {
    let args = parse(args)?;
    Index::with_recovery(ws, || run(ws, &args))
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| CtxError::InvalidArgs(e.to_string()))
}

pub fn list(read_only: bool) -> Vec<Value> {
    let string = |d: &str| json!({ "type": "string", "description": d });
    let integer =
        |d: &str, min: u64| json!({ "type": "integer", "minimum": min, "description": d });
    let strings =
        |d: &str| json!({ "type": "array", "items": { "type": "string" }, "description": d });
    let max_tokens = |default: usize| {
        integer(
            &format!("Hard ceiling on the result size (default {default})"),
            100,
        )
    };
    let name = string("Symbol name, e.g. `loadUser`");

    let mut tools = vec![
        tool(
            "map",
            "Overview of the repository: public signatures per file, most important files first.",
            json!({
                "max_tokens": max_tokens(8000),
                "lang": strings("Only these languages: ts, js, rs, py, go"),
                "depth": integer("Only files at most this many path components deep", 1),
            }),
            &[],
        ),
        tool(
            "symbol_def",
            "Find where a symbol is declared: path, line range, signature, and docs.",
            json!({
                "name": string("Symbol name, optionally qualified, e.g. `User.load`"),
                "max_tokens": max_tokens(8000),
            }),
            &["name"],
        ),
        tool(
            "symbol_refs",
            "Find usages of a name with the enclosing function (callers). Ignores comments and strings. Matches by name, not by type.",
            json!({ "name": name, "max_tokens": max_tokens(8000) }),
            &["name"],
        ),
        tool(
            "symbol_slice",
            "Read the source of one symbol instead of the whole file.",
            json!({
                "file": string("Path relative to the workspace root"),
                "symbol": string("Symbol name, optionally qualified, e.g. `User.load`"),
                "context_lines": integer("Extra lines above and below", 0),
                "max_tokens": max_tokens(8000),
            }),
            &["file", "symbol"],
        ),
        tool(
            "bundle",
            "Context pack for a task: full source of the entry files and best query matches, plus signature skeletons of what they import. Provide `entry`, `query`, or both.",
            json!({
                "entry": strings("Files to start from"),
                "query": string("Task description or keywords"),
                "max_tokens": max_tokens(8000),
                "hops": integer("Import hops to follow (default 2)", 0),
                "include_dependents": { "type": "boolean", "description": "Also list files that import the primary files. Use before editing to see what could break" },
            }),
            &[],
        ),
        tool(
            WRITE_TOOL,
            "Apply a unified diff atomically, then run a check command and return only structured errors. The patch stays applied when checks fail unless rollback_on_fail is set.",
            json!({
                "patch": string("Unified diff text"),
                "cmd": string("Shell command, e.g. `tsc --noEmit`"),
                "rollback_on_fail": { "type": "boolean", "description": "Undo the patch if the command fails" },
                "timeout_secs": integer("Kill the command after this long (default 300)", 1),
                "max_tokens": max_tokens(4000),
            }),
            &[],
        ),
    ];
    if read_only {
        tools.retain(|t| t["name"] != WRITE_TOOL);
    }
    tools
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let read_only = name != WRITE_TOOL;
    json!({
        "name": name,
        "description": description,
        "inputSchema": { "type": "object", "properties": properties, "required": required },
        "annotations": { "readOnlyHint": read_only, "destructiveHint": !read_only },
    })
}
