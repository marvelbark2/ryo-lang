//! `date` (§6.8(2)): days numbered from 1970-01-01, 0001-01-01 through
//! 9999-12-31 of the Gregorian calendar extended backwards; how a date is
//! built, its fields and arithmetic (§26.5), the instant of a wall-clock
//! reading on a day in a zone (`d.at`), and its text form.

use std::fmt;
use std::str::FromStr;

use super::calendar::{
    MAX_YEAR, MICROS_PER_DAY, MIN_YEAR, civil_from_days, days_from_civil, days_in_month,
    weekday_from_days,
};
use super::civil::Weekday;
use super::error::{ParseError, TimeFault};
use super::instant::{read_date, time_of_day_micros};
use super::text::{AsciiBuf, Cursor};
use super::zone::Zone;
use crate::layout::{Date, Time};

/// The longest text form written, with room for the years outside the
/// range that a value outside it would show.
const TEXT_MAX: usize = 24;

impl Date {
    /// 1970-01-01.
    pub const EPOCH: Date = Date(0);

    /// The date `year-month-day` (§26.5, `make_date`), or the fault
    /// `conversion` when those numbers name no date: a month outside 1 to
    /// 12, a day its month does not have, or a year outside 0001 to 9999,
    /// the years a `date` can hold (§6.8(2)).
    pub fn from_ymd(year: i64, month: i64, day: i64) -> Result<Date, TimeFault> {
        if !(MIN_YEAR..=MAX_YEAR).contains(&year) || !(1..=12).contains(&month) {
            return Err(TimeFault::Conversion);
        }
        let month = month as u8;
        if day < 1 || day > i64::from(days_in_month(year, month)) {
            return Err(TimeFault::Conversion);
        }
        // The year, month and day are in range, so the day number is too.
        Ok(Date(days_from_civil(year, month, day as u8) as i32))
    }

    /// The year, month (1 to 12) and day (1 to 31) of this date.
    #[inline]
    pub const fn ymd(self) -> (i32, u8, u8) {
        let (y, m, d) = civil_from_days(self.0 as i64);
        // The year of an i32 day number is below six million in magnitude.
        (y as i32, m, d)
    }

    /// The year (§26.5, `d.year`).
    #[inline]
    pub const fn year(self) -> i32 {
        self.ymd().0
    }

    /// The month, 1 to 12 (§26.5, `d.month`).
    #[inline]
    pub const fn month(self) -> u8 {
        self.ymd().1
    }

    /// The day of the month, 1 to 31 (§26.5, `d.day`).
    #[inline]
    pub const fn day(self) -> u8 {
        self.ymd().2
    }

    /// The day of the week (§26.5, `d.weekday()`).
    #[inline]
    pub const fn weekday(self) -> Weekday {
        weekday_from_days(self.0 as i64)
    }

    /// The date `n` days later (earlier for a negative `n`) (§26.5,
    /// `d.add_days(n)`), or the fault `overflow` if it leaves the range of
    /// `date` (§6.8(4)).
    #[inline]
    pub const fn add_days(self, n: i64) -> Result<Date, TimeFault> {
        match (self.0 as i64).checked_add(n) {
            Some(d) if d >= Date::MIN.0 as i64 && d <= Date::MAX.0 as i64 => Ok(Date(d as i32)),
            _ => Err(TimeFault::Overflow),
        }
    }

    /// The date `n` months later (earlier for a negative `n`), on the same
    /// day of the month or, if that month is shorter, on its last day
    /// (§26.5, `d.add_months(n)`); the fault `overflow` if it leaves the
    /// range of `date` (§6.8(4)).
    pub fn add_months(self, n: i64) -> Result<Date, TimeFault> {
        let (year, month, day) = civil_from_days(i64::from(self.0));
        let total = year
            .checked_mul(12)
            .and_then(|m| m.checked_add(i64::from(month) - 1))
            .and_then(|m| m.checked_add(n))
            .ok_or(TimeFault::Overflow)?;
        let year = total.div_euclid(12);
        let month = (total.rem_euclid(12) + 1) as u8;
        if !(MIN_YEAR..=MAX_YEAR).contains(&year) {
            return Err(TimeFault::Overflow);
        }
        let day = day.min(days_in_month(year, month));
        Ok(Date(days_from_civil(year, month, day) as i32))
    }

    /// The number of days from `self` to `other`: positive when `other` is
    /// later (§26.5, `a.days_until(b)`). Never fails: two `i32` day numbers
    /// differ by less than 2³³.
    #[inline]
    pub const fn days_until(self, other: Date) -> i64 {
        other.0 as i64 - self.0 as i64
    }

