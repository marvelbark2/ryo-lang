#!/usr/bin/env bash
# Coverage threshold gate (roadmap #47).
#
# Runs `cargo llvm-cov` and fails if line coverage drops below
# $MIN_COVERAGE (default 70).
set -euo pipefail

MIN_COVERAGE=${MIN_COVERAGE:-70}

if ! cargo llvm-cov --version >/dev/null 2>&1; then
    echo "==> installing cargo-llvm-cov"
    cargo install cargo-llvm-cov --locked
fi

echo "==> running cargo llvm-cov"
# --summary-only keeps the output short; --fail-under-lines applies
# the threshold and exits non-zero on regression (llvm-cov ≥ 0.6).
cargo llvm-cov --all-features --workspace \
    --ignore-filename-regex '(tests/|fuzz/|benches/)' \
    --summary-only \
    --fail-under-lines "$MIN_COVERAGE"
