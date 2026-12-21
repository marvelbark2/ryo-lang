//! The rules for numbers (T-RT-04): the faults of §6.4 and §6.5, each at
//! its boundary, the rounding of §6.5(3) and §26.3, the text form of §24.2, the
//! conversions of §5.11 and §5.13(3) with their fault, `float` (§6.6) and
//! the operand table (§6.10).

use ryo_rt::abi::FaultKind;
use ryo_rt::layout::{Decimal, Scalar};
use ryo_rt::num::{
    self, BinOp, Num, NumFault, NumType, ParseDecimalError, Rounding, decimal, float, int,
};

const OVERFLOW: NumFault = NumFault::Overflow;
const DIV0: NumFault = NumFault::DivisionByZero;
const CONVERSION: NumFault = NumFault::Conversion;

/// The decimal written `s` (the text form of `decimal`).
fn d(s: &str) -> Decimal {
    match s.parse() {
        Ok(v) => v,
        Err(e) => panic!("{s:?} is not a decimal: {e}"),
    }
}

/// A decimal by its count of 10⁻¹⁸.
const fn units(n: i128) -> Decimal {
    Decimal(n)
}

// ── §6.4 int ────────────────────────────────────────────────────────────

#[test]
fn int_add_overflows_exactly_past_the_range_6_4_2() {
    assert_eq!(int::add(i64::MAX, 0), Ok(i64::MAX));
    assert_eq!(int::add(i64::MAX - 1, 1), Ok(i64::MAX));
    assert_eq!(int::add(i64::MAX, 1), Err(OVERFLOW));
    assert_eq!(int::add(i64::MIN, 0), Ok(i64::MIN));
    assert_eq!(int::add(i64::MIN + 1, -1), Ok(i64::MIN));
    assert_eq!(int::add(i64::MIN, -1), Err(OVERFLOW));
    assert_eq!(int::add(i64::MAX, i64::MIN), Ok(-1));
    assert_eq!(int::add(i64::MAX, i64::MAX), Err(OVERFLOW));
    assert_eq!(int::add(i64::MIN, i64::MIN), Err(OVERFLOW));
}

#[test]
fn int_sub_overflows_exactly_past_the_range_6_4_2() {
    assert_eq!(int::sub(i64::MIN, 0), Ok(i64::MIN));
    assert_eq!(int::sub(i64::MIN + 1, 1), Ok(i64::MIN));
    assert_eq!(int::sub(i64::MIN, 1), Err(OVERFLOW));
    assert_eq!(int::sub(i64::MAX - 1, -1), Ok(i64::MAX));
    assert_eq!(int::sub(i64::MAX, -1), Err(OVERFLOW));
    assert_eq!(int::sub(-1, i64::MIN), Ok(i64::MAX));
    assert_eq!(int::sub(0, i64::MIN), Err(OVERFLOW));
    assert_eq!(int::sub(0, i64::MAX), Ok(i64::MIN + 1));
}

#[test]
fn int_mul_overflows_exactly_past_the_range_6_4_2() {
    // ⌊√(2⁶³ − 1)⌋ = 3037000499.
    assert_eq!(
        int::mul(3_037_000_499, 3_037_000_499),
        Ok(9_223_372_030_926_249_001)
    );
    assert_eq!(int::mul(3_037_000_500, 3_037_000_500), Err(OVERFLOW));
    assert_eq!(int::mul(-3_037_000_500, 3_037_000_500), Err(OVERFLOW));
    // -2⁶³ = -2³¹ · 2³² is in range; 2⁶³ is not.
    assert_eq!(int::mul(-(1 << 31), 1 << 32), Ok(i64::MIN));
    assert_eq!(int::mul(1 << 31, 1 << 32), Err(OVERFLOW));
    assert_eq!(int::mul(i64::MIN, 1), Ok(i64::MIN));
    assert_eq!(int::mul(i64::MIN, -1), Err(OVERFLOW));
    assert_eq!(int::mul(i64::MAX, -1), Ok(-i64::MAX));
    assert_eq!(int::mul(i64::MAX, 2), Err(OVERFLOW));
    assert_eq!(int::mul(i64::MIN, 0), Ok(0));
}

#[test]
fn int_prefix_minus_overflows_only_at_the_smallest_int_6_10() {
    assert_eq!(int::neg(i64::MAX), Ok(-i64::MAX));
    assert_eq!(int::neg(i64::MIN + 1), Ok(i64::MAX));
    assert_eq!(int::neg(i64::MIN), Err(OVERFLOW));
    assert_eq!(int::neg(0), Ok(0));
}

#[test]
fn int_slash_yields_a_rounded_decimal_6_4_3() {
    assert_eq!(int::div_to_decimal(7, 2), Ok(d("3.5")));
    assert_eq!(int::div_to_decimal(-7, 2), Ok(d("-3.5")));
    assert_eq!(int::div_to_decimal(6, 3), Ok(d("2")));
    assert_eq!(int::div_to_decimal(1, 3), Ok(d("0.333333333333333333")));
    // 2/3 = 0.666…6|66…: the 19th digit rounds the 18th up.
    assert_eq!(int::div_to_decimal(2, 3), Ok(d("0.666666666666666667")));
    assert_eq!(int::div_to_decimal(-2, 3), Ok(d("-0.666666666666666667")));
    assert_eq!(int::div_to_decimal(2, -3), Ok(d("-0.666666666666666667")));
    // The extremes never overflow a decimal.
    assert_eq!(
        int::div_to_decimal(i64::MIN, -1),
        Ok(d("9223372036854775808"))
    );
    assert_eq!(
        int::div_to_decimal(i64::MAX, 1),
        Ok(d("9223372036854775807"))
    );
    // 1 / (2⁶³ − 1) is about 1.08e-19: below half a unit, so 0.
    assert_eq!(int::div_to_decimal(1, i64::MAX), Ok(d("0")));
    // 1 / (2·10¹⁸) is exactly half a unit: a tie, to the even 0. Three
    // halves of a unit go to 2.
    assert_eq!(
        int::div_to_decimal(1, 2_000_000_000_000_000_000),
        Ok(units(0))
    );
    assert_eq!(
        int::div_to_decimal(3, 2_000_000_000_000_000_000),
        Ok(units(2))
    );
    assert_eq!(
        int::div_to_decimal(-3, 2_000_000_000_000_000_000),
        Ok(units(-2))
    );
}

