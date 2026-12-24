//! Written types: each form with the type that it gives, and each refusal
//! (§5.1, §5.2, §5.3, §5.9).

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{accepted, refused, solve};

/// Checks what a type gives that is written in a program with a few
/// declarations.
#[track_caller]
fn gives(written: &str, ty: &str) {
    let text = format!(
        "type Bird {{ ring: int }}
type Name = str
type Pair<A, B> {{ a: A, b: B }}
table Hut {{ name: str }}
type HutAlias = Hut
type Given = {written}
"
    );
    assert_eq!(accepted(&text).contents("Given"), ty, "{written}");
}

#[test]
fn each_builtin_word_is_its_type() {
    for word in [
        "bool", "bytes", "date", "decimal", "duration", "float", "html", "int", "json", "secret",
        "str", "time",
    ] {
        gives(word, word);
    }
}

#[test]
fn an_id_is_of_a_table() {
    gives("id<Hut>", "id<Hut>");
    gives("id<HutAlias>", "id<HutAlias>");
}

#[test]
fn collections_and_handles() {
    gives("[int]", "[int]");
    gives("[[Bird]]", "[[Bird]]");
    gives("map<str, Bird>", "map<str, Bird>");
    gives("map<id<Hut>, int?>", "map<id<Hut>, int?>");
    gives("stream<bytes>", "stream<bytes>");
    gives("stream<{ a: int }>", "stream<{ a: int }>");
    gives("query<Hut>", "query<Hut>");
    gives("query<int>", "query<int>");
}

#[test]
fn a_second_question_mark_adds_nothing() {
    gives("int?", "int?");
    gives("(int?)?", "int?");
    gives("((int?)?)?", "int?");
    gives("[int?]?", "[int?]?");
    // The argument is nullable itself; its identity is that of `int?`.
    let mut solved = accepted(
        "type Maybe<T> = T?
type Twice = Maybe<int?>
type Once = int?
",
    );
    let (twice, once) = (solved.ty("Twice"), solved.ty("Once"));
    assert!(solved.types().same(twice, once));
}

#[test]
fn parentheses_leave_no_trace() {
    gives("(int)", "int");
    gives("[(int)]", "[int]");
    gives("([(Bird)])", "[Bird]");
}

#[test]
fn records_in_place() {
    gives("{ a: int, b?: str }", "{ a: int, b?: str }");
    gives("{ a: { b: int } }", "{ a: { b: int } }");
    gives("{ a: int = 1 }", "{ a: int = Given.a }");
}

#[test]
fn functions_and_their_results() {
    gives("() -> int", "() -> int");
    gives("(int, Bird) -> str", "(int, Bird) -> str");
    gives("() -> void", "() -> void");
    gives("() -> int?", "() -> int?");
    gives("(() -> int)?", "(() -> int)?");
    gives("((int) -> int) -> () -> int", "((int) -> int) -> () -> int");
}

#[test]
fn declared_types_stay_as_written() {
    gives("Bird", "Bird");
    gives("Name", "Name");
    gives("Pair<int, Name>", "Pair<int, Name>");
    gives(
        "Pair<Pair<int, str>, [Bird]>",
        "Pair<Pair<int, str>, [Bird]>",
    );
    gives("Money", "Money");
    gives("Page<Bird>", "Page<Bird>");
    gives("Socket<int, str>", "Socket<int, str>");
    gives("std.Money", "Money");
    gives("Hut", "Hut");
}

#[test]
fn type_parameters_are_types() {
    let solved = accepted(
        "type Box<T> { of: T, all: [T], by: map<str, T>, f: (T) -> T? }
type Same<T> = T
enum Tree<T> { leaf, node(of: T, left: Tree<T>?) }
fn first<T>(all: [T]) -> T? { null }
",
    );
    assert_eq!(
        solved.contents("Box"),
        "{ of: Box.T, all: [Box.T], by: map<str, Box.T>, f: (Box.T) -> Box.T? }"
    );
    assert_eq!(solved.contents("Same"), "Same.T");
    assert_eq!(
        solved.contents("Tree"),
        "leaf {} | node { of: Tree.T, left: Tree<Tree.T>? }"
    );
}

#[test]
fn a_name_that_is_no_type() {
    refused(
        "fn Card() { }
type A { a: ^Card, b: [^Card] }
",
        &["R-5.1-P2", "R-5.1-P2"],
    );
}

#[test]
fn a_name_that_is_not_there_has_the_report_of_name_resolution() {
    let solved = refused("type A { a: ^Nope, b: [^Nope<int>] }\n", &["R-4.4-2"; 2]);
    assert_eq!(solved.contents("A"), "{ a: <error>, b: [<error>] }");
    assert!(solved.diagnostics.is_empty());
}

