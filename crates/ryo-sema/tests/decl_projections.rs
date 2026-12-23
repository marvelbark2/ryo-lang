//! Projections of types (§5.8).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{accepted, refused};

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
