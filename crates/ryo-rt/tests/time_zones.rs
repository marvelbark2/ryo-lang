//! Time zones (T-RT-06, §26.5): taking an instant apart in a zone, the
//! instant of a wall-clock reading on a day across transitions (in a gap,
//! the moment the clocks jumped; in a fold, the first of the two), the
//! ends of the range of §6.8, and the bundled database and its version
//! (§1.3).
//!
//! The cases with fixed expectations are computed by hand from the zones'
//! published rules, before 1970 as well as after. They are the independent
//! check of the offsets.
//!
//! The sweep over every transition of every zone takes the transitions from
//! `jiff`, which is also where the module gets its offsets. So it checks
//! what the module does with them (the calendar, and the instant chosen in
//! a gap or a fold), and cannot find an offset that is wrong in the data.

#![forbid(unsafe_code)]

use jiff::Timestamp;
use jiff::tz::{TimeZone, TimeZoneDatabase};
use ryo_rt::time::{
    Date, Duration, TZDB_VERSION, Time, TimeFault, UnknownZone, Weekday, Zone, zone_names,
};

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn zone(name: &str) -> Zone {
    Zone::lookup(name).unwrap_or_else(|_| panic!("no zone {name}"))
}

fn date(y: i64, m: i64, d: i64) -> Date {
    Date::from_ymd(y, m, d).unwrap()
}

fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> Time {
    Time::from_utc(y, mo, d, h, mi, s, 0).unwrap()
}

fn at(d: Date, h: i64, m: i64, s: i64, z: &str) -> Result<Time, TimeFault> {
    d.at(h, m, s, &zone(z))
}

fn hm(h: i64, m: i64) -> Duration {
    Duration(h * HOUR + m.signum() * m.abs() * MINUTE)
}

// ── Fixed cases ─────────────────────────────────────────────────────────────

#[test]
fn paris_spring_gap() {
    // 2024-03-31: at 01:00Z the offset goes from +01:00 to +02:00, so the
    // wall clock skips 02:00 to 02:59:59.
    let d = date(2024, 3, 31);
    let transition = utc(2024, 3, 31, 1, 0, 0);
    assert_eq!(
        at(d, 1, 59, 59, "Europe/Paris"),
        Ok(utc(2024, 3, 31, 0, 59, 59))
    );
    assert_eq!(at(d, 2, 0, 0, "Europe/Paris"), Ok(transition));
    assert_eq!(at(d, 2, 30, 0, "Europe/Paris"), Ok(transition));
    assert_eq!(at(d, 2, 59, 59, "Europe/Paris"), Ok(transition));
    assert_eq!(at(d, 3, 0, 0, "Europe/Paris"), Ok(transition));
    assert_eq!(
        at(d, 3, 0, 1, "Europe/Paris"),
        Ok(utc(2024, 3, 31, 1, 0, 1))
    );
}

#[test]
fn paris_autumn_fold() {
    // 2024-10-27: at 01:00Z the offset goes from +02:00 to +01:00, so the
    // wall clock shows 02:00 to 02:59:59 twice.
    let d = date(2024, 10, 27);
    assert_eq!(
        at(d, 1, 59, 59, "Europe/Paris"),
        Ok(utc(2024, 10, 26, 23, 59, 59))
    );
    assert_eq!(
        at(d, 2, 0, 0, "Europe/Paris"),
        Ok(utc(2024, 10, 27, 0, 0, 0))
    );
    assert_eq!(
        at(d, 2, 30, 0, "Europe/Paris"),
        Ok(utc(2024, 10, 27, 0, 30, 0))
    );
    assert_eq!(
        at(d, 2, 59, 59, "Europe/Paris"),
        Ok(utc(2024, 10, 27, 0, 59, 59))
    );
    assert_eq!(
        at(d, 3, 0, 0, "Europe/Paris"),
        Ok(utc(2024, 10, 27, 2, 0, 0))
    );
    // Both readings of 02:30 taken apart again.
    let paris = zone("Europe/Paris");
    let first = utc(2024, 10, 27, 0, 30, 0).civil(&paris);
    let second = utc(2024, 10, 27, 1, 30, 0).civil(&paris);
    assert_eq!((first.hour, first.minute, first.offset), (2, 30, hm(2, 0)));
    assert_eq!(
        (second.hour, second.minute, second.offset),
        (2, 30, hm(1, 0))
    );
}

