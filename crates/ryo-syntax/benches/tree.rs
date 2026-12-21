//! Building trees (task T-FE-01): the time to build the tree of the corpus
//! of hand-written declarations, and its memory against the budget of the
//! plan (at most 3 times the source), printed once. The memory bound itself
//! is asserted by `tests/memory.rs`.
//!
//! It also enforces a floor: a walk over every element without cursors
//! ([`SyntaxNode::preorder`]), timed after a warm-up, must read at least
//! 100 MiB/s of source, or the binary panics and `cargo bench` fails (the
//! gate's `bench` job runs every benchmark target). The formatter (T-FE-07, at least 20 MiB/s) and
//! the other whole-tree readers rely on it. The walk through cursors is
//! timed (`tree/walk_cursors`) but has no floor.
//!
//! Run with `cargo bench -p ryo-syntax --bench tree`. The black-box
//! benchmark (`blackbox/`) runs in the same binary.

#![forbid(unsafe_code)]

mod blackbox;
#[path = "../tests/common/mod.rs"]
mod common;

use criterion::{BatchSize, Criterion, Throughput, criterion_group, criterion_main};
use ryo_syntax::tree::{GreenBuilder, SyntaxNode, WalkEvent};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// The least speed, in MiB of source per second, of a walk over every
/// element without cursors, in a release build.
const WALK_FLOOR_MIB_PER_S: f64 = 100.0;

/// How long the walk runs untimed before the floor is measured.
const WALK_WARM_UP: Duration = Duration::from_secs(2);

/// How many timed walks the floor takes the best of, after the warm-up.
const WALK_RUNS: usize = 200;

/// Reads every element of the tree without cursors and returns the bytes of
/// token text seen.
fn walk(root: &SyntaxNode) -> u64 {
    let mut covered = 0u64;
    for e in root.preorder() {
        if let WalkEvent::Token { range, .. } = e {
            covered += u64::from(range.len());
        }
    }
    covered
}

/// Times the walk and panics below the floor. The walk first runs untimed
/// for [`WALK_WARM_UP`], then the best of [`WALK_RUNS`] timed walks counts.
/// Timed at once, the figure was about 455 MiB/s in every run, and not
/// because of other work on the machine: straight after the benchmarks
/// before it, the first walks run that slowly, while the same walk run
/// alone, or after half a second of walking, reads about 750 MiB/s, as
/// `tree/walk_preorder` does.
fn walk_floor(root: &SyntaxNode) {
    let text = root.tree().text_len() as f64;
    let warm = Instant::now();
    while warm.elapsed() < WALK_WARM_UP {
        black_box(walk(black_box(root)));
    }
    let mut best = f64::MAX;
    for _ in 0..WALK_RUNS {
        let start = Instant::now();
        black_box(walk(black_box(root)));
        best = best.min(start.elapsed().as_secs_f64());
    }
    let speed = text / best / (1024.0 * 1024.0);
    eprintln!(
        "tree: walk without cursors at {speed:.0} MiB/s (floor {WALK_FLOOR_MIB_PER_S} MiB/s)"
    );
    assert!(
        speed >= WALK_FLOOR_MIB_PER_S,
        "a walk without cursors reads {speed:.1} MiB/s, below the floor of {WALK_FLOOR_MIB_PER_S}"
    );
}

fn building(c: &mut Criterion) {
    let (text, steps) = common::corpus(64);
    let elements = steps
        .iter()
        .filter(|s| !matches!(s, common::Step::Finish))
        .count();
    {
        let mut b = GreenBuilder::with_capacity(text.len(), elements);
        common::replay(&mut b, &text, &steps);
        let tree = b.finish();
        eprintln!(
            "tree: {} bytes of text, {elements} elements, {} bytes held = {:.3} times the text (budget 3)",
            text.len(),
            tree.heap_bytes(),
            tree.heap_bytes() as f64 / text.len() as f64
        );
    }
    let mut group = c.benchmark_group("tree");
    group.throughput(Throughput::Bytes(text.len() as u64));
    group.bench_function("build_reserved", |b| {
        b.iter(|| {
            let mut builder = GreenBuilder::with_capacity(text.len(), elements);
            common::replay(&mut builder, black_box(&text), &steps);
            builder.finish()
        });
    });
    // The same tree built by the parser core, driven like a grammar over a
    // lexer double (`tests/common/grammar.rs`); the lexer's tokens are made
    // before the clock starts.
    let gsteps = common::grammar_steps(&steps);
    let lexer = common::grammar::Lexer::new(&text, &gsteps);
    group.bench_function("parse", |b| {
        b.iter_batched(
            || lexer.clone(),
            |lx| common::grammar::drive_with(lx, &text, &gsteps).0.finish(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("build_growing", |b| {
        b.iter(|| {
            let mut builder = GreenBuilder::new();
            common::replay(&mut builder, black_box(&text), &steps);
            builder.finish()
        });
    });
    let mut builder = GreenBuilder::with_capacity(text.len(), elements);
    common::replay(&mut builder, &text, &steps);
    let tree = builder.finish();
    let root = SyntaxNode::new_root(tree.clone());
    walk_floor(&root);
    group.bench_function("walk_and_print", |b| {
        b.iter(|| SyntaxNode::new_root(black_box(tree.clone())).print().len());
    });
    group.bench_function("walk_preorder", |b| {
        b.iter(|| walk(black_box(&root)));
    });
    group.bench_function("walk_cursors", |b| {
        b.iter(|| {
            let mut covered = 0u64;
            for e in black_box(&root).descendants_with_tokens() {
                if let Some(t) = e.as_token() {
                    covered += u64::from(t.text_range().len());
                }
            }
            covered
        });
    });
    group.finish();
}

criterion_group!(benches, building, blackbox::bench);
criterion_main!(benches);
