//! Which expressions of headers have a site, in what order, and how the later
//! tasks find them.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use support::{World, accepted, refused, solve};

const PROGRAM: &str = "type Bird { ring: int = 1, seen: { at: int = 2, by: [{ n: int = 3 }] }
  require ring > 0 else \"\"
}
type Same = { a: int = 4 }
enum Rank { low, high(of: int = 5) }
error Lost(what: str = \"six\") -> 404
table Hut { name: str = \"seven\", meta: { m: int = 8 }
  policy read = nine()
  require name != \"\" else \"\"
}
fn f<T>(a: T, b: { x: int = 10 } = { x: 11 }, c: ({ y: int = 12 }) -> int = q => 13) -> { z: int = 14 } {
  let one: { p: int = 15 } = { p: 16 }
  let two = (r: { s: int = 17 }) => r
  { z: 18 }
}
fn nine() -> bool { true }
let top: { t: int = 19 } = { t: 20 }
context who: { w: int = 21 } { { w: 22 } }
job sweep(a: int = 23) with { every: 5m, retries: 24 } { }
get \"/a/{id}\" (id: int in f(25), q: str = \"26\") with { public: true, limit: 27 } { 28 }
group \"/b\" with { limit: 29 } {
  require nine() else 30
  get \"/c\" (a: int = 31) => nine
  group \"/d\" {
    require nine() else 32
    get \"/e\" { let z: { v: int = 33 } = 34 }
  }
}
client c with { base: \"x\" } {
  fn a(x: int = 35) -> int = get \"/a\" with { timeout: 36s }
}
on Bird(u) with { retries: 37 } { }
test \"x\" { let q: { r: int = 38 } = { r: 39 } }
";

#[test]
fn every_site_of_a_program() {
    let solved = accepted(PROGRAM);
    assert_eq!(
        solved.sites(),
        [
            "Bird.ring at `1`",
            "Bird.at at `2`",
            "Bird.n at `3`",
            "Bird.require at `ring > 0`",
            "Same.a at `4`",
            "Rank.case1.of at `5`",
            "Lost.what at `\"six\"`",
            "Hut.name at `\"seven\"`",
            "Hut.m at `8`",
            "Hut.read at `nine()`",
            "Hut.require at `name != \"\"`",
            "f.x at `10`",
            "f.param1 at `{ x: 11 }`",
            "f.y at `12`",
            "f.param2 at `q => 13`",
            "f.z at `14`",
            "f.p at `15`",
            "f.s at `17`",
            "top.t at `19`",
            "who.w at `21`",
            "sweep.param0 at `23`",
            "sweep.every at `5m`",
            "sweep.retries at `24`",
            "get /a/{id}.in0 at `f(25)`",
            "get /a/{id}.param1 at `\"26\"`",
            "get /a/{id}.public at `true`",
            "get /a/{id}.limit at `27`",
            "group /b.limit at `29`",
            "group /b.require at `require nine() else 30`",
            "group /b.get /c.param0 at `31`",
            "group /b.group /d.require at `require nine() else 32`",
            "group /b.group /d.get /e.v at `33`",
            "c.base at `\"x\"`",
            "c.a.param0 at `35`",
            "c.a.timeout at `36s`",
            "on Bird.retries at `37`",
            "test x.r at `38`",
        ]
    );
}

#[test]
fn a_site_is_found_by_the_start_of_its_expression() {
    let marked = PROGRAM
        .replace("= 10 }", "= ^10 }")
        .replace("= { x: 11 }", "= ^{ x: 11 }")
        .replace("= 31)", "= ^31)")
        .replace("name != ", "^name != ");
    let solved = accepted(&marked);
    let labels = [
        ("Hut", "Hut.require"),
        ("f", "f.x"),
        ("f", "f.param1"),
        ("group /b.get /c", "group /b.get /c.param0"),
    ];
    for (mark, (owner, label)) in labels.into_iter().enumerate() {
        let site = solved.site_at(owner, mark).expect("it has a site");
        assert_eq!(solved.types().label(site), format!("app.{label}"));
        // Another owner has none there.
        assert_eq!(solved.site_at("top", mark), None);
    }
}

#[test]
fn the_type_that_a_default_must_have() {
    let solved = accepted(
        "type A<T> { a: int(1..) = ^1, b: { c: [T] = ^[] } }
enum E { a(x: str? = ^null) }
error F(a: float = ^1.5) -> 400
table T { a: decimal = ^1.5, u: T? = ^null }
fn f(a: { b: bytes = ^g() }, c: int = ^1) { let d: { e: time = ^g() } = 1 }
fn g() { }
",
    );
    let owners = ["A", "A", "E", "F", "T", "T", "f", "f", "f"];
    let types: Vec<String> = owners
        .into_iter()
        .enumerate()
        .map(|(mark, owner)| {
            let site = solved.site_at(owner, mark).expect("it has a site");
            match solved.answers.default_type(site) {
                Some(ty) => solved.show(ty),
                None => "none".to_owned(),
            }
        })
        .collect();
    assert_eq!(
        types,
        [
            "int(1..)", "[A.T]", "str?", "float", "decimal", "id<T>?", "bytes", "none", "time",
        ]
    );
}

#[test]
fn a_site_of_a_declaration_with_type_parameters_takes_them() {
    let solved = accepted(
        "type A<X, Y> { a: X, b: Y, c: int = 1 }
type B { ...A<int, str> }
fn f<T>(a: ^{ x: T, y: int = 1 }) { }
",
    );
    // `show` leaves out the arguments of a default in a declared record.
    assert_eq!(solved.written(), ["{ x: f.T, y: int = f.y<f.T> }"]);
    assert_eq!(
        solved.contents("B"),
        "{ a: int, b: str, c: int = A.c<int, str> }"
    );
}

