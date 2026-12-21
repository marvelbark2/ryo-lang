//! `duration`: signed microseconds in 64 bits (§6.8(3)), its
//! arithmetic, its conversions to `decimal` (§26.5) and its text forms:
//! the `DURATION` literal of §2.6(4) and the text form that extends it to
//! every value.

use std::fmt;
use std::str::FromStr;

use super::calendar::{
    MICROS_PER_DAY, MICROS_PER_HOUR, MICROS_PER_MILLI, MICROS_PER_MINUTE, MICROS_PER_SECOND,
};
use super::error::{ParseError, ParseErrorKind, TimeFault};
use super::text::AsciiBuf;
use crate::layout::{Decimal, Duration};

/// The units of the `DURATION` literal (§2.6(4)), in microseconds, longest
/// name first among those sharing a letter so that `ms` is matched before
/// `m` (§2.6(7)).
const LITERAL_UNITS: [(&str, i64); 5] = [
    ("ms", MICROS_PER_MILLI),
    ("s", MICROS_PER_SECOND),
    ("m", MICROS_PER_MINUTE),
    ("h", MICROS_PER_HOUR),
    ("d", MICROS_PER_DAY),
];

/// The units of the text form: those of the literal, and `us`, the
/// microsecond, without which a duration finer than a millisecond would
/// have no text form.
const TEXT_UNITS: [(&str, i64); 6] = [
    ("ms", MICROS_PER_MILLI),
    ("s", MICROS_PER_SECOND),
    ("m", MICROS_PER_MINUTE),
    ("h", MICROS_PER_HOUR),
    ("d", MICROS_PER_DAY),
    ("us", 1),
];

/// The units the text form is written in, largest first.
const WRITE_UNITS: [(&str, i64); 6] = [
    ("d", MICROS_PER_DAY),
    ("h", MICROS_PER_HOUR),
    ("m", MICROS_PER_MINUTE),
    ("s", MICROS_PER_SECOND),
    ("ms", MICROS_PER_MILLI),
    ("us", 1),
];

/// Units of 10⁻¹⁸ (a `decimal`'s unit, §6.5) in one microsecond.
const DECIMAL_UNITS_PER_MICRO: i128 = 1_000_000_000_000;

/// The longest text form: `-9223372036854775808us`.
const TEXT_MAX: usize = 24;

impl Duration {
    /// No time.
    pub const ZERO: Duration = Duration(0);
    /// One microsecond.
    pub const MICROSECOND: Duration = Duration(1);
    /// One millisecond, the literal unit `ms`.
    pub const MILLISECOND: Duration = Duration(MICROS_PER_MILLI);
    /// One second, the literal unit `s`.
    pub const SECOND: Duration = Duration(MICROS_PER_SECOND);
    /// Sixty seconds, the literal unit `m`.
    pub const MINUTE: Duration = Duration(MICROS_PER_MINUTE);
    /// 3,600 seconds, the literal unit `h`.
    pub const HOUR: Duration = Duration(MICROS_PER_HOUR);
    /// 86,400 seconds, the literal unit `d`.
    pub const DAY: Duration = Duration(MICROS_PER_DAY);
    /// The most negative duration.
    pub const MIN: Duration = Duration(i64::MIN);
    /// The largest duration.
    pub const MAX: Duration = Duration(i64::MAX);

