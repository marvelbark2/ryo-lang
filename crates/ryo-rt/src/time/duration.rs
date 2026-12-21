//! `duration`: signed microseconds in 64 bits (§6.8(3)), its arithmetic
//! (§6.10), its conversions to `decimal` (§26.5), the reader of the
//! `DURATION` literal (§2.6(4)) and the text form (§24.2), which is not the
//! literal's.

use std::fmt;
use std::str::FromStr;

use super::calendar::{
    MICROS_PER_DAY, MICROS_PER_HOUR, MICROS_PER_MILLI, MICROS_PER_MINUTE, MICROS_PER_SECOND,
};
use super::error::{ParseError, ParseErrorKind, TimeFault};
use super::text::{AsciiBuf, Cursor};
use crate::layout::{Decimal, Duration};

/// The units of the `DURATION` literal (§2.6(4)), in microseconds.
const LITERAL_UNITS: [(&str, i64); 5] = [
    ("ms", MICROS_PER_MILLI),
    ("s", MICROS_PER_SECOND),
    ("m", MICROS_PER_MINUTE),
    ("h", MICROS_PER_HOUR),
    ("d", MICROS_PER_DAY),
];

/// The time parts of the text form (§24.2), in their order: the letter,
/// its value in microseconds and the largest count the part may have.
const TIME_PARTS: [(u8, i64, u128); 3] = [
    (b'H', MICROS_PER_HOUR, u128::MAX),
    (b'M', MICROS_PER_MINUTE, 59),
    (b'S', MICROS_PER_SECOND, 59),
];

/// Units of 10⁻¹⁸ (a `decimal`'s unit, §6.5) in one microsecond.
const DECIMAL_UNITS_PER_MICRO: i128 = 1_000_000_000_000;

