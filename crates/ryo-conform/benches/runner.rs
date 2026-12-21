//! The runner's own cost per case. The budget is 5 ms per case (T-CF-01).
//!
//! Two groups:
//!
//! * `samples`: loading, running against the implementer's test double
//!   (`tests/common/`), comparing, and building the report, for the four
//!   sample cases of `tests/cases/`;
//! * `noop`: the same stages over 200 generated cases (50 of each kind, of a
//!   realistic size) against a driver that does no work at all
//!   (`tests/support/`, `Noop`), so that nearly all the time measured is the
//!   runner's; and one case of each kind run alone in every mode. Divide a
//!   whole-suite time by 200 for the cost per case. `tests/overhead.rs`
//!   asserts the budget in a release build.
//!
//! ```text
//! cargo bench -p ryo-conform --bench runner
//! ```

use criterion::{Criterion, black_box, criterion_group, criterion_main};
use ryo_conform::case::{Kind, ModeSet, RunOptions, Suite, run_case, run_suite};
use ryo_conform::report::Report;

#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/support/mod.rs"]
mod support;

fn samples(c: &mut Criterion) {
    let registry = common::registry();
    let root = common::samples();
    let driver = common::FakeDriver::default();
    let options = RunOptions::default();
    let suite = Suite::load(&root, &registry).expect("the samples load");
    assert_eq!(suite.cases.len(), 4, "the four sample cases");
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);

    // Per case: divide by the number of cases (4).
    c.bench_function("load 4 sample cases", |b| {
        b.iter(|| Suite::load(black_box(&root), &registry).expect("the samples load"));
    });
    c.bench_function("run 4 sample cases in 4 modes", |b| {
        b.iter(|| run_suite(black_box(&suite), &driver, &options));
    });
    let results = run_suite(&suite, &driver, &options);
    assert!(results.iter().all(|r| r.passed()), "{results:#?}");
    c.bench_function("report of 4 cases over the registry", |b| {
        b.iter(|| {
            Report::new(&registry, black_box(&suite), ModeSet::ALL, Some(&results)).to_json()
        });
    });
    c.bench_function("load, run and report 4 sample cases", |b| {
        b.iter(|| {
            let suite = Suite::load(&root, &registry).expect("the samples load");
            let results = run_suite(&suite, &driver, &options);
            Report::new(&registry, &suite, ModeSet::ALL, Some(&results))
        });
    });
}

fn noop(c: &mut Criterion) {
    let registry = support::registry();
    let dir = tempfile::tempdir().expect("a temporary directory");
    let n = support::write_overhead_suite(dir.path(), 50);
    let root = dir.path().to_path_buf();
    let driver = support::Noop::new();
    let options = RunOptions::default();
    let suite = Suite::load(&root, &registry).expect("the generated cases load");
    assert_eq!(suite.cases.len(), n);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let results = run_suite(&suite, &driver, &options);
    assert!(
        results.iter().all(|r| r.passed()),
        "every generated case passes against the no-op driver"
    );

    let mut g = c.benchmark_group("noop driver, 200 cases");
    g.bench_function("load", |b| {
        b.iter(|| Suite::load(black_box(&root), &registry).expect("load"));
    });
    g.bench_function("run in 4 modes", |b| {
        b.iter(|| run_suite(black_box(&suite), &driver, &options));
    });
    g.bench_function("report as JSON", |b| {
        b.iter(|| {
            Report::new(&registry, black_box(&suite), ModeSet::ALL, Some(&results)).to_json()
        });
    });
    g.bench_function("load, run and report", |b| {
        b.iter(|| {
            let suite = Suite::load(&root, &registry).expect("load");
            let results = run_suite(&suite, &driver, &options);
            Report::new(&registry, &suite, ModeSet::ALL, Some(&results)).to_json()
        });
    });
    g.finish();

    let mut g = c.benchmark_group("noop driver, one case in 4 modes");
    for kind in [Kind::Accept, Kind::Reject, Kind::Vectors, Kind::Script] {
        let case = suite
            .cases
            .iter()
            .find(|c| c.kind() == kind)
            .expect("a case of each kind");
        g.bench_function(kind.name(), |b| {
            b.iter(|| run_case(black_box(case), &driver, ModeSet::ALL));
        });
    }
    g.finish();
}

criterion_group!(benches, samples, noop);
criterion_main!(benches);
