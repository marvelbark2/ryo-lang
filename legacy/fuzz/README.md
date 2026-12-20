# Ryo fuzzing

Fuzz targets driven by `cargo-fuzz` + libFuzzer. See the roadmap items
#51–#54 in `roadmap/before_prod.md`.

## Install

    cargo install cargo-fuzz

## Targets

| Target           | Roadmap | Exercises                                          |
| ---------------- | ------- | -------------------------------------------------- |
| `parser`         | #51     | `lexer::lex_all` → `parser::Parser::parse_program` |
| `runtime`        | #52     | parser → optimizer → resolver                      |
| `http_multipart` | #53     | `server::multipart::parse_multipart`               |
| `http_query`     | #53     | `server::query::{parse_query, extract_path_params}`|
| `websocket`      | #54     | WS accept-key derivation + UTF-8 text-frame gate   |

## Running

    cargo +nightly fuzz run parser
    cargo +nightly fuzz run runtime -- -max_total_time=60
    cargo +nightly fuzz run http_multipart -- -max_len=4096
    cargo +nightly fuzz run http_query
    cargo +nightly fuzz run websocket

Each run persists its corpus under `fuzz/corpus/<target>/` and any crash
inputs under `fuzz/artifacts/<target>/`. CI runs a short smoke build of
every target (see `.github/workflows/ci.yml` → `fuzz-build`) but does
not execute the fuzzers — actual fuzzing is a release-gate manual step.

## Reproducing a crash

    cargo +nightly fuzz run parser fuzz/artifacts/parser/crash-<hash>

## Minimizing a crash

    cargo +nightly fuzz tmin parser fuzz/artifacts/parser/crash-<hash>
