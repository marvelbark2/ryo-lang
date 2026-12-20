//! The bound of task T-G-06: "rendering 10,000 diagnostics takes at most
//! 50 ms", for each renderer (terminal without colour, terminal with colour,
//! JSON), on the workload of `tests/common/bb_render_load.rs`.
//!
//! Timing means something only in an optimised build, so the whole file is
//! compiled only when debug assertions are off (`#![cfg(not(debug_assertions))]`
//! below): a debug build of this target holds no test at all. It is not marked
//! `#[ignore]`, because a debug run with `--include-ignored` (as a nightly job
//! may do) would then time unoptimised code against the bound and fail on a
//! correct renderer. Run it with
//!
//! ```text
//! cargo test --release -p ryo-base --test bb_render_budget -- --nocapture
//! ```
//!
//! Lint it with `cargo clippy --release -p ryo-base --all-targets`, since a
//! debug clippy run does not compile it.
//!
//! Building the workload is outside the timer; the output buffer is reserved
//! once and cleared before each run, as a tool writing to a buffer would. Each
//! renderer is warmed up once, then timed 11 times; the median must be within
//! the bound (the minimum is printed too). The criterion bench
//! `benches/bb_render_10k.rs` measures the same workload.

#![cfg(not(debug_assertions))]
#![forbid(unsafe_code)]

#[path = "common/bb_render_load.rs"]
mod bb_render_load;

use ryo_base::render::{TerminalOptions, render_json, render_terminal_all};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(50);
const RUNS: usize = 11;

/// Warms up once, then times `RUNS` calls; gives the minimum, the median and
/// the output length (which must not vary).
fn measure(mut render: impl FnMut() -> usize) -> (Duration, Duration, usize) {
    let bytes = render();
    let mut times = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let started = Instant::now();
        let again = render();
        times.push(started.elapsed());
        assert_eq!(again, bytes, "equal inputs give equal output");
    }
    times.sort();
    (times[0], times[RUNS / 2], bytes)
}

#[test]
fn rendering_10000_diagnostics_takes_at_most_50_ms() {
    let (db, diagnostics) = bb_render_load::workload();
    assert_eq!(diagnostics.len(), bb_render_load::DIAGNOSTICS);
    let mut out = String::with_capacity(16 << 20);

    let plain = measure(|| {
        out.clear();
        render_terminal_all(&mut out, &db, &diagnostics, TerminalOptions::plain())
            .expect("a String never fails");
        out.len()
    });
    let colour = measure(|| {
        out.clear();
        render_terminal_all(&mut out, &db, &diagnostics, TerminalOptions::colored())
            .expect("a String never fails");
        out.len()
    });
    let json = measure(|| {
        out.clear();
        render_json(&mut out, &db, &diagnostics).expect("a String never fails");
        out.len()
    });

    let mut over = Vec::new();
    for (name, (min, median, bytes)) in [
        ("terminal, plain", plain),
        ("terminal, colour", colour),
        ("json", json),
    ] {
        eprintln!(
            "{name}: median {:.2} ms, minimum {:.2} ms, {bytes} bytes for {} diagnostics",
            median.as_secs_f64() * 1e3,
            min.as_secs_f64() * 1e3,
            diagnostics.len()
        );
        if median > BUDGET {
            over.push(format!("{name}: median {median:?}"));
        }
    }
    assert!(
        over.is_empty(),
        "rendering 10,000 diagnostics must take at most {BUDGET:?}: {over:?}"
    );
}
