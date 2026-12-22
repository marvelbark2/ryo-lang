//! Strings with holes (§7.11(1)) and the text forms of §24.2 that this
//! module writes: `str`, `int`, `bool`, `float` and `decimal` (T-RT-05).

#![forbid(unsafe_code)]

use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_rt::layout::Decimal;
use ryo_rt::text::{FloatText, TextBuilder};

/// What one append writes.
fn text(append: impl FnOnce(&mut TextBuilder) -> &mut TextBuilder) -> String {
    let mut b = TextBuilder::new();
    append(&mut b).finish().unwrap().to_owned()
}

fn float(x: f64) -> String {
    let t = FloatText::new(x);
    assert_eq!(text(|b| b.float(x)), t.as_str());
    assert_eq!(t.to_string(), t.as_str());
    t.as_str().to_owned()
}

/// A decimal from its units of 10⁻¹⁸.
fn units(n: i128) -> Decimal {
    Decimal(n)
}

const ONE: i128 = 1_000_000_000_000_000_000;

#[test]
fn parts_and_holes_follow_one_another_7_11_1() {
    let mut b = TextBuilder::new();
    b.str("n=")
        .int(-3)
        .str(", ok=")
        .bool(false)
        .str(", x=")
        .float(1.5);
    b.str(", d=")
        .decimal(units(ONE / 4))
        .str("; ")
        .decimal_scaled(units(ONE), 2);
    assert_eq!(b.finish(), Ok("n=-3, ok=false, x=1.5, d=0.25; 1.00"));
    // Looking at the result does not end it.
    b.str("!");
    assert_eq!(b.finish(), Ok("n=-3, ok=false, x=1.5, d=0.25; 1.00!"));
}

#[test]
fn a_string_without_parts_is_empty_7_11_1() {
    assert_eq!(TextBuilder::new().finish(), Ok(""));
    assert_eq!(TextBuilder::default().finish(), Ok(""));
    assert_eq!(TextBuilder::with_capacity(100).finish(), Ok(""));
    assert_eq!(text(|b| b.str("").str("")), "");
}

#[test]
fn a_builder_can_be_used_again_7_11_1() {
    let mut b = TextBuilder::with_capacity(8);
    assert_eq!(b.str("first").finish(), Ok("first"));
    b.clear();
    assert_eq!(b.str("2nd").finish(), Ok("2nd"));
}

#[test]
fn a_str_is_itself_24_2() {
    for s in ["", "a\"b\\", "{x}", "é€😀\0\n", "<&>"] {
        assert_eq!(text(|b| b.str(s)), s);
    }
}

#[test]
fn a_bool_24_2() {
    assert_eq!(text(|b| b.bool(true)), "true");
    assert_eq!(text(|b| b.bool(false)), "false");
}

#[test]
fn an_int_24_2() {
    for (n, s) in [
        (0, "0"),
        (7, "7"),
        (-1, "-1"),
        (1_000_000, "1000000"),
        (i64::MAX, "9223372036854775807"),
        (i64::MIN, "-9223372036854775808"),
    ] {
        assert_eq!(text(|b| b.int(n)), s);
    }
}

#[test]
fn a_decimal_24_2() {
    for (n, s) in [
        (0, "0"),
        (ONE, "1"),
        (-ONE, "-1"),
        (1250 * ONE, "1250"),
        (ONE / 2, "0.5"),
        (-ONE / 2, "-0.5"),
        (12 * ONE + ONE / 100 * 30, "12.3"),
        (1, "0.000000000000000001"),
        (-1, "-0.000000000000000001"),
        (i128::MAX, "170141183460469231731.687303715884105727"),
        (i128::MIN, "-170141183460469231731.687303715884105728"),
    ] {
        assert_eq!(text(|b| b.decimal(units(n))), s);
    }
}

#[test]
fn a_decimal_with_a_scale_has_all_its_digits_24_2() {
    let price = units(12 * ONE + ONE / 2);
    for (scale, s) in [
        (1, "12.5"),
        (2, "12.50"),
        (4, "12.5000"),
        (18, "12.500000000000000000"),
    ] {
        assert_eq!(text(|b| b.decimal_scaled(price, scale)), s);
    }
    // No point where nothing follows it.
    assert_eq!(text(|b| b.decimal_scaled(units(7 * ONE), 0)), "7");
    assert_eq!(text(|b| b.decimal_scaled(units(0), 2)), "0.00");
    assert_eq!(text(|b| b.decimal_scaled(units(-ONE / 20), 2)), "-0.05");
    // Without a scale in its type the same number is not padded.
    assert_eq!(text(|b| b.decimal(price)), "12.5");
    let last = units(i128::MIN);
    assert_eq!(
        text(|b| b.decimal_scaled(last, 18)),
        "-170141183460469231731.687303715884105728"
    );
}

