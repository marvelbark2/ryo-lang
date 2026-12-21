//! Text forms of `time`, `date` and `duration` (§24.2, T-RT-06): each
//! writer gives one text per value and each reader reads it back, for
//! generated values across the whole range of §6.8 and for the edges of
//! each range; and the `DURATION` literal of §2.6(4), which is not a text
//! form.
//!
//! The tables of texts are the vectors of the conformance cases of the same
//! names in `conformance/06-values/time/`, which were written from the
//! specification without sight of this crate.

#![forbid(unsafe_code)]

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use ryo_rt::time::{Date, Duration, ParseError, ParseErrorKind, Time};

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_HOUR: i64 = 3_600 * MICROS_PER_SECOND;
const MICROS_PER_DAY: i64 = 24 * MICROS_PER_HOUR;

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

/// Instants anywhere in the range, on whole milliseconds and whole
/// seconds, and within two days of either end, where an offset can move the
/// wall clock out of the years of the range.
fn any_time() -> impl Strategy<Value = Time> {
    prop_oneof![
        (Time::MIN.0..=Time::MAX.0).prop_map(Time),
        (Time::MIN.0 / 1_000..=Time::MAX.0 / 1_000).prop_map(|ms| Time(ms * 1_000)),
        (Time::MIN.0 / MICROS_PER_SECOND..=Time::MAX.0 / MICROS_PER_SECOND)
            .prop_map(|s| Time(s * MICROS_PER_SECOND)),
        (0..=2 * MICROS_PER_DAY).prop_map(|n| Time(Time::MIN.0 + n)),
        (0..=2 * MICROS_PER_DAY).prop_map(|n| Time(Time::MAX.0 - n)),
    ]
}

/// Durations of any value, multiples of each unit, and the ends.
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
        (0..=MICROS_PER_DAY).prop_map(|n| Duration(i64::MIN + n)),
        (0..=MICROS_PER_DAY).prop_map(|n| Duration(i64::MAX - n)),
    ]
}

