//! Projections of types (§5.8).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{accepted, refused, solve};

const TABLES: &str = "table User { name: str, bio: str? = null, age: int(0..), boss: User?, posts: [Post] }
table Post { by: User, title: str = \"\", tags: [Tag] via PostTag, meta: { a: int, b?: { c: int } } }
table Tag { label: str }
table PostTag { post: Post, tag: Tag }
type Bird { ring: int = 1, name?: str, home?: { at: str, near: { x: int }? }, all: [{ y: int, z: int }](1..), one: [Money]? }
type Page2 = Page<User>
";

#[track_caller]
fn gives(written: &str, ty: &str) {
    let solved = accepted(&format!("{TABLES}type Given = {written}\n"));
    assert_eq!(solved.contents("Given"), ty, "{written}");
}

/// Checks that one thing is refused, at a mark, and what is left.
#[track_caller]
fn refuses(written: &str, rule: &str, left: &str) {
    let solved = refused(&format!("{TABLES}type Given = {written}\n"), &[rule]);
    assert_eq!(solved.contents("Given"), left, "{written}");
}

#[test]
fn a_field_with_its_type_presence_and_default() {
    gives(
        "Bird.{ ring, name }",
        "{ ring: int = Bird.ring, name?: str }",
    );
    gives(
        "Bird.{ name, ring }",
        "{ name?: str, ring: int = Bird.ring }",
    );
    gives("User.{ age }", "{ age: int(0..) }");
    gives(
        "User.{ id, name, bio }",
        "{ id: id<User>, name: str, bio: str? = User.bio }",
    );
}

#[test]
fn an_optional_field_without_its_default() {
    gives("Bird.{ ring? }", "{ ring?: int }");
    gives("Bird.{ name? }", "{ name?: str }");
    gives("User.{ bio?, boss? }", "{ bio?: str?, boss?: id<User>? }");
}

#[test]
fn a_relation_to_one_is_an_id() {
    gives("Post.{ by }", "{ by: id<User> }");
    gives("User.{ boss }", "{ boss: id<User>? }");
}

#[test]
fn into_a_record() {
    gives("Bird.{ home.{ at } }", "{ home?: { at: str } }");
    gives(
        "Bird.{ home.{ near.{ x } } }",
        "{ home?: { near: { x: int }? } }",
    );
    gives("Bird.{ all.{ y } }", "{ all: [{ y: int }](1..) }");
    gives("Bird.{ one.{ cents } }", "{ one: [{ cents: int }]? }");
    gives("Post.{ meta.{ b.{ c } } }", "{ meta: { b?: { c: int } } }");
    gives(
        "Page<Bird>.{ items.{ ring } }",
        "{ items: [{ ring: int = Bird.ring }] }",
    );
}

#[test]
fn into_a_relation() {
    gives("Post.{ by.{ name } }", "{ by: { name: str } }");
    gives(
        "User.{ boss.{ name, boss } }",
        "{ boss: { name: str, boss: id<User>? }? }",
    );
    gives(
        "User.{ posts.{ title, tags.{ label } } }",
        "{ posts: [{ title: str = Post.title, tags: [{ label: str }] }] }",
    );
    gives("User.{ posts.{ id } }", "{ posts: [{ id: id<Post> }] }");
    // A row in a record is a row, not a relation.
    gives(
        "Page2.{ items.{ posts.{ id } } }",
        "{ items: [{ posts: [{ id: id<Post> }] }] }",
    );
}

#[test]
fn optional_and_nested() {
    gives("Bird.{ all? .{ y } }", "{ all?: [{ y: int }](1..) }");
    gives("User.{ posts? .{ id } }", "{ posts?: [{ id: id<Post> }] }");
    gives("User.{ boss? .{ name } }", "{ boss?: { name: str }? }");
}

#[test]
fn the_fields_of_another_record() {
    gives(
        "Bird.{ ...Bird.{ ring, name } }",
        "{ ring: int = Bird.ring, name?: str }",
    );
    gives(
        "User.{ name, ...{ age: int(0..) } }",
        "{ name: str, age: int(0..) }",
    );
    gives(
        "User.{ ...{ name: str = \"a\" } }",
        "{ name: str = Given.name }",
    );
    // What is there may be left optional.
    gives("User.{ ...{ name?: str } }", "{ name?: str }");
}

#[test]
fn a_projection_of_a_projection() {
    let solved = accepted(&format!(
        "{TABLES}type One = User.{{ name, posts.{{ id, title }} }}
type Two = One.{{ posts.{{ title }} }}
type Three<T> = Page<T>.{{ items }}
type Four = Three<int>.{{ items }}
type Five {{ ...One, x: Two }}
"
    ));
    assert_eq!(
        solved.contents("Two"),
        "{ posts: [{ title: str = Post.title }] }"
    );
    assert_eq!(solved.contents("Three"), "{ items: [Three.T] }");
    assert_eq!(solved.contents("Four"), "{ items: [int] }");
    assert_eq!(
        solved.contents("Five"),
        "{ name: str, posts: [{ id: id<Post>, title: str = Post.title }], x: Two }"
    );
}

#[test]
fn a_projection_has_no_invariants() {
    let solved = accepted(
        "type Span { from: int, to: int\n  require from < to else \"\"\n}\ntype A = Span.{ from, to }\n",
    );
    assert_eq!(solved.contents("A"), "{ from: int, to: int }");
}

#[test]
fn a_subject_without_fields() {
    refused(
        "type Bird { ring: int }
type Maybe = Bird?
enum Rank { low }
error Lost(a: int) -> 404
type A = ^Maybe.{ ring }
type B = ^Rank.{ low }
type C = ^Lost.{ a }
type D = ^Path.{ a }
type E<T> = ^T.{ ring }
type F = ^int.{ a }
type G = ^Error.{ status }
type H = ^Label.{ a }
",
        &["R-5.8-P1"; 8],
    );
}

#[test]
fn a_field_that_is_not_there() {
    refuses(
        "Bird.{ ^nope, ring }",
        "R-5.8-T1-1",
        "{ nope: <error>, ring: int = Bird.ring }",
    );
    refuses("Bird.{ ^nope? }", "R-5.8-T1-2", "{ nope?: <error> }");
    refuses("Bird.{ ^nope.{ a } }", "R-5.8-T1-3", "{ nope: <error> }");
    refuses("Bird.{ ^nope? .{ a } }", "R-5.8-T1-3", "{ nope?: <error> }");
    refuses("Bird.{ ^id }", "R-5.8-T1-1", "{ id: <error> }");
    refuses(
        "Bird.{ home.{ ^nope } }",
        "R-5.8-T1-1",
        "{ home?: { nope: <error> } }",
    );
}

#[test]
fn many_rows_without_braces() {
    refuses("User.{ ^posts }", "R-5.8-T1-1", "{ posts: <error> }");
    refuses("User.{ ^posts? }", "R-5.8-T1-2", "{ posts?: <error> }");
}

#[test]
fn braces_behind_a_field_without_fields() {
    refuses("Bird.{ ^ring.{ a } }", "R-5.8-T1-3", "{ ring: <error> }");
    refuses("Bird.{ ^name.{ a } }", "R-5.8-T1-3", "{ name?: <error> }");
    refuses("User.{ ^id.{ name } }", "R-5.8-T1-3", "{ id: <error> }");
    refuses(
        "Post.{ by.{ ^age.{ b } } }",
        "R-5.8-T1-3",
        "{ by: { age: <error> } }",
    );
}

#[test]
fn a_spread_of_what_has_no_fields_leaves_nothing() {
    for wrong in ["int", "Maybe", "Bird?", "[Bird]", "Rank", "Error"] {
        let solved = refused(
            &format!(
                "type Bird {{ ring: int }}
type Maybe = Bird?
enum Rank {{ low }}
type A = Bird.{{ ring, ...^{wrong} }}
type B {{ a: Bird.{{ ...^{wrong} }}, b: int }}
"
            ),
            &["R-5.8-T1-4"; 2],
        );
        assert_eq!(solved.contents("A"), "<error>");
        assert_eq!(solved.contents("B"), "{ a: <error>, b: int }");
    }
}

#[test]
fn a_spread_brings_what_is_there() {
    let solved = refused(
        "type Bird { ring: int, name?: str, size: int }
type A = Bird.{ ...^{ ring: str }, ...^{ q: int, w: int, size: int } }
type B = Bird.{ ...^{ name: str } }
",
        &["R-5.8-T1-4"; 3],
    );
    // What it brought stays as it is.
    assert_eq!(
        solved.contents("A"),
        "{ ring: str, q: int, w: int, size: int }"
    );
    let said = solved.diagnostics[1].message();
    assert!(
        said.contains("`q`") && said.contains("`w`") && !said.contains("size"),
        "{said}"
    );
}

#[test]
fn a_name_twice() {
    let solved = refused(
        &format!(
            "{TABLES}type Given = Bird.{{ ring, name, ^ring?, all.{{ y, ^y }}, ^all.{{ z }} }}\n"
        ),
        &["R-5.4-5"; 3],
    );
    assert_eq!(
        solved.contents("Given"),
        "{ ring: int = Bird.ring, name?: str, all: [{ y: int }](1..) }"
    );
}

#[test]
fn a_spread_that_meets_a_name() {
    let solved = refused(
        "type Bird { ring: int, name: str }
type A = Bird.{ ring, ...^Bird }
type B = Bird.{ ...Bird.{ ring }, ^ring }
",
        &["R-5.4-5"; 2],
    );
    assert_eq!(solved.contents("A"), "{ ring: int, name: str }");
    assert_eq!(solved.contents("B"), "{ ring: int }");
}

#[test]
fn a_mistake_in_the_subject_is_the_only_one() {
    let solved = refused(
        "type A = ^Nope.{ a, b.{ c }, ...int }
type B { ...^Nope, x: int }
type C = B.{ x, y, z? }
",
        &["R-4.4-2"; 2],
    );
    assert_eq!(solved.contents("A"), "<error>");
    assert_eq!(solved.contents("C"), "{ x: int, y: <error>, z?: <error> }");
}

#[test]
fn projections_wherever_a_type_stands() {
    let solved = accepted(&format!(
        "{TABLES}fn f(a: ^User.{{ name }}) -> ^[Post.{{ id }}] {{
  let b: ^map<str, Bird.{{ ring? }}> = a
  a.{{ name, ...^Money }}
}}
"
    ));
    assert_eq!(
        solved.written(),
        [
            "{ name: str }",
            "[{ id: id<Post> }]",
            "map<str, { ring?: int }>",
            "Money"
        ]
    );
}

