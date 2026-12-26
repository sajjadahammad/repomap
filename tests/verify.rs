//! Patch and check loop through the real binary.
#![cfg(unix)]

mod common;

use common::Repo;

const EDIT: &str = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n";

fn repo() -> Repo {
    Repo::new(&[("a.txt", "one\ntwo\n"), ("b.txt", "bee\n")])
}

#[test]
fn applies_and_passes() {
    let repo = repo();
    let args = ["verify", "--patch", "-", "--cmd", "grep -q TWO a.txt"];
    let (value, code) = repo.run_with(&args, EDIT);
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["data"]["checks"]["passed"], true);
    assert_eq!(repo.read("a.txt"), "one\nTWO\n");
}

#[test]
fn failing_checks_report_structured_errors() {
    let repo = repo();
    let cmd = "echo noise; echo 'src/a.ts(3,5): error TS2322: Bad type.'; exit 2";
    let (value, code) = repo.run_with(&["verify", "--patch", "-", "--cmd", cmd], EDIT);
    assert_eq!(code, 4);
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "checks_failed");
    assert_eq!(
        value["data"]["checks"]["errors"],
        serde_json::json!([{ "file": "src/a.ts", "line": 3, "col": 5, "code": "TS2322", "message": "Bad type." }])
    );
    assert!(!value.to_string().contains("noise"));
    assert_eq!(repo.read("a.txt"), "one\nTWO\n", "patch is kept by default");
}

#[test]
fn rollback_on_fail_restores_everything() {
    let repo = repo();
    let diff = format!(
        "{EDIT}--- /dev/null\n+++ b/new/deep/c.txt\n@@ -0,0 +1 @@\n+see\n--- a/b.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-bee\n"
    );
    let check = "test -f new/deep/c.txt && test ! -e b.txt && echo unparseable && exit 1";
    let args = [
        "verify",
        "--patch",
        "-",
        "--rollback-on-fail",
        "--cmd",
        check,
    ];
    let (value, code) = repo.run_with(&args, &diff);
    assert_eq!(code, 4);
    assert_eq!(value["data"]["rolled_back"], true);
    assert_eq!(value["data"]["checks"]["output_tail"], "unparseable");
    assert_eq!(repo.read("a.txt"), "one\ntwo\n");
    assert_eq!(repo.read("b.txt"), "bee\n");
    assert!(!repo.exists("new"));
}

#[test]
fn conflicts_change_nothing_and_skip_the_command() {
    let repo = repo();
    let diff = format!("{EDIT}--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-nope\n+x\n");
    let (value, code) = repo.run_with(&["verify", "--patch", "-", "--cmd", "touch ran"], &diff);
    assert_eq!((code, &value["error"]["code"]), (4, &"patch_failed".into()));
    assert_eq!(repo.read("a.txt"), "one\ntwo\n");
    assert!(!repo.exists("ran"));
}

#[test]
fn rejects_targets_outside_the_workspace() {
    let repo = repo();
    for target in ["../evil.txt", "/tmp/evil.txt", ".git/hooks/pre-commit"] {
        let diff = format!("--- /dev/null\n+++ {target}\n@@ -0,0 +1 @@\n+x\n");
        let (value, code) = repo.run_with(&["verify", "--patch", "-"], &diff);
        assert_eq!(code, 2, "{target}: {value}");
    }
}

#[test]
fn times_out() {
    let repo = repo();
    let (value, code) = repo.run(&["verify", "--cmd", "sleep 30", "--timeout-secs", "1"]);
    assert_eq!(code, 4);
    assert_eq!(value["data"]["checks"]["timed_out"], true);
}

#[test]
fn empty_command_is_rejected_before_patching() {
    let repo = repo();
    for cmd in ["", "  "] {
        let (value, code) = repo.run_with(&["verify", "--patch", "-", "--cmd", cmd], EDIT);
        assert_eq!((code, &value["error"]["code"]), (2, &"invalid_args".into()));
    }
    assert_eq!(repo.read("a.txt"), "one\ntwo\n");
    let (value, _) = repo.run(&["verify"]);
    assert_eq!(
        value["error"]["message"],
        "provide a patch, a command, or both"
    );
}

#[test]
fn case_only_rename_works_and_rolls_back() {
    let repo = Repo::new(&[("src/user.ts", "one\n")]);
    let diff = "diff --git a/src/user.ts b/src/User.ts\nsimilarity index 50%\nrename from src/user.ts\nrename to src/User.ts\n--- a/src/user.ts\n+++ b/src/User.ts\n@@ -1 +1 @@\n-one\n+two\n";
    let names = || -> Vec<String> {
        let dir = std::fs::read_dir(repo.path().join("src")).unwrap();
        dir.map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let args = [
        "verify",
        "--patch",
        "-",
        "--rollback-on-fail",
        "--cmd",
        "false",
    ];
    let (value, code) = repo.run_with(&args, diff);
    assert_eq!(
        (code, &value["data"]["rolled_back"]),
        (4, &true.into()),
        "{value}"
    );
    assert_eq!(
        (names(), repo.read("src/user.ts")),
        (vec!["user.ts".into()], "one\n".into())
    );

    let (value, code) = repo.run_with(&["verify", "--patch", "-"], diff);
    assert_eq!(code, 0, "{value}");
    assert_eq!(
        (names(), repo.read("src/User.ts")),
        (vec!["User.ts".into()], "two\n".into())
    );
}

#[test]
fn unlocated_errors_come_with_the_log_tail() {
    let cmd = "echo 'real cause: missing DB_URL'; echo 'error: it broke'; exit 1";
    let (value, _) = repo().run(&["verify", "--cmd", cmd]);
    let checks = &value["data"]["checks"];
    assert_eq!(checks["errors"][0]["message"], "it broke");
    assert!(
        checks["output_tail"]
            .as_str()
            .unwrap()
            .contains("missing DB_URL")
    );
}

#[test]
fn termination_stops_the_check_and_rolls_back() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let repo = repo();
    let cmd = "echo $$ > pid; touch started; sleep 60; touch finished";
    let mut child = Command::new(env!("CARGO_BIN_EXE_ctxctl"))
        .args(["verify", "--patch", "-", "--rollback-on-fail", "--cmd", cmd])
        .current_dir(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(EDIT.as_bytes())
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !repo.exists("started") {
        assert!(std::time::Instant::now() < deadline, "check never started");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(repo.read("a.txt"), "one\nTWO\n");
    let signal = |sig: &str, pid: &str| {
        let status = Command::new("kill")
            .args([sig, pid])
            .stderr(Stdio::null())
            .status();
        status.unwrap().success()
    };
    assert!(signal("-TERM", &child.id().to_string()));
    let out = child.wait_with_output().unwrap();
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(4), "{value}");
    assert_eq!(value["data"]["rolled_back"], true);
    assert!(
        value["error"]["message"]
            .as_str()
            .unwrap()
            .contains("interrupted")
    );
    assert_eq!(repo.read("a.txt"), "one\ntwo\n");
    assert!(
        !signal("-0", repo.read("pid").trim()),
        "check still running"
    );
}
