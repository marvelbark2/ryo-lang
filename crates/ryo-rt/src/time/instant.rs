//! `time`: an instant, as microseconds from 1970-01-01T00:00:00Z without
//! leap seconds, in the years 0001 to 9999 (§6.8(1)); its arithmetic, how
//! it is taken apart in a zone (§26.5) and its text form.

use std::fmt;
use std::str::FromStr;

use super::calendar::{
    MAX_YEAR, MICROS_PER_DAY, MICROS_PER_HOUR, MICROS_PER_MINUTE, MICROS_PER_SECOND, MIN_YEAR,
    TimeOfDay, civil_from_days, days_from_civil, days_in_month, split_micros, weekday_from_days,
};
use super::civil::Civil;
use super::error::{ParseError, ParseErrorKind, TimeFault};
use super::text::{AsciiBuf, Cursor};
use super::zone::Zone;
use crate::layout::{Date, Duration, Time};

/// The longest text form written, with room for the years outside the
/// range that a value outside it would show.
const TEXT_MAX: usize = 40;

impl Time {
    /// 1970-01-01T00:00:00Z.
    pub const EPOCH: Time = Time(0);

    /// `self + d`, or the fault `overflow` if the instant leaves the years
    /// 0001 to 9999 (§6.8(4)).
    #[inline]
    pub const fn checked_add(self, d: Duration) -> Result<Time, TimeFault> {
        match self.0.checked_add(d.0) {
            Some(v) if Time(v).in_range() => Ok(Time(v)),
            _ => Err(TimeFault::Overflow),
        }
    }

    /// `self - d`, or the fault `overflow` if the instant leaves the years
    /// 0001 to 9999 (§6.8(4)).
    #[inline]
    pub const fn checked_sub(self, d: Duration) -> Result<Time, TimeFault> {
        match self.0.checked_sub(d.0) {
            Some(v) if Time(v).in_range() => Ok(Time(v)),
            _ => Err(TimeFault::Overflow),
        }
    }

    /// The duration from `earlier` to `self` (`self - earlier`). Two
    /// instants of the range are less than 2⁵⁹ microseconds apart, so for
    /// them this never fails; the fault `overflow` is for words that hold
    /// no valid `time`.
    #[inline]
    pub const fn duration_since(self, earlier: Time) -> Result<Duration, TimeFault> {
        match self.0.checked_sub(earlier.0) {
            Some(v) => Ok(Duration(v)),
            None => Err(TimeFault::Overflow),
        }
    }

    /// The instant at which a UTC clock reads the given fields, or the
    /// fault `conversion` if they name no such moment: a day that
    /// [`Date::from_ymd`] refuses, an hour of 24, a second of 60, a
    /// microsecond of a million.
    pub fn from_utc(
        year: i64,
        month: i64,
        day: i64,
        hour: i64,
        minute: i64,
        second: i64,
        micro: i64,
    ) -> Result<Time, TimeFault> {
        let date = Date::from_ymd(year, month, day)?;
        let in_day = time_of_day_micros(hour, minute, second)?;
        if !(0..MICROS_PER_SECOND).contains(&micro) {
            return Err(TimeFault::Conversion);
        }
        Ok(Time(i64::from(date.0) * MICROS_PER_DAY + in_day + micro))
    }

    /// This instant taken apart in `zone` (§26.5, `t.civil(zone)`).
    pub fn civil(self, zone: &Zone) -> Civil {
        let offset = zone.offset_micros(self.0);
        let local = self.0.saturating_add(offset);
        let (days, in_day) = split_micros(local);
        let (year, month, day) = civil_from_days(days);
        let tod = TimeOfDay::from_micros(in_day);
        Civil {
            // A year of any i64 instant is below 300,000 in magnitude.
            year: year as i32,
            month,
            day,
            hour: tod.hour,
            minute: tod.minute,
            second: tod.second,
            micro: tod.micro,
            weekday: weekday_from_days(days),
            offset: Duration(offset),
        }
    }

