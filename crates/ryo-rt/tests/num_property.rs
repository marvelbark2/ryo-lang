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
//! boundaries, and decimal-looking amounts. Floats are drawn around the
//! ends of `int` and `decimal`, at ties of the 19th digit, next to powers of
//! two, and over every bit pattern.
//!
//! The reference finds the shortest digits of a float by search, from the
//! definition, and shares no code with the standard library's formatter
//! that `num` uses.
//!
//! `cargo test` runs [`NORMAL_OPS`] operations. The ignored test runs ten
//! million (`cargo test --release -p ryo-rt --test num_property --
//! --ignored`). `RYO_NUM_PROPERTY_OPS` and `RYO_NUM_PROPERTY_SEED` override
//! the count and the seed.

use std::collections::BTreeMap;

use num_bigint::{BigInt, Sign};
use ryo_rt::layout::Decimal;
use ryo_rt::num::{NumFault, Rounding, decimal, float, int};

/// Operations in a normal `cargo test` run. Fewer under Miri: `num` has no
/// `unsafe` code, and arbitrary precision is slow there.
const NORMAL_OPS: u64 = if cfg!(miri) { 1_000 } else { 200_000 };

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

/// `x` moved by up to three steps to a neighbouring float.
fn nudge(rng: &mut Rng, mut x: f64) -> f64 {
    for _ in 0..rng.below(4) {
        x = if rng.coin() {
            x.next_up()
        } else {
            x.next_down()
        };
    }
    x
}

