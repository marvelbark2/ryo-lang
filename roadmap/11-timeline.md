# Example Timeline

**Ryo — Realistic Schedule from v0.1 to v1.0 for a Small Core Team**

---

## Assumptions

This timeline is built for a small, focused core team:

- **Core team size:** 2 deeply technical engineers full-time + 1–2 part-time contributors
- **Contribution model:** Open source; external contributors help with tests, docs, and smaller features
- **Start date:** March 2025 (v0.1 already shipped)
- **Release cadence:** Minor version every 8–12 weeks
- **No VC-backed sprint schedule.** This is a sustainable, quality-first pace.

Every estimate below is in **engineer-weeks (EW)** for the 2 FTE core engineers.

---

## High-Level Timeline

```
2025 Q1     Q2          Q3          Q4
  0.1     0.2   0.3   0.4    0.5   0.6
  |----|----|----|-----|----|----|

2026 Q1     Q2          Q3          Q4
  0.7     0.8   0.9  0.9.x  1.0-rc  1.0
  |----|----|----|-----|----|----|
```

| Version | Target Date    | Focus                                                      |
| ------- | -------------- | ---------------------------------------------------------- |
| 0.1     | March 2025 ✓   | Current — tree-walker, HTTP basics, HTML, SQLite           |
| 0.2     | June 2025      | Structs+impl, events, error system, formatter              |
| 0.3     | September 2025 | Bytecode VM (alpha), LSP (alpha), type declarations        |
| 0.4     | December 2025  | Package manager, registry (alpha), generics (limited)      |
| 0.5     | February 2026  | Performance targets, arena allocator, request isolation    |
| 0.6     | May 2026       | Feature freeze, ecosystem growth, external packages        |
| 0.7     | July 2026      | Stabilization sprint, deprecation pass, security audit     |
| 0.8     | October 2026   | Language frozen, VM optimizations, LTS policy published    |
| 0.9     | December 2026  | 1.0 release candidates, community testing, migration guide |
| 1.0     | March 2027     | General availability                                       |

---

## Phase Breakdown

### v0.2 — Language Foundations

**Target:** June 2025 | **Duration:** ~12 weeks | **Effort:** ~24 EW

#### Deliverables

| Feature                   | Effort | Owner               |
| ------------------------- | ------ | ------------------- |
| Structs + impl methods    | 4 EW   | Core                |
| Event system + emit       | 3 EW   | Core                |
| Structured error types    | 2 EW   | Core                |
| Streams (lazy evaluation) | 4 EW   | Core                |
| `ryo fmt` formatter (v1)  | 3 EW   | Core                |
| Improved error messages   | 2 EW   | Core                |
| Test suite ≥ 80% pass     | 3 EW   | Core + contributors |
| Documentation update      | 3 EW   | Core + contributors |

#### Milestones

- **Week 4:** Structs + impl working for basic cases
- **Week 8:** Event/emit system integrated with HTTP routes
- **Week 10:** Formatter passing on all example files
- **Week 12:** Release candidate, community testing window (1 week)

#### Risks at This Phase

- Struct method dispatch interacts poorly with module imports — **Plan:** resolve module imports before struct member resolution
- Formatter requires parser to be stable — **Plan:** freeze parser for 2 weeks before formatter work begins

---

### v0.3 — Bytecode VM and Tooling Alpha

**Target:** September 2025 | **Duration:** ~12 weeks | **Effort:** ~24 EW

#### Deliverables

| Feature                             | Effort | Owner               |
| ----------------------------------- | ------ | ------------------- |
| Bytecode VM (alpha, not default)    | 8 EW   | Core                |
| LSP server (go-to-def, diagnostics) | 5 EW   | Core                |
| `ryo check` type checker (v1)       | 4 EW   | Core                |
| `type` declarations with validation | 3 EW   | Core                |
| `ryo repl` (interactive prompt)     | 2 EW   | Core                |
| Performance benchmarks published    | 1 EW   | Core                |
| Docs: Language Reference v0.3       | 2 EW   | Core + contributors |

#### Milestones

