//! The text forms of §24.2, one row after the other, and those of keys
//! (§17.4): what `text::form` reads, what it refuses and what it writes
//! (T-CD-02).

#![forbid(unsafe_code)]

use std::sync::LazyLock;

use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_rt::abi::{Item, NewObj};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, IdKey, Kind, OpaqueClass, TyRef};
use ryo_rt::layout::{Date, Decimal, Duration, Scalar, Time, Uuid};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::TextBuilder;
use ryo_rt::text::form::{Read, ReadError, read, write};

const ONE: i128 = 1_000_000_000_000_000_000;

/// The types of these tests beside the built-in ones.
struct Types {
    descs: DescTable,
    post: DescId,
    note: DescId,
    country: DescId,
    counter: DescId,
    status: DescId,
    list: DescId,
    map: DescId,
    record: DescId,
    opaque: DescId,
}

/// The types of these tests, made once: under Miri that takes longer than a
/// test does.
fn types() -> &'static Types {
    static TYPES: LazyLock<Types> = LazyLock::new(made);
    &TYPES
}

fn made() -> Types {
    let mut b = DescBuilder::new();
    let id = |b: &mut DescBuilder, table: &str, key| {
        b.add(
            format!("id<{table}>"),
            Kind::Id {
                table: table.into(),
                key,
            },
        )
    };
    let post = id(&mut b, "blog.PostEntry", IdKey::Generated);
    let note = id(&mut b, "tidy:Note", IdKey::Generated);
    let country = id(&mut b, "Country", IdKey::Declared(DescId::STR));
    let counter = id(&mut b, "Counter", IdKey::Declared(DescId::INT));
    let status = b.add(
        "Status",
        Kind::PlainEnum {
            cases: ["draft", "inReview", "Public"].map(Into::into).into(),
        },
    );
    let list = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    let map = b.add(
        "map<str, int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(DescId::INT),
        },
    );
    let record = b.add(
        "Empty",
        Kind::Record {
            fields: Box::default(),
            row_of: None,
        },
    );
    let opaque = b.add(
        "Path",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: true,
                constant_time: false,
            },
        },
    );
    Types {
        descs: b.build().unwrap(),
        post,
        note,
        country,
        counter,
        status,
        list,
        map,
        record,
        opaque,
    }
}

/// Reads `text` as a scalar of the built-in type `ty`.
fn scalar(ty: DescId, text: &str) -> Result<Scalar, ReadError> {
    let t = types();
    match read(&t.descs[ty], text)? {
        Read::Scalar(s) => Ok(s),
        Read::Text(_) => panic!("a scalar was expected"),
    }
}

/// What is written for a scalar of the built-in type `ty`.
fn written(ty: DescId, value: Scalar) -> String {
    scaled(ty, value, None)
}

fn scaled(ty: DescId, value: Scalar, scale: Option<u8>) -> String {
    let t = types();
    let mut out = TextBuilder::new();
    assert!(write(&t.descs[ty], Item::Scalar(value), scale, &mut out));
    out.finish().unwrap().to_owned()
}

fn refused(ty: DescId, texts: &[&str], error: ReadError) {
    for text in texts {
        assert_eq!(scalar(ty, text), Err(error), "{text:?}");
    }
}

#[test]
fn a_bool_is_one_of_two_words_24_2() {
    assert_eq!(scalar(DescId::BOOL, "true"), Ok(Scalar::Bool(true)));
    assert_eq!(scalar(DescId::BOOL, "false"), Ok(Scalar::Bool(false)));
    assert_eq!(written(DescId::BOOL, Scalar::Bool(true)), "true");
    assert_eq!(written(DescId::BOOL, Scalar::Bool(false)), "false");
    // What a form takes beside them is not a text form (§15.4).
    let no = [
        "", "True", "TRUE", "on", "off", "1", "0", " true", "true ", "t",
    ];
    refused(DescId::BOOL, &no, ReadError::Type);
}

