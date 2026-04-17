# Shell Execution — Spec Evaluation & Response Integration Proposal

**Status:** Proposal  
**Spec:** `spec/shell-cmd.md` v1.0  
**Date:** 2026-04-15

---

## Part 1: Spec Evaluation

### What the spec gets right

1. **Safe interpolation by default.** Interpolated values become one literal argument, never re-parsed as shell syntax. This eliminates the entire class of command injection vulnerabilities that plague every template-based shell API. The command-position rule (no interpolation in executable position) is especially smart — it makes `sh$""` trivially auditable.

2. **Three-tier design.** `sh$""` (run-and-capture), `sh.proc$""` (streaming), `shell {}` (multi-step) covers the full spectrum without overloading one construct. Each tier has a clear mental model.

3. **Explicit boundary between OS pipes and Ryo streams.** `|` vs `|>` is a clean separation. `proc.lines() |> filter(...)` makes the crossing point visible.

4. **Fail-fast `shell {}` blocks.** Sequential, one-command-per-line, stop on first failure. This is the right default for scripting — it matches `set -e` behavior without the footguns.

5. **Cancellation and timeout semantics.** Process binding to task scope prevents orphans. Timeout returning code `124` with a synthetic `ShellResult` is clean.

6. **No shell-in-a-shell.** By not supporting `;`, `&&`, `||`, redirects, globs, or shell variables, the spec avoids building a second language inside the first. This is a hard decision to maintain long-term, but the right one.

### Issues and gaps

#### 1. `shell {}` has no interpolation syntax example for multi-word args

The spec shows `git checkout {branch}` but doesn't clarify what happens with:

```ryo
let msg = "feat: add login"
shell {
  git commit -m {msg}
}
```

Is `{msg}` one argument (correct, per the interpolation rules) even though it looks like it should be three? This should have an explicit example since `shell {}` lines aren't quoted strings — the "one argument" rule may surprise users coming from actual shell scripting.

**Recommendation:** Add an example showing multi-word interpolation in `shell {}` and confirm the behavior.

#### 2. No stderr streaming on `sh.proc$""`

`proc.lines()` is shorthand for stdout lines. But there's no `proc.stderr_lines()` or equivalent. For long-running processes where you need to react to stderr in real-time (e.g., build tools that emit progress on stderr), you'd need to `wait()` and then read `stderr` as a blob — defeating the purpose of streaming.

**Recommendation:** Add `proc.stderr_lines()` (or make `proc.stderr` a stream, not just a field).

#### 3. No working directory query

There's no way to ask "what is the current working directory?" before running a command. Useful for debugging and logging.

**Recommendation:** Add `sh.cwd()` → `str` that returns the process working directory.

#### 4. Environment variable access

You can pass `env: { CI: "1" }` but can't read the current environment. For building commands conditionally based on `$HOME`, `$PATH`, etc., you need an escape hatch.

**Recommendation:** Add `sh.env(key)` → `str | null`.

#### 5. No pipe-to-stdin for `sh$""`

The `stdin` option is mentioned but never demonstrated. Can you pipe the output of one command as stdin to another without `|`?

```ryo
let data = sh$"cat config.json"
let res = sh$"jq '.version'" stdin: data.stdout
```

**Recommendation:** Add an explicit example of `stdin` usage.

#### 6. Binary output

`stdout` and `stderr` are captured as UTF-8 text. What happens with binary output (e.g., `sh$"cat image.png"`)? Silent corruption? Error?

**Recommendation:** State behavior for non-UTF-8 output. Consider `sh$"..." binary: true` returning `bytes` instead of `str` in a future version.

#### 7. `sh.exec()` / `sh.spawn()` return types

The spec says `sh.exec()` returns a `ShellResult` and `sh.spawn()` returns a `ShellProcess`, but the API shapes aren't formally declared the way `ShellResult` and `ShellProcess` are.

**Recommendation:** Add formal type signatures for `sh.exec()` and `sh.spawn()`.

### Overall assessment

**Strong spec.** The security model is excellent. The three-tier design is clean. The intentional restrictions (no `&&`, no redirects, no globs) keep scope tight. The gaps above are minor and don't block implementation. This is ready to build.

**Priority order for implementation:**
1. `sh$""` with `ShellResult` — covers 80% of use cases
2. `shell {}` blocks — covers CI/deploy scripts
3. `sh.proc$""` with streaming — covers log tailing, long-running processes
4. `sh.exec()` / `sh.spawn()` — escape hatches

---

## Part 2: Response Integration Proposal

### Problem

Shell execution in server handlers currently has no first-class way to shape HTTP responses. You'd have to manually bridge:

```ryo
get "/api/deploy" {
  let res = sh$"git rev-parse HEAD"
  if res.ok == false {
    return json({ error: res.stderr }, 500)
  }
  return json({ commit: res.stdout.trim() })
}
```

This works but gets verbose for common patterns: streaming subprocess output to the client, serving command output as different content types, or forwarding exit codes to HTTP status codes.

### Design: Wire `ShellResult` into the response system

#### A. Direct return (auto-conversion)

When a `ShellResult` is returned from a route handler, Ryo should normalize it to HTTP automatically — the same way it already normalizes `Map`, `Str`, `List`, and `Null` values in `normalize_value_to_http()`.

```ryo
get "/api/version" {
  return sh$"git describe --tags"
}
```