#[test]
fn new_york_transitions() {
    // 2024-03-10: 02:00 EST becomes 03:00 EDT at 07:00Z.
    let spring = date(2024, 3, 10);
    assert_eq!(
        at(spring, 2, 30, 0, "America/New_York"),
        Ok(utc(2024, 3, 10, 7, 0, 0))
    );
    assert_eq!(
        at(spring, 1, 30, 0, "America/New_York"),
        Ok(utc(2024, 3, 10, 6, 30, 0))
    );
    assert_eq!(
        at(spring, 3, 30, 0, "America/New_York"),
        Ok(utc(2024, 3, 10, 7, 30, 0))
    );
    // 2024-11-03: 02:00 EDT becomes 01:00 EST at 06:00Z; 01:30 occurs at
    // 05:30Z (EDT) and 06:30Z (EST), and the earlier is taken.
    let autumn = date(2024, 11, 3);
    assert_eq!(
        at(autumn, 1, 30, 0, "America/New_York"),
        Ok(utc(2024, 11, 3, 5, 30, 0))
    );
    assert_eq!(
        at(autumn, 2, 30, 0, "America/New_York"),
        Ok(utc(2024, 11, 3, 7, 30, 0))
    );
}

#[test]
fn lord_howe_moves_by_half_an_hour() {
    // 2024-10-06: 02:00 at +10:30 becomes 02:30 at +11:00, at 15:30Z the
    // day before.
    let spring = date(2024, 10, 6);
    let gap_end = utc(2024, 10, 5, 15, 30, 0);
    assert_eq!(at(spring, 2, 0, 0, "Australia/Lord_Howe"), Ok(gap_end));
    assert_eq!(at(spring, 2, 15, 0, "Australia/Lord_Howe"), Ok(gap_end));
    assert_eq!(at(spring, 2, 30, 0, "Australia/Lord_Howe"), Ok(gap_end));
    // 2024-04-07: 02:00 at +11:00 becomes 01:30 at +10:30, at 15:00Z the
    // day before; 01:45 occurs twice and the earlier (at +11:00) is taken.
    let autumn = date(2024, 4, 7);
    assert_eq!(
        at(autumn, 1, 45, 0, "Australia/Lord_Howe"),
        Ok(utc(2024, 4, 6, 14, 45, 0))
    );
    assert_eq!(
        at(autumn, 2, 0, 0, "Australia/Lord_Howe"),
        Ok(utc(2024, 4, 6, 15, 30, 0))
    );
}

#[test]
fn apia_skipped_a_whole_day() {
    // Samoa crossed the date line: 2011-12-29T23:59:59-10:00 was followed by
    // 2011-12-31T00:00:00+14:00, at 2011-12-30T10:00:00Z. 30 December never
    // happened there, so every time of that day is in the gap.
    let skipped = date(2011, 12, 30);
    let after = utc(2011, 12, 30, 10, 0, 0);
    for (h, m, s) in [(0, 0, 0), (9, 15, 0), (12, 0, 0), (23, 59, 59)] {
        assert_eq!(
            at(skipped, h, m, s, "Pacific/Apia"),
            Ok(after),
            "{h}:{m}:{s}"
        );
    }
    assert_eq!(
        at(date(2011, 12, 29), 23, 59, 59, "Pacific/Apia"),
        Ok(utc(2011, 12, 30, 9, 59, 59))
    );
    assert_eq!(at(date(2011, 12, 31), 0, 0, 0, "Pacific/Apia"), Ok(after));
    let apia = zone("Pacific/Apia");
    assert_eq!(after.date(&apia), Ok(date(2011, 12, 31)));
    assert_eq!(Time(after.0 - SECOND).date(&apia), Ok(date(2011, 12, 29)));
    let c = after.civil(&apia);
    assert_eq!(
        (c.day, c.weekday, c.offset),
        (31, Weekday::Saturday, hm(14, 0))
    );
}

#[test]
fn offsets_that_are_not_whole_hours() {
    let new_year = utc(2024, 1, 1, 0, 0, 0);
    let k = new_year.civil(&zone("Asia/Kathmandu"));
    assert_eq!((k.hour, k.minute, k.offset), (5, 45, hm(5, 45)));
    let c = new_year.civil(&zone("Pacific/Chatham"));
    assert_eq!((c.hour, c.minute, c.offset), (13, 45, hm(13, 45)));
    let s = utc(2024, 1, 15, 12, 0, 0).civil(&zone("America/St_Johns"));
    assert_eq!((s.hour, s.minute), (8, 30));
    assert_eq!(s.offset, Duration(-(3 * HOUR + 30 * MINUTE)));
    let i = new_year.civil(&zone("Asia/Kolkata"));
    assert_eq!((i.hour, i.minute, i.offset), (5, 30, hm(5, 30)));
}

