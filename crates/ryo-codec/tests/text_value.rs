//! One value read from one text by a codec program: every type of §24.2, the
//! refinements, and what is told of an `id`.

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use ryo_codec::text::{Findings, Position, Subject, Unit, read};
use ryo_plan::codec::{Boundary, Check, Limit, Number};
use ryo_plan::id::PatternId;
use ryo_rt::layout::Scalar;

/// Reads `text` as a `ty`, as a segment of a path or a variable is.
fn one_in(world: &World, text: &str) -> Got {
    let program = match world.program(world.root(0)) {
        Ok(p) => p,
        Err(f) => panic!("{}", f.message),
    };
    let mut both = [Boundary::Path, Boundary::Environment].map(|boundary| {
        within_region_of(world, &program, |cx, program| {
            let mut findings = Findings::new();
            let position = Position::named(3, "it");
            let read = read(cx, program, boundary, text, &position, &mut findings);
            Got {
                refused: read.as_ref().err().map(|f| f.message.to_string()),
                value: read.ok().flatten().map(|v| show_value(&v)),
                problems: told(&mut findings.problems),
                ids: findings.ids.iter().map(show_id).collect(),
                ..Got::default()
            }
        })
    });
    assert_eq!(both[0], both[1]);
    std::mem::take(&mut both[0])
}

fn one(ty: T, text: &str) -> Got {
    one_in(&World::new(vec![], &[ty], vec![]), text)
}

#[track_caller]
fn good(ty: T, text: &str, value: &str) {
    assert_eq!(one(ty, text).good(), value, "{text:?}");
}

#[track_caller]
fn bad(ty: T, text: &str, codes: &[&str]) {
    let got = one(ty, text);
    assert_eq!((&got.refused, &got.value), (&None, &None), "{text:?}");
    let told: Vec<&str> = got.problems.iter().map(|p| p.1).collect();
    assert_eq!(told, codes, "{text:?}");
    assert!(got.problems.iter().all(|p| p.0 == "it"));
    assert_eq!(got.ids, []);
}

#[test]
fn every_type_with_a_form_is_read_24_2() {
    good(T::Bool, "true", "true");
    good(T::Int, "-12", "-12");
    good(T::Decimal, "1.50", "1500000000000000000e-18");
    good(T::Float, "2.5e3", "2500");
    good(T::Str, " é ", "\" é \"");
    good(T::Secret, " s ", "secret \" s \"");
    good(T::Path, "/a?b", "</a?b>");
    good(T::Url, "https://a", "<https://a>");
    good(T::Choice(vec!["a", "b"]), "b", "case 1");
    for (ty, text) in [
        (T::Date, "2024-02-29"),
        (T::Time, "2024-02-29T23:59:59.5+01:00"),
        (T::Duration, "-PT1.5S"),
        (T::Id("Note"), "note_01hz8y3n5q7r9t1v3w5x7z9adz"),
    ] {
        let got = one(ty, text);
        assert!(!got.good().is_empty(), "{text}");
    }
}

#[test]
fn nothing_is_removed_or_allowed_beyond_the_form_24_2() {
    for (ty, text) in [
        (T::Bool, "on"),
        (T::Bool, "1"),
        (T::Bool, "True"),
        (T::Bool, " true"),
        (T::Bool, ""),
        (T::Int, " 1"),
        (T::Int, "1 "),
        (T::Int, ""),
        (T::Int, "+1"),
        (T::Decimal, "1e3"),
        (T::Float, "1."),
        (T::Date, "2024-2-1"),
        (T::Time, "2024-02-29"),
        (T::Duration, "1h"),
        (T::Id("Note"), "tag_01hz8y3n5q7r9t1v3w5x7z9adz"),
        (T::Path, "//a"),
        (T::Url, "/a"),
        (T::Choice(vec!["a"]), "A"),
        (T::Int.null(), ""),
    ] {
        bad(ty, text, &["type"]);
    }
    good(T::Str, "", "\"\"");
    good(T::Str.null(), "", "\"\"");
}

#[test]
fn what_no_value_of_the_type_has_is_out_of_range() {
    bad(T::Int, "9223372036854775808", &["range"]);
    bad(T::Decimal, "0.0000000000000000001", &["range"]);
    bad(T::Float, "1e999", &["range"]);
    bad(T::Duration, "PT9999999999999H", &["range"]);
}