/// A generated float.
fn gen_float(rng: &mut Rng) -> f64 {
    let read = |digits: u64, exponent: i64| -> f64 {
        match format!("{digits}e{exponent}").parse() {
            Ok(x) => x,
            Err(e) => panic!("{digits}e{exponent}: {e}"),
        }
    };
    let x = match rng.below(10) {
        0 => [
            0.0,
            f64::NAN,
            f64::INFINITY,
            f64::MAX,
            f64::MIN_POSITIVE,
            5e-324,
            1e-18,
            5e-19,
            0.5,
            1.0,
        ][rng.below(10) as usize],
        // Few digits at any place a decimal has, and a little beyond.
        1 | 2 => {
            let digits = 1 + rng.below(17) as u32;
            let n = rng.below(10u64.pow(digits));
            read(n, rng.below(44) as i64 - 24)
        }
        // A tie at the 19th digit, by its digits.
        3 => {
            let odd = 2 * rng.below(1 << 40) + 1;
            read(odd * 5, -19)
        }
        // Around the ends of `int` and of `decimal`, and 2⁵³.
        4 => {
            let near = [
                9_223_372_036_854_775_808.0,
                170_141_183_460_469_231_731.0,
                9_007_199_254_740_992.0,
            ][rng.below(3) as usize];
            nudge(rng, near)
        }
        // Around a power of two, where the gap to the next float changes.
        5 => {
            let power = 2f64.powi(rng.below(140) as i32 - 70);
            nudge(rng, power)
        }
        // Whole numbers, and halves.
        6 => rng.magnitude(70) as f64,
        7 => rng.magnitude(54) as f64 / 2.0,
        // Random digits with an exponent decimals reach, then any bits.
        8 => {
            let exponent = 1023 - 70 + rng.below(140);
            f64::from_bits((exponent << 52) | (rng.next() >> 12))
        }
        _ => f64::from_bits(rng.next()),
    };
    if rng.coin() { -x } else { x }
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

/// The value of `x` if it is whole and an `int`.
fn ref_float_to_int(x: f64) -> Result<i64, NumFault> {
    if !x.is_finite() {
        return Err(NumFault::Conversion);
    }
    let (num, shift) = f64_exact(x);
    let den = BigInt::from(1) << (shift as usize);
    if (&num % &den).sign() != Sign::NoSign {
        return Err(NumFault::Conversion);
    }
    i64::try_from(&(num / den)).map_err(|_| NumFault::Conversion)
}

fn ref_decimal_to_int(n: i128) -> Result<i64, NumFault> {
    if n % SCALE != 0 {
        return Err(NumFault::Conversion);
    }
    i64::try_from(&(big(n) / big(SCALE))).map_err(|_| NumFault::Conversion)
}

/// The shortest digits `s` and the exponent `e` such that `s × 10ᵉ` reads
/// back as `x`, which is finite and positive; of several with as few
/// digits, the one nearest to `x`, and of two as near, the even one, as
/// ECMAScript recommends.
///
/// A number reads back as `x` when it lies between the midpoints to `x`'s
/// neighbours, a midpoint itself only if the mantissa of `x` is even. For
/// each number of digits from one up, the two candidates are the numbers of
/// that many digits on either side of `x`.
fn ref_shortest(x: f64) -> (BigInt, i32) {
    // Everything below is a count of 2^-(s + 1).
    let (num, shift) = f64_exact(x);
    let (below, below_shift) = f64_exact(x.next_down());
    let s = shift.max(below_shift);
    let value: BigInt = num << ((s - shift + 1) as usize);
    let below: BigInt = below << ((s - below_shift + 1) as usize);
    let low = (&value + below) / 2;
    // The gap above is that of x's own exponent, also for the largest
    // float, where the next one would be infinite.
    let ulp = {
        let bits = x.to_bits();
        let up = f64::from_bits(bits & !1);
        let odd = f64::from_bits(bits | 1);
        let ((a, sa), (b, sb)) = (f64_exact(odd), f64_exact(up));
        (a << ((s - sa + 1) as usize)) - (b << ((s - sb + 1) as usize))
    };
    let high = &value + ulp / 2;
    let even = x.to_bits() & 1 == 0;
    let one: BigInt = BigInt::from(1) << ((s + 1) as usize);

    let reads_back = |v: &BigInt, unit: &BigInt| {
        // v / unit against low and high.
        let (l, h) = (&low * unit, &high * unit);
        (*v > l && *v < h) || (even && (*v == l || *v == h))
    };
    // The power of ten of the first digit, from a float logarithm and then
    // made exact.
    let ten = |k: i32| big(10).pow(k.unsigned_abs());
    let at_least = |k: i32| {
        if k >= 0 {
            value >= ten(k) * &one
        } else {
            &value * ten(k) >= one
        }
    };
    let mut first = x.log10().floor() as i32;
    while !at_least(first) {
        first -= 1;
    }
    while at_least(first + 1) {
        first += 1;
    }
    for digits in 1..=17 {
        let e = first - digits + 1;
        // x = value / one = (scaled / unit) × 10ᵉ.
        let (scaled, unit) = if e >= 0 {
            (value.clone(), ten(e) * &one)
        } else {
            (&value * ten(e), one.clone())
        };
        let under = &scaled / &unit;
        let over: BigInt = &under + 1;
        let mut best: Option<(BigInt, BigInt)> = None;
        for c in [under, over] {
            // c × 10ᵉ in counts of 1/one, over a denominator.
            let (v, den) = if e >= 0 {
                (&c * ten(e) * &one, big(1))
            } else {
                (&c * &one, ten(e))
            };
            if c.sign() == Sign::NoSign || !reads_back(&v, &den) {
                continue;
            }
            let distance = abs(&(&c * &unit - &scaled));
            let nearer = |d: &BigInt| distance < *d || (distance == *d && !c.bit(0));
            if best.as_ref().is_none_or(|(d, _)| nearer(d)) {
                best = Some((distance, c));
            }
        }
        if let Some((_, c)) = best {
            return (c, e);
        }
    }
    panic!("{x:e} has no text of 17 digits")
}

fn ref_float_to_decimal(x: f64) -> Result<Decimal, NumFault> {
    if !x.is_finite() {
        return Err(NumFault::Conversion);
    }
    if x == 0.0 {
        return Ok(Decimal(0));
    }
    let (digits, e) = ref_shortest(x.abs());
    let digits = if x < 0.0 { -digits } else { digits };
    let power = e + 18;
    let count = if power >= 0 {
        digits * big(10).pow(power.unsigned_abs())
    } else {
        round_div(
            &digits,
            &big(10).pow(power.unsigned_abs()),
            Rounding::HalfEven,
        )
    };
    in_decimal(count).map_err(|_| NumFault::Conversion)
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
        match rng.below(23) {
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
                let mut buf = [0; Decimal::TEXT_MAX];
                rep.check(
                    "write_text",
                    format!("{a}"),
                    Ok(Decimal(a).write_text(&mut buf)),
                    Ok(shown.as_str()),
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
            19 => {
                let a = gen_count(&mut rng);
                let f = Decimal(a).to_f64();
                let ok = is_nearest_f64(a, f);
                rep.check("to_f64", format!("{a} -> {f:e}"), Ok(ok), Ok(true));
            }
            20 => {
                let x = gen_float(&mut rng);
                let got = float::to_decimal(x);
                let want = ref_float_to_decimal(x);
                rep.check("float->dec", format!("{x:e}"), got, want);
                let got = float::to_int(x);
                rep.check("float->int", format!("{x:e}"), got, ref_float_to_int(x));
            }
            21 => {
                let a = gen_count(&mut rng);
                let got = Decimal(a).to_int();
                rep.check("dec->int", format!("{a}"), got, ref_decimal_to_int(a));
            }
            _ => {
                let n = gen_int(&mut rng);
                let count = i128::from(n) * SCALE;
                let got = int::to_decimal(n);
                rep.check("int->dec", format!("{n}"), Ok(got), Ok(Decimal(count)));
                let back = got.to_int();
                rep.check("dec->int", format!("{count}"), back, Ok(n));
                let f = int::to_float(n);
                let ok = is_nearest_f64(count, f);
                rep.check("int->float", format!("{n} -> {f:e}"), Ok(ok), Ok(true));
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

/// The search for the shortest digits, on numbers whose digits are known
/// from elsewhere (§24.2 gives them the form of ECMAScript).
#[test]
fn the_reference_finds_the_shortest_digits() {
    let cases = [
        (0.1, 1, -1),
        (0.3, 3, -1),
        (1.0, 1, 0),
        (123.0, 123, 0),
        (5e-324, 5, -324),
        (f64::MIN_POSITIVE, 22_250_738_585_072_014, -324),
        (f64::MAX, 17_976_931_348_623_157, 292),
        (0.1 + 0.2, 30_000_000_000_000_004, -17),
        (9_007_199_254_740_992.0, 9_007_199_254_740_992, 0),
        (1e23, 1, 23),
        (1.7014118346046923e20, 17_014_118_346_046_924, 4),
        // Halfway between two texts of one length: the even one.
        (1_947_180_663_263_639.0 + 0.25, 19_471_806_632_636_392, -1),
        (1_125_899_906_842_623.0 + 0.75, 11_258_999_068_426_238, -1),
        // (A quotient, because Miri makes `powi` inexact on purpose.)
        (1.0 / (1u64 << 25) as f64, 29_802_322_387_695_312, -24),
        // Halfway again, but the gap below a power of two is half the one
        // above, and the even text does not read back.
        (1.0 / (1u64 << 24) as f64, 5_960_464_477_539_063, -23),
    ];
    for (x, digits, e) in cases {
        let (d, at) = ref_shortest(x);
        // Trailing zeros of the digits belong to the exponent.
        let want = big(digits) * big(10).pow((e - at) as u32);
        assert_eq!(d, want, "{x:e}: {d}e{at}");
        assert_eq!(format!("{d}e{at}").parse(), Ok(x));
    }
}
