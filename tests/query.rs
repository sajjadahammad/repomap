//! map, symbol, bundle, and index through the real binary.

mod common;

use common::{Repo, paths};

#[test]
fn map_lists_public_signatures_only() {
    let repo = Repo::typescript();
    let data = repo.ok(&["map", "--json"]);
    assert_eq!(data["total_files"], 5);
    assert_eq!(
        paths(&data)[0],
        "src/types.ts",
        "most imported file ranks first"
    );
    let text = data.to_string();
    assert!(text.contains("export async function loadUser(id: string): Promise<User>"));
    for hidden in [
        "secretBody",
        "function open",
        "topsecret",
        "vendored",
        "generated",
    ] {
        assert!(!text.contains(hidden), "{hidden} leaked: {text}");
    }
}

#[test]
fn map_filters_and_validates() {
    let repo = Repo::typescript();
    repo.write("top.py", "def hi(): pass\n");
    assert_eq!(paths(&repo.ok(&["map", "--lang", "py"])), ["top.py"]);
    assert_eq!(paths(&repo.ok(&["map", "--depth", "1"])), ["top.py"]);
    assert_eq!(repo.run(&["map", "--lang", "cobol"]).1, 2);
    assert_eq!(repo.run(&["map", "--max-tokens", "5"]).1, 2);
}

#[test]
fn results_respect_the_token_budget_and_are_deterministic() {
    let body: String = (0..40)
        .map(|i| format!("export function handler{i}(request: Request, n: number): void {{}}\n"))
        .collect();
    let files: Vec<(String, String)> = (0..60)
        .map(|i| (format!("src/mod{i}.ts"), body.clone()))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let repo = Repo::new(&files);
    let commands: [&[&str]; 4] = [
        &["map"],
        &["bundle", "--query", "handler request"],
        &["symbol", "def", "handler1"],
        &["symbol", "refs", "handler1"],
    ];
    for command in commands {
        for max in ["100", "150", "500", "2000"] {
            let args = [command, &["--max-tokens", max]].concat();
            let (a, code) = repo.run(&args);
            assert_eq!(code, 0, "{a}");
            let used = a["meta"]["est_tokens"].as_u64().unwrap();
            assert!(used <= max.parse().unwrap(), "{args:?} used {used}");
            assert!(
                a["meta"]["truncated"]["count"].as_u64().unwrap() > 0,
                "{args:?}"
            );
            assert_eq!(a["data"], repo.run(&args).0["data"]);
        }
    }
}

#[test]
fn symbol_def_reports_location_and_hints() {
    let repo = Repo::typescript();
    let data = repo.ok(&["symbol", "def", "loadUser"]);
    let def = &data["definitions"][0];
    assert_eq!(def["path"], "src/service.ts");
    assert_eq!(def["lines"], serde_json::json!([5, 8]));
    assert_eq!(def["doc"], "Fetch one user.");
    let (value, code) = repo.run(&["symbol", "def", "loadus"]);
    assert_eq!(code, 3);
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("loadUser")
    );
}

#[test]
fn symbol_refs_ignore_comments_and_strings_and_name_the_caller() {
    let repo = Repo::typescript();
    let data = repo.ok(&["symbol", "refs", "loadUser"]);
    assert_eq!(data["total"], 3);
    let main = data["files"]["src/main.ts"].as_array().unwrap();
    assert_eq!(
        (&main[0]["kind"], &main[0]["line"]),
        (&"import".into(), &1.into())
    );
    assert_eq!(main[1]["kind"], "call");
    assert_eq!(main[1]["in"], "main");
    assert_eq!(repo.run(&["symbol", "refs", "A.b"]).1, 2);
}

#[test]
fn symbol_slice_returns_just_the_symbol() {
    let repo = Repo::typescript();
    let args = ["symbol", "slice", "src/db.ts", "--symbol", "query"];
    let data = repo.ok(&args);
    let code = data["slices"][0]["code"].as_str().unwrap();
    assert!(code.starts_with("export function query") && code.ends_with('}'));
    assert_eq!(data["slices"][0]["lines"], serde_json::json!([2, 5]));
    let wide = repo.ok(&[&args[..], &["--context-lines", "50"]].concat());
    assert_eq!(wide["slices"][0]["lines"], serde_json::json!([1, 6]));
}

