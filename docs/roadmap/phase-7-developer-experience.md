# Phase 7 — Developer Experience

> Status: In progress
> Priority: P1/P3
> Goal: Fast feedback and clear diagnostics so language features feel easy in daily use.

## Already Strong

- Broad automated test coverage across lexer/parser/runtime/server/HTML/VM.
- Structured compile-time errors with source spans in core pipelines.

## Highest-Value Next Steps

1. Diagnostic UX pass
- Unify error formatting across lexer/parser/resolver/runtime.
- Ensure every error includes file, line, and actionable hint where possible.

2. Formatting tool (`ryo fmt`)
- Stable formatter output to reduce style churn.
- `--check` mode for CI.

3. Dev server reload workflow
- Safe reload on file changes with atomic swap:
  - load new version on success
  - keep old version running on compile failure

4. Editor support baseline
- Syntax highlighting and snippets (minimum).
- LSP diagnostics and go-to-definition as follow-up.

5. CLI ergonomics
- Consistent subcommands and error messages.
- Better trace/debug flags for runtime and streaming behavior.

## Risks

- Feature velocity outrunning diagnostic quality.
- Hot reload introducing state inconsistency if not atomic.
- Formatter churn without stable style contract.

## Acceptance Criteria

- Common failures produce concise, location-rich diagnostics.
- `ryo fmt` is deterministic and CI-friendly.
- Reload workflow is reliable under syntax/runtime errors.
- Basic editor integration is documented and usable.

## Out of Scope

- Full IDE parity with mature language ecosystems in one phase.