**Normalization rules:**

| ShellResult state            | HTTP response                           |
| ---------------------------- | --------------------------------------- |
| `ok == true`                 | `200 text/plain` with `stdout` as body  |
| `ok == false`, `code == 124` | `504 Gateway Timeout` with stderr       |
| `ok == false`, `code == 127` | `502 Bad Gateway` ("command not found") |
| `ok == false` (other)        | `502 Bad Gateway` with stderr           |

This follows the proxy/CGI convention: command failure → 502, timeout → 504.

#### B. Explicit conversion helpers

For more control, add methods on `ShellResult`:

```ryo
get "/api/status" {
  let res = sh$"systemctl status myapp"
  return res.to_json()
  // → { "ok": true, "code": 0, "stdout": "...", "stderr": "" }
}
```

```ryo
get "/api/check" {
  let res = sh$"healthcheck --json"

  // Forward stdout as raw JSON (command already outputs JSON)
  return res.to_response("application/json")
}
```

| Method                                    | Behavior                                                                                          |
| ----------------------------------------- | ------------------------------------------------------------------------------------------------- |
| `res.to_json()`                           | Returns the full `ShellResult` as a JSON object                                                   |
| `res.to_response(content_type?)`          | Returns a `Response` with stdout as body. Defaults to `text/plain`. Status: 200 if ok, 502 if not |
| `res.to_response(content_type?, status?)` | Same but with explicit status override                                                            |

#### C. Streaming response from `sh.proc$""`

This is the powerful case. A spawned process streams its output directly to the HTTP client:

```ryo
get "/api/logs" {
  let proc = sh.proc$"tail -f /var/log/app.log"

  // Stream stdout lines as SSE events
  return proc.lines()
    |> map(line => { event: "log", data: line })
}
```

This works because `proc.lines()` is a `Stream`, and Ryo already handles `Stream` return values as chunked responses. The integration is:

| Return type                           | HTTP behavior                            |
| ------------------------------------- | ---------------------------------------- |
| `proc.lines()` raw                    | Chunked `text/plain`, one line per chunk |
| `proc.lines() \|> map(...)` → objects | Chunked `application/json` array `[...]` |
| SSE route + `proc.lines()`            | Each line becomes an SSE event frame     |

```ryo
// Stream build output to client as it happens
post "/api/deploy" {
  let proc = sh.proc$"./deploy.sh" cwd: "./scripts" timeout_ms: 60000

  // Chunked text/plain — client sees output line by line
  return proc.lines()
}
```

**Cancellation:** When the HTTP client disconnects, Ryo cancels the task scope, which kills the child process (per spec §17). No orphans.

#### D. `shell {}` in handlers

`shell {}` returns the last `ShellResult`, so it auto-converts like any other `ShellResult`:

```ryo
post "/api/build" body: BuildRequest {
  let result = shell cwd: "./app" env: { BRANCH: body.branch } {
    git fetch origin
    git checkout {body.branch}
    npm install
    npm run build
  }

  if result.ok == false {
    return json({ 
      error: "Build failed", 
      step_stderr: result.stderr,
      exit_code: result.code 
    }, 500)
  }

  return json({ status: "deployed", branch: body.branch })
}
```

#### E. Headers from shell output

Common pattern: a command outputs headers or metadata that should become response headers.

```ryo
get "/api/file/{name}" {
  let meta = sh$"file --mime-type -b {name}" cwd: "./uploads"
  let content = sh$"cat {name}" cwd: "./uploads"

  headers {
    "Content-Type": meta.stdout.trim()
  }

  return content.stdout
}
```

This already works with current header syntax — no new API needed. Just documenting the pattern.

### Implementation notes

**AST:** Add `ValueKind::ShellResult` variant. Contains `ok: bool`, `code: i64`, `stdout: String`, `stderr: String`.

**`normalize_value_to_http()`:** Add match arm for `ShellResult`:
```rust
ValueKind::ShellResult(r) => {
    if r.ok {
        (StatusCode::OK, "text/plain", r.stdout)
    } else if r.code == 124 {
        (StatusCode::GATEWAY_TIMEOUT, "text/plain", r.stderr)
    } else {
        (StatusCode::BAD_GATEWAY, "text/plain", r.stderr)
    }
}
```

**Streaming:** `proc.lines()` already returns a `Stream`. The existing `stream_json()` / chunked response path handles this. The only new work is ensuring process cancellation on client disconnect propagates through the stream.

**Security:** The `ShellResult` auto-conversion must NOT expose `stderr` in production by default. Add a server-level config:

```ryo
server {
  shell {
    expose_stderr: false  // default: false in production
  }
}
```

When `expose_stderr` is false, 502/504 responses show a generic message instead of raw stderr.

### What this does NOT do

- No CGI emulation (parsing process stdout for HTTP headers)
- No automatic JSON parsing of stdout (use `json.parse(res.stdout)` explicitly)
- No shell execution inside middleware (middleware should stay fast)
- No persistent shell sessions across requests

### Summary

The shell spec is solid and implementation-ready. The response integration requires:

1. **Zero new syntax** — just normalizing `ShellResult` in the existing response pipeline
2. **Streaming for free** — `proc.lines()` is already a `Stream`, chunked responses already work
3. **Three helper methods** — `.to_json()`, `.to_response()`, `.to_response(type, status)`
4. **Security guard** — `expose_stderr: false` default in production
