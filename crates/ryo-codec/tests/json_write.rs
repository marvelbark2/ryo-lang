//! Writing JSON by a program: the bytes of each type of §24.3, the problem
//! document of §13.6, and values that another module writes, now or later.
#![forbid(unsafe_code)]

mod json_support;

use std::rc::Rc;

use json_support::*;
use ryo_codec::json;
use ryo_codec::text::{Code, Position, Problem, Problems};
use ryo_plan::codec::Boundary::{self, Body, Client, Message, Response, Row, Topic, Work};
use ryo_rt::abi::{FaultKind, Output, Value, WriteStep};
use ryo_rt::layout::Scalar;

#[track_caller]
fn gives(ty: &T, cases: &[(V, &str)]) {
    let world = World::new([], [ty.clone()]);
    for (v, json) in cases {
        for boundary in [Response, Body, Message, Client, Work, Topic, Row] {
            let place = format!("{ty:?} at {boundary:?}: {v:?}");
            assert_eq!(
                write(&world, ty, boundary, v).as_deref(),
                Ok(*json),
                "{place}"
            );
        }
    }
}

/// Writes a value and expects a fault of this kind, also in a row.
#[track_caller]
fn faults(ty: &T, kind: &str, values: &[V]) {
    let world = World::new([], [ty.clone()]);
    for v in values {
        for boundary in [Response, Row] {
            let fault = write(&world, ty, boundary, v).unwrap_err();
            assert!(fault.starts_with(kind), "{ty:?} {v:?}: {fault}");
        }
    }
}

// §24.3, the text of strings and the table.

#[test]
fn a_string_escapes_only_what_it_has_to() {
    let mut all: Vec<(String, String)> = Vec::new();
    for c in (0..0x20u8).map(char::from) {
        let short = match c {
            '\u{8}' => "\\b".to_owned(),
            '\u{c}' => "\\f".to_owned(),
            '\n' => "\\n".to_owned(),
            '\r' => "\\r".to_owned(),
            '\t' => "\\t".to_owned(),
            c => format!("\\u{:04x}", c as u32),
        };
        all.push((c.to_string(), short));
    }
    all.push(("\"".into(), "\\\"".into()));
    all.push(("\\".into(), "\\\\".into()));
    // These stay as they are.
    for same in [
        "/",
        "\u{7f}",
        "\u{80}",
        "\u{2028}\u{2029}",
        "é",
        "🎈",
        "<&>'",
    ] {
        all.push((same.into(), same.into()));
    }
    // Each at every place of texts up to some length, since a text is looked
    // at several bytes at a time.
    for (raw, escaped) in &all {
        for (before, after) in [
            (0, 0),
            (1, 0),
            (0, 1),
            (7, 0),
            (3, 9),
            (8, 8),
            (15, 2),
            (30, 40),
        ] {
            let (a, z) = ("a".repeat(before), "z".repeat(after));
            let v = text(format!("{a}{raw}{z}{raw}"));
            let json = format!("\"{a}{escaped}{z}{escaped}\"");
            assert_eq!(write_as(T::Str, v).unwrap(), json);
        }
    }
    assert_eq!(write_as(T::Str, text("")).unwrap(), "\"\"");
}

#[test]
fn a_text_of_any_length_is_written_whole() {
    for n in 0..70 {
        let s: String = ('a'..='z').cycle().take(n).collect();
        assert_eq!(write_as(T::Str, text(&s)).unwrap(), format!("\"{s}\""));
    }
}

#[test]
fn scalars_are_words_and_numbers() {
    gives(
        &T::Bool,
        &[(V::Bool(true), "true"), (V::Bool(false), "false")],
    );
    gives(
        &T::Int,
        &[
            (V::Int(0), "0"),
            (V::Int(-42), "-42"),
            (V::Int(9_007_199_254_740_991), "9007199254740991"),
            (V::Int(-9_007_199_254_740_991), "-9007199254740991"),
        ],
    );
    gives(
        &T::Float,
        &[
            (float(0.0), "0"),
            (float(-0.0), "0"),
            (float(1.0), "1"),
            (float(-0.1), "-0.1"),
            (float(1e21), "1e+21"),
            (float(1e-7), "1e-7"),
            (float(f64::MAX), "1.7976931348623157e+308"),
        ],
    );
}

