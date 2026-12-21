//! The text form of a `decimal`: printing ([`Display`](fmt::Display),
//! [`Decimal::fixed`]) and parsing ([`parse`], [`FromStr`]).
//!
//! # Printing
//!
//! The [`Display`](fmt::Display) form is the shortest exact one: an
//! optional `-`, the whole part, and, only if the value is not whole, a
//! point followed by the fraction without trailing zeros. `2.50` prints as
//! `2.5`, `2` as `2`, [`Decimal::MIN`] as
//! `-170141183460469231731.687303715884105728`. Zero has no sign. It reads
//! back as the same value. The width, fill and `+` flags of the formatter
//! apply as for integers.
//!
//! [`Decimal::fixed`] prints exactly the requested number of places,
//! rounded half to even (§26.3).
//!
//! # Parsing
//!
//! [`parse`] reads an optional `-`, one or more ASCII digits, and
//! optionally a point followed by one to 18 digits: the shape of a
//! `DECIMAL` or `INT` literal (§2.6) without the `_` separators, which are
//! source syntax and the compiler's to read. Leading zeros are allowed.
//! Anything else is refused, never rounded or clamped: more than 18 places
//! ([`ParseDecimalError::TooManyFractionDigits`], as §2.6(2) refuses such a
//! literal) or a value outside the range
//! ([`ParseDecimalError::OutOfRange`]).
//!
//! Neither direction allocates: the text of one value fits a 48-byte
//! stack buffer.

use core::fmt::{self, Write as _};
use core::str::FromStr;

use super::decimal::half_even_up;
use super::wide::{POW10, split_scale};
use crate::layout::Decimal;

/// The most bytes the exact text of a decimal takes: a sign, 21 whole
/// digits, a point and 18 fraction digits (41), rounded up.
const BUF_LEN: usize = 48;

/// A stack buffer for the text of one decimal.
pub(crate) struct Buf([u8; BUF_LEN]);

impl Buf {
    pub(crate) const fn new() -> Buf {
        Buf([0; BUF_LEN])
    }

    fn as_str(&self, len: usize) -> &str {
        match core::str::from_utf8(&self.0[..len]) {
            Ok(s) => s,
            Err(_) => panic!("decimal text is ASCII"),
        }
    }
}

/// Writes the digits of `v` at `out[at..]`, zero-padded to at least
/// `width` digits, and returns the end.
fn put_u64(out: &mut [u8], at: usize, mut v: u64, width: usize) -> usize {
    let mut tmp = [b'0'; 20];
    let mut i = tmp.len();
    while v != 0 {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    let n = (tmp.len() - i).max(width).max(1);
    // Digits beyond the 20 of a u64 are padding zeros.
    let pad = n.saturating_sub(tmp.len());
    out[at..at + pad].fill(b'0');
    out[at + pad..at + n].copy_from_slice(&tmp[tmp.len() - (n - pad)..]);
    at + n
}

/// Writes the digits of a whole number `w < 10³⁶` at `out[at..]` and
/// returns the end.
fn put_whole(out: &mut [u8], at: usize, w: u128) -> usize {
    let (hi, lo) = split_scale(w);
    if hi == 0 {
        put_u64(out, at, lo, 1)
    } else {
        // hi < 10¹⁸ for every whole part this module prints.
        let at = put_u64(out, at, hi as u64, 1);
        put_u64(out, at, lo, 18)
    }
}

/// Writes the magnitude `m` (a count of 10⁻¹⁸) at `out[at..]`: the whole
/// part, then a point and the 18 fraction digits, with trailing zeros (and
/// the point, for a whole number) removed if `trim`. Returns the end.
fn put_magnitude(out: &mut [u8], at: usize, m: u128, trim: bool) -> usize {
    let (whole, frac) = split_scale(m);
    let mut end = put_whole(out, at, whole);
    if frac == 0 && trim {
        return end;
    }
    out[end] = b'.';
    end = put_u64(out, end + 1, frac, 18);
    if trim {
        while out[end - 1] == b'0' {
            end -= 1;
        }
    }
    end
}

/// The exact text of `d` with all 18 places, in `buf`.
pub(crate) fn write_exact(d: Decimal, buf: &mut Buf) -> &str {
    let mut at = 0;
    if d.0 < 0 {
        buf.0[0] = b'-';
        at = 1;
    }
    let len = put_magnitude(&mut buf.0, at, d.0.unsigned_abs(), false);
    buf.as_str(len)
}

/// The shortest exact text: an optional `-`, the whole part, and, only if
/// the value is not whole, a point followed by the fraction without
/// trailing zeros. `2.50` prints as `2.5`, `2` as `2`, [`Decimal::MIN`] as
/// `-170141183460469231731.687303715884105728`; zero has no sign. It reads
/// back with [`parse`] as the same value. The width, fill, `+` and `0`
/// flags apply as for integers. [`Decimal::fixed`] prints a fixed number of
/// places instead.
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = Buf::new();
        let len = put_magnitude(&mut buf.0, 0, self.0.unsigned_abs(), true);
        f.pad_integral(self.0 >= 0, "", buf.as_str(len))
    }
}