#[test]
fn parameters_are_counted_as_they_are_written() {
    let solved = refused(
        "fn f(a: int, ^a: int = 1, b: int = 2) { }
get \"/x/{b}\" (a: int, b: int in f(1)) { 1 }
",
        &["R-4.4-4"],
    );
    assert_eq!(
        solved.sites(),
        [
            "f.param1 at `1`",
            "f.param2 at `2`",
            "get /x/{b}.in1 at `f(1)`"
        ]
    );
}

#[test]
fn an_option_named_twice() {
    let solved = refused(
        "job a() with { every: 1m, retries: 1, ^every: 2m, ^retries: 3 } { }\n",
        &["R-5.4-5"; 2],
    );
    assert_eq!(solved.sites(), ["a.every at `1m`", "a.retries at `1`"]);
}

#[test]
fn an_option_in_short_form() {
    let solved = accepted("let every = 1m\njob a() with { every, retries: 1 } { }\n");
    assert_eq!(solved.sites(), ["a.every at `every`", "a.retries at `1`"]);
}

#[test]
fn what_is_left_out_has_no_site() {
    let solved = refused(
        "type A { a: int, ^a: { b: int = 1 } = { b: 2 } }
type B = A.{ a, ^a.{ b } }
type C { a: ^Page = 3, b: ^Nope = 4 }
",
        &["R-5.4-5", "R-5.4-5", "R-5.9-2", "R-4.4-2"],
    );
    // What only became a mistake keeps its site.
    assert_eq!(solved.sites(), ["C.a at `3`", "C.b at `4`"]);
}

#[test]
fn a_cyclic_alias_keeps_its_sites() {
    let solved = refused("type ^A = [{ a: A, b: int = 1 }]\n", &["R-5.1-P2"]);
    assert_eq!(solved.contents("A"), "<error>");
    assert_eq!(solved.sites(), ["A.b at `1`"]);
}

#[test]
fn the_sites_of_the_library_come_first() {
    let solved = accepted("type A { a: int = 1 }\n");
    let sites = solved.program.program().sites().iter();
    let labels: Vec<&str> = sites.map(|(id, _)| solved.types().label(id)).collect();
    assert_eq!(labels.last(), Some(&"app.A.a"));
    assert_eq!(labels.len(), 2);
    assert!(labels[0].ends_with("NotFound.what"), "{labels:?}");
}

#[test]
fn the_types_in_bodies() {
    let solved = accepted(
        "type Bird { ring: int, name: str }
fn f(a: ^[Bird]) -> ^int {
  let b: ^map<str, Bird> = a
  var c: ^int(1..) = 3
  for d in a {
    let e = a.map((x: ^Bird, y) => x.{ ring, ...^Bird })
  }
  1
}
let g: ^str? = \"\"
test \"a\" { let h: ^() -> void = 1 }
",
    );
    assert_eq!(
        solved.written(),
        [
            "[Bird]",
            "int",
            "map<str, Bird>",
            "int(1..)",
            "Bird",
            "Bird",
            "str?",
            "() -> void"
        ]
    );
    // The header has the names of the header alone.
    assert_eq!(solved.mentions("f"), ["Bird is Bird"]);
    let (file, at) = solved.marks[2];
    let written = solved.answers.written(file, at).expect("it is written");
    let names: Vec<String> = written
        .mentions
        .iter()
        .map(|one| solved.mention(one))
        .collect();
    assert_eq!(names, ["Bird is Bird"]);
    assert_eq!(solved.text(written.ty.span), "map<str, Bird>");
}

#[test]
fn a_type_in_a_type_is_not_found_alone() {
    let solved = accepted("type A { a: [^int], b: map<str, ^int> }\n");
    assert_eq!(solved.written(), ["none", "none"]);
}

#[test]
fn a_mistake_in_a_body_is_refused_here() {
    refused(
        "fn f() {
  let a: ^Page = 1
  let b = (x: map<^json, int>) => x.{ a, ...^Nope }
  let c: { d?: int = ^3, e: int, ^e: int(^2..1) } = 1
}
",
        &[
            "R-5.9-2",
            "R-5.3-2",
            "R-4.4-2",
            "R-5.4-3",
            "R-5.4-5",
            "R-5.5-T1-1",
        ],
    );
}

#[test]
fn the_prelude_is_read_as_the_program_is() {
    let hello = "type Greeting { text: ^str = \"hi\" }
pub fn greet(g: ^Greeting) -> ^str { let a: ^[Greeting] = 1 }
";
    let world = World::new(&[("main.ryo", "let a: ^int = 1\n")]).prelude(&[("hello.ryo", hello)]);
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let written = solved.written();
    assert_eq!(written.len(), 5);
    assert!(written.iter().all(|one| one != "none"), "{written:?}");
    let world = World::new(&[]).prelude(&[("hello.ryo", "type A { a: Page }\n")]);
    assert_eq!(world.solve().reports(), ["R-5.9-2 at `Page`"]);
}

#[test]
fn a_parser_error_silences_its_declaration_alone() {
    let solved = solve(
        "type A { a: Page, : }
type B { a: Page }
group \"/g\" {
  get \"/a\" (a: Page) { : }
  get \"/b\" (a: Page) { 1 }
}
fn f(a: Page) { }
",
    );
    let own: Vec<String> = solved.placed();
    assert_eq!(own, ["main.ryo:2:13 R-5.9-2", "main.ryo:7:9 R-5.9-2"]);
    assert!(solved.answers.is_incomplete(solved.def("A")));
    assert!(!solved.answers.is_incomplete(solved.def("B")));
}
