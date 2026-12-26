# Integration

## Claude Code

```sh
claude mcp add ctxctl -- ctxctl mcp --root /path/to/repo
```

Or in a project's `.mcp.json`:

```json
{
  "mcpServers": {
    "ctxctl": { "command": "ctxctl", "args": ["mcp", "--root", "."] }
  }
}
```

Tools: `map`, `symbol_def`, `symbol_refs`, `symbol_slice`, `bundle`, `verify`.
Queries answer in compact plain text rather than the CLI's JSON; errors and
`verify` reports stay JSON. Add `--read-only` to leave out `verify`, which edits files and runs commands.

Any other MCP client works the same way: start `ctxctl mcp` and speak
newline-delimited JSON-RPC over stdio.

## Headless TypeScript orchestrator

Failures also print a JSON envelope, so parse stdout whatever the exit code.

```ts
import { spawn } from "node:child_process";

export interface Envelope<T> {
  ok: boolean;
  data?: T;
  error?: { code: string; message: string };
  meta: {
    duration_ms: number;
    est_tokens?: number;
    truncated?: { count: number; items: string[] };
  };
}

export function ctxctl<T>(root: string, args: string[], stdin = ""): Promise<Envelope<T>> {
  return new Promise((resolve, reject) => {
    // No shell: arguments are passed through verbatim.
    const child = spawn("ctxctl", [...args, "--root", root], {
      stdio: ["pipe", "pipe", "inherit"],
    });
    let out = "";
    child.stdout.setEncoding("utf8").on("data", (chunk) => (out += chunk));
    child.stdin.on("error", () => {}); // the process may exit without reading
    child.on("error", reject);
    child.on("close", () => {
      try {
        resolve(JSON.parse(out));
      } catch {
        reject(new Error(`ctxctl returned invalid JSON: ${out.slice(0, 200)}`));
      }
    });
    child.stdin.end(stdin);
  });
}
```

A typical edit loop:

```ts
const context = await ctxctl(root, ["bundle", "--query", task, "--max-tokens", "6000"]);
const diff = await model.proposePatch(task, context.data);

const result = await ctxctl<{ checks: { errors: unknown[] } }>(
  root,
  ["verify", "--patch", "-", "--cmd", "tsc --noEmit", "--rollback-on-fail"],
  diff,
);
if (!result.ok) {
  // `patch_failed`: regenerate the diff. `checks_failed`: feed the errors back.
  await model.retry(result.error, result.data?.checks.errors);
}
```