#[test]
fn a_float_as_ecmascript_writes_a_number_24_2() {
    for (x, s) in [
        (0.0, "0"),
        (-0.0, "0"),
        (1.0, "1"),
        (-1.0, "-1"),
        (0.1, "0.1"),
        (0.1 + 0.2, "0.30000000000000004"),
        (100.0, "100"),
        (1.5, "1.5"),
        (123.456, "123.456"),
        (-1234.5678, "-1234.5678"),
        (1.0 / 3.0, "0.3333333333333333"),
        (9_007_199_254_740_993.0, "9007199254740992"),
        (f64::MAX, "1.7976931348623157e+308"),
        (f64::MIN, "-1.7976931348623157e+308"),
        (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
        (5e-324, "5e-324"),
        (f64::EPSILON, "2.220446049250313e-16"),
        (f64::NAN, "NaN"),
        (-f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "-Infinity"),
    ] {
        assert_eq!(float(x), s);
    }
}

#[test]
fn a_float_has_an_exponent_only_at_the_ends_24_2() {
    for (x, s) in [
        // Up to 10²¹, and not at it.
        (1e15, "1000000000000000"),
        (1e16, "10000000000000000"),
        (1.5e16, "15000000000000000"),
        (1e17, "100000000000000000"),
        (1e20, "100000000000000000000"),
        (123_456_789_012_345_680_000.0, "123456789012345680000"),
        (999_999_999_999_999_900_000.0, "999999999999999900000"),
        (1e21, "1e+21"),
        (-1.5e21, "-1.5e+21"),
        (1e100, "1e+100"),
        // Down to 10⁻⁶.
        (1e-5, "0.00001"),
        (1e-6, "0.000001"),
        (1.234_567_890_123_456_7e-6, "0.0000012345678901234567"),
        (-9.5e-6, "-0.0000095"),
        (1e-7, "1e-7"),
        (9.99e-7, "9.99e-7"),
        (-1.5e-10, "-1.5e-10"),
        (1e-100, "1e-100"),
    ] {
        assert_eq!(float(x), s);
    }
}

#[test]
fn of_two_shortest_texts_the_even_one_is_written_24_2() {
    // From 2⁵⁰ to 2⁵¹ a float has two bits after the point. A quarter is
    // exactly between two tenths that both read back as it, and ECMAScript
    // recommends the even one.
    let mut n = 1u64 << 50;
    while n < 1 << 51 {
        let x = n as f64;
        assert_eq!(float(x), n.to_string());
        assert_eq!(float(x + 0.25), format!("{n}.2"));
        assert_eq!(float(x + 0.5), format!("{n}.5"));
        assert_eq!(float(x + 0.75), format!("{n}.8"));
        n += if cfg!(miri) { 1 << 48 } else { 987_654_321_987 };
    }
    // Between the same two, but only one reads back: below a power of two
    // the numbers are closer.
    assert_eq!(float(1.0 / f64::from(1 << 24)), "5.960464477539063e-8");
}

#[test]
fn a_float_fits_its_buffer_24_2() {
    // The longest: a sign, five zeros after the point and 17 digits.
    let longest = -1.234_567_890_123_456_7e-6;
    assert_eq!(float(longest).len(), 25);
    assert_eq!(FloatText::MAX, 25);
    assert_eq!(format!("{:>6}|", FloatText::new(1.5)), "   1.5|");
    assert_eq!(format!("{:?}", FloatText::new(1.5)), "FloatText(1.5)");
}

/// The layout of ECMAScript's Number::toString, by its steps, for the
/// digits the standard library finds: `s × 10^(n-k)` with `k` digits.
fn ecmascript(x: f64) -> String {
    let scientific = format!("{:e}", x.abs());
    let (digits, e) = scientific.split_once('e').unwrap();
    let digits = digits.replace('.', "");
    let (k, n) = (digits.len() as i32, e.parse::<i32>().unwrap() + 1);
    let sign = if x < 0.0 { "-" } else { "" };
    let zeros = |n: i32| "0".repeat(n as usize);
    let text = if k <= n && n <= 21 {
        digits + &zeros(n - k)
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", zeros(-n))
    } else {
        let point = if k > 1 { "." } else { "" };
        format!("{}{point}{}e{:+}", &digits[..1], &digits[1..], n - 1)
    };
    format!("{sign}{text}")
}

proptest! {
    #![proptest_config(Config {
        cases: if cfg!(miri) { 8 } else { Config::default().cases * 16 },
        failure_persistence: None,
        ..Config::default()
    })]

    #[test]
    fn a_float_reads_back_and_is_shortest_24_2(
        x in prop_oneof![
            any::<u64>().prop_map(f64::from_bits),
            (any::<i32>(), -30i32..30).prop_map(|(m, e)| f64::from(m) * 10f64.powi(e)),
        ],
    ) {
        prop_assume!(x.is_finite() && x != 0.0);
        let s = float(x);
        prop_assert_eq!(s.parse::<f64>(), Ok(x));
        let expected = ecmascript(x);
        // They can differ in the last digit, of two as near.
        prop_assert_eq!(s.len(), expected.len(), "{} {}", &s, &expected);
        let differ = s.bytes().zip(expected.bytes()).filter(|(a, b)| a != b).count();
        prop_assert!(differ <= 1, "{} {}", s, expected);
    }

    #[test]
    fn an_int_reads_back_24_2(n in any::<i64>()) {
        prop_assert_eq!(text(|b| b.int(n)), n.to_string());
    }

    #[test]
    fn a_decimal_pads_to_its_scale_24_2(n in any::<i64>(), scale in 0u32..=18) {
        // A value with `scale` digits at most, as its type promises.
        let step = 10i128.pow(18 - scale);
        let d = units(i128::from(n) * step);
        let (plain, scaled) = (text(|b| b.decimal(d)), text(|b| b.decimal_scaled(d, scale)));
        let (whole, fraction) = scaled.split_once('.').unwrap_or((&scaled, ""));
        prop_assert_eq!(fraction.len(), scale as usize);
        let trimmed = fraction.trim_end_matches('0');
        let point = if trimmed.is_empty() { "" } else { "." };
        prop_assert_eq!(plain, format!("{whole}{point}{trimmed}"));
    }

    #[test]
    fn a_builder_is_a_concatenation_7_11_1(
        parts in prop::collection::vec(prop::collection::vec(any::<char>(), 0..9), 0..10),
    ) {
        let parts: Vec<String> = parts.into_iter().map(String::from_iter).collect();
        let mut b = TextBuilder::new();
        for p in &parts {
            b.str(p);
        }
        prop_assert_eq!(b.finish().unwrap(), parts.concat());
    }
}
