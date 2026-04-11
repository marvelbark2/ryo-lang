# Source of Truth

This project has multiple documentation surfaces, and they do not always update at the same speed.

When there is a mismatch, use this precedence order:

1. `tests/` — Rust unit and integration tests are the primary executable contract.
2. `ryo_test_files/` — end-to-end `.ryo` scenarios are the practical language behavior reference.
3. `docs/` — conceptual and planning documentation; helpful, but can lag.

## Why This Exists

Ryo is evolving quickly. Feature behavior often lands in runtime + tests before all prose docs are refreshed.

## Contributor Workflow

When changing behavior:

1. Update or add tests under `tests/`.
2. Add or update a matching scenario in `ryo_test_files/` when relevant.
3. Update the corresponding docs page in `docs/` in the same change.
4. Run the test suite before merging.

## Reader Workflow

If you are unsure whether a doc statement is current:

1. Search `tests/` for the feature behavior.
2. Check `ryo_test_files/` for a runnable example.
3. Use `docs/` for explanation and rationale.

This keeps docs useful without treating stale prose as a blocker for real behavior.
