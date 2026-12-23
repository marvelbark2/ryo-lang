//! Enums and errors (§5.6, §5.7, §3.3, §6.1).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{accepted, refused};

#[test]
fn cases_with_and_without_payload() {
    let mut solved = accepted(
        "enum Rank { low, high }
enum Shape { dot, box(side: int, tilt: float = 0.5), of(all: [Shape]) }
enum Tree<T> { leaf, node(of: T) }
",
    );
    assert_eq!(solved.contents("Rank"), "low {} | high {}");
    assert_eq!(
        solved.contents("Shape"),
        "dot {} | box { side: int, tilt: float = Shape.case1.tilt } | of { all: [Shape] }"
    );
    assert_eq!(solved.contents("Tree"), "leaf {} | node { of: Tree.T }");
    let (one, two) = (solved.ty("Rank"), solved.ty("Shape"));
    assert!(solved.types().is_plain_enum(one));
    assert!(!solved.types().is_plain_enum(two));
}

#[test]
fn a_case_named_twice() {
    let solved = refused(
        "enum E { a(x: int = 1), ^a(x: str = \"\"), b(x: int = 2), ^b, c }\n",
        &["R-5.6-1"; 2],
    );
    // The cases that are left count.
    assert_eq!(
        solved.contents("E"),
        "a { x: int = E.case0.x } | b { x: int = E.case1.x } | c {}"
    );
    assert_eq!(solved.sites(), ["E.case0.x at `1`", "E.case1.x at `2`"]);
}

#[test]
fn a_field_of_a_payload_named_twice() {
    let solved = refused("enum E { a(x: int, ^x: str), b(x: int) }\n", &["R-5.4-5"]);
    assert_eq!(solved.contents("E"), "a { x: int } | b { x: int }");
}

#[test]
fn a_payload_field_called_type() {
    let solved = refused("enum E { a(^type: int, kind: int) }\n", &["R-5.6-4"]);
    assert_eq!(solved.contents("E"), "a { type: <error>, kind: int }");
    // Only a payload has the tag beside its fields.
    accepted("type A { type: int }\nenum E { a(x: { type: int }) }\n");
}

#[test]
fn errors_have_fields_and_a_status() {
    let solved = accepted(
        "error Gone() -> 410
error Lost(what: str, hint: str = \"\", since: time?) -> 404
error Wide() -> 0x1F4
error Low() -> 400
error High() -> 599
error Said(message: str) -> 400
error Short(message: str(1..80)) -> 400
error Named(message: Label) -> 400
error Both(message: Label(1..)) -> 400
",
    );
    assert_eq!(solved.contents("Gone"), "{} -> 410");
    assert_eq!(
        solved.contents("Lost"),
        "{ what: str, hint: str = Lost.hint, since: time? } -> 404"
    );
    assert_eq!(solved.contents("Wide"), "{} -> 500");
    assert_eq!(solved.contents("Both"), "{ message: Label(1..) } -> 400");
}

#[test]
fn a_status_that_is_no_mistake_of_a_client_or_server() {
    let solved = refused(
        "error A() -> ^399
error B() -> ^600
error C() -> ^0
error D() -> ^99999999999999999999
error E() -> ^0xFFFFF
",
        &["R-3.3-3"; 5],
    );
    for name in ["A", "B", "C", "D", "E"] {
        assert_eq!(solved.contents(name), "{} -> 500");
    }
}

#[test]
fn the_names_that_every_error_has() {
    let solved = refused(
        "error A(^status: int, ^name: str, ^type: str, ^title: str, ^detail: str, ^instance: str, own: int) -> 400\n",
        &["R-5.7-3"; 6],
    );
    assert_eq!(
        solved.contents("A"),
        "{ status: <error>, name: <error>, type: <error>, title: <error>, detail: <error>, instance: <error>, own: int } -> 400"
    );
}

#[test]
fn the_message_is_text() {
    let solved = refused(
        "type Maybe = str?
error A(message: ^int) -> 400
error B(message: ^str?) -> 400
error C(message: ^Maybe) -> 400
error D(message: ^[str]) -> 400
error E(message: ^Nope) -> 400
error F(message: ^Money) -> 400
",
        &[
            "R-5.7-2", "R-5.7-2", "R-5.7-2", "R-5.7-2", "R-4.4-2", "R-5.7-2",
        ],
    );
    assert_eq!(solved.contents("A"), "{ message: <error> } -> 400");
}

#[test]
fn a_field_of_an_error_named_twice() {
    let solved = refused(
        "error A(a: int, ^a: str, ^a: Money) -> 400\n",
        &["R-5.4-5"; 2],
    );
    assert_eq!(solved.contents("A"), "{ a: int } -> 400");
}

#[test]
fn an_error_carries_data() {
    let solved = refused(
        "type Holds { f: () -> int }
error A(a: ^() -> int, b: ^Socket<int, int>, c: ^stream<int>, d: ^query<int>) -> 400
error B(a: ^[() -> int], b: ^Holds?, c: ^{ x: Fault }, d: ^Mapper, e: ^Page<Fault>) -> 400
",
        &["R-6.1-2"; 9],
    );
    // They stay as they are written.
    assert_eq!(
        solved.contents("A"),
        "{ a: () -> int, b: Socket<int, int>, c: stream<int>, d: query<int> } -> 400"
    );
}

#[test]
fn an_error_carries_what_is_sent_out() {
    refused(
        "table Hut { name: str }
type Holds { p: Password }
error A(a: ^secret, b: ^Hut, c: ^Password, d: ^[Hut], e: ^Holds, f: ^{ s: secret }) -> 400
",
        &["R-6.1-3"; 6],
    );
    accepted(
        "table Hut { name: str }
error A(a: id<Hut>, b: Path, c: json, d: Error, e: [Money], f: map<Path2, int>, g: Hut.{ name }) -> 400
type Path2 = str
",
    );
}

#[test]
fn what_another_error_carries_has_its_report_there() {
    refused(
        "error A(b: B?) -> 400
error B(f: ^() -> int, a: A?) -> 400
error C(b: [B]) -> 400
",
        &["R-6.1-2"],
    );
}

#[test]
fn a_map_in_an_error_is_no_concern_of_this_step() {
    accepted("error A(a: map<[int], int>) -> 400\n");
}
