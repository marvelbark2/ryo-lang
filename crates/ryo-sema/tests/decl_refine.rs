//! Refinements: the conditions of each base, their literals and numbers
//! (§5.5, §2.6).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{accepted, refused, solve};

#[track_caller]
fn gives(written: &str, ty: &str) {
    let text = format!(
        "type Count = int
type Small = int(1..9)
type Smaller = Small(2..)
type List = [int](1..)
type Many<T> = [T](1..3)
type Given = {written}
"
    );
    assert_eq!(accepted(&text).contents("Given"), ty, "{written}");
}

/// Checks that a type is refused with one rule at a piece of it, and what is
/// left of it.
#[track_caller]
fn refuses(written: &str, rule: &str, at: &str, left: &str) {
    let text = format!("type Bird {{ ring: int }}\ntype Given = {written}\n");
    let solved = solve(&text);
    assert_eq!(
        solved.all_reports().len(),
        1,
        "{written}: {:#?}",
        solved.all_reports()
    );
    assert_eq!(solved.reports(), [format!("{rule} at `{at}`")], "{written}");
    assert_eq!(solved.contents("Given"), left, "{written}");
    assert_eq!(solve(&text).broken(), [""; 0]);
}

#[test]
fn ranges_of_numbers() {
    gives("int(1..9)", "int(1..9)");
    gives("int(..9)", "int(..9)");
    gives("int(1..)", "int(1..)");
    gives("int(-3..<3)", "int(-3..<3)");
    gives("int(..<3)", "int(..<3)");
    gives("int(1kb..2mb)", "int(1024..2097152)");
    gives("int(0x10..0b11_11_11)", "int(16..63)");
    gives("int(5..5)", "int(5..5)");
    gives("decimal(1.5..2)", "decimal(1.5..2.0)");
    gives("decimal(-1..)", "decimal(-1.0..)");
    gives("float(0.5..1f)", "float(0.5f..1.0f)");
    gives("float(-1..)", "float(-1.0f..)");
    gives("duration(1s..2m)", "duration(1000000us..120000000us)");
    gives("duration(-1s..)", "duration(-1000000us..)");
}

#[test]
fn counts() {
    gives("str(1..80)", "str(1..80)");
    gives("str(..<80)", "str(..<80)");
    gives("str(0..0)", "str(0..0)");
    gives("bytes(1..)", "bytes(1..)");
    gives("[int](1..)", "[int](1..)");
    gives("[str(1..)](..3)", "[str(1..)](..3)");
    gives("map<str, int>(1..4)", "map<str, int>(1..4)");
}

#[test]
fn scales_and_patterns() {
    gives("decimal(scale: 0)", "decimal(scale: 0)");
    gives("decimal(scale: 18)", "decimal(scale: 18)");
    gives("decimal(scale: 2, 0..)", "decimal(scale: 2, 0.0..)");
    gives("decimal(0.., scale: 2)", "decimal(0.0.., scale: 2)");
    gives("str(re\"[a-z]+\")", "str(re\"[a-z]+\")");
    gives("str(re\"a+\", 1..3)", "str(re\"a+\", 1..3)");
    gives("str(1..3, re\"a+\")", "str(1..3, re\"a+\")");
}

#[test]
fn conditions_on_a_named_type_stand_apart_from_its_own() {
    gives("Small(2..)", "Small(2..)");
    gives("Smaller(..5)", "Smaller(..5)");
    gives("Count(1..)", "Count(1..)");
    gives("List(..5)", "List(..5)");
    gives("Many<str>(2..)", "Many<str>(2..)");
    gives("Label(1..)", "Label(1..)");
}

