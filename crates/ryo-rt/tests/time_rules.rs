//! `time`, `date` and `duration` through the public interface of
//! `ryo_rt::time`, rule by rule: §6.8(1) to (4), the `duration` rows of
//! §6.10, the functions of §26.5, and the clock of a test (§29.6(3), row
//! "Time"). Expectations are computed by hand from the calendar.

#![forbid(unsafe_code)]

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use ryo_rt::abi::FaultKind;
use ryo_rt::layout::{Decimal, Scalar, ScalarKind};
use ryo_rt::time::{
    Clock, Date, Duration, Formatted, PatternErrorKind, PatternSubject, TestClock, Time, TimeFault,
    Weekday, Zone, check_pattern,
};

const SECOND: i64 = 1_000_000;
const DAY: i64 = 86_400 * SECOND;

fn date(y: i64, m: i64, d: i64) -> Date {
    Date::from_ymd(y, m, d).unwrap()
}

fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Time {
    Time::from_utc(y, mo, d, h, mi, s, 0).unwrap()
}

// ── §6.8(1): an instant in microseconds, without leap seconds ──────────────

#[test]
fn an_instant_counts_microseconds_from_the_epoch() {
    assert_eq!(utc(1970, 1, 1, 0, 0, 0), Time(0));
    assert_eq!(utc(1970, 1, 1, 0, 0, 1), Time(SECOND));
    assert_eq!(Time::from_utc(1970, 1, 1, 0, 0, 0, 1), Ok(Time(1)));
    assert_eq!(utc(1969, 12, 31, 23, 59, 59), Time(-SECOND));
    // 2000-03-01 is day 11,017.
    assert_eq!(utc(2000, 3, 1, 0, 0, 0), Time(11_017 * DAY));
}

#[test]
fn no_leap_second_is_counted() {
    // A leap second was inserted at the end of 2016; it does not exist
    // here: the second after 23:59:59 is midnight.
    let before = utc(2016, 12, 31, 23, 59, 59);
    assert_eq!(
        before.checked_add(Duration::SECOND),
        Ok(utc(2017, 1, 1, 0, 0, 0))
    );
    assert_eq!(
        Time::from_utc(2016, 12, 31, 23, 59, 60, 0),
        Err(TimeFault::Conversion)
    );
    // Every day is 86,400 seconds.
    assert_eq!(
        utc(2017, 1, 1, 0, 0, 0).duration_since(utc(2016, 12, 31, 0, 0, 0)),
        Ok(Duration::DAY)
    );
}

#[test]
fn the_ends_of_the_range_of_time() {
    assert_eq!(Time::MIN, utc(1, 1, 1, 0, 0, 0));
    assert_eq!(
        Time::MAX,
        Time::from_utc(9999, 12, 31, 23, 59, 59, 999_999).unwrap()
    );
    assert!(Time::MIN.in_range() && Time::MAX.in_range());
    assert!(!Time(Time::MIN.0 - 1).in_range() && !Time(Time::MAX.0 + 1).in_range());
}

#[test]
fn a_time_has_no_zone() {
    // The same instant taken apart in two zones: one value, two readings.
    let t = utc(2024, 6, 1, 12, 0, 0);
    let tokyo = Zone::lookup("Asia/Tokyo").unwrap();
    assert_eq!(t.civil(&Zone::utc()).hour, 12);
    assert_eq!(t.civil(&tokyo).hour, 21);
    assert_eq!(Zone::default(), Zone::utc(), "UTC is the default zone");
    // A `time` is one word: the count itself.
    let mut w = [ryo_rt::layout::Word::ZERO; 1];
    Scalar::Time(t).write_words(&mut w);
    assert_eq!(
        Scalar::read_words(ScalarKind::Time, &w),
        Some(Scalar::Time(t))
    );
    assert_eq!(w[0].as_i64(), t.0);
}

// ── §6.8(2): proleptic Gregorian days ──────────────────────────────────────

