//! The proleptic Gregorian calendar as arithmetic on day numbers.
//!
//! Day numbers count from 1970-01-01 (day 0), the epoch of both `time`
//! and `date` (§6.8(1), §6.8(2)). The conversions are the closed forms of
//! H. Hinnant's "chrono-Compatible Low-Level Date Algorithms": a 400-year
//! era of 146,097 days with the year starting in March, so that the leap
//! day is the last day of its year. They are exact for every `i64` day
//! number whose year fits an `i64`, so a word beyond the years of §6.8
//! converts without a panic (and the caller then rejects it); no table,
//! no loop, no allocation.

use super::Weekday;

/// Microseconds in a millisecond.
pub(crate) const MICROS_PER_MILLI: i64 = 1_000;
/// Microseconds in a second.
pub(crate) const MICROS_PER_SECOND: i64 = 1_000_000;
/// Microseconds in a minute.
pub(crate) const MICROS_PER_MINUTE: i64 = 60 * MICROS_PER_SECOND;
/// Microseconds in an hour.
pub(crate) const MICROS_PER_HOUR: i64 = 60 * MICROS_PER_MINUTE;
/// Microseconds in a day of 86,400 seconds (no leap seconds, §6.8(1)).
pub(crate) const MICROS_PER_DAY: i64 = 24 * MICROS_PER_HOUR;

/// The first year of the range of §6.8.
pub(crate) const MIN_YEAR: i64 = 1;
/// The last year of the range of §6.8.
pub(crate) const MAX_YEAR: i64 = 9999;

/// Days from 1970-01-01 to 0000-03-01 in the proleptic calendar.
const EPOCH_SHIFT: i64 = 719_468;
/// Days in a 400-year era.
const DAYS_PER_ERA: i64 = 146_097;

/// Whether `year` is a leap year of the Gregorian calendar.
#[inline]
pub(crate) const fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The number of days of `month` (1 to 12) in `year`.
#[inline]
pub(crate) const fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}

/// The day number of `year-month-day`. `month` must be 1 to 12 and `day`
/// 1 to 31; the day need not exist in that month (the caller checks),
/// and `year` may be any value whose day number fits an `i64`.
#[inline]
pub(crate) const fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400; // [0, 399]
    let mp = (month as i64 + 9) % 12; // March = 0
    let doy = (153 * mp + 2) / 5 + day as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * DAYS_PER_ERA + doe - EPOCH_SHIFT
}

/// The year, month (1 to 12) and day (1 to 31) of a day number.
#[inline]
pub(crate) const fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + EPOCH_SHIFT;
    let era = z.div_euclid(DAYS_PER_ERA);
    let doe = z - era * DAYS_PER_ERA; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8; // [1, 12]
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month, day)
}

/// The weekday of a day number. 1970-01-01 was a Thursday.
#[inline]
pub(crate) const fn weekday_from_days(days: i64) -> Weekday {
    Weekday::ALL[(days + 3).rem_euclid(7) as usize]
}

/// A time of day, from microseconds since midnight (0 to one day less a
/// microsecond).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct TimeOfDay {
    pub(crate) hour: u8,
    pub(crate) minute: u8,
    pub(crate) second: u8,
    pub(crate) micro: u32,
}

impl TimeOfDay {
    /// Splits microseconds since midnight. `micros` must be in
    /// `0..MICROS_PER_DAY`.
    #[inline]
    pub(crate) const fn from_micros(micros: i64) -> TimeOfDay {
        TimeOfDay {
            hour: (micros / MICROS_PER_HOUR) as u8,
            minute: (micros / MICROS_PER_MINUTE % 60) as u8,
            second: (micros / MICROS_PER_SECOND % 60) as u8,
            micro: (micros % MICROS_PER_SECOND) as u32,
        }
    }
}

/// Splits microseconds since the epoch into a day number and the
/// microseconds since that day's midnight.
#[inline]
pub(crate) const fn split_micros(micros: i64) -> (i64, i64) {
    (
        micros.div_euclid(MICROS_PER_DAY),
        micros.rem_euclid(MICROS_PER_DAY),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_and_known_days() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(1, 1, 1), -719_162);
        assert_eq!(days_from_civil(9999, 12, 31), 2_932_896);
        assert_eq!(civil_from_days(-719_162), (1, 1, 1));
        assert_eq!(civil_from_days(2_932_896), (9999, 12, 31));
        // Just outside the range, both ways: the conversions still hold.
        assert_eq!(civil_from_days(-719_163), (0, 12, 31));
        assert_eq!(civil_from_days(2_932_897), (10000, 1, 1));
    }

    #[test]
    fn leap_years() {
        assert!(is_leap(2000));
        assert!(!is_leap(1900));
        assert!(is_leap(2024));
        assert!(!is_leap(2023));
        assert!(is_leap(0));
        assert!(is_leap(-4));
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2023, 4), 30);
        assert_eq!(days_in_month(2023, 12), 31);
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn every_day_of_the_range_converts_both_ways() {
        // Walk the whole range of §6.8(2) by incrementing the civil date
        // by hand, which is an independent statement of the calendar.
        let (mut y, mut m, mut d) = (1i64, 1u8, 1u8);
        for days in -719_162..=2_932_896 {
            assert_eq!(days_from_civil(y, m, d), days);
            assert_eq!(civil_from_days(days), (y, m, d));
            if d < days_in_month(y, m) {
                d += 1;
            } else if m < 12 {
                m += 1;
                d = 1;
            } else {
                y += 1;
                m = 1;
                d = 1;
            }
        }
        assert_eq!((y, m, d), (10000, 1, 1));
    }

    #[test]
    fn weekdays() {
        assert_eq!(weekday_from_days(0), Weekday::Thursday);
        assert_eq!(weekday_from_days(-1), Weekday::Wednesday);
        assert_eq!(weekday_from_days(4), Weekday::Monday);
        // 2024-01-01 was a Monday; 0001-01-01 was a Monday (proleptic).
        assert_eq!(weekday_from_days(19_723), Weekday::Monday);
        assert_eq!(weekday_from_days(-719_162), Weekday::Monday);
        // 9999-12-31 is a Friday.
        assert_eq!(weekday_from_days(2_932_896), Weekday::Friday);
    }

    #[test]
    fn extreme_day_numbers_do_not_panic() {
        for days in [i64::from(i32::MIN), i64::from(i32::MAX), -1 << 40, 1 << 40] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn time_of_day_split() {
        assert_eq!(split_micros(-1), (-1, MICROS_PER_DAY - 1));
        assert_eq!(split_micros(MICROS_PER_DAY), (1, 0));
        let t = TimeOfDay::from_micros(MICROS_PER_DAY - 1);
        assert_eq!(
            t,
            TimeOfDay {
                hour: 23,
                minute: 59,
                second: 59,
                micro: 999_999
            }
        );
    }
}
