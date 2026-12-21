//! `float`: IEEE 754 binary64 arithmetic (§6.6), and the conversions from
//! `float` (§5.13(3)).
//!
//! The arithmetic never faults; each operation yields an IEEE value,
//! possibly an infinity or NaN. The conversions [`to_int`] and
//! [`to_decimal`] fault with `conversion` where the other type has no
//! value to give.
//!
//! | Operation | Special values |
//! |---|---|
//! | [`add`], [`sub`], [`mul`], [`div`] | As IEEE 754, rounding to nearest, ties to even. `x / 0` is `±∞` for nonzero `x` (the sign is the XOR of the operands' signs, zeros included) and NaN for `x` zero or NaN |
//! | [`rem`] | The truncating remainder, exact. NaN if either operand is NaN, the dividend is infinite or the divisor is zero; the dividend itself if it is finite and the divisor infinite. The result has the dividend's sign (`-0.0 % 1.0` is `-0.0`) |
//! | [`neg`] | Flips the sign, also of zero and NaN |
//!
//! What [`rem`] gives for an infinite operand is C's `fmod`: §6.6(1) does
//! not say (SFI-93).
//!
//! Equality and order, including how NaN compares (§6.6(2)), are §6.3's
//! and belong to T-RT-03's comparison routines.

use core::fmt::{self, Write as _};

use super::{NumFault, decimal, int};
use crate::layout::Decimal;

/// `a + b` (§6.6(1)).
#[inline]
pub fn add(a: f64, b: f64) -> f64 {
    a + b
}

/// `a - b` (§6.6(1)).
#[inline]
pub fn sub(a: f64, b: f64) -> f64 {
    a - b
}

/// `a * b` (§6.6(1)).
#[inline]
pub fn mul(a: f64, b: f64) -> f64 {
    a * b
}

/// `a / b` (§6.6(1)). A zero divisor gives `±∞` or NaN, never a fault.
#[inline]
pub fn div(a: f64, b: f64) -> f64 {
    a / b
}

/// `a % b` (§6.6(1)): what is left of `a` after the whole multiples of `b`,
/// found without rounding. The result is always representable.
/// This is C's `fmod`; IEEE 754's `remainder` differs by rounding the
/// quotient to nearest. See the module table for infinities, zeros and
/// NaN.
#[inline]
pub fn rem(a: f64, b: f64) -> f64 {
    // Rust's `%` on f64 is LLVM's `frem`, which is `fmod`.
    a % b
}

/// Prefix `-a` (§6.10).
#[inline]
pub fn neg(a: f64) -> f64 {
    -a
}

/// 2⁶³, the first whole number past the range of `int`.
const INT_LIMIT: f64 = 9_223_372_036_854_775_808.0;

/// `int(x)` (§5.13(3)): the value of `x` as an `int`, if it is whole and in
/// the range of `int`; anything else, NaN and the infinities included, is
/// the fault `conversion`. `-0.0` is `0`.
#[inline]
pub fn to_int(x: f64) -> Result<i64, NumFault> {
    // −2⁶³ is an `int` and 2⁶³ is not; no range contains NaN.
    if (-INT_LIMIT..INT_LIMIT).contains(&x) && x.trunc() == x {
        Ok(x as i64)
    } else {
        Err(NumFault::Conversion)
    }
}

/// `decimal(x)` (§5.13(3)): the decimal of `x`'s shortest text, rounded at
/// the 18th place, a tie going to the even neighbour. NaN, an infinity, or
/// a number outside the range of `decimal` is the fault `conversion`.
///
/// The text decides, not the binary value behind it: `0.1` gives exactly
/// `0.1`, although the `float` is a little more, and `2.5e-18` is a tie
/// that goes to `2e-18`, although the `float` is above the tie.
///
/// Does not allocate. A whole number below 2⁵³ in magnitude converts as an
/// `int` does; any other takes the time the standard library needs to find
/// the shortest digits.
pub fn to_decimal(x: f64) -> Result<Decimal, NumFault> {
    // Below 2⁵³ a text with fewer digits than a whole number is at least
    // one away from it, too far to read back as it: a whole number there is
    // its own shortest text.
    if let Ok(n) = to_int(x)
        && n.unsigned_abs() < 1 << 53
    {
        return Ok(int::to_decimal(n));
    }
    if !x.is_finite() {
        return Err(NumFault::Conversion);
    }
    let text = Shortest::of(x.abs());
    let exponent = text.exponent();
    let digits = even_of_a_tie(x.abs(), text.digits, exponent);
    decimal::from_digits(digits, exponent, x.is_sign_negative())
}