#[test]
fn rules_that_changed() {
    // Brazil abolished daylight saving time in 2019.
    let sp = zone("America/Sao_Paulo");
    assert_eq!(
        utc(2018, 1, 15, 12, 0, 0).civil(&sp).offset,
        Duration(-2 * HOUR)
    );
    assert_eq!(
        utc(2024, 1, 15, 12, 0, 0).civil(&sp).offset,
        Duration(-3 * HOUR)
    );
    // Irish summer time is an hour ahead of UTC, whichever of the two
    // periods the database calls standard.
    let dublin = zone("Europe/Dublin");
    assert_eq!(utc(2024, 7, 1, 12, 0, 0).civil(&dublin).hour, 13);
    assert_eq!(utc(2024, 1, 1, 12, 0, 0).civil(&dublin).hour, 12);
}

// Before 1970: local mean times with odd seconds, gaps and folds that are
// not an hour, and the two crossings of the date line of the 19th century.

#[test]
fn new_york_left_its_mean_time_in_1883() {
    // At noon by the new standard time, 17:00Z on 1883-11-18, the clocks
    // went from 12:03:58 (-4:56:02) back to 12:00:00 (-5:00).
    let d = date(1883, 11, 18);
    let jump = utc(1883, 11, 18, 17, 0, 0);
    let ny = "America/New_York";
    assert_eq!(at(d, 11, 59, 59, ny), Ok(utc(1883, 11, 18, 16, 56, 1)));
    // 12:00:00 to 12:03:57 were shown twice; the first is by mean time.
    assert_eq!(at(d, 12, 0, 0, ny), Ok(utc(1883, 11, 18, 16, 56, 2)));
    assert_eq!(at(d, 12, 3, 57, ny), Ok(utc(1883, 11, 18, 16, 59, 59)));
    assert_eq!(at(d, 12, 3, 58, ny), Ok(utc(1883, 11, 18, 17, 3, 58)));
    let before = Time(jump.0 - 1).civil(&zone(ny));
    assert_eq!(
        (before.hour, before.minute, before.second, before.micro),
        (12, 3, 57, 999_999)
    );
    assert_eq!(
        before.offset,
        Duration(-(4 * HOUR + 56 * MINUTE + 2 * SECOND))
    );
    assert_eq!(jump.civil(&zone(ny)).offset, Duration(-5 * HOUR));
}

#[test]
fn london_summer_times() {
    let london = "Europe/London";
    // The first summer time: on 1916-05-21, 02:00 became 03:00 at 02:00Z.
    let gap = date(1916, 5, 21);
    let jump = utc(1916, 5, 21, 2, 0, 0);
    assert_eq!(at(gap, 1, 59, 59, london), Ok(Time(jump.0 - SECOND)));
    assert_eq!(at(gap, 2, 0, 0, london), Ok(jump));
    assert_eq!(at(gap, 2, 59, 59, london), Ok(jump));
    assert_eq!(at(gap, 3, 0, 0, london), Ok(jump));
    // In 1941 the clocks, already an hour ahead, went two hours ahead on
    // 4 May at 01:00Z and back to one on 10 August at 01:00Z.
    let double = date(1941, 5, 4);
    assert_eq!(at(double, 2, 30, 0, london), Ok(utc(1941, 5, 4, 1, 0, 0)));
    assert_eq!(
        utc(1941, 7, 1, 12, 0, 0).civil(&zone(london)).offset,
        hm(2, 0)
    );
    let fold = date(1941, 8, 10);
    assert_eq!(at(fold, 2, 30, 0, london), Ok(utc(1941, 8, 10, 0, 30, 0)));
    assert_eq!(at(fold, 3, 0, 0, london), Ok(utc(1941, 8, 10, 2, 0, 0)));
}