#[test]
fn nobody_misses_what_an_incomplete_subject_lacks() {
    let solved = refused(
        "type T { a: int, ...^Missing }
type U { b: int }
type P = T.{ ...U }
type X { a: int, b: int }
type V { a: int, ...^X }
type Q = V.{ ...U }
table W { a: int, us: [Z], id: str }
table Z { b: int }
type R = W.{ ...U }
type S = P.{ b }
",
        &["R-4.4-2", "R-5.4-5"],
    );
    for name in ["P", "Q", "R", "S"] {
        assert_eq!(solved.contents(name), "{ b: int }", "{name}");
    }
    assert!(solved.answers.is_incomplete(solved.def("W")));
}

#[test]
fn what_an_incomplete_subject_has_is_compared() {
    let solved = refused(
        "type T { a: int, c?: int, ...^Missing }
type U { a: str, b: int }
type V { c: int, d: int }
type P = T.{ ...^U }
type Q = T.{ ...^V }
",
        &["R-4.4-2", "R-5.8-T1-4", "R-5.8-T1-4"],
    );
    let said = solved.diagnostics[0].message();
    assert!(said.contains("`a`") && !said.contains("`b`"), "{said}");
    let said = solved.diagnostics[1].message();
    assert!(said.contains("`c`") && !said.contains("`d`"), "{said}");
}

