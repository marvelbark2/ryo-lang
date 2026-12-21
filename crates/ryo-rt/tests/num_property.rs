//! Generated operations on numbers compared with an arbitrary-precision
//! reference (T-RT-04: the property test of the plan entry).
//!
//! Each operation is computed twice: by `ryo_rt::num`, and by a reference
//! written separately with `num-bigint`, which works on exact signed
//! integers and rounds once at the end. Any difference in value or fault
//! is reported.
//!
//! The generator favours the places where fixed-point code goes wrong:
//! exact ties at the 19th digit, values next to whole numbers, products and
//! quotients just inside and outside the range, counts at the limb
//! boundaries, and decimal-looking amounts.
//!
//! `cargo test` runs [`NORMAL_OPS`] operations. The ignored test runs ten
//! million (`cargo test --release -p ryo-rt --test num_property --
//! --ignored`). `RYO_NUM_PROPERTY_OPS` and `RYO_NUM_PROPERTY_SEED` override
//! the count and the seed.

use std::collections::BTreeMap;

use num_bigint::{BigInt, Sign};
use ryo_rt::layout::Decimal;
use ryo_rt::num::{NumFault, Rounding, decimal, int};

/// Operations in a normal `cargo test` run.
const NORMAL_OPS: u64 = 200_000;

/// Operations in the long run of the plan entry.
const LONG_OPS: u64 = 10_000_000;

const SCALE: i128 = 1_000_000_000_000_000_000;

/// SplitMix64: small, fast and deterministic.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }

    fn u128(&mut self) -> u128 {
        (u128::from(self.next()) << 64) | u128::from(self.next())
    }

    /// A magnitude of a uniformly random bit length up to `bits`.
    fn magnitude(&mut self, bits: u32) -> u128 {
        let len = self.below(u64::from(bits) + 1) as u32;
        if len == 0 {
            0
        } else {
            self.u128() >> (128 - len)
        }
    }
}

fn pow10(k: u32) -> i128 {
    10i128.pow(k)
}

/// `v` with a random sign, if it fits.
fn signed(rng: &mut Rng, v: u128) -> i128 {
    if rng.coin() {
        if v <= 1 << 127 {
            (v as i128).wrapping_neg()
        } else {
            i128::MIN
        }
    } else {
        i128::try_from(v).unwrap_or(i128::MAX)
    }
}

/// Counts of 10⁻¹⁸ that tend to break things.
const SPECIAL: [i128; 22] = [
    0,
    1,
    -1,
    2,
    5,
    SCALE / 2,
    -SCALE / 2,
    SCALE,
    -SCALE,
    SCALE - 1,
    SCALE + 1,
    i128::MAX,
    i128::MIN,
    i128::MAX - 1,
    i128::MIN + 1,
    1 << 64,
    (1 << 64) - 1,
    -(1 << 64),
    1 << 63,
    i128::MAX / SCALE,
    i128::MAX / 2,
    i128::MIN / 2,
];

/// A generated decimal count.
fn gen_count(rng: &mut Rng) -> i128 {
    match rng.below(10) {
        0 => SPECIAL[rng.below(SPECIAL.len() as u64) as usize],
        1 | 2 => {
            let m = rng.magnitude(128);
            signed(rng, m)
        }
        3 | 4 => {
            // A decimal-looking amount: a few significant digits at a
            // random place.
            let digits = 1 + rng.below(19) as u32;
            let m = i128::from(rng.below(10u64.pow(digits)));
            let place = rng.below(21) as u32;
            let v = m.checked_mul(pow10(place)).unwrap_or(m);
            if rng.coin() { -v } else { v }
        }
        5 => {
            // Next to a whole number.
            let k = rng.magnitude(67) as i128;
            let off = rng.below(7) as i128 - 3;
            let v = k.checked_mul(SCALE).and_then(|v| v.checked_add(off));
            let v = v.unwrap_or(off);
            if rng.coin() { -v } else { v }
        }
        6 => {
            // A half at some place: (2m + 1)·5·10ʲ.
            let j = rng.below(37) as u32;
            let m = rng.magnitude(40) as i128;
            let v = (2 * m + 1)
                .checked_mul(5)
                .and_then(|v| v.checked_mul(pow10(j)))
                .unwrap_or(5);
            if rng.coin() { -v } else { v }
        }
        7 => {
            // Near the ends of the range.
            let r = rng.magnitude(70) as i128;
            if rng.coin() {
                i128::MAX - r
            } else {
                i128::MIN + r
            }
        }
        8 => {
            // Near √(2¹²⁷·10¹⁸) ≈ 1.304·10²⁸, where products leave the range.
            let base: i128 = 13_043_817_825_332_782_212_349_071_221;
            let m = rng.magnitude(90);
            let r = signed(rng, m);
            let v = base.saturating_add(r);
            if rng.coin() { -v } else { v }
        }
        _ => {
            // Small values, up to ±1000.
            let v = (rng.below(2_000_000) as i128 - 1_000_000) * pow10(rng.below(16) as u32);
            v / 1000
        }
    }
}

