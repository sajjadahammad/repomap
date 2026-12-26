# ctxctl

Fast, token-budgeted codebase context for coding agents. A single Rust binary
that answers "what is in this repo?", "where is this symbol?", and "did my patch
compile?" with compact JSON instead of `grep`/`cat` loops.

Languages: TypeScript, TSX, JavaScript, Rust, Python, Go.

## Quick start

### 1. Install

You need [Rust](https://rustup.rs) 1.90 or newer and a C compiler.

```sh
git clone https://github.com/sajjadahammad/repomap.git
cd repomap
cargo install --path .
ctxctl --version
```

If the last command is not found, add `~/.cargo/bin` to your `PATH`. To update,
run `git pull` and `cargo install --path .` again.

### 2. Connect it to Claude Code

Run this in the project you want to work on, not in this one:

```sh
cd ~/path/to/your-project
claude mcp add ctxctl -- ctxctl mcp --root "$PWD"
```

Start a new Claude Code session there, type `/mcp` to check the connection, and
ask as usual:

- "Use ctxctl to give me an overview of this repo"
- "Use ctxctl to find everything that calls `loadUser`"
- "What could break if I change `src/db.ts`?"

The `verify` tool edits files and runs commands. To leave it out, add
`--read-only` to the end of the `claude mcp add` command. For other MCP clients
and TypeScript, see [docs/integration.md](docs/integration.md).

### 3. Or use it in the terminal

| You want to | Command |
| --- | --- |
| See an overview of the code | `ctxctl map` |
| Find where something is defined | `ctxctl symbol def loadUser` |
| Find where it is used | `ctxctl symbol refs loadUser` |
| Read just one function | `ctxctl symbol slice src/user.ts --symbol loadUser` |
| Gather code for a task | `ctxctl bundle --query "fix login timeout"` |
| See what a change could break | `ctxctl bundle --entry src/db.ts --include-dependents` |
| Run a check and see only the errors | `ctxctl verify --cmd "npx tsc --noEmit"` |

Output is JSON because it is meant for agents; pipe it through
`python3 -m json.tool` to read it yourself. Run commands from the project's top
folder: `ctxctl` only sees the folder it runs in. The first run creates a
`.ctxctl/` folder, which git ignores and you can delete at any time.

## Command reference

| Command | Purpose |
| --- | --- |
| `ctxctl map [--max-tokens N] [--lang ts,rs] [--depth N]` | Public signatures, most important files first |
| `ctxctl symbol def <name>` | Path, line range, signature, docs |
| `ctxctl symbol refs <name>` | Usages with their enclosing function; no comments or strings |
| `ctxctl symbol slice <file> --symbol <name> [--context-lines N]` | Source of one symbol |
| `ctxctl bundle --entry <file> --query "<task>" [--max-tokens N] [--hops N] [--include-dependents]` | Full primary files plus skeletons of their imports, and optionally of the files that import them |
| `ctxctl index [status\|rebuild]` | Update, inspect, or rebuild the index |
| `ctxctl verify --patch <file\|-> --cmd "<check>" [--rollback-on-fail]` | Apply a diff atomically, run a check, return only errors |
| `ctxctl mcp [--read-only]` | Serve all of the above as MCP tools |

Global flags: `--root <path>` (default `.`) and `--max-file-bytes <n>` (default 1 MiB).

## Output contract

stdout carries one JSON object, stderr carries logs:

```json
{ "ok": true, "data": {}, "meta": { "duration_ms": 18, "est_tokens": 1420 } }
{ "ok": false, "error": { "code": "not_found", "message": "..." }, "meta": { "duration_ms": 3 } }
```

`meta.truncated` (`{ count, items }`) lists what a limit left out. `outline`
strings hold one `<line> <signature>` per row, indented by nesting.

| Exit code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Runtime error |
| 2 | Invalid arguments, or a path outside the workspace or blocked |
| 3 | Symbol or file not found |
| 4 | Patch did not apply, or checks failed |

## Architecture

```text
src/
├── main.rs, lib.rs     entry point and module map
├── cli.rs              clap definitions and dispatch
├── mcp/                JSON-RPC server and tool schemas
├── commands/           one module per subcommand, shared by cli and mcp
├── index/              SQLite + FTS5: schema, incremental sync, queries
├── graph/              import resolution, PageRank, git recency
├── lang/               tree-sitter extraction, one module per language
├── verify/             diff parser, atomic apply, runner, error parsers
├── workspace/          root sandbox, file walker, secret rules
├── error.rs            errors and exit codes
├── output.rs           JSON envelope
└── tokens.rs           token estimate and budget
tests/                  end-to-end tests against the real binary
```

Every query first syncs `.ctxctl/index.sqlite`: files whose size or mtime moved
are re-hashed, and only those with new content are re-parsed. The directory
ignores itself in git and is safe to delete.

## Behaviour worth knowing

- **Token counts are estimates** from a fast heuristic, not a real tokenizer.
  `--max-tokens` is a hard ceiling on that estimate of `data` plus `truncated`.
- **`symbol refs` matches by name.** There is no type inference, so `a.load()`
  and `b.load()` are both references to `load`.
- **Import resolution is lexical.** It covers relative paths, `tsconfig` `paths`
  and `baseUrl` (not `extends`), npm workspaces, Cargo crates and modules, Python
  packages, and Go modules.
- **`pub(crate)` counts as public**, since the reader is working in the repo.
- **`verify --cmd` runs a shell command with your privileges.** The sandbox
  covers patch targets, not the command. `mcp --read-only` removes the tool.
- **Each root has its own index.** `--root src` creates `src/.ctxctl/`; a note on
  stderr says so when a parent directory is already indexed.
- **A patch stays applied when checks fail** unless `--rollback-on-fail` is set.
  Ctrl-C and SIGTERM stop the check and honour that flag too. Rollback restores
  patched files only, not side effects of the command.
- **Secret files are skipped by name** (`.env*`, `*.env`, `*.pem`, `*.key`,
  `*.tfvars`, `.git-credentials`, ...), and nothing inside `.git` can be read or
  patched. Secrets hard-coded in source files are not detected.

## Development

```sh
cargo test
cargo clippy --all-targets
```

CI runs both on Linux and macOS, plus `cargo fmt --check` and a build on the
minimum supported Rust version.

After changing the schema or symbol extraction, bump `VERSION` in
`src/index/schema.rs` so existing indexes are rebuilt.
