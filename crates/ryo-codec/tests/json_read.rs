//! Reading JSON by a program: what each type takes, the rules of §24.4 for
//! members, and the codes of §24.6, one test for each rule.
#![forbid(unsafe_code)]

mod json_support;

use json_support::*;
use ryo_codec::json::{self, NotJson, Refused};
use ryo_codec::text::Findings;
use ryo_plan::codec::Boundary::{self, Body, Client, Message, Row, Topic, Work};
use ryo_plan::codec::{Check, Limit, Number};
use ryo_rt::abi::Value;

/// The boundaries at which a value comes from outside, or from this program.
const ALL: [Boundary; 6] = [Body, Message, Client, Work, Topic, Row];

/// Reads each text as a `ty` and expects this value, everywhere.
#[track_caller]
fn takes(ty: &T, cases: &[(&str, V)]) {
    let world = World::new([], [ty.clone()]);
    for (json, value) in cases {
        for boundary in ALL {
            let got = read(&world, ty, boundary, json);
            assert_eq!(got.codes(), [], "{ty:?} at {boundary:?} from {json}");
            assert_eq!(got.good(), *value, "{ty:?} at {boundary:?} from {json}");
        }
    }
}

/// Reads each text as a `ty` and expects one problem of the whole input.
#[track_caller]
fn refuses(ty: &T, code: &str, cases: &[&str]) {
    let world = World::new([], [ty.clone()]);
    for json in cases {
        for boundary in ALL {
            let got = read(&world, ty, boundary, json);
            let place = format!("{ty:?} at {boundary:?} from {json}");
            assert_eq!(got.codes(), [("", code)], "{place}");
        }
    }
}

#[track_caller]
fn refused(ty: &T, reason: NotJson, cases: &[&[u8]]) {
    let world = World::new([], [ty.clone()]);
    for json in cases {
        for boundary in ALL {
            let got = read(&world, ty, boundary, json);
            let place = String::from_utf8_lossy(json);
            assert_eq!(got.refused, Some(reason), "{ty:?} from {place}");
        }
    }
}

// §24.4, the table.

