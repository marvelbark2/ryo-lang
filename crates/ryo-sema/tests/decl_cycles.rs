//! Definitions that need themselves (§5.1, §5.9, §6.2): one report for each
//! group, at its first declaration.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{World, accepted, refused, solve};

#[test]
fn an_alias_that_reaches_itself() {
    for written in [
        "A",
        "A?",
        "[A]",
        "(int) -> A",
        "map<str, A>",
        "Page<A>",
        "[{ kids: A }]",
    ] {
        let solved = refused(&format!("type ^A = {written}\n"), &["R-5.1-P2"]);
        assert_eq!(solved.contents("A"), "<error>", "{written}");
    }
}

#[test]
fn aliases_that_reach_each_other() {
    let solved = refused(
        "type Before = B
type ^A = [B]
type B = C?
type C = A
type After { a: A, b: Before }
",
        &["R-5.1-P2"],
    );
    let others = solved.diagnostics[0].related().iter();
    let others: Vec<&str> = others.map(|one| solved.text(one.span)).collect();
    assert_eq!(others, ["B", "C"]);
    assert_eq!(solved.contents("C"), "<error>");
    assert_eq!(solved.contents("Before"), "B");
}

#[test]
fn an_alias_of_a_record_may_reach_itself() {
    let solved = accepted(
        "type A = { kids: [A], up: A? }
type B = { of: C? }
type C = [B]
",
    );
    assert_eq!(solved.contents("A"), "{ kids: [A], up: A? }");
}

#[test]
fn a_spread_that_needs_its_own_declaration() {
    let solved = refused("type ^A { ...A, x: int }\n", &["R-5.1-P2"]);
    assert_eq!(solved.contents("A"), "{ x: int }");
    assert!(solved.answers.is_incomplete(solved.def("A")));
    let solved = refused(
        "type C { ...A, z: int }
type ^A { ...Via, x: int }
type Via = B
type B { ...A, y: int }
",
        &["R-5.1-P2"],
    );
    assert_eq!(solved.contents("A"), "{ x: int }");
    assert_eq!(solved.contents("C"), "{ x: int, z: int }");
}

#[test]
fn a_projection_that_needs_its_own_declaration() {
    // Even where the field that is asked for does not.
    let solved = refused(
        "type ^A { x: int, b: B.{ y } }
type B { y: int, a: A.{ x } }
type ^C = C.{ x }
type ^D { x: int, d: D.{ x } }
type ^E = [E.{ x }]
",
        &["R-5.1-P2"; 4],
    );
    assert_eq!(solved.contents("A"), "{ x: int, b: <error> }");
    assert_eq!(solved.contents("C"), "<error>");
    assert_eq!(solved.contents("D"), "{ x: int, d: <error> }");
}

#[test]
fn a_projection_of_what_only_mentions_the_declaration() {
    let solved = accepted(
        "table Post { title: str, old: Old? }
type Old = Post.{ title }
type A { x: int, b: [B] }
type B { y: int, a: A.{ x } }
",
    );
    assert_eq!(solved.contents("B"), "{ y: int, a: { x: int } }");
}

#[test]
fn a_refinement_that_needs_its_own_declaration() {
    let solved = refused(
        "type ^A = A(1..)
type ^B = C(1..)
type C = B
",
        &["R-5.1-P2"; 2],
    );
    assert_eq!(solved.contents("A"), "<error>");
}

#[test]
fn the_message_of_an_error_needs_its_type() {
    refused(
        "type ^A = A
error E(message: A) -> 400
",
        &["R-5.1-P2"],
    );
}

#[test]
fn a_value_that_needs_another_one_first() {
    refused(
        "type ^A { a: A }
type ^B { c: C, n: int }
type C { b: B }
error ^E(e: E) -> 400
type ^F { a: int, f: { g: F } }
type ^G { all: [G](1..) }
type ^H { all: map<str, H>(2..) }
type ^I { i: I = i() }
fn i() -> I { i() }
type ^J { one: Alias }
type Alias = J
table ^T { r: R }
type R { t: T }
type ^K = { k: K }
",
        &["R-6.2-4"; 10],
    );
}

