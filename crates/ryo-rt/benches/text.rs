//! What the text functions of T-RT-05 cost. The plan bounds one of them:
//! `holes/buffer`, a string of 1 KiB built from 20 holes, at 400 ns.
//!
//! - `holes/buffer`: 21 literal parts and 20 holes (eight `str`, six `int`,
//!   two `bool`, two `decimal`, two `float`) into a [`TextBuilder`] whose
//!   buffer is warm, as it is when a worker keeps one. `holes/value` adds the
//!   runtime value: checking the bytes, copying them into a counted object
//!   and releasing it. `holes/cold` builds with a new buffer each time.
//! - `len`, `slice`: counting, and taking 100 characters from the middle,
//!   of texts of 1 KiB, in ASCII and in Greek (two bytes a letter).
//! - `find_all`: every word of 64 KiB of prose, about 13,000 matches, with
//!   and without groups.
//! - `linear/*`: patterns and texts chosen against an engine that
//!   backtracks or searches again from each match, on 64 KiB, 256 KiB and
//!   1 MiB: four times the text must take about four times as long. The
//!   throughput criterion prints makes that easy to see.
//!
//! Run it with `cargo bench -p ryo-rt --bench text`. Figures from any
//! machine but the reference one are labelled local.

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ryo_rt::desc::DescBuilder;
use ryo_rt::layout::Decimal;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::{self, Pattern, TextBuilder, value};

/// The values of the 20 holes.
struct Holes {
    strs: [&'static str; 8],
    ints: [i64; 6],
    bools: [bool; 2],
    decimals: [Decimal; 2],
    floats: [f64; 2],
}

const PART: &str = "<td class=\"cell\">some literal text</td>\n";

fn build(b: &mut TextBuilder, h: &Holes) {
    b.str(PART);
    for s in h.strs {
        b.str(s).str(PART);
    }
    for n in h.ints {
        b.int(n).str(PART);
    }
    for x in h.bools {
        b.bool(x).str(PART);
    }
    b.decimal(h.decimals[0]).str(PART);
    b.decimal_scaled(h.decimals[1], 2).str(PART);
    for x in h.floats {
        b.float(x).str(PART);
    }
}

fn holes(c: &mut Criterion) {
    let h = Holes {
        strs: [
            "Ada Lovelace",
            "London",
            "a somewhat longer piece of text, as a title",
            "ok",
            "ada@example.com",
            "Zürich",
            "2026",
            "analytical engine",
        ],
        ints: [7, 42, 1999, -3, 1_234_567, 88_000_000_123],
        bools: [true, false],
        decimals: ["1249.95".parse().unwrap(), "20.5".parse().unwrap()],
        floats: [0.25, 1234.5678],
    };
    let mut b = TextBuilder::new();
    build(&mut b, &h);
    let len = b.finish().unwrap().len();
    assert!((1000..=1050).contains(&len), "1 KiB, not {len} bytes");

    let mut g = c.benchmark_group("holes");
    g.bench_function("buffer", |bench| {
        bench.iter(|| {
            b.clear();
            build(&mut b, black_box(&h));
            black_box(b.finish().unwrap().len())
        });
    });
    g.bench_function("cold", |bench| {
        bench.iter(|| {
            let mut b = TextBuilder::with_capacity(21 * PART.len());
            build(&mut b, black_box(&h));
            b
        });
    });
    let descs = DescBuilder::new().build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    g.bench_function("value", |bench| {
        bench.iter(|| {
            b.clear();
            build(&mut b, black_box(&h));
            value::new_str(&mut cx, b.finish().unwrap()).unwrap()
        });
    });
    g.finish();
}

fn units(c: &mut Criterion) {
    let ascii = "the quick brown fox jumps over it".repeat(32)[..1024].to_owned();
    let greek = "αβγδεζηθικλμνξοπ".repeat(32);
    assert_eq!((ascii.len(), greek.len()), (1024, 1024));
    for (name, s) in [("ascii", &ascii), ("greek", &greek)] {
        c.bench_function(&format!("len/{name}"), |b| {
            b.iter(|| text::len(black_box(s)));
        });
        let half = text::len(s) / 2;
        c.bench_function(&format!("slice/{name}"), |b| {
            b.iter(|| text::slice(black_box(s), half, half + 100).unwrap().len());
        });
    }
}

fn matches(c: &mut Criterion) {
    let prose = "The quick brown fox, 7 years old, jumps over the lazy dog. ".repeat(1200);
    let prose = &prose[..1 << 16];
    let mut g = c.benchmark_group("find_all");
    g.throughput(Throughput::Bytes(prose.len() as u64));
    for (name, pattern) in [("words", r"\w+"), ("groups", r"(\w)(\w*)")] {
        let p = Pattern::new(pattern).unwrap();
        g.bench_function(name, |b| b.iter(|| p.find_all(black_box(prose)).count()));
    }
    g.finish();
}

fn linear(c: &mut Criterion) {
    let mut g = c.benchmark_group("linear");
    g.sample_size(10)
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(1));
    // Exponential with backtracking.
    let nested = Pattern::new("(a*)*b").unwrap();
    // Quadratic when each match starts a new search.
    let again = Pattern::new(".*[^A-Z]|[A-Z]").unwrap();
    for size in [1 << 16, 1 << 18, 1 << 20] {
        g.throughput(Throughput::Bytes(size as u64));
        let a = "a".repeat(size);
        let upper = "A".repeat(size);
        g.bench_with_input(BenchmarkId::new("matches", size), &a, |b, s| {
            b.iter(|| nested.matches(s));
        });
        g.bench_with_input(BenchmarkId::new("find_all", size), &upper, |b, s| {
            b.iter(|| again.find_all(s).count());
        });
        g.bench_with_input(BenchmarkId::new("replace_all", size), &upper, |b, s| {
            b.iter(|| again.replace_all(s, "x").unwrap().len());
        });
    }
    g.finish();
}

criterion_group!(benches, holes, units, matches, linear);
criterion_main!(benches);
