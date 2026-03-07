# Stability Strategy

**Ryo — Path to 1.0, Compatibility Guarantees, Deprecation Process, and Long-Term Support**

---

## 1. The Path to 1.0

Reaching 1.0 is not a milestone about feature completeness. It is a **commitment**: programs written today will run correctly forever. This commitment is made deliberately and only once every feature decision and design trade-off is resolved.

### 1.1 What 1.0 Is NOT

- 1.0 is not "we finished everything on the roadmap"
- 1.0 is not "performance is as good as it can get"
- 1.0 is not "there are no more features to add"

### 1.2 What 1.0 IS

1.0 is the answer "yes" to all of these questions:

| Question                                         | Required Answer |
| ------------------------------------------------ | --------------- |
| Can we run a non-trivial production app on this? | Yes             |
| Will programs written today compile in 5 years?  | Yes             |
| Is the syntax complete and frozen?               | Yes             |
| Is the error model consistent?                   | Yes             |
| Is the type system coherent?                     | Yes             |
| Does the stdlib cover the 80% use case?          | Yes             |
| Are there enough packages for the 20% case?      | Yes             |
| Is there a formatter, linter, and test runner?   | Yes             |
| Is there editor support?                         | Yes             |
| Is there a deployment story?                     | Yes             |
| Are there real applications using this?          | Yes (≥ 3)       |
| Is the documentation complete?                   | Yes             |

### 1.3 Release Readiness Checklist

This checklist must be 100% complete before 1.0 is tagged:

#### Language Completeness
- [ ] All Phase 2–7 features implemented and tested
- [ ] Formal language specification document published
- [ ] All syntax decisions documented with rationale
- [ ] No `@experimental` features on the 1.0 critical path
- [ ] Exhaustive test suite: ≥ 1,000 language behavior tests
- [ ] Parser fuzzer run for ≥ 48 hours with no panics
- [ ] Zero known correctness bugs (P0)

#### Runtime Quality
- [ ] HTTP server passes HTTP/1.1 conformance tests
- [ ] Memory leak test: server runs 7 days without unbounded growth
- [ ] Graceful shutdown verified
- [ ] Panic recovery: no request causes a server crash
- [ ] All I/O is non-blocking (no blocking thread pool leaks)
- [ ] Performance targets met (see `04-runtime-performance.md`)

#### Standard Library
- [ ] All `stable` stdlib modules documented
- [ ] All `preview` modules either graduated or removed
- [ ] No stdlib modules with known breaking change pending
- [ ] `ryo check` catches all known misuse patterns for stdlib

#### Tooling
- [ ] `ryo run`, `ryo build`, `ryo test`, `ryo fmt`, `ryo check` all stable
- [ ] `ryo dev` hot reload works reliably
- [ ] Package manager: add, install, publish all work
- [ ] LSP: go-to-definition, completions, diagnostics all work
- [ ] VS Code extension published on Marketplace
- [ ] `ryo migrate` covers all breaking changes since 0.1

#### Documentation
- [ ] Language reference: every keyword, operator, type documented
- [ ] Stdlib reference: every function and method documented
- [ ] Getting started guide: working app in ≤ 15 minutes
- [ ] 10+ complete example applications in the examples repository
- [ ] Deployment guide for at least 3 cloud platforms
- [ ] Migration guide: 0.1 → 1.0 step-by-step

#### Community
- [ ] Package registry with ≥ 50 packages
- [ ] At least 3 non-trivial apps running in production
- [ ] At least 5 contributors outside the core team

---

## 2. Compatibility Guarantees

### 2.1 The 1.0 Compatibility Promise

Starting with Ryo 1.0, the following compatibility promise applies:

> **Any valid Ryo 1.0 program will compile and run correctly on any Ryo 1.x release.**

This promise covers:
- All stable language syntax
- All stable stdlib functions and their behavior
- The `server { }` and `html { }` semantics
- The HTTP wire protocol behavior (status codes, headers, body encoding)
- The binary output of `ryo build`
- The LSP protocol behavior

### 2.2 What Is NOT Covered

| Not covered                      | Reason                                    |
| -------------------------------- | ----------------------------------------- |
| `@experimental` features         | Explicitly marked as unstable             |
| `preview` stdlib modules         | Documented as may-change                  |
| Internal APIs and compiler flags | Implementation details                    |
| Performance characteristics      | May improve (never regress significantly) |
| Diagnostic message text          | Wording may change, but errors remain     |
| Error message formatting         | Visual changes are not breaking           |

### 2.3 Additive Changes (Always Allowed in 1.x)

Additions that cannot break existing programs:

| Type                                              | Example                                     |
| ------------------------------------------------- | ------------------------------------------- |
| New keywords (reserved via compatibility edition) | New `spawn` keyword (uses edition gating)   |
| New stdlib functions                              | Adding `str.pad_start(n)` to string methods |
| New fields on stdlib types                        | Adding `.encoding` to `Response`            |
| New match arms in built-in enum types             | Adding new `Error.code` values              |
| New warnings in `ryo check`                       | A new style warning in the linter           |
| New `@experimental` features                      | Features behind the experimental gate       |
| Performance improvements                          | Always welcome                              |

### 2.4 Things That Cannot Change in 1.x