    /// `self + rhs`, or the fault `overflow` (§6.8(4)).
    #[inline]
    pub const fn checked_add(self, rhs: Duration) -> Result<Duration, TimeFault> {
        match self.0.checked_add(rhs.0) {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// `self - rhs`, or the fault `overflow` (§6.8(4)).
    #[inline]
    pub const fn checked_sub(self, rhs: Duration) -> Result<Duration, TimeFault> {
        match self.0.checked_sub(rhs.0) {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// `-self`, or the fault `overflow` for [`Duration::MIN`] (§6.8(4)).
    #[inline]
    pub const fn checked_neg(self) -> Result<Duration, TimeFault> {
        match self.0.checked_neg() {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// `self × n`, or the fault `overflow` (§6.8(4)).
    #[inline]
    pub const fn checked_mul(self, n: i64) -> Result<Duration, TimeFault> {
        match self.0.checked_mul(n) {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// The duration in seconds, as a `decimal` (§26.5,
    /// `x.seconds()`). Exact: a microsecond is 10¹² units of 10⁻¹⁸.
    #[inline]
    pub const fn as_seconds(self) -> Decimal {
        Decimal(self.0 as i128 * DECIMAL_UNITS_PER_MICRO)
    }

    /// The duration in minutes, as a `decimal` (§26.5,
    /// `x.minutes()`), rounded to the nearest unit of 10⁻¹⁸. A tie cannot
    /// occur: see [`Duration::as_hours`].
    #[inline]
    pub const fn as_minutes(self) -> Decimal {
        div_nearest(self.0 as i128 * DECIMAL_UNITS_PER_MICRO, 60)
    }

    /// The duration in hours, as a `decimal` (§26.5, `x.hours()`),
    /// rounded to the nearest unit of 10⁻¹⁸.
    ///
    /// The exact value is `n × 10¹² / d` for `n` microseconds and `d` = 60
    /// or 3,600. A tie would need the remainder of `n × 10¹²` by `d` to be
    /// `d / 2`; but `10¹²` is 40 modulo 60 and 2,800 modulo 3,600, so the
    /// remainder is `40n mod 60` (0, 20 or 40) or `2,800n mod 3,600` (a
    /// multiple of 400), never 30 or 1,800. Every rounding to nearest
    /// therefore gives the same result, whatever its rule for ties.
    #[inline]
    pub const fn as_hours(self) -> Decimal {
        div_nearest(self.0 as i128 * DECIMAL_UNITS_PER_MICRO, 3_600)
    }

    /// The duration as a [`std::time::Duration`], for waiting; `None` if it
    /// is negative.
    pub fn to_std(self) -> Option<std::time::Duration> {
        u64::try_from(self.0)
            .ok()
            .map(std::time::Duration::from_micros)
    }

    /// Reads a `DURATION` literal (§2.6(4)): decimal digits, a single `_`
    /// allowed between two digits, then one of the units `ms`, `s`, `m`,
    /// `h`, `d`, and nothing else: no sign (a sign is an operator,
    /// §2.6(1)), no space, nothing after the unit (§2.6(6)). A literal
    /// whose value does not fit a `duration` is refused
    /// ([`ParseErrorKind::OutOfRange`]).
    ///
    /// One pass over the text, no allocation.
    pub fn parse_literal(text: &str) -> Result<Duration, ParseError> {
        let magnitude = parse_magnitude(text, 0, &LITERAL_UNITS)?;
        i64::try_from(magnitude)
            .map(Duration)
            .map_err(|_| ParseError::new(ParseErrorKind::OutOfRange, 0))
    }

    /// Reads the text form of a duration: an optional `-`, then a
    /// `DURATION` literal (§2.6(4)) whose unit may also be `us`, the
    /// microsecond. Every duration has a text form
    /// ([`Duration::write_text`]); this reads every one of them back.
    ///
    /// One pass over the text, no allocation.
    pub fn parse_text(text: &str) -> Result<Duration, ParseError> {
        let negative = text.as_bytes().first() == Some(&b'-');
        let start = usize::from(negative);
        let magnitude = parse_magnitude(text, start, &TEXT_UNITS)?;
        let value = if negative {
            0i128 - magnitude as i128
        } else {
            magnitude as i128
        };
        i64::try_from(value)
            .map(Duration)
            .map_err(|_| ParseError::new(ParseErrorKind::OutOfRange, 0))
    }

    /// Writes the text form: `0s` for zero; otherwise an optional `-`, the
    /// magnitude, and the largest of the units `d`, `h`, `m`, `s`, `ms`,
    /// `us` that divides it exactly. So a duration that a `DURATION`
    /// literal can denote is written as such a literal (`90m`, `1500ms`),
    /// and every other one still has a text form (`-5s`, `1500us`).
    ///
    /// No allocation.
    pub fn write_text<W: fmt::Write + ?Sized>(self, out: &mut W) -> fmt::Result {
        let mut buf = AsciiBuf::<TEXT_MAX>::new();
        if self.0 == 0 {
            buf.push_str("0s");
        } else {
            if self.0 < 0 {
                buf.push(b'-');
            }
            let magnitude = self.0.unsigned_abs();
            for (name, scale) in WRITE_UNITS {
                let scale = scale.unsigned_abs();
                if magnitude.is_multiple_of(scale) {
                    buf.push_padded(magnitude / scale, 1);
                    buf.push_str(name);
                    break;
                }
            }
        }
        buf.write_to(out)
    }
}

/// `n / d` rounded to the nearest integer, halves away from zero.
const fn div_nearest(n: i128, d: i128) -> Decimal {
    let q = n / d;
    let r = n % d;
    if 2 * r.abs() >= d {
        Decimal(q + n.signum())
    } else {
        Decimal(q)
    }
}

/// Reads the magnitude and unit of a duration from `text[start..]`, which
/// must be the whole rest of the text, and returns the magnitude in
/// microseconds, saturating far above `u64::MAX` so that the caller
/// reports a value out of range rather than a wrapped one.
fn parse_magnitude(text: &str, start: usize, units: &[(&str, i64)]) -> Result<u128, ParseError> {
    let bytes = text.as_bytes();
    if !bytes.get(start).is_some_and(u8::is_ascii_digit) {
        let kind = if start >= bytes.len() {
            ParseErrorKind::UnexpectedEnd
        } else {
            ParseErrorKind::Expected("a digit")
        };
        return Err(ParseError::new(kind, start));
    }
    let mut value: u128 = 0;
    let mut i = start;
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
                    return Err(ParseError::new(ParseErrorKind::MisplacedUnderscore, i));
                }
                i += 1;
            }
            _ => break,
        }
    }
    // The unit is the run of ASCII letters that follows the digits; a run
    // that is not exactly a unit is refused either way (`5sec`, §2.6(6)).
    let word_end = bytes[i..]
        .iter()
        .position(|b| !b.is_ascii_alphabetic())
        .map_or(bytes.len(), |n| i + n);
    let word = &text[i..word_end];
    if word.is_empty() {
        return Err(ParseError::new(ParseErrorKind::NoUnit, i));
    }
    let Some(&(_, scale)) = units.iter().find(|(name, _)| *name == word) else {
        return Err(ParseError::new(ParseErrorKind::UnknownUnit, i));
    };
    if word_end < bytes.len() {
        return Err(ParseError::new(ParseErrorKind::Trailing, word_end));
    }
    Ok(value.saturating_mul(u128::from(scale.unsigned_abs())))
}

impl fmt::Display for Duration {
    /// The text form ([`Duration::write_text`]).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_text(f)
    }
}

impl FromStr for Duration {
    type Err = ParseError;

    /// The text form ([`Duration::parse_text`]).
    fn from_str(s: &str) -> Result<Duration, ParseError> {
        Duration::parse_text(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(s: &str) -> Result<i64, ParseErrorKind> {
        Duration::parse_literal(s).map(|d| d.0).map_err(|e| e.kind)
    }

    fn text(s: &str) -> Result<i64, ParseErrorKind> {
        Duration::parse_text(s).map(|d| d.0).map_err(|e| e.kind)
    }

    #[test]
    fn literal_units() {
        assert_eq!(lit("1ms"), Ok(1_000));
        assert_eq!(lit("1s"), Ok(1_000_000));
        assert_eq!(lit("1m"), Ok(60_000_000));
        assert_eq!(lit("1h"), Ok(3_600_000_000));
        assert_eq!(lit("1d"), Ok(86_400_000_000));
        assert_eq!(lit("1_000ms"), Ok(1_000_000));
        assert_eq!(lit("007s"), Ok(7_000_000));
        assert_eq!(lit("0d"), Ok(0));
    }

    #[test]
    fn literal_refusals() {
        assert_eq!(lit(""), Err(ParseErrorKind::UnexpectedEnd));
        assert_eq!(lit("-5s"), Err(ParseErrorKind::Expected("a digit")));
        assert_eq!(lit("5us"), Err(ParseErrorKind::UnknownUnit));
        assert_eq!(lit("5sec"), Err(ParseErrorKind::UnknownUnit));
        assert_eq!(lit("5S"), Err(ParseErrorKind::UnknownUnit));
        assert_eq!(lit("5"), Err(ParseErrorKind::NoUnit));
        assert_eq!(lit("1.5s"), Err(ParseErrorKind::NoUnit));
        assert_eq!(lit("5s "), Err(ParseErrorKind::Trailing));
        assert_eq!(lit("5ms2"), Err(ParseErrorKind::Trailing));
        assert_eq!(lit("1_s"), Err(ParseErrorKind::MisplacedUnderscore));
        assert_eq!(lit("1__0s"), Err(ParseErrorKind::MisplacedUnderscore));
        assert_eq!(lit("_1s"), Err(ParseErrorKind::Expected("a digit")));
        // 106,751,991 days and a bit is the most a duration holds.
        assert_eq!(lit("106751991d"), Ok(106_751_991 * MICROS_PER_DAY));
        assert_eq!(lit("106751992d"), Err(ParseErrorKind::OutOfRange));
        assert_eq!(
            lit("99999999999999999999999999999999999999999999d"),
            Err(ParseErrorKind::OutOfRange)
        );
    }

    #[test]
    fn text_form_writes_the_largest_exact_unit() {
        let cases = [
            (0, "0s"),
            (1, "1us"),
            (-1, "-1us"),
            (1_000, "1ms"),
            (1_500, "1500us"),
            (1_500_000, "1500ms"),
            (90 * MICROS_PER_MINUTE, "90m"),
            (2 * MICROS_PER_HOUR, "2h"),
            (-7 * MICROS_PER_DAY, "-7d"),
            (25 * MICROS_PER_HOUR, "25h"),
            (i64::MAX, "9223372036854775807us"),
            (i64::MIN, "-9223372036854775808us"),
        ];
        for (micros, expected) in cases {
            assert_eq!(Duration(micros).to_string(), expected);
            assert_eq!(text(expected), Ok(micros), "{expected}");
        }
    }

    #[test]
    fn text_form_refusals() {
        assert_eq!(text("-"), Err(ParseErrorKind::UnexpectedEnd));
        assert_eq!(text("+5s"), Err(ParseErrorKind::Expected("a digit")));
        assert_eq!(text("--5s"), Err(ParseErrorKind::Expected("a digit")));
        assert_eq!(text("5 s"), Err(ParseErrorKind::NoUnit));
        assert_eq!(
            text("9223372036854775808us"),
            Err(ParseErrorKind::OutOfRange)
        );
        assert_eq!(
            text("-9223372036854775809us"),
            Err(ParseErrorKind::OutOfRange)
        );
        assert_eq!(text("1h30m"), Err(ParseErrorKind::Trailing));
        assert_eq!(text("-0s"), Ok(0));
    }

    #[test]
    fn decimal_conversions() {
        assert_eq!(Duration::SECOND.as_seconds(), Decimal::ONE);
        assert_eq!(Duration(1).as_seconds(), Decimal(1_000_000_000_000));
        assert_eq!(Duration::MINUTE.as_minutes(), Decimal::ONE);
        assert_eq!(Duration::HOUR.as_hours(), Decimal::ONE);
        assert_eq!(
            Duration(-90 * MICROS_PER_SECOND).as_minutes(),
            Decimal(-1_500_000_000_000_000_000)
        );
        // One microsecond is 1/60,000,000 of a minute: 0.000000016666666667.
        assert_eq!(Duration(1).as_minutes(), Decimal(16_666_666_667));
        assert_eq!(Duration(-1).as_minutes(), Decimal(-16_666_666_667));
        // And 1/3,600,000,000 of an hour: 0.000000000277777778.
        assert_eq!(Duration(1).as_hours(), Decimal(277_777_778));
        assert_eq!(Duration(2).as_hours(), Decimal(555_555_556));
        // The extremes fit easily in 128 bits.
        assert_eq!(
            Duration::MIN.as_seconds(),
            Decimal(i128::from(i64::MIN) * DECIMAL_UNITS_PER_MICRO)
        );
    }

    #[test]
    fn no_tie_is_possible() {
        // The remainder of n·10¹² by d depends only on n modulo d.
        for d in [60i128, 3_600] {
            for n in 0..d {
                let r = (n * DECIMAL_UNITS_PER_MICRO) % d;
                assert_ne!(2 * r, d, "n = {n}, d = {d}");
            }
        }
    }

    #[test]
    fn arithmetic_faults_at_the_edges() {
        assert_eq!(
            Duration::MAX.checked_add(Duration(1)),
            Err(TimeFault::Overflow)
        );
        assert_eq!(
            Duration::MIN.checked_sub(Duration(1)),
            Err(TimeFault::Overflow)
        );
        assert_eq!(Duration::MIN.checked_neg(), Err(TimeFault::Overflow));
        assert_eq!(Duration::MAX.checked_neg(), Ok(Duration(-i64::MAX)));
        assert_eq!(
            Duration::DAY.checked_mul(i64::MAX),
            Err(TimeFault::Overflow)
        );
        assert_eq!(Duration::SECOND.checked_mul(-3), Ok(Duration(-3_000_000)));
        assert_eq!(Duration(5).checked_add(Duration(-7)), Ok(Duration(-2)));
    }

    #[test]
    fn to_std() {
        assert_eq!(Duration(-1).to_std(), None);
        assert_eq!(
            Duration(1_500).to_std(),
            Some(std::time::Duration::from_micros(1_500))
        );
        assert_eq!(
            Duration::MAX.to_std(),
            Some(std::time::Duration::from_micros(i64::MAX as u64))
        );
    }
}
