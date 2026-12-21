//! The text form of a `decimal` (§24.2): printing
//! ([`Display`](fmt::Display), [`Decimal::write_text`],
//! [`Decimal::fixed`]) and reading ([`parse`], [`FromStr`]).
//!
//! # Printing
//!
//! [`Display`](fmt::Display) and [`Decimal::write_text`] give the exact
//! value in the fewest characters: `2.50` prints as `2.5`, `2` as `2`, and
//! [`Decimal::MIN`] as `-170141183460469231731.687303715884105728`. Zero
//! has no sign. The text reads back as the same value.
//!
//! [`Decimal::fixed`] prints a chosen number of places, rounded half to
//! even (§26.3). The text of a `decimal` with a declared scale (§5.5) is
//! `fixed(scale)`: the scale belongs to the static type, which this module
//! does not see.
//!
//! # Reading
//!
//! [`parse`] takes this grammar and nothing else:
//!
//! ```text
//! decimal = [ "-" ] whole [ "." digit { digit } ]
//! whole   = "0" | nonzero { digit }
//! ```
//!
//! That is every text printed above, those with extra zeros at the end of
//! the fraction, and `-0`, which is zero. It is also the grammar of a JSON
//! number that has no exponent (RFC 8259, section 6), so one function
//! serves both forms §24.4 accepts for a `decimal`.
//!
//! §24.2 leaves three texts open, and the choices here are the interim
//! ones (SFI-92 of the implementation's issue ledger):
//!
//! - a zero in front of another digit (`007`, `00.5`) is refused, as for
//!   an `int`;
//! - a point needs a digit on both sides: `5.` and `.5` are refused;
//! - `-0` and `-0.0` are accepted, because they are JSON numbers and §24.4
//!   has those read digit by digit.
//!
//! A text is refused, never rounded or clamped: a 19th place is
//! [`ParseDecimalError::TooManyFractionDigits`] even if it is a zero, and a
//! value past the range is [`ParseDecimalError::OutOfRange`].
//!
//! Neither direction allocates: the text of one value fits a buffer of
//! [`Decimal::TEXT_MAX`] bytes on the stack.

use core::fmt::{self, Write as _};
use core::str::FromStr;

use super::decimal::half_even_up;
use super::wide::{POW10, split_scale};
use crate::layout::Decimal;

/// The ASCII bytes this module wrote, as text.
fn ascii(bytes: &[u8]) -> &str {
    match core::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => panic!("decimal text is ASCII"),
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

impl Decimal {
    /// The most bytes [`Decimal::write_text`] writes: a sign, 21 whole
    /// digits, a point and 18 places, as [`Decimal::MIN`] needs.
    pub const TEXT_MAX: usize = 41;

    /// Writes the text form (§24.2) to the front of `buf` and returns it:
    /// what [`Display`](fmt::Display) prints with no flags, for encoders
    /// that fill a byte buffer and should not pay for a formatter.
    ///
    /// ```
    /// use ryo_rt::layout::Decimal;
    ///
    /// let mut buf = [0; Decimal::TEXT_MAX];
    /// let price: Decimal = "12.50".parse().unwrap();
    /// assert_eq!(price.write_text(&mut buf), "12.5");
    /// ```
    pub fn write_text(self, buf: &mut [u8; Decimal::TEXT_MAX]) -> &str {
        let sign = usize::from(self.0 < 0);
        if sign == 1 {
            buf[0] = b'-';
        }
        let end = put_magnitude(buf, sign, self.0.unsigned_abs(), true);
        ascii(&buf[..end])
    }
}

/// The text form (§24.2; the module note describes it): the exact value in
/// the fewest characters, which [`parse`] reads back as the same value.
/// The width, fill, `+` and `0` flags apply as for integers.
/// [`Decimal::fixed`] prints a chosen number of places instead.
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0; Decimal::TEXT_MAX];
        let len = put_magnitude(&mut buf, 0, self.0.unsigned_abs(), true);
        f.pad_integral(self.0 >= 0, "", ascii(&buf[..len]))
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
    /// `x.fixed(places)` (§26.3): prints the value with `places` places,
    /// rounded half to even; there is no point when `places` is 0, and
    /// zeros fill the places after the 18th.
    ///
    /// Printing cannot overflow: [`Decimal::MAX`]`.fixed(0)` is
    /// `170141183460469231732`, one more than the largest whole `decimal`.
    ///
    /// §26.3 leaves three points open (SFI-90). A negative
    /// value that rounds to zero prints without a sign here, as zero does
    /// everywhere else. A negative `places` is for the binding to handle
    /// (T-SL-03), as in [`Decimal::round`], and so is a limit on large
    /// ones: the text grows with `places`, up to four billion zeros for
    /// `u32::MAX`.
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
        let mut buf = [0; Decimal::TEXT_MAX];
        if self.places >= Decimal::SCALE {
            if negative {
                f.write_char('-')?;
            }
            let len = put_magnitude(&mut buf, 0, m, false);
            f.write_str(ascii(&buf[..len]))?;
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
        let mut end = put_whole(&mut buf, 0, whole);
        if places > 0 {
            buf[end] = b'.';
            end = put_u64(&mut buf, end + 1, frac, places);
        }
        f.write_str(ascii(&buf[..end]))
    }
}

/// Why a text is not a `decimal`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum ParseDecimalError {
    /// The text is empty.
    Empty,
    /// The text does not follow the grammar of [`parse`].
    Invalid,
    /// The text has a 19th place.
    TooManyFractionDigits,
    /// The value lies outside the range of `decimal` (§6.5(1)).
    OutOfRange,
}

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseDecimalError::Empty => "empty text is not a decimal",
            ParseDecimalError::Invalid => "not a decimal number",
            ParseDecimalError::TooManyFractionDigits => "a decimal has no more than 18 places",
            ParseDecimalError::OutOfRange => "outside the range of decimal",
        })
    }
}

impl std::error::Error for ParseDecimalError {}

/// The value of the ASCII digits `s`, or `None` if it passes `u128`.
fn digits_value(s: &[u8]) -> Option<u128> {
    let mut v: u128 = 0;
    for &c in s {
        v = v.checked_mul(10)?.checked_add(u128::from(c - b'0'))?;
    }
    Some(v)
}

/// Reads the text form of a `decimal` (§24.2): an optional `-`, a whole
/// part with no unneeded zero in front, and optionally a point with one to
/// 18 digits after it.
///
/// The module note gives the grammar, says which of its choices are interim
/// ones, and why a JSON number without an exponent (§24.4) can be given to
/// this function as it stands. `-0` is zero. Any other text is refused,
/// never rounded or clamped: [`ParseDecimalError`] says why. What
/// [`Display`](fmt::Display) prints reads back as the same value.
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
    let padded = matches!(whole, [b'0', _, ..]);
    if !all_digits(whole) || padded || frac.is_some_and(|f| !all_digits(f)) {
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
        assert_eq!(Decimal(0).fixed(18).to_string(), "0.000000000000000000");
        assert_eq!(
            Decimal::MIN.fixed(18).to_string(),
            "-170141183460469231731.687303715884105728"
        );
        assert_eq!(Decimal(-1).fixed(18).to_string(), "-0.000000000000000001");
    }

    #[test]
    fn the_longest_text_fills_its_buffer() {
        let mut buf = [0; Decimal::TEXT_MAX];
        assert_eq!(
            Decimal::MIN.write_text(&mut buf).len(),
            Decimal::TEXT_MAX,
            "the least decimal has the longest text"
        );
    }
}
