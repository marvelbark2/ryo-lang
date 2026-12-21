//! The runner's own overhead is at most 5 ms for each case (T-CF-01,
//! "Bench"), measured against a driver that does no work ([`support::Noop`])
//! so that what is timed is the runner: loading and validating the case,
//! running it in every mode with all its comparisons, and its share of the
//! report.
//!
//! Timing means nothing in a debug build, so the test is ignored there:
//!
//! ```text
//! cargo test --release -p ryo-conform --test overhead
//! ```

mod support;

use std::time::{Duration, Instant};

use ryo_conform::case::{Kind, ModeSet, RunOptions, Suite, run_case, run_suite};
use ryo_conform::report::Report;
use support::{Noop, all_modes, details, outcomes, registry, write_overhead_suite};

const BUDGET: Duration = Duration::from_millis(5);
const PER_KIND: usize = 50;
const ROUNDS: usize = 5;

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is meaningful only in release: cargo test --release -p ryo-conform --test overhead"
)]
fn the_runner_costs_at_most_5_ms_per_case_against_a_no_op_driver() {
    let reg = registry();
    let dir = tempfile::tempdir().expect("a temporary directory");
    let n = write_overhead_suite(dir.path(), PER_KIND);
    let driver = Noop::new();
    let options = RunOptions::default(); // one thread: the cost of one case

    // First, every case must pass in every mode: otherwise a short cut of the
    // runner (a mode not run, a step not compared) would be timed instead.
    let suite = Suite::load(dir.path(), &reg).expect("walk");
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    assert_eq!(suite.cases.len(), n);
    let results = run_suite(&suite, &driver, &options);
    for r in &results {
        assert_eq!(
            outcomes(r),
            all_modes("passed"),
            "{}: {}",
            r.case,
            details(r)
        );
    }
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(report.passed(), "{}", report.to_text());

    // The whole of a suite run, best of several rounds (other builds share
    // the machine).
    let mut best = Duration::MAX;
    let mut best_parts = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
    for _ in 0..ROUNDS {
        let t0 = Instant::now();
        let suite = Suite::load(dir.path(), &reg).expect("walk");
        let t1 = Instant::now();
        let results = run_suite(&suite, &driver, &options);
        let t2 = Instant::now();
        let json = Report::new(&reg, &suite, ModeSet::ALL, Some(&results)).to_json();
        let t3 = Instant::now();
        assert!(!json.is_empty());
        if t3 - t0 < best {
            best = t3 - t0;
            best_parts = (t1 - t0, t2 - t1, t3 - t2);
        }
    }
    let per_case = best / u32::try_from(n).expect("small");
    eprintln!(
        "{n} cases: load {:?}, run (4 modes) {:?}, report {:?}; {per_case:?} per case",
        best_parts.0, best_parts.1, best_parts.2
    );
    assert!(
        per_case <= BUDGET,
        "the runner costs {per_case:?} per case, over the budget of {BUDGET:?}"
    );

    // Each kind on its own: the mean cost of running one case of the kind in
    // every mode, best of several rounds.
    for kind in [Kind::Accept, Kind::Reject, Kind::Vectors, Kind::Script] {
        let of_kind: Vec<_> = suite.cases.iter().filter(|c| c.kind() == kind).collect();
        assert_eq!(of_kind.len(), PER_KIND, "{kind}");
        let mut best = Duration::MAX;
        for _ in 0..ROUNDS {
            let t = Instant::now();
            for case in &of_kind {
                let r = run_case(case, &driver, ModeSet::ALL);
                assert!(r.passed());
            }
            best = best.min(t.elapsed());
        }
        let mean = best / u32::try_from(PER_KIND).expect("small");
        eprintln!("{kind}: {mean:?} per case (4 modes)");
        assert!(mean <= BUDGET, "{kind}: {mean:?} per case, over {BUDGET:?}");
    }
}
