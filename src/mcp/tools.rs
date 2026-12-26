//! Tool catalogue: descriptions, input schemas, and dispatch.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::commands::{bundle, map, symbol, verify};
use crate::error::{CtxError, Result};
use crate::index::Index;
use crate::output::Output;
use crate::workspace::Workspace;

pub const INSTRUCTIONS: &str = "Code index. One `symbol_refs` call answers \"who calls X\". \
Outline rows read `<line> <signature>`.";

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

/// Schemas are resent to the model on every turn, so they stay terse. Rarely
/// needed options (`max_tokens`, `hops`, ...) are accepted but not advertised.
pub fn list(read_only: bool) -> Vec<Value> {
    let string = json!({ "type": "string" });
    let strings = json!({ "type": "array", "items": { "type": "string" } });
    let boolean = json!({ "type": "boolean" });
    let mut tools = vec![
        tool(
            "map",
            "Outline of the repo's public signatures, key files first.",
            json!({ "lang": strings, "max_tokens": { "type": "integer" } }),
            &[],
        ),
        tool(
            "symbol_def",
            "Where a symbol is declared.",
            json!({ "name": string }),
            &["name"],
        ),
        tool(
            "symbol_refs",
            "All usages of a name, each with its enclosing function (callers). Skips comments and strings.",
            json!({ "name": string }),
            &["name"],
        ),
        tool(
            "symbol_slice",
            "Source of one symbol. `Class.method` works.",
            json!({ "file": string, "symbol": string }),
            &["file", "symbol"],
        ),
        tool(
            "bundle",
            "Source of `entry` files, or of the best matches for `query`, plus outlines of their imports. `include_dependents` adds the files importing them.",
            json!({ "entry": strings, "query": string, "include_dependents": boolean, "max_tokens": { "type": "integer" } }),
            &[],
        ),
        tool(
            WRITE_TOOL,
            "Apply a unified diff, run a check command, return only its errors. A failing patch stays applied unless `rollback_on_fail`.",
            json!({ "patch": string, "cmd": string, "rollback_on_fail": boolean, "timeout_secs": { "type": "integer" } }),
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