/// A pair whose product is an exact tie at the 19th digit.
fn gen_mul_tie(rng: &mut Rng) -> (i128, i128) {
    let j = rng.below(18) as u32;
    let odd = |rng: &mut Rng| 2 * (rng.magnitude(30) as i128) + 1;
    let a = odd(rng) * 5 * pow10(j);
    let b = odd(rng) * pow10(17 - j);
    let a = if rng.coin() { -a } else { a };
    (a, b)
}

/// A pair whose quotient is an exact tie at the 19th digit.
fn gen_div_tie(rng: &mut Rng) -> (i128, i128) {
    // a / (2·10ᵐ) units with a = odd·10^(m−18): the quotient is odd/2 units.
    let m = 18 + rng.below(20) as u32;
    let b = 2 * pow10(m);
    let odd = 2 * (rng.magnitude(60) as i128) + 1;
    let a = odd.checked_mul(pow10(m - 18)).unwrap_or(odd);
    let b = if rng.coin() { -b } else { b };
    (a, b)
}

// ── The reference ───────────────────────────────────────────────────────

fn big(v: i128) -> BigInt {
    BigInt::from(v)
}

fn abs(v: &BigInt) -> BigInt {
    if v.sign() == Sign::Minus {
        -v.clone()
    } else {
        v.clone()
    }
}

/// `num / den` rounded to a whole number with `mode`. `den != 0`.
fn round_div(num: &BigInt, den: &BigInt, mode: Rounding) -> BigInt {
    // BigInt division truncates toward zero.
    let q = num / den;
    let r = num - &q * den;
    if r.sign() == Sign::NoSign {
        return q;
    }
    let positive = (num.sign() == Sign::Minus) == (den.sign() == Sign::Minus);
    let twice: BigInt = abs(&r) * 2u32;
    let half = twice.cmp(&abs(den));
    let away = match mode {
        Rounding::Up => true,
        Rounding::Down => false,
        Rounding::Ceiling => positive,
        Rounding::Floor => !positive,
        Rounding::HalfUp => half.is_ge(),
        Rounding::HalfDown => half.is_gt(),
        Rounding::HalfEven => half.is_gt() || (half.is_eq() && q.bit(0)),
    };
    if !away {
        q
    } else if positive {
        q + 1
    } else {
        q - 1
    }
}

fn in_decimal(v: BigInt) -> Result<Decimal, NumFault> {
    i128::try_from(&v)
        .map(Decimal)
        .map_err(|_| NumFault::Overflow)
}

fn in_int(v: BigInt) -> Result<i64, NumFault> {
    i64::try_from(&v).map_err(|_| NumFault::Overflow)
}

fn ref_mul(a: i128, b: i128) -> Result<Decimal, NumFault> {
    in_decimal(round_div(
        &(big(a) * big(b)),
        &big(SCALE),
        Rounding::HalfEven,
    ))
}

fn ref_div(a: i128, b: i128) -> Result<Decimal, NumFault> {
    if b == 0 {
        return Err(NumFault::DivisionByZero);
    }
    in_decimal(round_div(
        &(big(a) * big(SCALE)),
        &big(b),
        Rounding::HalfEven,
    ))
}