- **Week 2:** Bytecode VM boots, runs `hello.ryo`
- **Week 6:** VM passes 70% of existing test suite
- **Week 9:** LSP server reporting diagnostics in VS Code
- **Week 11:** `ryo check` accepting valid programs, rejecting obvious errors
- **Week 12:** Release with VM available behind `--vm` flag

#### Risks at This Phase

- VM implementation discovers gaps in the AST spec — **Plan:** dedicate 2 weeks to AST cleanup before VM work
- LSP requires separate process management — **Plan:** use `tower-lsp` crate for protocol handling

---

### v0.4 — Package Manager and Registry

**Target:** December 2025 | **Duration:** ~12 weeks | **Effort:** ~24 EW

#### Deliverables

| Feature                              | Effort | Owner     |
| ------------------------------------ | ------ | --------- |
| `ryo.toml` + `ryo.lock` format       | 2 EW   | Core      |
| `ryo add` / `ryo install` commands   | 4 EW   | Core      |
| Package registry (alpha, Git-backed) | 5 EW   | Core      |
| First 5 community packages           | 3 EW   | Community |
| VM becomes default runtime           | 2 EW   | Core      |
| Middleware system stabilized         | 2 EW   | Core      |
| `ryo test` with assertions           | 3 EW   | Core      |
| Security: `cargo audit` in CI        | 1 EW   | Core      |
| Responsible disclosure policy        | 1 EW   | Core      |

#### Milestones

- **Week 3:** `ryo.toml` parsing and `ryo install` installs from a local path
- **Week 7:** Registry accepts package submissions
- **Week 9:** VM is the default; tree-walker behind `--legacy` flag
- **Week 11:** 5 community packages available in registry
- **Week 12:** Public announcement of package manager

#### Risks at This Phase

- Registry infrastructure requires hosting — **Plan:** start with GitHub-backed index (like crates.io model) to avoid self-hosting costs early
- VM-by-default may regress edge cases — **Plan:** run full regression suite every commit; keep tree-walker for escape hatch

---

### v0.5 — Performance and Production Readiness

**Target:** February 2026 | **Duration:** ~10 weeks | **Effort:** ~20 EW

#### Deliverables

| Feature                               | Effort | Owner     |
| ------------------------------------- | ------ | --------- |
| Request arena allocator               | 4 EW   | Core      |
| Radix trie router                     | 3 EW   | Core      |
| Connection pooling in `std/db/sqlite` | 2 EW   | Core      |
| `std/db/postgres` (alpha)             | 4 EW   | Core      |
| Performance target: 5,000 req/s       | —      | Benchmark |
| Load testing suite                    | 2 EW   | Core      |
| `ryo build` for deployment binaries   | 3 EW   | Core      |
| Security: HTML auto-escape audit      | 2 EW   | Core      |

#### Performance Targets for v0.5

| Metric                           | Target        |
| -------------------------------- | ------------- |
| Throughput (simple JSON)         | ≥ 5,000 req/s |
| P99 latency (simple route)       | ≤ 10ms        |
| Memory (idle server)             | ≤ 15MB        |
| Memory (100 concurrent requests) | ≤ 50MB        |

#### Milestones

- **Week 3:** Arena allocator integrated; memory stable under load
- **Week 6:** Radix router 3× faster than HashMap router on 50-route apps
- **Week 8:** `std/db/postgres` connects and executes queries
- **Week 10:** Load test shows ≥ 5,000 req/s sustained

---

### v0.6 — Feature Freeze and Ecosystem Growth

**Target:** May 2026 | **Duration:** ~12 weeks | **Effort:** ~24 EW

#### Deliverables

| Feature                                | Effort | Owner     |
| -------------------------------------- | ------ | --------- |
| Language feature freeze announcement   | —      | Core      |
| `ryo lint` linter (v1)                 | 4 EW   | Core      |
| `std/crypto` (hashing, HMAC, JWT)      | 3 EW   | Core      |
| `std/cache` (in-memory + Redis)        | 3 EW   | Core      |
| Background jobs (`spawn`, `schedule`)  | 4 EW   | Core      |
| LSP: autocomplete + hover              | 4 EW   | Core      |
| Ecosystem: 20+ packages in registry    | —      | Community |
| Official blog: "Ryo 0.6 — Road to 1.0" | 1 EW   | Core      |

