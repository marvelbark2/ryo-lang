//! What the `decimal` operations of T-RT-04 cost. C7 bounds one
//! multiplication and one division at 100 ns.
//!
//! `decimal_mul` and `decimal_div` each run on fixed operands, which show
//! the cost of a path once the branch predictor has learned it, and on
//! varied ones, a new pair for each operation:
//!
//! - `small`: counts of one limb;
//! - `typical`: amounts as a web application has them (prices, rates,
//!   quantities);
//! - `wide`: a four-limb product, or a two-limb divisor;
//! - `varied`: operands of every size whose exact result nearly fills the
//!   range. For division the dividend always has 127 bits; `varied_1_limb`
//!   has divisors of 62 to 64 bits and `varied_2_limbs` of 65 to 90, the
//!   slowest there are: a wider divisor leaves fewer quotient limbs.
//!
//! `decimal_convert` measures the conversions to and from `float` and the
//! text form, on varied values. They have no bound.
//!
//! Run it with `cargo bench -p ryo-rt --bench num_decimal`. Figures from
//! any machine but the reference one are labelled local.

use std::hint::black_box;

use criterion::{
    BenchmarkGroup, Criterion, criterion_group, criterion_main, measurement::WallTime,
};
use ryo_rt::layout::Decimal;
use ryo_rt::num::{decimal, float};

/// How many different operands a varied benchmark cycles through: enough
/// that the branch predictor cannot learn them.
const VARIED: usize = 4096;

fn d(s: &str) -> Decimal {
    s.parse().expect("a decimal")
}

/// A fixed sequence of random bits (SplitMix64).
struct Bits(u64);

impl Bits {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from `low` to `high`.
    fn between(&mut self, low: u32, high: u32) -> u32 {
        low + (self.next() % u64::from(high - low + 1)) as u32
    }

    /// A decimal whose count has exactly `bits` bits, of either sign.
    fn decimal(&mut self, bits: u32) -> Decimal {
        let raw = (u128::from(self.next()) << 64) | u128::from(self.next());
        let count = ((raw | 1 << 127) >> (128 - bits)) as i128;
        Decimal(if self.next() & 1 == 0 { count } else { -count })
    }
}

fn varied<T>(mut one: impl FnMut(&mut Bits) -> T) -> Vec<T> {
    let mut bits = Bits(0x52_594f);
    (0..VARIED).map(|_| one(&mut bits)).collect()
}

/// Benchmarks `op` on the next of `operands` for each iteration.
fn cycle<T: Copy, O>(
    g: &mut BenchmarkGroup<'_, WallTime>,
    name: &str,
    operands: &[T],
    op: impl Fn(T) -> O,
) {
    g.bench_function(name, |bench| {
        let mut next = operands.iter().cycle();
        bench.iter(|| next.next().map(|&x| op(black_box(x))))
    });
}

fn bench_mul(c: &mut Criterion) {
    let mut g = c.benchmark_group("decimal_mul");
    for (name, a, b) in [
        ("small", d("1.5"), d("0.333333333333333333")),
        ("typical", d("1234.56"), d("0.0825")),
        (
            "wide",
            d("98765432109.876543210987654321"),
            d("1234567890.123456789012345678"),
        ),
    ] {
        g.bench_function(name, |bench| {
            bench.iter(|| decimal::mul(black_box(a), black_box(b)))
        });
    }
    // The product has 184 or 185 bits, and the result, 59.8 bits less, fits.
    let pairs = varied(|bits| {
        let n = bits.between(58, 127);
        (bits.decimal(n), bits.decimal(185 - n))
    });
    assert!(pairs.iter().all(|&(a, b)| decimal::mul(a, b).is_ok()));
    cycle(&mut g, "varied", &pairs, |(a, b)| decimal::mul(a, b));
    g.finish();
}

fn bench_div(c: &mut Criterion) {
    let mut g = c.benchmark_group("decimal_div");
    for (name, a, b) in [
        ("small", d("1"), d("3")),
        ("typical", d("1234.56"), d("7.5")),
        (
            "wide",
            d("170141183460469231.731687303715884105"),
            d("33.333333333333333333"),
        ),
    ] {
        g.bench_function(name, |bench| {
            bench.iter(|| decimal::div(black_box(a), black_box(b)))
        });
    }
    for (name, low, high) in [("varied_1_limb", 62, 64), ("varied_2_limbs", 65, 90)] {
        let pairs = varied(|bits| {
            let n = bits.between(low, high);
            (bits.decimal(127), bits.decimal(n))
        });
        assert!(pairs.iter().all(|&(a, b)| decimal::div(a, b).is_ok()));
        cycle(&mut g, name, &pairs, |(a, b)| decimal::div(a, b));
    }
    g.finish();
}

fn bench_convert(c: &mut Criterion) {
    let mut g = c.benchmark_group("decimal_convert");
    let decimals = varied(|bits| {
        let n = bits.between(1, 127);
        bits.decimal(n)
    });
    cycle(&mut g, "to_f64", &decimals, Decimal::to_f64);
    cycle(&mut g, "to_int", &decimals, Decimal::to_int);
    let floats: Vec<f64> = decimals.iter().map(|x| x.to_f64()).collect();
    cycle(&mut g, "from_f64", &floats, float::to_decimal);
    let wholes: Vec<f64> = floats.iter().map(|x| x.trunc() % 1e15).collect();
    cycle(&mut g, "from_f64_whole", &wholes, float::to_decimal);
    cycle(&mut g, "write_text", &decimals, |x| {
        let mut buf = [0; Decimal::TEXT_MAX];
        x.write_text(&mut buf).len()
    });
    let texts: Vec<String> = decimals.iter().map(|x| x.to_string()).collect();
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    cycle(&mut g, "parse", &texts, decimal::parse);
    g.finish();
}

criterion_group!(benches, bench_mul, bench_div, bench_convert);
criterion_main!(benches);
