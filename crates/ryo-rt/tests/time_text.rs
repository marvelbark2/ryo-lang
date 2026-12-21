//! Text forms of `time`, `date` and `duration` (T-RT-06): each writer
//! gives one text per value and each reader reads it back, for generated
//! values across the whole range of §6.8 and for the edges of each range;
//! the `DURATION` literal of §2.6(4) denotes the value its units say.

#![forbid(unsafe_code)]

use proptest::prelude::*;
use ryo_rt::time::{Date, Duration, ParseErrorKind, Time};

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;

fn round_trip_time(t: Time) {
    let text = t.to_string();
    assert_eq!(Time::parse_text(&text), Ok(t), "{text}");
    assert_eq!(text.parse::<Time>(), Ok(t));
}

fn round_trip_date(d: Date) {
    let text = d.to_string();
    assert_eq!(Date::parse_text(&text), Ok(d), "{text}");
}

fn round_trip_duration(d: Duration) {
    let text = d.to_string();
    assert_eq!(Duration::parse_text(&text), Ok(d), "{text}");
}

/// Instants anywhere in the range, and instants on whole milliseconds
/// and whole seconds, which the writer shortens.
fn any_time() -> impl Strategy<Value = Time> {
    prop_oneof![
        (Time::MIN.0..=Time::MAX.0).prop_map(Time),
        (Time::MIN.0 / 1_000..=Time::MAX.0 / 1_000).prop_map(|ms| Time(ms * 1_000)),
        (Time::MIN.0 / MICROS_PER_SECOND..=Time::MAX.0 / MICROS_PER_SECOND)
            .prop_map(|s| Time(s * MICROS_PER_SECOND)),
    ]
}

/// Durations of any value, and multiples of each unit.
fn any_duration() -> impl Strategy<Value = Duration> {
    let unit = prop::sample::select(vec![
        1i64,
        1_000,
        MICROS_PER_SECOND,
        60 * MICROS_PER_SECOND,
        3_600 * MICROS_PER_SECOND,
        MICROS_PER_DAY,
    ]);
    prop_oneof![
        any::<i64>().prop_map(Duration),
        (unit, -1_000_000i64..=1_000_000).prop_map(|(u, n)| Duration(u * n)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases.max(4_096),
        ..ProptestConfig::default()
    })]

    #[test]
    fn time_text_round_trips(t in any_time()) {
        round_trip_time(t);
    }

    #[test]
    fn date_text_round_trips(d in (Date::MIN.0..=Date::MAX.0).prop_map(Date)) {
        round_trip_date(d);
    }

    #[test]
    fn duration_text_round_trips(d in any_duration()) {
        round_trip_duration(d);
    }

    /// An instant written with any offset of RFC 3339 is read as that
    /// instant: the wall clock reads `t + offset` there.
    #[test]
    fn time_read_with_any_offset(t in any_time(), minutes in -(23 * 60 + 59)..=(23 * 60 + 59i64)) {
        let offset = minutes * 60 * MICROS_PER_SECOND;
        let local = Time(t.0 + offset);
        let mut text = local.to_string();
        text.pop(); // the `Z`
        let sign = if minutes < 0 { '-' } else { '+' };
        let m = minutes.abs();
        text.push_str(&format!("{sign}{:02}:{:02}", m / 60, m % 60));
        if local.in_range() {
            prop_assert_eq!(Time::parse_text(&text), Ok(t), "{}", text);
        }
    }

    /// The written forms are canonical: a text that is read is written
    /// back as the same canonical text whatever form it was read from.
    #[test]
    fn time_texts_read_are_valid(text in "[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\\.[0-9]{1,7})?(Z|[+-][0-9]{2}:[0-9]{2})") {
        if let Ok(t) = Time::parse_text(&text) {
            prop_assert!(t.in_range());
            round_trip_time(t);
        }
    }

    #[test]
    fn date_texts_read_are_valid(text in "[0-9]{4}-[0-9]{2}-[0-9]{2}") {
        if let Ok(d) = Date::parse_text(&text) {
            prop_assert!(d.in_range());
            prop_assert_eq!(d.to_string(), text);
        }
    }

    #[test]
    fn duration_texts_read_are_valid(text in "-?[0-9][0-9_]{0,22}(us|ms|s|m|h|d)") {
        if let Ok(d) = Duration::parse_text(&text) {
            round_trip_duration(d);
        }
    }

    /// No text makes a reader panic.
    #[test]
    fn readers_never_panic(text in "\\PC{0,40}") {
        let _ = Time::parse_text(&text);
        let _ = Date::parse_text(&text);
        let _ = Duration::parse_text(&text);
        let _ = Duration::parse_literal(&text);
    }
}