#[test]
fn an_int_has_one_text_24_2() {
    for (text, n) in [
        ("0", 0),
        ("7", 7),
        ("-7", -7),
        ("10", 10),
        ("9223372036854775807", i64::MAX),
        ("-9223372036854775808", i64::MIN),
    ] {
        assert_eq!(scalar(DescId::INT, text), Ok(Scalar::Int(n)));
        assert_eq!(written(DescId::INT, Scalar::Int(n)), text);
    }
    let no = [
        "",
        "-",
        "+1",
        "01",
        "-01",
        "-0",
        "00",
        "1_000",
        "1,000",
        "1.0",
        "1e3",
        " 1",
        "1 ",
        "--1",
        "0x1",
        "١",
        "1\0",
        "99999999999999999999x",
    ];
    refused(DescId::INT, &no, ReadError::Type);
}

#[test]
fn an_int_beyond_64_bits_is_out_of_range_24_2() {
    let long = "9".repeat(1000);
    let no = [
        "9223372036854775808",
        "-9223372036854775809",
        "9999999999999999999",
        "10000000000000000000",
        "18446744073709551616",
        "-18446744073709551616",
        &long,
    ];
    refused(DescId::INT, &no, ReadError::Range);
}

#[test]
fn a_decimal_24_2() {
    let d = |n| Scalar::Decimal(Decimal(n));
    for (text, n) in [
        ("0", 0),
        ("2.5", 25 * ONE / 10),
        ("-2.5", -25 * ONE / 10),
        ("0.000000000000000001", 1),
        ("100", 100 * ONE),
    ] {
        assert_eq!(scalar(DescId::DECIMAL, text), Ok(d(n)));
        assert_eq!(written(DescId::DECIMAL, d(n)), text);
    }
    // Zeros at the end are read, and `-0` is zero, unlike for an `int`.
    assert_eq!(scalar(DescId::DECIMAL, "2.50"), Ok(d(25 * ONE / 10)));
    assert_eq!(scalar(DescId::DECIMAL, "-0"), Ok(d(0)));
    let no = ["", "1e3", "+1", "01", ".5", "5.", "1.2.3", " 1", "NaN"];
    refused(DescId::DECIMAL, &no, ReadError::Type);
    let no = [
        "0.0000000000000000001",
        "1.0000000000000000000",
        "170141183460469231732",
        "-170141183460469231732",
    ];
    refused(DescId::DECIMAL, &no, ReadError::Range);
}

#[test]
fn a_decimal_with_a_scale_is_padded_24_2() {
    let half = Scalar::Decimal(Decimal(5 * ONE / 2));
    assert_eq!(scaled(DescId::DECIMAL, half, None), "2.5");
    assert_eq!(scaled(DescId::DECIMAL, half, Some(2)), "2.50");
    assert_eq!(scaled(DescId::DECIMAL, half, Some(1)), "2.5");
    let two = Scalar::Decimal(Decimal(2 * ONE));
    assert_eq!(scaled(DescId::DECIMAL, two, Some(0)), "2");
    assert_eq!(
        scaled(DescId::DECIMAL, two, Some(18)),
        "2.000000000000000000"
    );
    // A scale means nothing for another type.
    assert_eq!(scaled(DescId::INT, Scalar::Int(2), Some(2)), "2");
}

#[test]
fn a_float_24_2() {
    for (text, x) in [
        ("0", 0.0),
        ("1", 1.0),
        ("-1.5", -1.5),
        ("0.1", 0.1),
        ("1e+21", 1e21),
        ("1e-7", 1e-7),
        ("5e-324", 5e-324),
        ("1.7976931348623157e+308", f64::MAX),
        ("Infinity", f64::INFINITY),
        ("-Infinity", f64::NEG_INFINITY),
    ] {
        assert_eq!(scalar(DescId::FLOAT, text), Ok(Scalar::Float(x)), "{text}");
        assert_eq!(written(DescId::FLOAT, Scalar::Float(x)), text);
    }
    let Ok(Scalar::Float(x)) = scalar(DescId::FLOAT, "NaN") else {
        panic!("`NaN` is read");
    };
    assert!(x.is_nan());
    assert_eq!(written(DescId::FLOAT, Scalar::Float(x)), "NaN");
    // Other spellings of the JSON grammar.
    for (text, x) in [
        ("1.50", 1.5),
        ("1E3", 1000.0),
        ("1e+3", 1000.0),
        ("-0", -0.0),
    ] {
        assert_eq!(scalar(DescId::FLOAT, text), Ok(Scalar::Float(x)), "{text}");
    }
    // A zero is written without its sign.
    assert_eq!(written(DescId::FLOAT, Scalar::Float(-0.0)), "0");
    // Too small becomes zero.
    assert_eq!(scalar(DescId::FLOAT, "1e-999"), Ok(Scalar::Float(0.0)));
}