#[test]
fn what_ends_the_way() {
    accepted(
        "type A {
  a: A?, b?: A, c: [A], d: map<str, A>, e: (A) -> A, f: stream<A>, g: query<T>, h: id<T>
  i: [A](0..), j: [A](..3), k: [A]?, l: { a: A? }
}
table T { up: T, a: A }
type M { m: Maybe }
type Maybe = M?
",
    );
}

#[test]
fn an_enum_needs_one_case() {
    accepted(
        "enum A { end, more(a: A) }
enum B { one(b: C), two(n: int) }
type C { b: B }
",
    );
    let solved = refused(
        "enum ^A { more(a: A), most(a: A, b: A) }
enum ^B { one(b: C), two(c: C) }
type C { b: B }
",
        &["R-6.2-4"; 2],
    );
    assert_eq!(solved.contents("A"), "more { a: A } | most { a: A, b: A }");
    assert!(!solved.answers.is_incomplete(solved.def("A")));
}

#[test]
fn a_count_reaches_through_aliases() {
    // `Table` may be empty by itself, and `Few` hold something else. `Some`
    // always needs an `A`.
    refused(
        "type ^Some = [A](1..)
type A { all: Some }
type List<T> = Plain<T>
type Plain<T> = [T]
type Few<T> = List<T>(2..)
type ^B { all: Few<B>(..9) }
type Table = map<str, C>
type ^C { all: Table(1..5) }
",
        &["R-6.2-4"; 3],
    );
    accepted(
        "type List<T> = [T]
type A { all: List<A>(..9) }
type B { all: List<B>(0..) }
type C { all: List<C?>(1..) }
type D { all: List<D>(1..)? }
",
    );
}

#[test]
fn who_only_uses_such_a_type_is_not_named() {
    let solved = refused(
        "type Before { a: A }
type ^A { a: A }
type After { a: A, b: Before }
enum E { one(a: A) }
",
        &["R-6.2-4"],
    );
    assert!(solved.diagnostics[0].related().is_empty());
}

#[test]
fn type_arguments_are_put_in() {
    accepted(
        "type Box<T> { of: T }
type Few<T> { of: T? }
type A { a: Few<A> }
type B { a: Box<B?> }
",
    );
    refused(
        "type Box<T> { of: T }
type ^A { a: Box<A> }
type ^B { a: Box<Box<{ b: B }>> }
",
        &["R-6.2-4"; 2],
    );
}

#[test]
fn a_record_that_reaches_itself_through_a_list() {
    let solved = accepted("type Tree { kids: [Tree], by: map<str, Tree>, up: Tree? }\n");
    assert_eq!(
        solved.contents("Tree"),
        "{ kids: [Tree], by: map<str, Tree>, up: Tree? }"
    );
}

#[test]
fn types_without_end() {
    let solved = refused(
        "type ^Nest<T> { below: Nest<[T]>? }
type ^Two<T> { a: Three<T>? }
type Three<T> { b: Two<{ x: T }>? }
type User { n: Nest<int>, t: Two<str> }
type ^Never<T> { below: Never<[T]> }
type Fine<T> { below: Fine<T>?, other: Fine<int>? }
",
        &["R-5.9-5"; 3],
    );
    assert_eq!(solved.contents("Nest"), "{ below: Nest<[Nest.T]>? }");
    for (name, incomplete) in [
        ("Nest", true),
        ("Two", true),
        ("Three", true),
        ("Never", true),
        ("User", false),
        ("Fine", false),
    ] {
        assert_eq!(
            solved.answers.is_incomplete(solved.def(name)),
            incomplete,
            "{name}"
        );
    }
}

#[test]
fn a_group_is_named_once_in_the_order_of_definitions() {
    let solved = solve("type C = A\ntype A = B\ntype B = C\n");
    let said = solved.all_reports();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("main.ryo:1:6 R-5.1-P2: "), "{said:?}");
    let others = solved.diagnostics[0].related().iter();
    let others: Vec<&str> = others.map(|one| solved.text(one.span)).collect();
    assert_eq!(others, ["A", "B"]);
}