#[test]
fn int_slash_by_zero_is_division_by_zero_6_4_3() {
    assert_eq!(int::div_to_decimal(1, 0), Err(DIV0));
    assert_eq!(int::div_to_decimal(0, 0), Err(DIV0));
    assert_eq!(int::div_to_decimal(i64::MIN, 0), Err(DIV0));
}

#[test]
fn int_div_truncates_and_rem_takes_the_dividends_sign_6_4_4() {
    let cases = [
        (7, 2, 3, 1),
        (-7, 2, -3, -1),
        (7, -2, -3, 1),
        (-7, -2, 3, -1),
        (6, 3, 2, 0),
        (-6, 3, -2, 0),
        (1, 5, 0, 1),
        (-1, 5, 0, -1),
        (0, -5, 0, 0),
        (i64::MAX, 2, i64::MAX / 2, 1),
        (i64::MIN, 2, i64::MIN / 2, 0),
        (i64::MIN, 3, -3_074_457_345_618_258_602, -2),
        (i64::MIN, i64::MAX, -1, -1),
        (i64::MAX, i64::MIN, 0, i64::MAX),
    ];
    for (a, b, q, r) in cases {
        assert_eq!(int::div(a, b), Ok(q), "{a}.div({b})");
        assert_eq!(int::rem(a, b), Ok(r), "{a} % {b}");
        // The identity of §6.4(4).
        assert_eq!(i128::from(a), i128::from(q) * i128::from(b) + i128::from(r));
    }
}

#[test]
fn int_div_and_rem_by_zero_are_division_by_zero_6_4_4() {
    for a in [0, 1, -1, i64::MAX, i64::MIN] {
        assert_eq!(int::div(a, 0), Err(DIV0), "{a}.div(0)");
        assert_eq!(int::rem(a, 0), Err(DIV0), "{a} % 0");
    }
    // The divisors next to zero are fine.
    assert_eq!(int::div(i64::MIN, 1), Ok(i64::MIN));
    assert_eq!(int::rem(i64::MIN, 1), Ok(0));
    assert_eq!(int::div(i64::MAX, -1), Ok(-i64::MAX));
}

#[test]
fn int_div_of_the_smallest_int_by_minus_one_overflows_6_4_4() {
    // The quotient 2⁶³ is outside the range: `overflow` by §9.3(2). The
    // remainder is 0.
    assert_eq!(int::div(i64::MIN, -1), Err(OVERFLOW));
    assert_eq!(int::rem(i64::MIN, -1), Ok(0));
    assert_eq!(int::div(i64::MIN + 1, -1), Ok(i64::MAX));
}

// ── §6.5 decimal ────────────────────────────────────────────────────────

#[test]
fn decimal_range_is_the_i128_count_of_units_6_5_1() {
    assert_eq!(Decimal::MAX, d("170141183460469231731.687303715884105727"));
    assert_eq!(Decimal::MIN, d("-170141183460469231731.687303715884105728"));
    assert_eq!(units(1), d("0.000000000000000001"));
    assert_eq!(Decimal::ONE, d("1"));
}

#[test]
fn decimal_add_is_exact_and_overflows_past_the_range_6_5_2() {
    assert_eq!(decimal::add(d("0.1"), d("0.2")), Ok(d("0.3")));
    assert_eq!(decimal::add(Decimal::MAX, units(0)), Ok(Decimal::MAX));
    assert_eq!(
        decimal::add(Decimal(Decimal::MAX.0 - 1), units(1)),
        Ok(Decimal::MAX)
    );
    assert_eq!(decimal::add(Decimal::MAX, units(1)), Err(OVERFLOW));
    assert_eq!(decimal::add(Decimal::MIN, units(-1)), Err(OVERFLOW));
    assert_eq!(
        decimal::add(Decimal(Decimal::MIN.0 + 1), units(-1)),
        Ok(Decimal::MIN)
    );
    assert_eq!(decimal::add(Decimal::MAX, Decimal::MIN), Ok(units(-1)));
}

#[test]
fn decimal_sub_is_exact_and_overflows_past_the_range_6_5_2() {
    assert_eq!(
        decimal::sub(d("1"), d("0.000000000000000001")),
        Ok(d("0.999999999999999999"))
    );
    assert_eq!(decimal::sub(Decimal::MIN, units(1)), Err(OVERFLOW));
    assert_eq!(
        decimal::sub(Decimal(Decimal::MIN.0 + 1), units(1)),
        Ok(Decimal::MIN)
    );
    assert_eq!(decimal::sub(Decimal::MAX, units(-1)), Err(OVERFLOW));
    assert_eq!(decimal::sub(units(-1), Decimal::MIN), Ok(Decimal::MAX));
    assert_eq!(decimal::sub(units(0), Decimal::MIN), Err(OVERFLOW));
}

