//! The parse time of the manifest. It prints and asserts no bound (timings
//! vary by machine); run it with:
//!
//! ```sh
//! cargo test --release -p ryo-std --test manifest_timing -- --ignored --nocapture
//! ```

use ryo_std::manifest::{Library, parse};
use std::hint::black_box;
use std::time::{Duration, Instant};

const HTTP: &str = include_str!("fixtures/sample/http.sig");
const IDENTITY: &str = include_str!("fixtures/sample/identity.sig");

/// The median of `runs` timings of `iterations` calls of `f`, per call.
fn time(runs: usize, iterations: u32, mut f: impl FnMut()) -> Duration {
    let mut samples: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..iterations {
                f();
            }
            start.elapsed() / iterations
        })
        .collect();
    samples.sort();
    samples[runs / 2]
}

/// A prelude part of `n` function entries and `n / 4` type entries, in the
/// shape of the library's manifest.
fn synthetic(n: usize) -> String {
    let mut s = String::from("# Synthetic.\nprelude big\n");
    for i in 0..n {
        s += &format!(
            "\nfn name_{i}(xs: [T], f: (T) -> bool, limit: int = 8) -> map<str, [T]>\n    effects db.read, time\n    errors Invalid, NotFound\n    native std_big_{i}\n"
        );
        if i % 4 == 0 {
            s += &format!(
                "\ntype Type{i}<T, K> = {{ a: int, b: [T] }}\n    native std_big_type_{i}\n"
            );
        }
    }
    s
}

#[test]
#[ignore = "timing; run with --ignored --nocapture (and --release)"]
fn parse_time() {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let sample = time(21, 500, || {
        black_box(parse("http.sig", black_box(HTTP)).unwrap());
    });
    let sample2 = time(21, 500, || {
        black_box(parse("identity.sig", black_box(IDENTITY)).unwrap());
    });
    let library = time(21, 250, || {
        black_box(Library::parse([("http.sig", HTTP), ("identity.sig", IDENTITY)]).unwrap());
    });
    let big = synthetic(1_000);
    let entries = parse("big.sig", &big).unwrap().entries().len();
    let big_time = time(11, 10, || {
        black_box(parse("big.sig", black_box(&big)).unwrap());
    });
    let big_library = time(11, 10, || {
        black_box(Library::parse([("big.sig", big.as_str())]).unwrap());
    });
    println!("manifest parse ({profile} build):");
    println!(
        "  sample http.sig ({} bytes, {} entries): {:?}",
        HTTP.len(),
        parse("http.sig", HTTP).unwrap().entries().len(),
        sample
    );
    println!(
        "  sample identity.sig ({} bytes, {} entries): {:?}",
        IDENTITY.len(),
        parse("identity.sig", IDENTITY).unwrap().entries().len(),
        sample2
    );
    println!("  both samples as a library (parse and cross-file checks): {library:?}");
    println!(
        "  synthetic ({} bytes, {entries} entries): {:?} parse, {:?} as a library ({:?} per entry)",
        big.len(),
        big_time,
        big_library,
        big_library / u32::try_from(entries).unwrap()
    );
}
