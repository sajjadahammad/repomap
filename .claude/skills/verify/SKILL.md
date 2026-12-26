---
name: verify
description: Drive the real ctxctl binary to confirm a change works
---
Build: `cargo build --release` -> `target/release/ctxctl`. Work in a temp dir, not
this repo: every query creates `.ctxctl/`, and `verify` edits files.

Flows worth driving:
- Reads: `map`, `bundle --entry`, `symbol refs|def|slice` on a small TS project with a
  `tsconfig.json` `@/*` alias.
- `verify` with real tools: `npm i -D typescript eslint vitest @types/node`, then
  `verify --patch p.diff --rollback-on-fail --cmd 'npx tsc --noEmit; npx eslint .; npx vitest run'`.
  Check the errors' file/line/col and that the source is restored.
- MCP: keep one `ctxctl mcp` process open, patch a file through `verify`, then
  `symbol_def` the new name to prove the index refreshed.
- Probes: `.env` as a target, malformed JSON, tiny `--max-tokens`, misspelled MCP arguments.

Gotcha: in zsh use `${pipestatus[1]}` for the exit code when piping output.