#[test]
fn an_empty_range() {
    refuses("int(2..1)", "R-5.5-T1-1", "2..1", "int");
    refuses("int(2..<2)", "R-5.5-T1-1", "2..<2", "int");
    refuses("int(1..<)", "R-5.5-T1-1", "1..<", "int");
    refuses("decimal(1.5..1)", "R-5.5-T1-1", "1.5..1", "decimal");
    refuses("float(1..<1f)", "R-5.5-T1-1", "1..<1f", "float");
    refuses("duration(1m..59s)", "R-5.5-T1-1", "1m..59s", "duration");
    refuses("str(3..2)", "R-5.5-T1-3", "3..2", "str");
    refuses("str(..<0)", "R-5.5-T1-3", "..<0", "str");
    refuses("str(1..<)", "R-5.5-T1-3", "1..<", "str");
    refuses("bytes(3..2)", "R-5.5-T1-5", "3..2", "bytes");
    refuses("[int](3..2)", "R-5.5-T1-6", "3..2", "[int]");
    refuses("map<int, int>(..<0)", "R-5.5-T1-6", "..<0", "map<int, int>");
}

#[test]
fn a_range_that_leaves_nothing_of_the_type_before_it() {
    refused(
        "type A = int(5..)
type B = A(^..4)
type C = A(^..<5)
type D = A(..5)
type E = D(^6..)
type F = [int](2..)
type G = F(^..1)
type H = B(1..)
type I = [A(^..1)]
",
        &[
            "R-5.5-T1-1",
            "R-5.5-T1-1",
            "R-5.5-T1-1",
            "R-5.5-T1-6",
            "R-5.5-T1-1",
        ],
    );
}

#[test]
fn a_condition_of_another_base() {
    refuses("int(scale: 2)", "R-5.5-T1-2", "scale: 2", "int");
    refuses("str(scale: 2)", "R-5.5-T1-2", "scale: 2", "str");
    refuses("bool(scale: 2)", "R-5.5-T1-2", "scale: 2", "bool");
    refuses("int(re\"a\")", "R-5.5-T1-4", "re\"a\"", "int");
    refuses("bytes(re\"a\")", "R-5.5-T1-4", "re\"a\"", "bytes");
    refuses("[str](re\"a\")", "R-5.5-T1-4", "re\"a\"", "[str]");
    refuses("bool(1..)", "R-5.5-P1", "1..", "bool");
    refuses("time(1..)", "R-5.5-P1", "1..", "time");
    refuses("json(1..)", "R-5.5-P1", "1..", "json");
    refuses("Bird(1..)", "R-5.5-P1", "1..", "Bird");
    refuses("Weekday(1..)", "R-5.5-P1", "1..", "Weekday");
    refuses("Path(1..)", "R-5.5-P1", "1..", "Path");
    refused("type A<T> = T(^1..)\n", &["R-5.5-P1"]);
    refused("type A = int?\ntype B = A(^1..)\n", &["R-5.5-P1"]);
}

#[test]
fn a_label_that_is_no_condition() {
    refuses("int(size: 2)", "R-5.5-P1", "size", "int");
    refuses(
        "decimal(places: 2, 1..)",
        "R-5.5-P1",
        "places",
        "decimal(1.0..)",
    );
}

#[test]
fn two_conditions_of_one_kind() {
    refuses("int(1.., ..5)", "R-5.5-T1-1", "..5", "int(1..)");
    refuses("str(1.., ..5)", "R-5.5-T1-3", "..5", "str(1..)");
    refuses("bytes(1.., ..5)", "R-5.5-T1-5", "..5", "bytes(1..)");
    refuses("[int](1.., ..5)", "R-5.5-T1-6", "..5", "[int](1..)");
    refuses(
        "decimal(scale: 1, scale: 2)",
        "R-5.5-T1-2",
        "scale: 2",
        "decimal(scale: 1)",
    );
    refuses(
        "str(re\"a\", re\"b\")",
        "R-5.5-T1-4",
        "re\"b\"",
        "str(re\"a\")",
    );
}

#[test]
fn the_scale_is_a_number_from_0_to_18() {
    for wrong in [
        "19",
        "-1",
        "1.5",
        "2kb",
        "1 + 1",
        "99999999999999999999",
        "\"2\"",
    ] {
        let written = format!("decimal(scale: {wrong}, 1..)");
        refuses(&written, "R-5.5-T1-2", wrong, "decimal(1.0..)");
    }
    // A name that is not there has its report.
    refused("type A = decimal(scale: ^nope)\n", &["R-4.4-2"]);
    refused("let n = 2\ntype A = decimal(scale: ^n)\n", &["R-5.5-T1-2"]);
}

