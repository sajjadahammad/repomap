//! Model Context Protocol server: newline-delimited JSON-RPC 2.0 over stdio.

mod render;
mod tools;

use std::io::BufRead;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use clap::Args;
use serde_json::{Value, json};

use crate::error::{CtxError, Result};
use crate::output::{envelope, print_line};
use crate::verify::signals;
use crate::workspace::Workspace;

/// Newest first; the first is offered when the client asks for an unknown one.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const PARSE_ERROR: i64 = -32700;

#[derive(Debug, Args)]
pub struct McpArgs {
    /// Do not offer the `verify` tool, which edits files and runs commands
    #[arg(long)]
    pub read_only: bool,
}

/// Serve requests until stdin closes.
pub fn serve(ws: &Workspace, args: &McpArgs) -> Result<()> {
    eprintln!("ctxctl: MCP server ready for {}", ws.root().display());
    for line in std::io::stdin().lock().split(b'\n') {
        let line = line.map_err(|e| CtxError::io("cannot read from stdin", e))?;
        if line.trim_ascii().is_empty() {
            continue;
        }
        let response = match serde_json::from_slice::<Value>(&line) {
            Ok(message) => handle(ws, args, &message),
            Err(e) => Some(error(Value::Null, PARSE_ERROR, &e.to_string())),
        };
        if let Some(response) = response {
            print_line(&response);
        }
        // `verify` held a signal back to clean up; honour it now.
        if signals::received() {
            break;
        }
    }
    Ok(())
}

/// Returns `None` for notifications and responses, which get no reply.
fn handle(ws: &Workspace, args: &McpArgs, message: &Value) -> Option<Value> {
    let Some(method) = message["method"].as_str() else {
        let is_response = message.get("result").is_some() || message.get("error").is_some();
        let id = message.get("id").cloned().unwrap_or_default();
        return (!is_response).then(|| error(id, INVALID_REQUEST, "missing method"));
    };
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOL_VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&PROTOCOL_VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "ctxctl", "version": env!("CARGO_PKG_VERSION") },
                "instructions": tools::INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools::list(args.read_only) }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !tools::exists(name, args.read_only) {
                return Some(error(id, INVALID_PARAMS, &format!("unknown tool: {name}")));
            }
            call(ws, name, params.get("arguments").cloned())
        }
        _ => {
            return Some(error(
                id,
                METHOD_NOT_FOUND,
                &format!("unknown method: {method}"),
            ));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

fn call(ws: &Workspace, name: &str, arguments: Option<Value>) -> Value {
    let started = Instant::now();
    let arguments = arguments
        .filter(|a| !a.is_null())
        .unwrap_or_else(|| json!({}));
    // One bad request must not take the server down.
    let outcome = catch_unwind(AssertUnwindSafe(|| tools::call(ws, name, arguments)));
    if let Ok(Ok(output)) = &outcome
        && output.failure.is_none()
        && let Some(text) = render::render(name, output)
    {
        return json!({ "content": [{ "type": "text", "text": text }], "isError": false });
    }
    let (value, code) = match outcome {
        Ok(result) => envelope(result, started),
        Err(_) => (
            json!({ "ok": false, "error": { "code": "internal", "message": "internal error" } }),
            1,
        ),
    };
    json!({
        "content": [{ "type": "text", "text": value.to_string() }],
        "isError": code != 0,
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