/// The text form of a duration by §24.2, put together from its parts as
/// strings, so that it shares no step with the writer under test.
fn duration_by_parts(d: Duration) -> String {
    let total = i128::from(d.0).abs();
    let digits = format!("{:07}", total);
    let (whole, fraction) = digits.split_at(digits.len() - 6);
    let whole: i128 = whole.parse().unwrap();
    let fraction = fraction.trim_end_matches('0');
    let mut parts = String::new();
    if whole / 3_600 > 0 {
        parts += &format!("{}H", whole / 3_600);
    }
    if whole / 60 % 60 > 0 {
        parts += &format!("{}M", whole / 60 % 60);
    }
    match (whole % 60, fraction) {
        (0, "") => {}
        (s, "") => parts += &format!("{s}S"),
        (s, f) => parts += &format!("{s}.{f}S"),
    }
    if parts.is_empty() {
        parts += "0S";
    }
    format!("{}PT{parts}", if d.0 < 0 { "-" } else { "" })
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
        prop_assert_eq!(d.to_string(), duration_by_parts(d));
    }

    /// Days before the time parts add to them, and only a value that 64
    /// bits hold is read.
    #[test]
    fn duration_read_with_days(
        days in prop_oneof![1i64..=1_000, 106_751_990i64..=106_751_993],
        rest in prop_oneof![0..=MICROS_PER_DAY, 0..=1_000 * MICROS_PER_DAY],
        negative: bool,
    ) {
        let mut text = format!("P{days}D");
        if rest != 0 {
            text += duration_by_parts(Duration(rest)).strip_prefix('P').unwrap();
        }
        let mut value = i128::from(days) * i128::from(MICROS_PER_DAY) + i128::from(rest);
        if negative {
            text.insert(0, '-');
            value = -value;
        }
        let expected = i64::try_from(value)
            .map(Duration)
            .map_err(|_| ParseErrorKind::OutOfRange);
        prop_assert_eq!(Duration::parse_text(&text).map_err(|e| e.kind), expected, "{}", text);
    }

    /// An instant written with any offset of RFC 3339 is read as that
    /// instant: the wall clock reads `t + offset` there, be it in the year
    /// 0000. Only a year of five digits has no such text.
    #[test]
    fn time_read_with_any_offset(t in any_time(), minutes in -(23 * 60 + 59)..=(23 * 60 + 59i64)) {
        let offset = minutes * 60 * MICROS_PER_SECOND;
        let local = Time(t.0 + offset);
        let mut text = local.to_string();
        text.pop(); // the `Z`
        let sign = if minutes < 0 { '-' } else { '+' };
        let m = minutes.abs();
        text.push_str(&format!("{sign}{:02}:{:02}", m / 60, m % 60));
        if local.0 <= Time::MAX.0 {
            prop_assert_eq!(Time::parse_text(&text), Ok(t), "{}", text);
        } else {
            prop_assert!(text.starts_with("10000-"), "{}", text);
            prop_assert!(Time::parse_text(&text).is_err(), "{}", text);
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

    /// Of the texts without days, only those the writer writes are read.
    #[test]
    fn duration_texts_read_are_valid(
        text in "-?P([0-9]{1,9}D)?(T([0-9]{1,10}H)?([0-9]{1,2}M)?([0-9]{1,2}(\\.[0-9]{1,7})?S)?)?"
    ) {
        if let Ok(d) = Duration::parse_text(&text) {
            round_trip_duration(d);
            if !text.contains('D') {
                prop_assert_eq!(d.to_string(), text);
            }
        }
    }

    /// No text makes a reader panic.
    #[test]
    fn readers_never_panic(text in prop_oneof![
        "\\PC{0,40}",
        "[-+PTDHMSZ0-9.:_smhd]{0,40}",
    ]) {
        let _ = Time::parse_text(&text);
        let _ = Date::parse_text(&text);
        let _ = Duration::parse_text(&text);
        let _ = Duration::parse_literal(&text);
    }
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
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
    assert_eq!(Time::MIN.to_string(), "0001-01-01T00:00:00.000000Z");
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
    for text in [
        "PT2562047788H54.775808S",
        "-PT2562047788H54.775809S",
        "P106751992D",
    ] {
        assert_eq!(
            Duration::parse_text(text).map_err(|e| e.kind),
            Err(ParseErrorKind::OutOfRange),
            "{text}"
        );
    }
}

#[test]
fn the_wall_clock_of_an_instant_may_show_the_year_0000() {
    // The first instant of the range, by a clock an hour behind UTC, and
    // its neighbours.
    let first = |micros: i64| Ok(Time(Time::MIN.0 + micros));
    let read = |text: &str| Time::parse_text(text).map_err(|e| e.kind);
    assert_eq!(read("0000-12-31T23:00:00-01:00"), first(0));
    assert_eq!(read("0000-12-31T23:00:00.000001-01:00"), first(1));
    assert_eq!(
        read("0000-12-31T23:30:00-01:00"),
        first(MICROS_PER_HOUR / 2)
    );
    assert_eq!(
        read("0000-12-31T00:01:00-23:59"),
        first(0),
        "the largest offset there is"
    );
    for before in [
        "0000-12-31T22:59:59.999999-01:00",
        "0000-12-31T00:00:59.999999-23:59",
        "0000-12-31T23:59:59.999999Z",
        "0000-12-31T23:59:59.999999+01:00",
        "0000-06-15T12:00:00-23:59",
    ] {
        assert_eq!(read(before), Err(ParseErrorKind::OutOfRange), "{before}");
    }
    // A `date` has no offset: the year 0000 is before its range.
    assert_eq!(
        Date::parse_text("0000-12-31").map_err(|e| e.kind),
        Err(ParseErrorKind::OutOfRange)
    );
}

// ── The vectors of the conformance cases ───────────────────────────────────

/// Checks each text against what the reader and then the writer give for
/// it; `None` for a text that is refused.
fn check_vectors<T: std::fmt::Display>(
    read: impl Fn(&str) -> Result<T, ParseError>,
    vectors: &[(&str, Option<&str>)],
) {
    for (text, expected) in vectors {
        let written = read(text).map(|v| v.to_string());
        assert_eq!(written.as_deref().ok(), *expected, "{text:?}: {written:?}");
    }
}

#[test]
fn duration_parse() {
    check_vectors(
        Duration::parse_text,
        &[
            ("PT0S", Some("PT0S")),
            ("PT36H", Some("PT36H")),
            ("PT5M", Some("PT5M")),
            ("PT1H2M3S", Some("PT1H2M3S")),
            ("PT1H30S", Some("PT1H30S")),
            ("PT1.5S", Some("PT1.5S")),
            ("PT0.000001S", Some("PT0.000001S")),
            ("-PT1H30M", Some("-PT1H30M")),
            ("P1DT2H30M", Some("PT26H30M")),
            ("P7D", Some("PT168H")),
            ("-P1DT1H", Some("-PT25H")),
            ("PT2562047788H54.775807S", Some("PT2562047788H54.775807S")),
            ("P106751991DT4H54.775807S", Some("PT2562047788H54.775807S")),
            ("-PT2562047788H54.775808S", Some("-PT2562047788H54.775808S")),
        ],
    );
}

#[test]
fn duration_parse_refused() {
    let refused = [
        "",
        "90s",
        "90",
        "P",
        "PT",
        "P1DT",
        "P1H",
        "T1H",
        "P1Y",
        "P1M",
        "P1W",
        "PT1.5H",
        "PT1.5M",
        "PT0.0000001S",
        "PT1.S",
        "PT5M1H",
        "PT1H1H",
        "PT-1H",
        "--PT1H",
        "pt1h",
        "PT1H 30M",
        "PT1H ",
        "PT2562047788H54.775808S",
        "-PT2562047788H54.775809S",
        "P106751992D",
        "PT99999999999999999999H",
    ];
    check_vectors(Duration::parse_text, &refused.map(|text| (text, None)));
}

/// What §24.2 leaves open is refused: the reader takes only what the writer
/// could have written after the days. No conformance case covers these.
#[test]
fn duration_texts_the_strict_reading_refuses() {
    let refused = [
        // Parts that are not normalised.
        "PT60S", "PT90M", "PT1H60M", // Parts, or a day count, that are zero.
        "PT0H", "PT0M", "PT0H5M", "PT1H0M5S", "PT1H0S", "P0D", "P0DT1H", "P1DT0S",
        // Leading zeros and zeros at the end of a fraction.
        "PT05M", "PT00S", "P01D", "PT1.50S", "PT1.0S", "PT0.0S", // A negative zero.
        "-PT0S", "-P0D",
    ];
    check_vectors(Duration::parse_text, &refused.map(|text| (text, None)));
    // The hours have no limit, with days or without.
    check_vectors(
        Duration::parse_text,
        &[("PT24H", Some("PT24H")), ("P1DT24H", Some("PT48H"))],
    );
}

#[test]
fn duration_text() {
    const HOUR: i64 = MICROS_PER_HOUR;
    const MINUTE: i64 = 60 * MICROS_PER_SECOND;
    const SECOND: i64 = MICROS_PER_SECOND;
    for (micros, text) in [
        (HOUR, "PT1H"),
        (5 * MINUTE, "PT5M"),
        (30 * SECOND, "PT30S"),
        (90 * SECOND, "PT1M30S"),
        (HOUR + MINUTE + SECOND, "PT1H1M1S"),
        (HOUR + 5 * SECOND, "PT1H5S"),
        (26 * HOUR + 30 * MINUTE, "PT26H30M"),
        (MICROS_PER_DAY, "PT24H"),
        (365 * MICROS_PER_DAY, "PT8760H"),
        (1_500_000, "PT1.5S"),
        (10_000, "PT0.01S"),
        (HOUR + 1, "PT1H0.000001S"),
        (0, "PT0S"),
        (90 * MINUTE, "PT1H30M"),
        (-90 * MINUTE, "-PT1H30M"),
        (-500_000, "-PT0.5S"),
        (MINUTE - HOUR, "-PT59M"),
        (1, "PT0.000001S"),
    ] {
        assert_eq!(Duration(micros).to_string(), text);
    }
}

#[test]
fn time_parse() {
    let nine = Some("2026-03-01T09:00:00.000000Z");
    check_vectors(
        Time::parse_text,
        &[
            ("2026-03-01T09:00:00Z", nine),
            (
                "2026-03-01T09:00:00.1Z",
                Some("2026-03-01T09:00:00.100000Z"),
            ),
            (
                "2026-03-01T09:00:00.12Z",
                Some("2026-03-01T09:00:00.120000Z"),
            ),
            (
                "2026-03-01T09:00:00.123Z",
                Some("2026-03-01T09:00:00.123000Z"),
            ),
            (
                "2026-03-01T09:00:00.1234Z",
                Some("2026-03-01T09:00:00.123400Z"),
            ),
            (
                "2026-03-01T09:00:00.12345Z",
                Some("2026-03-01T09:00:00.123450Z"),
            ),
            (
                "2026-03-01T09:00:00.123456Z",
                Some("2026-03-01T09:00:00.123456Z"),
            ),
            ("2026-03-01T10:00:00+01:00", nine),
            ("2026-02-28T23:30:00-09:30", nine),
            (
                "2026-03-01T14:45:00.25+05:45",
                Some("2026-03-01T09:00:00.250000Z"),
            ),
            ("2026-03-01T09:00:00+00:00", nine),
            ("2026-03-01T09:00:00-00:00", nine),
            ("2026-03-02T08:59:00+23:59", nine),
            ("2024-02-29T23:59:59Z", Some("2024-02-29T23:59:59.000000Z")),
            ("0001-01-01T00:00:00Z", Some("0001-01-01T00:00:00.000000Z")),
            (
                "9999-12-31T23:59:59.999999Z",
                Some("9999-12-31T23:59:59.999999Z"),
            ),
            // time-parse-outside-range
            ("0001-01-01T00:59:59+01:00", None),
            (
                "0001-01-01T01:00:00+01:00",
                Some("0001-01-01T00:00:00.000000Z"),
            ),
            ("9999-12-31T23:00:00-01:00", None),
            (
                "9999-12-31T22:59:59.999999-01:00",
                Some("9999-12-31T23:59:59.999999Z"),
            ),
        ],
    );
}

#[test]
fn time_parse_refused() {
    let refused = [
        "",
        "2026-03-01",
        "2026-03-01T09:00:00",
        "2026-03-01T09:00Z",
        "2026-03-01T09:00:00.1234567Z",
        "2026-03-01T09:00:00.Z",
        "2026-03-01T09:00:00,5Z",
        "2026-02-30T09:00:00Z",
        "2026-13-01T09:00:00Z",
        "2026-03-01T24:00:00Z",
        "2026-03-01T09:60:00Z",
        "2026-03-01T09:00:61Z",
        "2026-03-01T09:00:00+0100",
        "2026-03-01T09:00:00+01",
        "2026-03-01T09:00:00+24:00",
        "2026-3-01T09:00:00Z",
        "20260301T090000Z",
        "10000-01-01T00:00:00Z",
        " 2026-03-01T09:00:00Z",
        "2026-03-01T09:00:00Z ",
        "1772355600",
    ];
    check_vectors(Time::parse_text, &refused.map(|text| (text, None)));
}

#[test]
fn date_parse() {
    check_vectors(
        Date::parse_text,
        &[
            ("2026-03-01", Some("2026-03-01")),
            ("2024-02-29", Some("2024-02-29")),
            ("0001-01-01", Some("0001-01-01")),
            ("9999-12-31", Some("9999-12-31")),
            ("", None),
            ("2026-02-29", None),
            ("2026-04-31", None),
            ("2026-00-10", None),
            ("2026-01-00", None),
            ("0000-12-31", None),
            ("10000-01-01", None),
            ("26-03-01", None),
            ("2026-3-1", None),
            ("20260301", None),
            ("2026/03/01", None),
            ("+2026-03-01", None),
            (" 2026-03-01", None),
            ("2026-03-01 ", None),
            ("2026-03-01T00:00:00Z", None),
            ("２０２６-03-01", None),
        ],
    );
}

// ── The literal ────────────────────────────────────────────────────────────

#[test]
fn duration_literal_units() {
    // The five units of §2.6(4).
    let cases = [
        ("1ms", 1_000),
        ("1s", MICROS_PER_SECOND),
        ("1m", 60 * MICROS_PER_SECOND),
        ("1h", 3_600 * MICROS_PER_SECOND),
        ("1d", 86_400 * MICROS_PER_SECOND),
        ("250ms", 250_000),
        ("1_500ms", 1_500_000),
        ("90m", 5_400 * MICROS_PER_SECOND),
        // The most that a duration holds, in the largest and the smallest
        // unit.
        ("106751991d", 106_751_991 * MICROS_PER_DAY),
        ("9223372036854775ms", 9_223_372_036_854_775_000),
    ];
    for (text, micros) in cases {
        assert_eq!(
            Duration::parse_literal(text),
            Ok(Duration(micros)),
            "{text}"
        );
    }
    assert!(Duration::parse_literal("106751992d").is_err());
    assert!(Duration::parse_literal("9223372036854776ms").is_err());
    // A literal denotes a duration that is never negative and has no unit
    // finer than a millisecond (§2.6): no sign, no `us`.
    assert!(Duration::parse_literal("-1s").is_err());
    assert!(Duration::parse_literal("1us").is_err());
    // §2.6(6): nothing may follow a literal directly.
    assert!(Duration::parse_literal("5sec").is_err());
    assert!(Duration::parse_literal("1_").is_err());
}

#[test]
fn the_literal_and_the_text_form_are_two_forms() {
    for (literal, text) in [
        ("1ms", "PT0.001S"),
        ("1s", "PT1S"),
        ("1m", "PT1M"),
        ("1h", "PT1H"),
        ("1d", "PT24H"),
        ("30s", "PT30S"),
        ("90m", "PT1H30M"),
        ("1500ms", "PT1.5S"),
        ("36h", "PT36H"),
        ("0s", "PT0S"),
    ] {
        let d = Duration::parse_literal(literal).unwrap();
        assert_eq!(d.to_string(), text);
        assert_eq!(Duration::parse_text(text), Ok(d));
        assert!(Duration::parse_text(literal).is_err(), "{literal}");
        assert!(Duration::parse_literal(text).is_err(), "{text}");
    }
}