#[test]
fn the_calendar_is_proleptic_gregorian() {
    // No Julian days: 4 October 1582 is followed by 5 October.
    assert_eq!(date(1582, 10, 4).add_days(1), Ok(date(1582, 10, 5)));
    // Gregorian leap years before 1582 too: 1500 is not one, 1600 is.
    assert!(Date::from_ymd(1500, 2, 29).is_err());
    assert!(Date::from_ymd(1600, 2, 29).is_ok());
    assert!(Date::from_ymd(4, 2, 29).is_ok());
    assert!(Date::from_ymd(100, 2, 29).is_err());
    assert_eq!(Date::MIN, date(1, 1, 1));
    assert_eq!(Date::MAX, date(9999, 12, 31));
    assert_eq!(Date::MIN.weekday(), Weekday::Monday);
    assert_eq!(Date::MAX.weekday(), Weekday::Friday);
    assert_eq!(Date::MIN.days_until(Date::MAX), 3_652_058);
}

// ── §6.8(3): signed microseconds in 64 bits ────────────────────────────────

#[test]
fn a_duration_is_any_signed_count() {
    for d in [Duration::MIN, Duration(-1), Duration::ZERO, Duration::MAX] {
        assert_eq!(d.to_string().parse::<Duration>(), Ok(d));
    }
    assert_eq!(Duration::MILLISECOND.0, 1_000);
    assert_eq!(Duration::MINUTE.0, 60 * SECOND);
    assert_eq!(Duration::HOUR.0, 3_600 * SECOND);
    assert_eq!(Duration::DAY.0, 86_400 * SECOND);
}

// ── §6.8(4): leaving a range is the fault `overflow` ───────────────────────

#[test]
fn leaving_a_range_is_overflow() {
    let faults = [
        Time::MAX.checked_add(Duration::MICROSECOND),
        Time::MIN.checked_sub(Duration::MICROSECOND),
        Time::EPOCH.checked_add(Duration::MAX),
    ];
    for f in faults {
        assert_eq!(f, Err(TimeFault::Overflow));
    }
    assert_eq!(Date::MAX.add_days(1), Err(TimeFault::Overflow));
    assert_eq!(Date::MIN.add_days(-1), Err(TimeFault::Overflow));
    assert_eq!(Date::MAX.add_months(1), Err(TimeFault::Overflow));
    assert_eq!(Date::MIN.add_months(-1), Err(TimeFault::Overflow));
    assert_eq!(
        Duration::MAX.checked_add(Duration::MICROSECOND),
        Err(TimeFault::Overflow)
    );
    assert_eq!(
        Duration::MIN.checked_sub(Duration::MICROSECOND),
        Err(TimeFault::Overflow)
    );
    assert_eq!(Duration::MIN.checked_neg(), Err(TimeFault::Overflow));
    assert_eq!(Duration::DAY.checked_mul(1 << 40), Err(TimeFault::Overflow));
    assert_eq!(TimeFault::Overflow.into_fault().kind, FaultKind::Overflow);
    // Up to the edge is fine.
    assert_eq!(
        Time::MAX.checked_sub(Duration::MICROSECOND).map(|t| t.0),
        Ok(Time::MAX.0 - 1)
    );
    assert_eq!(Date::MAX.add_days(-1), Ok(date(9999, 12, 30)));
}

// ── §6.10: a duration divided ──────────────────────────────────────────────

#[test]
fn a_duration_divided_by_an_int() {
    let part = |micros: i64, n: i64| Duration(micros).checked_div(n);
    const HOUR: i64 = 3_600 * SECOND;
    // Exact.
    assert_eq!(part(HOUR, 4), Ok(Duration(900 * SECOND)));
    assert_eq!(part(-HOUR, 4), Ok(Duration(-900 * SECOND)));
    assert_eq!(part(HOUR, 1), Ok(Duration::HOUR));
    // Toward zero, whatever the signs.
    assert_eq!(part(SECOND, 3), Ok(Duration(333_333)));
    assert_eq!(part(7, 2), Ok(Duration(3)));
    assert_eq!(part(-7, 2), Ok(Duration(-3)));
    assert_eq!(part(7, -2), Ok(Duration(-3)));
    assert_eq!(part(-7, -2), Ok(Duration(3)));
    assert_eq!(part(1, 2), Ok(Duration::ZERO));
    assert_eq!(part(-1, 2), Ok(Duration::ZERO));
    // The one quotient that does not fit, and the zero divisor.
    assert_eq!(Duration::MIN.checked_div(-1), Err(TimeFault::Overflow));
    assert_eq!(Duration::MIN.checked_div(1), Ok(Duration::MIN));
    assert_eq!(part(HOUR, 0), Err(TimeFault::DivisionByZero));
    assert_eq!(part(0, 0), Err(TimeFault::DivisionByZero));
    assert_eq!(
        TimeFault::DivisionByZero.into_fault().kind,
        FaultKind::DivisionByZero
    );
}