/// The longest text form: `-PT2562047787H59M59.999999S`.
const TEXT_MAX: usize = 27;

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

    /// `self / n`, rounded toward zero (§6.10). Faults: `division_by_zero`
    /// when `n` is zero; `overflow` for [`Duration::MIN`] divided by -1
    /// (§6.8(4)).
    #[inline]
    pub const fn checked_div(self, n: i64) -> Result<Duration, TimeFault> {
        if n == 0 {
            return Err(TimeFault::DivisionByZero);
        }
        match self.0.checked_div(n) {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// `self / other`, the ratio of two durations as a `decimal` (§6.10),
    /// rounded once like any `decimal` quotient, half to even (§6.5(3)), or
    /// the fault `division_by_zero` when `other` is zero. It never
    /// overflows: the largest ratio, 2⁶³, is well inside the range of
    /// `decimal`.
    #[inline]
    pub const fn checked_ratio(self, other: Duration) -> Result<Decimal, TimeFault> {
        if other.0 == 0 {
            return Err(TimeFault::DivisionByZero);
        }
        // The numerator is below 2¹²³, so nothing here can overflow.
        Ok(div_half_even(
            self.0 as i128 * Decimal::ONE.0,
            other.0 as i128,
        ))
    }

    /// The duration in seconds, as a `decimal` (§26.5,
    /// `x.seconds()`). Exact: a microsecond is 10¹² units of 10⁻¹⁸.
    #[inline]
    pub const fn as_seconds(self) -> Decimal {
        Decimal(self.0 as i128 * DECIMAL_UNITS_PER_MICRO)
    }

    /// The duration in minutes, as a `decimal` (§26.5,
    /// `x.minutes()`), rounded once, half to even (§6.5(3)).
    #[inline]
    pub const fn as_minutes(self) -> Decimal {
        div_half_even(self.0 as i128 * DECIMAL_UNITS_PER_MICRO, 60)
    }

    /// The duration in hours, as a `decimal` (§26.5, `x.hours()`),
    /// rounded once, half to even (§6.5(3)).
    ///
    /// No tie occurs here or in [`Duration::as_minutes`]: the remainder of
    /// `n × 10¹²` is a multiple of 20 modulo 60 and of 400 modulo 3,600, so
    /// it is never 30 or 1,800, and every rounding to nearest agrees.
    #[inline]
    pub const fn as_hours(self) -> Decimal {
        div_half_even(self.0 as i128 * DECIMAL_UNITS_PER_MICRO, 3_600)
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
    /// It is the form of source text, not the text form of a `duration`,
    /// which [`Duration::parse_text`] reads.
    ///
    /// One pass over the text, no allocation.
    pub fn parse_literal(text: &str) -> Result<Duration, ParseError> {
        let mut c = Cursor::new(text);
        c.expect_digit()?;
        let mut value: u128 = 0;
        while let Some(b) = c.peek() {
            match b {
                b'0'..=b'9' => {
                    value = value
                        .saturating_mul(10)
                        .saturating_add(u128::from(b - b'0'));
                }
                b'_' if c.peek_next().is_some_and(|b| b.is_ascii_digit()) => {}
                b'_' => return Err(c.error(ParseErrorKind::MisplacedUnderscore)),
                _ => break,
            }
            c.bump();
        }
        // The unit is the run of ASCII letters that follows the digits; a
        // run that is not exactly a unit is refused either way (`5sec`,
        // §2.6(6)).
        let unit_at = c.pos();
        while c.peek().is_some_and(|b| b.is_ascii_alphabetic()) {
            c.bump();
        }
        let unit = &text[unit_at..c.pos()];
        if unit.is_empty() {
            return Err(ParseError::new(ParseErrorKind::NoUnit, unit_at));
        }
        let Some(&(_, scale)) = LITERAL_UNITS.iter().find(|(name, _)| *name == unit) else {
            return Err(ParseError::new(ParseErrorKind::UnknownUnit, unit_at));
        };
        c.finish()?;
        signed(false, value.saturating_mul(scale.unsigned_abs().into()))
    }

    /// Reads the text form of a duration (§24.2): what
    /// [`Duration::write_text`] writes, and the same with a count of days
    /// before the time parts (`P1DT2H30M`) or in their place (`P7D`). A day
    /// is 24 hours; the sign, if any, applies to the whole.
    ///
    /// Beyond the day count, only a text the writer could have written is
    /// read. Refused, as the stricter reading of a rule that leaves them
    /// open: 60 or more minutes or seconds in their part (`PT90M`), a part
    /// or a day count that is zero (`PT0H5M`, `P0D`), a leading zero
    /// (`PT05M`), a zero that ends the fraction (`PT1.50S`), and a sign on
    /// zero (`-PT0S`). The hours have no upper limit, with days or without.
    /// Refused as no form of §24.2 at all: no part (`P`, `PT`, `P1DT`),
    /// parts out of order, years, months and weeks, a fraction of anything
    /// but seconds or of more than six digits, lower case, and the literal
    /// form (`90m`).
    ///
    /// One pass over the text, no allocation.
    pub fn parse_text(text: &str) -> Result<Duration, ParseError> {
        let mut c = Cursor::new(text);
        let negative = c.peek() == Some(b'-');
        if negative {
            c.bump();
        }
        c.expect(b'P', "`P`")?;
        // `PT0S` is the one text in which a part is zero.
        if text == "PT0S" {
            return Ok(Duration::ZERO);
        }
        let mut micros: u128 = 0;
        if c.peek().is_some_and(|b| b.is_ascii_digit()) {
            micros = read_count(&mut c)?.saturating_mul(MICROS_PER_DAY as u128);
            c.expect(b'D', "`D`")?;
            if c.at_end() {
                return signed(negative, micros);
            }
        }
        c.expect(b'T', "`T`")?;
        // The parts that may still follow: one that is read, and those
        // before it, may not.
        let mut parts = &TIME_PARTS[..];
        loop {
            let count_at = c.pos();
            let (count, fraction) = read_count_and_fraction(&mut c)?;
            if fraction != 0 {
                // Only the last part, the seconds, has a fraction.
                parts = &parts[parts.len() - 1..];
            }
            let Some(letter) = c.peek() else {
                return Err(c.error(ParseErrorKind::UnexpectedEnd));
            };
            let Some(i) = parts.iter().position(|part| part.0 == letter) else {
                return Err(c.error(ParseErrorKind::Expected(match parts.len() {
                    3 => "`H`, `M` or `S`",
                    2 => "`M` or `S`",
                    _ => "`S`",
                })));
            };
            let (_, scale, most) = parts[i];
            if count > most {
                return Err(ParseError::new(ParseErrorKind::FieldRange, count_at));
            }
            c.bump();
            micros = count
                .saturating_mul(scale as u128)
                .saturating_add(fraction.into())
                .saturating_add(micros);
            parts = &parts[i + 1..];
            if parts.is_empty() {
                c.finish()?;
            }
            if c.at_end() {
                return signed(negative, micros);
            }
        }
    }

    /// Writes the text form (§24.2): `PT0S` for zero; otherwise `-` for a
    /// negative duration, `PT`, and the hours, minutes and seconds that are
    /// not zero, each before its letter, with minutes and seconds below 60
    /// (`PT1H30M`, `PT25H`, `-PT1.5S`, `PT0.000001S`). The fraction of a
    /// second has no trailing zeros.
    ///
    /// No allocation.
    pub fn write_text<W: fmt::Write + ?Sized>(self, out: &mut W) -> fmt::Result {
        const HOUR: u64 = MICROS_PER_HOUR as u64;
        const MINUTE: u64 = MICROS_PER_MINUTE as u64;
        const SECOND: u64 = MICROS_PER_SECOND as u64;

        let magnitude = self.0.unsigned_abs();
        let (hours, rest) = (magnitude / HOUR, magnitude % HOUR);
        let (minutes, rest) = (rest / MINUTE, rest % MINUTE);
        let (seconds, mut fraction) = (rest / SECOND, rest % SECOND);

        let mut buf = AsciiBuf::<TEXT_MAX>::new();
        if self.0 < 0 {
            buf.push(b'-');
        }
        buf.push_str("PT");
        if hours != 0 {
            buf.push_padded(hours, 1);
            buf.push(b'H');
        }
        if minutes != 0 {
            buf.push_padded(minutes, 1);
            buf.push(b'M');
        }
        if rest != 0 || magnitude == 0 {
            buf.push_padded(seconds, 1);
            if fraction != 0 {
                let mut digits = 6;
                while fraction.is_multiple_of(10) {
                    fraction /= 10;
                    digits -= 1;
                }
                buf.push(b'.');
                buf.push_padded(fraction, digits);
            }
            buf.push(b'S');
        }
        buf.write_to(out)
    }
}

/// `n / d` as a count of a `decimal`'s units, rounded to the nearest, ties
/// to even (§6.5(3)). `d` must not be zero, nor `n` be [`i128::MIN`].
const fn div_half_even(n: i128, d: i128) -> Decimal {
    let (x, y) = (n.unsigned_abs(), d.unsigned_abs());
    let (q, r) = (x / y, x % y);
    let to_next = y - r;
    let up = r > to_next || (r == to_next && q % 2 == 1);
    let q = (q + up as u128) as i128;
    Decimal(if (n < 0) == (d < 0) { q } else { -q })
}

/// The duration of `micros` microseconds with the given sign, or
/// [`ParseErrorKind::OutOfRange`] if 64 bits do not hold it.
fn signed(negative: bool, micros: u128) -> Result<Duration, ParseError> {
    i128::try_from(micros)
        .ok()
        .and_then(|m| i64::try_from(if negative { -m } else { m }).ok())
        .map(Duration)
        .ok_or(ParseError::new(ParseErrorKind::OutOfRange, 0))
}

/// Reads the count of a part of the text form: digits without a leading
/// zero, and not zero. Saturates far above any duration, so that the caller
/// reports a value out of range rather than a wrapped one.
fn read_count(c: &mut Cursor<'_>) -> Result<u128, ParseError> {
    c.expect_digit()?;
    if c.peek() == Some(b'0') {
        return Err(c.error(ParseErrorKind::ExtraZero));
    }
    let mut value: u128 = 0;
    while let Some(b @ b'0'..=b'9') = c.peek() {
        value = value
            .saturating_mul(10)
            .saturating_add(u128::from(b - b'0'));
        c.bump();
    }
    Ok(value)
}

/// Reads the count of a time part, and the fraction after it, if any, in
/// microseconds (0 for none: a fraction that is zero is refused). The count
/// may be zero before a fraction (`0.5`), and only there.
fn read_count_and_fraction(c: &mut Cursor<'_>) -> Result<(u128, u32), ParseError> {
    let count = if (c.peek(), c.peek_next()) == (Some(b'0'), Some(b'.')) {
        c.bump();
        0
    } else {
        read_count(c)?
    };
    if c.peek() != Some(b'.') {
        return Ok((count, 0));
    }
    c.bump();
    let fraction = c.fraction()?;
    if c.previous() == Some(b'0') {
        return Err(ParseError::new(ParseErrorKind::ExtraZero, c.pos() - 1));
    }
    Ok((count, fraction))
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
        assert_eq!(lit("9223372036854775ms"), Ok(9_223_372_036_854_775_000));
        assert_eq!(lit("9223372036854776ms"), Err(ParseErrorKind::OutOfRange));
        assert_eq!(
            lit("99999999999999999999999999999999999999999999d"),
            Err(ParseErrorKind::OutOfRange)
        );
    }

    #[test]
    fn text_form_of_known_durations() {
        // §24.2, worked out by hand.
        let cases = [
            (0, "PT0S"),
            (1, "PT0.000001S"),
            (-1, "-PT0.000001S"),
            (10_000, "PT0.01S"),
            (1_500_000, "PT1.5S"),
            (59_999_999, "PT59.999999S"),
            (60_000_000, "PT1M"),
            (3_605_000_000, "PT1H5S"),
            (5_400_000_000, "PT1H30M"),
            (90_000_000_000, "PT25H"),
            (-5_000_000, "-PT5S"),
            (i64::MAX, "PT2562047788H54.775807S"),
            (i64::MIN, "-PT2562047788H54.775808S"),
            // The longest text there is, which fills the buffer.
            (-9_223_372_036_799_999_999, "-PT2562047787H59M59.999999S"),
        ];
        for (micros, expected) in cases {
            assert_eq!(Duration(micros).to_string(), expected);
            assert_eq!(text(expected), Ok(micros), "{expected}");
            assert!(expected.len() <= TEXT_MAX);
        }
        assert_eq!(cases[cases.len() - 1].1.len(), TEXT_MAX);
    }

    #[test]
    fn text_form_with_days() {
        assert_eq!(text("P7D"), Ok(7 * MICROS_PER_DAY));
        assert_eq!(text("P1DT2H"), Ok(26 * MICROS_PER_HOUR));
        assert_eq!(text("-P1DT1H"), Ok(-25 * MICROS_PER_HOUR));
        assert_eq!(text("P1DT36H"), Ok(60 * MICROS_PER_HOUR));
        assert_eq!(text("P1DT0.5S"), Ok(MICROS_PER_DAY + MICROS_PER_SECOND / 2));
        assert_eq!(text("P106751991DT4H54.775807S"), Ok(i64::MAX));
        assert_eq!(text("-P106751991DT4H54.775808S"), Ok(i64::MIN));
    }

    #[test]
    fn text_form_refusals_name_the_place() {
        use ParseErrorKind::*;
        let one_too_long = "PT2562047788H54.775808S";
        for (s, kind, offset) in [
            ("", UnexpectedEnd, 0),
            ("-", UnexpectedEnd, 1),
            ("P", UnexpectedEnd, 1),
            ("PT", UnexpectedEnd, 2),
            ("P1", UnexpectedEnd, 2),
            ("P1DT", UnexpectedEnd, 4),
            ("PT5", UnexpectedEnd, 3),
            ("PT1.5", UnexpectedEnd, 5),
            ("PT1H30", UnexpectedEnd, 6),
            ("90m", Expected("`P`"), 0),
            ("+PT5S", Expected("`P`"), 0),
            ("--PT5S", Expected("`P`"), 1),
            ("pt5s", Expected("`P`"), 0),
            ("P1H", Expected("`D`"), 2),
            ("P1.5D", Expected("`D`"), 2),
            ("P1D2H", Expected("`T`"), 3),
            ("PT-5S", Expected("a digit"), 2),
            ("PT.5S", Expected("a digit"), 2),
            ("PT1.S", Expected("a digit"), 4),
            ("PT5D", Expected("`H`, `M` or `S`"), 3),
            ("PT1H1H", Expected("`M` or `S`"), 5),
            ("PT5M1H", Expected("`S`"), 5),
            ("PT1.5H", Expected("`S`"), 5),
            ("PT5S1M", Trailing, 4),
            ("PT0S ", ExtraZero, 2),
            ("PT5S ", Trailing, 4),
            ("PT60M", FieldRange, 2),
            ("PT1H60S", FieldRange, 4),
            ("PT60.5S", FieldRange, 2),
            ("PT0.0000001S", TooPrecise, 10),
            ("PT05S", ExtraZero, 2),
            ("PT0H5M", ExtraZero, 2),
            ("PT1H0S", ExtraZero, 4),
            ("PT1.50S", ExtraZero, 5),
            ("PT1.0S", ExtraZero, 4),
            ("P0D", ExtraZero, 1),
            ("P01D", ExtraZero, 1),
            ("P1DT0S", ExtraZero, 4),
            ("-PT0S", ExtraZero, 3),
            (one_too_long, OutOfRange, 0),
            ("-PT2562047788H54.775809S", OutOfRange, 0),
            ("P106751992D", OutOfRange, 0),
        ] {
            assert_eq!(
                Duration::parse_text(s),
                Err(ParseError::new(kind, offset)),
                "{s}"
            );
        }
    }

    #[test]
    fn a_count_of_any_length_is_out_of_range_not_wrapped() {
        let nines = "9".repeat(60);
        for s in [
            format!("P{nines}D"),
            format!("-P{nines}D"),
            format!("PT{nines}H"),
            format!("-PT{nines}H"),
            format!("P{nines}DT{nines}H59M59.999999S"),
        ] {
            assert_eq!(text(&s), Err(ParseErrorKind::OutOfRange), "{s}");
        }
        assert_eq!(lit(&format!("{nines}ms")), Err(ParseErrorKind::OutOfRange));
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
    fn division_by_an_int_is_rounded_toward_zero() {
        for (micros, n, quotient) in [
            (7, 2, 3),
            (-7, 2, -3),
            (7, -2, -3),
            (-7, -2, 3),
            (1, 2, 0),
            (-1, 2, 0),
            (0, -5, 0),
            (i64::MAX, 1, i64::MAX),
            (i64::MAX, -1, -i64::MAX),
            (i64::MIN, 1, i64::MIN),
            (i64::MIN, 2, i64::MIN / 2),
            (i64::MIN, i64::MIN, 1),
            (i64::MAX, i64::MIN, 0),
        ] {
            assert_eq!(
                Duration(micros).checked_div(n),
                Ok(Duration(quotient)),
                "{micros} / {n}"
            );
        }
        assert_eq!(Duration::MIN.checked_div(-1), Err(TimeFault::Overflow));
        for d in [Duration::MIN, Duration::ZERO, Duration::HOUR] {
            assert_eq!(d.checked_div(0), Err(TimeFault::DivisionByZero));
        }
    }

    #[test]
    fn the_ratio_of_two_durations_is_rounded_half_to_even() {
        let ratio = |a, b| Duration(a).checked_ratio(Duration(b)).map(|d| d.0);
        const ONE: i128 = Decimal::ONE.0;
        assert_eq!(ratio(3, 2), Ok(ONE * 3 / 2));
        assert_eq!(ratio(-3, 4), Ok(-ONE * 3 / 4));
        assert_eq!(ratio(0, -5), Ok(0));
        assert_eq!(ratio(1, 3), Ok(333_333_333_333_333_333));
        assert_eq!(ratio(2, 3), Ok(666_666_666_666_666_667));
        assert_eq!(ratio(-2, 3), Ok(-666_666_666_666_666_667));
        assert_eq!(ratio(2, -3), Ok(-666_666_666_666_666_667));
        assert_eq!(ratio(-2, -3), Ok(666_666_666_666_666_667));
        // Ties. 10¹⁸ / 2¹⁹ is 5¹⁸ / 2, half of 3,814,697,265,625, and the
        // even neighbour is below it; three times that is a tie whose even
        // neighbour is above.
        assert_eq!(ratio(2, 1 << 20), Ok(1_907_348_632_812));
        assert_eq!(ratio(6, 1 << 20), Ok(5_722_045_898_438));
        assert_eq!(ratio(-2, 1 << 20), Ok(-1_907_348_632_812));
        assert_eq!(ratio(6, -(1 << 20)), Ok(-5_722_045_898_438));
        // The extremes.
        let min = i128::from(i64::MIN);
        assert_eq!(ratio(i64::MIN, 1), Ok(min * ONE));
        assert_eq!(ratio(i64::MIN, -1), Ok(-min * ONE));
        assert_eq!(ratio(i64::MIN, i64::MIN), Ok(ONE));
        assert_eq!(ratio(i64::MAX, i64::MAX), Ok(ONE));
        assert_eq!(ratio(1, i64::MIN), Ok(0));
        // -(2⁶³ - 1) / 2⁶³ is within 2⁻⁶³ of -1, about 0.11 of a unit.
        assert_eq!(ratio(i64::MAX, i64::MIN), Ok(-ONE));
        for a in [i64::MIN, 0, 1] {
            assert_eq!(ratio(a, 0), Err(TimeFault::DivisionByZero));
        }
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
