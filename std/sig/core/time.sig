prelude time

# Moments, days and lengths of time (§26.5); `sleep` stands in `turns.sig`.
# T-SL-04 binds them over the runtime's functions.
#
# The functions that take a zone throw Invalid if its name is unknown (§26.5,
# before its table). In a literal an unknown name is a compile error (SFI-79).
# Names are compared exactly (SFI-99).

/// The current moment.
fn now() -> time
    effects time
    errors none
    native std_time_now

# SF-12: a day outside the range of `date`; the fault `overflow` for now
# (SFI-101).
/// The current day in a zone.
fn today(zone: str = "UTC") -> date
    effects time
    errors Invalid
    native std_time_today

# SFI-84: the name is also the word of a type. SF-12: as for `today` (SFI-101).
/// The day that a calendar in the zone shows at this moment.
fn date(t: time, zone: str = "UTC") -> date
    effects none
    errors Invalid
    native std_time_date

/// The moment taken apart, as clocks and calendars in the zone show it.
fn civil(t: time, zone: str = "UTC") -> Civil
    effects none
    errors Invalid
    native std_time_civil

# SF-12: an hour, minute or second that no clock shows; the fault `conversion`
# for now (SFI-100). SFI-101: a moment outside the range of `time` is the fault
# `overflow`.
/// The moment at which clocks in the zone show this time on this day. A time
/// that they skip gives the end of the gap, and one they show twice gives the
/// first.
fn at(d: date, hour: int = 0, minute: int = 0, second: int = 0, zone: str = "UTC") -> time
    effects none
    errors Invalid
    native std_time_at

/// The day with these numbers. A day the calendar does not have, such as
/// 30 February, is the fault `conversion`.
fn make_date(year: int, month: int, day: int) -> date
    effects none
    errors none
    native std_time_make_date

# SFI-102: read without a call, as §26.5 writes it; so too `month` and `day`.
/// The year, from 1 to 9999.
fn year(d: date) -> int
    effects none
    errors none
    marks member
    native std_time_year

/// The month, from 1 to 12.
fn month(d: date) -> int
    effects none
    errors none
    marks member
    native std_time_month

/// The day of the month, from 1.
fn day(d: date) -> int
    effects none
    errors none
    marks member
    native std_time_day

/// The day of the week.
fn weekday(d: date) -> Weekday
    effects none
    errors none
    native std_time_weekday

/// The day `n` days later, or earlier for a negative `n`. One outside the
/// range of `date` is the fault `overflow` (§6.8).
fn add_days(d: date, n: int) -> date
    effects none
    errors none
    native std_time_add_days

/// The same day of the month `n` months later, or the last one of a month that
/// is too short. Outside the range of `date` it is the fault `overflow`
/// (§6.8).
fn add_months(d: date, n: int) -> date
    effects none
    errors none
    native std_time_add_months

/// How many days `b` lies after `a`; negative if it lies before.
fn days_until(a: date, b: date) -> int
    effects none
    errors none
    native std_time_days_until

/// The whole length in seconds, with its fraction.
fn seconds(x: duration) -> decimal
    effects none
    errors none
    native std_time_seconds

/// The whole length in minutes, with its fraction.
fn minutes(x: duration) -> decimal
    effects none
    errors none
    native std_time_minutes

/// The whole length in hours, with its fraction.
fn hours(x: duration) -> decimal
    effects none
    errors none
    native std_time_hours

# SF-10, SFI-96, SFI-97: letters that are no token are copied and reported at
# run time; in a literal they are an error.
/// The moment written by a pattern, as clocks in the zone show it:
/// `"YYYY-MM-DD HH:mm"`. The names of `MMM` and `ddd` are English, and text in
/// square brackets stands for itself.
fn format(t: time, pattern: str, zone: str = "UTC") -> str
    effects none
    errors Invalid
    native std_time_format_time

# SF-10, SFI-96: the same, and for the letters of a time of day as well, which a
# date does not have.
/// The day written by a pattern, such as `"ddd DD MMM YYYY"`.
fn format(d: date, pattern: str) -> str
    effects none
    errors none
    native std_time_format_date
