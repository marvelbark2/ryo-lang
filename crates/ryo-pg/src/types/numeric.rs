//! `numeric` to and from a 128-bit decimal of 18 places, without text.
//!
//! The binary format is a sign, a weight, a display scale and the digits of
//! the number to the base 10,000, most significant first: the digit at index
//! `i` counts `10000^(weight - i)`. A decimal's 18 places end in the middle
//! of the fifth digit after the point, which is what makes both ways more
//! than a loop:
//!
//! ```text
//! exponent of 10,000:      5    4    3    2    1    0   -1   -2   -3   -4   -5
//!                          1 7014 1183 4604 6923 1731 6873 0371 5884 1057 2700
//! ```

use super::{Codec, DecodeError, EncodeError};
use crate::api::TypeOid;

/// `numeric`, as a decimal: a count of 10⁻¹⁸ in an `i128` (§6.5(1)).
///
/// Every `i128` can be written, and any column form of §17.8(2) read. A
/// value is written as the server itself would send it from a
/// `numeric(39, 18)`: 18 places, and no zero digit at either end. A column
/// of a smaller scale rounds what it is given, by the server's rule, which
/// is half away from zero.
///
/// Reading refuses what a decimal cannot hold: NaN and the infinities
/// ([`DecodeError::NotFinite`]), numbers out of range
/// ([`DecodeError::OutOfRange`]), and digits past the 18th place
/// ([`DecodeError::MorePlaces`], with the rounded value). Zeros past that
/// place are no loss, whatever the scale says.
#[derive(Clone, Copy, Debug)]
pub enum Numeric {}

const BASE: u16 = 10_000;
/// The places of a decimal, and the display scale written.
const PLACES: u16 = 18;
const ONE: u128 = 10_u128.pow(PLACES as u32);

const POSITIVE: u16 = 0x0000;
const NEGATIVE: u16 = 0x4000;
const NAN: u16 = 0xC000;
const INFINITY: u16 = 0xD000;
const MINUS_INFINITY: u16 = 0xF000;

/// The largest display scale the format has room for.
const MAX_DSCALE: u16 = 0x3FFF;

/// The digits of the largest decimal: 6 before the point, 5 after it.
const DIGITS: usize = 11;
/// The exponent of the first of them.
const TOP: i32 = 5;
/// The largest digit that a number in range can have there.
const TOP_DIGIT: u16 = 1;
/// The exponent of the last digit that counts whole units of 10⁻¹⁸.
const LAST_WHOLE: i32 = -4;

/// The sixteen decimal digits of `value` as four digits to the base 10,000.
#[inline]
fn four_digits(value: u64) -> [u16; 4] {
    const HALF: u64 = 100_000_000;
    // Below 10⁸ each, so 32-bit divisions do.
    let (high, low) = ((value / HALF) as u32, (value % HALF) as u32);
    let base = u32::from(BASE);
    [high / base, high % base, low / base, low % base].map(|digit| digit as u16)
}

impl Codec for Numeric {
    const OID: TypeOid = TypeOid::NUMERIC;
    const ARRAY_OID: TypeOid = TypeOid::NUMERIC_ARRAY;
    type Value<'a> = i128;

    #[inline]
    fn check(_: i128) -> Result<(), EncodeError> {
        Ok(())
    }

    fn write(value: i128, out: &mut Vec<u8>) {
        const HALF: u128 = 10_u128.pow(16);
        let magnitude = value.unsigned_abs();
        let (whole, fraction) = (magnitude / ONE, (magnitude % ONE) as u64);
        let (high, low) = if whole < HALF {
            (0, whole as u64)
        } else {
            // At most 17,014 and a rest below 10¹⁶.
            ((whole / HALF) as u16, (whole % HALF) as u64)
        };
        let [w3, w2, w1, w0] = four_digits(low);
        let [f1, f2, f3, f4] = four_digits(fraction / 100);
        let f5 = (fraction % 100) as u16 * 100;
        let digits: [u16; DIGITS] = [high / BASE, high % BASE, w3, w2, w1, w0, f1, f2, f3, f4, f5];

        let first = digits.iter().position(|digit| *digit != 0);
        let last = digits.iter().rposition(|digit| *digit != 0);
        let (first, digits) = match (first, last) {
            (Some(first), Some(last)) => (first, &digits[first..=last]),
            // Zero: no digits, weight 0, and no sign.
            _ => (TOP as usize, &[][..]),
        };
        let sign = if value < 0 { NEGATIVE } else { POSITIVE };
        let header = [
            digits.len() as u16,
            (TOP - first as i32) as i16 as u16,
            sign,
            PLACES,
        ];
        let mut bytes = [0; 2 * (4 + DIGITS)];
        let words = header.iter().chain(digits);
        for (two, word) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(words) {
            *two = word.to_be_bytes();
        }
        out.extend_from_slice(&bytes[..2 * (header.len() + digits.len())]);
    }

