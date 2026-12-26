//! MCP server conversation over stdio.

mod common;

use common::Repo;
use serde_json::{Value, json};

fn talk(repo: &Repo, args: &[&str], messages: &[Value]) -> Vec<Value> {
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    let (out, code) = repo.raw(&[&["mcp"], args].concat(), &input);
    assert_eq!(code, 0);
    out.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn call(id: u32, name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } })
}

#[test]
fn handshake_list_and_call() {
    let repo = Repo::typescript();
    let replies = talk(
        &repo,
        &[],
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                    "params": { "protocolVersion": "2025-06-18" } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            call(3, "map", json!({})),
            call(4, "symbol_refs", json!({ "name": "loadUser" })),
            call(
                5,
                "symbol_slice",
                json!({ "file": "src/db.ts", "symbol": "query" }),
            ),
            call(6, "bundle", json!({ "query": "load user" })),
            call(7, "symbol_def", json!({ "name": "query", "typo": 1 })),
            call(8, "verify", json!({ "cmd": "true" })),
            json!({ "jsonrpc": "2.0", "id": 9, "method": "nope" }),
        ],
    );
    assert_eq!(replies.len(), 9, "the notification gets no reply");
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 6);
    for (reply, is_error) in replies[2..8]
        .iter()
        .zip([false, false, false, false, true, false])
    {
        assert_eq!(reply["result"]["isError"], is_error, "{reply}");
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let envelope: Value = serde_json::from_str(text).unwrap();
        assert_eq!(envelope["ok"], !is_error);
    }
    assert_eq!(replies[8]["error"]["code"], -32601);
}

#[test]
fn read_only_mode_hides_verify() {
    let repo = Repo::typescript();
    let replies = talk(
        &repo,
        &["--read-only"],
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            call(2, "verify", json!({ "cmd": "touch ran" })),
        ],
    );
    assert_eq!(replies[0]["result"]["tools"].as_array().unwrap().len(), 5);
    assert_eq!(replies[1]["error"]["code"], -32602);
    assert!(!repo.exists("ran"));
}

#[test]
fn verify_rejects_misspelled_arguments_before_patching() {
    let repo = Repo::typescript();
    let patch =
        "--- a/src/types.ts\n+++ b/src/types.ts\n@@ -2 +2 @@\n-  id: string;\n+  id: number;\n";
    let before = repo.read("src/types.ts");
    let bad = json!({ "patch": patch, "cmd": "false", "rollback_on_failure": true });
    let good = json!({ "patch": patch });
    let replies = talk(&repo, &[], &[call(1, "verify", bad)]);
    assert_eq!(replies[0]["result"]["isError"], true);
    assert!(replies[0].to_string().contains("rollback_on_failure"));
    assert_eq!(repo.read("src/types.ts"), before);
    let replies = talk(&repo, &[], &[call(2, "verify", good)]);
    assert_eq!(replies[0]["result"]["isError"], false);
    assert!(repo.read("src/types.ts").contains("number"));
}
