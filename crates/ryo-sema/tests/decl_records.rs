//! Records: presence, defaults, spreads and invariants (§5.4).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{World, accepted, refused, solve};

#[test]
fn fields_keep_their_order_presence_and_defaults() {
    let solved = accepted(
        "type Bird { ring: int, name?: str, tame: bool = false, seen: { at: time, by?: str } }
",
    );
    assert_eq!(
        solved.contents("Bird"),
        "{ ring: int, name?: str, tame: bool = Bird.tame, seen: { at: time, by?: str } }"
    );
    assert_eq!(solved.sites(), ["Bird.tame at `false`"]);
}

#[test]
fn an_optional_field_has_its_type_without_null() {
    let solved = accepted("type A { a?: str?, b?: str }\n");
    assert_eq!(solved.contents("A"), "{ a?: str?, b?: str }");
}

#[test]
fn what_may_be_absent_takes_no_value_of_its_own() {
    let solved = refused(
        "type A { a?: int = ^3, b: { c?: int = ^f() }, d: int = 1 }
fn f() -> int { 1 }
fn g(x: { y?: int = ^1 }) { }
",
        &["R-5.4-3"; 3],
    );
    assert_eq!(
        solved.contents("A"),
        "{ a?: int, b: { c?: int }, d: int = A.d }"
    );
    assert_eq!(solved.sites(), ["A.d at `1`"]);
}

#[test]
fn a_field_named_twice() {
    let solved = refused(
        "type A { a: int, ^a: Nope2, b: { c: int, ^c: str = \"\" }, ^a?: str }
type Nope2 = int
let x: { a: int, ^a: int } = { a: 1 }
",
        &["R-5.4-5"; 4],
    );
    assert_eq!(solved.contents("A"), "{ a: int, b: { c: int } }");
    assert_eq!(solved.sites(), [""; 0]);
    assert!(!solved.answers.is_incomplete(solved.def("A")));
    let related = solved.diagnostics[0].related();
    assert_eq!(solved.text(related[0].span), "a");
    assert_eq!(related[0].span.start(), 9);
}

#[test]
fn a_mistake_in_the_type_of_a_field_named_twice_is_said() {
    refused(
        "type A { a: int, ^a: ^Nope }\ntype B { a: int, ^a: [^void] }\n",
        &["R-5.4-5", "R-4.4-2", "R-5.4-5", "R-5.1-P3"],
    );
}

#[test]
fn a_spread_brings_fields_with_presence_and_default() {
    let solved = accepted(
        "type Base { a: int = 1, b?: str
  require a > 0 else \"small\"
}
type A { x: int, ...Base, y: int }
type Named = Base
type B { ...Named }
type C { ...Page<int> }
type D { ...Base.{ b } }
type E { ...{ q: int = 2, r: str } }
type F<T> { ...Page<T>, one: T }
type G { ...F<Base> }
type H { ...A, z: int }
type I { ...Money }
",
    );
    let base = "a: int = Base.a, b?: str";
    assert_eq!(
        solved.contents("A"),
        format!("{{ x: int, {base}, y: int }}")
    );
    assert_eq!(solved.contents("B"), format!("{{ {base} }}"));
    assert_eq!(solved.contents("C"), "{ items: [int], next: str? }");
    assert_eq!(solved.contents("D"), "{ b?: str }");
    assert_eq!(solved.contents("E"), "{ q: int = E.q, r: str }");
    assert_eq!(
        solved.contents("F"),
        "{ items: [F.T], next: str?, one: F.T }"
    );
    assert_eq!(
        solved.contents("G"),
        "{ items: [Base], next: str?, one: Base }"
    );
    assert_eq!(
        solved.contents("H"),
        format!("{{ x: int, {base}, y: int, z: int }}")
    );
    assert_eq!(solved.contents("I"), "{ cents: int }");
}

#[test]
fn a_spread_of_a_row_has_its_id() {
    let solved = accepted(
        "table Hut { name: str, near: Hut2?, birds: [Hut2] via home }
table Hut2 { home: Hut }
type A { ...Hut, x: int }
",
    );
    assert_eq!(
        solved.contents("A"),
        "{ id: id<Hut>, name: str, near: id<Hut2>?, x: int }"
    );
}

#[test]
fn a_spread_of_what_has_no_fields() {
    let solved = refused(
        "type Bird { ring: int }
type Maybe = Bird?
enum Rank { low }
error Lost(a: int) -> 404
type A<T> { ...^Maybe, ...^Rank, ...^Lost, ...^T, ...^int, ...^[Bird], ...^Bird?, x: int }
type B { ...^() -> int }
type C { ...^Path }
type D { ...Bird(^1..) }
",
        &[
            "R-5.4-5", "R-5.4-5", "R-5.4-5", "R-5.4-5", "R-5.4-5", "R-5.4-5", "R-5.4-5", "R-5.4-5",
            "R-5.4-5", "R-5.5-P1",
        ],
    );
    assert_eq!(solved.contents("A"), "{ x: int }");
    assert!(solved.answers.is_incomplete(solved.def("A")));
}

#[test]
fn a_spread_that_meets_a_name_is_left_out_whole() {
    let solved = refused(
        "type Base { a: int, b: int, c: int }
type A { b: str, c: str, ...^Base, d: int }
type B { ...Base, ...^Base }
type C { ...A }
",
        &["R-5.4-5"; 2],
    );
    assert_eq!(solved.contents("A"), "{ b: str, c: str, d: int }");
    assert_eq!(solved.contents("B"), "{ a: int, b: int, c: int }");
    let said = solved.diagnostics[0].message();
    assert!(
        said.contains("`b`") && said.contains("`c`") && !said.contains("`a`"),
        "{said}"
    );
    // What takes fields from an incomplete one is incomplete too.
    for name in ["A", "B", "C"] {
        assert!(solved.answers.is_incomplete(solved.def(name)), "{name}");
    }
    assert!(!solved.answers.is_incomplete(solved.def("Base")));
}