    /// The day of the calendar this instant is in, in `zone` (§26.5,
    /// `t.date(zone)`), or the fault `overflow` if that day is outside the
    /// range of `date` (§6.8(2)): an instant of 0001-01-01 in a zone west
    /// of UTC, or of 9999-12-31 in one east of it.
    pub fn date(self, zone: &Zone) -> Result<Date, TimeFault> {
        let local = self.0.saturating_add(zone.offset_micros(self.0));
        let days = local.div_euclid(MICROS_PER_DAY);
        match i32::try_from(days) {
            Ok(d) if Date(d).in_range() => Ok(Date(d)),
            _ => Err(TimeFault::Overflow),
        }
    }

    /// Writes the text form: the instant in UTC as
    /// `YYYY-MM-DDTHH:MM:SSZ`, with a fraction of a second only when it is
    /// not zero: three digits when the instant is a whole millisecond, six
    /// otherwise (`2024-05-01T08:30:00Z`, `2024-05-01T08:30:00.250Z`,
    /// `2024-05-01T08:30:00.000001Z`).
    ///
    /// No allocation.
    pub fn write_text<W: fmt::Write + ?Sized>(self, out: &mut W) -> fmt::Result {
        let (days, in_day) = split_micros(self.0);
        let (year, month, day) = civil_from_days(days);
        let tod = TimeOfDay::from_micros(in_day);
        let mut buf = AsciiBuf::<TEXT_MAX>::new();
        buf.push_year(year);
        buf.push(b'-');
        buf.push_padded(u64::from(month), 2);
        buf.push(b'-');
        buf.push_padded(u64::from(day), 2);
        buf.push(b'T');
        buf.push_padded(u64::from(tod.hour), 2);
        buf.push(b':');
        buf.push_padded(u64::from(tod.minute), 2);
        buf.push(b':');
        buf.push_padded(u64::from(tod.second), 2);
        if tod.micro != 0 {
            buf.push(b'.');
            if tod.micro.is_multiple_of(1_000) {
                buf.push_padded(u64::from(tod.micro / 1_000), 3);
            } else {
                buf.push_padded(u64::from(tod.micro), 6);
            }
        }
        buf.push(b'Z');
        buf.write_to(out)
    }

