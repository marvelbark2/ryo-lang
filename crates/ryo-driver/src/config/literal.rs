//! The `DURATION` and `SIZE` literals of §2.6 (productions `G-DURATION` and
//! `G-SIZE`), read from the text of a `ryo.toml` string, which is where
//! §25.2(2) puts them.
//!
//! The form accepted: one or more decimal digits, where a single `_` may
//! stand between two digits, then a unit with nothing after it. The units
//! of a duration are `ms`, `s`, `m`, `h` and `d` (§2.6(4)); those of a size
//! are `kb`, `mb` and `gb`, powers of 1,024 (§2.6(5)).
//!
//! The whole text must be one literal: nothing before it (not even a sign,
//! since `-` is an operator, §2.6(1)), nothing after it (§2.6(6)). A
//! duration is held as microseconds in an `i64` (§6.8(3)) and a size as an
//! `int` (§6.4(1)); §2.6 does not say what a literal whose value leaves those
//! ranges is, and this reader rejects it (the reading that accepts fewer
//! programs; SFI-26).
//!
//! **Interim home.** The integrator's ruling D-13 gives duration parsing to
//! T-RT-06, or to `ryo-base` if an earlier task needs it. These two
//! functions depend on nothing else in this module so that they can move
//! there unchanged; until then they are private to `config`.
//!
//! Cost: one pass over the text, no allocation unless the text is rejected.

use std::fmt;

/// Microseconds in each duration unit, longest unit name first so that the
/// longest match applies (§2.6(7)): `ms` before `m`.
const DURATION_UNITS: &[(&str, i64)] = &[
    ("ms", 1_000),
    ("s", 1_000_000),
    ("m", 60_000_000),
    ("h", 3_600_000_000),
    ("d", 86_400_000_000),
];

/// Bytes in each size unit (§2.6(5)).
const SIZE_UNITS: &[(&str, i64)] = &[("kb", 1 << 10), ("mb", 1 << 20), ("gb", 1 << 30)];

/// Why a text is not a literal of the kind asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LiteralError {
    /// The text does not begin with a digit (it is empty, or begins with a
    /// sign, a space or a letter).
    NoDigits,
    /// An `_` that is not between two digits (`1__0s`, `1_s`).
    MisplacedUnderscore,
    /// The digits are followed by no unit (`30`, `1.5s` stops at the point).
    NoUnit,
    /// The digits are followed by a word that is not a unit of this kind
    /// (`5sec`, `5mb` for a duration). The word is kept for the message.
    UnknownUnit(String),
    /// A complete literal followed by more text (`5ms2`, `30s `).
    Trailing(String),
    /// The value does not fit the type's range.
    OutOfRange,
}

impl fmt::Display for LiteralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LiteralError::NoDigits => f.write_str("it does not begin with a digit"),
            LiteralError::MisplacedUnderscore => {
                f.write_str("an `_` must stand between two digits")
            }
            LiteralError::NoUnit => f.write_str("the digits are not followed by a unit"),
            LiteralError::UnknownUnit(word) => write!(f, "`{word}` is not a unit here"),
            LiteralError::Trailing(rest) => write!(f, "`{rest}` follows the literal"),
            LiteralError::OutOfRange => f.write_str("the value is out of range"),
        }
    }
}

/// Reads a `DURATION` literal (§2.6(4)) and returns its value in
/// microseconds, which is never negative.
pub(super) fn parse_duration(text: &str) -> Result<i64, LiteralError> {
    parse_with_units(text, DURATION_UNITS)
}

/// Reads a `SIZE` literal (§2.6(5)) and returns its value in bytes, which is
/// never negative.
///
/// No key of §25.2 has the type size; this is here because §25.2(2) states
/// how a size is written, for the keys a later task adds.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn parse_size(text: &str) -> Result<i64, LiteralError> {
    parse_with_units(text, SIZE_UNITS)
}

fn parse_with_units(text: &str, units: &[(&str, i64)]) -> Result<i64, LiteralError> {
    let bytes = text.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_digit) {
        return Err(LiteralError::NoDigits);
    }
    // `dec`: digits, with single `_` between digits. The value is kept in
    // u128 and saturates, so an absurdly long run of digits is still reported
    // as out of range rather than wrapping.
    let mut value: u128 = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b @ b'0'..=b'9' => {
                value = value
                    .saturating_mul(10)
                    .saturating_add(u128::from(b - b'0'));
                i += 1;
            }
            b'_' => {
                if !bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    return Err(LiteralError::MisplacedUnderscore);
                }
                i += 1;
            }
            _ => break,
        }
    }
    // The unit is the run of letters that follows; a run that is not exactly
    // a unit is an error either way (§2.6(6): `5sec`).
    let word_end = bytes[i..]
        .iter()
        .position(|b| !b.is_ascii_alphabetic())
        .map_or(bytes.len(), |n| i + n);
    let word = &text[i..word_end];
    if word.is_empty() {
        return Err(LiteralError::NoUnit);
    }
    let Some(&(_, scale)) = units.iter().find(|(name, _)| *name == word) else {
        return Err(LiteralError::UnknownUnit(word.to_owned()));
    };
    if word_end < bytes.len() {
        return Err(LiteralError::Trailing(text[word_end..].to_owned()));
    }
    let total = value.saturating_mul(scale.unsigned_abs().into());
    i64::try_from(total).map_err(|_| LiteralError::OutOfRange)
}