#[test]
fn decimal_unary_minus_overflows_only_at_the_smallest_6_5_2() {
    assert_eq!(decimal::neg(Decimal::MAX), Ok(Decimal(-Decimal::MAX.0)));
    assert_eq!(decimal::neg(Decimal(Decimal::MIN.0 + 1)), Ok(Decimal::MAX));
    assert_eq!(decimal::neg(Decimal::MIN), Err(OVERFLOW));
    assert_eq!(decimal::neg(d("2.5")), Ok(d("-2.5")));
    assert_eq!(decimal::neg(units(0)), Ok(units(0)));
}

#[test]
fn decimal_product_rounds_half_to_even_6_5_3() {
    assert_eq!(decimal::mul(d("1.5"), d("2")), Ok(d("3")));
    assert_eq!(decimal::mul(d("0.1"), d("0.1")), Ok(d("0.01")));
    assert_eq!(decimal::mul(d("-1.25"), d("4")), Ok(d("-5")));
    // Exact ties at the 19th digit go to the even 18th digit.
    let tie = d("0.5");
    assert_eq!(decimal::mul(units(1), tie), Ok(units(0)));
    assert_eq!(decimal::mul(units(3), tie), Ok(units(2)));
    assert_eq!(decimal::mul(units(5), tie), Ok(units(2)));
    assert_eq!(decimal::mul(units(7), tie), Ok(units(4)));
    assert_eq!(decimal::mul(units(-1), tie), Ok(units(0)));
    assert_eq!(decimal::mul(units(-3), tie), Ok(units(-2)));
    assert_eq!(decimal::mul(units(3), d("-0.5")), Ok(units(-2)));
    // Just off the tie, the nearer neighbour.
    assert_eq!(
        decimal::mul(units(1), d("0.500000000000000001")),
        Ok(units(1))
    );
    assert_eq!(
        decimal::mul(units(1), d("0.499999999999999999")),
        Ok(units(0))
    );
    assert_eq!(
        decimal::mul(d("0.333333333333333333"), d("3")),
        Ok(d("0.999999999999999999"))
    );
    assert_eq!(
        decimal::mul(d("0.123456789012345678"), d("0.1")),
        Ok(d("0.012345678901234568"))
    );
}

#[test]
fn decimal_product_overflows_after_rounding_6_5_3() {
    assert_eq!(decimal::mul(Decimal::MAX, d("1")), Ok(Decimal::MAX));
    assert_eq!(
        decimal::mul(Decimal::MAX, d("-1")),
        Ok(Decimal(-Decimal::MAX.0))
    );
    assert_eq!(decimal::mul(Decimal::MIN, d("1")), Ok(Decimal::MIN));
    assert_eq!(decimal::mul(Decimal::MIN, d("-1")), Err(OVERFLOW));
    assert_eq!(
        decimal::mul(Decimal::MAX, d("1.000000000000000001")),
        Err(OVERFLOW)
    );
    assert!(decimal::mul(Decimal::MAX, d("0.999999999999999999")).is_ok());
    // An exact product of MAX + half a unit: half to even rounds to 2¹²⁷
    // (MAX is odd), one past the range. The same magnitude negated rounds
    // to -2¹²⁷, which is MIN.
    let a = Decimal(i128::from(u64::MAX) * 500_000_000_000_000_000);
    let b = Decimal((1i128 << 64) + 1);
    assert_eq!(decimal::mul(a, b), Err(OVERFLOW));
    assert_eq!(decimal::mul(a, Decimal(-b.0)), Ok(Decimal::MIN));
    // 10¹⁰ · 10¹¹ = 10²¹ is past the range; 10¹⁰ · 10¹⁰ is not.
    assert_eq!(
        decimal::mul(d("10000000000"), d("100000000000")),
        Err(OVERFLOW)
    );
    assert_eq!(
        decimal::mul(d("10000000000"), d("10000000000")),
        Ok(d("100000000000000000000"))
    );
}

#[test]
fn decimal_quotient_rounds_half_to_even_6_5_3() {
    assert_eq!(decimal::div(d("1"), d("3")), Ok(d("0.333333333333333333")));
    assert_eq!(decimal::div(d("2"), d("3")), Ok(d("0.666666666666666667")));
    assert_eq!(
        decimal::div(d("-2"), d("3")),
        Ok(d("-0.666666666666666667"))
    );
    assert_eq!(decimal::div(d("10"), d("4")), Ok(d("2.5")));
    assert_eq!(
        decimal::div(d("1"), d("0.000000000000000001")),
        Ok(d("1000000000000000000"))
    );
    // Ties: an odd count of units halved.
    assert_eq!(decimal::div(units(1), d("2")), Ok(units(0)));
    assert_eq!(decimal::div(units(3), d("2")), Ok(units(2)));
    assert_eq!(decimal::div(units(5), d("-2")), Ok(units(-2)));
    assert_eq!(decimal::div(units(-7), d("2")), Ok(units(-4)));
    assert_eq!(
        decimal::div(units(1), d("2.000000000000000001")),
        Ok(units(0))
    );
    assert_eq!(
        decimal::div(units(1), d("1.999999999999999999")),
        Ok(units(1))
    );
    // Divisors of one and two limbs give the same rounding.
    assert_eq!(decimal::div(d("7"), d("7")), Ok(d("1")));
    assert_eq!(
        decimal::div(d("100"), d("7")),
        Ok(d("14.285714285714285714"))
    );
    assert_eq!(
        decimal::div(d("1000"), d("70")),
        Ok(d("14.285714285714285714"))
    );
}