#[test]
fn a_field_with_a_mistake_differs_from_none() {
    refused(
        "type T { a: ^Nope, b: int }
type U { a: int }
type V { a: int, c: int }
type P = T.{ ...U }
type Q = T.{ ...^V }
",
        &["R-4.4-2", "R-5.8-T1-4"],
    );
}

#[test]
fn what_an_incomplete_type_brings_makes_the_projection_incomplete() {
    let solved = refused(
        "type U { b: int, ...^Nope }
type T { a: int, b: int }
type P = T.{ a, ...U }
type Q { x: P }
type R = P.{ c }
",
        &["R-4.4-2"],
    );
    assert_eq!(solved.contents("P"), "<error>");
    assert!(solved.answers.is_incomplete(solved.def("P")));
}

#[test]
fn an_alias_that_lost_what_it_brings_is_incomplete() {
    let solved = refused(
        "type T { a: int }
type P = T.{ a, ...^int }
type Q = P.{ z }
type S { ...P, a: int }
",
        &["R-5.8-T1-4"],
    );
    assert!(solved.answers.is_incomplete(solved.def("P")));
    assert_eq!(solved.contents("Q"), "<error>");
    assert_eq!(solved.contents("S"), "{ a: int }");
}

#[test]
fn a_record_that_holds_a_lost_projection_lacks_no_name() {
    let solved = refused(
        "type U { a: int }
type T { p: U.{ a, ...^int }, b: int }
type V = T.{ ^z }
",
        &["R-5.8-T1-4", "R-5.8-T1-1"],
    );
    assert!(!solved.answers.is_incomplete(solved.def("T")));
    assert_eq!(solved.contents("T"), "{ p: <error>, b: int }");
}

