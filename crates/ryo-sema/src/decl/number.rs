//! The value of a number token, exactly as it is written (§2.6).
//!
//! The sign is no part of a token, so what is read is never negative, and the
//! lowest `int` has no literal of its own. Bounds of refinements are read
//! with this, and the literals in expressions with the same functions: a
//! number means the same in both places.
//!
//! The lexer has decided the form of a token. What is left to check is
//! whether the value is one of its type. That a duration or a size beyond it
//! is refused, and not wrapped or cut, is an interim reading (SFI-26).

use ryo_base::{Code, codes};
use ryo_syntax::kinds::SyntaxKind;

/// The value of a number token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Number {
    /// `INT`, decimal, `0x` or `0b`.
    Int(i64),
    /// `DECIMAL`, in units of 10⁻¹⁸.
    Decimal(i128),
    /// `FLOAT`: the binary64 nearest to what is written, which is infinite
    /// for a number beyond the largest.
    Float(f64),
    /// `DURATION`, in microseconds.
    Duration(i64),
    /// `SIZE`, in bytes.
    Size(i64),
}

/// A number that is no value of the type of its token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutOfRange {
    /// An `INT` beyond 2⁶³ − 1.
    Int,
    /// A `DECIMAL` with more than 18 digits after the point, or beyond the
    /// largest `decimal`.
    Decimal,
    /// A `DURATION` beyond the largest `duration`.
    Duration,
    /// A `SIZE` beyond the largest `int`.
    Size,
}

impl OutOfRange {
    /// The code of the report about it.
    #[must_use]
    pub const fn code(self) -> Code {
        match self {
            OutOfRange::Int => codes::TYP0033,
            OutOfRange::Decimal => codes::TYP0034,
            OutOfRange::Duration => codes::TYP0035,
            OutOfRange::Size => codes::TYP0036,
        }
    }

    /// What is wrong, for the text after "this number".
    #[must_use]
    pub const fn text(self) -> &'static str {
        match self {
            OutOfRange::Int => "is beyond the largest `int`, 9223372036854775807",
            OutOfRange::Decimal => {
                "is no `decimal`: it has more than 18 digits after the point, or is too large"
            }
            OutOfRange::Duration => "is beyond the longest `duration`",
            OutOfRange::Size => "is beyond the largest `int`, 9223372036854775807 bytes",
        }
    }
}

/// Reads a number token. `None` if a token of this kind is no number.
#[must_use]
pub fn read(kind: SyntaxKind, text: &str) -> Option<Result<Number, OutOfRange>> {
    Some(match kind {
        SyntaxKind::INT => int(text).map(Number::Int).ok_or(OutOfRange::Int),
        SyntaxKind::DECIMAL => decimal(text)
            .map(Number::Decimal)
            .ok_or(OutOfRange::Decimal),
        SyntaxKind::FLOAT => Ok(Number::Float(float(text))),
        SyntaxKind::DURATION => with_unit(text, &DURATION)
            .map(Number::Duration)
            .ok_or(OutOfRange::Duration),
        SyntaxKind::SIZE => with_unit(text, &SIZE)
            .map(Number::Size)
            .ok_or(OutOfRange::Size),
        _ => return None,
    })
}

/// Microseconds in each unit. `ms` stands before `m` and `s`, which it holds.
const DURATION: [(&str, i64); 5] = [
    ("ms", 1_000),
    ("s", 1_000_000),
    ("m", 60_000_000),
    ("h", 3_600_000_000),
    ("d", 86_400_000_000),
];

/// Bytes in each unit.
const SIZE: [(&str, i64); 3] = [("kb", 1 << 10), ("mb", 1 << 20), ("gb", 1 << 30)];

fn int(text: &str) -> Option<i64> {
    match text.as_bytes() {
        [b'0', b'x', ..] => digits(&text[2..], 16),
        [b'0', b'b', ..] => digits(&text[2..], 2),
        _ => digits(text, 10),
    }
}

/// The value of digits with underscores between them, or `None` beyond the
/// largest `int`.
fn digits(text: &str, radix: u32) -> Option<i64> {
    let digits = text.chars().filter(|&c| c != '_');
    digits.map(|c| c.to_digit(radix)).try_fold(0, |value, c| {
        i64::checked_add(
            i64::checked_mul(value, i64::from(radix))?,
            i64::from(c.unwrap_or(0)),
        )
    })
}

/// The digits after the point that a `decimal` keeps.
const PLACES: u32 = 18;

fn decimal(text: &str) -> Option<i128> {
    let (whole, places) = text.split_once('.').unwrap_or((text, ""));
    let count = places.bytes().filter(|&c| c != b'_').count();
    let left = PLACES.checked_sub(u32::try_from(count).ok()?)?;
    let mut digits = whole.chars().chain(places.chars()).filter(|&c| c != '_');
    let value = digits.try_fold(0, |value, c| {
        let digit = c.to_digit(10).unwrap_or(0);
        i128::checked_add(i128::checked_mul(value, 10)?, i128::from(digit))
    })?;
    value.checked_mul(10_i128.pow(left))
}

/// An `int` as a `decimal`, which holds every one.
pub(super) fn int_as_decimal(value: i64) -> i128 {
    i128::from(value) * 10_i128.pow(PLACES)
}

/// The binary64 nearest to an `int`.
pub(super) fn int_as_float(value: i64) -> f64 {
    value.to_string().parse().unwrap_or(f64::INFINITY)
}

fn float(text: &str) -> f64 {
    let number: String = text.chars().filter(|c| !matches!(c, '_' | 'f')).collect();
    number.parse().unwrap_or(f64::INFINITY)
}

fn with_unit(text: &str, units: &[(&str, i64)]) -> Option<i64> {
    let found = units
        .iter()
        .find_map(|(unit, scale)| Some((text.strip_suffix(unit)?, scale)));
    let (number, scale) = found?;
    digits(number, 10)?.checked_mul(*scale)
}
