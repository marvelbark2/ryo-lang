//! `decimal` multiplication and division (T-RT-04's Bench line: at most
//! 100 ns each, C7 of the specification's Annex C).
//!
//! Each group measures one operator on three kinds of operands:
//!
//! - `small`: counts below 2⁶⁴ (values below about 18.4), the cheapest
//!   path of each operation;
//! - `typical`: amounts as a web application handles them (prices, rates,
//!   quantities);
//! - `wide`: counts near the top of the range, so the product spans four
//!   limbs and the divisor two, the most expensive path.
//!
//! Run it with `cargo bench -p ryo-rt --bench num_decimal`.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_rt::layout::Decimal;
use ryo_rt::num::decimal;

fn d(s: &str) -> Decimal {
    s.parse().expect("a decimal")
}

fn operands() -> [(&'static str, Decimal, Decimal); 3] {
    [
        ("small", d("1.5"), d("0.333333333333333333")),
        ("typical", d("1234.56"), d("0.0825")),
        (
            "wide",
            d("98765432109.876543210987654321"),
            d("1234567890.123456789012345678"),
        ),
    ]
}

fn div_operands() -> [(&'static str, Decimal, Decimal); 3] {
    [
        ("small", d("1"), d("3")),
        ("typical", d("1234.56"), d("7.5")),
        (
            "wide",
            d("170141183460469231.731687303715884105"),
            d("33.333333333333333333"),
        ),
    ]
}

fn bench_mul(c: &mut Criterion) {
    let mut g = c.benchmark_group("decimal_mul");
    for (name, a, b) in operands() {
        g.bench_function(name, |bench| {
            bench.iter(|| decimal::mul(black_box(a), black_box(b)))
        });
    }
    g.finish();
}

fn bench_div(c: &mut Criterion) {
    let mut g = c.benchmark_group("decimal_div");
    for (name, a, b) in div_operands() {
        g.bench_function(name, |bench| {
            bench.iter(|| decimal::div(black_box(a), black_box(b)))
        });
    }
    g.finish();
}

criterion_group!(benches, bench_mul, bench_div);
criterion_main!(benches);