#[test]
fn decimal_quotient_overflows_after_rounding_6_5_3() {
    assert_eq!(decimal::div(Decimal::MAX, d("1")), Ok(Decimal::MAX));
    assert_eq!(decimal::div(Decimal::MIN, d("1")), Ok(Decimal::MIN));
    assert_eq!(decimal::div(Decimal::MIN, d("-1")), Err(OVERFLOW));
    assert_eq!(
        decimal::div(Decimal::MAX, d("-1")),
        Ok(Decimal(-Decimal::MAX.0))
    );
    assert_eq!(
        decimal::div(Decimal::MAX, d("0.999999999999999999")),
        Err(OVERFLOW)
    );
    assert_eq!(
        decimal::div(d("100000000000000000000"), d("0.1")),
        Err(OVERFLOW)
    );
    assert_eq!(decimal::div(d("1"), units(1)), Ok(d("1000000000000000000")));
    assert_eq!(decimal::div(d("1000"), units(1)), Err(OVERFLOW));
    // An exact quotient of MAX + half a unit: (2¹²⁸ − 1)/5 units divided by
    // 0.4 is (2¹²⁸ − 1)/2 units. It rounds past MAX; negated, it is MIN.
    let m = Decimal((u128::MAX / 5) as i128);
    assert_eq!(decimal::div(m, d("0.4")), Err(OVERFLOW));
    assert_eq!(decimal::div(m, d("-0.4")), Ok(Decimal::MIN));
}

#[test]
fn decimal_zero_divisor_is_division_by_zero_6_5_3() {
    for a in [
        d("0"),
        d("1"),
        d("-1"),
        Decimal::MAX,
        Decimal::MIN,
        units(1),
    ] {
        assert_eq!(decimal::div(a, d("0")), Err(DIV0), "{a} / 0");
        assert_eq!(decimal::rem(a, d("0")), Err(DIV0), "{a} % 0");
    }
    assert_eq!(decimal::div(d("0"), units(1)), Ok(d("0")));
}

#[test]
fn decimal_remainder_truncates_the_exact_quotient_6_5_4() {
    let cases = [
        ("5.5", "2", "1.5"),
        ("-5.5", "2", "-1.5"),
        ("5.5", "-2", "1.5"),
        ("-5.5", "-2", "-1.5"),
        ("1", "0.3", "0.1"),
        ("0.75", "0.25", "0"),
        ("0.1", "3", "0.1"),
        ("7", "0.000000000000000001", "0"),
        // The exact quotient is 1.999…9666…; truncated, t = 1.
        ("5.999999999999999999", "3", "2.999999999999999999"),
    ];
    for (a, b, r) in cases {
        assert_eq!(decimal::rem(d(a), d(b)), Ok(d(r)), "{a} % {b}");
    }
    assert_eq!(decimal::rem(Decimal::MIN, units(-1)), Ok(d("0")));
    assert_eq!(decimal::rem(Decimal::MIN, Decimal::MAX), Ok(units(-1)));
    assert_eq!(decimal::rem(Decimal::MAX, Decimal::MIN), Ok(Decimal::MAX));
}

#[test]
fn a_fractional_sum_is_exact_6_5_6() {
    assert_eq!(decimal::add(d("0.1"), d("0.2")), Ok(d("0.3")));
    let sum = num::binary(BinOp::Add, Num::Decimal(d("0.1")), Num::Decimal(d("0.2")));
    assert_eq!(sum, Some(Ok(Num::Decimal(d("0.3")))));
}

/// Java's rounding table: the value, then the result under up, down,
/// ceiling, floor, half_up, half_down and half_even.
const ROUND_TABLE: [(&str, [&str; 7]); 10] = [
    ("5.5", ["6", "5", "6", "5", "6", "5", "6"]),
    ("2.5", ["3", "2", "3", "2", "3", "2", "2"]),
    ("1.6", ["2", "1", "2", "1", "2", "2", "2"]),
    ("1.1", ["2", "1", "2", "1", "1", "1", "1"]),
    ("1.0", ["1", "1", "1", "1", "1", "1", "1"]),
    ("-1.0", ["-1", "-1", "-1", "-1", "-1", "-1", "-1"]),
    ("-1.1", ["-2", "-1", "-1", "-2", "-1", "-1", "-1"]),
    ("-1.6", ["-2", "-1", "-1", "-2", "-2", "-2", "-2"]),
    ("-2.5", ["-3", "-2", "-2", "-3", "-3", "-2", "-2"]),
    ("-5.5", ["-6", "-5", "-5", "-6", "-6", "-5", "-6"]),
];

const TABLE_MODES: [Rounding; 7] = [
    Rounding::Up,
    Rounding::Down,
    Rounding::Ceiling,
    Rounding::Floor,
    Rounding::HalfUp,
    Rounding::HalfDown,
    Rounding::HalfEven,
];

#[test]
fn round_with_every_mode_6_5_7() {
    // The table at 0 places, then scaled to 2 and to 17 places: the same
    // digits one or many places further right.
    for (scale, places) in [("", 0), ("0.0", 2), ("0.0000000000000000", 17)] {
        let shift = |s: &str| -> Decimal {
            let v = d(s);
            let factor = d(&format!("{scale}1"));
            decimal::mul(v, factor).unwrap()
        };
        for (value, want) in ROUND_TABLE {
            for (mode, w) in TABLE_MODES.into_iter().zip(want) {
                let got = shift(value).round(places, mode);
                assert_eq!(got, Ok(shift(w)), "{value} at {places} places, {mode:?}");
            }
        }
    }
}