#[test]
fn a_duration_divided_by_a_duration() {
    let ratio = |a: i64, b: i64| Duration(a).checked_ratio(Duration(b));
    let one = Decimal::ONE.0;
    // 3h / 2h, 1d / 1s, 1ms / 1s, -45m / 1h.
    assert_eq!(ratio(10_800, 7_200), Ok(Decimal(one * 3 / 2)));
    assert_eq!(ratio(DAY, SECOND), Ok(Decimal(86_400 * one)));
    assert_eq!(ratio(1_000, SECOND), Ok(Decimal(one / 1_000)));
    assert_eq!(ratio(-2_700, 3_600), Ok(Decimal(-one * 3 / 4)));
    assert_eq!(ratio(0, SECOND), Ok(Decimal(0)));
    // Thirds have no exact decimal: 18 places, to the nearest.
    assert_eq!(ratio(1, 3), Ok(Decimal(333_333_333_333_333_333)));
    assert_eq!(ratio(2, 3), Ok(Decimal(666_666_666_666_666_667)));
    // Exactly between two decimals, the even one (§6.5(3)): 2 / 2²⁰ is
    // 0.0000019073486328125 and 6 / 2²⁰ is 0.0000057220458984375.
    assert_eq!(ratio(2, 1 << 20), Ok(Decimal(1_907_348_632_812)));
    assert_eq!(ratio(6, 1 << 20), Ok(Decimal(5_722_045_898_438)));
    assert_eq!(ratio(SECOND, 0), Err(TimeFault::DivisionByZero));
    assert_eq!(ratio(0, 0), Err(TimeFault::DivisionByZero));
}

fn any_micros() -> impl Strategy<Value = i64> {
    prop_oneof![
        any::<i64>(),
        -1_000i64..=1_000,
        // Powers of two, whose ratios are often ties.
        (0u32..63).prop_map(|n| 1 << n),
        Just(i64::MIN),
        Just(i64::MAX),
    ]
}

/// The settings of the property tests: at least `floor` cases of each.
///
/// Under Miri, which is slow, a few cases, the same ones each time, and no
/// file of past failures: to find that file `proptest` asks for the current
/// directory, which Miri's isolation refuses.
fn config(floor: u32) -> ProptestConfig {
    let default = ProptestConfig::default();
    if cfg!(miri) {
        ProptestConfig {
            cases: 8,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0),
            ..default
        }
    } else {
        ProptestConfig {
            cases: default.cases.max(floor),
            ..default
        }
    }
}

proptest! {
    #![proptest_config(config(4_096))]

    /// The quotient by an int is the one whose remainder is smaller than
    /// the divisor and has the sign of the dividend.
    #[test]
    fn division_by_an_int_truncates(a in any_micros(), n in any_micros()) {
        let expected = if n == 0 {
            Err(TimeFault::DivisionByZero)
        } else if (a, n) == (i64::MIN, -1) {
            Err(TimeFault::Overflow)
        } else {
            let q = Duration(a).checked_div(n).unwrap().0;
            let (a, n, q) = (i128::from(a), i128::from(n), i128::from(q));
            let rest = a - q * n;
            prop_assert!(rest.abs() < n.abs(), "{} / {} = {}", a, n, q);
            prop_assert!(rest == 0 || (rest < 0) == (a < 0), "{} / {} = {}", a, n, q);
            return Ok(());
        };
        prop_assert_eq!(Duration(a).checked_div(n), expected);
    }

    /// The ratio is within half a unit of the 18th place of the exact one,
    /// and even where it is exactly half a unit away.
    #[test]
    fn a_ratio_is_the_nearest_decimal(a in any_micros(), b in any_micros()) {
        let ratio = Duration(a).checked_ratio(Duration(b));
        if b == 0 {
            prop_assert_eq!(ratio, Err(TimeFault::DivisionByZero));
            return Ok(());
        }
        let units = ratio.unwrap().0;
        let twice_off = 2 * (i128::from(a) * Decimal::ONE.0 - units * i128::from(b)).abs();
        let divisor = i128::from(b).abs();
        prop_assert!(
            twice_off < divisor || (twice_off == divisor && units % 2 == 0),
            "{} / {} = {}", a, b, units
        );
    }
}