#[test]
fn a_number_that_json_cannot_carry_is_a_fault() {
    let beyond = 9_007_199_254_740_992;
    let ints = [beyond, -beyond, i64::MAX, i64::MIN].map(V::Int);
    faults(&T::Int, "Encoding", &ints);
    let floats = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY].map(float);
    faults(&T::Float, "Encoding", &floats);
    // In a string they are no numbers: a key, and an `id`.
    let entry = (V::Int(i64::MIN), V::Bool(true));
    gives(
        &map(T::Int, T::Bool),
        &[(V::Map(vec![entry]), r#"{"-9223372036854775808":true}"#)],
    );
    gives(
        &T::IdInt,
        &[(text("9223372036854775807"), r#""9223372036854775807""#)],
    );
    // And the numbers of a `json` are what came.
    gives(
        &T::Json,
        &[(js("[9007199254740993,1e999]"), "[9007199254740993,1e999]")],
    );
}

#[test]
fn a_decimal_is_a_string_with_the_digits_of_its_scale() {
    gives(
        &T::Decimal,
        &[
            (dec("12.50"), r#""12.5""#),
            (dec("-3"), r#""-3""#),
            (dec("0"), r#""0""#),
            (dec("0.000000000000000001"), r#""0.000000000000000001""#),
        ],
    );
    let money = T::Decimal.with([scale(2)]);
    gives(
        &money,
        &[
            (dec("12.5"), r#""12.50""#),
            (dec("12"), r#""12.00""#),
            (dec("-0.01"), r#""-0.01""#),
            (dec("0"), r#""0.00""#),
        ],
    );
    gives(&T::Decimal.with([scale(0)]), &[(dec("7"), r#""7""#)]);
    let all = T::Decimal.with([scale(18)]);
    gives(&all, &[(dec("7"), r#""7.000000000000000000""#)]);
}

#[test]
fn bytes_are_base_64_with_padding() {
    gives(
        &T::Bytes,
        &[
            (V::Bytes(vec![]), r#""""#),
            (V::Bytes(vec![0]), r#""AA==""#),
            (V::Bytes(vec![0, 255]), r#""AP8=""#),
            (V::Bytes(vec![0xfb, 0xff, 0xbf]), r#""+/+/""#),
        ],
    );
}

#[test]
fn the_types_with_a_text_form_are_strings_of_it() {
    for (ty, form) in [
        (T::Date, "2024-02-29"),
        (T::Time, "2024-05-31T08:30:00.000000Z"),
        (T::Duration, "PT1H30M"),
        (T::Size, "extra_large"),
        (T::Id, "order_01hz8y3n5q7r9t1v3w5x7z9adz"),
        (T::IdInt, "-7"),
        (T::Path, "/docs/plan.txt"),
        (T::Url, "https://example.org/a?b=c"),
    ] {
        gives(&ty, &[(text(form), &format!("\"{form}\""))]);
    }
    // A key that is a text can have anything in it.
    gives(&T::IdStr, &[(text("a\"b\n"), r#""a\"b\n""#)]);
}

#[test]
fn an_enum_with_payloads_begins_with_the_name_of_the_case() {
    let pay = cases(
        "Pay",
        [
            ("cash", vec![]),
            (
                "card",
                vec![req("number", T::Str), opt("holder", null(T::Str))],
            ),
        ],
    );
    let world = World::new([pay], []);
    for (v, json) in [
        (V::Case(0, vec![]), r#"{"type":"cash"}"#),
        (
            V::Case(1, vec![text("12"), V::Absent]),
            r#"{"type":"card","number":"12"}"#,
        ),
        (
            V::Case(1, vec![text("12"), V::Null]),
            r#"{"type":"card","number":"12","holder":null}"#,
        ),
    ] {
        assert_eq!(
            write(&world, &named("Pay"), Response, &v).as_deref(),
            Ok(json)
        );
    }
}

#[test]
fn a_record_has_its_fields_in_the_order_of_the_declaration() {
    let fields = [
        req("z", T::Int),
        opt("gone", T::Int),
        req("none", null(T::Int)),
        opt("both", null(T::Int)),
        opt("maybe", null(T::Json)),
        req("a", named("In")),
        req("any", T::Json),
    ];
    let world = World::new([record("In", []), record("R", fields)], []);
    let empty = V::Fields(vec![]);
    let v = V::Fields(vec![
        V::Int(1),
        V::Absent,
        V::Null,
        V::Null,
        js("null"),
        empty,
        js("null"),
    ]);
    let json = r#"{"z":1,"none":null,"both":null,"maybe":null,"a":{},"any":null}"#;
    assert_eq!(
        write(&world, &named("R"), Response, &v).as_deref(),
        Ok(json)
    );
}

#[test]
fn the_order_is_that_of_the_program_and_not_of_the_value() {
    // One type, written in two ways: the objects of either are of both.
    let decls = [
        record(
            "Card",
            [req("title", T::Str), req("id", T::Int), opt("x", T::Int)],
        ),
        record(
            "Pick",
            [opt("x", T::Int), req("id", T::Int), req("title", T::Str)],
        ),
        record("Cards", [req("all", list(named("Card")))]),
        record("Picks", [req("all", list(named("Pick")))]),
    ];
    let world = World::new(decls, []);
    let pick = V::Fields(vec![V::Absent, V::Int(3), text("Tea")]);
    let picks = V::Fields(vec![V::List(vec![pick.clone(), pick.clone()])]);
    let as_card = r#"{"title":"Tea","id":3}"#;
    for (ty, v, by, json) in [
        ("Pick", &pick, "Card", as_card.to_owned()),
        (
            "Pick",
            &pick,
            "Pick",
            r#"{"id":3,"title":"Tea"}"#.to_owned(),
        ),
        (
            "Picks",
            &picks,
            "Cards",
            format!(r#"{{"all":[{as_card},{as_card}]}}"#),
        ),
    ] {
        let written = inside(&world, |cx, world, programs| {
            let v = make(cx, world, &named(ty), v);
            let program = world.program(&named(by));
            let step = json::write(cx, programs, program, Response, v, Output::new());
            written(cx, step).0
        });
        assert_eq!(written, Ok(json), "{ty} by {by}");
    }
}

#[test]
fn a_list_is_an_array_and_a_map_an_object_in_the_order_of_its_keys() {
    gives(
        &list(null(T::Int)),
        &[
            (V::List(vec![]), "[]"),
            (V::List(vec![V::Int(1), V::Null]), "[1,null]"),
        ],
    );
    let nested = list(list(T::Bool));
    let v = V::List(vec![
        V::List(vec![]),
        V::List(vec![V::Bool(true); 2]),
        V::List(vec![]),
    ]);
    gives(&nested, &[(v, "[[],[true,true],[]]")]);
    let entry = |k: V, n| (k, V::Int(n));
    // By the order of the key's type: numbers as numbers, cases as declared.
    gives(
        &map(T::Int, T::Int),
        &[(
            V::Map([10, 9, -1].map(|k| entry(V::Int(k), k)).into()),
            r#"{"-1":-1,"9":9,"10":10}"#,
        )],
    );
    gives(
        &map(T::Size, T::Int),
        &[(
            V::Map(
                ["extra_large", "large", "small"]
                    .map(|k| entry(text(k), 0))
                    .into(),
            ),
            r#"{"small":0,"large":0,"extra_large":0}"#,
        )],
    );
    gives(
        &map(T::Date, T::Int),
        &[(
            V::Map(vec![entry(text("2024-01-02"), 1)]),
            r#"{"2024-01-02":1}"#,
        )],
    );
    gives(
        &map(T::IdStr, T::Int),
        &[(V::Map(vec![entry(text("k"), 1)]), r#"{"k":1}"#)],
    );
    // A key is escaped as any string.
    gives(
        &map(T::Str, null(T::Int)),
        &[(
            V::Map(vec![(text("b\"\n"), V::Null), (text(""), V::Int(1))]),
            r#"{"":1,"b\"\n":null}"#,
        )],
    );
    // Others are no keys, also of an empty map.
    for key in [T::Decimal, T::Bool, T::Time, T::Float] {
        faults(&map(key, T::Int), "Internal", &[V::Map(vec![])]);
    }
}

#[test]
fn a_json_is_itself_with_its_members_in_order() {
    let v = js(r#" { "b" : [ 1.0, 1E3 ], "a" : { "\u0062" : "\u00e9\/", "B" : null } } "#);
    gives(
        &T::Json,
        &[(v, r#"{"a":{"B":null,"b":"é/"},"b":[1.0,1E3]}"#)],
    );
    gives(&T::Json, &[(js("null"), "null")]);
}

#[test]
fn null_is_null_whatever_the_type() {
    let named = null(list(T::Str));
    for ty in [
        null(T::Int),
        null(T::Json),
        null(T::Html),
        null(T::Bytes),
        named,
    ] {
        gives(&ty, &[(V::Null, "null")]);
    }
}

#[test]
fn a_secret_leaves_only_with_its_row() {
    let ty = T::Secret;
    let world = World::new([], [ty.clone()]);
    assert_eq!(
        write(&world, &ty, Row, &text("a \"b\"")).as_deref(),
        Ok(r#""a \"b\"""#)
    );
    for boundary in [Response, Body, Message, Client, Work, Topic] {
        let fault = write(&world, &ty, boundary, &text("hunter2")).unwrap_err();
        assert!(fault.starts_with("Internal"), "{boundary:?}: {fault}");
        assert!(!fault.contains("hunter2"));
    }
}

#[test]
fn a_value_that_is_not_of_the_program_is_a_fault() {
    let decls = [
        record("A", [req("a", T::Int)]),
        record("B", [req("b", T::Int)]),
        cases("C", [("one", vec![req("a", T::Int)])]),
        error("Gone", 410, []),
    ];
    let types = [
        T::Bool,
        T::Int,
        T::Decimal,
        T::Float,
        T::Str,
        T::Bytes,
        T::Json,
        T::Date,
        T::Size,
        T::Id,
        T::Path,
        T::Url,
        T::Slow,
        list(T::Int),
        map(T::Str, T::Int),
        named("A"),
        named("B"),
        named("C"),
        named("Gone"),
        T::AnyError,
    ];
    let values = [
        V::Bool(true),
        V::Int(1),
        dec("1"),
        float(1.0),
        text("s"),
        V::Bytes(vec![1]),
        js("1"),
        text("2024-01-01"),
        text("small"),
        text("order_01hz8y3n5q7r9t1v3w5x7z9adz"),
        text("/a"),
        text("https://example.org/"),
        V::Slow(0, End::Text),
        V::List(vec![V::Int(1)]),
        V::Map(vec![(text("k"), V::Int(1))]),
        V::Fields(vec![V::Int(1)]),
        V::Fields(vec![V::Int(1)]),
        V::Case(0, vec![V::Int(1)]),
        V::Fields(vec![]),
        V::Error("Gone".into(), vec![]),
    ];
    let roots: Vec<T> = types
        .iter()
        .filter(|t| !matches!(t, T::Named(_)))
        .cloned()
        .collect();
    let world = World::new(decls, roots);
    for (i, (ty, v)) in types.iter().zip(&values).enumerate() {
        for (j, by) in types.iter().enumerate() {
            let written = inside(&world, |cx, world, programs| {
                let v = make(cx, world, ty, v);
                let step = json::write(cx, programs, world.program(by), Response, v, Output::new());
                written(cx, step).0
            });
            // An error is also of the type that any error is of.
            let fits = i == j
                || (*by == T::AnyError && *ty == named("Gone"))
                || (*ty == T::AnyError && *by == named("Gone"));
            match written {
                Ok(json) => assert!(fits, "{ty:?} by {by:?}: {json}"),
                Err(fault) => {
                    assert!(!fits, "{ty:?} by {by:?}: {fault}");
                    assert!(fault.starts_with("Internal"), "{ty:?} by {by:?}: {fault}");
                }
            }
        }
    }
}

#[test]
fn an_output_keeps_what_it_had() {
    let world = World::new([], [T::Int]);
    let out = inside(&world, |cx, world, programs| {
        let out = Output::from(b"n = ".to_vec());
        let program = world.program(&T::Int);
        let step = json::write(
            cx,
            programs,
            program,
            Response,
            Value::Scalar(Scalar::Int(5)),
            out,
        );
        written(cx, step).0
    });
    assert_eq!(out.as_deref(), Ok("n = 5"));
}

#[test]
fn a_boundary_of_texts_has_no_json() {
    let world = World::new([], [T::Int]);
    let fault = write(&world, &T::Int, Boundary::Form, &V::Int(1)).unwrap_err();
    assert!(fault.starts_with("Internal"));
}

// §13.6: errors.

fn errors() -> World {
    let decls = [
        error(
            "OutOfStock",
            409,
            [
                req("sku", T::Str),
                req("message", T::Str),
                req("left", null(T::Int)),
                opt("hint", null(T::Str)),
            ],
        ),
        error("Gone", 410, []),
        error("Busy", 503, [req("by", T::Slow)]),
        record(
            "Report",
            [
                req("first", T::AnyError),
                req("others", list(null(T::AnyError))),
            ],
        ),
    ];
    World::new(decls, [T::AnyError])
}

#[test]
fn an_error_is_its_problem_document() {
    let world = errors();
    let of = |name: &str, values: Vec<V>| {
        write(&world, &named(name), Response, &V::Fields(values)).unwrap()
    };
    let stock =
        |message: &str, left, hint| of("OutOfStock", vec![text("A-1"), text(message), left, hint]);
    assert_eq!(
        stock("Only \"two\" left.", V::Int(2), text("Wait.")),
        concat!(
            r#"{"type":"urn:ryo:error:out_of_stock","title":"out of stock","status":409,"#,
            r#""detail":"Only \"two\" left.","sku":"A-1","left":2,"hint":"Wait."}"#
        )
    );
    // No detail without a message, and nothing that has no value.
    for hint in [V::Null, V::Absent] {
        assert_eq!(
            stock("", V::Null, hint),
            concat!(
                r#"{"type":"urn:ryo:error:out_of_stock","title":"out of stock","status":409,"#,
                r#""sku":"A-1"}"#
            )
        );
    }
    let gone = r#"{"type":"urn:ryo:error:gone","title":"gone","status":410}"#;
    assert_eq!(of("Gone", vec![]), gone);
}

#[test]
fn a_response_gives_an_error_its_instance() {
    let world = errors();
    let document = |instance: Option<&str>| {
        inside(&world, |cx, world, programs| {
            let values = vec![text("A-1"), text("No."), V::Null, V::Absent];
            let error = make(cx, world, &named("OutOfStock"), &V::Fields(values));
            let Value::Obj(error) = error else {
                panic!("an object")
            };
            let step = json::write_error(cx, programs, error, instance, Output::new());
            written(cx, step).0.unwrap()
        })
    };
    let begin = concat!(
        r#"{"type":"urn:ryo:error:out_of_stock","title":"out of stock","status":409,"#,
        r#""detail":"No.""#
    );
    assert_eq!(document(None), format!(r#"{begin},"sku":"A-1"}}"#));
    assert_eq!(
        document(Some("urn:ryo:request:\"7\"")),
        format!(r#"{begin},"instance":"urn:ryo:request:\"7\"","sku":"A-1"}}"#)
    );
}

#[test]
fn an_error_of_any_type_is_written_by_its_own() {
    let world = errors();
    let gone = || V::Error("Gone".into(), vec![]);
    let gone_json = r#"{"type":"urn:ryo:error:gone","title":"gone","status":410}"#;
    assert_eq!(
        write(&world, &T::AnyError, Response, &gone()).as_deref(),
        Ok(gone_json)
    );
    let stock = V::Error(
        "OutOfStock".into(),
        vec![text("B"), text(""), V::Int(0), V::Absent],
    );
    let report = V::Fields(vec![stock, V::List(vec![gone(), V::Null, gone()])]);
    let expected = format!(
        r#"{{"first":{{"type":"urn:ryo:error:out_of_stock","title":"out of stock","status":409,"sku":"B","left":0}},"others":[{gone_json},null,{gone_json}]}}"#
    );
    assert_eq!(
        write(&world, &named("Report"), Response, &report),
        Ok(expected)
    );
    // One that waits, in the middle of a list of them.
    let busy = V::Error("Busy".into(), vec![V::Slow(1, End::Text)]);
    let v = V::Fields(vec![busy, V::List(vec![gone()])]);
    let expected = format!(
        r#"{{"first":{{"type":"urn:ryo:error:busy","title":"busy","status":503,"by":"for json"}},"others":[{gone_json}]}}"#
    );
    assert_eq!(write(&world, &named("Report"), Response, &v), Ok(expected));
}

#[test]
fn problems_become_an_invalid_that_can_be_thrown() {
    let world = World::new(invalid_and_its_list(), []);
    let json = inside(&world, |cx, _, programs| {
        let mut problems = Problems::new();
        let at = Position::whole(0).field(0, "mail");
        problems.add(Problem::new(at, Code::Required));
        problems.add(Problem::new(Position::whole(0), Code::Type));
        let error = json::invalid(cx, &**programs, &mut problems).unwrap();
        let step = json::write_error(cx, programs, error, None, Output::new());
        written(cx, step).0.unwrap()
    });
    let begin = r#"{"type":"urn:ryo:error:invalid","title":"invalid","status":422,"errors":["#;
    assert!(json.starts_with(begin), "{json}");
    let first = r#"{"field":"mail","code":"required","message":""#;
    let second = r#"{"field":"","code":"type","message":""#;
    let (a, b) = (json.find(first).unwrap(), json.find(second).unwrap());
    assert!(a < b, "{json}");
    // An image without that error cannot throw it, nor one that has something
    // else by its name.
    let list_of = |of: T| req("errors", list(of));
    for invalid in [
        None,
        Some(error("Invalid", 422, [])),
        Some(error("Invalid", 422, [req("errors", T::Str)])),
        Some(error("Invalid", 422, [list_of(T::Str)])),
        Some(error("Invalid", 422, [opt("faults", T::Str)])),
        Some(error(
            "Invalid",
            422,
            [list_of(named("FieldError")), opt("more", T::Int)],
        )),
        Some(record("Invalid", [list_of(named("FieldError"))])),
    ] {
        let [field_error, _] = invalid_and_its_list();
        let shown = format!("{invalid:?}");
        let decls: Vec<Decl> = [field_error].into_iter().chain(invalid).collect();
        let world = World::new(decls, [T::Int]);
        inside(&world, |cx, _, programs| {
            let mut problems = Problems::new();
            problems.add(Problem::new(Position::whole(0), Code::Type));
            let made = json::invalid(cx, &**programs, &mut problems);
            assert!(
                made.is_err_and(|f| f.kind == FaultKind::Internal),
                "{shown}"
            );
        });
    }
}

#[test]
fn an_invalid_carries_every_code() {
    // Also those that no text can have by itself: a missing row, a value that
    // is taken, and what the program raises.
    let world = World::new(invalid_and_its_list(), []);
    let json = inside(&world, |cx, _, programs| {
        let mut problems = Problems::new();
        for code in Code::ALL.into_iter().rev() {
            let at = Position::whole(0).field(0, "seat");
            problems.add(Problem::new(at, code));
        }
        let error = json::invalid(cx, &**programs, &mut problems).unwrap();
        let step = json::write_error(cx, programs, error, None, Output::new());
        written(cx, step).0.unwrap()
    });
    let codes: Vec<_> = json
        .split(r#"{"field":""#)
        .skip(1)
        .map(|rest| rest.split(r#"","message""#).next().unwrap())
        .collect();
    let of_field = [
        "required",
        "type",
        "range",
        "length",
        "pattern",
        "unknown",
        "not_found",
        "unique",
        "custom",
    ];
    let mut expected = of_field.map(|c| format!(r#"seat","code":"{c}"#)).to_vec();
    // An invariant is the record's and no field's, so it comes at the end.
    expected.push(r#"","code":"require"#.into());
    assert_eq!(codes, expected);
}

#[test]
fn an_error_without_a_program_is_a_fault() {
    let world = errors();
    struct Nothing;
    impl<'r> ryo_codec::text::Image<'r> for Nothing {
        fn codec(&self, _: ryo_plan::id::CodecId) -> Option<&ryo_plan::codec::CodecPlan> {
            None
        }
        fn constant(&self, _: ryo_plan::id::ConstId) -> Option<Value<'r>> {
            None
        }
        fn function(&self, _: ryo_plan::id::FuncId) -> Option<ryo_rt::abi::Owned<'r>> {
            None
        }
    }
    impl<'r> json::Programs<'r> for Nothing {
        fn program(
            &self,
            _: &'r ryo_rt::desc::TypeDesc,
            _: ryo_rt::desc::Direction,
        ) -> Option<&'r ryo_codec::text::Program> {
            None
        }
        fn invalid(&self) -> Option<&'r ryo_rt::desc::TypeDesc> {
            None
        }
    }
    inside(&world, |cx, world, _| {
        let Value::Obj(gone) = make(cx, world, &named("Gone"), &V::Fields(vec![])) else {
            panic!("an object")
        };
        let none: Rc<dyn json::Programs<'_> + '_> = Rc::new(Nothing);
        let step = json::write_error(cx, &none, gone, None, Output::new());
        assert!(written(cx, step).0.unwrap_err().starts_with("Internal"));
    });
}

#[test]
fn an_error_by_the_program_of_another_is_a_fault() {
    // An image that mixes its programs up must not make one error out of the
    // name of one and the fields of another.
    let world = World::new([error("Gone", 410, []), error("Lost", 404, [])], []);
    struct Mixed(&'static ryo_codec::text::Program);
    impl<'r> ryo_codec::text::Image<'r> for Mixed {
        fn codec(&self, _: ryo_plan::id::CodecId) -> Option<&ryo_plan::codec::CodecPlan> {
            None
        }
        fn constant(&self, _: ryo_plan::id::ConstId) -> Option<Value<'r>> {
            None
        }
        fn function(&self, _: ryo_plan::id::FuncId) -> Option<ryo_rt::abi::Owned<'r>> {
            None
        }
    }
    impl<'r> json::Programs<'r> for Mixed {
        fn program(
            &self,
            _: &'r ryo_rt::desc::TypeDesc,
            _: ryo_rt::desc::Direction,
        ) -> Option<&'r ryo_codec::text::Program> {
            Some(self.0)
        }
        fn invalid(&self) -> Option<&'r ryo_rt::desc::TypeDesc> {
            None
        }
    }
    let world: &'static World = Box::leak(Box::new(world));
    inside(world, |cx, _, _| {
        let mixed: Rc<dyn json::Programs<'_> + '_> = Rc::new(Mixed(world.program(&named("Gone"))));
        for (name, fits) in [("Gone", true), ("Lost", false)] {
            let Value::Obj(error) = make(cx, world, &named(name), &V::Fields(vec![])) else {
                panic!("an object")
            };
            let step = json::write_error(cx, &mixed, error, None, Output::new());
            match written(cx, step).0 {
                Ok(json) => assert!(fits, "{name}: {json}"),
                Err(fault) => assert!(!fits && fault.starts_with("Internal"), "{fault}"),
            }
        }
    });
}

// Values that another module writes.

/// A map of lists of records with a value that a hook writes, and more after
/// it: `(waits, how it ends)` for each record.
fn with_hooks(all: &[(u8, End)]) -> (World, T, V) {
    let row = record(
        "Row",
        [req("n", T::Int), req("slow", T::Slow), req("z", T::Str)],
    );
    let ty = map(T::Str, list(named("Row")));
    let world = World::new([row], [ty.clone()]);
    let one = |(n, (waits, end)): (i64, &(u8, End))| {
        V::Fields(vec![V::Int(n), V::Slow(*waits, *end), text("after")])
    };
    let rows = (0..).zip(all).map(one).collect();
    let entries = vec![
        (text("a"), V::List(vec![])),
        (text("b"), V::List(rows)),
        (text("c"), V::List(vec![])),
    ];
    (world, ty, V::Map(entries))
}

/// Writes it, and says how often that waited.
fn run((world, ty, v): &(World, T, V), boundary: Boundary) -> (Result<String, String>, u32) {
    inside(world, |cx, world, programs| {
        let v = make(cx, world, ty, v);
        let step = json::write(cx, programs, world.program(ty), boundary, v, Output::new());
        written(cx, step)
    })
}

fn expected(n: usize, form: &str) -> String {
    let one = |i| format!(r#"{{"n":{i},"slow":"{form}","z":"after"}}"#);
    let rows: Vec<String> = (0..n).map(one).collect();
    format!(r#"{{"a":[],"b":[{}],"c":[]}}"#, rows.join(","))
}

#[test]
fn a_hook_writes_its_value_inside_of_all_others() {
    let ok = End::Text;
    let at_once = with_hooks(&[(0, ok), (0, ok)]);
    assert_eq!(run(&at_once, Response), (Ok(expected(2, "for json")), 0));
    // In a row it is asked for another form.
    assert_eq!(run(&at_once, Row), (Ok(expected(2, "for a column")), 0));
    let once = with_hooks(&[(0, ok), (1, ok), (0, ok)]);
    assert_eq!(run(&once, Response), (Ok(expected(3, "for json")), 1));
    // Twice for one value, and once for another.
    let more = with_hooks(&[(2, ok), (0, ok), (1, ok)]);
    assert_eq!(run(&more, Response), (Ok(expected(3, "for json")), 3));
    assert_eq!(run(&more, Row), (Ok(expected(3, "for a column")), 3));
}

#[test]
fn html_and_a_hook_alone_are_written_the_same() {
    for ty in [T::Html, T::Slow] {
        let world = World::new([], [ty.clone()]);
        for waits in 0..3 {
            let v = V::Slow(waits, End::Text);
            assert_eq!(
                write(&world, &ty, Response, &v).as_deref(),
                Ok(r#""for json""#)
            );
            assert_eq!(
                write(&world, &ty, Row, &v).as_deref(),
                Ok(r#""for a column""#)
            );
        }
    }
}

#[test]
fn a_hook_that_fails_ends_the_writing() {
    for waits in [0, 1, 2] {
        let v = with_hooks(&[(1, End::Text), (waits, End::Fault), (1, End::Text)]);
        let (written, waited) = run(&v, Response);
        assert_eq!(written, Err("Internal: the hook gave up".into()));
        assert_eq!(waited, 1 + u32::from(waits));
        // One that has no form after all is a defect of the program.
        let v = with_hooks(&[(waits, End::NoForm)]);
        assert!(run(&v, Response).0.unwrap_err().starts_with("Internal"));
        // Nothing would leave `"slow":` without a value, in a row as well.
        for boundary in [Response, Row] {
            let v = with_hooks(&[(1, End::Text), (waits, End::Nothing), (0, End::Text)]);
            let (written, waited) = run(&v, boundary);
            assert!(written.unwrap_err().starts_with("Internal"));
            assert_eq!(waited, 1 + u32::from(waits));
        }
    }
    // A type that nobody writes.
    let v = V::Null;
    assert_eq!(write_as(null(T::Mute), v).as_deref(), Ok("null"));
}

#[test]
fn a_writing_dropped_in_its_wait_gives_everything_back() {
    let all = with_hooks(&[(0, End::Text), (2, End::Text), (1, End::Text)]);
    let (world, ty, v) = &all;
    // `inside` sees to it that nothing is left. Before the first poll, after
    // it, and after going on into the second and the third wait.
    for gone_on in 0..3 {
        for polls in 0..2 {
            inside(world, |cx, world, programs| {
                let v = make(cx, world, ty, v);
                let program = world.program(ty);
                let mut step = json::write(cx, programs, program, Response, v, Output::new());
                for _ in 0..gone_on {
                    let next = finish(waiting(step).wait());
                    step = cx.go_on(next);
                }
                drop_after(waiting(step).wait(), polls);
            });
        }
    }
    // Also between the wait and going on.
    inside(world, |cx, world, programs| {
        let v = make(cx, world, ty, v);
        let step = json::write(cx, programs, world.program(ty), Response, v, Output::new());
        drop(finish(waiting(step).wait()));
    });
    // A step that is never waited for.
    inside(world, |cx, world, programs| {
        let v = make(cx, world, ty, v);
        let step = json::write(cx, programs, world.program(ty), Response, v, Output::new());
        assert!(matches!(step, WriteStep::Waiting(_)));
    });
}

#[test]
fn a_value_that_nobody_else_writes_never_waits() {
    let fields = [req("a", T::Json), req("b", list(map(T::Str, T::Bytes)))];
    let world = World::new([record("R", fields)], []);
    let entry = (text("k"), V::Bytes(vec![1]));
    let v = V::Fields(vec![js("[1]"), V::List(vec![V::Map(vec![entry])])]);
    let (json, waits) = run(&(world, named("R"), v), Response);
    assert_eq!(json.as_deref(), Ok(r#"{"a":[1],"b":[{"k":"AQ=="}]}"#));
    assert_eq!(waits, 0);
}

#[test]
fn a_value_of_any_depth_is_written() {
    // A type that lies in itself. Neither making nor writing uses the stack of
    // the thread for its depth.
    on_little_stack(|| {
        let (world, depth) = (World::new([tree_decl()], []), 100_000);
        let written = inside(&world, |cx, world, programs| {
            let program = world.program(&named("Tree"));
            let tree = tree(cx, world, depth);
            let step = json::write(cx, programs, program, Response, tree, Output::new());
            written(cx, step).0.unwrap()
        });
        assert!(written == tree_json(depth));
    });
}