#[test]
fn round_default_mode_is_half_even_6_5_7() {
    assert_eq!(Rounding::default(), Rounding::HalfEven);
    assert_eq!(d("2.5").round(0, Rounding::default()), Ok(d("2")));
    assert_eq!(d("3.5").round(0, Rounding::default()), Ok(d("4")));
    assert_eq!(d("0.125").round(2, Rounding::default()), Ok(d("0.12")));
    assert_eq!(d("0.135").round(2, Rounding::default()), Ok(d("0.14")));
}

#[test]
fn round_keeps_values_with_no_more_places() {
    for mode in Rounding::ALL {
        assert_eq!(d("1.25").round(2, mode), Ok(d("1.25")));
        assert_eq!(Decimal::MAX.round(18, mode), Ok(Decimal::MAX));
        assert_eq!(Decimal::MIN.round(40, mode), Ok(Decimal::MIN));
        assert_eq!(units(1).round(u32::MAX, mode), Ok(units(1)));
    }
}

#[test]
fn round_overflows_when_rounding_leaves_the_range_6_5_2() {
    // MAX = 170141183460469231731.687303715884105727.
    let whole = d("170141183460469231731");
    assert_eq!(Decimal::MAX.round(0, Rounding::Up), Err(OVERFLOW));
    assert_eq!(Decimal::MAX.round(0, Rounding::Ceiling), Err(OVERFLOW));
    assert_eq!(Decimal::MAX.round(0, Rounding::HalfEven), Err(OVERFLOW));
    assert_eq!(Decimal::MAX.round(0, Rounding::HalfUp), Err(OVERFLOW));
    assert_eq!(Decimal::MAX.round(0, Rounding::Down), Ok(whole));
    assert_eq!(Decimal::MAX.round(0, Rounding::Floor), Ok(whole));
    // At 17 places the last digit 7 rounds the count up to …730 > MAX.
    assert_eq!(Decimal::MAX.round(17, Rounding::HalfEven), Err(OVERFLOW));
    assert_eq!(
        Decimal::MAX.round(17, Rounding::Down),
        Ok(Decimal(Decimal::MAX.0 - 7))
    );
    assert_eq!(Decimal::MIN.round(0, Rounding::Floor), Err(OVERFLOW));
    assert_eq!(Decimal::MIN.round(0, Rounding::Up), Err(OVERFLOW));
    assert_eq!(
        Decimal::MIN.round(0, Rounding::Ceiling),
        Ok(Decimal(-whole.0))
    );
    assert_eq!(Decimal::MIN.round(0, Rounding::Down), Ok(Decimal(-whole.0)));
}

#[test]
fn floor_ceil_trunc_26_3() {
    let cases = [
        ("2.7", "2", "3", "2"),
        ("-2.7", "-3", "-2", "-2"),
        ("2", "2", "2", "2"),
        ("-2", "-2", "-2", "-2"),
        ("0.000000000000000001", "0", "1", "0"),
        ("-0.000000000000000001", "-1", "0", "0"),
    ];
    for (x, fl, ce, tr) in cases {
        assert_eq!(d(x).floor(), Ok(d(fl)), "{x}.floor()");
        assert_eq!(d(x).ceil(), Ok(d(ce)), "{x}.ceil()");
        assert_eq!(d(x).trunc(), d(tr), "{x}.trunc()");
    }
    assert_eq!(Decimal::MAX.ceil(), Err(OVERFLOW));
    assert_eq!(Decimal::MIN.floor(), Err(OVERFLOW));
    assert_eq!(Decimal::MAX.floor(), Ok(d("170141183460469231731")));
    assert_eq!(Decimal::MIN.ceil(), Ok(d("-170141183460469231731")));
}

#[test]
fn faults_carry_their_kind_and_name() {
    assert_eq!(OVERFLOW.kind(), FaultKind::Overflow);
    assert_eq!(DIV0.kind(), FaultKind::DivisionByZero);
    assert_eq!(CONVERSION.kind(), FaultKind::Conversion);
    assert_eq!(CONVERSION.fault().kind.name(), "conversion");
    let f = DIV0.fault();
    assert_eq!(f.kind.name(), "division_by_zero");
    assert!(!f.message.is_empty());
    assert_eq!(
        OVERFLOW.to_string(),
        format!("overflow: {}", OVERFLOW.message())
    );
}

// ── Text form ───────────────────────────────────────────────────────────

#[test]
fn display_is_the_shortest_exact_form_24_2() {
    let cases = [
        ("0", "0"),
        ("-0", "0"),
        ("-0.0", "0"),
        ("2.50", "2.5"),
        ("2", "2"),
        ("7.0100", "7.01"),
        ("-0.000000000000000001", "-0.000000000000000001"),
        ("123456789.123456789", "123456789.123456789"),
        (
            "170141183460469231731.687303715884105727",
            "170141183460469231731.687303715884105727",
        ),
        (
            "-170141183460469231731.687303715884105728",
            "-170141183460469231731.687303715884105728",
        ),
        ("1000000000000000000", "1000000000000000000"),
        ("100000000000000000000", "100000000000000000000"),
    ];
    for (input, shown) in cases {
        let v = d(input);
        assert_eq!(v.to_string(), shown, "{input}");
        let mut buf = [0; Decimal::TEXT_MAX];
        assert_eq!(v.write_text(&mut buf), shown, "{input}");
        assert_eq!(d(shown), v, "{shown} reads back");
    }
    assert_eq!(format!("{:>6}", d("1.5")), "   1.5");
    assert_eq!(format!("{:+}", d("1.5")), "+1.5");
    assert_eq!(format!("{:08}", d("-1.5")), "-00001.5");
}