// ── §26.5 ──────────────────────────────────────────────────────────────────

#[test]
fn make_date_faults_conversion_when_there_is_no_such_day() {
    assert_eq!(
        Date::from_ymd(2024, 2, 29).map(|d| d.ymd()),
        Ok((2024, 2, 29))
    );
    for (y, m, d) in [
        (2023, 2, 29),
        (2024, 4, 31),
        (2024, 13, 1),
        (2024, 0, 1),
        (2024, 1, 0),
    ] {
        assert_eq!(
            Date::from_ymd(y, m, d),
            Err(TimeFault::Conversion),
            "{y}-{m}-{d}"
        );
    }
    assert_eq!(
        TimeFault::Conversion.into_fault().kind,
        FaultKind::Conversion
    );
}

#[test]
fn fields_and_weekday_of_a_date() {
    let d = date(1969, 7, 20);
    assert_eq!((d.year(), d.month(), d.day()), (1969, 7, 20));
    assert_eq!(d.weekday(), Weekday::Sunday);
    let names: Vec<&str> = Weekday::ALL.iter().map(|w| w.name()).collect();
    assert_eq!(
        names,
        [
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday"
        ]
    );
    // A week of days, from a Monday.
    let monday = date(2024, 1, 1);
    for (i, w) in Weekday::ALL.iter().enumerate() {
        assert_eq!(monday.add_days(i as i64).unwrap().weekday(), *w);
    }
}

#[test]
fn adding_days_and_months_and_counting_days() {
    assert_eq!(date(2024, 12, 31).add_days(1), Ok(date(2025, 1, 1)));
    assert_eq!(date(2024, 3, 1).add_days(-1), Ok(date(2024, 2, 29)));
    assert_eq!(date(2024, 1, 31).add_months(1), Ok(date(2024, 2, 29)));
    assert_eq!(date(2024, 8, 31).add_months(1), Ok(date(2024, 9, 30)));
    assert_eq!(date(2024, 8, 31).add_months(-6), Ok(date(2024, 2, 29)));
    assert_eq!(date(2024, 2, 29).add_months(-12), Ok(date(2023, 2, 28)));
    assert_eq!(date(2024, 3, 15).add_months(10), Ok(date(2025, 1, 15)));
    assert_eq!(date(2024, 1, 1).days_until(date(2025, 1, 1)), 366);
    assert_eq!(date(2025, 1, 1).days_until(date(2024, 1, 1)), -366);
    assert_eq!(date(2024, 1, 1).days_until(date(2024, 1, 1)), 0);
}

#[test]
fn durations_as_decimal_numbers_of_a_unit() {
    let ninety_minutes = Duration(90 * 60 * SECOND);
    assert_eq!(ninety_minutes.as_seconds(), Decimal(5_400 * Decimal::ONE.0));
    assert_eq!(ninety_minutes.as_minutes(), Decimal(90 * Decimal::ONE.0));
    assert_eq!(ninety_minutes.as_hours(), Decimal(Decimal::ONE.0 * 3 / 2));
    assert_eq!(
        Duration(-SECOND / 2).as_seconds(),
        Decimal(-Decimal::ONE.0 / 2)
    );
    // 20 minutes is a third of an hour: 0.333333333333333333 at 18 places.
    assert_eq!(
        Duration(20 * 60 * SECOND).as_hours(),
        Decimal(333_333_333_333_333_333)
    );
    // 40 minutes: 0.666666666666666667, rounded to the nearest place.
    assert_eq!(
        Duration(40 * 60 * SECOND).as_hours(),
        Decimal(666_666_666_666_666_667)
    );
}