    /// The instant at which the wall clock of `zone` reads
    /// `hour:minute:second` on this day (§26.5, `d.at`). When the clocks
    /// jump over that reading (a gap), the result is the instant of the
    /// jump; when they show it twice (a fold), the first of the two.
    ///
    /// Faults: `conversion` if the arguments are not a time of day (an
    /// hour outside 0 to 23, a minute or second outside 0 to 59);
    /// `overflow` if the instant is outside the range of `time` (§6.8(4)),
    /// as for 0001-01-01 at midnight in a zone east of UTC.
    pub fn at(self, hour: i64, minute: i64, second: i64, zone: &Zone) -> Result<Time, TimeFault> {
        let in_day = time_of_day_micros(hour, minute, second)?;
        if !self.in_range() {
            return Err(TimeFault::Overflow);
        }
        let (y, m, d) = civil_from_days(i64::from(self.0));
        let local = i64::from(self.0) * MICROS_PER_DAY + in_day;
        // The time of day was checked above, so the fields fit a u8.
        zone.resolve(local, (y, m, d, hour as u8, minute as u8, second as u8))
    }

    /// Writes the text form (§24.2), `YYYY-MM-DD` (`2024-02-29`).
    ///
    /// No allocation.
    pub fn write_text<W: fmt::Write + ?Sized>(self, out: &mut W) -> fmt::Result {
        let (year, month, day) = civil_from_days(i64::from(self.0));
        let mut buf = AsciiBuf::<TEXT_MAX>::new();
        buf.push_year(year);
        buf.push(b'-');
        buf.push_padded(u64::from(month), 2);
        buf.push(b'-');
        buf.push_padded(u64::from(day), 2);
        buf.write_to(out)
    }

    /// Reads the text form (§24.2), `YYYY-MM-DD`: exactly four digits of year (0001
    /// to 9999), two of month and two of day, a day that exists, and
    /// nothing else.
    ///
    /// Every text written by [`Date::write_text`] for a value in range is
    /// read back as that value. One pass, no allocation.
    pub fn parse_text(text: &str) -> Result<Date, ParseError> {
        let mut c = Cursor::new(text);
        let days = read_date(&mut c, MIN_YEAR)?;
        c.finish()?;
        Ok(Date(days as i32))
    }
}

impl fmt::Display for Date {
    /// The text form ([`Date::write_text`]).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_text(f)
    }
}

impl FromStr for Date {
    type Err = ParseError;