/// The last digit of `digits × 10^exponent`, the shortest text the standard
/// library gives for `x`, made even if `x` lies exactly halfway between two
/// texts of that length.
///
/// `1947180663263639.25` reads back from `…639.2` and from `…639.3`, equally
/// far from it. ECMAScript, whose form §24.2 gives a `float`, recommends
/// the even one, and V8 prints that; Rust's library prints the upper one.
/// `decimal(x)` must be the number that `str(x)` shows, so whoever writes
/// the text form of a `float` has to settle ties in the same way.
///
/// Only texts with one to 18 places are looked at. With none there is no
/// tie: two texts `10^exponent` apart read back as one float only if the
/// gap between floats there, a power of two, is at least that wide, and no
/// multiple of it is an odd multiple of half of `10^exponent`. With more, the
/// rounding to 18 places gives the same for both: twice the digits is one
/// off a multiple of 5, so the last digits are 2 and 3, or 7 and 8, on one
/// side of a 5.
fn even_of_a_tie(x: f64, digits: u64, exponent: i32) -> u64 {
    if digits & 1 == 0 || !(-18..0).contains(&exponent) {
        return digits;
    }
    let places = exponent.unsigned_abs();
    // x = mantissa × 2^power; a float of so few places is not subnormal.
    let bits = x.to_bits();
    let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
    let power = (bits >> 52) as i32 - 1075;
    // 2x × 10^places = product × 2^-shift. At a tie it is odd: one off
    // twice the digits.
    let product = u128::from(mantissa) * 5u128.pow(places);
    let shift = -(power + places as i32 + 1);
    if shift < 0 || product.trailing_zeros() != shift.unsigned_abs() {
        return digits;
    }
    let odd = product >> shift;
    let twice = 2 * u128::from(digits);
    if odd == twice - 1 {
        digits - 1
    } else if odd == twice + 1 {
        digits + 1
    } else {
        digits
    }
}

/// The shortest digits that read back as a `float`, taken from the standard
/// library's `{:e}` form (`1.25e-7`) as it is written, so no buffer is
/// needed. That form has at most 17 digits, and of several texts as short
/// it is a nearest one ([`even_of_a_tie`] settles which of two).
#[derive(Default)]
struct Shortest {
    /// The digits, without the point.
    digits: u64,
    /// How many of them follow the point.
    places: i32,
    /// The exponent's magnitude, and whether it is negative.
    power: i32,
    negative_power: bool,
    /// What has been passed: the point, the `e`.
    point: bool,
    e: bool,
}

impl Shortest {
    /// The text of `x`, which is finite and positive.
    fn of(x: f64) -> Shortest {
        let mut text = Shortest::default();
        match write!(text, "{x:e}") {
            Ok(()) => text,
            Err(_) => panic!("the exponent form of a finite float"),
        }
    }

    /// The power of ten of the last digit.
    fn exponent(&self) -> i32 {
        let power = if self.negative_power {
            -self.power
        } else {
            self.power
        };
        power - self.places
    }
}

impl fmt::Write for Shortest {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.bytes() {
            match c {
                b'0'..=b'9' if self.e => self.power = self.power * 10 + i32::from(c - b'0'),
                b'0'..=b'9' => {
                    self.digits = self.digits * 10 + u64::from(c - b'0');
                    self.places += i32::from(self.point);
                }
                b'.' => self.point = true,
                b'e' => self.e = true,
                b'-' if self.e => self.negative_power = true,
                _ => return Err(fmt::Error),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortest_digits_are_read_from_the_exponent_form() {
        let cases = [
            (0.1, 1, -1),
            (1.25e-7, 125, -9),
            (5e-324, 5, -324),
            (1.701411834604692e20, 1_701_411_834_604_692, 5),
            (f64::MAX, 17_976_931_348_623_157, 292),
            (f64::MIN_POSITIVE, 22_250_738_585_072_014, -324),
        ];
        for (x, digits, exponent) in cases {
            let text = Shortest::of(x);
            assert_eq!((text.digits, text.exponent()), (digits, exponent), "{x:e}");
        }
    }

    #[test]
    fn a_float_halfway_between_two_texts_takes_the_even_one() {
        // What ECMAScript engines print for each.
        let cases = [
            (1_947_180_663_263_639.0 + 0.25, 19_471_806_632_636_392, -1),
            (886_296_590_936_352.0 + 0.25, 8_862_965_909_363_522, -1),
            (1_125_899_906_842_623.0 + 0.75, 11_258_999_068_426_238, -1),
            (111_731_641_309_192.0 + 0.375, 11_173_164_130_919_238, -2),
        ];
        for (x, digits, exponent) in cases {
            // Whichever of the two the standard library gives.
            for given in [digits, Shortest::of(x).digits] {
                assert_eq!(even_of_a_tie(x, given, exponent), digits, "{x}");
            }
        }
        // Not a tie: an odd digit stays.
        assert_eq!(even_of_a_tie(0.3, 3, -1), 3);
        assert_eq!(even_of_a_tie(0.1, 1, -1), 1);
    }

    #[test]
    fn rem_is_exact_where_naive_formula_rounds() {
        // a − b·trunc(a/b) evaluated in floats loses the answer here; the
        // exact remainder of 1e300 by 3 is a small integer-valued float.
        let r = rem(1e300, 3.0);
        assert!((0.0..3.0).contains(&r));
        assert_eq!(r.fract(), 0.0);
        // 0.1 is slightly above 1/10; 1.0 holds 9 of it with a remainder
        // just below 0.1 (not ~0, which IEEE remainder would give).
        let r = rem(1.0, 0.1);
        assert!(r > 0.09 && r < 0.1, "{r}");
    }
}