#[test]
fn the_date_and_civil_fields_default_to_utc() {
    let t = utc(2024, 12, 31, 23, 0, 0);
    assert_eq!(t.date(&Zone::default()), Ok(date(2024, 12, 31)));
    assert_eq!(
        t.date(&Zone::lookup("Europe/Berlin").unwrap()),
        Ok(date(2025, 1, 1))
    );
    let c = t.civil(&Zone::default());
    assert_eq!(
        (c.year, c.month, c.day, c.hour, c.weekday),
        (2024, 12, 31, 23, Weekday::Tuesday)
    );
    assert_eq!(c.offset, Duration::ZERO);
}

#[test]
fn a_wall_clock_moment_of_a_day() {
    let d = date(2024, 7, 14);
    assert_eq!(d.at(0, 0, 0, &Zone::utc()), Ok(utc(2024, 7, 14, 0, 0, 0)));
    assert_eq!(
        d.at(9, 30, 15, &Zone::utc()),
        Ok(utc(2024, 7, 14, 9, 30, 15))
    );
    // In Paris, summer time is two hours ahead of UTC.
    let paris = Zone::lookup("Europe/Paris").unwrap();
    assert_eq!(d.at(9, 30, 0, &paris), Ok(utc(2024, 7, 14, 7, 30, 0)));
    assert_eq!(d.at(0, 0, 0, &paris), Ok(utc(2024, 7, 13, 22, 0, 0)));
    // Arguments that are not a time of day.
    assert_eq!(d.at(24, 0, 0, &paris), Err(TimeFault::Conversion));
    assert_eq!(d.at(12, 60, 0, &paris), Err(TimeFault::Conversion));
    assert_eq!(d.at(12, 0, 60, &paris), Err(TimeFault::Conversion));
    assert_eq!(d.at(-1, 0, 0, &paris), Err(TimeFault::Conversion));
}

#[test]
fn format_patterns() {
    let t = utc(2025, 1, 9, 18, 4, 5);
    let ny = Zone::lookup("America/New_York").unwrap();
    let utc_zone = Zone::utc();
    assert_eq!(
        text(t.format("YYYY-MM-DD HH:mm:ss", &utc_zone)),
        "2025-01-09 18:04:05"
    );
    assert_eq!(
        text(t.format("YYYY-MM-DD HH:mm:ss", &ny)),
        "2025-01-09 13:04:05"
    );
    assert_eq!(text(t.format("ddd DD MMM YYYY", &ny)), "Thu 09 Jan 2025");
    assert_eq!(text(t.format("[at] HH:mm", &ny)), "at 13:04");
    let d = date(2025, 11, 30);
    assert_eq!(text(d.format("ddd, DD MMM YYYY")), "Sun, 30 Nov 2025");
    assert_eq!(text(d.format("DD/MM/YYYY")), "30/11/2025");
    assert_eq!(text(d.format("[Week of] MMM DD")), "Week of Nov 30");
    assert_eq!(text(d.format("YYYY[年]MM[月]DD[日]")), "2025年11月30日");
    // Every month and weekday name.
    let months: Vec<String> = (1..=12)
        .map(|m| text(date(2025, m, 1).format("MMM")))
        .collect();
    assert_eq!(
        months,
        [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"
        ]
    );
    let days: Vec<String> = (0..7)
        .map(|i| text(date(2024, 1, 1).add_days(i).unwrap().format("ddd")))
        .collect();
    assert_eq!(days, ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]);
}

/// The text of a pattern in which every part means something.
fn text(f: Formatted) -> String {
    assert_eq!(f.problem, None, "{}", f.text);
    f.text
}

