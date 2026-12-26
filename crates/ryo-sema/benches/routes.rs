//! The headers of a large program: 2,000 routes are checked within
//! [`BOUND`], and twice as many take about twice as long.
//!
//! A resource has a table, a record type, a function that narrows its rows,
//! and ten routes in two groups, one in the other, with rows by their keys and
//! by a unique column, a record in the query string and one in a body, a raw
//! body, a scope and options at each level. 200 of them stand in ten groups
//! around those. Timed is what this step does for them: the type of each site
//! that a header has, the origins of all parameters, and the check. Parsing,
//! resolving and the bodies are the work of other steps.
//!
//! Other programs take time away and never give any, so the best run counts,
//! and a bound that is missed is measured again before it fails the bench.
//!
//! Run with `cargo bench -p ryo-sema --bench routes`.

#![forbid(unsafe_code)]

#[path = "../tests/routes_support.rs"]
mod support;

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_sema::hir::{Program, ProgramBuilder};
use ryo_sema::ty::SiteId;
use ryo_sema::web::routes::{Piece, Routes, check, fill_origins, site_type};
use std::fmt::Write;
use std::hint::black_box;
use std::thread::sleep;
use std::time::{Duration, Instant};

const RESOURCES: usize = 200;
const ROUTES: usize = 10 * RESOURCES;
/// How long the headers of [`ROUTES`] routes may take.
const BOUND: Duration = Duration::from_millis(300);
/// How much longer twice as many may take.
const FACTOR: f64 = 3.0;
const RUNS: usize = 20;
const ATTEMPTS: usize = 4;
/// How long the machine gets between two attempts.
const PAUSE: Duration = Duration::from_secs(2);

/// What stands before the resources.
const HEAD: &str = "\
let closed = true
let main_host = \"main.example\"
fn failed(what: str) -> str { what }
";

fn resource(n: usize) -> String {
    format!(
        "    group \"/things{n}\" with {{ error_page: failed, cache: [] }} {{
      require closed
      get \"/\" (find: Find{n}, page: int = 1, sort: str?) {{ \"\" }}
      post \"/\" (input: Input{n}) with {{ invalid: failed, idempotent: true }} {{ \"\" }}
      group \"/items\" with {{ transaction: false, timeout: 5s }} {{
        require closed
        get \"/{{thing}}\" (thing: Thing{n}) with {{ timeout: 2s }} {{ \"\" }}
        get \"/by/{{thing.code}}\" (thing: Thing{n}) {{ \"\" }}
        put \"/{{thing}}\" (thing: Thing{n}, input: Input{n}) with {{ transaction: true }} {{ \"\" }}
        patch \"/{{thing}}\" (thing: Thing{n}, change: json) {{ \"\" }}
        delete \"/{{thing}}\" (thing: Thing{n}) {{ \"\" }}
        get \"/{{thing}}/parts/{{part}}\" (thing: Thing{n}, part: Part{n} in parts{n}(thing)) {{ \"\" }}
        put \"/{{thing}}/files/{{name...}}\" (thing: Thing{n}, name: str, data: stream<bytes>) {{ \"\" }}
        get \"/{{thing}}/days/{{day}}\" (thing: Thing{n}, day: date, size: Size{n}?) with {{ safe: false }} {{ \"\" }}
      }}
    }}
"
    )
}

/// The source of so many resources.
fn source(resources: usize) -> String {
    let mut text = HEAD.to_owned();
    for n in 0..resources {
        let _ = write!(
            text,
            "table Thing{n} {{ code: str unique, title: str, parts: [Part{n}] }}
table Part{n} {{ title: str, thing: Thing{n} }}
enum Size{n} {{ small, large }}
type Line{n} {{ title: str, count: int = 1 }}
type Input{n} {{ title: str, size: Size{n}, lines: [Line{n}], note?: str }}
type Find{n} {{ title?: str, size?: Size{n}, before: date? }}
fn parts{n}(thing: Thing{n}) -> query<Part{n}> {{ Part{n} }}
"
        );
    }
    let of_one = resources / 10;
    for part in 0..10 {
        let _ = writeln!(
            text,
            "group \"/part{part}\" with {{ host: main_host, use: [], max_body: 1000 }} {{\n  require closed"
        );
        for n in part * of_one..(part + 1) * of_one {
            text.push_str(&resource(n));
        }
        text.push_str("}\n");
    }
    text
}

