//! Instants of the controlled clock.

use std::fmt;

/// An instant in UTC with microsecond resolution, the resolution of `time`
/// (§6.8), counted in microseconds from the Unix epoch, leap seconds ignored.
///
/// Used for the controlled clock of an instance and for the due time of a
/// stored job run. `case.toml` writes instants as TOML offset date-times
/// (`2026-01-01T09:30:00Z`); the report writes them in the text form of
/// `time` (§24.2), `YYYY-MM-DDTHH:MM:SS.ffffffZ`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Instant {
    unix_micros: i64,
}

impl Instant {
    /// The clock's start when a case names none: 2026-01-01T00:00:00Z.
    pub const DEFAULT_CLOCK: Instant = Instant {
        unix_micros: 1_767_225_600_000_000,
    };

    /// The instant `micros` microseconds after the Unix epoch.
    #[must_use]
    pub const fn from_unix_micros(micros: i64) -> Instant {
        Instant {
            unix_micros: micros,
        }
    }

    /// Microseconds since the Unix epoch.
    #[must_use]
    pub const fn unix_micros(self) -> i64 {
        self.unix_micros
    }

    /// The instant of a civil UTC date and time, or `None` if a field is out
    /// of range (month 1–12, the day within its month, hour 0–23, minute and
    /// second 0–59, microsecond below 1,000,000).
    #[must_use]
    pub fn from_civil(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        micro: u32,
    ) -> Option<Instant> {
        let valid = (1..=12).contains(&month)
            && day >= 1
            && day <= days_in_month(year, month)
            && hour < 24
            && minute < 60
            && second < 60
            && micro < 1_000_000;
        if !valid {
            return None;
        }
        let days = days_from_civil(year, month, day);
        let seconds =
            days * 86_400 + i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second);
        Some(Instant {
            unix_micros: seconds * 1_000_000 + i64::from(micro),
        })
    }

    /// This instant moved by `micros` microseconds (negative moves back), or
    /// `None` on overflow.
    #[must_use]
    pub fn offset_by(self, micros: i64) -> Option<Instant> {
        self.unix_micros
            .checked_add(micros)
            .map(Instant::from_unix_micros)
    }
}

impl fmt::Display for Instant {
    /// The text form of `time` (§24.2): always UTC, six fractional digits.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let seconds = self.unix_micros.div_euclid(1_000_000);
        let micro = self.unix_micros.rem_euclid(1_000_000);
        let days = seconds.div_euclid(86_400);
        let rem = seconds.rem_euclid(86_400);
        let (y, m, d) = civil_from_days(days);
        write!(
            f,
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{micro:06}Z",
            rem / 3_600,
            rem % 3_600 / 60,
            rem % 60
        )
    }
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's
/// algorithm).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The inverse of [`days_from_civil`].
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_clock_is_new_year_2026() {
        assert_eq!(
            Instant::from_civil(2026, 1, 1, 0, 0, 0, 0),
            Some(Instant::DEFAULT_CLOCK)
        );
        assert_eq!(
            Instant::DEFAULT_CLOCK.to_string(),
            "2026-01-01T00:00:00.000000Z"
        );
    }

    #[test]
    fn civil_round_trip_across_eras_and_leap_days() {
        for &(y, m, d) in &[
            (1970, 1, 1),
            (1969, 12, 31),
            (2000, 2, 29),
            (2024, 2, 29),
            (1600, 3, 1),
            (2400, 12, 31),
        ] {
            let i = Instant::from_civil(y, m, d, 23, 59, 58, 999_999).unwrap();
            assert_eq!(
                i.to_string(),
                format!("{y:04}-{m:02}-{d:02}T23:59:58.999999Z")
            );
        }
        assert_eq!(
            Instant::from_civil(1970, 1, 1, 0, 0, 1, 0)
                .unwrap()
                .unix_micros(),
            1_000_000
        );
        assert_eq!(
            Instant::from_unix_micros(-1).to_string(),
            "1969-12-31T23:59:59.999999Z"
        );
    }

    #[test]
    fn invalid_civil_fields_are_refused() {
        assert_eq!(Instant::from_civil(2023, 2, 29, 0, 0, 0, 0), None);
        assert_eq!(Instant::from_civil(2026, 13, 1, 0, 0, 0, 0), None);
        assert_eq!(Instant::from_civil(2026, 1, 1, 24, 0, 0, 0), None);
        assert_eq!(Instant::from_civil(2026, 1, 1, 0, 0, 60, 0), None);
        assert_eq!(Instant::from_civil(2026, 1, 1, 0, 0, 0, 1_000_000), None);
    }
}
