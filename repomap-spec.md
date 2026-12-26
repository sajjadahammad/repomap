# `ctxctl`: Fast Codebase Context & Indexing CLI for Coding Agents

A detailed architectural plan and build roadmap for a single-binary **Rust CLI (`ctxctl`)** that pre-digests codebases into compact, token-budgeted, deterministic JSON for AI coding agents (e.g., Claude Code, Codex, Zed, or custom TypeScript/SQLite orchestrators).

## 1. Problem & Why Agents Need This

Coding agents waste most of their token budget and latency on:
1. Blind `grep` / `cat` loops reading entire files when they only need a function signature or type definition.
2. Pulling in irrelevant files (`node_modules`, build artifacts, unrelated tests) and blowing past context windows.
3. Parsing verbose compiler/test output (thousands of lines of ANSI noise) after applying a patch.

`ctxctl` replaces ad-hoc shell exploration with **sub-50ms, AST-aware, token-budgeted context commands** that output clean JSON over `stdout`.

## 2. System Architecture

```text
[AI Coding Agent / MCP Client / TS Orchestrator]
                      │
                      ▼  (execFile / stdio MCP)
              [ctxctl Rust Binary]
   ├── File Walker (`ignore` crate: respects .gitignore)
   ├── AST Parser (`tree-sitter`: TS/JS, Rust, Python, Go)
   ├── Local Cache (SQLite + content-hash invalidation)
   ├── Graph & Ranker (imports, references, git recency)
   └── Patch & Verify Wrapper (apply diff + run checks)
                      │
                      ▼  (strict JSON stdout)
    [Compact Token-Budgeted Context Pack / Failures Only]
```

### Strict CLI Contract

* **`stdout`:** Compact JSON only:
  ```json
  { "ok": true, "data": { ... }, "meta": { "duration_ms": 18, "est_tokens": 1420 } }
  ```
* **`stderr`:** Human-readable logs or progress info only.
* **Exit Codes:**
  * `0` — Success
  * `1` — Runtime error
  * `2` — Invalid arguments / path outside workspace
  * `3` — Symbol or file not found
  * `4` — Patch apply failed / verification checks failed

## 3. Core Subcommands & Capabilities

### 3.1 Repository Map (`ctxctl map`)
Generates a high-level structural skeleton of the repository so an agent understands the codebase in one call.
* **Flags:** `--root <path>`, `--max-tokens <n>`, `--lang <ts,rs,py>`, `--depth <n>`
* **Behavior:**
  * Uses `ignore` to walk the repo fast while skipping `.git`, `node_modules`, `target`, `dist`, and lockfiles.
  * Parses each file with `tree-sitter` to extract **only public/exported signatures** (functions, methods, classes, interfaces, structs, enums) without bodies.
  * Ranks files by import centrality + recent git commits when `--max-tokens` forces truncation.

### 3.2 Symbol Lookup & Call Graph (`ctxctl symbol`)
Targeted AST search instead of regex `grep`.
* `ctxctl symbol def <name>` — returns exact file path, line range, signature, and optional docstring.
* `ctxctl symbol refs <name>` — finds all AST-verified references/usages (filtering out comments and strings).
* `ctxctl symbol slice <file> --symbol <name> [--context-lines 5]` — extracts just the target function/struct body instead of the entire file.

### 3.3 Smart Context Bundler (`ctxctl bundle`)
Builds a token-budgeted context pack tailored to a specific task or entry file.
* **Flags:** `--entry <file>`, `--query "<task>"`, `--max-tokens <n>` (default `8000`)
* **Behavior:**
  * Starts with `--entry` (or top BM25/FTS5 matches for `--query`).
  * Expands 1–2 hops along the **import/dependency graph** (including local TypeScript/Rust imports).
  * Includes full code for primary files and **signature-only skeletons** for secondary dependencies.
  * Stops cleanly when approaching `--max-tokens` and reports excluded files in `meta.truncated`.

### 3.4 Incremental Indexer (`ctxctl index`)
Keeps a fast local SQLite index in `.ctxctl/index.sqlite`.
* Stores `file_path`, `sha256`, `mtime`, extracted `symbols`, `imports`, and an **FTS5 virtual table** for instant keyword search.
* Runs incrementally on every command: only re-parses files whose `mtime` or content hash changed.
* `ctxctl index status` / `ctxctl index rebuild` for diagnostics.

### 3.5 Patch & Verification Wrapper (`ctxctl verify`)
Closes the agent edit loop in a single deterministic command.
* `ctxctl verify --patch <diff_file_or_stdin> --cmd "<test_or_typecheck>"`
* **Behavior:**
  * Validates all patched paths stay inside the workspace root (prevents path traversal).
  * Applies unified diff atomically (rolls back on conflict).
  * Runs the verification command (e.g., `tsc --noEmit`, `cargo check`, `vitest`).
  * Strips ANSI codes and returns **only the structured error list** (`file`, `line`, `col`, `code`, `message`) so the agent doesn't choke on passing test logs.

## 4. Recommended Rust Crates

* **CLI & Serialization:** `clap` (v4 derive), `serde`, `serde_json`, `anyhow`, `thiserror`
* **File Walking & Parallelism:** `ignore` (from `ripgrep`), `rayon`
* **AST Parsing:** `tree-sitter`, `tree-sitter-typescript`, `tree-sitter-rust`, `tree-sitter-python`
* **Local Index & Search:** `rusqlite` (bundled with FTS5 enabled), `sha2`
* **Token Estimation:** `tiktoken-rs` (or a fast byte/char heuristic with optional exact mode)
* **MCP Server Mode:** `stdio` JSON-RPC wrapper so `ctxctl mcp` plugs directly into any coding agent

## 5. Safety & Workspace Guardrails

* **Root Sandboxing:** Resolve canonical paths and reject any `--file`, `--entry`, or patch target outside `--root`.
* **Secret Redaction:** Automatically skip `.env*`, private keys (`*.pem`, `*.key`), and common secret files during `map`, `bundle`, and `index`.
* **Output Size Caps:** Enforce hard `--max-tokens` and `--max-file-bytes` limits so binary/generated files never flood an LLM context window.

## 6. 4-Week Build Roadmap

### Week 1 — Skeleton & Repo Map
* [ ] Initialize Cargo project (`ctxctl`) with `clap`, `serde_json`, `ignore`, and `rayon`.
* [ ] Integrate `tree-sitter` for TypeScript/JavaScript and Rust.
* [ ] Ship `ctxctl map --max-tokens <n> --json` with signature-only extraction.

### Week 2 — SQLite Incremental Index & Symbol Queries
* [ ] Add `rusqlite` (FTS5) index in `.ctxctl/index.sqlite` with content-hash invalidation.
* [ ] Implement `ctxctl symbol def`, `refs`, and `slice`.
* [ ] Add `.env` / secret-file exclusion rules and canonical path sandboxing.

### Week 3 — Import Graph & Smart Bundler
* [ ] Extract import/export edges for TS/JS and Rust files.
* [ ] Implement `ctxctl bundle --entry <file> --query "<task>" --max-tokens <n>` with full-vs-skeleton fallback.
* [ ] Benchmark on a medium-sized repo (target: `<100ms` warm queries).

### Week 4 — Patch/Verify Loop & MCP Wrapper
* [ ] Implement `ctxctl verify` with atomic unified-diff apply and structured error parsers for `tsc`, `cargo`, and `eslint`.
* [ ] Add `ctxctl mcp` `stdio` server mode exposing `map`, `symbol`, `bundle`, and `verify` as agent tools.
* [ ] Document integration snippets for your headless TypeScript coding assistant.