#[test]
fn parse_refuses_what_is_not_the_text_form_24_2() {
    use ParseDecimalError::{Empty, Invalid, OutOfRange, TooManyFractionDigits};
    let cases = [
        ("", Empty),
        ("-", Invalid),
        ("+1", Invalid),
        (".5", Invalid),
        ("5.", Invalid),
        ("1_000", Invalid),
        ("1e3", Invalid),
        (" 1", Invalid),
        ("1 ", Invalid),
        ("1.2.3", Invalid),
        ("--1", Invalid),
        ("0x10", Invalid),
        ("-.5", Invalid),
        ("-5.", Invalid),
        (".", Invalid),
        ("1e-3", Invalid),
        ("NaN", Invalid),
        // Digits of another script are not digits here.
        ("\u{0661}", Invalid),
        // A zero in front of another digit.
        ("00", Invalid),
        ("007", Invalid),
        ("-01", Invalid),
        ("00.5", Invalid),
        ("007.0100", Invalid),
        ("0000000000000000000000000000000000000000001", Invalid),
        ("1.0000000000000000000", TooManyFractionDigits),
        ("0.1234567890123456789", TooManyFractionDigits),
        ("170141183460469231731.687303715884105728", OutOfRange),
        ("-170141183460469231731.687303715884105729", OutOfRange),
        ("170141183460469231732", OutOfRange),
        ("999999999999999999999999999999999999999999", OutOfRange),
    ];
    for (text, err) in cases {
        assert_eq!(decimal::parse(text), Err(err), "{text:?}");
        assert!(!err.to_string().is_empty());
    }
    assert_eq!(decimal::parse("0.100000000000000000"), Ok(d("0.1")));
    // One zero before the point is the whole part, and `-0` is zero.
    assert_eq!(decimal::parse("0.5"), Ok(units(500_000_000_000_000_000)));
    assert_eq!(decimal::parse("-0.5"), Ok(units(-500_000_000_000_000_000)));
    assert_eq!(decimal::parse("-0"), Ok(units(0)));
    assert_eq!(decimal::parse("-0.00"), Ok(units(0)));
}

#[test]
fn fixed_prints_exactly_the_places_rounded_half_to_even_26_3() {
    let cases = [
        ("2.5", 0, "2"),
        ("3.5", 0, "4"),
        ("-2.5", 0, "-2"),
        ("1.005", 2, "1.00"),
        ("1.015", 2, "1.02"),
        ("1.5", 3, "1.500"),
        ("-0.004", 2, "0.00"),
        ("-0.005", 2, "0.00"),
        ("-0.006", 2, "-0.01"),
        ("0", 1, "0.0"),
        ("7", 0, "7"),
        ("0.000000000000000001", 17, "0.00000000000000000"),
        ("0.000000000000000001", 18, "0.000000000000000001"),
        ("0.000000000000000001", 20, "0.00000000000000000100"),
        ("-1", 19, "-1.0000000000000000000"),
        (
            "170141183460469231731.687303715884105727",
            0,
            "170141183460469231732",
        ),
        (
            "-170141183460469231731.687303715884105728",
            2,
            "-170141183460469231731.69",
        ),
    ];
    for (x, places, want) in cases {
        assert_eq!(d(x).fixed(places).to_string(), want, "{x}.fixed({places})");
    }
}

// ── Conversions ─────────────────────────────────────────────────────────

#[test]
fn int_converts_exactly_to_decimal_5_11() {
    assert_eq!(Decimal::from_int(0), d("0"));
    assert_eq!(Decimal::from_int(-3), d("-3"));
    assert_eq!(Decimal::from_int(i64::MAX), d("9223372036854775807"));
    assert_eq!(Decimal::from_int(i64::MIN), d("-9223372036854775808"));
    assert_eq!(int::to_decimal(42), d("42"));
}

#[test]
fn float_of_int_and_decimal_is_the_nearest_binary64_5_13_3() {
    assert_eq!(int::to_float(3), 3.0);
    assert_eq!(int::to_float(i64::MAX), 9_223_372_036_854_775_808.0);
    assert_eq!(d("0.1").to_f64(), 0.1);
    assert_eq!(d("-2.5").to_f64(), -2.5);
    assert_eq!(d("0").to_f64().to_bits(), 0.0f64.to_bits());
    assert_eq!(d("0.000000000000000001").to_f64(), 1e-18);
    assert_eq!(d("123456789.123456789").to_f64(), 123_456_789.123_456_79);
    assert_eq!(Decimal::MAX.to_f64(), 1.701_411_834_604_692_3e20);
    assert_eq!(Decimal::MIN.to_f64(), -1.701_411_834_604_692_3e20);
    // 2⁵³ + 1 (a tie in binary64) as a whole decimal: even wins.
    assert_eq!(d("9007199254740993").to_f64(), 9_007_199_254_740_992.0);
    assert_eq!(d("9007199254740995").to_f64(), 9_007_199_254_740_996.0);
    // Just above the tie: the upper neighbour.
    assert_eq!(
        d("9007199254740993.000000000000000001").to_f64(),
        9_007_199_254_740_994.0
    );
    // Just below the next one: still the nearer neighbour.
    assert_eq!(
        d("9007199254740994.999999999999999999").to_f64(),
        9_007_199_254_740_994.0
    );
    assert_eq!(d("0.333333333333333333").to_f64(), 0.333_333_333_333_333_3);
}