    /// Reads the text form of an instant: an RFC 3339 date-time,
    /// `YYYY-MM-DDTHH:MM:SS`, an optional fraction of one to six digits,
    /// then `Z` or an offset `+HH:MM` or `-HH:MM`. The year must be 0001 to
    /// 9999, and the instant the offset gives must lie in the range of
    /// `time` (§6.8(1)). Refused: a lower-case `t` or `z`, a space for
    /// `T`, a second of 60 (no leap seconds), more than six digits of
    /// fraction (a `time` holds microseconds, and digits beyond them would
    /// be lost), and anything after the offset.
    ///
    /// Every text written by [`Time::write_text`] for a value in range is
    /// read back as that value. One pass, no allocation.
    pub fn parse_text(text: &str) -> Result<Time, ParseError> {
        let mut c = Cursor::new(text);
        let (days, _, _, _) = read_date(&mut c)?;
        c.expect(b'T', "`T`")?;
        let hour_at = c.pos();
        let hour = c.digits(2, "a digit")?;
        c.expect(b':', "`:`")?;
        let minute_at = c.pos();
        let minute = c.digits(2, "a digit")?;
        c.expect(b':', "`:`")?;
        let second_at = c.pos();
        let second = c.digits(2, "a digit")?;
        if hour > 23 {
            return Err(ParseError::new(ParseErrorKind::FieldRange, hour_at));
        }
        if minute > 59 {
            return Err(ParseError::new(ParseErrorKind::FieldRange, minute_at));
        }
        if second > 59 {
            return Err(ParseError::new(ParseErrorKind::FieldRange, second_at));
        }
        let mut micro = 0i64;
        if c.peek() == Some(b'.') {
            c.bump();
            let mut n = 0;
            while let Some(b @ b'0'..=b'9') = c.peek() {
                if n == 6 {
                    return Err(c.error(ParseErrorKind::TooPrecise));
                }
                micro = micro * 10 + i64::from(b - b'0');
                n += 1;
                c.bump();
            }
            if n == 0 {
                return Err(match c.peek() {
                    Some(_) => c.error(ParseErrorKind::Expected("a digit")),
                    None => c.error(ParseErrorKind::UnexpectedEnd),
                });
            }
            for _ in n..6 {
                micro *= 10;
            }
        }
        let offset = match c.peek() {
            Some(b'Z') => {
                c.bump();
                0
            }
            Some(sign @ (b'+' | b'-')) => {
                c.bump();
                let oh_at = c.pos();
                let oh = c.digits(2, "a digit")?;
                c.expect(b':', "`:`")?;
                let om_at = c.pos();
                let om = c.digits(2, "a digit")?;
                if oh > 23 {
                    return Err(ParseError::new(ParseErrorKind::FieldRange, oh_at));
                }
                if om > 59 {
                    return Err(ParseError::new(ParseErrorKind::FieldRange, om_at));
                }
                let magnitude = i64::from(oh) * MICROS_PER_HOUR + i64::from(om) * MICROS_PER_MINUTE;
                if sign == b'-' { -magnitude } else { magnitude }
            }
            Some(_) => return Err(c.error(ParseErrorKind::Expected("`Z`, `+` or `-`"))),
            None => return Err(c.error(ParseErrorKind::UnexpectedEnd)),
        };
        c.finish()?;
        let local = days * MICROS_PER_DAY
            + i64::from(hour) * MICROS_PER_HOUR
            + i64::from(minute) * MICROS_PER_MINUTE
            + i64::from(second) * MICROS_PER_SECOND
            + micro;
        let t = Time(local - offset);
        if t.in_range() {
            Ok(t)
        } else {
            Err(ParseError::new(ParseErrorKind::OutOfRange, 0))
        }
    }
}

/// Microseconds since midnight of `hour:minute:second`, or the fault
/// `conversion` if that is no time of day.
pub(crate) fn time_of_day_micros(hour: i64, minute: i64, second: i64) -> Result<i64, TimeFault> {
    if !(0..24).contains(&hour) || !(0..60).contains(&minute) || !(0..60).contains(&second) {
        return Err(TimeFault::Conversion);
    }
    Ok(hour * MICROS_PER_HOUR + minute * MICROS_PER_MINUTE + second * MICROS_PER_SECOND)
}

/// Reads `YYYY-MM-DD` with a year of 0001 to 9999 and a day that exists,
/// and returns its day number and fields.
pub(crate) fn read_date(c: &mut Cursor<'_>) -> Result<(i64, i64, u8, u8), ParseError> {
    let year_at = c.pos();
    let year = i64::from(c.digits(4, "a digit")?);
    c.expect(b'-', "`-`")?;
    let month_at = c.pos();
    let month = c.digits(2, "a digit")?;
    c.expect(b'-', "`-`")?;
    let day_at = c.pos();
    let day = c.digits(2, "a digit")?;
    if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
        return Err(ParseError::new(ParseErrorKind::OutOfRange, year_at));
    }
    if !(1..=12).contains(&month) {
        return Err(ParseError::new(ParseErrorKind::FieldRange, month_at));
    }
    let month = month as u8;
    if day == 0 || day > 31 {
        return Err(ParseError::new(ParseErrorKind::FieldRange, day_at));
    }
    let day = day as u8;
    if day > days_in_month(year, month) {
        return Err(ParseError::new(ParseErrorKind::NoSuchDay, day_at));
    }
    Ok((days_from_civil(year, month, day), year, month, day))
}

impl fmt::Display for Time {
    /// The text form ([`Time::write_text`]).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_text(f)
    }
}

impl FromStr for Time {
    type Err = ParseError;