#### Milestones

- **Week 2:** Feature freeze officially announced; RFC process closed
- **Week 5:** Background job system working end-to-end
- **Week 8:** `std/crypto` with JWT passing security tests
- **Week 9:** 20 packages in the registry
- **Week 12:** Full release + blog post

#### External Dependencies

- Redis client library for `std/cache` — must find stable Rust Redis async crate
- JWT standard compliance testing tools

---

### v0.7 — Stabilization and Security Audit

**Target:** July 2026 | **Duration:** ~8 weeks | **Effort:** ~16 EW

This is a **stabilization-only** release. No new language features. All effort goes into hardening.

#### Deliverables

| Feature                                         | Effort | Owner               |
| ----------------------------------------------- | ------ | ------------------- |
| Deprecation pass (remove 0.5 deprecations)      | 2 EW   | Core                |
| `ryo migrate` automation (all breaking changes) | 3 EW   | Core                |
| External security audit (HTTP, HTML, SQL)       | 3 EW   | External            |
| SQL injection audit of `std/db`                 | 2 EW   | Core                |
| Fuzzing: HTTP parser, JSON, HTML renderer       | 2 EW   | Core                |
| Error message quality pass                      | 2 EW   | Core                |
| Docs: full Language Reference v0.7              | 4 EW   | Core + contributors |

#### Milestones

- **Week 2:** Deprecation removals merged; `ryo migrate` handles all cases
- **Week 5:** External security audit completed; all Critical/High findings fixed
- **Week 7:** Fuzzing suite running in CI
- **Week 8:** Language Reference complete and reviewed

---

### v0.8 — Language Frozen, Runtime Optimized

**Target:** October 2026 | **Duration:** ~12 weeks | **Effort:** ~24 EW

After 0.8, the language specification is considered **frozen**. No new syntax. No keyword changes. Only runtime improvements and bug fixes.

#### Deliverables

| Feature                                         | Effort | Owner            |
| ----------------------------------------------- | ------ | ---------------- |
| VM optimizer (constant folding, DCE)            | 5 EW   | Core             |
| LTS policy published                            | 1 EW   | Core             |
| `std/db/postgres` stable                        | 2 EW   | Core             |
| Streaming responses (Server-Sent Events) stable | 2 EW   | Core             |
| Plugin ABI v1 frozen                            | 3 EW   | Core             |
| VS Code extension (v1) published                | 3 EW   | Core             |
| Neovim plugin published                         | 2 EW   | Community        |
| Performance target: 15,000 req/s                | —      | Benchmark        |
| Docs: Getting Started Tutorial v1               | 3 EW   | Core + community |

#### Performance Targets for v0.8

| Metric                     | Target         |
| -------------------------- | -------------- |
| Throughput (simple JSON)   | ≥ 15,000 req/s |
| P99 latency (simple route) | ≤ 5ms          |
| Memory (idle server)       | ≤ 10MB         |
| Cold start                 | ≤ 50ms         |

---

### v0.9 — Release Candidates and Community Testing

**Target:** December 2026 | **Duration:** ~8 weeks | **Effort:** ~16 EW

No new features. Focus is exclusively on finding and fixing bugs before 1.0.

#### Deliverables

| Feature                                            | Effort | Owner           |
| -------------------------------------------------- | ------ | --------------- |
| Public 1.0 migration guide                         | 2 EW   | Core            |
| 0.9 → 1.0 breaking change list (should be empty)   | 1 EW   | Core            |
| Community testing program                          | 1 EW   | Core            |
| Bug triage and fix sprint                          | 6 EW   | Core            |
| Final external review of 1.0 readiness checklist   | 2 EW   | Core + advisors |
| Blog post: "Preparing for Ryo 1.0"                 | 1 EW   | Core            |
| Release 3 candidate versions (0.9.0, 0.9.1, 0.9.2) | —      | Core            |

#### 1.0 Readiness Checklist (at v0.9)