#[test]
fn int_of_a_decimal_is_the_same_number_or_a_fault_5_13_3() {
    for (text, n) in [
        ("0", 0),
        ("3", 3),
        ("-3", -3),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(d(text).to_int(), Ok(n), "int({text})");
    }
    for text in [
        // Past the range by one, by one unit, and by far.
        "9223372036854775808",
        "9223372036854775807.000000000000000001",
        "-9223372036854775809",
        "-9223372036854775808.000000000000000001",
        // Whole parts that are 0 modulo 2⁶⁴.
        "18446744073709551616",
        "-18446744073709551616",
        "170141183460469231731",
        // Not whole.
        "1.5",
        "3.000000000000000001",
        "-0.000000000000000001",
    ] {
        assert_eq!(d(text).to_int(), Err(CONVERSION), "int({text})");
    }
    assert_eq!(Decimal::MAX.to_int(), Err(CONVERSION));
    assert_eq!(Decimal::MIN.to_int(), Err(CONVERSION));
    // Rounding first is how a program drops a fraction.
    assert_eq!(d("2.5").trunc().to_int(), Ok(2));
}

#[test]
fn int_of_a_float_is_the_same_number_or_a_fault_5_13_3() {
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    for (x, n) in [
        (0.0, 0),
        (-0.0, 0),
        (3.0, 3),
        (-1e15, -1_000_000_000_000_000),
        (9_007_199_254_740_994.0, 9_007_199_254_740_994),
        (TWO_63.next_down(), 9_223_372_036_854_774_784),
        (-TWO_63, i64::MIN),
    ] {
        assert_eq!(float::to_int(x), Ok(n), "int({x:e})");
    }
    for x in [
        TWO_63,
        (-TWO_63).next_down(),
        1e300,
        -1e300,
        0.5,
        -2.5,
        1f64.next_up(),
        4_503_599_627_370_495.5,
        5e-324,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
    ] {
        assert_eq!(float::to_int(x), Err(CONVERSION), "int({x:e})");
    }
}

#[test]
fn decimal_of_a_float_goes_by_its_shortest_text_5_13_3() {
    for (x, text) in [
        (0.0, "0"),
        (-0.0, "0"),
        (0.1, "0.1"),
        (-0.7, "-0.7"),
        (4.35, "4.35"),
        (0.1 + 0.2, "0.30000000000000004"),
        (1f64.next_up(), "1.0000000000000002"),
        (1e20, "100000000000000000000"),
        (9_007_199_254_740_992.0, "9007199254740992"),
        // The exact value of this float is …4784.
        (9_223_372_036_854_774_784.0, "9223372036854775000"),
        // Halfway between two texts of 17 digits: the even one, as
        // ECMAScript recommends.
        (1_947_180_663_263_639.0 + 0.25, "1947180663263639.2"),
        (-1_125_899_906_842_623.0 - 0.75, "-1125899906842623.8"),
    ] {
        assert_eq!(float::to_decimal(x), Ok(d(text)), "decimal({x:e})");
    }
}

#[test]
fn decimal_of_a_float_rounds_that_text_half_to_even_5_13_3() {
    for (x, count) in [
        // Ties by their digits; the binary values lie beside them, and
        // would give 1, 1 and 3.
        (5e-19, 0),
        (1.5e-18, 2),
        (2.5e-18, 2),
        (-1.5e-18, -2),
        (4.9e-19, 0),
        (5.1e-19, 1),
        (1e-18, 1),
        (9.99e-19, 1),
        (0.0012345678901234567, 1_234_567_890_123_457),
        // Below the 19th place there is nothing to round up.
        (9.999999999999999e-20, 0),
        (9.9e-21, 0),
        (f64::MIN_POSITIVE, 0),
        (5e-324, 0),
        (-5e-324, 0),
    ] {
        assert_eq!(float::to_decimal(x), Ok(units(count)), "decimal({x:e})");
    }
}

#[test]
fn decimal_of_a_float_past_the_range_or_not_finite_is_a_fault_5_13_3() {
    let last = 1.701_411_834_604_692e20;
    assert_eq!(float::to_decimal(last), Ok(d("170141183460469200000")));
    assert_eq!(float::to_decimal(-last), Ok(d("-170141183460469200000")));
    let first = last.next_up();
    // The next float, 170141183460469243904, is past the range, and so is
    // its text.
    assert_eq!(first, 1.701_411_834_604_692_4e20);
    for x in [
        first,
        -first,
        1e21,
        1e38,
        1e39,
        1e300,
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ] {
        assert_eq!(float::to_decimal(x), Err(CONVERSION), "decimal({x:e})");
    }
}

// ── §6.6 float ──────────────────────────────────────────────────────────

#[test]
fn float_operations_follow_ieee_and_never_fault_6_6_1() {
    assert_eq!(float::add(0.1, 0.2), 0.300_000_000_000_000_04);
    assert_eq!(float::sub(1.0, 0.9), 0.099_999_999_999_999_98);
    assert_eq!(float::mul(1e308, 10.0), f64::INFINITY);
    assert_eq!(float::div(1.0, 0.0), f64::INFINITY);
    assert_eq!(float::div(-1.0, 0.0), f64::NEG_INFINITY);
    assert_eq!(float::div(1.0, -0.0), f64::NEG_INFINITY);
    assert!(float::div(0.0, 0.0).is_nan());
    assert_eq!(float::neg(0.0).to_bits(), (-0.0f64).to_bits());
    assert!(float::neg(f64::NAN).is_nan());
}