#[test]
fn a_float_takes_no_more_than_json_and_three_words_24_2() {
    let no = [
        "",
        "+1",
        "01",
        ".5",
        "5.",
        "1e",
        "inf",
        "-inf",
        "infinity",
        "nan",
        "-NaN",
        "+Infinity",
        "INFINITY",
        " 1",
        "1 ",
        "1_0",
        "0x1p3",
        "1f",
    ];
    refused(DescId::FLOAT, &no, ReadError::Type);
}

#[test]
fn a_float_never_becomes_infinite_24_2() {
    let digits = "9".repeat(400);
    let no = ["1e309", "-1e309", "1.8e308", "1e99999999999", &digits];
    refused(DescId::FLOAT, &no, ReadError::Range);
}

#[test]
fn a_date_24_2() {
    let day = |text| scalar(DescId::DATE, text);
    assert_eq!(day("1970-01-01"), Ok(Scalar::Date(Date(0))));
    assert_eq!(day("1970-02-01"), Ok(Scalar::Date(Date(31))));
    for text in ["0001-01-01", "2024-02-29", "9999-12-31"] {
        assert_eq!(written(DescId::DATE, day(text).unwrap()), text);
    }
    // A date outside of the type is no date: there is no `Range` here.
    let no = [
        "",
        "2023-02-29",
        "2023-13-01",
        "0000-01-01",
        "2023-1-1",
        "2023/01/01",
        "20230101",
        "2023-01-01T00:00:00Z",
        " 2023-01-01",
        "10000-01-01",
    ];
    refused(DescId::DATE, &no, ReadError::Type);
}

#[test]
fn a_time_24_2() {
    let at = |text| scalar(DescId::TIME, text);
    assert_eq!(at("1970-01-01T00:00:00Z"), Ok(Scalar::Time(Time(0))));
    assert_eq!(
        written(DescId::TIME, Scalar::Time(Time(1_500_000))),
        "1970-01-01T00:00:01.500000Z"
    );
    // Any offset, and up to six digits of the fraction.
    assert_eq!(
        at("1970-01-01T01:00:00.5+01:00"),
        at("1970-01-01T00:00:00.500000Z")
    );
    assert_eq!(at("1970-01-01T00:00:00.000001Z"), Ok(Scalar::Time(Time(1))));
    let no = [
        "",
        "1970-01-01",
        "1970-01-01T00:00:00",
        "1970-01-01T00:00:00.0000001Z",
        "1970-01-01T24:00:00Z",
        "1970-01-01T00:00:60Z",
        "1970-01-01T00:00:00.Z",
        " 1970-01-01T00:00:00Z",
        "0000-01-01T00:00:00Z",
    ];
    refused(DescId::TIME, &no, ReadError::Type);
}

#[test]
fn a_duration_24_2() {
    let span = |text| scalar(DescId::DURATION, text);
    let hour = 3_600_000_000;
    for (text, micros) in [
        ("PT0S", 0),
        ("PT1H30M", hour * 3 / 2),
        ("PT25H", hour * 25),
        ("-PT1.5S", -1_500_000),
        ("PT0.000001S", 1),
    ] {
        assert_eq!(span(text), Ok(Scalar::Duration(Duration(micros))));
        assert_eq!(
            written(DescId::DURATION, Scalar::Duration(Duration(micros))),
            text
        );
    }
    // A count of days is read and never written.
    assert_eq!(span("P1DT1H"), Ok(Scalar::Duration(Duration(25 * hour))));
    let no = [
        "", "P", "PT", "1h", "PT1.5H", "pt1s", " PT1S", "-PT0S", "P1Y",
    ];
    refused(DescId::DURATION, &no, ReadError::Type);
    let no = ["PT9999999999999H", "-PT9999999999999H", "P99999999999D"];
    refused(DescId::DURATION, &no, ReadError::Range);
}