#[test]
fn an_alias_of_a_record_in_place_lacks_only_what_is_lost_inside() {
    // All names of `A` are there, so one that is not is said to be missing,
    // also in a record that has them from `A`.
    let solved = refused(
        "type T { a: int }
type A = { f: T.{ ...^Nope } }
type P = A.{ ^zz }
type B { ...A, g: int }
type Q = B.{ ^zz }
",
        &["R-4.4-2", "R-5.8-T1-1", "R-5.8-T1-1"],
    );
    for name in ["A", "B"] {
        assert!(!solved.answers.is_incomplete(solved.def(name)), "{name}");
    }
    assert_eq!(solved.contents("A"), "{ f: <error> }");
    assert_eq!(solved.contents("B"), "{ f: <error>, g: int }");
}

#[test]
fn an_entry_that_the_parser_could_not_read_takes_the_projection() {
    let solved = solve(
        "type T { a: int, b: int }
type P = T.{ a, + }
type Q = P.{ z }
",
    );
    assert!(solved.diagnostics.is_empty(), "{:?}", solved.all_reports());
    assert_eq!(solved.contents("P"), "<error>");
}

#[test]
fn the_types_in_a_refused_projection_are_read() {
    refused(
        "type T { a: int }
type P = ^int.{ a, ...^Nope<int>, b.{ ...^map<int> } }
type Q = T.{ ^z.{ ...^map<int> } }
",
        &[
            "R-5.8-P1",
            "R-4.4-2",
            "R-5.1-T1-15",
            "R-5.8-T1-3",
            "R-5.1-T1-15",
        ],
    );
}

#[test]
fn a_question_mark_is_there_once() {
    let solved = accepted(
        "type N<T> { a: T? }
type O = int?
type M = N<int?>.{ a }
type Q = N<O>.{ a }
type S { ...N<O> }
type R { a: int, b: int }
type T { l: [R?], m: [R?]? }
type P = T.{ l.{ a }, m.{ b } }
",
    );
    assert_eq!(solved.contents("M"), "{ a: int? }");
    assert_eq!(solved.contents("Q"), "{ a: O }");
    assert_eq!(solved.contents("S"), "{ a: O }");
    assert_eq!(
        solved.contents("P"),
        "{ l: [{ a: int }?], m: [{ b: int }?]? }"
    );
}

#[test]
fn an_alias_that_leads_to_its_second_type_argument() {
    let solved = accepted(
        "type P = Second<int, R>.{ a }
type Second<T, U> = U
type R { a: int }
",
    );
    assert_eq!(solved.contents("P"), "{ a: int }");
    // The same behind another alias, and all of them are written later.
    let solved = accepted(
        "type P = Of<Name>.{ a }
type Q { ...Of<Name> }
type Second<T, U> = U
type Of<X> = Second<int, X>
type Name = R
type R { a: int }
",
    );
    assert_eq!(solved.contents("P"), "{ a: int }");
    assert_eq!(solved.contents("Q"), "{ a: int }");
    // One that gives the arguments itself.
    let solved = accepted(
        "type P = Fixed.{ a }
type Fixed = Second<int, R>
type Second<T, U> = U
type R { a: int }
",
    );
    assert_eq!(solved.contents("P"), "{ a: int }");
    // And with a `?` on the way.
    let solved = accepted(
        "type P = H.{ m.{ a } }
type H { m: Of<Name> }
type Second<T, U> = U?
type Of<X> = Second<int, X>
type Name = R
type R { a: int }
",
    );
    assert_eq!(solved.contents("P"), "{ m: { a: int }? }");
}