#[test]
fn float_remainder_truncates_6_6_1() {
    assert_eq!(float::rem(5.5, 2.0), 1.5);
    assert_eq!(float::rem(-5.5, 2.0), -1.5);
    assert_eq!(float::rem(5.5, -2.0), 1.5);
    assert_eq!(float::rem(-5.5, -2.0), -1.5);
    // Round-to-nearest (IEEE remainder) would give -0.5 here.
    assert_eq!(float::rem(5.5, 3.0), 2.5);
    assert_eq!(float::rem(7.0, 7.0), 0.0);
    assert_eq!(float::rem(-7.0, 7.0).to_bits(), (-0.0f64).to_bits());
    assert_eq!(float::rem(3.0, f64::INFINITY), 3.0);
    assert!(float::rem(1.0, 0.0).is_nan());
    assert!(float::rem(f64::INFINITY, 2.0).is_nan());
    assert!(float::rem(f64::NAN, 2.0).is_nan());
}

// ── §6.10 operand table ─────────────────────────────────────────────────

#[test]
fn result_types_of_the_numeric_rows_6_10() {
    use NumType::{Decimal as D, Float as F, Int as I};
    for op in BinOp::ALL {
        let int_int = if op == BinOp::Div { D } else { I };
        assert_eq!(
            num::result_type(op, I, I),
            Some(int_int),
            "int {} int",
            op.symbol()
        );
        for (l, r) in [(D, D), (I, D), (D, I)] {
            assert_eq!(
                num::result_type(op, l, r),
                Some(D),
                "{l:?} {} {r:?}",
                op.symbol()
            );
        }
        assert_eq!(num::result_type(op, F, F), Some(F));
        for (l, r) in [(F, I), (I, F), (F, D), (D, F)] {
            assert_eq!(
                num::result_type(op, l, r),
                None,
                "{l:?} {} {r:?}",
                op.symbol()
            );
        }
    }
}

#[test]
fn evaluation_converts_an_int_beside_a_decimal_6_10() {
    let i = Num::Int;
    let dn = |s| Num::Decimal(d(s));
    let cases = [
        (BinOp::Add, i(1), dn("0.5"), dn("1.5")),
        (BinOp::Sub, dn("0.5"), i(1), dn("-0.5")),
        (BinOp::Mul, i(3), dn("0.1"), dn("0.3")),
        (BinOp::Div, dn("1"), i(4), dn("0.25")),
        (BinOp::Rem, i(7), dn("2.5"), dn("2")),
        (BinOp::Div, i(1), i(4), dn("0.25")),
        (BinOp::Rem, i(-7), i(2), i(-1)),
        (BinOp::Add, i(2), i(2), i(4)),
        (
            BinOp::Rem,
            Num::Float(5.5),
            Num::Float(2.0),
            Num::Float(1.5),
        ),
    ];
    for (op, l, r, want) in cases {
        let got = num::binary(op, l, r);
        assert_eq!(got, Some(Ok(want)), "{l:?} {} {r:?}", op.symbol());
        let ty = num::result_type(op, l.ty(), r.ty());
        assert_eq!(ty, Some(want.ty()));
    }
    for (l, r) in [
        (Num::Float(1.0), Num::Int(1)),
        (Num::Decimal(d("1")), Num::Float(1.0)),
    ] {
        for op in BinOp::ALL {
            assert_eq!(num::binary(op, l, r), None);
        }
    }
}

#[test]
fn evaluation_reports_the_faults_of_each_row() {
    let max = Num::Int(i64::MAX);
    assert_eq!(
        num::binary(BinOp::Add, max, Num::Int(1)),
        Some(Err(OVERFLOW))
    );
    assert_eq!(num::binary(BinOp::Div, max, Num::Int(0)), Some(Err(DIV0)));
    assert_eq!(num::binary(BinOp::Rem, max, Num::Int(0)), Some(Err(DIV0)));
    let dmax = Num::Decimal(Decimal::MAX);
    assert_eq!(
        num::binary(BinOp::Add, dmax, Num::Int(1)),
        Some(Err(OVERFLOW))
    );
    assert_eq!(num::binary(BinOp::Rem, dmax, Num::Int(0)), Some(Err(DIV0)));
    let inf = num::binary(BinOp::Div, Num::Float(1.0), Num::Float(0.0));
    assert_eq!(inf, Some(Ok(Num::Float(f64::INFINITY))));
}

#[test]
fn prefix_minus_keeps_the_type_6_10() {
    assert_eq!(num::negate(Num::Int(5)), Ok(Num::Int(-5)));
    assert_eq!(num::negate(Num::Int(i64::MIN)), Err(OVERFLOW));
    assert_eq!(
        num::negate(Num::Decimal(d("1.5"))),
        Ok(Num::Decimal(d("-1.5")))
    );
    assert_eq!(num::negate(Num::Decimal(Decimal::MIN)), Err(OVERFLOW));
    assert_eq!(num::negate(Num::Float(1.5)), Ok(Num::Float(-1.5)));
}

#[test]
fn numbers_round_trip_through_scalars() {
    for n in [Num::Int(-3), Num::Decimal(d("2.5")), Num::Float(0.5)] {
        assert_eq!(Num::from_scalar(Scalar::from(n)), Some(n));
    }
    assert_eq!(Num::from_scalar(Scalar::Bool(true)), None);
}