#[test]
fn bundle_mixes_full_code_and_skeletons() {
    let repo = Repo::typescript();
    let data = repo.ok(&["bundle", "--entry", "src/service.ts"]);
    let files = data["files"].as_array().unwrap();
    assert_eq!(
        paths(&data),
        ["src/service.ts", "src/types.ts", "src/db.ts"]
    );
    assert!(files[0]["code"].as_str().unwrap().contains("secretBody"));
    assert!(files[2]["code"].is_null());
    assert!(
        files[2]["outline"]
            .as_str()
            .unwrap()
            .contains("function query")
    );

    let data = repo.ok(&["bundle", "--query", "how do we load a user"]);
    assert_eq!(paths(&data)[0], "src/service.ts");
    assert!(!paths(&data).contains(&"src/unrelated.ts"));
}

#[test]
fn paths_are_sandboxed_and_secrets_blocked() {
    let repo = Repo::typescript();
    repo.write("prod.env", "TOKEN=1");
    repo.write(".git/config", "url = https://u:tok@h");
    let outside = tempfile::NamedTempFile::new().unwrap();
    let outside = outside.path().to_str().unwrap();
    for (entry, want) in [
        ("../../etc/passwd", "outside_workspace"),
        (outside, "outside_workspace"),
        (".env", "blocked_path"),
        ("prod.env", "blocked_path"),
        (".git/config", "blocked_path"),
        ("src/missing.ts", "not_found"),
    ] {
        let (value, code) = repo.run(&["bundle", "--entry", entry]);
        assert_eq!(value["error"]["code"], want);
        assert_eq!(code, if want == "not_found" { 3 } else { 2 });
    }
}

#[test]
fn index_updates_incrementally() {
    let repo = Repo::typescript();
    assert_eq!(repo.ok(&["index"])["synced"]["parsed"], 5);
    assert_eq!(repo.ok(&["index"])["synced"]["parsed"], 0);

    repo.write("src/db.ts", "export function renamedQuery() {}\n");
    std::fs::remove_file(repo.path().join("src/unrelated.ts")).unwrap();
    let status = repo.ok(&["index", "status"]);
    assert_eq!(
        status["pending"],
        serde_json::json!({ "changed": 1, "removed": 1 })
    );

    assert_eq!(repo.run(&["symbol", "def", "renamedQuery"]).1, 0);
    assert_eq!(repo.run(&["symbol", "def", "query"]).1, 3);
    assert_eq!(repo.run(&["symbol", "def", "paint"]).1, 3);
    assert_eq!(repo.ok(&["index", "rebuild"])["synced"]["parsed"], 4);
}

#[test]
fn corrupt_index_is_rebuilt() {
    let repo = Repo::typescript();
    repo.write(
        ".ctxctl/index.sqlite",
        &"this is not a database".repeat(100),
    );
    assert_eq!(repo.ok(&["map"])["total_files"], 5);
}

#[test]
fn concurrent_first_runs_agree() {
    // Several rounds, because the race to create the index is narrow.
    for _ in 0..10 {
        let repo = Repo::typescript();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| assert_eq!(repo.ok(&["map"])["total_files"], 5));
            }
        });
    }
}

#[test]
fn argument_errors_are_json_too() {
    let repo = Repo::typescript();
    let (value, code) = repo.run(&["map", "--nope"]);
    assert_eq!((code, &value["error"]["code"]), (2, &"invalid_args".into()));
    assert_eq!(repo.run(&["map", "--root", "/does/not/exist"]).1, 2);
}

#[test]
fn unusable_input_is_invalid_not_missing() {
    let repo = Repo::typescript();
    for (args, want) in [
        (&[][..], "missing subcommand"),
        (&["symbol"], "missing subcommand"),
        (&["bundle"], "entry file or a query"),
        (&["bundle", "--query", ""], "no searchable words"),
        (
            &["bundle", "--entry", "src/db.ts", "--query", "?!"],
            "no searchable words",
        ),
    ] {
        let (value, code) = repo.run(args);
        let message = value["error"]["message"].as_str().unwrap();
        assert!(code == 2 && message.contains(want), "{args:?}: {value}");
    }
}

#[test]
fn index_size_includes_the_write_ahead_log() {
    let data = Repo::typescript().ok(&["index"]);
    assert!(data["bytes"].as_u64().unwrap() > 4096, "{data}");
}