/// A `decimal` printed with a fixed number of places: what
/// [`Decimal::fixed`] returns. Its [`Display`](fmt::Display) writes the
/// text; formatting flags (width, fill, `+`) are ignored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fixed {
    value: Decimal,
    places: u32,
}

impl Decimal {
    /// `x.fixed(places)` (§26.3): the value rounded half to even to
    /// `places` digits after the point, printed with exactly that many
    /// (no point when `places` is 0; zeros appended beyond 18 places).
    ///
    /// A value that rounds to zero prints without a sign. Printing cannot
    /// overflow: [`Decimal::MAX`]`.fixed(0)` is `170141183460469231732`,
    /// one more than the largest whole `decimal`. As for
    /// [`Decimal::round`], a negative `places` is the binding's (T-SL-03).
    #[inline]
    pub const fn fixed(self, places: u32) -> Fixed {
        Fixed {
            value: self,
            places,
        }
    }
}

impl fmt::Display for Fixed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let negative = self.value.0 < 0;
        let m = self.value.0.unsigned_abs();
        let mut buf = Buf::new();
        if self.places >= Decimal::SCALE {
            if negative {
                f.write_char('-')?;
            }
            let len = put_magnitude(&mut buf.0, 0, m, false);
            f.write_str(buf.as_str(len))?;
            for _ in Decimal::SCALE..self.places {
                f.write_char('0')?;
            }
            return Ok(());
        }
        let places = self.places as usize;
        let unit = u128::from(POW10[Decimal::SCALE as usize - places]);
        let (q, r) = (m / unit, m % unit);
        // q ≤ 2¹²⁷ / 10, so q + 1 cannot wrap.
        let q = q + u128::from(half_even_up(q, r, unit));
        let p = u128::from(POW10[places]);
        let (whole, frac) = (q / p, (q % p) as u64);
        if negative && q != 0 {
            f.write_char('-')?;
        }
        let mut end = put_whole(&mut buf.0, 0, whole);
        if places > 0 {
            buf.0[end] = b'.';
            end = put_u64(&mut buf.0, end + 1, frac, places);
        }
        f.write_str(buf.as_str(end))
    }
}

/// Why a text is not a `decimal`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum ParseDecimalError {
    /// The text is empty.
    Empty,
    /// The text is not an optional `-`, one or more digits, and optionally
    /// a point followed by one or more digits.
    Invalid,
    /// More than 18 digits follow the point.
    TooManyFractionDigits,
    /// The value lies outside the range of `decimal` (§6.5(1)).
    OutOfRange,
}

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseDecimalError::Empty => "empty text is not a decimal",
            ParseDecimalError::Invalid => "not a decimal number",
            ParseDecimalError::TooManyFractionDigits => {
                "a decimal has at most 18 digits after the point"
            }
            ParseDecimalError::OutOfRange => "outside the range of decimal",
        })
    }
}