fn ref_rem(a: BigInt, b: BigInt) -> Option<BigInt> {
    if b.sign() == Sign::NoSign {
        return None;
    }
    let t = &a / &b;
    Some(a - b * t)
}

fn ref_round(a: i128, places: u32, mode: Rounding) -> Result<Decimal, NumFault> {
    if places >= 18 {
        return Ok(Decimal(a));
    }
    let unit = big(pow10(18 - places));
    in_decimal(round_div(&big(a), &unit, mode) * unit)
}

/// The shortest exact text, written from the count with `u128` arithmetic
/// and `format!`.
fn ref_display(n: i128) -> String {
    let m = n.unsigned_abs();
    let (w, f) = (m / SCALE as u128, m % SCALE as u128);
    let mut s = String::new();
    if n < 0 {
        s.push('-');
    }
    s.push_str(&w.to_string());
    if f != 0 {
        let frac = format!("{f:018}");
        s.push('.');
        s.push_str(frac.trim_end_matches('0'));
    }
    s
}

fn ref_fixed(n: i128, places: u32) -> String {
    let (count, p) = if places >= 18 {
        (big(n) * big(10).pow(places - 18), places)
    } else {
        (
            round_div(&big(n), &big(pow10(18 - places)), Rounding::HalfEven),
            places,
        )
    };
    let digits = abs(&count).to_string();
    let p = p as usize;
    let digits = if digits.len() <= p {
        format!("{}{digits}", "0".repeat(p + 1 - digits.len()))
    } else {
        digits
    };
    let (w, f) = digits.split_at(digits.len() - p);
    let mut s = String::new();
    if count.sign() == Sign::Minus {
        s.push('-');
    }
    s.push_str(w);
    if p > 0 {
        s.push('.');
        s.push_str(f);
    }
    s
}

/// A finite f64 as `num / 2^shift`.
fn f64_exact(f: f64) -> (BigInt, u32) {
    let bits = f.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mant, e) = if exp == 0 {
        (frac, -1074)
    } else {
        (frac | (1u64 << 52), exp - 1075)
    };
    let mut num = BigInt::from(mant);
    let shift = if e >= 0 {
        num <<= e as usize;
        0
    } else {
        (-e) as u32
    };
    if bits >> 63 == 1 {
        num = -num;
    }
    (num, shift)
}

/// Whether `got` is the binary64 value nearest to `n·10⁻¹⁸`, ties to even.
fn is_nearest_f64(n: i128, got: f64) -> bool {
    if !got.is_finite() {
        return false;
    }
    let cands = [got.next_down(), got, got.next_up()];
    let exact: Vec<(BigInt, u32)> = cands.iter().map(|&c| f64_exact(c)).collect();
    let s = exact.iter().map(|e| e.1).max().unwrap_or(0);
    let scaled_n = big(n) << (s as usize);
    let dist = |e: &(BigInt, u32)| abs(&(&scaled_n - (&e.0 << ((s - e.1) as usize)) * big(SCALE)));
    let (dd, d0, du) = (dist(&exact[0]), dist(&exact[1]), dist(&exact[2]));
    let even = got.to_bits() & 1 == 0;
    let beats = |other: &BigInt| d0 < *other || (d0 == *other && even);
    beats(&dd) && beats(&du)
}

// ── The run ─────────────────────────────────────────────────────────────

#[derive(Default)]
struct Report {
    count: BTreeMap<&'static str, u64>,
    faults: BTreeMap<&'static str, u64>,
    differences: Vec<String>,
    total_differences: u64,
}

impl Report {
    fn check<T: PartialEq + std::fmt::Debug>(
        &mut self,
        op: &'static str,
        inputs: String,
        got: Result<T, NumFault>,
        want: Result<T, NumFault>,
    ) {
        *self.count.entry(op).or_default() += 1;
        if want.is_err() {
            *self.faults.entry(op).or_default() += 1;
        }
        if got != want {
            self.total_differences += 1;
            if self.differences.len() < 20 {
                self.differences
                    .push(format!("{op}({inputs}): got {got:?}, want {want:?}"));
            }
        }
    }
}