    /// The text form ([`Time::parse_text`]).
    fn from_str(s: &str) -> Result<Time, ParseError> {
        Time::parse_text(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Time {
        Time::parse_text(s).unwrap_or_else(|e| panic!("{s}: {e}"))
    }

    fn err(s: &str) -> ParseError {
        Time::parse_text(s).expect_err(s)
    }

    #[test]
    fn text_form_of_known_instants() {
        assert_eq!(Time::EPOCH.to_string(), "1970-01-01T00:00:00Z");
        assert_eq!(Time::MIN.to_string(), "0001-01-01T00:00:00Z");
        assert_eq!(Time::MAX.to_string(), "9999-12-31T23:59:59.999999Z");
        assert_eq!(Time(-1).to_string(), "1969-12-31T23:59:59.999999Z");
        assert_eq!(Time(250_000).to_string(), "1970-01-01T00:00:00.250Z");
        assert_eq!(Time(1).to_string(), "1970-01-01T00:00:00.000001Z");
        assert_eq!(Time(1_000).to_string(), "1970-01-01T00:00:00.001Z");
        // 2024-02-29T12:34:56Z.
        assert_eq!(
            Time(1_709_210_096_000_000).to_string(),
            "2024-02-29T12:34:56Z"
        );
    }

    #[test]
    fn reading_offsets_and_fractions() {
        assert_eq!(t("1970-01-01T00:00:00Z"), Time::EPOCH);
        assert_eq!(t("1970-01-01T01:00:00+01:00"), Time::EPOCH);
        assert_eq!(t("1969-12-31T19:00:00-05:00"), Time::EPOCH);
        assert_eq!(t("1970-01-01T05:45:00+05:45"), Time::EPOCH);
        assert_eq!(t("1970-01-01T00:00:00-00:00"), Time::EPOCH);
        assert_eq!(t("1970-01-01T00:00:00.5Z"), Time(500_000));
        assert_eq!(t("1970-01-01T00:00:00.000001Z"), Time(1));
        assert_eq!(t("1970-01-01T00:00:00.123456Z"), Time(123_456));
        assert_eq!(t("9999-12-31T23:59:59.999999Z"), Time::MAX);
        assert_eq!(t("0001-01-01T00:00:00Z"), Time::MIN);
    }

    #[test]
    fn refusals_name_the_place() {
        assert_eq!(err("0000-12-31T23:59:59Z").kind, ParseErrorKind::OutOfRange);
        // An offset can move an instant of a valid wall clock out of range.
        assert_eq!(
            err("0001-01-01T00:00:00+00:01").kind,
            ParseErrorKind::OutOfRange
        );
        assert_eq!(
            err("9999-12-31T23:59:59-00:01").kind,
            ParseErrorKind::OutOfRange
        );
        assert_eq!(
            err("2024-13-01T00:00:00Z"),
            ParseError::new(ParseErrorKind::FieldRange, 5)
        );
        assert_eq!(
            err("2023-02-29T00:00:00Z"),
            ParseError::new(ParseErrorKind::NoSuchDay, 8)
        );
        assert_eq!(
            err("2024-01-01T24:00:00Z"),
            ParseError::new(ParseErrorKind::FieldRange, 11)
        );
        assert_eq!(
            err("2024-01-01T00:60:00Z"),
            ParseError::new(ParseErrorKind::FieldRange, 14)
        );
        assert_eq!(
            err("2016-12-31T23:59:60Z"),
            ParseError::new(ParseErrorKind::FieldRange, 17)
        );
        assert_eq!(
            err("2024-01-01T00:00:00.1234567Z"),
            ParseError::new(ParseErrorKind::TooPrecise, 26)
        );
        assert_eq!(
            err("2024-01-01T00:00:00.Z").kind,
            ParseErrorKind::Expected("a digit")
        );
        assert_eq!(
            err("2024-01-01t00:00:00Z").kind,
            ParseErrorKind::Expected("`T`")
        );
        assert_eq!(
            err("2024-01-01 00:00:00Z").kind,
            ParseErrorKind::Expected("`T`")
        );
        assert_eq!(
            err("2024-01-01T00:00:00z").kind,
            ParseErrorKind::Expected("`Z`, `+` or `-`")
        );
        assert_eq!(
            err("2024-01-01T00:00:00").kind,
            ParseErrorKind::UnexpectedEnd
        );
        assert_eq!(err("2024-01-01T00:00:00Z ").kind, ParseErrorKind::Trailing);
        assert_eq!(
            err("2024-01-01T00:00:00+24:00").kind,
            ParseErrorKind::FieldRange
        );
        assert_eq!(
            err("2024-01-01T00:00:00+01:60").kind,
            ParseErrorKind::FieldRange
        );
        assert_eq!(
            err("2024-01-01T00:00:00+0100").kind,
            ParseErrorKind::Expected("`:`")
        );
        assert_eq!(
            err("2024-1-01T00:00:00Z").kind,
            ParseErrorKind::Expected("a digit")
        );
        assert_eq!(err("").kind, ParseErrorKind::UnexpectedEnd);
        assert_eq!(
            err("+2024-01-01T00:00:00Z").kind,
            ParseErrorKind::Expected("a digit")
        );
    }

    #[test]
    fn arithmetic_stays_in_range() {
        assert_eq!(Time::MAX.checked_add(Duration(1)), Err(TimeFault::Overflow));
        assert_eq!(Time::MIN.checked_sub(Duration(1)), Err(TimeFault::Overflow));
        assert_eq!(
            Time::MIN.checked_add(Duration(-1)),
            Err(TimeFault::Overflow)
        );
        assert_eq!(
            Time::EPOCH.checked_add(Duration::MAX),
            Err(TimeFault::Overflow)
        );
        assert_eq!(
            Time::EPOCH.checked_sub(Duration::MIN),
            Err(TimeFault::Overflow)
        );
        assert_eq!(
            Time::MAX.checked_sub(Duration(1)),
            Ok(Time(Time::MAX.0 - 1))
        );
        assert_eq!(
            Time::MAX.duration_since(Time::MIN),
            Ok(Duration(Time::MAX.0 - Time::MIN.0))
        );
        assert_eq!(
            Time::MIN.duration_since(Time::MAX).map(|d| d.0 < 0),
            Ok(true)
        );
        assert_eq!(
            Time(i64::MIN).duration_since(Time(1)),
            Err(TimeFault::Overflow)
        );
    }

    #[test]
    fn from_utc_checks_every_field() {
        assert_eq!(Time::from_utc(1970, 1, 1, 0, 0, 0, 0), Ok(Time::EPOCH));
        assert_eq!(
            Time::from_utc(9999, 12, 31, 23, 59, 59, 999_999),
            Ok(Time::MAX)
        );
        assert_eq!(
            Time::from_utc(2023, 2, 29, 0, 0, 0, 0),
            Err(TimeFault::Conversion)
        );
        assert_eq!(
            Time::from_utc(2024, 1, 1, 24, 0, 0, 0),
            Err(TimeFault::Conversion)
        );
        assert_eq!(
            Time::from_utc(2024, 1, 1, 0, 0, 60, 0),
            Err(TimeFault::Conversion)
        );
        assert_eq!(
            Time::from_utc(2024, 1, 1, 0, 0, 0, 1_000_000),
            Err(TimeFault::Conversion)
        );
        assert_eq!(
            Time::from_utc(2024, 1, 1, 0, 0, 0, -1),
            Err(TimeFault::Conversion)
        );
    }

    #[test]
    fn civil_in_utc() {
        let c = Time::MAX.civil(&Zone::utc());
        assert_eq!(
            (c.year, c.month, c.day, c.hour, c.minute, c.second, c.micro),
            (9999, 12, 31, 23, 59, 59, 999_999)
        );
        assert_eq!(c.offset, Duration::ZERO);
        assert_eq!(Time::EPOCH.date(&Zone::utc()), Ok(Date(0)));
        assert_eq!(Time(-1).date(&Zone::utc()), Ok(Date(-1)));
    }
}