#[test]
fn a_field_that_meets_a_name_of_an_earlier_spread_is_left_out() {
    let solved = refused(
        "type Base { a: int, b: int }
type A { ...Base, ^a: str = \"x\", c: int }
",
        &["R-5.4-5"],
    );
    assert_eq!(solved.contents("A"), "{ a: int, b: int, c: int }");
    assert_eq!(solved.sites(), [""; 0]);
}

#[test]
fn a_spread_with_a_mistake_is_silent_about_the_rest() {
    let solved = refused(
        "type A { ...^Nope, x: int }
type B { ...A, y: int }
type C = B.{ zz, y }
type D { a: ^Nope }
type E { ...D }
",
        &["R-4.4-2", "R-4.4-2"],
    );
    assert_eq!(solved.contents("B"), "{ x: int, y: int }");
    assert_eq!(solved.contents("C"), "{ zz: <error>, y: int }");
    for (name, incomplete) in [("A", true), ("B", true), ("D", false), ("E", false)] {
        assert_eq!(
            solved.answers.is_incomplete(solved.def(name)),
            incomplete,
            "{name}"
        );
    }
}

#[test]
fn a_default_that_names_a_sibling() {
    refused("type A { a: int, b: int = ^a }\n", &["R-4.4-2"]);
    // It means the outer thing here.
    accepted("let a = 3\ntype A { a: int, b: int = a }\n");
}

#[test]
fn invariants_have_a_site_and_a_message() {
    let solved = accepted(
        "type Span { from: int, to: int
  require from <= to else \"from \\\"a\\\" to b\"
  require from > 0 else \"small\"
}
",
    );
    assert_eq!(
        solved.contents("Span"),
        "{ from: int, to: int } require \"from \\\"a\\\" to b\" require \"small\""
    );
    assert_eq!(
        solved.sites(),
        [
            "Span.require at `from <= to`",
            "Span.require~2 at `from > 0`"
        ]
    );
}

#[test]
fn open_names_beside_a_spread() {
    let solved = accepted(
        "use std.random
type Base { a: int, f: (int) -> bool }
type A { ...Base
  x: int
  require ^a > 1 && ^f(x) && ^g(^a) else \"\"
  require ^random.^int(1, 2) > ^limit && ^len(\"a\") > ^std.^random.^int(1, 2) else \"\"
  require [^a].map(q => q + ^a) == [^x] else \"\"
}
fn g(x: int) -> bool { true }
let limit = 3
",
    );
    assert_eq!(
        solved.opened(),
        [
            "field a",
            "call field f",
            "call fn g",
            "field a",
            "LibraryModule(Symbol(9))",
            "library int",
            "limit",
            "call library len",
            "Std",
            "LibraryModule(Symbol(9))",
            "library int",
            "field a",
            "field a",
            "none",
        ]
    );
}

#[test]
fn an_open_name_that_means_nothing() {
    refused(
        "use std.random
type Base { a: int }
type A { ...Base
  require ^nope > a else \"\"
  require ^nope(a) else \"\"
  require ^random > a else \"\"
  require random.^nope > a else \"\"
  require std.random.^nope(a) else \"\"
  require ^random(a) else \"\"
}
",
        &[
            "R-4.4-2", "R-4.4-2", "R-4.5-1", "R-4.5-1", "R-4.5-1", "R-4.5-1",
        ],
    );
}

#[test]
fn an_open_name_of_another_file() {
    let world = World::new(&[
        (
            "main.ryo",
            "use yard
type Base { a: int }
type A { ...Base
  require ^yard.^open(a) && yard.^shut(a) && yard.^gone(a) else \"\"
}
",
        ),
        (
            "yard/gate.ryo",
            "pub fn open(x: int) -> bool { true }
fn shut(x: int) -> bool { true }
",
        ),
    ]);
    let solved = world.solve();
    assert_eq!(
        solved.reports(),
        ["R-4.3-3 at `shut`", "R-4.5-1 at `gone`"],
        "{:#?}",
        solved.all_reports()
    );
    assert_eq!(
        solved.opened(),
        ["module yard", "fn yard.open", "error", "error"]
    );
}

#[test]
fn an_incomplete_type_says_nothing_about_open_names() {
    refused(
        "type A { ...^Nope\n  require zz > 1 && f(zz) else \"\"\n}\n",
        &["R-4.4-2"],
    );
}

#[test]
fn id_is_a_field_of_a_row_only() {
    let solved = accepted(
        "table Hut { name: str
  require id != null else \"\"
}
type A { ...Hut
  require ^id != null && ^name != \"\" else \"\"
}
",
    );
    assert_eq!(solved.opened(), ["field id", "field name"]);
}

#[test]
fn a_function_that_shares_the_name_of_a_field() {
    let solved = accepted(
        "type Base { size: int }
type A { ...Base
  require ^size(1) > ^size else \"\"
}
fn size(x: int) -> int { x }
",
    );
    // Which one it is needs the type of the field.
    assert_eq!(solved.opened(), ["call field size, fn size", "field size"]);
}

#[test]
fn a_record_in_place_that_the_parser_could_not_read() {
    let solved = solve("type A { a: { b: int, : }, c: Nope }\n");
    assert!(solved.diagnostics.is_empty());
    assert_eq!(solved.contents("A"), "{ a: <error>, c: <error> }");
}