const MODES: [Rounding; 7] = Rounding::ALL;

fn run(ops: u64, seed: u64) -> Report {
    let mut rng = Rng(seed);
    let mut rep = Report::default();
    for _ in 0..ops {
        match rng.below(20) {
            0..=4 => {
                let (a, b) = if rng.below(4) == 0 {
                    gen_mul_tie(&mut rng)
                } else {
                    (gen_count(&mut rng), gen_count(&mut rng))
                };
                let got = decimal::mul(Decimal(a), Decimal(b));
                rep.check("decimal *", format!("{a}, {b}"), got, ref_mul(a, b));
            }
            5..=9 => {
                let (a, b) = if rng.below(4) == 0 {
                    gen_div_tie(&mut rng)
                } else {
                    (gen_count(&mut rng), gen_count(&mut rng))
                };
                let got = decimal::div(Decimal(a), Decimal(b));
                rep.check("decimal /", format!("{a}, {b}"), got, ref_div(a, b));
            }
            10 => {
                let (a, b) = (gen_count(&mut rng), gen_count(&mut rng));
                let got = decimal::add(Decimal(a), Decimal(b));
                rep.check(
                    "decimal +",
                    format!("{a}, {b}"),
                    got,
                    in_decimal(big(a) + big(b)),
                );
            }
            11 => {
                let (a, b) = (gen_count(&mut rng), gen_count(&mut rng));
                let got = decimal::sub(Decimal(a), Decimal(b));
                rep.check(
                    "decimal -",
                    format!("{a}, {b}"),
                    got,
                    in_decimal(big(a) - big(b)),
                );
                let got = decimal::neg(Decimal(a));
                rep.check("decimal neg", format!("{a}"), got, in_decimal(-big(a)));
            }
            12 | 13 => {
                let (a, b) = (gen_count(&mut rng), gen_count(&mut rng));
                let b = if rng.below(8) == 0 { 0 } else { b };
                let got = decimal::rem(Decimal(a), Decimal(b));
                let want = match ref_rem(big(a), big(b)) {
                    None => Err(NumFault::DivisionByZero),
                    Some(r) => in_decimal(r),
                };
                rep.check("decimal %", format!("{a}, {b}"), got, want);
            }
            14 | 15 => {
                let a = gen_count(&mut rng);
                let places = rng.below(20) as u32;
                let mode = MODES[rng.below(7) as usize];
                let got = Decimal(a).round(places, mode);
                let want = ref_round(a, places, mode);
                rep.check("round", format!("{a}, {places}, {mode:?}"), got, want);
            }
            16 => int_op(&mut rng, &mut rep),
            17 | 18 => {
                let a = gen_count(&mut rng);
                let shown = Decimal(a).to_string();
                rep.check(
                    "display",
                    format!("{a}"),
                    Ok(shown.clone()),
                    Ok(ref_display(a)),
                );
                let back = shown.parse::<Decimal>().map_err(|_| NumFault::Overflow);
                rep.check("parse", shown, back, Ok(Decimal(a)));
                let places = rng.below(22) as u32;
                let got = Decimal(a).fixed(places).to_string();
                rep.check(
                    "fixed",
                    format!("{a}, {places}"),
                    Ok(got),
                    Ok(ref_fixed(a, places)),
                );
            }
            _ => {
                let a = gen_count(&mut rng);
                let f = Decimal(a).to_f64();
                let ok = is_nearest_f64(a, f);
                rep.check("to_f64", format!("{a} -> {f:e}"), Ok(ok), Ok(true));
            }
        }
    }
    rep
}

fn gen_int(rng: &mut Rng) -> i64 {
    match rng.below(4) {
        0 => [
            0,
            1,
            -1,
            2,
            -2,
            i64::MAX,
            i64::MIN,
            i64::MAX - 1,
            i64::MIN + 1,
            3_037_000_500,
        ][rng.below(10) as usize],
        1 => (rng.next() as i64) >> rng.below(64),
        2 => rng.below(2001) as i64 - 1000,
        _ => rng.next() as i64,
    }
}

