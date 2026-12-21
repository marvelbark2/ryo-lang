//! `decimal`: exact base-ten arithmetic on a signed 128-bit count of
//! 10⁻¹⁸ (§6.5).
//!
//! The operators are free functions ([`add`], [`sub`], [`neg`], [`mul`],
//! [`div`], [`rem`]); rounding, conversions and the text form are methods
//! of [`Decimal`] added from this module ([`Decimal::round`],
//! [`Decimal::from_int`], [`Decimal::to_f64`], [`Decimal::fixed`], and the
//! text form: [`parse`] and `Display`).
//!
//! # Algorithms
//!
//! Signs are taken off first and put back last; every step in between
//! works on magnitudes up to `2¹²⁷` (the magnitude of [`Decimal::MIN`]).
//! Rounding half to even is symmetric in sign, so rounding the magnitude
//! is rounding the value.
//!
//! - [`mul`]: the exact product of the two counts has up to 254 bits. It
//!   is divided by 10¹⁸ with the scale's precomputed reciprocal (two
//!   multiplications per quotient limb, no hardware division), the
//!   remainder decides the rounding, and the rounded quotient is checked
//!   against the range. Products whose quotient cannot fit are refused
//!   before any division.
//! - [`div`]: the dividend's count times 10¹⁸ (up to 188 bits) is divided
//!   by the divisor's count: by one limb with the divisor's reciprocal
//!   (one hardware division to form it), by two limbs with a two-digit
//!   Knuth division (one hardware division per quotient limb). The
//!   remainder, compared with the divisor, decides the rounding.
//! - [`rem`]: both operands are multiples of 10⁻¹⁸, so `a − b × t` with
//!   `t` the exact quotient truncated is the integer remainder of the two
//!   counts. It is exact and never overflows.
//!
//! # The remainder's quotient
//!
//! §6.5(4) truncates a quotient to find `t`. This module truncates the
//! exact quotient, not the result of the `/` operator (which has already
//! been rounded at the 18th place): with the operator's result, a quotient
//! within half a unit below a whole number would round up first, and the
//! remainder would take the wrong sign (for example `5.999999999999999999
//! % 3` would be `-0.000000000000000001`). The exact reading also agrees
//! with §6.6(1), which gives `float` the remainder that `int` and `decimal`
//! have.

use super::wide::{POW10, SCALE, div_192_by_128, div_by_scale, mul_128x64, mul_128x128};
use super::{NumFault, Rounding};
use crate::layout::Decimal;

/// The magnitude of [`Decimal::MIN`].
const MIN_MAGNITUDE: u128 = 1 << 127;

/// Whether rounding the quotient `q` (remainder `r`, divisor `d`, with
/// `r < d`) half to even goes up by one.
#[inline(always)]
pub(crate) const fn half_even_up(q: u128, r: u128, d: u128) -> bool {
    let rest = d - r;
    r > rest || (r == rest && q & 1 == 1)
}

/// The decimal with magnitude `m` and the given sign, or `overflow` if it
/// is outside the range.
#[inline(always)]
const fn signed(m: u128, negative: bool) -> Result<Decimal, NumFault> {
    if negative {
        if m <= MIN_MAGNITUDE {
            // For m = 2¹²⁷ the cast gives i128::MIN, which negates to
            // itself: the value -2¹²⁷.
            Ok(Decimal((m as i128).wrapping_neg()))
        } else {
            Err(NumFault::Overflow)
        }
    } else if m < MIN_MAGNITUDE {
        Ok(Decimal(m as i128))
    } else {
        Err(NumFault::Overflow)
    }
}

/// `a + b`: exact (§6.5(2)).
#[inline]
pub fn add(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    match a.0.checked_add(b.0) {
        Some(n) => Ok(Decimal(n)),
        None => Err(NumFault::Overflow),
    }
}

/// `a - b`: exact (§6.5(2)).
#[inline]
pub fn sub(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    match a.0.checked_sub(b.0) {
        Some(n) => Ok(Decimal(n)),
        None => Err(NumFault::Overflow),
    }
}