#[test]
fn a_type_without_a_text_is_a_fault() {
    let r = decl("R", [req("a", T::Str)]);
    let types = [
        T::Bytes,
        T::Json,
        T::Html,
        T::File,
        T::Str.list(),
        T::rec("R"),
    ];
    for ty in types {
        let world = World::new(vec![r.clone()], std::slice::from_ref(&ty), vec![]);
        let got = one_in(&world, "x");
        assert!(
            got.refused.is_some_and(|m| m.contains("no text form")),
            "{ty:?}"
        );
        assert_eq!(got.problems, []);
    }
}

#[test]
fn a_range_holds_its_bounds() {
    let ty = T::Int.with([within(1, 5)]);
    good(ty.clone(), "1", "1");
    good(ty.clone(), "5", "5");
    bad(ty.clone(), "0", &["range"]);
    bad(ty, "6", &["range"]);
    let below = |low, high| {
        let limit = Limit::Range {
            low,
            high,
            below: true,
        };
        [Check::Limit(limit)]
    };
    let ty = T::Float.with(below(
        Some(Number::Float(0f64.to_bits())),
        Some(Number::Float(1f64.to_bits())),
    ));
    good(ty.clone(), "0", "0");
    good(ty.clone(), "-0.0", "0");
    good(ty.clone(), "0.999", "0.999");
    bad(ty.clone(), "1", &["range"]);
    bad(ty, "-1e-300", &["range"]);
    let second = Number::Duration(1_000_000);
    let ty = T::Duration.with(below(None, Some(second)));
    assert!(one(ty.clone(), "PT0.999999S").value.is_some());
    bad(ty, "PT1S", &["range"]);
    let ty = T::Decimal.with(below(Some(Number::Decimal(5 * 10i128.pow(17))), None));
    good(ty.clone(), "0.5", "500000000000000000e-18");
    bad(ty, "0.499999999999999999", &["range"]);
}

#[test]
fn a_nan_lies_in_no_range() {
    let of = |low, high| {
        let limit = Limit::Range {
            low,
            high,
            below: false,
        };
        T::Float.with([Check::Limit(limit)])
    };
    bad(of(None, None), "NaN", &["range"]);
    bad(of(Some(Number::Float(0)), None), "NaN", &["range"]);
    bad(of(None, Some(Number::Float(0))), "NaN", &["range"]);
    good(of(None, None), "Infinity", "Infinity");
    good(T::Float, "NaN", "NaN");
}

#[test]
fn a_scale_is_that_of_the_value() {
    good(
        T::Decimal.with([scale(1)]),
        "1.50",
        "1500000000000000000e-18",
    );
    good(
        T::Decimal.with([scale(0)]),
        "2.000",
        "2000000000000000000e-18",
    );
    good(
        T::Decimal.with([scale(18)]),
        "0.000000000000000001",
        "1e-18",
    );
    bad(T::Decimal.with([scale(1)]), "1.51", &["range"]);
    bad(T::Decimal.with([scale(0)]), "-0.5", &["range"]);
    // Beyond 64 bits too.
    good(
        T::Decimal.with([scale(2)]),
        "100000.25",
        "100000250000000000000000e-18",
    );
    bad(T::Decimal.with([scale(2)]), "100000.251", &["range"]);
}

#[test]
fn a_length_counts_characters() {
    let ty = T::Str.with([count(2, Some(3))]);
    good(ty.clone(), "éé", "\"éé\"");
    good(ty.clone(), "😀😀😀", "\"😀😀😀\"");
    bad(ty.clone(), "é", &["length"]);
    bad(ty, "e\u{301}e\u{301}", &["length"]);
    good(T::Str.with([count(1, None)]), "a", "\"a\"");
    bad(T::Str.with([count(1, None)]), "", &["length"]);
    bad(T::Secret.with([count(8, None)]), "short", &["length"]);
}

