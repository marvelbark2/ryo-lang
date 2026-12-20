//! Benchmarks for the T-G-06 bound (rendering 10,000 diagnostics takes at
//! most 50 ms) and for the hot paths the rest of the front end leans on.
//!
//! Run with `cargo bench -p ryo-base --bench render`.

#![forbid(unsafe_code)]

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use ryo_base::{
    Diagnostic, Edit, Encoding, Fix, Interner, LineIndex, Position, SourceDb, Span, TextRange,
    codes, render,
};
use std::hint::black_box;

/// A source of `lines` lines, mostly ASCII with some non-ASCII text, and
/// 10,000 diagnostics spread over it: one in ten has a related range, one in
/// five a hint, one in twenty a fix.
fn fixture(lines: usize) -> (SourceDb, Vec<Diagnostic>) {
    let mut text = String::new();
    for i in 0..lines {
        if i % 7 == 0 {
            text.push_str(&format!("    let café_{i} = \"naïve €{i}\" // ünïcode\n"));
        } else {
            text.push_str(&format!(
                "    let value_{i} = compute(value_{}, {i}) + 1\n",
                i / 2
            ));
        }
    }
    let mut db = SourceDb::new();
    let file = db.add("src/main.ryo", text).expect("fixture file");
    let source = db.file(file);
    let mut diagnostics = Vec::with_capacity(10_000);
    for i in 0..10_000u32 {
        let line = (i * 7919) % (lines as u32);
        let range = source.line_index().line_range(line).expect("line");
        let start = range.start() + 4;
        let span = Span::new(file, TextRange::new(start, (start + 9).min(range.end())));
        let code = if i % 2 == 0 {
            codes::SRC0001
        } else {
            codes::SRC0002
        };
        let mut d = Diagnostic::new(
            code,
            span,
            format!("value {i} is not what this place needs"),
        );
        if i % 10 == 0 {
            let other = source
                .line_index()
                .line_range((line + 3) % lines as u32)
                .expect("line");
            d = d.with_related(
                Span::new(file, TextRange::at(other.start() + 4, 3)),
                "declared here",
            );
        }
        if i % 5 == 0 {
            d = d.with_hint("write the value with its unit");
        }
        if i % 20 == 0 {
            d = d.with_fix(Fix::automatic(
                "add the unit",
                vec![Edit::insert(file, span.end(), "ms")],
            ));
        }
        diagnostics.push(d);
    }
    (db, diagnostics)
}

fn rendering(c: &mut Criterion) {
    let (db, diagnostics) = fixture(5_000);
    let mut group = c.benchmark_group("render_10k");
    group.throughput(Throughput::Elements(diagnostics.len() as u64));
    group.bench_function("terminal_plain", |b| {
        let mut out = String::with_capacity(4 << 20);
        b.iter(|| {
            out.clear();
            render::render_terminal_all(
                &mut out,
                &db,
                &diagnostics,
                render::TerminalOptions::plain(),
            )
            .expect("write to String");
            black_box(out.len())
        });
    });
    group.bench_function("terminal_color", |b| {
        let mut out = String::with_capacity(4 << 20);
        b.iter(|| {
            out.clear();
            render::render_terminal_all(
                &mut out,
                &db,
                &diagnostics,
                render::TerminalOptions::colored(),
            )
            .expect("write to String");
            black_box(out.len())
        });
    });
    group.bench_function("json", |b| {
        let mut out = String::with_capacity(8 << 20);
        b.iter(|| {
            out.clear();
            render::render_json(&mut out, &db, &diagnostics).expect("write to String");
            black_box(out.len())
        });
    });
    group.finish();
}

fn line_index(c: &mut Criterion) {
    let (db, _) = fixture(25_000);
    let text = db.iter().next().expect("file").text().to_owned();
    let mut group = c.benchmark_group("line_index");
    group.throughput(Throughput::Bytes(text.len() as u64));
    group.bench_function("build", |b| {
        b.iter(|| black_box(LineIndex::new(black_box(&text))))
    });
    let index = LineIndex::new(&text);
    let offsets: Vec<u32> = (0..10_000u32)
        .map(|i| index.floor_char_boundary((i * 104_729) % index.len()))
        .collect();
    group.throughput(Throughput::Elements(offsets.len() as u64));
    group.bench_function("utf16_round_trip_10k", |b| {
        b.iter(|| {
            for &o in &offsets {
                let p: Position = index.position(o, Encoding::Utf16).expect("boundary");
                black_box(index.offset(p, Encoding::Utf16).expect("position"));
            }
        });
    });
    group.finish();
}

fn interner(c: &mut Criterion) {
    let words: Vec<String> = (0..100_000)
        .map(|i| format!("identifier_{}", i % 20_000))
        .collect();
    let mut group = c.benchmark_group("interner");
    group.throughput(Throughput::Elements(words.len() as u64));
    group.bench_function("intern_100k_20k_distinct", |b| {
        b.iter_batched(
            Interner::new,
            |mut interner| {
                for w in &words {
                    black_box(interner.intern(w));
                }
                interner
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

criterion_group!(benches, rendering, line_index, interner);
criterion_main!(benches);
