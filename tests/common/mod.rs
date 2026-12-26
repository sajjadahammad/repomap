//! Shared harness: a throwaway workspace driven through the real binary.
#![allow(dead_code)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

pub struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let repo = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for (path, text) in files {
            repo.write(path, text);
        }
        repo
    }

    /// Small TypeScript app: main -> service -> (db, types).
    pub fn typescript() -> Self {
        Self::new(&[
            (
                "src/main.ts",
                "import { loadUser } from './service';\n// loadUser in a comment\nexport async function main() {\n  await loadUser('loadUser');\n}\n",
            ),
            (
                "src/service.ts",
                "import { query } from './db';\nimport type { User } from './types';\n\n/** Fetch one user. */\nexport async function loadUser(id: string): Promise<User> {\n  const secretBody = 1;\n  return query(id);\n}\n",
            ),
            (
                "src/db.ts",
                "import type { User } from './types';\nexport function query(id: string): User {\n  const connection = open();\n  return connection.get(id);\n}\nfunction open(): any {}\n",
            ),
            (
                "src/types.ts",
                "export interface User {\n  id: string;\n}\n",
            ),
            (
                "src/unrelated.ts",
                "export function paint(color: string) {}\n",
            ),
            (".env", "API_KEY=topsecret\n"),
            ("node_modules/x/index.ts", "export function vendored() {}\n"),
            (".gitignore", "generated/\n"),
            ("generated/g.ts", "export function generated() {}\n"),
        ])
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn write(&self, path: &str, text: &str) {
        let target = self.path().join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path().join(path)).unwrap()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.path().join(path).exists()
    }

    /// Run and return (stdout JSON, exit code).
    pub fn run(&self, args: &[&str]) -> (Value, i32) {
        self.run_with(args, "")
    }

    pub fn run_with(&self, args: &[&str], stdin: &str) -> (Value, i32) {
        let (out, code) = self.raw(args, stdin);
        let value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out:?}"));
        (value, code)
    }

    pub fn raw(&self, args: &[&str], stdin: &str) -> (String, i32) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_ctxctl"))
            .args(args)
            .current_dir(self.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // The child may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        let out = child.wait_with_output().unwrap();
        (
            String::from_utf8(out.stdout).unwrap(),
            out.status.code().unwrap(),
        )
    }

    /// Run a command that must succeed and return its `data`.
    pub fn ok(&self, args: &[&str]) -> Value {
        let (value, code) = self.run(args);
        assert_eq!(code, 0, "{value}");
        assert_eq!(value["ok"], true);
        value["data"].clone()
    }
}

/// `path` of every entry in `data.files`.
pub fn paths(data: &Value) -> Vec<&str> {
    let files = data["files"].as_array().unwrap();
    files.iter().map(|f| f["path"].as_str().unwrap()).collect()
}