| Change type                  | Example                                               |
| ---------------------------- | ----------------------------------------------------- |
| Syntax removal               | Removing `??` operator                                |
| Semantic behavior change     | Changing `null ?? x` to evaluate `x` eagerly          |
| Stdlib function removal      | Removing `str.trim()`                                 |
| Stdlib signature change      | Changing `json(data, status)` to `json(status, data)` |
| Error propagation change     | Making a non-throwing function throw                  |
| Type system rules tightening | Rejecting programs that were previously valid         |

---

## 3. Deprecation Process

### 3.1 The Deprecation Lifecycle

```
Feature in use
    │
    ▼
Team identifies issue/better alternative
    │
    ▼
[DEPRECATION NOTICE] in changelog
    │
    ▼
ryo check emits deprecation warning at use sites
    │
    ▼
ryo migrate automated fix (if possible)
    │
    ▼
Grace period: minimum 2 minor versions (e.g., 1.2 → deprecated in 1.2, removed in 1.4+)
    │
    ▼
Removal in next MAJOR version (2.0)
```

### 3.2 Deprecation Warning Format

```
warning[W001]: deprecated use of `?:` ternary operator
  --> src/app.ryo:14:18
   |
14 |   let label = active ?: "off"   // old ternary form
   |                      ^^ deprecated syntax
   |
   = note: use `active ? "on" : "off"` instead
   = note: this will be removed in Ryo 2.0
   = help: run `ryo migrate 2.0` to automatically update this code
```

### 3.3 Automated Migration

`ryo migrate <target>` applies automated transformations:

```bash
ryo migrate 2.0               # Apply all 2.0 migrations
ryo migrate 2.0 --dry-run     # Preview what would change
ryo migrate 2.0 --file app.ryo # Migrate specific file
```

The migration tool:
- Parses source files
- Applies AST-based transformations for each deprecation
- Preserves comments and whitespace where possible
- Reports which changes it could not automate
- Never deletes code without explicit confirmation

### 3.4 Deprecation Register

All deprecations are tracked in `DEPRECATIONS.md` in the repository:

```markdown
# Deprecation Register

## W001 — Old ternary syntax `?:`
- Deprecated in: 1.2
- Removed in: 2.0
- Migration: ryo migrate 2.0
- Alternative: `a ? b : c`

## W002 — `state.name` (bare name access)
- Deprecated in: 1.4
- Removed in: 2.0
- Migration: ryo migrate 2.0
- Alternative: Always use `state.name` prefix
```

---

## 4. Long-Term Support (LTS) Model

### 4.1 Release Schedule

| Release Type          | Frequency      | Supported For                          |
| --------------------- | -------------- | -------------------------------------- |
| Major (1.0, 2.0)      | 3–5 years      | Full support until next major + 1 year |
| Minor (1.1, 1.2, ...) | Every 3 months | Replaced by next minor                 |
| Patch (1.0.1, 1.0.2)  | As needed      | Security and critical bugs only        |

### 4.2 What "Support" Means

| Support Level           | What's Included                                       |
| ----------------------- | ----------------------------------------------------- |
| **Active support**      | Security patches, bug fixes, performance improvements |
| **Maintenance support** | Security patches only                                 |
| **End of life**         | No more patches; use newer version                    |

| Version    | Period     | Active Support Until     | End of Life |
| ---------- | ---------- | ------------------------ | ----------- |
| 1.0        | 2026–2029+ | 2028-12-31               | 2029-12-31  |
| 1.x minors | Quarterly  | Superseded by next minor | Superseded  |

### 4.3 Security Patches

Security vulnerabilities follow a separate process regardless of version support status:

1. **Report:** Security issues reported privately to `security@ryo-lang.org`
2. **Assessment:** Core team assesses severity within 48 hours
3. **Fix:** Fix developed confidentially
4. **Coordinated disclosure:** Fix released + CVE assigned simultaneously
5. **Backport:** Critical security fixes backported to all supported versions

All security advisories published at `ryo-lang.org/security`.

### 4.4 Version Support Matrix

```
Ryo 1.0  ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  Active ──► Maintenance ──► EOL
Ryo 1.1  ────━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
Ryo 1.2  ──────────━━━━━━━━━━━━━━━━━━━━━━━━━━━
Ryo 2.0  ───────────────────━━━━━━━━━━━━━━━━━━
          2026    2027    2028    2029    2030
```

---

## 5. Edition System (Post-1.0)

If reserved keywords or semantic changes ever become necessary in 1.x, the edition system allows opt-in migration:

```toml
[language]
edition = "2025"   # default — 1.0 semantics
# edition = "2027"   # opt-in to new semantics when ready
```

Edition guarantees:
- `edition = "2025"` works forever (never removed)
- New keywords are reserved in new editions, not broken in old ones
- Edition migration: `ryo migrate --edition 2027`
- No program needs to migrate — old edition programs are always valid

---

## 6. Version Numbering Policy

Ryo follows [Semantic Versioning 2.0.0](https://semver.org):

- **Major (X.0.0):** Breaking changes (may never happen in 1.x)
- **Minor (1.X.0):** New features, backward compatible
- **Patch (1.0.X):** Bug fixes, security patches, backward compatible

Pre-1.0 versions use a relaxed semver:
- **0.X.0:** May include breaking changes (documented)
- **0.X.Y:** Bug fixes only for that minor

Once 1.0 is released, breaking changes may only appear in 2.0+.
