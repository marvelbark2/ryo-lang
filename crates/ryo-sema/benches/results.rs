//! The results and the links of a large program: twice as many of both take
//! about twice as long.
//!
//! There are 10,000 routes in 100 groups, each with an `if` of two results
//! that are converted by different rows, and 10,000 links to them, one to each
//! route, half of them with a value in it. Timed is what the two passes do to
//! the program, each by itself. Making it, copying it and dropping it is not
//! part of that, and neither is the table of the routes, which `routes`
//! measures.
//!
//! Other programs take time away and never give any, so the best run counts,
//! and a bound that is missed is measured again before it fails the bench.
//!
//! Run with `cargo bench -p ryo-sema --bench results`.

#![forbid(unsafe_code)]

#[path = "../tests/results_support.rs"]
mod support;

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_sema::hir::{ExprKind, Program};
use ryo_sema::web::{links, results};
use std::fmt::Write;
use std::thread::sleep;
use std::time::{Duration, Instant};
use support::{World, walked, world};

const ROUTES: usize = 10_000;
/// How many routes a group has, and how many links a function.
const IN_ONE: usize = 100;
/// How much longer twice as many may take.
const FACTOR: f64 = 3.0;
const RUNS: usize = 10;
const ATTEMPTS: usize = 4;
/// How long the machine gets between two attempts.
const PAUSE: Duration = Duration::from_secs(2);

/// The source of so many routes, with a link to each.
fn source(routes: usize) -> String {
    let mut text = String::from("fn page(n: int) -> html { <p>{n}</p> }\n");
    for group in 0..routes / IN_ONE {
        let _ = writeln!(text, "group \"/part{group}\" with {{ public: true }} {{");
        for n in 0..IN_ONE {
            let _ = writeln!(
                text,
                "  get \"/thing{n}/{{x}}\" (x: int) {{ if x > 1 {{ page(x) }} else {{ \"none\" }} }}"
            );
        }
        text.push_str("}\n");
        let _ = writeln!(text, "fn links{group}(x: int) -> [Path] {{ [");
        for n in 0..IN_ONE {
            let value = if n % 2 == 0 { "{x}" } else { "7" };
            let _ = writeln!(text, "  \"/part{group}/thing{n}/{value}?page=2\",");
        }
        text.push_str("] }\n");
    }
    text
}

/// A program at the two points at which this step has work.
struct Subject {
    before: World,
    /// After its results were converted.
    converted: Program,
}

fn subject(routes: usize) -> Subject {
    let before = world(&source(routes));
    let mut converted = before.program.clone();
    assert_eq!(results::convert(&mut converted), []);
    Subject { before, converted }
}

fn convert(subject: &Subject) -> (Duration, Program) {
    let mut program = subject.before.program.clone();
    let start = Instant::now();
    let reports = results::convert(&mut program);
    let taken = start.elapsed();
    assert_eq!(reports, []);
    (taken, program)
}

fn check(subject: &Subject) -> (Duration, Program) {
    let mut program = subject.converted.clone();
    let start = Instant::now();
    let reports = links::check(&mut program, &subject.before.routes, true, &|_| false);
    let taken = start.elapsed();
    assert_eq!(reports, []);
    (taken, program)
}

/// How many nodes of the two kinds a program has.
fn nodes(program: &Program) -> (usize, usize) {
    let (mut results, mut links) = (0, 0);
    for (_, body) in program.bodies().iter() {
        for (_, expr) in walked(body) {
            match expr.kind {
                ExprKind::ResultConversion(_) => results += 1,
                ExprKind::Link { .. } => links += 1,
                _ => {}
            }
        }
    }
    (results, links)
}

type Pass = fn(&Subject) -> (Duration, Program);

/// The best of some runs.
fn best(subject: &Subject, pass: Pass) -> Duration {
    let runs = (0..RUNS).map(|_| pass(subject).0);
    runs.min().unwrap_or_default()
}

/// Whether the bound holds for a pass.
fn is_in_time(name: &str, pass: Pass, small: &Subject, large: &Subject) -> bool {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            sleep(PAUSE);
        }
        let (one, two) = (best(small, pass), best(large, pass));
        let factor = two.as_secs_f64() / one.as_secs_f64();
        eprintln!(
            "{name}: {ROUTES} routes and links: {one:?}; {}: {two:?}, factor {factor:.2} (at \
             most {FACTOR})",
            2 * ROUTES
        );
        if factor <= FACTOR {
            return true;
        }
    }
    false
}

fn passes(c: &mut Criterion) {
    let (small, large) = (subject(ROUTES), subject(2 * ROUTES));
    for (subject, count) in [(&small, ROUTES), (&large, 2 * ROUTES)] {
        assert_eq!(nodes(&check(subject).1), (2 * count, count));
        assert_eq!(nodes(&convert(subject).1), (2 * count, 0));
    }
    let all: [(&str, Pass); 2] = [("convert", convert), ("check", check)];
    for (name, pass) in all {
        assert!(
            is_in_time(name, pass, &small, &large),
            "{name} takes too long"
        );
    }

    let mut group = c.benchmark_group("results");
    group.sample_size(10);
    for (name, pass) in all {
        for (subject, count) in [(&small, ROUTES), (&large, 2 * ROUTES)] {
            group.bench_function(format!("{name}/{count}"), |b| {
                b.iter_custom(|times| (0..times).map(|_| pass(subject).0).sum());
            });
        }
    }
    group.finish();
}

criterion_group!(benches, passes);
criterion_main!(benches);