#[test]
fn singapore_moved_by_twenty_minutes() {
    // 1933-01-01: 00:00 at +07:00 became 00:20 at +07:20, at 17:00Z the day
    // before. The day began at 00:20.
    let d = date(1933, 1, 1);
    let jump = utc(1932, 12, 31, 17, 0, 0);
    for (h, m, s) in [(0, 0, 0), (0, 10, 0), (0, 19, 59), (0, 20, 0)] {
        assert_eq!(at(d, h, m, s, "Asia/Singapore"), Ok(jump), "{h}:{m}:{s}");
    }
    assert_eq!(at(d, 0, 20, 1, "Asia/Singapore"), Ok(Time(jump.0 + SECOND)));
}

#[test]
fn manila_skipped_a_day_and_juneau_repeated_one() {
    // The Philippines moved to the Asian side of the date line: at local
    // midnight, 15:56:08Z, 1844-12-31 was left out, so -15:56:08 became
    // +08:03:52.
    let skipped = date(1844, 12, 31);
    let jump = utc(1844, 12, 31, 15, 56, 8);
    for (h, m, s) in [(0, 0, 0), (12, 0, 0), (23, 59, 59)] {
        assert_eq!(at(skipped, h, m, s, "Asia/Manila"), Ok(jump), "{h}:{m}:{s}");
    }
    let manila = zone("Asia/Manila");
    assert_eq!(jump.date(&manila), Ok(date(1845, 1, 1)));
    assert_eq!(Time(jump.0 - 1).date(&manila), Ok(date(1844, 12, 30)));
    // Alaska moved to the American side: at 00:31:13Z on 1867-10-19 the
    // clocks of Juneau went from 15:33:32 on the 19th (+15:02:19) back to
    // 15:33:32 on the 18th (-08:57:41), so a whole day was shown twice.
    let jump = utc(1867, 10, 19, 0, 31, 13);
    let juneau = "America/Juneau";
    assert_eq!(
        at(date(1867, 10, 18), 15, 33, 32, juneau),
        Ok(Time(jump.0 - DAY)),
        "the first showing"
    );
    assert_eq!(
        at(date(1867, 10, 19), 15, 33, 31, juneau),
        Ok(Time(jump.0 - SECOND))
    );
    assert_eq!(
        at(date(1867, 10, 19), 15, 33, 32, juneau),
        Ok(Time(jump.0 + DAY)),
        "shown once: the day after the jump"
    );
}

#[test]
fn civil_fields_and_the_date_in_a_zone() {
    // 2024-02-29T23:30:15.000250Z: still 29 February in UTC, already
    // 1 March in Tokyo (+09:00), and 29 February in Los Angeles (-08:00).
    let t = Time(utc(2024, 2, 29, 23, 30, 15).0 + 250);
    let u = t.civil(&Zone::utc());
    assert_eq!(
        (
            u.year, u.month, u.day, u.hour, u.minute, u.second, u.micro, u.weekday
        ),
        (2024, 2, 29, 23, 30, 15, 250, Weekday::Thursday)
    );
    let tokyo = zone("Asia/Tokyo");
    let k = t.civil(&tokyo);
    assert_eq!(
        (k.month, k.day, k.hour, k.weekday, k.offset),
        (3, 1, 8, Weekday::Friday, hm(9, 0))
    );
    assert_eq!(t.date(&tokyo), Ok(date(2024, 3, 1)));
    assert_eq!(t.date(&zone("America/Los_Angeles")), Ok(date(2024, 2, 29)));
    assert_eq!(t.date(&Zone::utc()), Ok(date(2024, 2, 29)));
}

