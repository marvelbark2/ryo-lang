# Ryo Language — Production Roadmap (v0.1 → v1.0)

> **Planning document.** Feature status and timelines in the roadmap may diverge from implemented behavior.
> For the current canonical reference see [docs/00-source-of-truth.md](../docs/00-source-of-truth.md)
> and runnable scenarios in `ryo_test_files/`.

A structured, technical roadmap for evolving Ryo from experimental prototype to production-ready language and ecosystem. Authored as an internal planning document for the core language team.

---

## Document Index

| Document                                               | Description                                                             |
| ------------------------------------------------------ | ----------------------------------------------------------------------- |
| [01-strategic-vision.md](01-strategic-vision.md)       | Long-term vision, philosophy, audience, and design constraints          |
| [02-versioned-evolution.md](02-versioned-evolution.md) | Phase-by-phase plan from 0.1 to 1.0 with feature tables                 |
| [03-language-design.md](03-language-design.md)         | Syntax stabilization, feature gating, backward compat policy            |
| [04-runtime-performance.md](04-runtime-performance.md) | VM, memory, concurrency, IO, compilation strategy, benchmarks           |
| [05-standard-library.md](05-standard-library.md)       | Full stdlib roadmap: collections, networking, DB, serialization         |
| [06-tooling-dx.md](06-tooling-dx.md)                   | CLI, package manager, formatter, linter, REPL, debugger, editor support |
| [07-web-framework.md](07-web-framework.md)             | Routing, middleware, SSR, auth, jobs, caching                           |
| [08-ecosystem.md](08-ecosystem.md)                     | Package registry, community, plugins, deployment, observability         |
| [09-stability-strategy.md](09-stability-strategy.md)   | Path to 1.0, compatibility guarantees, deprecation, LTS                 |
| [10-risk-analysis.md](10-risk-analysis.md)             | Risk identification and mitigation strategies                           |
| [11-timeline.md](11-timeline.md)                       | Realistic timeline for a small core team                                |

---

## Current Status

**Version:** 0.1 (Prototype)
**Phase:** Foundation complete; moving into core language stabilization.

The language already has a working tree-walking interpreter, HTTP server, SSR HTML rendering, struct/event system, lazy streams, and SQLite integration. The roadmap picks up from this baseline.

---

## Guiding Principles

1. **Zero ceremony** — Every feature must reduce boilerplate, never add it.
2. **Production before perfection** — Shipping working software beats exploring abstractions.
3. **Explicit over implicit** — Surprising magic is a bug, not a feature.
4. **The pit of success** — The easy path must be the correct path.
5. **No build step** — For the common case. Ryo runs directly.