impl std::error::Error for ParseDecimalError {}

/// The value of ASCII digits `s` (at most 38 of them after leading zeros,
/// or `None` if the value passes `u128`).
fn digits_value(s: &[u8]) -> Option<u128> {
    let mut v: u128 = 0;
    for &c in s {
        v = v.checked_mul(10)?.checked_add(u128::from(c - b'0'))?;
    }
    Some(v)
}

/// Parses the text form of a `decimal`.
///
/// The text is an optional `-`, one or more ASCII digits, and optionally a
/// point followed by one to 18 digits: the shape of a `DECIMAL` or `INT`
/// literal (§2.6) without the `_` separators, which are source syntax and
/// the compiler's to read. Leading zeros are allowed and `-0` is zero.
/// Anything else is refused, never rounded or clamped: more than 18 places
/// is [`ParseDecimalError::TooManyFractionDigits`] (as §2.6(2) refuses such
/// a literal), a value outside the range [`ParseDecimalError::OutOfRange`].
/// What [`Display`](fmt::Display) writes reads back as the same value.
pub fn parse(text: &str) -> Result<Decimal, ParseDecimalError> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return Err(ParseDecimalError::Empty);
    }
    let (negative, body) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, bytes),
    };
    let (whole, frac) = match body.iter().position(|&c| c == b'.') {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let all_digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    if !all_digits(whole) || frac.is_some_and(|f| !all_digits(f)) {
        return Err(ParseDecimalError::Invalid);
    }
    let frac = frac.unwrap_or(&[]);
    if frac.len() > Decimal::SCALE as usize {
        return Err(ParseDecimalError::TooManyFractionDigits);
    }
    // At most 18 digits: below 10¹⁸.
    let frac_units =
        digits_value(frac).unwrap_or(0) * u128::from(POW10[Decimal::SCALE as usize - frac.len()]);
    let m = digits_value(whole)
        .and_then(|w| w.checked_mul(u128::from(super::wide::SCALE)))
        .and_then(|w| w.checked_add(frac_units))
        .ok_or(ParseDecimalError::OutOfRange)?;
    let limit = if negative {
        1u128 << 127
    } else {
        (1u128 << 127) - 1
    };
    if m > limit {
        return Err(ParseDecimalError::OutOfRange);
    }
    // m ≤ 2¹²⁷; the cast and negation give -2¹²⁷ for m = 2¹²⁷.
    let n = m as i128;
    Ok(Decimal(if negative { n.wrapping_neg() } else { n }))
}

impl FromStr for Decimal {
    type Err = ParseDecimalError;

    #[inline]
    fn from_str(text: &str) -> Result<Decimal, ParseDecimalError> {
        parse(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_u64_pads_and_writes() {
        let mut b = [0u8; 48];
        let end = put_u64(&mut b, 0, 0, 1);
        assert_eq!(&b[..end], b"0");
        let end = put_u64(&mut b, 0, 42, 5);
        assert_eq!(&b[..end], b"00042");
        let end = put_u64(&mut b, 0, u64::MAX, 1);
        assert_eq!(&b[..end], b"18446744073709551615");
        let end = put_u64(&mut b, 0, 7, 25);
        assert_eq!(&b[..end], b"0000000000000000000000007");
    }

    #[test]
    fn exact_text_keeps_every_place() {
        let mut buf = Buf::new();
        assert_eq!(write_exact(Decimal(0), &mut buf), "0.000000000000000000");
        assert_eq!(
            write_exact(Decimal::MIN, &mut buf),
            "-170141183460469231731.687303715884105728"
        );
        assert_eq!(write_exact(Decimal(-1), &mut buf), "-0.000000000000000001");
    }
}
