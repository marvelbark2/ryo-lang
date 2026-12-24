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

#[test]
fn every_part_of_an_error_is_looked_at() {
    // A key without a name in JSON is no mistake here, and hides none.
    let solved = refused(
        "table User { name: str }
error A(b: ^map<bytes, User>, c: str) -> 400
error B(b: ^map<bytes, secret>) -> 400
error C(b: ^map<bytes, Password>) -> 400
error D(b: ^{ m: map<time, int>, s: secret }) -> 400
error E(b: ^{ s: secret, m: map<time, int> }) -> 400
error F(b: ^{ m: map<time, () -> int> }) -> 400
type Keyed<K, V> { of: map<K, V> }
error G(b: ^Keyed<bytes, secret>) -> 400
",
        &[
            "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-2", "R-6.1-3",
        ],
    );
    let said = |n: usize| solved.diagnostics[n].message().to_owned();
    assert!(said(0).contains("a row of `User`"), "{}", said(0));
    assert!(said(1).contains("a `secret`"), "{}", said(1));
    assert!(said(2).contains("a value of `Password`"), "{}", said(2));
}

#[test]
fn an_error_carries_what_is_behind_a_condition_a_name_or_an_optional_field() {
    refused(
        "table User { name: str }
type Hidden = secret
type Few = [User](1..3)
error A(a: ^[secret](1..3)) -> 400
error B(a: ^map<str, User>(1..)) -> 400
error C(a: ^Hidden) -> 400
error D(a: ^Few) -> 400
error E(a: ^{ b?: secret }) -> 400
error F(a: ^{ b?: () -> int }) -> 400
",
        &[
            "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-2",
        ],
    );
}

#[test]
fn what_is_no_data_is_said_before_what_is_never_sent() {
    // One field has one report, whichever of the two is written first.
    let solved = refused(
        "error A(a: ^{ f: () -> int, s: secret }) -> 400
error B(a: ^{ s: secret, f: () -> int }) -> 400
",
        &["R-6.1-2"; 2],
    );
    for report in &solved.diagnostics {
        assert!(
            report.message().contains("a function"),
            "{}",
            report.message()
        );
    }
}

#[test]
fn another_error_hides_nothing_beside_it() {
    refused(
        "table User { name: str }
error S(f: ^() -> int) -> 400
error T(s: ^secret) -> 400
error A(x: ^{ e: S, s: secret }) -> 400
error B(x: ^{ s: secret, e: S }) -> 400
error C(x: ^{ e: S, u: User }) -> 400
error D(x: ^{ e: T, f: () -> int }) -> 400
error E(x: ^{ e: T, u: [User] }) -> 400
",
        &[
            "R-6.1-2", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-3", "R-6.1-2", "R-6.1-3",
        ],
    );
}

#[test]
fn an_error_says_nothing_about_a_key_or_a_mistake() {
    // A key without an order is one mistake, and so is a name that is not
    // there: what is around it is not judged.
    refused(
        "error A(m: map<^secret, int>) -> 400
error B(m: [map<^() -> int, int>]) -> 400
error C(x: { a: ^Nope, s: secret }) -> 400
",
        &["R-5.3-2", "R-5.3-2", "R-4.4-2"],
    );
}

#[test]
fn what_an_error_holds_through_others_is_said_once() {
    // However deep the part is in the other error, and whatever is around it.
    refused(
        "type R { s: stream<int> }
type S { s: secret }
type Box<T> { of: T }
enum U { none, some(s: S) }
error A(r: ^R) -> 400
error B(a: A) -> 400
error C(r: ^S) -> 400
error D(a: C, b: [C], c: { of: C? }, d: Box<C>) -> 400
error E(l: ^[R]) -> 400
error F(e: E, u: ^U, b: ^Box<S>) -> 400
type Holds { f: F, g: Box<F> }
error G(h: Holds) -> 400
",
        &["R-6.1-2", "R-6.1-3", "R-6.1-2", "R-6.1-3", "R-6.1-3"],
    );
}

#[test]
fn an_argument_counts_where_a_value_of_it_is_held() {
    // Neither the key of a map, nor an `id`, nor nothing at all.
    refused(
        "type None<T> { a: int }
type Pair<A, B> { a: A?, b: [B] }
type Swap<A, B> { of: Pair<B, None<A>> }
type Loop<T> { next: Loop<T>?, of: T }
error A(a: None<secret>, b: Swap<secret, int>, c: ^Swap<int, secret>) -> 400
error B(a: Loop<int>, b: ^Loop<secret>, c: ^Loop<Loop<() -> int>>) -> 400
",
        &["R-6.1-3", "R-6.1-3", "R-6.1-2"],
    );
}

#[test]
fn what_types_without_end_hold_is_found() {
    refused(
        "type ^Nest<T> { s: secret, below: Nest<[T]>? }
type ^Deep<T> { of: T, below: Deep<[T]>? }
error A(a: ^Nest<int>, b: Deep<int>, c: ^Deep<secret>) -> 400
",
        &["R-5.9-5", "R-5.9-5", "R-6.1-3", "R-6.1-3"],
    );
}

#[test]
fn a_secret_of_another_error_has_its_report_there() {
    refused(
        "error A(s: ^secret) -> 400
error B(a: A) -> 400
error C(a: [A]) -> 400
",
        &["R-6.1-3"],
    );
}

#[test]
fn a_payload_field_that_is_left_out_has_no_site() {
    let solved = refused("enum E { a(x: int = 1, ^x: int = 2) }\n", &["R-5.4-5"]);
    assert_eq!(solved.contents("E"), "a { x: int = E.case0.x }");
    assert_eq!(solved.sites(), ["E.case0.x at `1`"]);
}