/// A program at the two points at which this step has work.
struct Subject {
    /// When the headers are known and the bodies are not.
    open: ProgramBuilder,
    sites: Vec<SiteId>,
    /// When everything is there.
    whole: Program,
}

fn subject(resources: usize) -> Subject {
    let draft = support::draft(&source(resources));
    assert!(draft.earlier.is_empty() && draft.marks.is_empty());
    let whole = draft.finish(draft.builder.clone());
    Subject {
        sites: draft.sites(),
        whole: whole.expect("the program is whole"),
        open: draft.builder,
    }
}

/// All that this step does for a program, and how long it takes.
fn once(subject: &Subject) -> (Duration, Routes) {
    let (mut open, mut whole) = (subject.open.clone(), subject.whole.clone());
    let start = Instant::now();
    for &site in &subject.sites {
        black_box(site_type(&mut open, site));
    }
    fill_origins(&mut whole);
    let (routes, reports) = check(&whole);
    let taken = start.elapsed();
    assert!(reports.is_empty(), "{:?}", reports.first());
    (taken, routes)
}

/// The best of some runs.
fn best(subject: &Subject) -> Duration {
    let runs = (0..RUNS).map(|_| once(subject).0);
    runs.min().unwrap_or_default()
}

/// Whether both bounds hold.
fn is_in_time(small: &Subject, large: &Subject) -> bool {
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            sleep(PAUSE);
        }
        let (one, two) = (best(small), best(large));
        let factor = two.as_secs_f64() / one.as_secs_f64();
        eprintln!(
            "routes: {ROUTES} with {} sites: {one:?} (at most {BOUND:?}); {} with {} sites: \
             {two:?}, factor {factor:.2} (at most {FACTOR})",
            small.sites.len(),
            2 * ROUTES,
            large.sites.len(),
        );
        if one <= BOUND && factor <= FACTOR {
            return true;
        }
    }
    false
}

/// One path in a program for each route, with a value in each hole.
fn paths() -> Vec<Vec<String>> {
    let ends = [
        "",
        "/items/*",
        "/items/by/*",
        "/items/*/parts/*",
        "/items/*/files/a/*",
        "/items/*/days/*",
        "/items/*",
        "/items/7",
        "/items/by/me",
        "/items/*/files/a/b/c",
    ];
    let all = (0..ROUTES).map(|n| {
        let of = n / 10;
        let path = format!("part{}/things{of}{}", of / (RESOURCES / 10), ends[n % 10]);
        path.split('/').map(str::to_owned).collect()
    });
    all.collect()
}

fn follow(routes: &Routes, paths: &[Vec<Piece<'_>>]) -> usize {
    let led = paths.iter().filter_map(|path| routes.led(path));
    led.map(|led| 1 + led.holes.len()).sum()
}

fn headers(c: &mut Criterion) {
    let (small, large) = (subject(RESOURCES), subject(2 * RESOURCES));
    let (_, routes) = once(&small);
    assert_eq!(routes.all().len(), ROUTES);
    assert_eq!(once(&large).1.all().len(), 2 * ROUTES);
    assert!(is_in_time(&small, &large), "the headers take too long");

    let texts = paths();
    let piece = |text| match text {
        "*" => Piece::Hole,
        _ => Piece::Literal(text),
    };
    let paths: Vec<Vec<Piece<'_>>> = texts
        .iter()
        .map(|path| path.iter().map(|text| piece(text)).collect())
        .collect();
    assert!(paths.iter().all(|path| routes.led(path).is_some()));

    let mut group = c.benchmark_group("routes");
    group.sample_size(20);
    for (subject, count) in [(&small, ROUTES), (&large, 2 * ROUTES)] {
        group.bench_function(format!("headers/{count}"), |b| {
            b.iter_custom(|times| (0..times).map(|_| once(subject).0).sum());
        });
    }
    group.bench_function(format!("led/{ROUTES}"), |b| {
        b.iter(|| follow(black_box(&routes), black_box(&paths)));
    });
    group.finish();
}

criterion_group!(benches, headers);
criterion_main!(benches);
