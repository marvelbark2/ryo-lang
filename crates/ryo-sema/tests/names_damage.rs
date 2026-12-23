//! What holds for programs that are cut, damaged, very deep or listed in
//! another order. `World::solve` checks the order of the definitions and that
//! no name is forgotten, for each program here as for every other test.

#![forbid(unsafe_code)]

#[path = "names_support.rs"]
mod support;

use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, TokenSource};
use std::collections::BTreeMap;
use support::{World, means, refused_in};

/// A program with every form of declaration, statement and expression that
/// has names, in several modules.
const FILES: &[(&str, &str)] = &[
    (
        "main.ryo",
        "use boats.{ Boat, launch }
use boats.crew
use boats.crew.{ Sailor }
use std.log
use std.{ now }
use lib.{ Rope }

/// Who is asking.
pub context captain: Boat? { req.path is \"/\" }

let limit = 3
private let double = (n: int) => n * limit

type Trip<T> {
  boat: Boat = first(), cargo: [T], days: int = limit
  require days > 0 && cargo.all { c => days > limit } else \"no\"
}

type Long { ...Rope, days: int
  require days > length else \"no\" }

enum Wind { calm, gusts(knots: int, from: str = \"\") }

error Sunk(boat: str = \"\") -> 410

fn first() -> Boat { throw Sunk(boat: \"a\") }
fn sail(b: Boat, w: Wind) -> int { sail(b.name) }
fn sail(b: str, n: int = limit) -> int {
  let { a, b: c } = { a: n, b: 2 }
  let [d, ...e] = [a, c]
  var total = d
  total += e.len() + double(total)
  for x in e { total = x }
  for i, x in e { total = i + x }
  while total > limit { total -= 1 }
  parallel {
    let left = first()
    let right = crew.count(boat: first()) catch { Sunk(boat) => boat.len(), _ => 0 }
  }
  defer log.info(\"{left.name}\")
  total + right
}

fn Card(wind: Wind, children: html) -> html {
  <section class={wind == .calm}>
    {if wind is .gusts(knots) && knots > limit { <b>{knots}</b> } else { children }}
    {for boat in [first()] { <crew.Badge boat={boat} /> }}
    <Deferred of={Card} />
  </section>
}

fn judge(w: Wind, xs: [int]) -> int {
  require w is .gusts(from, knots) else throw Sunk
  match xs {
    [a, ...rest] if a > knots => rest.len()
    [] | [_] => from.len()
    many => many.map { it + 1 }.len()
  }
}

table Harbour as \"harbours\" {
  name: str key
  boats: [Boat] via Sailor
  depth: int(min: limit) = limit
  index (depth)
  require depth > limit && name != \"{id}\" else \"no\"
  policy read = it.depth > limit
}

group \"/h\" with { public: true, days: limit } {
  require captain else throw Sunk
  get \"/{h}\" (h: Harbour in captain.harbours, q: int = h.depth) { h.{ id, boats.{ name }, n: q } }
  post \"/\" => crew.sign_on
}

on Sunk => launch
on Sunk (gone) { log.info(gone.boat) }
job nightly(at: time = now()) with { every: limit } { launch(at) }
client port with { base: \"\" } { fn tide(day: date, n: int = limit) -> Trip<int> = get \"/{day}\" }
test \"it floats\" { with_context(captain: first()) { launch(now()) } }
",
    ),
    (
        "boats/a.ryo",
        "pub type Boat { id: int, name: str }\npub job launch(at: time) { hull(at) }\n\
         private fn hull(at: time) -> date { date(at) }\n",
    ),
    (
        "boats/crew/a.ryo",
        "pub fn count(boat: Boat) -> int { 1 }\npub fn Badge(boat: Boat) -> html { <i>{boat.name}</i> }\n\
         pub fn sign_on() -> void { }\npub table Sailor { name: str }\n",
    ),
];

fn sample() -> World {
    World::new()
        .needs("lib", Some(1))
        .files(FILES)
        .package("lib")
        .file("a.ryo", "pub type Rope { length: int }\n")
}

/// The sample without its largest file.
fn small() -> World {
    let world = World::new().needs("lib", Some(1)).files(&FILES[1..]);
    world
        .package("lib")
        .file("a.ryo", "pub type Rope { length: int }\n")
}

/// The sample with another text for its largest file. `^` marks nothing here,
/// so none may be in it.
fn with_main(text: &str) -> World {
    let mut world = World::new().needs("lib", Some(1)).files(&FILES[1..]);
    world = world.file("main.ryo", text);
    world
        .package("lib")
        .file("a.ryo", "pub type Rope { length: int }\n")
}

/// Resolves damaged programs, and lists what is broken in any: one line for
/// each kind of place.
#[track_caller]
fn all_hold(programs: impl Iterator<Item = String>) {
    let mut broken = BTreeMap::new();
    for text in programs {
        for one in with_main(&text).solve_anyhow().broken() {
            let place = one.split(':').next().unwrap_or_default().to_owned();
            broken.entry(place).or_insert(one);
        }
    }
    let broken: Vec<String> = broken.into_values().collect();
    assert!(broken.is_empty(), "{broken:#?}");
}

/// The tokens of a text, as ranges. Read without the parser's help, some
/// parts of markup and strings are cut in other places than it would.
fn pieces(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut lexer = Lexer::new(text);
    let next = || {
        let token = lexer.next_token(LexContext::Code);
        (token.kind != SyntaxKind::EOF).then(|| token.range.to_usize())
    };
    std::iter::from_fn(next).collect()
}

/// Checks that the parser finds something in a file, and that nothing is
/// said about its names.
#[track_caller]
fn only_the_parser_speaks(text: &str) {
    let solved = World::new().file("main.ryo", text).solve();
    assert_eq!(solved.reports(), [""; 0], "{text}");
    assert!(!solved.all_reports().is_empty(), "{text}");
}

#[test]
fn a_declaration_that_did_not_parse_draws_no_report() {
    for text in [
        // An expression, a head, a parameter or a hole that is not whole.
        "fn half(n: int) -> int {\n let rest = 1\n (half(n) catch rest)\n}\n",
        "fn count() -> int {\n for n in { step: 2 } { half(n) }\n 1\n}\n",
        "fn is_on() -> int {\n if { on: true }.on { 3 } else { 4 }\n}\n",
        "fn seven(n: int) -> int {\n let g: (int) -> int = (m * 2) => 7\n g(n)\n}\n",
        "fn each(all: [int]) -> int {\n for\n one in all { one }\n 1\n}\n",
        "fn late() -> int {\n let\n m = 2\n m\n}\n",
        "fn Box(of: int) -> html { <i>{of}</i> }\nfn Two() -> html { <Box of={high: 3} /> }\n",
        // What a declaration says of itself.
        "let std = (\n",
        "pub fn size() { let }\n",
        "client c {\n fn a() -> int = get \"/\"\n fn a() -> Nope = get\n}\n",
        "fn now() -> time { let }\n",
        "type Money { cents int }\n",
        "fn f<T, T>(a: T b: T) -> T { a }\n",
        // Its other parts, before and behind the mistake.
        "fn f(a: Nope, a: int) -> Gone { let }\n",
        "type Hold { size: Nope\n = 1 }\n",
        "group \"/\" { get \"/a\" { nope }\n get \"/b\" { let }\n get \"/c\" { nada } }\n",
        "job j() with { every: nope, } { 1 2 }\n",
        "get \"/\" with { if } { nope }\n",
        "client c with { base: \"\", match } { }\n",
        "use nope.{ a b }\n",
        // The mistake can be its first word.
        "pub test \"it\" { nope }\n",
        "private use nope.x\n",
        "use std.{ nope, 1 }\n",
    ] {
        only_the_parser_speaks(text);
    }
}

#[test]
fn a_declaration_says_whether_it_could_be_read() {
    let solved = World::new()
        .files(&[
            (
                "a.ryo",
                "}\nlet first = 1\n/// The mistake is behind it.\nfn f() -> int { 1 }\n) ]\n\
                 type T { a: int, 1 }\ntype U { a: int }\nuse m.{ x 1 }\nuse m\n\
                 group \"/a\" {\n get \"/1\" { 1 }\n group \"/b\" { get \"/2\" { let }\n get \"/3\" { 1 } }\n}\n\
                 group \"/c\" { get \"/4\" { 1 } }\n\
                 client c {\n fn one() -> int = get \"/\"\n fn two() -> int = get\n}\n\
                 client d { fn one() -> int = get \"/\" }\nlet last = 1 + (\n",
            ),
            ("m/a.ryo", "pub let x = nope\n"),
        ])
        .file_with_bad_bytes("z.ryo", "let bytes = 1 // ?\nlet both = ) // ?\n")
        .prelude(&[(
            "a.ryo",
            "fn read(a: int) -> int { a }\nfn lost(a: int) -> int { let }\n",
        )])
        .solve();
    let names = &solved.resolved.names;
    let show = |is: bool| -> Vec<&str> {
        let all = names.declarations().filter(|one| one.unparsed == is);
        all.map(|one| solved.path(one.def)).collect()
    };
    let broken = [
        "lost",
        "f",
        "T",
        "use m",
        // All that is in it, also what stands before the mistake.
        "group /a",
        "group /a.get /1",
        "group /a.group /b",
        "group /a.group /b.get /2",
        "group /a.group /b.get /3",
        "c",
        "c.one",
        "c.two",
        "last",
        "both",
    ];
    assert_eq!(show(true), broken);
    let whole = [
        "read",
        "first",
        "U",
        "use m~2",
        "group /c",
        "group /c.get /4",
        "d",
        "d.one",
        "bytes",
        "m.x",
    ];
    assert_eq!(show(false), whole);
    // A type of the library has no syntax that could be wrong.
    let solved = World::new().file("a.ryo", "let a = std.Money\n").solve();
    let first = ryo_sema::ty::Id::new(0);
    assert_eq!(solved.resolved.names.declaration(first), None);
}

#[test]
fn a_use_that_did_not_parse_draws_no_warning() {
    let world = |line: &str| {
        let files = [("main.ryo", line), ("m/a.ryo", "pub let len = 1\n")];
        World::new().files(&files).solve().reports()
    };
    let hides = ["m/a.ryo:1:9 R-4.4-1", "main.ryo:1:9 R-4.4-1"];
    assert_eq!(world("use m.{ len }\n"), hides);
    assert_eq!(world("use m.{ len 1 }\n"), hides[..1]);
}

#[test]
fn a_byte_that_is_no_text_is_no_mistake_of_a_declaration() {
    let solved = World::new()
        .file_with_bad_bytes("main.ryo", "let a = nope // ?\nlet b = nada\n")
        .solve();
    assert_eq!(solved.all_reports().len(), 3, "{:#?}", solved.all_reports());
    assert_eq!(
        solved.reports(),
        ["main.ryo:1:9 R-4.4-2", "main.ryo:2:9 R-4.4-2"]
    );
}

#[test]
fn a_mistake_behind_a_declaration_belongs_to_it() {
    // At the end of the file, at the end of its line, on its line, and on a
    // line before the next one.
    for text in [
        "let g = nope + (",
        "let g = nope + (\n",
        "fn f(a: Nope) -> int\n",
        "let a = nope b\nlet c = 1\n",
        "let a = nope\n}\nlet c = 1\n",
        "let a = nope\nstruct Boat\n",
    ] {
        only_the_parser_speaks(text);
    }
    // Before the first there is none that it could belong to.
    let solved = World::new().file("main.ryo", "}\nlet a = ^nope\n").solve();
    support::refused_in_spite_of("R-4.4-2", &solved, 1);
}

#[test]
fn a_declaration_beside_one_that_did_not_parse_is_judged() {
    let solved = World::new()
        .file(
            "main.ryo",
            "let a = ^nope\nfn f(a: Nope) -> int { let }\nlet b = ^nada\nfn ^std() -> int { 1 }\n",
        )
        .solve();
    let mut expected = solved.marked();
    for (one, rule) in expected
        .iter_mut()
        .zip(["R-4.4-2", "R-4.4-2", "R-4.7-T1-3"])
    {
        *one = format!("{one} {rule}");
    }
    assert_eq!(solved.reports(), expected);
}

#[test]
fn the_name_of_a_declaration_that_did_not_parse_is_declared() {
    // What others say of it stands, and the names in it have a meaning.
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "fn f(b: ^Box, n: int) -> int { let = ^n + ^size\n ^gone }\nlet size = ^f(1)\n\
                 type Box { a: int, 1 }\nlet ^Box2 = 1\n",
            ),
            (
                "m/a.ryo",
                "let own = ) 1\nfn a(a: int) -> int { let }\nlet b = )\n",
            ),
            (
                "m/b.ryo",
                "fn a(b: int) -> int { 1 }\nlet b = 1\nlet b = )\nfn a(c: int) -> int { let }\n",
            ),
            ("z.ryo", "fn g() -> int { m.own }\n"),
        ])
        .solve();
    assert_eq!(
        solved.reports(),
        [
            // The second one that did not parse is not reported.
            "m/b.ryo:1:4 R-4.6-4",
            "m/b.ryo:2:5 R-4.2-3",
            "z.ryo:1:19 R-4.3-3",
        ]
    );
    let expected = ["Box", "param n 1:14", "size", "error", "call fn f", "open"];
    assert_eq!(solved.meanings(), expected);
}

#[test]
fn what_is_wrong_with_a_directory_is_said_whatever_its_first_file_holds() {
    let solved = World::new()
        .files(&[
            ("Shop/a.ryo", "let a = (\n"),
            ("log/a.ryo", "let a = (\n"),
            ("m/req/a.ryo", "let a = (\n"),
        ])
        .solve();
    let mut found = solved.reports();
    found.sort();
    assert_eq!(
        found,
        [
            "Shop/a.ryo:1:1 R-4.1-3",
            "log/a.ryo:1:1 R-4.4-1",
            "m/req/a.ryo:1:1 R-4.7-T1-2",
        ]
    );
}

#[test]
fn a_default_without_its_name_is_no_type() {
    // One meaning for one token, wherever something with a default stands.
    let used = "type Barrel { a: int }\n";
    for text in [
        "type Hold { = ^Barrel }",
        "table Hold { a: int\n = ^Barrel }",
        "enum Hold { a(= ^Barrel) }",
        "error Hold(= ^Barrel) -> 400",
        "fn f(= ^Barrel) -> int { 1 }",
        "fn f(a: { = ^Barrel }) -> int { 1 }",
        "job j(= ^Barrel) { 1 }",
        "get \"/\" (= ^Barrel) { 1 }",
        "client c {\n fn f(= ^Barrel) -> int = get \"/\"\n}",
    ] {
        let text = format!("{used}{text}\n");
        let solved = World::new().file("main.ryo", &text).solve();
        assert_eq!(solved.reports(), [""; 0], "{text}");
        let found = solved.meanings();
        assert!(
            found == ["Barrel"] || found == ["open"],
            "{text}: {found:?}"
        );
    }
    // Where only the `:` is missing, the type is still read.
    let text = format!("{used}type Hold {{ a ^Barrel = ^Barrel }}\ncontext c ^Barrel {{ 1 }}\n");
    let solved = World::new().file("main.ryo", &text).solve();
    assert_eq!(solved.meanings(), ["Barrel"; 3]);
}

#[test]
fn what_may_have_been_declared_where_nothing_was_read_is_not_missed() {
    // Each beginning swallows the declarations after it, or some of them.
    let lost = "fn sail(n: int) -> int { n }\npub type Boat { a: int }\nlet crew = 1\n\
                enum Wind { calm }\nerror Sunk -> 400\ntable Port { a: int }\n\
                context pilot: int { 1 }\njob tow() { 1 }\nclient harbour { }\n";
    let uses = "fn f(b: Boat, w: Wind, p: Port) -> int { sail(crew) + pilot }\n\
                on Sunk => tow\nfn g() -> int { harbour.x + m.crew }\nuse m.{ sail, Boat }\n";
    let uses_all = uses.split_once("\nuse").expect("the line is there").0;
    for text in [
        "fn a() -> int {\n 1\n",
        "fn a() -> int {\n if true { 1\n}\n",
        "type A { a: int\n",
        "table A { a: int\n",
        "enum A { a,\n",
        "let a = (\n",
        "let a = [1,\n",
        "let a = f({ a: 1,\n",
        "client a {\n",
        "group \"/\" {\n",
        "fn A() -> html { <p>x</b> }\n",
        "fn A() -> html { <p>x }\n",
        "let a = \"x\n",
        "let a = \"\"\"x\n",
        "\"x\n",
        "fn A() -> html { <p title=\"x>y</p> }\n",
        "use b.{ a,\n",
    ] {
        let world = World::new()
            .file("a.ryo", uses_all)
            .file("b.ryo", &format!("{text}{lost}"))
            .file("m/a.ryo", &format!("{text}pub let crew = 1\n"));
        let solved = world.solve();
        assert_eq!(
            solved.reports(),
            [""; 0],
            "{text}{:#?}",
            solved.all_reports()
        );
        assert!(!solved.all_reports().is_empty(), "{text}");
        let world = World::new()
            .file(
                "a.ryo",
                "use m.{ sail, Boat }\nfn f(b: Boat) -> int { sail(b) }\n",
            )
            .file("m/a.ryo", &format!("{text}pub {lost}"));
        assert_eq!(world.solve().reports(), [""; 0], "{text}");
    }
}

#[test]
fn a_module_that_may_be_a_lost_declaration_is_not_missed() {
    // Behind the path of a `use`, whatever the name was to be there.
    let solved = World::new()
        .files(&[
            ("a.ryo", "use m.lost\nuse m.{ lost }\nuse m.^gone\n"),
            ("m/a.ryo", "let a = (\nlet lost = 1\n"),
        ])
        .solve();
    support::refused_in_spite_of("R-4.5-2", &solved, 1);
}

#[test]
fn a_name_that_a_declaration_lost_is_not_missed() {
    for text in [
        "let: crew = 1\n",
        "let 2 crew = 1\n",
        "let) crew = 1\n",
        "let\" crew = 1\n",
        "lett crew = 1\n",
        "}\nlett crew = 1\n",
        "fn sail() -> int { 1 }\npub crew = 1\n",
        "use sail.{ x crew }\n",
        "use sail.{ x } crew }\n",
    ] {
        let solved = World::new()
            .file("a.ryo", "fn f() -> int { crew }\n")
            .file("b.ryo", text)
            .solve();
        assert_eq!(solved.reports(), [""; 0], "{text}");
        assert!(!solved.all_reports().is_empty(), "{text}");
    }
}

#[test]
fn a_name_from_a_use_that_was_not_read_is_not_missed() {
    let user = "fn g(b: Boat) -> int { sail(1) + crew.x }\n";
    for text in [
        "type T { a: int\nuse m.crew\nuse m.{ sail, Boat }\n}\n",
        "type T { a: int\n  use m.{\n sail,\n Boat\n }\nuse m.crew\n}\n",
        "let a = (\nuse m.{ sail, Boat }\nuse m.crew\n)\n",
        "fn a() -> int {\nuse m.crew\nuse m.{ sail, Boat\n",
        "}\nuse m.crew\nuse m.{ sail, Boat }\n",
    ] {
        let text = format!("{text}{user}");
        let solved = World::new().file("main.ryo", &text).solve();
        let reports = solved.reports();
        // A `use` that could be read is judged: here there is no `m`.
        let others = reports.iter().filter(|one| !one.ends_with(" R-4.5-2"));
        assert_eq!(others.count(), 0, "{text}{reports:#?}");
        assert!(!solved.all_reports().is_empty(), "{text}");
    }
    // One in front of the first declaration, as text of a string that is not
    // closed.
    let solved = World::new()
        .files(&[
            ("a.ryo", "\"\nuse m.crew\n"),
            ("b.ryo", "fn f() -> int { crew.x }\n"),
        ])
        .solve();
    assert_eq!(solved.reports(), [""; 0]);
    assert!(!solved.all_reports().is_empty());
    // Only a line that begins with the word can be one.
    let solved = World::new()
        .file("main.ryo", "// We use nope.\nlet a = (\n")
        .file("m/a.ryo", "let b = ( // use nope\n")
        .file("m/b.ryo", "let c = ^nope\n")
        .solve();
    support::refused_in_spite_of("R-4.4-2", &solved, 2);
}

#[test]
fn a_name_that_was_only_used_where_nothing_was_read_is_missed() {
    let solved = World::new()
        .files(&[
            (
                "a.ryo",
                "fn f(a: int) -> int { let b = ) nope + a\n a }\ntype T { a: int, ) Nada }\n",
            ),
            ("b.ryo", "fn g(t: ^Nada) -> int { ^nope }\n"),
            // Its name could be read, and that no other module sees it holds.
            ("m/a.ryo", "let own = )\n"),
            ("c.ryo", "fn h() -> int { ^own }\n"),
        ])
        .solve();
    let expected = solved
        .marked()
        .into_iter()
        .map(|one| format!("{one} R-4.4-2"));
    assert_eq!(solved.reports(), expected.collect::<Vec<_>>());
}

#[test]
fn two_first_types_that_break_off_alike_are_not_compared() {
    for ty in [
        "{ x: }",
        "[ ]",
        "map<str, >",
        "[int 3]",
        "(int) ->",
        "{ x: ) }",
    ] {
        let one = format!("fn f(a: {ty}) -> int {{ 1 }}\n");
        only_the_parser_speaks(&format!("{one}{one}"));
        // Nor is one with something that did break off compared as a whole one.
        let text = format!("{one}fn f(a: int) -> int {{ 1 }}\nfn f(a: [int]) -> int {{ 1 }}\n");
        only_the_parser_speaks(&text);
    }
}

#[test]
fn a_header_that_breaks_off_is_not_judged() {
    for header in [
        "pub fn f(a: int)",
        "pub fn f(a: int) @ { 1 }",
        "pub fn f(a: int) 3 { 1 }",
        "fn f(a: [int 3]) -> int { 1 }\nfn f(a: [int]) -> int { 1 }",
        "fn f(a: ) -> int { 1 }\nfn f(b: ) -> int { 1 }",
    ] {
        let solved = World::new()
            .file("main.ryo", &format!("{header}\n"))
            .solve();
        assert_eq!(solved.reports(), [""; 0], "{header}");
        assert!(!solved.all_reports().is_empty(), "{header}");
    }
}

#[test]
fn the_sample_is_right() {
    assert_eq!(sample().solve().all_reports(), [""; 0]);
}

#[test]
fn the_order_in_which_files_are_listed_does_not_show() {
    let mut world = sample();
    // Mistakes in several files, so that reports have an order too.
    world = world.package("more").files(&[
        ("b.ryo", "let x = a\nlet y = 1\nfn f() -> int { 1 }\n"),
        ("a.ryo", "let x = b\nlet y = 1\nfn f() -> int { 1 }\n"),
        ("c/d.ryo", "let y = x\nlet now = 1\n"),
        ("C/d.ryo", "let y = x\n"),
        ("log/z.ryo", ""),
        ("log/y/z.ryo", "let len = nope\n"),
    ]);
    let expected = world.solve().dump();
    assert!(expected.lines().count() > 250);
    for seed in 1..12 {
        world.shuffle = seed;
        assert_eq!(world.solve().dump(), expected, "seed {seed}");
    }
}

#[test]
fn a_cut_program_is_resolved_as_far_as_it_goes() {
    let text = FILES[0].1;
    let cuts = pieces(text).into_iter();
    all_hold(cuts.flat_map(|piece| [text[..piece.end].to_owned(), text[piece.start..].to_owned()]));
}

#[test]
fn a_program_without_one_of_its_tokens_is_resolved() {
    let text = FILES[0].1;
    let cuts = pieces(text).into_iter();
    all_hold(cuts.map(|piece| format!("{}{}", &text[..piece.start], &text[piece.end..])));
}

#[test]
fn a_program_with_a_token_too_many_is_resolved() {
    let text = FILES[0].1;
    let others = [
        "(", "}", "{", ".", "if", "x", "T", "=>", "...", "|", "is", "\n",
    ];
    let cuts = pieces(text).into_iter().enumerate();
    all_hold(cuts.flat_map(|(n, piece)| {
        let other = others[n * 7 % others.len()];
        let (before, after) = text.split_at(piece.start);
        let instead = &text[piece.end..];
        [
            format!("{before} {other} {after}"),
            format!("{before} {other} {instead}"),
        ]
    }));
}

#[test]
fn a_damaged_prelude_is_resolved_as_far_as_it_goes() {
    let text = "use std.log\npub fn show(m: std.Money) -> str { helper(m) }\n\
                fn helper(m: log.Line) -> str { \"\" }\npub fn len<A>(xs: [A]) -> int { 0 }\n\
                pub fn len(s: str) -> int { 1 }\ntype Line { at: std.log.Line }\n";
    let mut programs = Vec::new();
    for piece in pieces(text) {
        let (before, after) = (&text[..piece.start], &text[piece.end..]);
        programs.push(before.to_owned());
        programs.push(format!("{before}{after}"));
        for other in [".", "3", "}", "T"] {
            programs.push(format!("{before}{other} {after}"));
        }
    }
    for text in programs {
        let world = World::new().file("main.ryo", "fn f(m: Money) -> str { show(m) }\n");
        for file in ["a.ryo", "log/a.ryo"] {
            let solved = world.clone().prelude(&[(file, &text)]).solve_anyhow();
            assert_eq!(solved.broken(), [""; 0], "{text}");
        }
    }
}

#[test]
fn a_damaged_neighbour_costs_no_other_report() {
    // The declarations that could not be read are named elsewhere.
    let world = World::new().files(&[
        (
            "a.ryo",
            "fn f(t: Boat) -> int { crew + sail(t) + m.gone + ^other }\nuse m.{ gone }\n",
        ),
        ("b.ryo", "type Boat { a int\n) let crew = 1 fn sail( { }\n"),
        ("m/a.ryo", "pub let ) gone = 1\n"),
    ]);
    let solved = world.solve();
    let names = solved.resolved.names.files().last().map(|one| one.file());
    assert!(names.is_some());
    assert_eq!(
        solved.reports(),
        [format!("{} R-4.4-2", solved.marked()[0])]
    );
}

#[test]
fn what_could_not_be_read_has_no_names() {
    let solved = World::new()
        .file(
            "a.ryo",
            "fn f(a: int) -> int { let b = ) ^nope + ^a\n a }\n",
        )
        .solve();
    assert_eq!(solved.reports(), [""; 0]);
    assert!(!solved.all_reports().is_empty());
}

/// Terms joined by an operator: the parser nests them as deep as there are.
fn chain(first: &str, more: &str, times: usize) -> String {
    let mut text = String::from(first);
    for _ in 0..times {
        text.push_str(more);
    }
    text
}

#[test]
fn a_very_deep_tree_needs_no_deep_stack() {
    let long = 60_000;
    let sum = chain("a", " + a", long);
    let text = format!("let ok = 1\nfn f(a: int) -> int {{ {sum} + ^ok }}\n");
    means(&[("main.ryo", &text)], &["ok"]);

    let calls = chain("a", ".g(a)", long);
    let text = format!(
        "fn f(a: int) -> int {{ {calls}\n {} }}\n",
        chain("^b.c", ".d", long)
    );
    refused_in("R-4.4-2", &World::new().file("main.ryo", &text).solve());

    // Each test binds a name, and all of them reach the end of the chain.
    let tests: Vec<String> = (0..2_000)
        .map(|n| format!("(a is {{ x: x{n} }})"))
        .collect();
    let text = format!(
        "fn f(a: {{ x: int }}) -> int {{ if {} && ^x0 > ^x1999 {{ ^x7 }} else {{ 1 }} }}\n",
        tests.join(" && ")
    );
    let solved = World::new().file("main.ryo", &text).solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let found = solved.meanings();
    assert!(found[0].starts_with("pattern x0 ") && found[2].starts_with("pattern x7 "));

    let other = chain("if a > 1 { a }", " else if a > 1 { let b = a\n b }", 5_000);
    let text = format!("fn f(a: int) -> int {{ {other} else {{ ^a }} }}\n");
    means(&[("main.ryo", &text)], &["param a 1:6"]);
}

#[test]
fn deep_scopes_are_undone_in_order() {
    // As deep as a source may nest, and then back out.
    let depth = 40;
    let mut text = String::from("fn f(a: int) -> int {\n");
    for n in 0..depth {
        text += &format!("{{ let b{n} = a\n");
    }
    for n in (0..depth).rev() {
        text += &format!("b{n} }}\n");
        if n > 0 {
            text += &format!("b{}\n", n - 1);
        }
    }
    text += "a }\n";
    assert_eq!(
        World::new().file("main.ryo", &text).solve().all_reports(),
        [""; 0]
    );
}

#[test]
fn the_names_of_a_file_depend_on_declarations_alone() {
    // Another body in one file changes nothing in the others: what an
    // editor needs to keep the names of the files that nobody touched.
    let names = |world: World| {
        let solved = world.solve();
        let all = solved.resolved.names.files().iter();
        let others = all.filter(|one| solved.sources.file(one.file()).name() != "main.ryo");
        let shown = others.map(|names| {
            let entries = names.entries().iter();
            entries
                .map(|&(at, found)| (at, solved.show(names, found)))
                .collect::<Vec<_>>()
        });
        shown.collect::<Vec<_>>()
    };
    let text = FILES[0].1;
    let changed = text.replace("{ sail(b.name) }", "{ let y = b.name\n sail(y) + limit }");
    assert_ne!(text, changed);
    assert_eq!(names(with_main(text)), names(with_main(&changed)));
    assert_eq!(small().solve().all_reports(), [""; 0]);
}
