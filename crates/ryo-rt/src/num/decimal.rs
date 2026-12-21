//! The arithmetic of [`Decimal`], whose count of 10⁻¹⁸ is an `i128`
//! (§6.5).
//!
//! The operators are free functions ([`add`], [`sub`], [`neg`], [`mul`],
//! [`div`], [`rem`]). Rounding, conversions and the text form are methods
//! that [`num`](super) adds to [`Decimal`]: [`Decimal::round`],
//! [`Decimal::from_int`], [`Decimal::to_int`], [`Decimal::to_f64`],
//! [`Decimal::write_text`] and [`Decimal::fixed`]. [`parse`] reads the text
//! form, and [`float::to_decimal`](super::float::to_decimal) converts from
//! `float`.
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
//!   multiplications per quotient limb, no division), the remainder decides
//!   the rounding, and the rounded quotient is checked against the range.
//!   Products whose quotient cannot fit are refused before that.
//! - [`div`]: the dividend's count times 10¹⁸ (up to 188 bits) is divided
//!   by the divisor's count, of one or two limbs, with the divisor's
//!   reciprocal. Forming that takes one division of 128 bits by 64, which
//!   is a call to a library routine and, on a processor without such an
//!   instruction (aarch64), most of the cost (`wide.rs`). The remainder,
//!   compared with the divisor, decides the rounding.
//! - [`rem`]: both operands are multiples of 10⁻¹⁸, so `a − b × t` with
//!   `t` the exact quotient truncated is the integer remainder of the two
//!   counts. It is exact and never overflows.
//!
//! # The remainder's quotient
//!
//! The `t` of §6.5(4) is the exact quotient truncated, not the result of
//! the `/` operator (which has already been rounded at the 18th place):
//! §6.6(1) says that `int`, `decimal` and `float` have one remainder, and
//! that no rounding happens on the way to it. With the operator's result, a
//! quotient within half a unit below a whole number would round up first
//! and the remainder would take the wrong sign (`5.999999999999999999 % 3`
//! would be `-0.000000000000000001`).

use super::wide::{
    POW10, SCALE, div_192_by_128, div_by_scale, mul_128x64, mul_128x128, split_scale,
};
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
/// ties to even. A zero divisor is `division_by_zero` (§9.3(2)); a rounded
/// quotient beyond the range is `overflow`.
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

/// `a % b` (§6.5(4)): what is left of `a` after the whole multiples of `b`
/// (see the module note on the quotient). The result has the sign of `a`
/// (or is zero) and a magnitude below `|b|`; it is exact and never
/// overflows. A zero divisor is `division_by_zero` (§9.3(2)).
#[inline]
pub fn rem(a: Decimal, b: Decimal) -> Result<Decimal, NumFault> {
    if b.0 == 0 {
        return Err(NumFault::DivisionByZero);
    }
    // checked_rem is None only for (MIN, -1 unit) once b != 0; the
    // remainder there is 0.
    Ok(Decimal(a.0.checked_rem(b.0).unwrap_or(0)))
}

/// `digits × 10^exponent` with the given sign, rounded half to even at the
/// 18th place, or `conversion` if that is outside the range. `digits` is
/// nonzero and below 10¹⁷, the digits of a `float`'s shortest text.
pub(super) fn from_digits(digits: u64, exponent: i32, negative: bool) -> Result<Decimal, NumFault> {
    debug_assert!(digits != 0 && digits < POW10[17]);
    let digits = u128::from(digits);
    // The count of 10⁻¹⁸ is digits × 10^power.
    let power = exponent + Decimal::SCALE as i32;
    let count = if power >= 0 {
        // A power or a product past u128 is past the range too.
        10u128
            .checked_pow(power.unsigned_abs())
            .and_then(|p| digits.checked_mul(p))
            .ok_or(NumFault::Conversion)?
    } else {
        match POW10.get(power.unsigned_abs() as usize) {
            Some(&unit) => {
                let unit = u128::from(unit);
                let (q, r) = (digits / unit, digits % unit);
                q + u128::from(half_even_up(q, r, unit))
            }
            // Below 10¹⁷ ÷ 10¹⁹: under half a unit.
            None => 0,
        }
    };
    signed(count, negative).map_err(|_| NumFault::Conversion)
}

pub use super::text::parse;

impl Decimal {
    /// The `decimal` equal to the `int` `a`; exact. The implicit
    /// conversion of §5.11 and `decimal(x)` of an `int` (§5.13(3)).
    #[inline]
    pub const fn from_int(a: i64) -> Decimal {
        super::int::to_decimal(a)
    }

    /// `int(x)` (§5.13(3)): the value as an `int`, if it is whole and in
    /// the range of `int`; anything else is the fault `conversion`. A
    /// fraction is never rounded away: the program rounds first.
    pub fn to_int(self) -> Result<i64, NumFault> {
        let (whole, fraction) = split_scale(self.0.unsigned_abs());
        if fraction != 0 {
            return Err(NumFault::Conversion);
        }
        // whole < 2⁶⁸, so neither the cast nor the sign can wrap.
        let whole = whole as i128;
        i64::try_from(if self.0 < 0 { -whole } else { whole }).map_err(|_| NumFault::Conversion)
    }

    /// `x.round(places, mode)` (§6.5(7), §26.3): keeps `places` places,
    /// and `mode` decides which neighbour the rest goes to.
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

    /// `float(x)` (§5.13(3)): the binary64 value nearest to the value, a
    /// tie going to the even one.
    ///
    /// The count, shifted left to fill 128 bits, is divided by 10¹⁸ with
    /// the scale's reciprocal. The quotient has at least 68 bits, so with
    /// "the remainder is not zero" or-ed into its lowest bit it rounds to
    /// the 53 bits of a `float` exactly as the true quotient does, once.
    /// Scaling back by the power of two is exact, because no `decimal` is
    /// near the ends of `float`'s exponents. No text, no allocation, and
    /// one reciprocal division whatever the value: about as long as a
    /// [`mul`].
    pub fn to_f64(self) -> f64 {
        let m = self.0.unsigned_abs();
        if m == 0 {
            return 0.0;
        }
        let shift = m.leading_zeros();
        let (q, r) = split_scale(m << shift);
        let nearest = (q | u128::from(r != 0)) as f64;
        // 2^-shift, by its exponent field.
        let scale = f64::from_bits(u64::from(1023 - shift) << 52);
        let f = nearest * scale;
        if self.0 < 0 { -f } else { f }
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