#[test]
fn void_is_only_a_whole_result() {
    accepted(
        "fn a() -> void { }
type F = (int) -> void
client c with { base: \"x\" } {
  fn b() -> void = get \"/b\"
}
",
    );
    refused(
        "type A { a: ^void, b: [^void], c: map<str, ^void>, d: ^void? }
type B = ^void
type C = (^void) -> int
type D = () -> ^void?
type E = Page<^void>
type F = (^void)
fn f(a: ^void) -> ^void? { }
fn g() -> [^void] { [] }
fn h() { let a: ^void = 1 }
context who: ^void { }
",
        &["R-5.1-P3"; 14],
    );
}

#[test]
fn the_number_of_type_arguments() {
    refused(
        "type Pair<A, B> { a: A, b: B }
type A { a: ^int<str>, b: ^Money<int>, c: ^Page, d: ^Page<int, int> }
type B { a: ^Pair<int>, b: ^Pair, c: ^Pair<int, int, int> }
type C<T> { a: ^T<int> }
fn f<T>(a: ^T<int>, b: T) { }
",
        &["R-5.9-2"; 9],
    );
}

#[test]
fn the_arguments_of_the_builtin_forms() {
    refused(
        "table Hut { name: str }
type A { a: ^id, b: ^id<Hut, Hut> }
type B { a: ^map, b: ^map<str>, c: ^map<str, int, int> }
type C { a: ^stream, b: ^stream<int, int> }
type D { a: ^query, b: ^query<int, int> }
",
        &[
            "R-5.1-T1-10",
            "R-5.1-T1-10",
            "R-5.1-T1-15",
            "R-5.1-T1-15",
            "R-5.1-T1-15",
            "R-5.1-T1-16",
            "R-5.1-T1-16",
            "R-5.1-T1-17",
            "R-5.1-T1-17",
        ],
    );
}

#[test]
fn an_id_of_no_table() {
    let solved = refused(
        "table Hut { name: str }
type Maybe = Hut?
type A { a: id<^int>, b: id<^Money>, c: id<^Maybe>, d: id<^[Hut]>, e: id<^Hut?> }
",
        &["R-5.1-T1-10"; 5],
    );
    // What is refused so late stays as it is written.
    assert_eq!(
        solved.contents("A"),
        "{ a: id<int>, b: id<Money>, c: id<Maybe>, d: id<[Hut]>, e: id<Hut?> }"
    );
}

