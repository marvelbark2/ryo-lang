//! The black-box benchmark of task T-FE-01, written from the plan's Bench
//! line ("building a tree costs at most 3× the source in memory") and run as
//! part of the `tree` bench (`cargo bench -p ryo-syntax --bench tree`).
//!
//! It generates a file of 1 MiB with the black-box cases' generator
//! (`tests/blackbox/generate.rs`: the hand-built declaration, type,
//! statement, match and component trees repeated, with functions of
//! generated expressions between them), prints the tree's memory against
//! the text once, and times building it (room reserved, as the parser core
//! does, and growing), walking every element, printing it, and looking up
//! tokens by offset across the file.

#![allow(dead_code)]

#[path = "../../tests/blackbox/fixtures.rs"]
mod fixtures;
#[path = "../../tests/blackbox/generate.rs"]
mod generate;
#[path = "../../tests/blackbox/support.rs"]
mod support;

use crate::common::grammar::{self, Lexer, drive_with};
use criterion::{BatchSize, Criterion, Throughput};
use ryo_syntax::tree::SyntaxNode;
use std::hint::black_box;

/// The black-box group: `blackbox/*`.
pub fn bench(c: &mut Criterion) {
    let s = generate::generate(1024 * 1024, 2024);
    let text = s.text.len();
    let tree = s.build(true);
    eprintln!(
        "blackbox: {text} bytes of text, {} elements, {} bytes held = {:.3} times the text (budget 3)",
        tree.element_count(),
        tree.heap_bytes(),
        tree.heap_bytes() as f64 / text as f64
    );
    let root = SyntaxNode::new_root(tree);
    let mut g = c.benchmark_group("blackbox");
    g.throughput(Throughput::Bytes(text as u64));
    g.sample_size(20);
    g.bench_function("build_reserved", |b| b.iter(|| black_box(s.build(true))));
    g.bench_function("build_growing", |b| b.iter(|| black_box(s.build(false))));
    // Through the parser core, driven like a grammar (`tests/common/grammar.rs`).
    let steps = grammar_steps(&s);
    let lexer = Lexer::new(&s.text, &steps);
    g.bench_function("parse", |b| {
        b.iter_batched(
            || lexer.clone(),
            |lx| drive_with(lx, &s.text, &steps).0.finish(),
            BatchSize::LargeInput,
        )
    });
    g.bench_function("walk", |b| {
        b.iter(|| {
            let mut covered = 0u64;
            for e in root.descendants_with_tokens() {
                covered += u64::from(e.text_range().len());
            }
            black_box(covered)
        })
    });
    g.bench_function("print", |b| b.iter(|| black_box(root.print())));
    let offsets: Vec<u32> = (0..256).map(|i| (text as u64 * i / 256) as u32).collect();
    g.throughput(Throughput::Elements(offsets.len() as u64));
    g.bench_function("token_at_offset_x256", |b| {
        b.iter(|| {
            for &o in &offsets {
                black_box(root.token_at_offset(o));
            }
        })
    });
    g.finish();
}

/// The steps of `s` in the form the grammar-like driver reads.
fn grammar_steps(s: &generate::Stream) -> Vec<grammar::Step> {
    s.steps
        .iter()
        .map(|step| match *step {
            generate::Step::Start(k) => grammar::Step::Start(k),
            generate::Step::Finish => grammar::Step::Finish,
            generate::Step::Tok(k, gap, len) => grammar::Step::Tok(k, gap, len),
        })
        .collect()
}