#[test]
fn the_edges_of_the_range() {
    // In a zone west of UTC, the first instant of the range falls on a day
    // before the first `date`; east of UTC, the last instant falls on a day
    // after the last one.
    let ny = zone("America/New_York");
    let kiritimati = zone("Pacific/Kiritimati");
    assert_eq!(Time::MIN.date(&ny), Err(TimeFault::Overflow));
    assert_eq!(Time::MAX.date(&kiritimati), Err(TimeFault::Overflow));
    let c = Time::MAX.civil(&kiritimati);
    assert_eq!((c.year, c.month, c.day, c.hour), (10000, 1, 1, 13));
    assert_eq!(c.offset, hm(14, 0));
    let first = Time::MIN.civil(&ny);
    assert_eq!((first.year, first.month, first.day), (0, 12, 31));
    // The wall-clock moments that would fall outside the range of `time`.
    // `Etc/GMT-9` is nine hours east of UTC (the sign of the name is
    // POSIX's); Tokyo in year 1 keeps its local mean time, +09:18:59.
    assert_eq!(
        at(Date::MIN, 0, 0, 0, "Etc/GMT-9"),
        Err(TimeFault::Overflow)
    );
    assert_eq!(
        at(Date::MIN, 8, 59, 59, "Etc/GMT-9"),
        Err(TimeFault::Overflow)
    );
    assert_eq!(at(Date::MIN, 9, 0, 0, "Etc/GMT-9"), Ok(Time::MIN));
    assert_eq!(
        at(Date::MIN, 9, 18, 58, "Asia/Tokyo"),
        Err(TimeFault::Overflow)
    );
    assert_eq!(at(Date::MIN, 9, 18, 59, "Asia/Tokyo"), Ok(Time::MIN));
    assert_eq!(
        at(Date::MAX, 23, 0, 0, "America/Los_Angeles"),
        Err(TimeFault::Overflow)
    );
    assert_eq!(
        at(Date::MAX, 15, 59, 59, "America/Los_Angeles"),
        Ok(Time(Time::MAX.0 - 999_999))
    );
    // The last instants of the range, past what jiff itself represents.
    for t in [
        Time::MAX,
        Time(Time::MAX.0 - DAY),
        utc(9999, 12, 31, 0, 0, 0),
    ] {
        let la = t.civil(&zone("America/Los_Angeles"));
        assert_eq!(la.offset, Duration(-8 * HOUR));
    }
}

#[test]
fn unknown_zones() {
    for name in [
        "Europe/Pariss",
        "europe/paris",
        "EUROPE/PARIS",
        "Etc/Unknown",
        "",
        " UTC",
        "Local",
    ] {
        let refused: Result<Zone, UnknownZone> = Zone::lookup(name);
        assert!(refused.is_err(), "{name:?}: {refused:?}");
    }
    assert_eq!(
        Zone::lookup("UTC").map(|z| z.name().to_owned()),
        Ok("UTC".to_owned())
    );
    assert!(Zone::lookup("Etc/UTC").is_ok());
    assert!(
        Zone::lookup("US/Eastern").is_ok(),
        "a link the database has"
    );
}

// ── The database ────────────────────────────────────────────────────────────

#[test]
fn the_database_version_is_that_of_the_data_in_use() {
    // §1.3: the version is reported: a year and a letter.
    assert_eq!(TZDB_VERSION.len(), 5, "{TZDB_VERSION}");
    assert!(TZDB_VERSION[..4].bytes().all(|b| b.is_ascii_digit()));
    assert!(TZDB_VERSION.as_bytes()[4].is_ascii_lowercase());
    assert_eq!(Some(TZDB_VERSION), jiff_tzdb::VERSION);
    // It is the version of `jiff-tzdb`'s data, so that must be the data
    // `jiff` reads the zones from: the same names, and for each the same
    // data (`jiff` compares two zones by name and by checksum).
    let mut names: Vec<&str> = jiff_tzdb::available().collect();
    names.sort_unstable();
    assert!(names.iter().copied().eq(zone_names().iter().map(|n| &**n)));
    // A few of them under Miri, where reading a zone's data is slow.
    for name in names.into_iter().step_by(if cfg!(miri) { 100 } else { 1 }) {
        // `jiff` answers for UTC itself, without data.
        if name != "UTC" {
            let (_, data) = jiff_tzdb::get(name).unwrap();
            let in_use = TimeZoneDatabase::bundled().get(name).unwrap();
            assert_eq!(TimeZone::tzif(name, data).unwrap(), in_use, "{name}");
        }
    }
}

