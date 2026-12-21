//! `int`: checked 64-bit integer arithmetic (§6.4).
//!
//! Every function here returns the value of §6.4 or the fault it names;
//! none wraps, saturates or panics. The faults are [`NumFault::Overflow`]
//! (a result outside the range of `int`) and [`NumFault::DivisionByZero`].
//!
//! Two results follow from the range rather than from a sentence of §6.4:
//!
//! - prefix `-` of `i64::MIN` ([`neg`]): §6.4(2) names `+`, `-` and `*`
//!   only; the result is outside the range, so this is `overflow` rather
//!   than a wrapped value;
//! - `i64::MIN.div(-1)` ([`div`]): the quotient `2⁶³` is outside the range,
//!   so this is `overflow`. The remainder `i64::MIN % -1` is `0`, which is
//!   in range, and §6.4(4)'s identity holds for it.

use super::NumFault;
use super::wide::SCALE;
use crate::layout::Decimal;

/// `a + b` (§6.4(2)).
#[inline]
pub fn add(a: i64, b: i64) -> Result<i64, NumFault> {
    a.checked_add(b).ok_or(NumFault::Overflow)
}

/// `a - b` (§6.4(2)).
#[inline]
pub fn sub(a: i64, b: i64) -> Result<i64, NumFault> {
    a.checked_sub(b).ok_or(NumFault::Overflow)
}

/// `a * b` (§6.4(2)).
#[inline]
pub fn mul(a: i64, b: i64) -> Result<i64, NumFault> {
    a.checked_mul(b).ok_or(NumFault::Overflow)
}

/// Prefix `-a` (§6.10). `-i64::MIN` is `overflow` (see the module note).
#[inline]
pub fn neg(a: i64) -> Result<i64, NumFault> {
    a.checked_neg().ok_or(NumFault::Overflow)
}

/// `a.div(b)` (§6.4(4)): truncating division.
///
/// A zero divisor is `division_by_zero`; `i64::MIN.div(-1)` is `overflow`
/// (see the module note).
#[inline]
pub fn div(a: i64, b: i64) -> Result<i64, NumFault> {
    if b == 0 {
        return Err(NumFault::DivisionByZero);
    }
    a.checked_div(b).ok_or(NumFault::Overflow)
}

/// `a % b` (§6.4(4)): the remainder of truncating division. It is zero
/// or has the dividend's sign, and `div(a, b) * b + rem(a, b)` gives back
/// `a`.
///
/// A zero divisor is `division_by_zero`. `i64::MIN % -1` is `0`.
#[inline]
pub fn rem(a: i64, b: i64) -> Result<i64, NumFault> {
    if b == 0 {
        return Err(NumFault::DivisionByZero);
    }
    // checked_rem is None only for (MIN, -1) once b != 0; the remainder
    // there is 0.
    Ok(a.checked_rem(b).unwrap_or(0))
}

/// `a / b` on two `int`s (§6.4(3)): a `decimal`, rounded as §6.5(3)
/// rounds `/` (once, at the 18th place, ties to even).
///
/// It equals [`decimal::div`](super::decimal::div) of the two operands
/// converted to `decimal`, and never overflows: `|a / b| ≤ 2⁶³`. A zero
/// divisor is `division_by_zero`.
#[inline]
pub fn div_to_decimal(a: i64, b: i64) -> Result<Decimal, NumFault> {
    if b == 0 {
        return Err(NumFault::DivisionByZero);
    }
    let negative = (a ^ b) < 0;
    // |a|·10¹⁸ < 2⁶³·2⁶⁰ fits u128.
    let n = u128::from(a.unsigned_abs()) * u128::from(SCALE);
    let d = u128::from(b.unsigned_abs());
    let q = n / d;
    let r = n - q * d;
    // q ≤ 2⁶³·10¹⁸ < 2¹²⁶, so neither rounding nor the sign can overflow.
    let q = q + u128::from(super::decimal::half_even_up(q, r, d));
    let q = q as i128;
    Ok(Decimal(if negative { -q } else { q }))
}

/// The `decimal` equal to `a` (§6.5(5)). Exact: `|a|·10¹⁸ < 2¹²⁷`.
#[inline]
pub const fn to_decimal(a: i64) -> Decimal {
    Decimal(a as i128 * SCALE as i128)
}

/// `float(a)`: the binary64 value nearest to `a`, ties to even (§6.6(3)).
/// Exact for `|a| ≤ 2⁵³`.
#[inline]
pub const fn to_float(a: i64) -> f64 {
    a as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rem_and_div_satisfy_the_identity_where_both_exist() {
        let vals = [
            i64::MIN,
            i64::MIN + 1,
            -7,
            -3,
            -2,
            -1,
            0,
            1,
            2,
            3,
            7,
            i64::MAX - 1,
            i64::MAX,
        ];
        for a in vals {
            for b in vals {
                if b == 0 {
                    continue;
                }
                let r = rem(a, b).unwrap();
                if let Ok(q) = div(a, b) {
                    assert_eq!(i128::from(a), i128::from(q) * i128::from(b) + i128::from(r));
                }
                assert!(r == 0 || (r < 0) == (a < 0), "{a} % {b} = {r}");
                assert!(i128::from(r).abs() < i128::from(b).abs());
            }
        }
    }

    #[test]
    fn conversions() {
        assert_eq!(to_decimal(1), Decimal::ONE);
        assert_eq!(to_decimal(i64::MIN).0, -(1i128 << 63) * 10i128.pow(18));
        assert_eq!(to_float(1 << 53), 9_007_199_254_740_992.0);
        // 2⁵³ + 1 is a tie between 2⁵³ and 2⁵³ + 2; the even one wins.
        assert_eq!(to_float((1 << 53) + 1), 9_007_199_254_740_992.0);
        assert_eq!(to_float((1 << 53) + 3), 9_007_199_254_740_996.0);
    }
}