#[test]
fn a_pattern_matches_the_whole_text() {
    let ty = T::Str.with([Check::Pattern(PatternId(1))]);
    let world = World::new(vec![], &[ty], vec![]).patterns(&["x", "[a-z]+"]);
    assert_eq!(one_in(&world, "abc").good(), "\"abc\"");
    for text in ["abc1", "1abc", "", "abc\n", "ABC"] {
        let got = one_in(&world, text);
        assert_eq!(got.codes(), [("it", "pattern")], "{text:?}");
    }
    let world = World::new(
        vec![],
        &[T::Str.with([Check::Pattern(PatternId(1))])],
        vec![],
    );
    let got = one_in(&world, "abc");
    assert!(got.refused.is_some_and(|m| m.contains("no such pattern")));
}

#[test]
fn all_checks_of_a_value_are_tried() {
    let ty = T::Str.with([
        Check::Pattern(PatternId(0)),
        count(4, None),
        count(0, Some(1)),
    ]);
    let world = World::new(vec![], &[ty], vec![]).patterns(&["[a-z]+"]);
    let got = one_in(&world, "12");
    assert_eq!(
        got.codes(),
        [("it", "length"), ("it", "length"), ("it", "pattern")]
    );
    let messages: Vec<&str> = got.problems.iter().map(|p| &*p.2).collect();
    assert_eq!(
        messages,
        [
            "This must have at least 4 characters.",
            "This must have at most 1 character.",
            "This does not have the right form."
        ],
        "in the order of the checks"
    );
}

#[test]
fn an_id_is_told_with_its_place() {
    let text = "note_01hz8y3n5q7r9t1v3w5x7z9adz";
    let got = one(T::Id("Note"), text);
    let (path, key, of) = &got.ids[0];
    assert_eq!((&**path, *of), ("it", table("Note").0));
    assert_eq!(key, got.good());
    let got = one(T::IdStr("Country"), " a b ");
    assert_eq!(got.good(), "\" a b \"");
    assert_eq!(
        got.ids,
        [("it".into(), "\" a b \"".into(), table("Country").0)]
    );
    let got = one(T::IdInt("Year").with([within(1, 9)]), "7");
    assert_eq!(got.ids, [("it".into(), "7".into(), table("Year").0)]);
    // One with a problem is not told.
    bad(T::IdInt("Year").with([within(1, 9)]), "70", &["range"]);
    bad(
        T::IdStr("Country").with([count(2, Some(2))]),
        "abc",
        &["length"],
    );
    assert_eq!(one(T::Str, "x").ids, []);
}

#[test]
fn the_subject_of_a_check_is_given_as_it_was_read() {
    // `Scalar` keeps the sign of a zero.
    let got = one(T::Float, "-0.0");
    assert_eq!(
        got.good(),
        show_value(&ryo_rt::abi::Value::Scalar(Scalar::Float(-0.0)))
    );
}

#[test]
fn the_subject_of_a_check_does_not_reach_a_log() {
    let shown = |s: Subject<'_>| format!("{s:?}");
    assert_eq!(shown(Subject::Text("hunter2")), "Text(7 bytes)");
    assert_eq!(shown(Subject::Scalar(Scalar::Int(3))), "Scalar(Int(3))");
    assert_eq!(shown(Subject::Count(2, Unit::Items)), "Count(2, Items)");
}

#[test]
fn ids_come_in_the_order_of_the_declaration_whatever_is_read_first() {
    let world = World::new(vec![], &[T::IdInt("Year")], vec![]);
    let program = world.program(world.root(0)).unwrap();
    within_region_of(&world, &program, |cx, program| {
        let mut findings = Findings::new();
        let list = Position::whole(1).field(0, "years");
        let member = |place, name| Position::whole(1).field(place, name);
        // The second input before the first, and the members of a record and
        // the elements of a list as they come.
        for (position, key) in [
            (member(2, "last"), "6"),
            (list.element("10"), "5"),
            (list.element("9"), "4"),
            (list.value(1), "3"),
            (list.value(0), "2"),
            (Position::named(0, "it"), "1"),
        ] {
            let read = read(cx, program, Boundary::Path, key, &position, &mut findings);
            assert!(read.unwrap().is_some());
        }
        let keys: Vec<String> = findings
            .ids_in_order()
            .iter()
            .map(|id| show_value(&id.key))
            .collect();
        assert_eq!(keys, ["1", "2", "3", "4", "5", "6"]);
    });
}