#[test]
fn a_group_in_several_files() {
    let world = World::new(&[
        ("a.ryo", "type A { ...B, a: int }\n"),
        ("b.ryo", "type B { ...A, b: int }\ntype C { c: D }\n"),
        ("c.ryo", "type D { c: C }\n"),
    ]);
    let solved = world.solve();
    assert_eq!(solved.placed(), ["a.ryo:1:6 R-5.1-P2", "b.ryo:2:6 R-6.2-4"]);
}

#[test]
fn a_group_with_a_broken_declaration_is_silent() {
    let solved = solve("type A { ...B, : }\ntype B { ...A, y: int }\n");
    assert!(solved.diagnostics.is_empty(), "{:?}", solved.all_reports());
}

#[test]
fn a_count_above_zero_needs_a_key_and_a_value() {
    refused(
        // The key is wrong by itself, too.
        "enum ^E { a(m: map<^E, int>(1..)) }
type ^T { m: map<^T, int>(1..) }
type ^V { m: map<int, V>(1..) }
",
        &["R-6.2-4", "R-5.3-2", "R-6.2-4", "R-5.3-2", "R-6.2-4"],
    );
}

#[test]
fn an_enum_that_only_leads_to_a_group_is_not_named() {
    let solved = refused(
        "enum E { a(x: E), b(y: Y) }
type ^Y { y: Y }
",
        &["R-6.2-4"],
    );
    assert!(solved.diagnostics[0].related().is_empty());
}

#[test]
fn a_question_mark_on_a_type_parameter_is_no_growth() {
    // A second one changes nothing, so these lead to two types and no more.
    accepted(
        "type Row<T> { of: T, rest: Row<T?>? }
type Line<T> = { of: T, rest: Line<T?>? }
enum Heap<T> { none, one(of: T, rest: Heap<T?>) }
type Odd<T> { rest: Even<T?>? }
type Even<T> { of: T, rest: Odd<T>? }
type Uses { a: Row<int>, b: Line<int?>, c: Heap<str>, d: Odd<Maybe> }
type Maybe = int?
",
    );
    refused(
        "type ^A<T> { next: A<[T?]>? }
type ^B<T> { next: B<[T]?>? }
type ^C<T> { next: C<Maybe<T>>? }
type Maybe<T> = T?
",
        &["R-5.9-5"; 3],
    );
}

#[test]
fn a_group_whose_member_cannot_be_read_has_one_report() {
    // The parser has reported the comma.
    let solved = solve(
        "type A = B
type B = A
type C { ...D, }
type D { ...C, x: , }
",
    );
    assert_eq!(solved.reports(), ["R-5.1-P2 at `A`"]);
}

#[test]
fn a_generic_declaration_is_named_if_no_type_argument_helps() {
    // `Pair` can be made of other types, and `Held` of none. Neither names
    // `Node` or `Knot`.
    let solved = refused(
        "type Pair<T> { a: T, b: T }
type ^Bad { bad: Bad }
type ^Held<T> { of: T, bad: Bad }
type ^Node { next: Pair<Node> }
type Knot { next: Held<Knot> }
",
        &["R-6.2-4", "R-6.2-4", "R-6.2-4"],
    );
    let named: Vec<Vec<&str>> = solved
        .diagnostics
        .iter()
        .map(|one| {
            let others = one.related().iter().map(|one| solved.text(one.span));
            others.collect()
        })
        .collect();
    assert_eq!(named, [vec![], vec!["Knot"], vec![]]);
}

#[test]
fn an_alias_in_a_group_has_no_second_report() {
    // `Far` stands for a type that it is an argument of. That is a mistake by
    // itself, but it is a part of the group already.
    let solved = refused(
        "type ^Near<T> { ...Far, a: T }
type Far = Near<Far>
",
        &["R-5.1-P2"],
    );
    let others = solved.diagnostics[0].related().iter();
    let others: Vec<&str> = others.map(|one| solved.text(one.span)).collect();
    assert_eq!(others, ["Far"]);
}
