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
        // Queries answer in plain text, failures and `verify` in JSON.
        if is_error {
            let envelope: Value = serde_json::from_str(text).unwrap();
            assert_eq!(envelope["ok"], false);
        } else {
            assert!(!text.is_empty());
        }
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

#[test]
fn queries_answer_in_plain_text() {
    let repo = Repo::typescript();
    repo.write("src/a.test.ts", "loadUser('1');\nloadUser('2');\n");
    let replies = talk(
        &repo,
        &[],
        &[
            call(1, "symbol_refs", json!({ "name": "loadUser" })),
            call(
                2,
                "symbol_slice",
                json!({ "file": "src/db.ts", "symbol": "query" }),
            ),
            call(3, "symbol_def", json!({ "name": "loadUser" })),
            call(
                4,
                "bundle",
                json!({ "entry": ["src/service.ts"], "max_tokens": 100 }),
            ),
        ],
    );
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        text(0),
        "src/main.ts\n  1 import: import { loadUser } from './service';\n  4 call in main: await loadUser('loadUser');\nsrc/service.ts\n  5 definition: export async function loadUser(id: string): Promise<User> {\ntests (reference counts): src/a.test.ts (2)\n"
    );
    assert!(
        text(1).starts_with("src/db.ts:2-5\nexport function query(id: string): User {\n  const")
    );
    assert!(text(2).starts_with("src/service.ts:5-8 export async function loadUser"));
    assert!(text(3).contains("omitted: "), "{}", text(3));
}

/// Every tool schema is paid for on every turn of a conversation.
#[test]
fn tool_list_stays_small() {
    let repo = Repo::typescript();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let size = talk(&repo, &[], &[list])[0].to_string().len();
    assert!(size < 2600, "{size} bytes");
}
