//! The formatter (task T-FE-07): the speed of laying out a program of many
//! items whose tree is there, 1 MiB of code and markup, once laid out already
//! and once with none of its indentation.
//!
//! It enforces the floor of the plan: on one core, each of the two texts must
//! reach 20 MiB/s when it is timed after a warm-up, or the binary panics and
//! `cargo bench` fails (the gate's `bench` job runs every benchmark target).
//!
//! The floor holds for programs of many items only (ruling D-121(1)). That the
//! time of a file which is one item grows no faster than its length is checked
//! by the long test `limits::speed` in `tests/fmt`.
//!
//! Run with `cargo bench -p ryo-syntax --bench fmt`.

#![forbid(unsafe_code)]

#[path = "../tests/fmt/program.rs"]
mod program;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_base::SourceDb;
use ryo_syntax::fmt::format_root;
use ryo_syntax::parse::decl;
use ryo_syntax::tree::SyntaxNode;
use std::hint::black_box;
use std::time::{Duration, Instant};

/// The least speed, in MiB of source per second on one core.
const FLOOR_MIB_PER_S: f64 = 20.0;

/// How long a text is formatted untimed before the floor is measured.
const WARM_UP: Duration = Duration::from_secs(1);

/// How many timed runs the floor takes the best of, after the warm-up.
const RUNS: usize = 50;

/// The least length of the laid out text.
const LENGTH: usize = 1024 * 1024;

/// The tree of `text`, a program without an error.
fn parse(text: &str) -> SyntaxNode {
    let mut db = SourceDb::new();
    let file = db.add("a.ryo", text).expect("a new name");
    let parse = decl::parse(text, file);
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    parse.syntax()
}

/// Lays out the tree of `root`.
fn format(root: &SyntaxNode) -> String {
    format_root(black_box(root)).expect("a program without an error")
}

/// Times the layout of `root` and panics below the floor: after [`WARM_UP`],
/// the best of [`RUNS`] counts, as in `benches/lex.rs`.
fn floor(name: &str, root: &SyntaxNode) {
    let warm = Instant::now();
    while warm.elapsed() < WARM_UP {
        black_box(format(root));
    }
    let mut best = f64::MAX;
    for _ in 0..RUNS {
        let start = Instant::now();
        black_box(format(root));
        best = best.min(start.elapsed().as_secs_f64());
    }
    let length = root.full_range().len();
    let speed = f64::from(length) / best / (1024.0 * 1024.0);
    eprintln!("fmt: {name}: {length} bytes, {speed:.1} MiB/s (floor {FLOOR_MIB_PER_S} MiB/s)");
    assert!(
        speed >= FLOOR_MIB_PER_S,
        "{name} is formatted at {speed:.1} MiB/s, below the floor of {FLOOR_MIB_PER_S}"
    );
}

fn formatting(c: &mut Criterion) {
    let laid_out = program::long(LENGTH);
    let mut group = c.benchmark_group("fmt");
    for (name, text) in [
        ("laid out", &laid_out),
        ("to lay out", &program::to_lay_out(LENGTH)),
    ] {
        let root = parse(text);
        // Both are the same program, so both give the text of the first.
        assert_eq!(format(&root).trim_end(), laid_out.trim_end());
        floor(name, &root);
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function(name, |b| b.iter(|| format(&root)));
    }
    group.finish();
}

criterion_group!(benches, formatting);
criterion_main!(benches);