#[test]
fn the_database_is_the_bundled_one() {
    // Every name comes from the bundled copy, whatever the machine has.
    let bundled: Vec<String> = TimeZoneDatabase::bundled()
        .available()
        .map(|n| n.as_str().to_owned())
        .collect();
    assert_eq!(zone_names().len(), bundled.len());
    for name in [
        "UTC",
        "Europe/Paris",
        "America/New_York",
        "Pacific/Apia",
        "Asia/Kathmandu",
    ] {
        assert!(zone_names().iter().any(|n| &**n == name), "{name}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn no_zone_changes_offset_at_the_end_of_the_range() {
    // `jiff` stops at 9999-12-30T22:00:00Z and the module reads later
    // instants at that limit. That is exact if no zone moves its clocks in
    // the last days of December: checked for every zone over the last ten
    // years of the range, where only the zones' recurring rules apply.
    let from = Timestamp::from_second(utc(9990, 1, 1, 0, 0, 0).0 / SECOND).unwrap();
    for name in zone_names() {
        let tz = TimeZoneDatabase::bundled().get(name).unwrap();
        for tr in tz.following(from) {
            let t = Time(tr.timestamp().as_second() * SECOND);
            let c = t.civil(&Zone::utc());
            assert!(
                !(c.month == 12 && c.day >= 29),
                "{name} changes offset at {t}"
            );
        }
    }
}

// ── Every zone against its transitions ──────────────────────────────────────

fn local_parts(local: i64) -> (Date, i64, i64, i64) {
    let days = local.div_euclid(DAY);
    let in_day = local.rem_euclid(DAY);
    (
        Date(i32::try_from(days).unwrap()),
        in_day / HOUR,
        in_day / MINUTE % 60,
        in_day / SECOND % 60,
    )
}

fn at_local(z: &Zone, local: i64) -> Result<Time, TimeFault> {
    let (d, h, m, s) = local_parts(local);
    d.at(h, m, s, z)
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn every_transition_of_every_zone_to_2100() {
    let end = utc(2100, 1, 1, 0, 0, 0);
    let (mut gaps, mut folds, mut before_1970, mut left_out) = (0u32, 0u32, 0u32, 0u32);
    for name in zone_names() {
        let z = zone(name);
        let tz = TimeZoneDatabase::bundled().get(name).unwrap();
        let transitions: Vec<(i64, i64)> = tz
            .following(Timestamp::MIN)
            .map(|tr| {
                (
                    tr.timestamp().as_second() * SECOND,
                    i64::from(tr.offset().seconds()) * SECOND,
                )
            })
            .take_while(|&(x, _)| x < end.0)
            .collect();
        for (i, &(x, after)) in transitions.iter().enumerate() {
            let before = z.offset_at(Time(x - 1)).0;
            if before == after {
                continue; // a change of name only
            }
            // Leave out transitions with another one within two days, where
            // the window around this one is not a single gap or fold.
            let near = |j: usize| (transitions[j].0 - x).abs() < 2 * DAY;
            if (i > 0 && near(i - 1)) || (i + 1 < transitions.len() && near(i + 1)) {
                left_out += 1;
                continue;
            }
            before_1970 += u32::from(x < 0);
            // Taking apart the instants on either side of the transition.
            assert_eq!(z.offset_at(Time(x)).0, after, "{name} at {}", Time(x));
            let c = Time(x).civil(&z);
            let (d, h, m, s) = local_parts(x + after);
            assert_eq!(
                (
                    date(i64::from(c.year), i64::from(c.month), i64::from(c.day)),
                    i64::from(c.hour),
                    i64::from(c.minute),
                    i64::from(c.second)
                ),
                (d, h, m, s),
                "{name} at {}",
                Time(x)
            );
            // Wall-clock times just outside the gap or fold.
            assert_eq!(
                at_local(&z, x - SECOND + before),
                Ok(Time(x - SECOND)),
                "{name}"
            );
            if after > before {
                // A gap: local [x + before, x + after) never shows; each of
                // its readings gives x, the moment of the jump.
                gaps += 1;
                let mid = x + before + (after - before) / 2 / SECOND * SECOND;
                for local in [x + before, mid, x + after - SECOND] {
                    assert_eq!(
                        at_local(&z, local),
                        Ok(Time(x)),
                        "{name} gap at {}",
                        Time(x)
                    );
                }
                assert_eq!(at_local(&z, x + after), Ok(Time(x)), "{name}");
            } else {
                // A fold: local [x + after, x + before) shows twice; the
                // first showing is the one before the transition.
                folds += 1;
                for local in [x + after, x + before - SECOND] {
                    assert_eq!(
                        at_local(&z, local),
                        Ok(Time(local - before)),
                        "{name} fold at {}",
                        Time(x)
                    );
                }
                assert_eq!(
                    at_local(&z, x + before),
                    Ok(Time(x + before - after)),
                    "{name}"
                );
            }
        }
    }
    eprintln!(
        "checked {gaps} gaps and {folds} folds, {before_1970} of them before 1970; \
         left out {left_out}"
    );
    // Tens of thousands of each, across the zones, many of them old; few
    // are too near another to be checked.
    assert!(
        gaps > 25_000 && folds > 25_000,
        "{gaps} gaps, {folds} folds"
    );
    assert!(before_1970 > 5_000, "{before_1970} before 1970");
    assert!(left_out < 100, "{left_out} left out");
}