#[test]
fn a_plain_enum_is_the_name_of_its_case_24_2() {
    let t = types();
    let ty = &t.descs[t.status];
    for (i, name) in ["draft", "inReview", "Public"].into_iter().enumerate() {
        let case = Scalar::Enum(i as u32);
        assert_eq!(read(ty, name), Ok(Read::Scalar(case)));
        let mut out = TextBuilder::new();
        assert!(write(ty, Item::Scalar(case), None, &mut out));
        assert_eq!(out.finish(), Ok(name));
    }
    for no in ["", "Draft", "in_review", "public", "draft ", "0"] {
        assert_eq!(read(ty, no), Err(ReadError::Type), "{no:?}");
    }
    // A case that the type does not have is not written.
    let mut out = TextBuilder::new();
    assert!(!write(ty, Item::Scalar(Scalar::Enum(3)), None, &mut out));
    assert_eq!(out.finish(), Ok(""));
}

#[test]
fn a_str_and_a_secret_are_read_as_they_are_24_2() {
    let t = types();
    for text in ["", " a ", "\0", "é\r\n", "true"] {
        for ty in [DescId::STR, DescId::SECRET] {
            assert_eq!(read(&t.descs[ty], text), Ok(Read::Text(text)));
        }
    }
}

#[test]
fn a_text_that_was_read_does_not_reach_a_log_6_9() {
    let t = types();
    for ty in [DescId::STR, DescId::SECRET, t.country] {
        let shown = format!("{:?}", read(&t.descs[ty], "hunter2"));
        assert_eq!(shown, "Ok(Text(7 bytes))");
    }
    let shown = format!("{:?}", read(&t.descs[DescId::INT], "12"));
    assert_eq!(shown, "Ok(Scalar(Int(12)))");
}

#[test]
fn objects_are_written_and_a_secret_never_24_2() {
    let t = types();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let s = NewObj::byte_string(&mut cx, &t.descs[DescId::STR], "né".as_bytes()).unwrap();
    let hidden = NewObj::byte_string(&mut cx, &t.descs[DescId::SECRET], b"hush").unwrap();
    let mut out = TextBuilder::new();
    assert!(write(
        &t.descs[DescId::STR],
        Item::Obj(s.val()),
        None,
        &mut out
    ));
    // An id whose key is a `str` holds the object of the key.
    assert!(write(
        &t.descs[t.country],
        Item::Obj(s.val()),
        None,
        &mut out
    ));
    assert!(!write(
        &t.descs[DescId::SECRET],
        Item::Obj(hidden.val()),
        None,
        &mut out
    ));
    // Not even by way of another type.
    assert!(!write(
        &t.descs[DescId::STR],
        Item::Obj(hidden.val()),
        None,
        &mut out
    ));
    assert_eq!(out.finish(), Ok("néné"));
}

#[test]
fn a_null_is_not_written_24_2() {
    let t = types();
    let mut out = TextBuilder::new();
    for d in t.descs.iter() {
        assert!(!write(d, Item::Null, None, &mut out), "{}", d.name());
    }
    assert_eq!(out.finish(), Ok(""));
}

#[test]
fn a_value_of_another_type_is_not_written_24_2() {
    let t = types();
    let mut out = TextBuilder::new();
    for ty in [DescId::STR, DescId::BOOL, DescId::DECIMAL, t.post, t.status] {
        let int = Item::Scalar(Scalar::Int(1));
        assert!(!write(&t.descs[ty], int, None, &mut out));
    }
    assert_eq!(out.finish(), Ok(""));
}

#[test]
fn what_has_no_form_is_told_apart_24_2() {
    let t = types();
    for ty in [
        DescId::BYTES,
        DescId::JSON,
        DescId::HTML,
        DescId::ERROR,
        t.list,
        t.map,
        t.record,
        t.opaque,
    ] {
        assert_eq!(read(&t.descs[ty], "1"), Err(ReadError::NoForm));
    }
}

/// A key of the table `blog.PostEntry`.
const EXAMPLE: &str = "post_entry_01hz8y3n5q7r9t1v3w5x7z9adz";

