# Source of Truth

Ryo 1.0 has one source of truth: the Ryo language specification. Everything
else in this repository either derives from it, tests against it, or explains
it.

## Precedence

When two sources disagree, the higher one is right:

1. **The specification** of Ryo 1.0. It is the language contract for the
   compiler, the runtimes, the library, the tools and this documentation. In
   a conflict with a document, a test or the code, the specification wins
   and the other side is changed.
2. **The rule registry**, `spec/rules.json`. It is generated from the
   specification and gives every rule of §1 to §29 an identifier. It says
   nothing the specification does not; if the two disagree the registry is
   stale, and `--check` (below) says so.
3. **The conformance suite and the tests of the 1.0 workspace** (`crates/`,
   and `conformance/` as it lands). They are the executable evidence that the
   implementation follows the specification. They are written from the
   specification's text, and a test that disagrees with it is a wrong test.
4. **`docs/`**: explanation and design history. It can lag and never
   overrides the three above. Most pages here describe Ryo 0.1.
5. **`legacy/`**: the frozen Ryo 0.1 implementation, with its own tests. They
   describe 0.1 only, not the 1.0 language.

## Where the specification lives

By owner decision OD-1 the specification is **not tracked** in this
repository. It lives at `.local/ryo-language-specification.md`, relative to the
repository root, outside version control.

The version that the repository refers to is fixed by the `spec_sha256` field
of `spec/rules.json`: the SHA-256 of the specification file the registry was
generated from. A copy of the specification with another hash is a different
version. `spec/rules.json` is the only tracked file derived from the
specification, and it holds identifiers and hashes, no specification text.

## Regenerating and checking

From the repository root:

```sh
# Write spec/rules.json, plus the untracked grammar and text sidecar.
cargo run -p xtask --bin spec-rules -- .local/ryo-language-specification.md \
    --grammar .local/ryo-grammar.ebnf --text .local/rules-text.json

# Write nothing; fail if spec/rules.json is missing or stale.
cargo run -p xtask --bin spec-rules -- .local/ryo-language-specification.md --check
```

The grammar (the `ebnf` blocks of §2 and §3) is not tracked either; it is
regenerated into `.local/ryo-grammar.ebnf` by the first command.
[`spec/README.md`](../spec/README.md) describes the identifiers, the formats
and what to do when the specification changes.

## Citing rules

Code, tests, conformance cases and diagnostic codes cite a rule by its
identifier, as in `R-12.10-1`, `R-17.8-T2-3` or `G-route_decl`. They never
cite a line number, and they do not copy the specification's text. The
section-and-item form `§12.5(3)` is the same rule as `R-12.5-3`, except in
the two sections where a numbered list restarts (§2.7 and §2.10): there the
identifier counts items by position in the section, so cite by identifier.

## Contributor workflow

When changing behaviour:

1. Find the rule in the specification and its identifier in
   `spec/rules.json`.
2. Write the test or conformance case from the specification's text first,
   naming the identifier.
3. Implement until it passes.
4. If the rule seems contradictory, ambiguous or unimplementable, record it as
   a specification issue with its interim behaviour. Do not decide it silently
   in code. The specification changes only through its own process.

When the specification changes, regenerate `spec/rules.json`, review its diff
(a changed `text_sha256` is a changed rule), update the cases and codes that
cite an affected identifier, and commit them together.