/// Prefix `-a`: exact (§6.5(2)). `-Decimal::MIN` is `overflow`.
#[inline]
pub fn neg(a: Decimal) -> Result<Decimal, NumFault> {
    match a.0.checked_neg() {
        Some(n) => Ok(Decimal(n)),
        None => Err(NumFault::Overflow),
    }
}

/// `a * b` (§6.5(3)): the product, rounded once at the 18th place with
/// ties to even; `overflow` if the rounded product is outside the range.
#[inline]
pub fn mul(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    let negative = (a.0 ^ b.0) < 0;
    let (x, y) = (a.0.unsigned_abs(), b.0.unsigned_abs());
    let (q, r) = if (x | y) >> 64 == 0 {
        // Both counts fit one limb: the product fits 128 bits.
        let p = x * y;
        match div_by_scale([p as u64, (p >> 64) as u64, 0, 0]) {
            Some(qr) => qr,
            None => return Err(NumFault::Overflow),
        }
    } else {
        match div_by_scale(mul_128x128(x, y)) {
            Some(qr) => qr,
            None => return Err(NumFault::Overflow),
        }
    };
    // Rounding up wraps only for q = 2¹²⁸ − 1, which overflows either way;
    // `signed` checks the range of the rounded quotient.
    let q = if half_even_up(q, u128::from(r), u128::from(SCALE)) {
        match q.checked_add(1) {
            Some(q) => q,
            None => return Err(NumFault::Overflow),
        }
    } else {
        q
    };
    signed(q, negative)
}

/// `a / b` (§6.5(3)): the quotient, rounded once at the 18th place with
/// ties to even. A zero divisor is `division_by_zero`; a rounded quotient
/// beyond the range is `overflow`.
#[inline]
pub fn div(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    if b.0 == 0 {
        return Err(NumFault::DivisionByZero);
    }
    let negative = (a.0 ^ b.0) < 0;
    let (x, y) = (a.0.unsigned_abs(), b.0.unsigned_abs());
    let (q, r) = match div_192_by_128(mul_128x64(x, SCALE), y) {
        Some(qr) => qr,
        None => return Err(NumFault::Overflow),
    };
    let q = if half_even_up(q, r, y) {
        match q.checked_add(1) {
            Some(q) => q,
            None => return Err(NumFault::Overflow),
        }
    } else {
        q
    };
    signed(q, negative)
}

/// `a % b` (§6.5(4)): the dividend less the divisor times the truncated
/// exact quotient (see the module note on which quotient). The
/// result has the sign of `a` (or is zero) and a magnitude below `|b|`;
/// it is exact and never overflows. A zero divisor is `division_by_zero`.
#[inline]
pub fn rem(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    if b.0 == 0 {
        return Err(NumFault::DivisionByZero);
    }
    // checked_rem is None only for (MIN, -1 unit) once b != 0; the
    // remainder there is 0.
    Ok(Decimal(a.0.checked_rem(b.0).unwrap_or(0)))
}

pub use super::text::parse;

impl Decimal {
    /// The `decimal` equal to the `int` `a` (§6.5(5)); exact.
    #[inline]
    pub const fn from_int(a: i64) -> Decimal {
        super::int::to_decimal(a)
    }

    /// `x.round(places, mode)` (§6.5(7), §26.3): the value rounded to
    /// `places` digits after the point with `mode`.
    ///
    /// `places` of 18 or more leaves the value unchanged, since a `decimal`
    /// has 18 places. The result is `overflow` if rounding away from zero
    /// leaves the range (for example [`Decimal::MAX`] rounded up to a whole
    /// number). `places` is unsigned: §26.3 does not say what a negative
    /// `places` means, so the binding of `round` (T-SL-03) handles it.
    pub fn round(self, places: u32, mode: Rounding) -> Result<Decimal, NumFault> {
        if places >= Decimal::SCALE {
            return Ok(self);
        }
        let unit = u128::from(POW10[(Decimal::SCALE - places) as usize]);
        let negative = self.0 < 0;
        let m = self.0.unsigned_abs();
        let (q, r) = (m / unit, m % unit);
        if r == 0 {
            return Ok(self);
        }
        let away = match mode {
            Rounding::HalfEven => half_even_up(q, r, unit),
            Rounding::HalfUp => r >= unit - r,
            Rounding::HalfDown => r > unit - r,
            Rounding::Up => true,
            Rounding::Down => false,
            Rounding::Ceiling => !negative,
            Rounding::Floor => negative,
        };
        // q ≤ 2¹²⁷ / 10, so q + 1 and (q + 1)·unit ≤ 2¹²⁷ + unit fit u128;
        // `signed` checks the range.
        let q = q + u128::from(away);
        signed(q * unit, negative)
    }