/// Writes a duration in microseconds as a `DURATION` literal in the largest
/// unit that divides it exactly. Every duration read by [`parse_duration`]
/// is a whole number of milliseconds; anything finer is written in
/// milliseconds rounded down, which cannot happen for a value read here.
pub(super) fn format_duration(micros: i64) -> String {
    if micros == 0 {
        return "0s".to_owned();
    }
    for &(name, scale) in DURATION_UNITS.iter().rev() {
        if micros % scale == 0 {
            return format!("{}{name}", micros / scale);
        }
    }
    debug_assert!(
        false,
        "a duration that is not a whole number of milliseconds"
    );
    format!("{}ms", micros / 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_duration_unit() {
        assert_eq!(parse_duration("1ms"), Ok(1_000));
        assert_eq!(parse_duration("1s"), Ok(1_000_000));
        assert_eq!(parse_duration("1m"), Ok(60_000_000));
        assert_eq!(parse_duration("1h"), Ok(3_600_000_000));
        assert_eq!(parse_duration("1d"), Ok(86_400_000_000));
        assert_eq!(parse_duration("30s"), Ok(30_000_000));
        assert_eq!(parse_duration("7d"), Ok(7 * 86_400_000_000));
    }

    #[test]
    fn digits_and_underscores() {
        assert_eq!(parse_duration("0s"), Ok(0));
        assert_eq!(parse_duration("1_000ms"), Ok(1_000_000));
        assert_eq!(parse_duration("007s"), Ok(7_000_000));
        assert_eq!(
            parse_duration("1__0s"),
            Err(LiteralError::MisplacedUnderscore)
        );
        assert_eq!(
            parse_duration("1_s"),
            Err(LiteralError::MisplacedUnderscore)
        );
        assert_eq!(parse_duration("_1s"), Err(LiteralError::NoDigits));
    }

    #[test]
    fn the_whole_text_is_one_literal() {
        assert_eq!(parse_duration(""), Err(LiteralError::NoDigits));
        assert_eq!(parse_duration("-5s"), Err(LiteralError::NoDigits));
        assert_eq!(parse_duration(" 5s"), Err(LiteralError::NoDigits));
        assert_eq!(parse_duration("s"), Err(LiteralError::NoDigits));
        assert_eq!(parse_duration("30"), Err(LiteralError::NoUnit));
        assert_eq!(parse_duration("1.5s"), Err(LiteralError::NoUnit));
        assert_eq!(
            parse_duration("5sec"),
            Err(LiteralError::UnknownUnit("sec".into()))
        );
        assert_eq!(
            parse_duration("5S"),
            Err(LiteralError::UnknownUnit("S".into()))
        );
        assert_eq!(
            parse_duration("5ms2"),
            Err(LiteralError::Trailing("2".into()))
        );
        assert_eq!(
            parse_duration("30s "),
            Err(LiteralError::Trailing(" ".into()))
        );
        assert_eq!(
            parse_duration("1h30m"),
            Err(LiteralError::Trailing("30m".into()))
        );
        assert_eq!(
            parse_duration("PT30S"),
            Err(LiteralError::NoDigits),
            "the §24.2 text of a duration is not a §2.6 literal"
        );
    }

    #[test]
    fn longest_match_on_units() {
        assert_eq!(parse_duration("5ms"), Ok(5_000));
        assert_eq!(parse_duration("5m"), Ok(300_000_000));
        assert_eq!(
            parse_duration("5mb"),
            Err(LiteralError::UnknownUnit("mb".into()))
        );
    }

    #[test]
    fn duration_range_is_i64_microseconds() {
        // i64::MAX µs = 9_223_372_036_854_775_807; in days that is
        // 106_751_991 whole days.
        assert_eq!(
            parse_duration("106751991d"),
            Ok(106_751_991 * 86_400_000_000)
        );
        assert_eq!(parse_duration("106751992d"), Err(LiteralError::OutOfRange));
        assert_eq!(
            parse_duration("9223372036854775807ms"),
            Err(LiteralError::OutOfRange)
        );
        assert_eq!(
            parse_duration("99999999999999999999999999999999999999999999s"),
            Err(LiteralError::OutOfRange)
        );
    }

    #[test]
    fn every_size_unit() {
        assert_eq!(parse_size("1kb"), Ok(1_024));
        assert_eq!(parse_size("1mb"), Ok(1_048_576));
        assert_eq!(parse_size("1gb"), Ok(1_073_741_824));
        assert_eq!(parse_size("16_384kb"), Ok(16_384 * 1_024));
        assert_eq!(
            parse_size("5KB"),
            Err(LiteralError::UnknownUnit("KB".into()))
        );
        assert_eq!(parse_size("5b"), Err(LiteralError::UnknownUnit("b".into())));
        assert_eq!(parse_size("5s"), Err(LiteralError::UnknownUnit("s".into())));
        assert_eq!(parse_size("5"), Err(LiteralError::NoUnit));
    }

    #[test]
    fn size_range_is_int() {
        // 2^63 - 1 bytes is 8_589_934_591 gb and a bit.
        assert_eq!(parse_size("8589934591gb"), Ok(8_589_934_591 << 30));
        assert_eq!(parse_size("8589934592gb"), Err(LiteralError::OutOfRange));
    }

    #[test]
    fn format_uses_the_largest_exact_unit() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(30_000_000), "30s");
        assert_eq!(format_duration(90_000_000), "90s");
        assert_eq!(format_duration(120_000_000), "2m");
        assert_eq!(format_duration(7 * 86_400_000_000), "7d");
        assert_eq!(format_duration(1_500_000), "1500ms");
        for text in ["30s", "7d", "1500ms", "2m", "36h"] {
            let micros = parse_duration(text).unwrap();
            assert_eq!(parse_duration(&format_duration(micros)), Ok(micros));
        }
    }
}