#[test]
fn a_list_keeps_every_count() {
    let solved = accepted(
        "type R { a: int, b: int }
type L = [R](..5)
type M = L(2..)
type H { m: M, n: Maybe }
type Maybe = M?
type P = H.{ m.{ a }, n.{ b } }
",
    );
    assert_eq!(
        solved.contents("P"),
        "{ m: [{ a: int }](..5, 2..), n: [{ b: int }](..5, 2..)? }"
    );
}

#[test]
fn lists_of_one_type_keep_their_own_counts() {
    // What is behind the braces is the same type each time.
    let solved = accepted(
        "type U { a: int }
type R { x: [U](1..), y: [U](2..), z: [U], w: [U?](..3) }
type P = R.{ x.{ a }, y.{ a }, z.{ a }, w.{ a } }
",
    );
    assert_eq!(
        solved.contents("P"),
        "{ x: [{ a: int }](1..), y: [{ a: int }](2..), z: [{ a: int }], w: [{ a: int }?](..3) }"
    );
}

#[test]
fn braces_go_through_every_name_and_question_mark() {
    let solved = accepted(
        "type R { a: int }
type Same<T> = T
type Maybe<T> = T?
type Row = R
type One = Row?
type Two = Same<One>
type All = [Two]
type Some = All?
type H {
  one: One, two: Two, three: Two?, many: Maybe<Same<Some>>, plain: Same<Row>
  given: Given
}
type Given = Maybe<R>
type P = H.{
  one.{ a }, two.{ a }, three.{ a }, many.{ a }, plain.{ a }, given.{ a }
}
",
    );
    assert_eq!(
        solved.contents("P"),
        "{ one: { a: int }?, two: { a: int }?, three: { a: int }?, \
         many: [{ a: int }?]?, plain: { a: int }, given: { a: int }? }"
    );
    // What has no such field is called what the last `?` is put on.
    for (names, shown) in [
        ("type Row = R?\ntype H { r: Row? }\n", "`R`"),
        (
            "type Row = R\ntype One = Row?\ntype H { r: One }\n",
            "`Row`",
        ),
    ] {
        let text = format!("type R {{ a: int }}\n{names}type P = H.{{ r.{{ ^b }} }}\n");
        let solved = refused(&text, &["R-5.8-T1-1"]);
        let said = solved.diagnostics[0].message();
        assert!(said.contains(shown), "{said}");
    }
    // Braces go into one list, and not into what that has inside.
    for of in ["[[R]]", "[Many?]?", "[Many](1..)"] {
        refused(
            &format!(
                "type R {{ a: int }}\ntype Many = [R]\ntype P = H.{{ ^m.{{ a }} }}\ntype H {{ m: {of} }}\n"
            ),
            &["R-5.8-T1-3"],
        );
    }
}

#[test]
fn a_question_mark_on_a_type_argument_that_has_one() {
    // `Maybe<One>` is `One`: nothing may be chosen from it, brought from it or
    // asked of it, whatever stands in it.
    let names = "type Maybe<T> = Same<T>?
type Same<T> = T
type One = R?
type Two = One
type Three = Maybe<Two>
type R { a: int }
";
    for (use_of, rule) in [
        ("type P = ^Maybe<One>.{ a }", "R-5.8-P1"),
        ("type P = ^Two.{ a }", "R-5.8-P1"),
        ("type P = ^Three.{ a }", "R-5.8-P1"),
        ("type P { ...^Maybe<One> }", "R-5.4-5"),
        ("type P = Maybe<One>(^1..)", "R-5.5-P1"),
    ] {
        refused(&format!("{use_of}\n{names}"), &[rule]);
        refused(&format!("{names}{use_of}\n"), &[rule]);
    }
    let solved = accepted(&format!(
        "type P = H.{{ a.{{ a }}, b.{{ a }}, c.{{ a }} }}
type H {{ a: Maybe<One>, b: Maybe<Maybe<One>>?, c: [Same<Maybe<R>>] }}
{names}"
    ));
    assert_eq!(
        solved.contents("P"),
        "{ a: { a: int }?, b: { a: int }?, c: [{ a: int }?] }"
    );
}
