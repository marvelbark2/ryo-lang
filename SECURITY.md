# Security Policy

Ryo is pre-1.0. We take security reports seriously and treat them with the
same priority as functional regressions — often higher.

## Supported versions

Until 1.0, only the latest tagged release on `main` receives security fixes.
After 1.0 the Language / API stability policy in
[`spec/stability/72-semver-policy.md`](spec/stability/72-semver-policy.md)
defines the supported window.

| Version | Status     | Security fixes        |
| ------- | ---------- | --------------------- |
| `main`  | pre-1.0    | ✅ latest HEAD         |
| `< 1.0` | pre-1.0    | ❌ no backports        |

## Reporting a vulnerability

**Please do not open a public GitHub issue.** Use one of:

1. **Preferred — GitHub private vulnerability report:**
   Go to the repository's *Security* tab → *Report a vulnerability*.
   This creates a private advisory only the maintainers can see.

2. **Email:** `security@ryo-lang.dev` (PGP key at the end of this document).
   If that address bounces, fall back to the repository owner's email listed
   in `Cargo.toml` / commit history.

### What to include

- A clear description of the issue and the component affected
  (`src/server`, `src/runtime`, `src/compiler`, …).
- The minimum reproducer possible — ideally a `.ryo` script or a
  `curl` / `tokio`-client snippet.
- The Ryo version or commit SHA you tested against.
- Impact you observed or believe is possible (RCE, data exposure,
  DoS, auth bypass, SQL injection, etc.).
- Whether you intend to disclose publicly, and your preferred timeline.

### What we commit to

- **Acknowledge** your report within **72 hours**.
- **Initial triage** (in-scope / out-of-scope, severity, rough timeline)
  within **7 days**.
- **Fix or documented mitigation** in `main` for High/Critical issues
  within **30 days**, 90 days for Medium, best-effort for Low.
- **Credit** you in the release notes and GitHub advisory unless you
  explicitly ask to remain anonymous.

We do **not** run a paid bounty program. We do maintain a public
"Hall of Fame" in release notes for non-trivial reports.

## Scope

### In scope

- `src/server/*` — HTTP / WebSocket serving, middleware (CORS, CSRF,
  rate limit, security headers, cookies), request parsing
  (query / multipart / JSON).
- `src/runtime/*` — interpreter, JIT trampolines, ORM SQL builders,
  DB pool, scheduler, event bus, mail, http client builtins.
- `src/compiler/*` — lexer, parser, resolver, optimizer.
- Build / release tooling that ships signed artifacts.

### Out of scope

- Denial-of-service via requests that *by design* cost CPU (long-running
  handlers without a `timeout` override are the operator's
  responsibility — use the built-in `timeout <duration>` route modifier).
- Issues that require compromised tooling (malicious `cargo` plugin,
  malicious editor extension, malicious Rust dependency after a
  prior-supply-chain compromise).
- Social-engineering of maintainers.
- Bugs in a `.ryo` program that expose the program itself to attack —
  Ryo is a language, not a sandbox. Ship your own application-level
  controls. We treat the runtime's *own* isolation boundaries
  (panic isolation, SQL binding, request-body caps) as in scope.

## Current known security gaps (tracked)

These are **documented and on the roadmap**; reports that merely
duplicate them will be closed as `known`. See
[`roadmap/before_prod.md`](roadmap/before_prod.md) items **59–70**.

- **TLS is not yet in-process.** Run Ryo behind a TLS-terminating
  reverse proxy.
- **No third-party security audit yet.**
- **No built-in secret manager integration** — use env vars / file
  mounts / your platform's secret manager.

## Safe-harbor

We will not pursue legal action against researchers who:

1. Report in good faith via one of the channels above.
2. Avoid accessing or modifying data that does not belong to them.
3. Give us a reasonable window (see timelines above) before public
   disclosure.
4. Do not use the vulnerability beyond what is necessary to
   demonstrate the impact.

## Hardening expectations for operators

Even when Ryo is secure, **you** own the deployment. Before going
public:

- Terminate TLS at a reverse proxy (nginx / Caddy / Cloudflare).
- Set conservative per-route `max_body` and `timeout` overrides.
- Pin a commit SHA, never a floating `main`.
- Run as a non-root user behind a process supervisor
  (systemd / tini / the built-in `supervisor` for single-node).
- Keep `cargo audit` and `cargo deny` green on your fork —
  `deny.toml` ships in the repo.

## PGP key

Available on request via the email address above — we do not publish
a persistent key fingerprint in the repository to avoid key-rot
surprises. Ask us for a current fingerprint when you open the
advisory.
