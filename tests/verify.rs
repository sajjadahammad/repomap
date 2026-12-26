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