#[test]
fn a_generated_key_17_4_2() {
    let t = types();
    let ty = &t.descs[t.post];
    let Ok(Read::Scalar(Scalar::Uuid(id))) = read(ty, EXAMPLE) else {
        panic!("the example is read");
    };
    // By hand: the last digit is `z`, 31, and the one before it `d`, 13.
    assert_eq!(id.0 & 0x3ff, 13 << 5 | 31);
    // The second digit, `1`, is the lowest bit of the first five after three.
    assert_eq!(id.0 >> 120, 1);
    let mut out = TextBuilder::new();
    assert!(write(ty, Item::Scalar(Scalar::Uuid(id)), None, &mut out));
    assert_eq!(out.finish(), Ok(EXAMPLE));
}

#[test]
fn the_ends_of_a_generated_key_17_4_2() {
    let t = types();
    let ty = &t.descs[t.note];
    for (text, value) in [
        ("note_00000000000000000000000000", 0),
        ("note_00000000000000000000000001", 1),
        ("note_0000000000000000000000000z", 31),
        ("note_00000000000000000000000010", 32),
        ("note_7zzzzzzzzzzzzzzzzzzzzzzzzz", u128::MAX),
        ("note_40000000000000000000000000", 1 << 127),
    ] {
        let id = Scalar::Uuid(Uuid(value));
        assert_eq!(read(ty, text), Ok(Read::Scalar(id)), "{text}");
        let mut out = TextBuilder::new();
        assert!(write(ty, Item::Scalar(id), None, &mut out));
        assert_eq!(out.finish(), Ok(text));
    }
}

#[test]
fn a_generated_key_is_read_only_as_it_is_written_17_4_2() {
    let t = types();
    let ty = &t.descs[t.note];
    let digits = "0".repeat(26);
    let mut no = vec![
        String::new(),
        "note".into(),
        "note_".into(),
        digits.clone(),
        format!("_{digits}"),
        format!("note{digits}"),
        format!("note__{digits}"),
        format!("Note_{digits}"),
        format!("notes_{digits}"),
        format!("ote_{digits}"),
        format!("tidy:note_{digits}"),
        format!("post_{digits}"),
        format!(" note_{digits}"),
        format!("note_{digits} "),
        // One digit too few and one too many.
        format!("note_{}", &digits[1..]),
        format!("note_0{digits}"),
        // 130 bits do not fit.
        "note_80000000000000000000000000".into(),
        "note_zzzzzzzzzzzzzzzzzzzzzzzzzz".into(),
        "note_01JF3M9K2E7X5VQ8W3N4B6C0DZ".into(),
        // A character of two bytes across the place where the digits begin.
        format!("noté{}", &digits[1..]),
        format!("note_{}é", &digits[2..]),
    ];
    for letter in ['i', 'l', 'o', 'u', '-', 'I', 'L', 'O'] {
        no.push(format!("note_0000000000000{letter}000000000000"));
    }
    for text in no {
        assert_eq!(read(ty, &text), Err(ReadError::Type), "{text:?}");
    }
}

#[test]
fn a_declared_key_has_the_form_of_its_value_17_4_3() {
    let t = types();
    let country = &t.descs[t.country];
    assert_eq!(read(country, "fr"), Ok(Read::Text("fr")));
    assert_eq!(read(country, ""), Ok(Read::Text("")));
    let counter = &t.descs[t.counter];
    assert_eq!(read(counter, "-12"), Ok(Read::Scalar(Scalar::Int(-12))));
    assert_eq!(read(counter, "counter_12"), Err(ReadError::Type));
    assert_eq!(read(counter, "99999999999999999999"), Err(ReadError::Range));
    let mut out = TextBuilder::new();
    assert!(write(
        counter,
        Item::Scalar(Scalar::Int(-12)),
        None,
        &mut out
    ));
    assert_eq!(out.finish(), Ok("-12"));
}

/// Few cases under Miri, which takes a thousand times as long, and no file
/// of failures, which it could not write.
fn config() -> Config {
    Config {
        cases: if cfg!(miri) { 8 } else { 4096 },
        failure_persistence: None,
        ..Config::default()
    }
}