    fn decode(bytes: &[u8]) -> Result<i128, DecodeError> {
        let (header, digits) = bytes
            .split_first_chunk::<8>()
            .ok_or(DecodeError::Malformed)?;
        let [n1, n0, w1, w0, s1, s0, d1, d0] = *header;
        let count = usize::from(u16::from_be_bytes([n1, n0]));
        let weight = i32::from(i16::from_be_bytes([w1, w0]));
        let sign = u16::from_be_bytes([s1, s0]);
        let scale = u16::from_be_bytes([d1, d0]);
        if digits.len() != 2 * count || scale > MAX_DSCALE {
            return Err(DecodeError::Malformed);
        }
        let mut digits = Digits {
            bytes: digits,
            exponent: weight,
        };
        let negative = match sign {
            POSITIVE => false,
            NEGATIVE => true,
            NAN | INFINITY | MINUS_INFINITY => {
                digits.check_rest()?;
                return Err(DecodeError::NotFinite);
            }
            _ => return Err(DecodeError::Malformed),
        };

        // The server sends no zero digit first, but one says nothing about
        // the size of the number.
        let first = loop {
            match digits.next()? {
                Some((_, 0)) => {}
                Some(first) => break first,
                None => return Ok(0),
            }
        };
        if first.0 > TOP || (first.0 == TOP && first.1 > TOP_DIGIT) {
            digits.check_rest()?;
            return Err(DecodeError::OutOfRange);
        }

        // Below 2 × 10²⁰, so all that follows is below 2 × 10³⁸: it fits.
        let mut units: u128 = 0;
        // The exponent of the next digit wanted, and what is past the last.
        let mut wanted = first.0.max(LAST_WHOLE - 1);
        let mut digit = Some(first);
        while wanted >= LAST_WHOLE {
            let value = match digit {
                Some((_, value)) => value,
                None => 0,
            };
            units = units * u128::from(BASE) + u128::from(value);
            wanted -= 1;
            digit = digits.next()?;
        }
        // The digit at -5: two places are left, and two are too many.
        let mut split = 0;
        if let Some((exponent, value)) = digit
            && exponent == LAST_WHOLE - 1
        {
            split = value;
            digit = digits.next()?;
        }
        units = units * 100 + u128::from(split / 100);
        let mut beyond = digit.is_some_and(|(_, value)| value != 0);
        while let Some((_, value)) = digits.next()? {
            beyond |= value != 0;
        }

        let rest = split % 100;
        let lost = rest != 0 || beyond;
        let odd = units % 2 == 1;
        if rest > 50 || (rest == 50 && (beyond || odd)) {
            units += 1;
        }
        let value = if negative {
            0_i128.checked_sub_unsigned(units)
        } else {
            i128::try_from(units).ok()
        };
        let value = value.ok_or(DecodeError::OutOfRange)?;
        if lost {
            return Err(DecodeError::MorePlaces { rounded: value });
        }
        Ok(value)
    }
}

/// The digits of a number with their exponents, each checked.
struct Digits<'a> {
    bytes: &'a [u8],
    exponent: i32,
}

impl Digits<'_> {
    #[inline]
    fn next(&mut self) -> Result<Option<(i32, u16)>, DecodeError> {
        let Some((digit, rest)) = self.bytes.split_first_chunk::<2>() else {
            return Ok(None);
        };
        let digit = u16::from_be_bytes(*digit);
        if digit >= BASE {
            return Err(DecodeError::Malformed);
        }
        let exponent = self.exponent;
        self.bytes = rest;
        self.exponent -= 1;
        Ok(Some((exponent, digit)))
    }

    /// Malformed goes before every other verdict.
    fn check_rest(&mut self) -> Result<(), DecodeError> {
        while self.next()?.is_some() {}
        Ok(())
    }
}
