//! The calendar of T-RT-06 against `jiff`'s: for generated instants and
//! days across the range of §6.8 (as far as `jiff` represents it), in every
//! zone of the bundled database, the civil fields, the weekday and the
//! arithmetic of days and months agree.
//!
//! `jiff` is an independent implementation of the calendar only. The module
//! takes its zone offsets from `jiff`, so the offsets compared here are the
//! same ones on both sides: that comparison shows that they are passed on
//! unchanged, not that they are right. The hand-computed cases of
//! `time_zones.rs` are what checks the offsets themselves.

#![forbid(unsafe_code)]

use jiff::Timestamp;
use jiff::civil::Date as JDate;
use jiff::tz::{TimeZone, TimeZoneDatabase};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use ryo_rt::time::{Date, Time, Zone, zone_names};

const SECOND: i64 = 1_000_000;

/// The instants `jiff` accepts in microseconds, within the range of `time`.
fn shared_range() -> (i64, i64) {
    (
        Time::MIN.0.max(Timestamp::MIN.as_second() * SECOND),
        Time::MAX.0.min(Timestamp::MAX.as_second() * SECOND),
    )
}

fn any_zone_name() -> impl Strategy<Value = &'static str> {
    (0..zone_names().len()).prop_map(|i| &*zone_names()[i])
}

fn check_civil(micros: i64, name: &str) -> Result<(), TestCaseError> {
    let t = Time(micros);
    let tz: TimeZone = if name == "UTC" {
        TimeZone::UTC
    } else {
        TimeZoneDatabase::bundled().get(name).unwrap()
    };
    let z = Zone::lookup(name).unwrap();
    let ours = t.civil(&z);
    let theirs = Timestamp::from_microsecond(micros).unwrap().to_zoned(tz);
    prop_assert_eq!(
        (
            i64::from(ours.year),
            i64::from(ours.month),
            i64::from(ours.day),
            i64::from(ours.hour),
            i64::from(ours.minute),
            i64::from(ours.second),
            i64::from(ours.micro),
        ),
        (
            i64::from(theirs.year()),
            i64::from(theirs.month()),
            i64::from(theirs.day()),
            i64::from(theirs.hour()),
            i64::from(theirs.minute()),
            i64::from(theirs.second()),
            i64::from(theirs.subsec_nanosecond() / 1_000),
        ),
        "{} in {}",
        t,
        name
    );
    prop_assert_eq!(
        ours.weekday.index(),
        u32::from(theirs.weekday().to_monday_zero_offset() as u8)
    );
    prop_assert_eq!(ours.offset.0, i64::from(theirs.offset().seconds()) * SECOND);
    // The date in the zone is the civil date, when it is in range.
    let expected = Date::from_ymd(
        i64::from(ours.year),
        i64::from(ours.month),
        i64::from(ours.day),
    )
    .ok();
    prop_assert_eq!(t.date(&z).ok(), expected);
    Ok(())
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
    #![proptest_config(config(2_048))]

    #[test]
    fn civil_agrees_with_jiff_in_every_zone(
        micros in { let (lo, hi) = shared_range(); lo..=hi },
        name in any_zone_name(),
    ) {
        check_civil(micros, name)?;
    }

    /// Instants of the years most programs see, where most transitions are.
    #[test]
    fn civil_agrees_with_jiff_in_recent_years(
        micros in (-2_208_988_800 * SECOND)..=(4_102_444_800 * SECOND),
        name in any_zone_name(),
    ) {
        check_civil(micros, name)?;
    }

    #[test]
    fn dates_agree_with_jiff(days in Date::MIN.0..=Date::MAX.0) {
        let d = Date(days);
        let theirs = JDate::new(1970, 1, 1)
            .unwrap()
            .checked_add(jiff::Span::new().days(i64::from(days)))
            .unwrap();
        let (y, m, dd) = d.ymd();
        prop_assert_eq!(
            (i64::from(y), i64::from(m), i64::from(dd)),
            (i64::from(theirs.year()), i64::from(theirs.month()), i64::from(theirs.day()))
        );
        prop_assert_eq!(
            d.weekday().index(),
            u32::from(theirs.weekday().to_monday_zero_offset() as u8)
        );
        prop_assert_eq!(Date::from_ymd(i64::from(y), i64::from(m), i64::from(dd)), Ok(d));
    }

    /// Months added to a day agree with jiff's month arithmetic, which
    /// also keeps the day within a shorter month.
    #[test]
    fn adding_months_agrees_with_jiff(days in Date::MIN.0..=Date::MAX.0, n in -120_000i64..=120_000) {
        let d = Date(days);
        let (y, m, dd) = d.ymd();
        let theirs = JDate::new(y as i16, m as i8, dd as i8)
            .unwrap()
            .checked_add(jiff::Span::new().months(n));
        match (d.add_months(n), theirs) {
            (Ok(ours), Ok(t)) if (1..=9999).contains(&t.year()) => {
                prop_assert_eq!(
                    ours.ymd(),
                    (i32::from(t.year()), t.month() as u8, t.day() as u8)
                );
            }
            (Err(_), Ok(t)) => prop_assert!(!(1..=9999).contains(&t.year())),
            (Err(_), Err(_)) => {}
            (ours, t) => prop_assert!(false, "{:?} vs {:?}", ours, t),
        }
    }
}