- [ ] Language specification complete and reviewed
- [ ] All v0.7 deprecations removed
- [ ] `ryo check` passes on all example files
- [ ] `ryo fmt` formats all example files without error
- [ ] LSP works in VS Code and Neovim
- [ ] 30+ packages in the registry
- [ ] ≥ 3 real applications in production using Ryo
- [ ] Security audit passed
- [ ] All P0/P1 bugs resolved
- [ ] Migration guide published

---

### v1.0 — General Availability

**Target:** March 2027 | **Duration:** ~6 weeks | **Effort:** ~8 EW

This is the stabilization, announcement, and release management phase. No features. No breaking changes. Technical writing and release engineering only.

#### Deliverables

| Deliverable                                | Effort |
| ------------------------------------------ | ------ |
| Final release of `ryo` 1.0 binary          | 2 EW   |
| v1.0 website and documentation site        | 3 EW   |
| Launch blog post + HackerNews announcement | 1 EW   |
| Conference talk (optional)                 | —      |
| LTS 1.0 support window begins (2 years)    | —      |

---

## Team Growth Model

| Phase    | Core Team | Part-Time | Ideal External Contributors |
| -------- | --------- | --------- | --------------------------- |
| v0.1–0.2 | 2 FTE     | 0–1       | 5–10                        |
| v0.3–0.4 | 2 FTE     | 1–2       | 10–20                       |
| v0.5–0.6 | 2–3 FTE   | 2–3       | 20–40                       |
| v0.7–0.8 | 3 FTE     | 3–4       | 40–80                       |
| v0.9–1.0 | 3 FTE     | 4–5       | 80–150                      |

**Hiring trigger for 3rd FTE:** When the v0.5 performance targets are met and the package registry has at least 15 packages — evidence of external interest justifying increased investment.

---

## Key External Dependencies

| Dependency                  | Risk                          | Mitigation                                  |
| --------------------------- | ----------------------------- | ------------------------------------------- |
| `tokio` (async runtime)     | Low — very stable             | Pin version in `Cargo.toml`                 |
| `hyper` (HTTP)              | Low — actively maintained     | Audit for major version updates             |
| `rusqlite` (SQLite)         | Low — stable                  | Pin version                                 |
| Postgres async driver       | Medium — ecosystem fragmented | Evaluate `sqlx` vs `tokio-postgres` at v0.4 |
| Redis async client          | Medium — multiple options     | Evaluate at v0.6                            |
| `tower-lsp` (LSP framework) | Low — stable                  | Pin version                                 |
| macOS / Linux hosting       | Low                           | Use CI matrix for both                      |

---

## Schedule Buffers

Each phase has an implied 1-week buffer not shown in the estimates. If a phase runs over due to a difficult bug or unexpected complexity:

1. **Cut scope, not quality.** Drop a non-critical deliverable to the next version. Do not rush and ship bugs.
2. **Never slip the release date by more than 4 weeks.** If a phase exceeds that, do a partial release with what's ready.
3. **Communicate early.** If a phase is at risk by week 6 of a 12-week phase, announce publicly that the release will be delayed.

---

## Total Engineer-Week Summary

| Phase     | Duration       | Effort      |
| --------- | -------------- | ----------- |
| v0.1      | (shipped)      | (baseline)  |
| v0.2      | 12 weeks       | 24 EW       |
| v0.3      | 12 weeks       | 24 EW       |
| v0.4      | 12 weeks       | 24 EW       |
| v0.5      | 10 weeks       | 20 EW       |
| v0.6      | 12 weeks       | 24 EW       |
| v0.7      | 8 weeks        | 16 EW       |
| v0.8      | 12 weeks       | 24 EW       |
| v0.9      | 8 weeks        | 16 EW       |
| v1.0      | 6 weeks        | 8 EW        |
| **Total** | **~100 weeks** | **~180 EW** |

At 2 FTE: ~100 weeks / 2 = ~2 years, which is exactly the March 2025 → March 2027 window.

If the team grows to 3 FTE at v0.5 as planned, the schedule can be maintained even with increased scope at later phases.