#[test]
fn bundle_lists_dependents_on_request() {
    let repo = Repo::typescript();
    // Exports nothing, and forms an import cycle with db.ts.
    repo.write(
        "src/types.test.ts",
        "import './types';\ntest('x', () => {});\n",
    );
    repo.write(
        "src/types.ts",
        "import './db';\nexport interface User { id: string }\n",
    );
    let roles = |args: &[&str]| -> Vec<(String, String)> {
        let data = repo.ok(&[&["bundle", "--entry", "src/types.ts"], args].concat());
        let files = data["files"].as_array().unwrap();
        let text = |f: &serde_json::Value, k: &str| f[k].as_str().unwrap().to_string();
        files
            .iter()
            .map(|f| (text(f, "path"), text(f, "role")))
            .collect()
    };
    let pair = |p: &str, r: &str| (p.to_string(), r.to_string());
    assert_eq!(
        roles(&[]),
        [
            pair("src/types.ts", "entry"),
            pair("src/db.ts", "dependency")
        ]
    );
    let mut with = roles(&["--include-dependents"]);
    assert_eq!(with.remove(0), pair("src/types.ts", "entry"));
    with.sort();
    assert_eq!(
        with,
        [
            pair("src/db.ts", "dependent"),
            pair("src/service.ts", "dependent"),
            pair("src/types.test.ts", "dependent"),
        ]
    );
}

#[test]
fn symbols_can_be_qualified_by_module() {
    let repo = Repo::new(&[
        ("src/conf.rs", "pub fn go() {}\n"),
        ("src/other.rs", "pub fn go() {}\n"),
    ]);
    let data = repo.ok(&["symbol", "def", "conf::go"]);
    assert_eq!(data["definitions"].as_array().unwrap().len(), 1);
    assert_eq!(data["definitions"][0]["path"], "src/conf.rs");
    repo.ok(&[
        "symbol",
        "slice",
        "src/conf.rs",
        "--symbol",
        "crate::conf::go",
    ]);
    assert_eq!(repo.run(&["symbol", "def", "nope::go"]).1, 3);
    assert_eq!(
        repo.run(&["symbol", "slice", "src/conf.rs", "--symbol", "other::go"])
            .1,
        3
    );
}

/// Overwrite everything after the header page.
fn damage(repo: &Repo) {
    let db = repo.path().join(".ctxctl/index.sqlite");
    let mut bytes = std::fs::read(&db).unwrap();
    assert!(bytes.len() > 8192, "nothing to damage");
    bytes[4096..].fill(0xA5);
    std::fs::write(db, bytes).unwrap();
}

#[test]
fn partly_damaged_index_recovers() {
    let commands: [&[&str]; 4] = [
        &["map"],
        &["index", "rebuild"],
        &["symbol", "refs", "loadUser"],
        &["bundle", "--query", "load user"],
    ];
    for command in commands {
        let repo = Repo::typescript();
        repo.ok(&["index"]);
        damage(&repo);
        repo.ok(command);
        assert_eq!(repo.ok(&["index"])["files"], 5, "{command:?}");
    }
}

#[cfg(unix)]
#[test]
fn read_only_index_falls_back_to_memory() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::typescript();
    repo.ok(&["index"]);
    let state = repo.path().join(".ctxctl");
    let chmod = |dir: u32, file: u32| {
        let set = |p: &std::path::Path, mode| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set(&state, 0o755);
        for entry in std::fs::read_dir(&state).unwrap() {
            set(&entry.unwrap().path(), file);
        }
        set(&state, dir);
    };
    chmod(0o555, 0o444);
    let fresh = repo.run(&["map"]);
    repo.write("src/new.ts", "export function added() {}\n");
    let stale = repo.run(&["symbol", "def", "added"]);
    chmod(0o755, 0o644); // so the temporary directory can be removed
    assert_eq!(fresh.1, 0, "{}", fresh.0);
    assert_eq!(stale.1, 0, "{}", stale.0);
}

#[test]
fn refs_name_the_innermost_function() {
    let repo = Repo::new(&[
        (
            "src/a.ts",
            "function hit() {}\nexport const hc = () => {\n  wrap(function inner() { [1].map(() => hit()) })\n  const local = () => hit()\n  hit()\n}\nclass A { run = () => { hit() } }\n",
        ),
        ("b.py", "def outer():\n    def nested():\n        hit()\n"),
    ]);
    let data = repo.ok(&["symbol", "refs", "hit"]);
    let refs = data["files"]["src/a.ts"].as_array().unwrap();
    let callers: Vec<_> = refs
        .iter()
        .map(|r| r["in"].as_str().unwrap_or("-"))
        .collect();
    assert_eq!(callers, ["-", "hc > inner", "hc > local", "hc", "A.run"]);
    assert_eq!(data["files"]["b.py"][0]["in"], "outer > nested");
}