    /// `x.floor()` (§26.3): the largest whole number not above the value.
    /// `overflow` below the smallest whole `decimal`.
    #[inline]
    pub fn floor(self) -> Result<Decimal, NumFault> {
        self.round(0, Rounding::Floor)
    }

    /// `x.ceil()` (§26.3): the smallest whole number not below the value.
    /// `overflow` above the largest whole `decimal`.
    #[inline]
    pub fn ceil(self) -> Result<Decimal, NumFault> {
        self.round(0, Rounding::Ceiling)
    }

    /// `x.trunc()` (§26.3): the whole part, dropping the fraction. Never
    /// overflows.
    #[inline]
    pub fn trunc(self) -> Decimal {
        let unit = SCALE as i128;
        Decimal(self.0 / unit * unit)
    }

    /// `float(x)` (§6.6(3)): the binary64 value nearest to the value, ties
    /// to even.
    ///
    /// Counts up to `2⁵³` convert exactly and are divided by 10¹⁸ (also
    /// exact in binary64) in one correctly rounded division. Larger ones
    /// are written out in full on the stack and read by the standard
    /// library's correctly rounded parser. Neither path allocates.
    pub fn to_f64(self) -> f64 {
        const EXACT: u128 = 1 << 53;
        if self.0.unsigned_abs() <= EXACT {
            return self.0 as f64 / 1e18;
        }
        let mut buf = super::text::Buf::new();
        let text = super::text::write_exact(self, &mut buf);
        match text.parse::<f64>() {
            Ok(f) => f,
            Err(_) => panic!("the exact digits of a decimal read as a float"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Decimal {
        s.parse().unwrap()
    }

    #[test]
    fn product_and_quotient_ties_round_to_even() {
        // 1e-18 × 0.5 is exactly half a unit: to 0, the even neighbour.
        assert_eq!(mul(Decimal(1), d("0.5")), Ok(Decimal(0)));
        assert_eq!(mul(Decimal(3), d("0.5")), Ok(Decimal(2)));
        assert_eq!(mul(Decimal(-3), d("0.5")), Ok(Decimal(-2)));
        assert_eq!(mul(Decimal(5), d("0.5")), Ok(Decimal(2)));
        assert_eq!(div(Decimal(1), d("2")), Ok(Decimal(0)));
        assert_eq!(div(Decimal(3), d("2")), Ok(Decimal(2)));
        assert_eq!(div(Decimal(-5), d("2")), Ok(Decimal(-2)));
    }

    #[test]
    fn signed_edges() {
        assert_eq!(signed(1 << 127, true), Ok(Decimal::MIN));
        assert_eq!(signed(1 << 127, false), Err(NumFault::Overflow));
        assert_eq!(signed((1 << 127) - 1, false), Ok(Decimal::MAX));
        assert_eq!(signed((1 << 127) + 1, true), Err(NumFault::Overflow));
        assert_eq!(signed(0, true), Ok(Decimal(0)));
    }

    #[test]
    fn trunc_matches_round_down() {
        for s in ["1.5", "-1.5", "0.999", "-0.999", "7", "-7", "0"] {
            assert_eq!(Ok(d(s).trunc()), d(s).round(0, Rounding::Down), "{s}");
        }
        assert_eq!(Decimal::MIN.trunc(), d("-170141183460469231731"));
        assert_eq!(Decimal::MAX.trunc(), d("170141183460469231731"));
    }
}
