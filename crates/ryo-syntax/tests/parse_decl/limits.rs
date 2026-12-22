//! Sizes (§1.4): the counts that must be supported, and a time that is linear
//! in the text for every loop of the declarations and the types.

use crate::common::check::{errors, parse_file};
use ryo_syntax::SyntaxKind as K;
use std::time::{Duration, Instant};

/// §1.4: at least 255 parameters, fields and cases. More are read as well.
#[test]
fn there_may_be_many_parameters_fields_and_cases() {
    for n in [255, 256, 1_000, 70_000] {
        for (before, one, after, kind) in [
            ("fn f(", "a: int, ", ") {}", K::PARAM),
            ("error A(", "a: int, ", ") -> 400", K::PARAM),
            ("get \"/\"(", "a: int, ", ") => b", K::ROUTE_PARAM),
            ("type A {", "a: int, ", "}", K::FIELD),
            ("type A = {", "a: int, ", "}", K::FIELD),
            ("table A {", "a: int, ", "}", K::COLUMN),
            ("enum A {", "a, ", "}", K::CASE),
        ] {
            let parse = parse_file(&format!("{before}{}{after}", one.repeat(n)));
            assert_eq!(errors(&parse), [], "{n} times {one:?} after {before:?}");
            let found = parse
                .syntax()
                .descendants()
                .filter(|node| node.kind() == kind)
                .count();
            assert_eq!(found, n, "{before:?}");
        }
    }
}

const MIB: usize = 1 << 20;

/// Parses 1 MiB of `one` between `before` and `after`. A step that looked at
/// all the text before it, or after it, for each `one` would take hours.
fn one_mib(before: &str, one: &str, after: &str) -> Vec<(&'static str, String)> {
    let text = format!("{before}{}{after}", one.repeat(MIB / one.len()));
    let begun = Instant::now();
    let parse = parse_file(&text);
    let took = begun.elapsed();
    assert!(
        took < Duration::from_secs(20),
        "{one:?} after {before:?}: {took:?}"
    );
    assert!(parse.syntax().full_text() == text, "the text is kept");
    errors(&parse)
}

/// Asserts that 1 MiB of each repeated construct is read without an error, in
/// a time that is linear in the text.
fn linear(table: &[(&str, &str, &str)]) {
    for (before, one, after) in table {
        let found = one_mib(before, one, after);
        assert!(
            found.is_empty(),
            "{one:?} after {before:?}: {}",
            found.len()
        );
    }
}

#[test]
fn a_long_program_takes_linear_time() {
    linear(&[
        ("", "use a\n", ""),
        ("", ";", ""),
        ("", "/// a\n", "use a"),
        ("", "pub type A = int;", ""),
        ("", "use a.{ B, c }\n", ""),
    ]);
}

#[test]
fn a_long_header_takes_linear_time() {
    linear(&[
        ("use a", ".a", ""),
        ("use a.{", "a, ", "}"),
        ("get \"/\" => a", ".a", ""),
        ("type A<T", ", T", "> = int"),
        ("error A(", "a: int, ", ") -> 400"),
        ("get \"/\"(", "a: int, ", ") => a"),
    ]);
}

#[test]
fn a_long_body_takes_linear_time() {
    linear(&[
        ("type A {", "a: int\n", "}"),
        ("type A {", "...A, ", "}"),
        ("enum A {", "a\n", "}"),
        ("enum A {", "a(b: int), ", "}"),
        ("table A {", "a: int\n", "}"),
        ("table A {", "index(a), ", "}"),
        ("table A { a: int", " key", "}"),
        ("table A { a: int", " via A", "}"),
        ("table A { index(a", ", a", ") }"),
    ]);
}

#[test]
fn a_long_service_takes_linear_time() {
    linear(&[
        ("group {", "get \"/\" => a\n", "}"),
        ("group {", "group {}\n", "}"),
        ("group {", ";", "}"),
        ("client a {", "fn a() = get \"/\"\n", "}"),
        ("", "on A => a\n", ""),
    ]);
}

#[test]
fn a_long_type_takes_linear_time() {
    linear(&[
        ("type A = ", "a.", "B"),
        ("type A = B<C", ", C", ">"),
        ("type A = B(1..", ", 1..", ")"),
        ("type A = B(", "-1..<-2, ", "1..)"),
        ("type A = {", "a: int, ", "}"),
        ("type A = (B", ", B", ") -> int"),
        ("type A = B.{", "a, ", "}"),
        ("type A = B.{", "a.{ b }, ", "}"),
    ]);
}

/// The same for text that is wrong, where the parser looks ahead or skips.
fn linear_when_wrong(table: &[(&str, &str, &str)]) {
    for (before, one, after) in table {
        let found = one_mib(before, one, after);
        assert!(!found.is_empty(), "{one:?} after {before:?} is wrong");
    }
}

#[test]
fn a_long_row_of_wrong_items_takes_linear_time() {
    linear_when_wrong(&[
        ("", "a ", ""),
        ("", "a\n", ""),
        ("", "pub ", ""),
        ("", "pub\n", ""),
        ("", "cached ", ""),
        ("", "cached\n", ""),
        ("", "myName\n", ""),
        ("", ")", ""),
        ("", "{}", ""),
    ]);
}

#[test]
fn a_long_row_of_wrong_types_takes_linear_time() {
    linear_when_wrong(&[
        ("", "type A = \n", ""),
        ("", "type A = a.{ B }\n", ""),
        ("", "use a. { b }\n", ""),
        ("use a", "..", ""),
        ("type A = ", "myName.", "B"),
        ("type A = B<", "C ", ">"),
        ("type A = B<", "C\n", ""),
        ("fn f(", "a ", ") {}"),
        ("", "type A = (myType)\n", ""),
    ]);
}

#[test]
fn a_long_row_of_wrong_members_takes_linear_time() {
    linear_when_wrong(&[
        ("type A {", "require ", "}"),
        ("type A {", "b ", "}"),
        ("type A {", "B\n", "}"),
        ("type A {", "b b: int\n", "}"),
        ("client a {", "fn b() = \"c\"\n", "}"),
        ("", "cached type A = B<C>\n", ""),
        ("table A {", "index ", "}"),
        ("table A {", "index\n", "}"),
        ("table A {", "policy a = ", "}"),
        ("group {", "pub ", "}"),
        ("group {", "pub get\n", "}"),
        ("group {", "a\n", "}"),
        ("client a {", "fn\n", "}"),
    ]);
}