    /// The text form ([`Date::parse_text`]).
    fn from_str(s: &str) -> Result<Date, ParseError> {
        Date::parse_text(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::ParseErrorKind;

    fn ymd(y: i64, m: i64, d: i64) -> Date {
        Date::from_ymd(y, m, d).unwrap()
    }

    #[test]
    fn construction() {
        assert_eq!(ymd(1970, 1, 1), Date::EPOCH);
        assert_eq!(ymd(1, 1, 1), Date::MIN);
        assert_eq!(ymd(9999, 12, 31), Date::MAX);
        assert_eq!(ymd(2024, 2, 29).ymd(), (2024, 2, 29));
        for (y, m, d) in [
            (2023, 2, 29),
            (1900, 2, 29),
            (2024, 4, 31),
            (2024, 0, 1),
            (2024, 13, 1),
            (2024, 1, 0),
            (2024, 1, 32),
            (0, 1, 1),
            (10000, 1, 1),
            (-1, 1, 1),
            (i64::MAX, 1, 1),
            (2024, i64::MIN, 1),
            (2024, 1, i64::MAX),
        ] {
            assert_eq!(
                Date::from_ymd(y, m, d),
                Err(TimeFault::Conversion),
                "{y}-{m}-{d}"
            );
        }
        assert_eq!(ymd(2000, 2, 29).day(), 29);
    }

    #[test]
    fn fields() {
        let d = ymd(2024, 7, 14);
        assert_eq!((d.year(), d.month(), d.day()), (2024, 7, 14));
        assert_eq!(d.weekday(), Weekday::Sunday);
        assert_eq!(Date::MIN.weekday(), Weekday::Monday);
    }

    #[test]
    fn adding_days() {
        assert_eq!(ymd(2024, 2, 28).add_days(1), Ok(ymd(2024, 2, 29)));
        assert_eq!(ymd(2024, 2, 28).add_days(2), Ok(ymd(2024, 3, 1)));
        assert_eq!(ymd(2024, 1, 1).add_days(-1), Ok(ymd(2023, 12, 31)));
        assert_eq!(Date::MAX.add_days(1), Err(TimeFault::Overflow));
        assert_eq!(Date::MIN.add_days(-1), Err(TimeFault::Overflow));
        assert_eq!(Date::MIN.add_days(i64::MAX), Err(TimeFault::Overflow));
        assert_eq!(Date::MAX.add_days(i64::MIN), Err(TimeFault::Overflow));
        assert_eq!(
            Date::MIN.add_days(Date::MIN.days_until(Date::MAX)),
            Ok(Date::MAX)
        );
    }

    #[test]
    fn adding_months_clamps_to_the_last_day() {
        assert_eq!(ymd(2024, 1, 31).add_months(1), Ok(ymd(2024, 2, 29)));
        assert_eq!(ymd(2023, 1, 31).add_months(1), Ok(ymd(2023, 2, 28)));
        assert_eq!(ymd(2024, 3, 31).add_months(-1), Ok(ymd(2024, 2, 29)));
        assert_eq!(ymd(2024, 5, 31).add_months(1), Ok(ymd(2024, 6, 30)));
        assert_eq!(ymd(2024, 2, 29).add_months(12), Ok(ymd(2025, 2, 28)));
        assert_eq!(ymd(2024, 2, 29).add_months(48), Ok(ymd(2028, 2, 29)));
        assert_eq!(ymd(2024, 1, 15).add_months(-13), Ok(ymd(2022, 12, 15)));
        assert_eq!(ymd(2024, 1, 15).add_months(0), Ok(ymd(2024, 1, 15)));
        assert_eq!(ymd(9999, 12, 1).add_months(1), Err(TimeFault::Overflow));
        assert_eq!(ymd(1, 1, 31).add_months(-1), Err(TimeFault::Overflow));
        assert_eq!(
            ymd(1, 1, 1).add_months(9998 * 12 + 11),
            Ok(ymd(9999, 12, 1))
        );
        assert_eq!(Date::EPOCH.add_months(i64::MAX), Err(TimeFault::Overflow));
        assert_eq!(Date::EPOCH.add_months(i64::MIN), Err(TimeFault::Overflow));
    }

    #[test]
    fn days_until() {
        assert_eq!(ymd(2024, 1, 1).days_until(ymd(2024, 12, 31)), 365);
        assert_eq!(ymd(2024, 12, 31).days_until(ymd(2024, 1, 1)), -365);
        assert_eq!(Date::MIN.days_until(Date::MAX), 3_652_058);
        assert_eq!(Date(i32::MIN).days_until(Date(i32::MAX)), (1i64 << 32) - 1);
    }

    #[test]
    fn at_in_utc() {
        assert_eq!(Date::EPOCH.at(0, 0, 0, &Zone::utc()), Ok(Time::EPOCH));
        assert_eq!(
            Date::MAX.at(23, 59, 59, &Zone::utc()),
            Ok(Time(Time::MAX.0 - 999_999))
        );
        assert_eq!(Date::MIN.at(0, 0, 0, &Zone::utc()), Ok(Time::MIN));
        for (h, m, s) in [(24, 0, 0), (-1, 0, 0), (0, 60, 0), (0, 0, 60), (0, 0, -1)] {
            assert_eq!(
                Date::EPOCH.at(h, m, s, &Zone::utc()),
                Err(TimeFault::Conversion),
                "{h}:{m}:{s}"
            );
        }
        assert_eq!(
            Date(i32::MAX).at(0, 0, 0, &Zone::utc()),
            Err(TimeFault::Overflow)
        );
    }

    #[test]
    fn text_form() {
        assert_eq!(Date::EPOCH.to_string(), "1970-01-01");
        assert_eq!(Date::MIN.to_string(), "0001-01-01");
        assert_eq!(Date::MAX.to_string(), "9999-12-31");
        assert_eq!(Date(-719_163).to_string(), "0000-12-31");
        assert_eq!(Date(2_932_897).to_string(), "10000-01-01");
        assert_eq!("2024-02-29".parse::<Date>(), Ok(ymd(2024, 2, 29)));
        let kind = |s: &str| Date::parse_text(s).unwrap_err().kind;
        assert_eq!(kind("2023-02-29"), ParseErrorKind::NoSuchDay);
        assert_eq!(kind("0000-01-01"), ParseErrorKind::OutOfRange);
        assert_eq!(kind("2024-00-01"), ParseErrorKind::FieldRange);
        assert_eq!(kind("2024-01-00"), ParseErrorKind::FieldRange);
        assert_eq!(kind("2024-01-01T00:00:00Z"), ParseErrorKind::Trailing);
        assert_eq!(kind("24-01-01"), ParseErrorKind::Expected("a digit"));
        assert_eq!(kind("2024/01/01"), ParseErrorKind::Expected("`-`"));
        assert_eq!(kind(""), ParseErrorKind::UnexpectedEnd);
    }
}