#[test]
fn every_date_of_the_range_round_trips() {
    for d in Date::MIN.0..=Date::MAX.0 {
        let d = Date(d);
        let text = d.to_string();
        assert_eq!(Date::parse_text(&text), Ok(d), "{text}");
    }
}

#[test]
fn the_edges_of_each_range() {
    for t in [
        Time::MIN,
        Time(Time::MIN.0 + 1),
        Time(-1),
        Time::EPOCH,
        Time(1),
        Time(Time::MAX.0 - 1),
        Time::MAX,
    ] {
        round_trip_time(t);
    }
    for d in [Date::MIN, Date(-1), Date::EPOCH, Date::MAX] {
        round_trip_date(d);
    }
    for d in [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX] {
        round_trip_duration(Duration(d));
    }
    assert_eq!(Time::MIN.to_string(), "0001-01-01T00:00:00Z");
    assert_eq!(Time::MAX.to_string(), "9999-12-31T23:59:59.999999Z");
    assert_eq!(Date::MIN.to_string(), "0001-01-01");
    assert_eq!(Date::MAX.to_string(), "9999-12-31");
}

#[test]
fn just_outside_each_range_is_refused() {
    assert_eq!(
        Time::parse_text("0000-12-31T23:59:59.999999Z").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
    assert_eq!(
        Time::parse_text("9999-12-31T23:59:59.999999-00:01").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
    assert_eq!(
        Date::parse_text("0000-12-31").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
    assert_eq!(
        Duration::parse_text("9223372036854775808us").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
    assert_eq!(
        Duration::parse_text("-9223372036854775809us").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
    // The most a literal holds in each unit.
    assert_eq!(
        Duration::parse_text("106751991d").map(|d| d.0),
        Ok(106_751_991 * MICROS_PER_DAY)
    );
    assert!(Duration::parse_text("106751992d").is_err());
    assert!(Duration::parse_text("9223372036854775ms").is_ok());
    assert!(Duration::parse_text("9223372036854776ms").is_err());
}

#[test]
fn duration_literal_units() {
    // §2.6(4): ms a millisecond, s a second, m 60 s, h 3,600 s, d 86,400 s.
    let cases = [
        ("1ms", 1_000),
        ("1s", MICROS_PER_SECOND),
        ("1m", 60 * MICROS_PER_SECOND),
        ("1h", 3_600 * MICROS_PER_SECOND),
        ("1d", 86_400 * MICROS_PER_SECOND),
        ("250ms", 250_000),
        ("1_500ms", 1_500_000),
        ("90m", 5_400 * MICROS_PER_SECOND),
    ];
    for (text, micros) in cases {
        assert_eq!(
            Duration::parse_literal(text),
            Ok(Duration(micros)),
            "{text}"
        );
        // A literal is also a text form of the same value.
        assert_eq!(Duration::parse_text(text), Ok(Duration(micros)), "{text}");
    }
    // A literal denotes a duration that is never negative and has no unit
    // finer than a millisecond (§2.6): no sign, no `us`.
    assert!(Duration::parse_literal("-1s").is_err());
    assert!(Duration::parse_literal("1us").is_err());
    // §2.6(6): nothing may follow a literal directly.
    assert!(Duration::parse_literal("5sec").is_err());
    assert!(Duration::parse_literal("1_").is_err());
}

#[test]
fn a_duration_a_literal_can_denote_is_written_as_that_literal() {
    for text in [
        "1ms", "1s", "1m", "1h", "1d", "30s", "90m", "1500ms", "36h", "0s",
    ] {
        let d = Duration::parse_literal(text).unwrap();
        assert_eq!(d.to_string(), text);
        assert_eq!(Duration::parse_literal(&d.to_string()), Ok(d));
    }
}