fn int_op(rng: &mut Rng, rep: &mut Report) {
    let (a, b) = (gen_int(rng), gen_int(rng));
    let b = if rng.below(10) == 0 { 0 } else { b };
    let (ba, bb) = (BigInt::from(a), BigInt::from(b));
    let inputs = format!("{a}, {b}");
    match rng.below(7) {
        0 => rep.check("int +", inputs, int::add(a, b), in_int(ba + bb)),
        1 => rep.check("int -", inputs, int::sub(a, b), in_int(ba - bb)),
        2 => rep.check("int *", inputs, int::mul(a, b), in_int(ba * bb)),
        3 => rep.check("int neg", inputs, int::neg(a), in_int(-ba)),
        4 => {
            let want = if b == 0 {
                Err(NumFault::DivisionByZero)
            } else {
                in_int(ba / bb)
            };
            rep.check("int div", inputs, int::div(a, b), want);
        }
        5 => {
            let want = match ref_rem(ba, bb) {
                None => Err(NumFault::DivisionByZero),
                Some(r) => in_int(r),
            };
            rep.check("int %", inputs, int::rem(a, b), want);
        }
        _ => {
            let want = if b == 0 {
                Err(NumFault::DivisionByZero)
            } else {
                in_decimal(round_div(&(ba * big(SCALE)), &bb, Rounding::HalfEven))
            };
            rep.check("int /", inputs, int::div_to_decimal(a, b), want);
        }
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.parse().ok())
}

fn run_and_assert(default_ops: u64) {
    let ops = env_u64("RYO_NUM_PROPERTY_OPS").unwrap_or(default_ops);
    let seed = env_u64("RYO_NUM_PROPERTY_SEED").unwrap_or(0x5259_4f2d_5254_3034);
    let start = std::time::Instant::now();
    let rep = run(ops, seed);
    let checked: u64 = rep.count.values().sum();
    println!(
        "num property: {ops} operations ({checked} checks), seed {seed:#x}, {} difference(s), {:.1} s",
        rep.total_differences,
        start.elapsed().as_secs_f64()
    );
    for (op, n) in &rep.count {
        let faults = rep.faults.get(op).copied().unwrap_or(0);
        println!("  {op:<12} {n:>9} checks, {faults:>8} expected faults");
    }
    assert!(
        rep.total_differences == 0,
        "{} difference(s) from the reference; the first:\n{}",
        rep.total_differences,
        rep.differences.join("\n")
    );
}

#[test]
fn generated_operations_match_the_reference() {
    run_and_assert(NORMAL_OPS);
}

#[test]
#[ignore = "long: 10 million operations; run with --ignored"]
fn ten_million_generated_operations_match_the_reference() {
    run_and_assert(LONG_OPS);
}

#[test]
fn the_reference_rounds_as_the_rules_say() {
    // The reference itself, on the table of the rounding modes.
    let five_halves = (big(5), big(2));
    let want = [
        (Rounding::HalfEven, 2),
        (Rounding::HalfUp, 3),
        (Rounding::HalfDown, 2),
        (Rounding::Up, 3),
        (Rounding::Down, 2),
        (Rounding::Ceiling, 3),
        (Rounding::Floor, 2),
    ];
    for (mode, w) in want {
        assert_eq!(
            round_div(&five_halves.0, &five_halves.1, mode),
            big(w),
            "{mode:?}"
        );
        assert_eq!(round_div(&-five_halves.0.clone(), &five_halves.1, mode), {
            // Mirror image: up/down and the half modes are symmetric,
            // ceiling and floor swap.
            let mirrored = match mode {
                Rounding::Ceiling => 2,
                Rounding::Floor => 3,
                _ => w,
            };
            big(-mirrored)
        });
    }
    assert!(is_nearest_f64(SCALE / 10, 0.1));
    assert!(!is_nearest_f64(SCALE / 10, 0.1f64.next_up()));
    assert_eq!(ref_fixed(-4_000_000_000_000_000, 2), "0.00");
    assert_eq!(ref_fixed(1, 20), "0.00000000000000000100");
}