/// SF-10: a part of a pattern that means nothing is an error in a literal;
/// in a pattern computed at run time it is copied, and reported.
#[test]
fn format_parts_that_mean_nothing() {
    use PatternErrorKind::{TimeOfDayInDate, Unclosed, UnknownLetter};
    let t = utc(2026, 3, 4, 5, 6, 7);
    let d = date(2026, 3, 4);
    // The vectors of the conformance case `format-letters-at-run-time`.
    assert_eq!(text(t.format("YYYY-MM-DD", &Zone::utc())), "2026-03-04");
    for (pattern, expected, kind) in [
        ("YYYY-MM-DDTHH", "2026-03-04T05", UnknownLetter('T')),
        ("HHh", "05h", UnknownLetter('h')),
        ("[open DD", "[open 04", Unclosed),
    ] {
        let f = t.format(pattern, &Zone::utc());
        assert_eq!(f.text, expected);
        let problem = check_pattern(pattern, PatternSubject::Time).unwrap_err();
        assert_eq!(f.problem, Some(problem));
        // Of `[open`, the bracket is the first part that means nothing.
        assert_eq!(problem.kind, kind);
    }
    let f = d.format("YYYY-MM-DD HH:mm");
    assert_eq!(f.text, "2026-03-04 HH:mm");
    assert_eq!(
        f.problem.map(|p| (p.kind, p.offset)),
        Some((TimeOfDayInDate, 11))
    );
    assert_eq!(
        check_pattern("HH:mm", PatternSubject::Date).map_err(|e| e.kind),
        Err(TimeOfDayInDate)
    );
    // Punctuation, a closing bracket included, is copied and is no problem.
    assert_eq!(text(d.format("DD.MM.YYYY]")), "04.03.2026]");
}

proptest! {
    #![proptest_config(config(0))]

    /// Whatever the pattern, `format` gives a text, and reports exactly
    /// what the check of a literal refuses.
    #[test]
    fn format_and_the_check_agree(pattern in prop_oneof![
        "\\PC{0,30}",
        "[]YMDHmsdTq :\\[]{0,30}",
    ]) {
        let t = utc(2026, 3, 4, 5, 6, 7);
        prop_assert_eq!(
            t.format(&pattern, &Zone::utc()).problem,
            check_pattern(&pattern, PatternSubject::Time).err()
        );
        prop_assert_eq!(
            date(2026, 3, 4).format(&pattern).problem,
            check_pattern(&pattern, PatternSubject::Date).err()
        );
    }
}

// ── §29.6(3): the clock of a test ──────────────────────────────────────────

#[test]
#[cfg_attr(miri, ignore = "reads the system clock")]
fn a_test_clock_reads_real_time_until_it_is_frozen() {
    let clock = TestClock::new();
    assert!(clock.now().0 > utc(2020, 1, 1, 0, 0, 0).0);
    let t = utc(2030, 5, 17, 9, 0, 0);
    clock.freeze(t).unwrap();
    assert_eq!(clock.now(), t);
}

#[test]
fn a_test_clock_freezes_and_advances() {
    let clock = TestClock::new();
    let t = utc(2030, 5, 17, 9, 0, 0);
    clock.freeze(t).unwrap();
    assert_eq!(clock.now(), t);
    assert_eq!(clock.now(), t, "a frozen clock does not move by itself");
    clock.advance(Duration::DAY).unwrap();
    assert_eq!(clock.now(), utc(2030, 5, 18, 9, 0, 0));
    assert_eq!(clock.today(&Zone::utc()), Ok(date(2030, 5, 18)));
    assert_eq!(
        clock.today(&Zone::lookup("Pacific/Honolulu").unwrap()),
        Ok(date(2030, 5, 17))
    );
}

#[test]
#[cfg_attr(miri, ignore = "reads the system clock")]
fn advancing_an_unfrozen_test_clock_moves_it_ahead_of_real_time() {
    let clock = TestClock::new();
    let real = ryo_rt::time::SystemClock.now();
    clock.advance(Duration(30 * DAY)).unwrap();
    let moved = clock.now();
    assert!(moved.0 - real.0 >= 30 * DAY);
    assert!(moved.0 - real.0 < 30 * DAY + 60 * SECOND);
    assert!(!clock.is_frozen());
}