/// Whether a scalar of the type `ty` reads back from what is written for it.
fn comes_back(t: &Types, ty: DescId, value: Scalar) -> Result<(), TestCaseError> {
    let mut out = TextBuilder::new();
    prop_assert!(write(&t.descs[ty], Item::Scalar(value), None, &mut out));
    let text = out.finish().unwrap();
    prop_assert_eq!(
        read(&t.descs[ty], text),
        Ok(Read::Scalar(value)),
        "{}",
        text
    );
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn integers_and_durations_come_back_24_2(n: i64, shift in 0u32..64) {
        let t = types();
        // Shifted, so that short numbers are as frequent as long ones.
        let n = n >> shift;
        comes_back(t, DescId::INT, Scalar::Int(n))?;
        comes_back(t, t.counter, Scalar::Int(n))?;
        comes_back(t, DescId::DURATION, Scalar::Duration(Duration(n)))?;
    }

    #[test]
    fn decimals_come_back_24_2(n: i128, shift in 0u32..128, scale in 0u8..=18) {
        let t = types();
        let d = Decimal(n >> shift);
        comes_back(t, DescId::DECIMAL, Scalar::Decimal(d))?;
        // With a scale that the value fits, padding changes nothing.
        let unit = 10i128.pow(18 - u32::from(scale));
        let fits = Scalar::Decimal(Decimal(d.0 / unit * unit));
        let text = scaled(DescId::DECIMAL, fits, Some(scale));
        prop_assert_eq!(scalar(DescId::DECIMAL, &text), Ok(fits), "{}", &text);
        let places = text.split_once('.').map_or(0, |(_, f)| f.len());
        prop_assert_eq!(places, usize::from(scale));
    }

    #[test]
    fn floats_come_back_24_2(bits: u64) {
        let t = types();
        let x = f64::from_bits(bits);
        let text = written(DescId::FLOAT, Scalar::Float(x));
        let Ok(Read::Scalar(Scalar::Float(y))) = read(&t.descs[DescId::FLOAT], &text) else {
            panic!("{x} does not come back");
        };
        // `-0.0` comes back as `0.0`, and any NaN as one.
        prop_assert!(x == y || x.is_nan() && y.is_nan(), "{} {}", x, y);
    }

    #[test]
    fn dates_and_times_come_back_24_2(a: u64, b: u64) {
        let t = types();
        let first = Time::MIN.0;
        let span = Time::MAX.0.abs_diff(first) + 1;
        let time = first.wrapping_add_unsigned(a % span);
        comes_back(t, DescId::TIME, Scalar::Time(Time(time)))?;
        let day = first.wrapping_add_unsigned(b % span).div_euclid(86_400_000_000);
        comes_back(t, DescId::DATE, Scalar::Date(Date(day as i32)))?;
    }

    #[test]
    fn keys_come_back_17_4_2(id: u128, shift in 0u32..128) {
        let t = types();
        comes_back(t, t.post, Scalar::Uuid(Uuid(id)))?;
        comes_back(t, t.note, Scalar::Uuid(Uuid(id >> shift)))?;
    }

    #[test]
    fn two_texts_never_read_as_one_value_but_where_the_form_allows_it_24_2(
        text in "(-?[0-9]{1,20}|note_[0-7][0-9a-z]{25}|draft|true|PT[0-9]{1,2}[HMS])",
    ) {
        let t = types();
        // These types have one text for each value: what is read is what
        // would be written.
        for ty in [DescId::BOOL, DescId::INT, t.note, t.status, t.counter] {
            if let Ok(Read::Scalar(s)) = read(&t.descs[ty], &text) {
                let mut out = TextBuilder::new();
                prop_assert!(write(&t.descs[ty], Item::Scalar(s), None, &mut out));
                prop_assert_eq!(out.finish(), Ok(&*text));
            }
        }
    }

    #[test]
    fn any_text_is_read_or_refused_24_2(text in any::<String>()) {
        let t = types();
        for d in t.descs.iter() {
            if let Ok(Read::Text(s)) = read(d, &text) {
                prop_assert_eq!(s, &*text);
            }
        }
    }
}

#[test]
fn enums_come_back_24_2() {
    let t = types();
    for i in 0..3 {
        comes_back(t, t.status, Scalar::Enum(i)).unwrap();
    }
    for b in [false, true] {
        comes_back(t, DescId::BOOL, Scalar::Bool(b)).unwrap();
    }
}
