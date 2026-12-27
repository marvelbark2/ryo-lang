# Diagnostic code registry

Every diagnostic code is declared here, once, with the identifier of the
specification rule it stands for (§29.1(2), §1.3(1)). The build of `ryo-base`
turns these files into the constants of `ryo_base::codes`, so code sites
write `codes::SRC0001` and a misspelt code does not compile.

## Format

One file per area, `codes/<area>.toml`:

```toml
[[code]]
id = "LEX0001"          # three upper-case ASCII letters, then four digits
rule = "R-2.1-1"        # an id of spec/rules.json; mandatory
severity = "error"      # error | warning
title = "invalid UTF-8 in a source file"
```

- Every code of a file uses the same three letters, and no two files use the
  same letters, so areas worked on in parallel never collide.
- `rule` is mandatory and must be an id of `spec/rules.json` (any kind:
  `R-<section>-<n>`, `R-<section>-T<t>-<r>`, `R-<section>-P<p>` or
  `G-<production>`).
- `severity` is the code's only severity: a diagnostic takes it from its code.
- `title` is one line. It documents the code; the message a diagnostic shows
  is written at the call site and its wording is implementation-defined (§1.3).
- Unknown keys are rejected.
- A file may hold no entries.

## Checks

- The build fails, listing every problem, when a file is not valid TOML, has
  an unknown key, or breaks a rule above that needs no specification: a code
  without a rule, a malformed id or rule, a duplicate id, a bad severity or
  title, mixed or reused area letters.
- The test `registry_check_against_spec_rules_json` (in
  `crates/ryo-base/tests/registry_check.rs`) also requires every rule to be an
  id of `spec/rules.json`. It fails, saying so, when that file is missing.

## Areas

| Letters | File | Holds |
|---|---|---|
| `SRC` | `base.toml` | Source text as loaded by `ryo-base`: invalid UTF-8 (§2.1(1)), a file longer than the implementation's limit (§1.4) |
| `CFG` | `cfg.toml` | `ryo.toml` as read by `ryo_driver::config` (§25.2, §25.5): the file as a whole, invalid and missing values by row of §25.2's table, readings of open points (T-TL-02; startup failures of §25.3 in T-TL-06) |
| `LEX` | `lex.toml` | Lexical structure as read by `ryo_syntax::lex` (§2.1 to §2.8, §2.10): what the characters alone decide (T-FE-02) |
| `PAR` | `par.toml` | What every part of the grammar reports (§3), and the rules of §1 and §2 that only the grammar can check |
| `PDC` | `pdc.toml` | Declarations and types (§3.2 to §3.4) as read by `ryo_syntax::parse::{decl, types}` (T-FE-03) |
| `PEX` | `pex.toml` | Statements, expressions and patterns (§3.5, §3.6, §3.8 to §3.10) as read by `ryo_syntax::parse::{stmt, expr, pattern}` (T-FE-04) |
| `PMK` | `pmk.toml` | Markup (§3.7) as read by `ryo_syntax::parse::markup` (T-FE-05) |
| `NAM` | `nam.toml` | Packages, modules, names and visibility (§4, and what §2, §7 and §11 say of names) as resolved by `ryo_sema::{package, names}` (T-SE-02) |
| `TYP` | `typ.toml` | Declared types and written types (§5, and the rules of §1 to §3, §6 and §21 that a type or its header breaks) as read by `ryo_sema::decl` (T-SE-03) |
| `ERR` | `err.toml` | Errors and what throws them (§9, and the limit of §1.4 on error types) as checked by `ryo_sema::errors` (T-SE-06) |
| `EFF` | `eff.toml` | Effects, contexts that read each other and calls that do nothing (§7.2, §10 to §12) as checked by `ryo_sema::effects` (T-SE-07) |
| `RTE` | `rte.toml` | Headers of routes and groups, with paths and options (§12.1 to §12.4, §12.8, §14.9, and the limit of §1.4 on the segments of a path), as checked by `ryo_sema::web::routes` (T-WB-01) |
| `RSP` | `rsp.toml` | What a route gives back, and paths and addresses in a program (§13.1, §13.2, §13.5, and what §6.1 says of secrets), as checked by `ryo_sema::web::{results, links}` (T-WB-03) |
| `DEP` | `dep.toml` | The packages that a package depends on (§25.5, and what §4.3 and the limits of §1.4 say of them), as found, verified and loaded by `ryo_driver::deps` (T-TL-16) |

A task that adds `codes/<area>.toml` does not edit this README: it names the
area's letters and file in its report, and the integrator adds the row to the
table above.

## Limits documented by `ryo-base`

A source file may hold at most 4 GiB − 1 bytes of text (§1.4 requires at
least 4 MiB); a longer file is rejected with `SRC0002`.