#[test]
fn literals_of_the_wrong_sort() {
    refuses("int(1.5..)", "R-5.5-1", "1.5", "int");
    refuses("int(1f..)", "R-5.5-1", "1f", "int");
    refuses("int(1s..)", "R-5.5-1", "1s", "int");
    refuses("decimal(1f..)", "R-5.5-1", "1f", "decimal");
    refuses("decimal(1kb..)", "R-5.5-1", "1kb", "decimal");
    refuses("decimal(..1s)", "R-5.5-1", "1s", "decimal");
    refuses("float(1kb..)", "R-5.5-1", "1kb", "float");
    refuses("float(1s..)", "R-5.5-1", "1s", "float");
    refuses("duration(1..)", "R-5.5-1", "1", "duration");
    refuses("duration(1kb..)", "R-5.5-1", "1kb", "duration");
    refuses("str(-1..)", "R-5.5-1", "-1", "str");
    refuses("str(1kb..)", "R-5.5-1", "1kb", "str");
    refuses("bytes(1.0..)", "R-5.5-1", "1.0", "bytes");
    refuses("[int](..-1)", "R-5.5-1", "-1", "[int]");
}

#[test]
fn numbers_that_are_too_large() {
    gives(
        "int(-9223372036854775807..9223372036854775807)",
        "int(-9223372036854775807..9223372036854775807)",
    );
    refuses(
        "int(9223372036854775808..)",
        "R-2.6-1",
        "9223372036854775808",
        "int",
    );
    // The sign is not a part of the number.
    refuses(
        "int(-9223372036854775808..)",
        "R-2.6-1",
        "9223372036854775808",
        "int",
    );
    refuses(
        "int(..0x8000_0000_0000_0000)",
        "R-2.6-1",
        "0x8000_0000_0000_0000",
        "int",
    );
    refuses(
        "str(99999999999999999999..)",
        "R-2.6-1",
        "99999999999999999999",
        "str",
    );
    refuses(
        "decimal(0.1234567890123456789..)",
        "R-2.6-2",
        "0.1234567890123456789",
        "decimal",
    );
    refuses(
        "decimal(..999999999999999999999.0)",
        "R-2.6-2",
        "999999999999999999999.0",
        "decimal",
    );
    refuses(
        "duration(200000000d..)",
        "R-2.6-4",
        "200000000d",
        "duration",
    );
    refuses("int(..99999999999gb)", "R-2.6-5", "99999999999gb", "int");
}

#[test]
fn a_mistake_in_the_base_is_the_only_one() {
    refused(
        "type A = ^Nope(1..)
type B = ^Nope(scale: 99, re\"a\")
type C = ^void(1..)
",
        &["R-4.4-2", "R-4.4-2", "R-5.1-P3"],
    );
}

#[test]
fn a_refined_record_is_one_with_invariants() {
    let mut solved = accepted(
        "type Span { from: int, to: int
  require from <= to else \"backwards\"
}
type Days = Span
",
    );
    assert_eq!(
        solved.contents("Span"),
        "{ from: int, to: int } require \"backwards\""
    );
    let days = solved.ty("Days");
    let base = solved.types().base(days);
    assert_eq!(solved.show(base), "{ from: int, to: int }");
}

#[test]
fn an_excluded_bound_stays_excluded() {
    refused(
        "type A = int(..<5)
type B = A(^5..5)
type C = A(^5..)
type D = A(..5)
type E = D(^5..)
type F = A(4..5)
",
        &["R-5.5-T1-1"; 3],
    );
}

#[test]
fn void_takes_neither_conditions_nor_arguments() {
    refused(
        "fn f() -> ^void(1..) { }
fn g() -> ^void<int> { }
",
        &["R-5.1-P3", "R-5.9-2"],
    );
}

#[test]
fn a_size_is_a_bound_of_a_number_alone() {
    // It denotes an `int`; a count of bytes is written as one.
    gives("bytes(1024..20480)", "bytes(1024..20480)");
    gives("int(1kb..20mb)", "int(1024..20971520)");
    refuses("bytes(1kb..)", "R-5.5-1", "1kb", "bytes");
}