#[test]
fn a_bool_is_one_of_two_words() {
    takes(
        &T::Bool,
        &[("true", V::Bool(true)), (" false\n", V::Bool(false))],
    );
    refuses(
        &T::Bool,
        "type",
        &["1", "0", r#""true""#, "null", "[true]", "{}"],
    );
}

#[test]
fn an_int_has_no_fraction_and_no_exponent() {
    takes(
        &T::Int,
        &[
            ("0", V::Int(0)),
            ("-0", V::Int(0)),
            ("17", V::Int(17)),
            ("-17", V::Int(-17)),
            // Beyond what a double holds exactly, which bounds the encoder only.
            ("9007199254740993", V::Int(9_007_199_254_740_993)),
            ("9223372036854775807", V::Int(i64::MAX)),
            ("-9223372036854775808", V::Int(i64::MIN)),
        ],
    );
    refuses(
        &T::Int,
        "type",
        &[
            "1.0", "1.5", "1e3", "1E0", "0e0", "0.0", "-0.0", r#""5""#, "true", "null", "[]",
        ],
    );
    // A point or an exponent is looked at before the size.
    refuses(
        &T::Int,
        "type",
        &["9223372036854775808.0", "99999999999999999999e1"],
    );
    refuses(
        &T::Int,
        "range",
        &[
            "9223372036854775808",
            "-9223372036854775809",
            "100000000000000000000000000000",
        ],
    );
}

#[test]
fn a_decimal_is_a_string_or_a_number_read_digit_by_digit() {
    takes(
        &T::Decimal,
        &[
            (r#""12.50""#, dec("12.5")),
            ("12.50", dec("12.5")),
            ("-0", dec("0")),
            (r#""0""#, dec("0")),
            // No double has these digits.
            ("0.123456789012345678", dec("0.123456789012345678")),
            (r#""0.123456789012345678""#, dec("0.123456789012345678")),
            ("100000000000.000000000000000001", {
                dec("100000000000.000000000000000001")
            }),
            // The digits of a string may be escaped as any character.
            (r#""\u0031.5""#, dec("1.5")),
        ],
    );
    refuses(
        &T::Decimal,
        "type",
        &[
            "1e2",
            "1E2",
            "1.5e0",
            r#""1e2""#,
            r#""1.5E1""#,
            r#""""#,
            r#""one""#,
            r#"" 1""#,
            r#""1.""#,
            r#"".5""#,
            r#""01""#,
            r#""+1""#,
            "true",
            "null",
            "[1]",
        ],
    );
}

#[test]
fn a_decimal_with_more_digits_than_there_is_room_for_is_out_of_range() {
    // One digit after the point more than the type has, also if it is a zero,
    // and a whole part that is too large.
    refuses(
        &T::Decimal,
        "range",
        &[
            "0.1234567890123456789",
            r#""0.1234567890123456789""#,
            "0.1000000000000000000",
            r#""1.0000000000000000000""#,
            "1000000000000000000000",
            r#""-1000000000000000000000""#,
        ],
    );
}

#[test]
fn a_scale_counts_the_digits_that_were_written() {
    let ty = T::Decimal.with([scale(2)]);
    let world = World::new([], [ty.clone()]);
    for (json, codes) in [
        ("1.25", vec![]),
        ("1.2", vec![]),
        ("1", vec![]),
        (r#""1.25""#, vec![]),
        ("1.250", vec![("", "range")]),
        (r#""1.250""#, vec![("", "range")]),
        ("1.255", vec![("", "range")]),
        // Too many for any `decimal`: that is still one problem.
        ("1.2500000000000000000", vec![("", "range")]),
        ("1.255e0", vec![("", "range")]),
    ] {
        let got = read(&world, &ty, Body, json);
        if json.contains('e') {
            // An exponent is no form of a `decimal`, so its digits mean nothing.
            assert_eq!(got.codes(), [("", "type")], "{json}");
        } else {
            assert_eq!(got.codes(), codes, "{json}");
        }
        // A row is read as it is, up to what the type itself can hold.
        let expected = match json {
            "1.2500000000000000000" => vec![("", "range")],
            "1.255e0" => vec![("", "type")],
            _ => vec![],
        };
        assert_eq!(read(&world, &ty, Row, json).codes(), expected, "{json}");
    }
    // What is told is the scale, also if no `decimal` has so many digits.
    let message = |json: &str| read(&world, &ty, Body, json).problems[0].2.clone();
    assert_eq!(message("1.2500000000000000000"), message("1.250"));
    assert_ne!(message("1000000000000000000000"), message("1.250"));
    // Other checks of the same value are told beside it.
    let most = Check::Limit(Limit::Range {
        low: None,
        high: Some(Number::Decimal(10 * 10i128.pow(18))),
        below: false,
    });
    let ty = T::Decimal.with([most, scale(1)]);
    let got = read_as(ty, Body, "12.25");
    assert_eq!(got.codes(), [("", "range"), ("", "range")]);
}

#[test]
fn a_float_is_the_nearest_to_any_number() {
    takes(
        &T::Float,
        &[
            ("1", float(1.0)),
            ("0.1", float(0.1)),
            ("-2.5e3", float(-2500.0)),
            ("1E-3", float(0.001)),
            ("9007199254740993", float(9_007_199_254_740_992.0)),
            ("1.7976931348623157e308", float(f64::MAX)),
            ("5e-324", float(f64::from_bits(1))),
            // Too small to be told from nothing.
            ("1e-400", float(0.0)),
            ("1e-999999999", float(0.0)),
            ("-0.0", float(-0.0)),
        ],
    );
    refuses(&T::Float, "range", &["1e309", "-1e309", "1e999999999"]);
    refuses(
        &T::Float,
        "type",
        &[r#""1""#, r#""NaN""#, "true", "null", "{}"],
    );
}

#[test]
fn a_str_is_a_string_with_its_escapes_read() {
    takes(
        &T::Str,
        &[
            (r#""""#, text("")),
            (r#""Köln ✓ 🎈""#, text("Köln ✓ 🎈")),
            (r#""\"\\\/\b\f\n\r\t""#, text("\"\\/\u{8}\u{c}\n\r\t")),
            (r#""\u0000\u00e9\u00E9""#, text("\0éé")),
            (r#""\ud83c\udf88\uD83C\uDF88""#, text("🎈🎈")),
            ("\"\u{7f}\u{2028}\"", text("\u{7f}\u{2028}")),
        ],
    );
    refuses(
        &T::Str,
        "type",
        &["5", "true", "null", r#"["a"]"#, r#"{"a":"b"}"#],
    );
}

#[test]
fn a_secret_keeps_its_blanks() {
    let world = World::new([], [T::Secret]);
    let got = read(&world, &T::Secret, Body, r#""  hunter 2\n ""#);
    assert_eq!(got.good(), text("  hunter 2\n "));
    refuses(&T::Secret, "type", &["12345", "null"]);
}

#[test]
fn bytes_are_base_64_of_the_standard_alphabet() {
    takes(
        &T::Bytes,
        &[
            (r#""""#, V::Bytes(vec![])),
            (r#""AP8=""#, V::Bytes(vec![0, 255])),
            (r#""+/+/""#, V::Bytes(vec![0xfb, 0xff, 0xbf])),
        ],
    );
    refuses(
        &T::Bytes,
        "type",
        &[r#""AP8*""#, r#""A""#, "1", "null", "[0,255]"],
    );
    // A length counts bytes, not letters.
    let ty = T::Bytes.with([count(2, 3)]);
    assert_eq!(read_as(ty.clone(), Body, r#""AP8=""#).codes(), []);
    let got = read_as(ty, Body, r#""AA==""#);
    assert_eq!(got.codes(), [("", "length")]);
    assert!(got.problems[0].2.contains("bytes"), "{:?}", got.problems);
}

#[test]
fn the_types_with_a_text_form_are_strings() {
    let id = "order_01hz8y3n5q7r9t1v3w5x7z9adz";
    let quoted = |s: &str| format!("\"{s}\"");
    for (ty, form) in [
        (T::Date, "2024-02-29"),
        (T::Time, "2024-05-31T08:30:00.000000Z"),
        (T::Duration, "PT1H30M"),
        (T::Size, "extra_large"),
        (T::Id, id),
        (T::IdStr, "any key at all"),
        (T::IdInt, "42"),
        (T::Path, "/docs/plan.txt"),
        (T::Url, "https://example.org/a?b=c"),
    ] {
        let value = read_as(ty.clone(), Body, quoted(form)).good();
        assert_eq!(value, text(form), "{ty:?}");
        takes(&ty, &[(&quoted(form), text(form))]);
    }
    refuses(
        &T::Date,
        "type",
        &[r#""2024-02-30""#, r#""2024-2-3""#, "20240229"],
    );
    refuses(&T::Time, "type", &[r#""today""#, "1717144200"]);
    refuses(&T::Duration, "type", &[r#""90 minutes""#, "90"]);
    refuses(&T::Size, "type", &[r#""medium""#, r#""Small""#, "0"]);
    refuses(&T::Id, "type", &[r#""user_01""#, "7"]);
    // The key is a number, and yet the `id` is a string.
    refuses(&T::IdInt, "type", &["42", r#""4.2""#]);
    refuses(&T::Path, "type", &[r#""../up""#, "1"]);
    refuses(&T::Url, "type", &["{}", "null"]);
}

#[test]
fn an_id_is_noted_with_its_place_and_its_table() {
    let fields = [
        req("first", T::IdStr),
        req("more", list(T::IdInt)),
        req("by", map(T::IdStr, T::IdStr)),
        req("bad", T::Str),
    ];
    let json = r#"{"first":"a","more":["1","2"],"by":{"k":"v"},"bad":"x"}"#;
    let got = read_fields(fields, Body, json);
    let ids: Vec<_> = got.ids.iter().map(|i| (&*i.0, &*i.1, i.2)).collect();
    // A key and its value stand at their entry.
    let expected = [
        ("first", "a", 7),
        ("more.0", "1", 7),
        ("more.1", "2", 7),
        ("by.k", "k", 7),
        ("by.k", "v", 7),
    ];
    assert_eq!(ids, expected);
}

#[test]
fn an_enum_with_payloads_is_an_object_that_names_its_case() {
    let pay = cases(
        "Pay",
        [
            ("cash", vec![]),
            ("card", vec![req("number", T::Str), opt("holder", T::Str)]),
            ("gift", vec![req("from", named("Person"))]),
        ],
    );
    let person = record("Person", [req("name", T::Str)]);
    let world = World::new([person, pay], []);
    let ty = named("Pay");
    let good = |json: &str| {
        for boundary in ALL {
            let got = read(&world, &ty, boundary, json);
            assert_eq!(got.codes(), [], "{json}");
        }
        read(&world, &ty, Body, json).good()
    };
    assert_eq!(good(r#"{"type":"cash"}"#), V::Case(0, vec![]));
    let card = V::Case(1, vec![text("12"), V::Absent]);
    assert_eq!(good(r#"{"type":"card","number":"12"}"#), card);
    // The name may stand anywhere, and in escapes.
    assert_eq!(good(r#"{"number":"12","type":"card"}"#), card);
    assert_eq!(good(r#"{"number":"12","t\u0079pe":"c\u0061rd"}"#), card);
    let gift = V::Case(2, vec![V::Fields(vec![text("Ada")])]);
    assert_eq!(
        good(
            r#"{"from":{"name":"Ada","type":"cash"},"type":"gift"}"#
                .replace(r#","type":"cash""#, "")
                .as_str()
        ),
        gift
    );
    let codes = |json: &str| {
        let got = read(&world, &ty, Body, json);
        let own = |(f, c): (&str, &str)| (f.to_owned(), c.to_owned());
        got.codes().into_iter().map(own).collect::<Vec<_>>()
    };
    let one = |f: &str, c: &str| vec![(f.to_owned(), c.to_owned())];
    // Without a name, or with none that there is, nothing else is looked at.
    assert_eq!(codes(r#"{}"#), one("type", "required"));
    assert_eq!(codes(r#"{"number":5,"x":1}"#), one("type", "required"));
    assert_eq!(codes(r#"{"type":"coin","number":5}"#), one("type", "type"));
    assert_eq!(codes(r#"{"type":1,"number":5}"#), one("type", "type"));
    assert_eq!(codes(r#"{"type":null}"#), one("type", "type"));
    // A case without a payload is still an object.
    for json in [r#""cash""#, "null", r#"["cash"]"#, "0"] {
        assert_eq!(codes(json), one("", "type"), "{json}");
    }
    // The fields come in as those of any record, wherever the name stands.
    for json in [
        r#"{"type":"card","number":5,"x":1}"#,
        r#"{"x":1,"number":5,"type":"card"}"#,
    ] {
        let both = [one("number", "type"), one("x", "unknown")].concat();
        assert_eq!(codes(json), both, "{json}");
    }
    // The name given twice: the first counts.
    let twice = r#"{"holder":1,"type":"card","type":"cash","type":3}"#;
    let all = [
        one("type", "type"),
        one("number", "required"),
        one("holder", "type"),
    ];
    assert_eq!(codes(twice), all.concat());
}

#[test]
fn a_record_is_an_object() {
    let fields = [req("a", T::Int), req("b", T::Str)];
    let value = V::Fields(vec![V::Int(1), text("x")]);
    for json in [r#"{"a":1,"b":"x"}"#, r#" { "b" : "x" , "\u0061" : 1 } "#] {
        let got = read_fields(fields.clone(), Body, json);
        assert_eq!(got.good(), value, "{json}");
    }
    for json in ["null", "[]", r#"[1,"x"]"#, "1", r#""a""#, "true"] {
        let got = read_fields(fields.clone(), Body, json);
        assert_eq!(got.codes(), [("", "type")], "{json}");
    }
}

#[test]
fn a_list_is_an_array_and_a_map_an_object() {
    let ints = list(T::Int);
    takes(
        &ints,
        &[
            ("[]", V::List(vec![])),
            ("[ ]", V::List(vec![])),
            ("[1, 2]", V::List(vec![V::Int(1), V::Int(2)])),
        ],
    );
    refuses(&ints, "type", &["{}", "null", "1", r#""[]""#]);
    let days = map(T::Date, T::Int);
    let day = |d: &str, n| (text(d), V::Int(n));
    takes(
        &days,
        &[
            ("{}", V::Map(vec![])),
            (
                r#"{"2024-03-01":3,"2024-01-01":1}"#,
                V::Map(vec![day("2024-01-01", 1), day("2024-03-01", 3)]),
            ),
        ],
    );
    refuses(&days, "type", &["[]", "null", "1"]);
}

#[test]
fn a_map_has_keys_of_five_types() {
    for (key, a, b) in [
        (T::Str, "", "\n\"é"),
        (T::Int, "-3", "12"),
        (T::Date, "0001-01-01", "2024-02-29"),
        (T::Size, "small", "extra_large"),
        (T::IdStr, "a b", "c"),
        (T::IdInt, "9", "10"),
        (
            T::Id,
            "order_01hz8y3n5q7r9t1v3w5x7z9adz",
            "order_01hz8y3n5q7r9t1v3w5x7z9ae0",
        ),
    ] {
        let ty = map(key.clone(), T::Bool);
        let quoted = |s: &str| s.replace('"', "\\\"").replace('\n', "\\n");
        let json = format!(r#"{{"{}":true,"{}":false}}"#, quoted(b), quoted(a));
        let V::Map(entries) = read_as(ty, Body, &json).good() else {
            panic!("a map")
        };
        let see = |s: &str| match key {
            T::Int => V::Int(s.parse().unwrap()),
            _ => text(s),
        };
        let expected = [(see(a), V::Bool(false)), (see(b), V::Bool(true))];
        assert_eq!(entries, expected, "{key:?}");
    }
    // A key of another type is a defect of the program, not of the input.
    for key in [T::Float, T::Bool, T::Decimal, T::Time, T::Duration] {
        let got = read_as(map(key.clone(), T::Int), Body, "{}");
        assert!(got.failed.unwrap().starts_with("Internal"), "{key:?}");
    }
}

#[test]
fn a_nullable_type_takes_null_and_what_it_took_before() {
    takes(&null(T::Int), &[("null", V::Null), ("1", V::Int(1))]);
    refuses(&null(T::Int), "type", &[r#""null""#, "false"]);
    takes(
        &null(list(null(T::Str))),
        &[
            ("null", V::Null),
            (r#"["a",null]"#, V::List(vec![text("a"), V::Null])),
        ],
    );
}

#[test]
fn a_json_takes_anything() {
    takes(
        &T::Json,
        &[
            ("null", js("null")),
            (" [ 1 , true , \"\\u0041\" ] ", js(r#"[1,true,"A"]"#)),
            // Members in the order of their keys, numbers as they came.
            (
                r#"{"b":1.0,"a":[1E3,-0,1e+2],"":{}}"#,
                js(r#"{"":{},"a":[1E3,-0,1e+2],"b":1.0}"#),
            ),
        ],
    );
    // For a type that may be `null` it is that `null`, not the value of JSON.
    takes(
        &null(T::Json),
        &[("null", V::Null), ("[null]", js("[null]"))],
    );
}

// §24.4(1) and (2): absent members, and `null`.

#[test]
fn an_absent_field_takes_its_default_or_none_or_null_or_is_required() {
    let decls = [record(
        "R",
        [
            constant("size", T::Int, 0),
            constant("maybe", null(T::Int), 0),
            computed("token", T::Str, 0),
            opt("note", T::Str),
            opt("both", null(T::Str)),
            req("nick", null(T::Str)),
            req("any", null(T::Json)),
        ],
    )];
    let function = Function {
        param: None,
        result: T::Str,
        answers: vec![Answer::Value(text("fresh"))],
    };
    let world = World::with(decls, [], [(T::Int, V::Int(7))], [function], &[]);
    for boundary in ALL {
        let got = read(&world, &named("R"), boundary, "{}");
        assert_eq!(got.calls, [0]);
        let expected = vec![
            V::Int(7),
            V::Int(7),
            text("fresh"),
            V::Absent,
            V::Absent,
            V::Null,
            V::Null,
        ];
        assert_eq!(got.good(), V::Fields(expected), "{boundary:?}");
    }
    // Given, none of them is asked for.
    let json = r#"{"size":1,"maybe":null,"token":"t","note":"n","both":null,"nick":"k","any":1}"#;
    let got = read(&world, &named("R"), Body, json);
    assert_eq!(got.calls, [0; 0]);
    let expected = vec![
        V::Int(1),
        V::Null,
        text("t"),
        text("n"),
        V::Null,
        text("k"),
        js("1"),
    ];
    assert_eq!(got.good(), V::Fields(expected));
    // Anything else has to be there, a `json` too.
    let fields = [
        req("a", T::Int),
        req("b", list(T::Int)),
        req("c", T::Json),
        req("d", T::Str),
    ];
    let got = read_fields(fields, Body, r#"{"d":"x"}"#);
    let required = ["a", "b", "c"].map(|f| (f, "required"));
    assert_eq!(got.codes(), required);
}

#[test]
fn null_is_only_for_what_may_be_null() {
    let fields = |world: &World, json: &str| {
        let got = read(world, &named("R"), Body, json);
        let own = |(f, c): (&str, &str)| format!("{f} {c}");
        got.codes().into_iter().map(own).collect::<Vec<_>>()
    };
    let decl = record(
        "R",
        [
            constant("size", T::Int, 0),
            opt("note", T::Str),
            opt("list", list(T::Int)),
            req("name", T::Str),
        ],
    );
    let world = World::with([decl], [], [(T::Int, V::Int(7))], [], &[]);
    // A `null` is no absence: not even a default takes its place.
    let json = r#"{"size":null,"note":null,"list":[null],"name":null}"#;
    let expected = ["size type", "note type", "list.0 type", "name type"];
    assert_eq!(fields(&world, json), expected);
    // A `json` has a value for it.
    let got = read_fields([req("a", T::Json), opt("b", T::Json)], Body, {
        r#"{"a":null,"b":null}"#
    });
    assert_eq!(got.good(), V::Fields(vec![js("null"), js("null")]));
}

// §24.4(3): unknown members.

#[test]
fn a_member_that_no_field_has_is_told_by_the_strict_and_ignored_by_the_lenient() {
    let fields = [req("a", T::Int), opt("in", named("In"))];
    let world = World::new([record("In", [opt("x", T::Int)]), record("R", fields)], []);
    let json = r#"{"z":[{"deep":1}],"a":1,"in":{"y":1,"x":2},"b":null,"z":2,"A":0}"#;
    let strict = [
        // The record inside comes with its field, before what the outer one
        // does not know, which comes in the order of the input.
        ("in.y", "unknown"),
        ("z", "unknown"),
        ("b", "unknown"),
        ("A", "unknown"),
    ];
    for boundary in ALL {
        let got = read(&world, &named("R"), boundary, json);
        match boundary {
            Body | Message => assert_eq!(got.codes(), strict, "{boundary:?}"),
            _ => {
                let inner = V::Fields(vec![V::Int(2)]);
                assert_eq!(got.good(), V::Fields(vec![V::Int(1), inner]));
            }
        }
    }
    // It has no message about the value that stood there.
    let got = read(&world, &named("R"), Body, r#"{"a":1,"pin":"4711"}"#);
    assert_eq!(got.codes(), [("pin", "unknown")]);
    assert!(!got.problems[0].2.contains("4711"));
}

#[test]
fn what_is_passed_over_is_still_checked_to_its_end() {
    let fields = [req("a", T::Int)];
    for json in [
        r#"{"a":1,"x":[1,]}"#,
        r#"{"a":1,"x":{"k":01}}"#,
        r#"{"a":1,"x":"\ud800"}"#,
        r#"{"a":1,"x":tru}"#,
        // The same where the type is wrong, and where a member comes again.
        r#"{"a":[1,}"#,
        r#"{"a":1,"a":{"k"}}"#,
    ] {
        for boundary in ALL {
            let got = read_fields(fields.clone(), boundary, json);
            assert_eq!(got.refused, Some(NotJson::Malformed), "{json}");
        }
    }
}

// §24.4(4): members given twice.

#[test]
fn a_field_given_twice_is_one_problem_and_the_first_is_read() {
    let fields = [
        req("a", T::Int),
        req("b", T::Str.with([count(2, None)])),
        opt("c", T::Int),
    ];
    let json = r#"{"b":"x","a":1,"b":5,"\u0061":"no","a":[],"b":"long","c":1}"#;
    for boundary in [Body, Message, Client, Work, Topic] {
        let got = read_fields(fields.clone(), boundary, json);
        // Of `b` also what is wrong with the first, but nothing of the others.
        // The codes of one field are in the order of the table.
        let expected = [("a", "type"), ("b", "type"), ("b", "length")];
        assert_eq!(got.codes(), expected, "{boundary:?}");
    }
    // Twice is wrong, also if both say the same, and at every boundary.
    let got = read_fields([req("a", T::Int)], Row, r#"{"a":1,"a":1}"#);
    assert_eq!(got.codes(), [("a", "type")]);
}

#[test]
fn a_key_given_twice_is_told_at_its_first_entry() {
    let ty = map(T::Str, T::Int);
    let json = r#"{"b":"1","a":1,"b":2,"\u0061":"3","c":4,"a":5}"#;
    let got = read_as(ty, Client, json);
    let expected = [("b", "type"), ("b", "type"), ("a", "type")];
    assert_eq!(got.codes(), expected);
}

#[test]
fn a_member_given_twice_in_a_json_is_told_by_its_whole_path() {
    let fields = [req("any", T::Json), req("last", T::Int)];
    let json =
        r#"{"any":[0,{"k":{"x":1,"y":[{"p":1,"\u0070":2,"p":3}],"x":{"x":1,"x":2}}}],"last":""}"#;
    for boundary in ALL {
        let got = read_fields(fields.clone(), boundary, json);
        let expected = [
            ("any.1.k.x", "type"),
            ("any.1.k.y.0.p", "type"),
            ("last", "type"),
        ];
        assert_eq!(got.codes(), expected, "{boundary:?}");
    }
}

// §24.4(5) and §24.6: checks after the structure, all codes, their order.

#[test]
fn every_check_that_fails_is_told_after_the_structure_was_read() {
    let decls = [record(
        "R",
        [
            req("n", T::Int.with([within(1, 9)])),
            req("s", T::Str.with([count(2, 4), pattern(0)])),
            req(
                "l",
                list(T::Int.with([within(0, 5)])).with([count(3, None)]),
            ),
            req("m", map(T::Str, T::Int).with([count(0, 1)])),
            opt("t", T::Int),
        ],
    )];
    let world = World::with(decls, [], [], [], &["^[a-z]+$"]);
    let ty = named("R");
    let json = r#"{"n":10,"s":"A","l":[9,"x"],"m":{"a":"","b":1},"u":0}"#;
    let expected = [
        ("n", "range"),
        ("s", "length"),
        ("s", "pattern"),
        // The length counts also what is bad, and stands before the elements.
        ("l", "length"),
        ("l.0", "range"),
        ("l.1", "type"),
        ("m", "length"),
        ("m.a", "type"),
        ("u", "unknown"),
    ];
    assert_eq!(read(&world, &ty, Body, json).codes(), expected);
    for boundary in [Client, Work, Topic] {
        let got = read(&world, &ty, boundary, json);
        assert_eq!(got.codes(), expected[..8], "{boundary:?}");
    }
    // A row is not checked, and yet it has to be of its type.
    let got = read(&world, &ty, Row, json);
    assert_eq!(got.codes(), [("l.1", "type"), ("m.a", "type")]);
    let json = r#"{"n":10,"s":"A","l":[9],"m":{"a":0,"b":1}}"#;
    assert!(matches!(read(&world, &ty, Row, json).good(), V::Fields(_)));
}

#[test]
fn an_invariant_is_tested_once_the_record_is_whole() {
    let test = |answers: Vec<Answer>| Function {
        param: Some(named("R")),
        result: T::Bool,
        answers,
    };
    let decl = record("R", [req("from", T::Int), req("to", T::Int)]);
    let decl = decl.require(0, "It ends before it begins.");
    let world = World::with([decl], [], [], [test(vec![no()])], &[]);
    let got = read(&world, &named("R"), Body, r#"{"from":3,"to":1}"#);
    assert_eq!(got.codes(), [("", "require")]);
    assert_eq!(got.problems[0].2, "It ends before it begins.");
    assert_eq!(got.calls, [0]);
    // With a field that could not be read there is nothing to test.
    let got = read(&world, &named("R"), Body, r#"{"from":3,"to":"1"}"#);
    assert_eq!(got.codes(), [("to", "type")]);
    assert_eq!(got.calls, [0; 0]);
    // It belongs to no field, wherever the record lies, and so it comes last.
    let decl = record("R", [req("from", T::Int)]).require(0, "No.");
    let outer = record("Out", [req("all", list(named("R"))), req("z", T::Int)]);
    let answers = vec![yes(), after(2, no())];
    let world = World::with([decl, outer], [], [], [test(answers)], &[]);
    let json = r#"{"all":[{"from":1},{"from":2}],"z":0.5}"#;
    let got = read(&world, &named("Out"), Client, json);
    assert_eq!(got.codes(), [("z", "type"), ("", "require")]);
}

#[test]
fn an_invariant_is_not_tested_of_a_record_with_a_problem_in_it() {
    // One of a record that is sound itself would be asked about a value that
    // the input does not have: a member came again, or belongs to no field.
    let pay = cases("Pay", [("cash", vec![opt("sum", T::Int)])]);
    let trip = record("Trip", [req("from", T::Int), opt("pay", named("Pay"))]);
    let trip = trip.require(0, "No such trip.");
    let test = Function {
        param: Some(named("Trip")),
        result: T::Bool,
        answers: vec![no()],
    };
    let ty = list(named("Trip"));
    let world = World::with([pay, trip], [ty.clone()], [], [test], &[]);
    for (json, problem) in [
        (r#"{"from":1,"from":1}"#, ("0.from", "type")),
        (r#"{"from":1,"to":1}"#, ("0.to", "unknown")),
        (
            r#"{"from":1,"pay":{"type":"cash","type":"cash"}}"#,
            ("0.pay.type", "type"),
        ),
        (
            r#"{"from":1,"pay":{"type":"cash","sum":1,"sum":1}}"#,
            ("0.pay.sum", "type"),
        ),
        (
            r#"{"from":1,"pay":{"type":"cash","x":1}}"#,
            ("0.pay.x", "unknown"),
        ),
    ] {
        let got = read(&world, &ty, Body, format!("[{json}]"));
        assert_eq!(got.codes(), [problem], "{json}");
        assert_eq!(got.calls, [0; 0], "{json}");
        // The next one has none of that, and is tested as if it stood alone.
        let got = read(&world, &ty, Body, format!(r#"[{json},{{"from":1}}]"#));
        assert_eq!(got.codes(), [problem, ("", "require")], "{json}");
        assert_eq!(got.calls, [0], "{json}");
    }
}

#[test]
fn what_is_wrong_is_told_field_by_field_and_then_what_is_unknown() {
    let decls = [
        record("Line", [req("sku", T::Str), req("count", T::Int)]),
        record(
            "Order",
            [
                req("id", T::Int),
                req("lines", list(named("Line"))),
                req("at", map(T::Date, T::Int)),
            ],
        ),
    ];
    let world = World::new(decls, []);
    // The input has them the other way round.
    let json = r#"{"y":1,"at":{"2024-13-01":1,"2024-01-01":"x"},"x":2,
        "lines":[{"count":1.5,"q":0},{"sku":1}],"id":"1"}"#;
    let expected = [
        ("id", "type"),
        ("lines.0.sku", "required"),
        ("lines.0.count", "type"),
        ("lines.0.q", "unknown"),
        ("lines.1.sku", "type"),
        ("lines.1.count", "required"),
        ("at.2024-13-01", "type"),
        ("at.2024-01-01", "type"),
        ("y", "unknown"),
        ("x", "unknown"),
    ];
    let got = read(&world, &named("Order"), Body, json);
    assert_eq!(got.codes(), expected);
}

#[test]
fn an_entry_of_a_map_is_named_by_its_key_however_wrong_that_is() {
    let fields = [
        req("seats", T::Int),
        req("guests", list(T::Str.with([count(2, None)]))),
        req("nights", map(T::Date, T::Bool)),
    ];
    let json = r#"{"nights":{"never":true,"2025-07-14":0},"pets":[],
        "guests":["Al","B","Cy"],"seats":2e1}"#;
    let known = [
        ("seats", "type"),
        ("guests.1", "length"),
        ("nights.never", "type"),
        ("nights.2025-07-14", "type"),
    ];
    let got = read_fields(fields.clone(), Client, json);
    assert_eq!(got.codes(), known);
    let got = read_fields(fields, Body, json);
    assert_eq!(got.codes(), [&known[..], &[("pets", "unknown")]].concat());
    // Both at one entry, of a key with a check of its own.
    let ty = map(T::Str.with([count(1, 2)]), T::Int);
    let got = read_as(ty, Body, r#"{"long":"x","ab":1}"#);
    assert_eq!(got.codes(), [("long", "type"), ("long", "length")]);
}

#[test]
fn a_problem_says_what_was_expected_and_never_what_came() {
    let fields = [
        req("day", T::Date),
        req("n", T::Int),
        req("size", T::Size),
        req("raw", T::Bytes),
        req("s", T::Str.with([count(0, 3)])),
        req("any", T::Json),
        req("l", list(T::Int)),
    ];
    let json = r#"{"day":"hunter2","n":"hunter2","size":"hunter2","raw":"hunter2!","s":"hunter2",
        "any":{"k":"hunter2","k":"hunter2"},"l":"hunter2"}"#;
    let got = read_fields(fields, Body, json);
    assert_eq!(got.codes().len(), 7);
    for (field, code, message) in &got.problems {
        assert!(!message.is_empty(), "{field} {code}");
        assert!(!message.contains("hunter2"), "{field}: {message}");
    }
}

// §24.4(6): what is not JSON, and how deep it may be.

#[test]
fn a_text_that_is_no_json_is_refused_as_a_whole() {
    let malformed: &[&[u8]] = &[
        b"",
        b"  ",
        b"{",
        b"[1",
        b"[1,]",
        b"[,1]",
        b"[1 2]",
        b"{\"a\":1,}",
        b"{\"a\" 1}",
        b"{\"a\":}",
        b"{a:1}",
        b"{'a':1}",
        b"{1:1}",
        b"'a'",
        b"\"a",
        b"\"\\x41\"",
        b"\"\\u12g4\"",
        b"\"\\u12\"",
        b"\"\\\"",
        b"\"a\nb\"",
        b"\"\x00\"",
        b"\"\x1f\"",
        b"\"\t\"",
        b"01",
        b"-01",
        b"+1",
        b".5",
        b"1.",
        b"-",
        b"1e",
        b"1e+",
        b"1.e1",
        b"0x10",
        b"NaN",
        b"Infinity",
        b"-Infinity",
        b"nul",
        b"nullx",
        b"True",
        b"1 2",
        b"[] []",
        b"[]]",
        b"{}}",
        b"[}",
        b"{]",
        b"/* a */ 1",
        b"1 // a",
        b"# a\n1",
        // Blanks that JSON does not have.
        b"\x0b1",
        b"\x0c1",
        "\u{a0}1".as_bytes(),
        // A byte order mark.
        b"\xef\xbb\xbf1",
        // Half a pair stands for no character.
        b"\"\\ud83c\"",
        b"\"\\udf88\"",
        b"\"\\ud83c\\ud83c\"",
        b"\"\\udf88\\ud83c\"",
        b"\"\\ud83cx\"",
        // Four digits of a second half, but no escape before them.
        b"\"\\ud83c--df88\"",
        b"\"\\ud83c\\ndf88\"",
        b"\"\\ud83c\\Udf88\"",
        // No UTF-8, wherever it stands: a wrong byte, a half, an overlong
        // form, half a pair.
        b"\"\xff\"",
        b"\"\xc3\"",
        b"\"\xc0\xaf\"",
        b"\"\xed\xa0\x80\"",
        b"[\"ok\",\"\x80\"]",
        b"\xff",
        b"1\xff",
    ];
    for ty in [T::Json, T::Int, list(T::Str), map(T::Str, T::Int)] {
        refused(&ty, NotJson::Malformed, malformed);
    }
}

#[test]
fn the_four_blanks_may_stand_between_any_two_pieces() {
    let json = "\t\r\n { \"a\" \n : [ 1 , 2 ] \t, \"b\" : { } } \r\n";
    let got = read_as(T::Json, Body, json);
    assert_eq!(got.good(), js(r#"{"a":[1,2],"b":{}}"#));
}

#[test]
fn a_refusal_goes_before_every_problem() {
    let fields = [req("a", T::Int), req("b", T::Int)];
    // Problems come first, and then the text breaks off: only that is told.
    for json in [r#"{"a":"x","u":1"#, r#"{"a":"x","u":1} x"#] {
        let got = read_fields(fields.clone(), Body, json);
        assert_eq!(got.refused, Some(NotJson::Malformed), "{json}");
    }
    let deep = format!(r#"{{"a":"x","u":{}{}}}"#, "[".repeat(64), "]".repeat(64));
    let got = read_fields(fields, Body, &deep);
    assert_eq!(got.refused, Some(NotJson::TooDeep));
}

#[test]
fn sixty_four_levels_are_allowed_and_no_more() {
    let nested = |open: &str, close: &str, n: usize| {
        let inner = if open.contains(':') { "1" } else { "" };
        [&open.repeat(n), inner, &close.repeat(n)].concat()
    };
    // In a `json`, and where a value is passed over, for the wrong type or an
    // unknown member.
    for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
        let good = nested(open, close, 64);
        let bad = nested(open, close, 65);
        assert_eq!(read_as(T::Json, Body, &good).good(), js(good.clone()));
        assert_eq!(read_as(T::Int, Body, &good).codes(), [("", "type")]);
        for ty in [T::Json, T::Int] {
            refused(&ty, NotJson::TooDeep, &[bad.as_bytes()]);
            // It is too deep before it is seen that it does not end.
            refused(&ty, NotJson::TooDeep, &[open.repeat(65).as_bytes()]);
        }
        let fields = [opt("a", T::Int)];
        let one_less = format!(r#"{{"u":{}}}"#, nested(open, close, 63));
        assert_eq!(read_fields(fields.clone(), Client, &one_less).codes(), []);
        let one_more = format!(r#"{{"u":{good}}}"#);
        let got = read_fields(fields, Client, &one_more);
        assert_eq!(got.refused, Some(NotJson::TooDeep));
    }
    // In lists that the type itself has. Sixty-four of them, side by side with
    // others of the same depth.
    let deep = (0..64).fold(T::Int, |t, _| list(t));
    let good = nested("[", "]", 64).replacen("[]", "[1,2]", 1);
    assert_eq!(read_as(deep.clone(), Body, &good).codes(), []);
    let deeper = list(deep);
    let bad = nested("[", "]", 65);
    assert_eq!(read_as(deeper, Body, &bad).refused, Some(NotJson::TooDeep));
}

#[test]
fn what_has_no_json_is_a_fault_of_the_program() {
    for ty in [T::Html, T::Slow, T::Mute, T::AnyError] {
        for json in ["1", r#""x""#, "{}"] {
            let failed = read_as(ty.clone(), Body, json).failed;
            assert!(failed.unwrap().starts_with("Internal"), "{ty:?} {json}");
        }
    }
    let world = World::new([error("Gone", 410, [])], []);
    let failed = read(&world, &named("Gone"), Body, "{}").failed;
    assert!(failed.unwrap().starts_with("Internal"));
}

// More than one input for one answer.

#[test]
fn what_is_told_of_the_inputs_of_one_request_comes_in_the_order_of_their_numbers() {
    let ty = record("R", [req("a", T::Int), opt("id", T::IdStr)]);
    let world = World::new([ty], []);
    let ids = |findings: &mut Findings<'_>| {
        let ids = findings.ids_in_order().iter();
        let key = |v: &Value<'_>| match v {
            Value::Obj(o) => o.val().str().unwrap().to_owned(),
            v => panic!("{v:?}"),
        };
        ids.map(|id| key(&id.key)).collect::<Vec<_>>()
    };
    inside(&world, |cx, world, _| {
        let program = world.program(&named("R"));
        let mut findings = Findings::new();
        // The last one is read first, as no caller promises an order.
        let third = br#"{"id":"3","x":0}"#;
        assert!(json::read(cx, program, Body, 2, third, &mut findings).is_ok());
        let second = br#"{"k":1,"l":[{"m":1,"m":2}],"k":2}"#;
        let read = json::read_value(cx, 1, second, &mut findings);
        assert!(read.unwrap().is_none());
        let first = br#"{"z":0,"a":"","id":"1"}"#;
        assert!(json::read(cx, program, Body, 0, first, &mut findings).is_ok());
        let expected = [
            ("a", "type"),
            ("z", "unknown"),
            ("k", "type"),
            ("l.0.m", "type"),
            ("a", "required"),
            ("x", "unknown"),
        ];
        let as_expected = |findings: &mut Findings<'_>| {
            let told = told(&mut findings.problems);
            let told: Vec<_> = told.iter().map(|p| (&*p.0, p.1)).collect();
            assert_eq!(told, expected);
            assert_eq!(ids(findings), ["1", "3"]);
        };
        as_expected(&mut findings);
        // A sound one adds nothing but its `id`s, and one that is refused, or
        // whose program is at fault, nothing at all.
        let sound = json::read_value(cx, 3, b"[1]", &mut findings);
        assert!(sound.unwrap().is_some());
        let half = br#"{"a":"","id":"4","x":1"#;
        for boundary in [Body, Client, Row] {
            let refused = json::read(cx, program, boundary, 3, half, &mut findings);
            assert!(matches!(refused, Err(Refused::NotJson(NotJson::Malformed))));
        }
        let refused = json::read_value(cx, 3, br#"{"a":1,"a":2"#, &mut findings);
        assert!(matches!(refused, Err(Refused::NotJson(NotJson::Malformed))));
        let failed = json::read(cx, program, Boundary::Query, 3, third, &mut findings);
        assert!(matches!(failed, Err(Refused::Fault(_))));
        as_expected(&mut findings);
        let sound = br#"{"a":1,"id":"2"}"#;
        assert!(json::read(cx, program, Body, 1, sound, &mut findings).is_ok());
        assert_eq!(ids(&mut findings), ["1", "2", "3"]);
        assert_eq!(findings.problems.len(), expected.len());
    });
}

// The limits of an input.

#[test]
fn an_input_may_open_only_so_many_fields() {
    let small = record(
        "Small",
        (0..50)
            .map(|i| opt(format!("f{i}"), T::Int))
            .collect::<Vec<_>>(),
    );
    let world = World::new([small], [list(named("Small"))]);
    let ty = list(named("Small"));
    let many = |n: usize| format!("[{}]", vec!["{}"; n].join(","));
    assert_eq!(read(&world, &ty, Body, many(2000)).codes(), []);
    let got = read(&world, &ty, Body, many(2100));
    assert_eq!(got.refused, Some(NotJson::TooManyFields));
    // What the program wrote itself it can read, however much it is.
    for boundary in [Row, Work, Topic] {
        assert_eq!(read(&world, &ty, boundary, many(2100)).codes(), []);
    }
}

#[test]
fn the_paths_that_are_told_may_only_be_so_long() {
    // One key of 32 KiB above a list: a path is paid for only if there is
    // something to tell at its end, or an `id` that may have no row.
    let key = "k".repeat(32 << 10);
    let of = |item: &str, n: usize| format!(r#"{{"{key}":[{}]}}"#, vec![item; n].join(","));
    let ints = map(T::Str, list(T::Int));
    assert_eq!(read_as(ints.clone(), Body, of("1", 5000)).codes(), []);
    assert_eq!(
        read_as(ints.clone(), Body, of("[]", 200)).codes().len(),
        200
    );
    let got = read_as(ints.clone(), Body, of("[]", 300));
    assert_eq!(got.refused, Some(NotJson::PathsTooLong));
    assert_eq!(read_as(ints, Work, of("[]", 300)).codes().len(), 300);
    let ids = map(T::Str, list(T::IdStr));
    assert_eq!(read_as(ids.clone(), Body, of(r#""a""#, 200)).ids.len(), 200);
    let got = read_as(ids.clone(), Body, of(r#""a""#, 300));
    assert_eq!(got.refused, Some(NotJson::PathsTooLong));
    assert_eq!(read_as(ids, Topic, of(r#""a""#, 300)).ids.len(), 300);
}

#[test]
fn what_is_told_of_a_key_and_of_its_value_is_paid_for_once() {
    // An entry whose key is an `id`, or too short, and whose value has
    // something to tell when it ends. Its path fits, but not twice.
    let key = "k".repeat(5 << 20);
    let too_few = list(T::Int).with([count(1, None)]);
    let of = |keys: &[&str]| {
        let entries: Vec<_> = keys.iter().map(|k| format!(r#""{k}":[]"#)).collect();
        format!("{{{}}}", entries.join(","))
    };
    let ids = map(T::IdStr, too_few.clone());
    let got = read_as(ids.clone(), Body, of(&[&key]));
    assert_eq!(got.codes(), [(&*key, "length")]);
    let short = map(T::Str.with([count(6 << 20, None)]), too_few);
    let got = read_as(short, Body, of(&[&key]));
    assert_eq!(got.codes(), [(&*key, "length"), (&*key, "length")]);
    // The same for a value that has no parts.
    let got = read_as(map(T::IdStr, T::Int), Body, of(&[&key]));
    assert_eq!(got.codes(), [(&*key, "type")]);
    // Two entries are two paths.
    let other = "l".repeat(5 << 20);
    let got = read_as(ids, Body, of(&[&key, &other]));
    assert_eq!(got.refused, Some(NotJson::PathsTooLong));
    // So are two lists below one entry, each told when it ends.
    let lists = map(T::Str, list(list(T::Int).with([count(1, None)])));
    let two = |inner: &str| format!(r#"{{"{key}":[{inner}]}}"#);
    let got = read_as(lists.clone(), Body, two("[],[1]"));
    assert_eq!(got.codes(), [(&*format!("{key}.0"), "length")]);
    let got = read_as(lists, Body, two("[],[]"));
    assert_eq!(got.refused, Some(NotJson::PathsTooLong));
    // What was told of an entry is not taken for the next one.
    let ids = map(T::IdStr, list(T::Int).with([count(1, None)]));
    let got = read_as(ids, Body, r#"{"a":[],"b":[1],"c":[]}"#);
    assert_eq!(got.codes(), [("a", "length"), ("c", "length")]);
}

#[test]
fn each_reason_to_refuse_has_a_text_of_its_own() {
    let all = [
        NotJson::Malformed,
        NotJson::TooDeep,
        NotJson::TooManyFields,
        NotJson::PathsTooLong,
    ];
    let texts = all.map(|r| r.to_string());
    for (i, text) in texts.iter().enumerate() {
        assert!(!text.is_empty());
        assert!(!texts[..i].contains(text));
    }
}