#[test]
fn the_keys_of_maps_have_an_order() {
    accepted(
        "table Hut { name: str }
enum Rank { low, high }
type Small = int(1..9)
type A {
  a: map<bool, int>, b: map<int, int>, c: map<decimal, int>, d: map<float, int>
  e: map<str, int>, f: map<bytes, int>, g: map<time, int>, h: map<date, int>
  i: map<duration, int>, j: map<id<Hut>, int>, k: map<Rank, int>, l: map<Weekday, int>
  m: map<[int], int>, n: map<int?, int>, o: map<[Rank?], int>, p: map<Small, int>
  q: map<str(re\"a+\"), int>, r: map<Label, int>
}
",
    );
    refused(
        "table Hut { name: str }
enum Shape { dot, box(side: int) }
type Bird { ring: int }
type BirdAlias = Bird
error Lost(a: int) -> 404
type A {
  a: map<^json, int>, b: map<^html, int>, c: map<^secret, int>, d: map<^Hut, int>
  e: map<^Shape, int>, f: map<^Bird, int>, g: map<^BirdAlias, int>, h: map<^Lost, int>
  i: map<^{ a: int }, int>, j: map<^map<int, int>, int>, k: map<^[json], int>
  l: map<^Bird?, int>, m: map<^() -> int, int>, n: map<^stream<int>, int>
  o: map<^Path, int>, p: map<^Error, int>
}
",
        &["R-5.3-2"; 16],
    );
}

#[test]
fn what_is_wrong_once_the_arguments_are_known() {
    let solved = refused(
        "table Hut { name: str }
type Table<K, V> { rows: map<K, V> }
type Ref<T> = id<T>
type Deep<K> { inner: Table<[K], int> }
type Good { a: Table<str, json>, b: Ref<Hut>, c: Deep<int> }
type Bad { a: Table<^json, json>, b: Ref<^int>, c: Deep<^html>, d: [Table<^Hut, int>] }
fn f(a: Table<^json, int>) { let b: Ref<^Money> = a }
",
        &[
            "R-5.3-2",
            "R-5.1-T1-10",
            "R-5.3-2",
            "R-5.3-2",
            "R-5.3-2",
            "R-5.1-T1-10",
        ],
    );
    assert_eq!(
        solved.contents("Bad"),
        "{ a: Table<json, json>, b: Ref<int>, c: Deep<html>, d: [Table<Hut, int>] }"
    );
}

#[test]
fn a_function_shows_its_type_parameters() {
    accepted(
        "type Pair<A, B> { a: A, b: B }
fn a<T>(x: T) { }
fn b<T, U>(x: [T], y: map<str, U?>) { }
fn c<T>(x: (int) -> T) { }
fn d<T>(x: Pair<int, T>) { }
fn e<T>(x: { a: { b: T } }) { }
type Unused<T> { a: int }
enum UnusedToo<T> { a }
",
    );
    refused(
        "type Ghost<T> = int
type Held<T> { a: int }
fn a<^T>() -> T { }
fn b<T, ^U>(x: T) -> U { }
fn c<^T>(x: Ghost<T>) { }
fn d<^T>() { let x: [T] = [] }
",
        &["R-5.9-3"; 4],
    );
    // A record that has the parameter holds it, whatever its fields are.
    accepted("type Held<T> { a: T }\nfn a<T>(x: Held<T>) { }\n");
}

#[test]
fn a_parameter_with_a_mistake_says_nothing_about_type_parameters() {
    refused(
        "fn a<T>(x: ^Nope) { }\nfn b<T>(x: [^void]) { }\n",
        &["R-4.4-2", "R-5.1-P3"],
    );
}

#[test]
fn rows_handles_and_functions_stand_anywhere() {
    let solved = accepted(
        "table Hut { name: str }
type A { rows: [Hut], s: stream<int>, f: [() -> int], by: map<str, Socket<int, int>> }
enum B { a(row: Hut, q: query<Hut>) }
",
    );
    assert_eq!(
        solved.contents("A"),
        "{ rows: [Hut], s: stream<int>, f: [() -> int], by: map<str, Socket<int, int>> }"
    );
}

#[test]
fn a_mistake_leaves_the_rest_of_the_type() {
    let solved = refused(
        "type A { a: map<str, ^Money<int>>, b: (^void, int) -> [^Page] }\n",
        &["R-5.9-2", "R-5.1-P3", "R-5.9-2"],
    );
    assert_eq!(
        solved.contents("A"),
        "{ a: map<str, <error>>, b: (<error>, int) -> [<error>] }"
    );
}

#[test]
fn the_names_in_a_header_are_known() {
    let solved = accepted(
        "type Bird { ring: int }
type A<T> { a: [Bird], b: map<str, Page<T>>, c: Bird.{ ring } }
fn f(a: Bird, b: Money) -> Bird { a }
",
    );
    assert_eq!(
        solved.mentions("A"),
        [
            "Bird is Bird",
            "Page is Page<A.T>",
            "T is A.T",
            "Bird is Bird",
            "ring of Bird",
        ]
    );
    assert_eq!(
        solved.mentions("f"),
        ["Bird is Bird", "Money is Money", "Bird is Bird"]
    );
}

#[test]
fn what_is_refused_has_no_mention() {
    let solved = refused(
        "type Bird { ring: int }
type A { a: ^Nope, b: ^Page, c: Bird.{ ^nope, ring }, d: ^void }
",
        &["R-4.4-2", "R-5.9-2", "R-5.8-T1-1", "R-5.1-P3"],
    );
    assert_eq!(solved.mentions("A"), ["Bird is Bird", "ring of Bird"]);
}

#[test]
fn a_second_type_parameter_of_one_name_is_not_missed() {
    let solved = solve("fn f<T, T>() { }\nfn g<T, U, T>(x: U) { }\n");
    assert_eq!(solved.reports(), ["R-5.9-3 at `T`"; 2]);
    assert_eq!(
        solved.placed(),
        ["main.ryo:1:6 R-5.9-3", "main.ryo:2:6 R-5.9-3"]
    );
}

#[test]
fn a_parameter_that_a_record_type_does_not_use() {
    // The name of a record type holds its arguments. An alias holds what it
    // stands for.
    refused(
        "type Rec<T> { a: int }
type Same<T> = { a: int }
fn e<T>(x: Rec<T>) -> int { x.a }
fn f<^T>(x: Same<T>) -> int { x.a }
",
        &["R-5.9-3"],
    );
}

#[test]
fn the_fields_of_a_record_type_in_place_are_mentioned() {
    let solved = accepted(
        "type A { a: { b: int, c: str } }
fn f(a: { b: int }) -> int { 1 }
",
    );
    let of = "of { b: int, c: str }";
    let mentions = solved.mentions("A");
    assert!(mentions.contains(&format!("b {of}")), "{mentions:?}");
    assert!(mentions.contains(&format!("c {of}")), "{mentions:?}");
    let mentions = solved.mentions("f");
    assert!(
        mentions.contains(&"b of { b: int }".to_owned()),
        "{mentions:?}"
    );
}
