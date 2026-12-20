//! Criterion bench for the bound of task T-G-06: rendering 10,000 diagnostics
//! takes at most 50 ms. It measures the workload of
//! `tests/common/bb_render_load.rs`, which the timing test
//! `tests/bb_render_budget.rs` holds to the bound.
//!
//! Run with `cargo bench -p ryo-base --bench bb_render_10k`.

#![forbid(unsafe_code)]

#[path = "../tests/common/bb_render_load.rs"]
mod bb_render_load;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_base::render::{TerminalOptions, render_json, render_terminal_all};
use std::hint::black_box;

fn rendering(c: &mut Criterion) {
    let (db, diagnostics) = bb_render_load::workload();
    let mut group = c.benchmark_group("bb_render_10k");
    group.throughput(Throughput::Elements(diagnostics.len() as u64));
    for (name, options) in [
        ("terminal_plain", TerminalOptions::plain()),
        ("terminal_colour", TerminalOptions::colored()),
    ] {
        group.bench_function(name, |b| {
            let mut out = String::with_capacity(16 << 20);
            b.iter(|| {
                out.clear();
                render_terminal_all(&mut out, &db, black_box(&diagnostics), options)
                    .expect("a String never fails");
                out.len()
            });
        });
    }
    group.bench_function("json", |b| {
        let mut out = String::with_capacity(16 << 20);
        b.iter(|| {
            out.clear();
            render_json(&mut out, &db, black_box(&diagnostics)).expect("a String never fails");
            out.len()
        });
    });
    group.finish();
}

criterion_group!(benches, rendering);
criterion_main!(benches);
