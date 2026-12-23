//! The levels of §4.4, visibility (§4.3), paths and `use` (§4.5), and what
//! the program gets.

#![forbid(unsafe_code)]

#[path = "names_support.rs"]
mod support;

use ryo_base::Symbol;
use ryo_sema::hir::{DefKind, Target, UseModule};
use ryo_sema::names::{Candidate, Item, Lookup};
use ryo_syntax::kinds::SyntaxKind;
use support::{Solved, World, means, refused, refused_in};

fn symbol(solved: &Solved, name: &str) -> Symbol {
    let names = solved.program().types.names();
    names.get(name).expect("the program has the name")
}

/// What a file finds under a name, for the question that needs no token.
fn lookup(solved: &Solved, file: &str, name: &str) -> String {
    let file = solved.sources.find(file).expect("it was loaded");
    answer(
        solved,
        solved.resolved.names.lookup(file, symbol(solved, name)),
    )
}

fn answer(solved: &Solved, found: Lookup) -> String {
    match found {
        Lookup::Found(item) => solved.item(item),
        Lookup::Hidden(def) => format!("hidden {}", solved.path(def)),
        Lookup::Nothing(why) => format!("nothing: {why:?}"),
    }
}

/// What a file finds behind a path, name by name, as long as something is
/// found; and whether what is missing is a mistake. A name that nothing in the
/// program has or could be resolved to has no symbol before it is asked for.
fn walk(solved: &mut Solved, file: &str, path: &str) -> (String, bool) {
    let program = &mut solved.resolved.program;
    let parts: Vec<Symbol> = path.split('.').map(|part| program.name(part)).collect();
    let mut parts = parts.into_iter().peekable();
    let names = &solved.resolved.names;
    let file = solved.sources.find(file).expect("it was loaded");
    let mut found = names.lookup(file, parts.next().expect("a path has a name"));
    let mut is_head = parts.peek().is_some();
    for part in parts {
        let Lookup::Found(item) = found else { break };
        let behind = names.member(file, item, part);
        found = behind.expect("no value stands before a name of these paths");
        is_head = false;
    }
    let is_mistake = match found {
        Lookup::Found(_) => false,
        Lookup::Hidden(_) => true,
        Lookup::Nothing(why) => why.is_mistake(is_head),
    };
    (answer(solved, found), is_mistake)
}

fn functions(solved: &Solved, file: &str, name: &str) -> Vec<String> {
    let file = solved.sources.find(file).expect("it was loaded");
    let found: Vec<Candidate> = solved.resolved.names.functions(file, symbol(solved, name));
    found.into_iter().map(|one| solved.candidate(one)).collect()
}

// ── Levels ─────────────────────────────────────────────────────────────────

#[test]
fn a_name_is_the_nearest_declaration() {
    means(
        &[
            ("main.ryo", "pub let x = 1\nfn f() -> int { ^x }\n"),
            ("shop/a.ryo", "let x = 2\nfn g() -> int { ^x + ^y }\n"),
            ("shop/b.ryo", "let y = 3\nfn h(x: int) -> int { ^x }\n"),
            ("shop/cart/c.ryo", "fn k() -> int { ^z + ^x }\n"),
            ("shop/d.ryo", "pub let z = 4\n"),
        ],
        // `shop` keeps its `x` to itself, so that of the root is the next.
        &["x", "shop.x", "shop.y", "param x 2:6", "shop.z", "x"],
    );
}

#[test]
fn declarations_have_no_order() {
    means(
        &[
            ("a.ryo", "fn f() -> Loan { ^later }\nlet later = ^other\n"),
            ("b.ryo", "type Loan { id: int }\nlet other = 1\n"),
        ],
        &["later", "other"],
    );
}

#[test]
fn the_first_level_decides_whatever_it_has() {
    means(
        &[
            (
                "main.ryo",
                "pub type Box { n: int }\npub fn pack() -> int { 1 }\n",
            ),
            (
                "a/a.ryo",
                "job pack() { 1 }\nfn Box(n: int) -> html { <p>{n}</p> }\n\
                 fn f(b: ^Box) -> int { let g = ^pack\n 1 }\n",
            ),
        ],
        &["fn a.Box", "a.pack"],
    );
}

#[test]
fn a_file_brings_names_in_before_its_module_is_asked() {
    means(
        &[
            ("a/a.ryo", "pub let x = 1\npub fn go() -> int { 1 }\n"),
            ("b/b.ryo", "use a.{ x, go }\nfn f() -> int { ^x + ^go() }\n"),
            ("b/c.ryo", "fn g() -> int { ^x }\n"),
            ("main.ryo", "pub let x = 2\n"),
        ],
        &["a.x", "call fn a.go", "x"],
    );
}

#[test]
fn the_private_functions_of_a_file_are_a_level_of_their_own() {
    let world = World::new().files(&[
        ("main.ryo", "pub fn f(a: bool) -> int { 1 }\n"),
        (
            "a/a.ryo",
            "private fn f(a: int) -> int { 1 }\nfn g() -> int { let h = ^f\n ^f(1) }\n",
        ),
        (
            "a/b.ryo",
            "fn f(a: str) -> int { 1 }\nfn k() -> int { let h = ^f\n ^f(1) }\n",
        ),
    ]);
    let solved = world.solve();
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(
        solved.meanings(),
        [
            "fn a.f",
            "call fn a.f, fn a.f~2, fn f",
            "fn a.f~2",
            "call fn a.f~2, fn f",
        ]
    );
    assert_eq!(
        functions(&solved, "a/a.ryo", "f"),
        ["fn a.f", "fn a.f~2", "fn f"]
    );
}

#[test]
fn behind_the_name_of_its_module_a_file_finds_its_private_functions_too() {
    // In the order of the declarations.
    means(
        &[
            (
                "a/a.ryo",
                "private fn f(a: int) -> int { 1 }\nfn g() -> int { a.^f(1) }\n",
            ),
            (
                "a/b.ryo",
                "fn f(a: str) -> int { 1 }\nfn h() -> int { a.^f(\"\") }\n",
            ),
        ],
        &["fn a.f a.f~2", "fn a.f~2"],
    );
}

#[test]
fn other_modules_have_the_public_ones_of_the_functions_with_a_name() {
    let own = "pub fn f(a: int) -> int { 1 }\nfn f(a: str) -> int { 1 }\nfn g() -> int { ^f(1) }\n";
    let solved = World::new()
        .files(&[
            ("a/a.ryo", own),
            ("a/b/b.ryo", "fn g() -> int { ^f(1) }\n"),
            ("main.ryo", "fn g() -> int { a.^f(1) }\n"),
        ])
        .solve();
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(
        solved.meanings(),
        ["call fn a.f a.f~2", "call fn a.f", "fn a.f"]
    );
}

#[test]
fn a_called_name_has_the_functions_of_every_level() {
    let world = World::new().files(&[
        ("main.ryo", "pub fn show(a: int) -> int { 1 }\npub let twice = (a: int) => a\n"),
        (
            "a/a.ryo",
            "fn show(a: str) -> int { 1 }\nfn show(a: bool) -> int { 1 }\n\
             fn twice(a: str) -> int { ^show(a) }\nfn g(show: int) -> int { ^show(1) + ^twice(1) }\n\
             fn h(x: int) -> int { x.^show() + ^x(1) + x.^twice() }\n",
        ),
    ]);
    let solved = world.solve();
    assert_eq!(solved.reports(), [""; 0]);
    let all = "fn a.show a.show~2, fn show, fn base/show#0";
    assert_eq!(
        solved.meanings(),
        [
            format!("call {all}"),
            format!("call param show 4:6, {all}"),
            "call fn a.twice, let twice".to_owned(),
            "open".to_owned(),
            "call param x 5:6".to_owned(),
            "open".to_owned(),
        ]
    );
    assert_eq!(
        functions(&solved, "a/a.ryo", "twice"),
        ["fn a.twice", "let twice"]
    );
}

#[test]
fn a_dot_call_keeps_a_variable_with_its_name() {
    means(
        &[(
            "main.ryo",
            "fn show(a: int) -> int { 1 }\n\
             fn g(show: (int) -> int, x: int) -> int { x.^show() + x?.^show() { 1 }\n x.^show }\n",
        )],
        &[
            "call param show 2:6, fn show, fn base/show#0",
            "call param show 2:6, fn show, fn base/show#0",
            "open",
        ],
    );
}

#[test]
fn a_called_name_with_another_first_meaning_has_that_alone() {
    means(
        &[
            (
                "main.ryo",
                "pub fn Loan(a: int) -> int { 1 }\npub fn go(a: int) -> int { 1 }\n",
            ),
            (
                "a/a.ryo",
                "type Loan { id: int }\njob go() { 1 }\n\
                 fn f(go: int) -> int { ^Loan(1)\n ^go(1) }\nfn g() -> int { ^go() }\n",
            ),
        ],
        &["call a.Loan", "call param go 3:6, a.go", "call a.go"],
    );
}

#[test]
fn modules_and_packages_are_the_fifth_level() {
    let world = World::new()
        .needs("lib", Some(1))
        .files(&[
            ("a/a.ryo", "fn f() -> int { ^b.^x + ^lib.^y + ^c.^z }\n"),
            (
                "a/b/b.ryo",
                "pub let x = 1\nfn g() -> int { ^c.^z + ^a.^b.^x }\n",
            ),
            ("c/c.ryo", "pub let z = 1\n"),
        ])
        .package("lib")
        .files(&[("main.ryo", "pub let y = 1\n")]);
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let (b, c) = (["module `a.b`", "a.b.x"], ["module `c`", "c.z"]);
    let mut expected = b.to_vec();
    expected.extend(["package lib", "lib.y"]);
    expected.extend(c);
    expected.extend(c);
    expected.push("module `a`");
    expected.extend(b);
    assert_eq!(solved.meanings(), expected);
}

#[test]
fn a_nearer_module_hides_a_farther_one_and_a_package() {
    let world = World::new()
        .needs("util", Some(1))
        .files(&[
            ("a/a.ryo", "fn f() -> int { ^util.^x }\n"),
            ("a/util/u.ryo", "pub let x = 1\n"),
            ("b/b.ryo", "fn f() -> int { ^util.x }\n"),
        ])
        .package("util")
        .file("main.ryo", "pub let x = 1\n");
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    assert_eq!(
        solved.meanings(),
        ["module `a.util`", "a.util.x", "package util"]
    );
}

#[test]
fn a_package_is_the_last_to_have_a_name() {
    // A module below the root has it before, and a declaration before that.
    // Nobody is told: the dependency can be given another key.
    let world = World::new()
        .needs("shop", Some(1))
        .needs("tax", Some(1))
        .files(&[
            (
                "main.ryo",
                "let tax = { x: 1 }\nfn f() -> int { ^shop.^x + ^tax.x }\n",
            ),
            (
                "shop/s.ryo",
                "pub let x = 1\nfn f(t: ^tax.^T) -> int { ^shop.^x }\n",
            ),
        ])
        .package("lib")
        .file("a.ryo", "pub let x = 1\npub type T { a: int }\n");
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let shop = ["module `shop`", "shop.x"];
    let mut expected = shop.to_vec();
    expected.extend(["tax", "package lib", "lib.T"]);
    expected.extend(shop);
    assert_eq!(solved.meanings(), expected);
}

#[test]
fn packages_can_depend_on_each_other() {
    let world = World::new()
        .needs("lib", Some(1))
        .file("main.ryo", "pub let a = 1\nfn f() -> int { ^lib.^b }\n")
        .package("lib")
        .needs("app", Some(0))
        .file("m.ryo", "pub let b = 1\nfn f() -> int { ^app.^a }\n");
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    assert_eq!(
        solved.meanings(),
        ["package lib", "lib.b", "package app", "a"]
    );
}

#[test]
fn a_name_is_looked_up_in_whatever_has_it_first() {
    // The declaration stands before the directory at a nearer level.
    means(
        &[
            (
                "main.ryo",
                "let shop = { x: 1 }\nfn f() -> int { ^shop.^x }\n",
            ),
            ("shop/s.ryo", "pub let x = 1\n"),
            ("shop/t/t.ryo", "fn f() -> int { ^shop.^x }\n"),
        ],
        &["shop", "open", "module `shop`", "shop.x"],
    );
}

#[test]
fn the_request_is_a_context_everywhere() {
    means(
        &[(
            "main.ryo",
            "context me: int { ^req.path.len() }\nget \"/\" { ^me + ^req.^me }\n",
        )],
        &["request", "context me", "request", "open"],
    );
}

#[test]
fn a_name_that_nothing_has_is_reported() {
    refused(
        "R-4.4-2",
        &[(
            "main.ryo",
            "fn f(a: ^Nope) -> int { ^nope + a.b + ^nada.x + ^nil(1) }\n\
             type T { ...^Gone }\nlet a = ^Foo(1)\nlet b = <^Bar />\n",
        )],
    );
}

// ── Visibility ─────────────────────────────────────────────────────────────

#[test]
fn a_declaration_out_of_sight_hides_nothing() {
    means(
        &[
            ("main.ryo", "pub let x = 1\npub type T { a: int }\n"),
            ("a/a.ryo", "private let x = 2\nprivate type T { a: int }\n"),
            ("a/b.ryo", "fn f(t: ^T) -> int { ^x }\n"),
            ("a/c/c.ryo", "fn f(t: ^T) -> int { ^x }\n"),
        ],
        &["T", "x", "T", "x"],
    );
}

#[test]
fn a_declaration_out_of_sight_hides_no_directory() {
    means(
        &[
            ("main.ryo", "fn f() -> int { a.^b.^x }\n"),
            ("a/a.ryo", "let b = 1\n"),
            ("a/b/b.ryo", "pub let x = 1\n"),
        ],
        &["module `a.b`", "a.b.x"],
    );
}

#[test]
fn a_declaration_stands_before_a_directory_with_its_name() {
    means(
        &[
            ("main.ryo", "fn f(t: a.^b.T) -> int { a.^b + a.b.^x }\n"),
            ("a/a.ryo", "pub let b = 1\n"),
            ("a/b/b.ryo", "pub let x = 1\npub type T { x: int }\n"),
        ],
        &["module `a.b`", "a.b", "open"],
    );
}

#[test]
fn of_two_declarations_out_of_sight_the_nearer_one_is_named() {
    let solved = World::new()
        .files(&[
            ("main.ryo", "let x = 1\n"),
            ("a/a.ryo", "private let x = 2\n"),
            ("a/b.ryo", "fn f() -> int { ^x }\n"),
        ])
        .solve();
    refused_in("R-4.3-3", &solved);
    let other = &solved.resolved.diagnostics[0].related()[0];
    assert_eq!(solved.sources.file(other.span.file).name(), "a/a.ryo");
}

#[test]
fn what_exists_and_cannot_be_seen_is_reported_as_that() {
    refused(
        "R-4.3-3",
        &[
            ("main.ryo", "let x = 1\ntable Book { title: str }\n"),
            (
                "a/a.ryo",
                "private let y = 2\nprivate fn g() -> int { 1 }\n",
            ),
            (
                "a/b.ryo",
                "fn f(b: ^Book) -> int { ^x + ^y + ^g() + a.^y + std.len(\"\") }\n",
            ),
        ],
    );
}

#[test]
fn a_report_says_what_the_declaration_would_need() {
    let solved = World::new()
        .needs("lib", Some(1))
        .files(&[
            ("main.ryo", "let x = 1\n"),
            ("a/a.ryo", "private let y = 2\nfn f() -> int { lib.z }\n"),
            ("a/b.ryo", "fn g(n: int) -> int { x + y }\n"),
        ])
        .package("lib")
        .file("m.ryo", "let z = 1\n")
        .solve();
    let hints: Vec<_> = solved.resolved.diagnostics.iter().collect();
    let hints: Vec<_> = hints.iter().map(|one| one.hints().join("")).collect();
    assert_eq!(hints.len(), 3, "{:#?}", solved.all_reports());
    assert!(hints[0].contains("other packages") && hints[0].contains("`pub`"));
    assert!(hints[1].contains("other modules") && hints[1].contains("`pub`"));
    assert!(hints[2].contains("the module") && hints[2].contains("leave out `private`"));
    let related = &solved.resolved.diagnostics[2].related()[0];
    let file = solved.sources.file(related.span.file);
    assert_eq!(
        (file.name(), file.slice(related.span.range)),
        ("a/a.ryo", Some("y"))
    );
}

#[test]
fn a_package_shows_the_pub_names_of_its_root_alone() {
    let world = World::new()
        .needs("lib", Some(1))
        .file(
            "main.ryo",
            "fn f() -> int { lib.a + lib.^b + lib.^inner.c + lib.^nope }\n",
        )
        .package("lib")
        .files(&[
            ("m.ryo", "pub let a = 1\nlet b = 1\n"),
            ("inner/i.ryo", "pub let c = 1\n"),
        ]);
    let solved = world.solve();
    let [b, inner, nope] = &solved.marked()[..] else {
        panic!("there are three marks");
    };
    assert_eq!(
        solved.reports(),
        [
            format!("{b} R-4.3-3"),
            format!("{inner} R-4.5-1"),
            format!("{nope} R-4.5-1"),
        ]
    );
}

// ── Paths ──────────────────────────────────────────────────────────────────

#[test]
fn a_path_to_a_type_leads_through_modules() {
    // The parameter, the declaration and the function called `m` are passed
    // over.
    means(
        &[
            (
                "a/a.ryo",
                "fn m(m: ^m.^T) -> html { match m { ^m.^T(x) => <^m.^C x={x} /> } }\n\
                 type S { ...^m.^T }\non ^m.^E => ^m.^go\nget \"/\" => ^m.^go\n",
            ),
            (
                "m/m.ryo",
                "pub type T { x: int }\npub fn C(x: int) -> html { <p>{x}</p> }\n\
                 pub type E { n: int }\npub fn go() -> void { }\n",
            ),
        ],
        &[
            "module `m`",
            "m.T",
            "module `m`",
            "m.T",
            "module `m`",
            "fn m.C",
            "module `m`",
            "m.T",
            "module `m`",
            "m.E",
            "module `m`",
            "fn m.go",
            "module `m`",
            "fn m.go",
        ],
    );
}

#[test]
fn a_path_asks_the_modules_of_the_program_before_the_library() {
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "use ^log.{ Line }\nfn f(x: ^log.^Line, y: Line) -> int { ^log.^x }\n",
            ),
            ("log/a.ryo", "pub type Line { a: int }\npub let x = 1\n"),
        ])
        .solve();
    // The one warning is about the module itself.
    assert_eq!(solved.all_reports().len(), 1, "{:#?}", solved.all_reports());
    assert_eq!(solved.reports(), ["log/a.ryo:1:1 R-4.4-1"]);
    let log = "module `log`";
    assert_eq!(solved.meanings(), [log, log, "log.Line", log, "log.x"]);
}

#[test]
fn an_expression_takes_the_nearest_head() {
    means(
        &[
            (
                "main.ryo",
                "fn f(m: int) -> int { ^m.^x }\nfn g() -> int { ^m.^x }\n",
            ),
            ("m/m.ryo", "pub let x = 1\n"),
        ],
        &["param m 1:6", "open", "module `m`", "m.x"],
    );
}

#[test]
fn a_directory_without_sources_is_a_step() {
    means(
        &[
            ("main.ryo", "fn f(t: ^a.^b.^T) -> int { ^a.^b.^x }\n"),
            ("a/b/b.ryo", "pub let x = 1\npub type T { x: int }\n"),
        ],
        &[
            "step a",
            "module `a.b`",
            "a.b.T",
            "step a",
            "module `a.b`",
            "a.b.x",
        ],
    );
}

#[test]
fn what_a_module_lacks_is_reported_at_the_name() {
    refused(
        "R-4.5-1",
        &[
            (
                "main.ryo",
                "fn f(t: m.^T, u: m.^n.T, v: std.^Nope) -> int { m.^x + m.^y() + a.^z.w }\n\
                 get \"/\" => m.^go\n",
            ),
            ("m/m.ryo", "pub let z = 1\n"),
            ("a/b/b.ryo", "let z = 1\n"),
        ],
    );
}

#[test]
fn a_module_is_no_value() {
    refused(
        "R-4.5-1",
        &[
            (
                "main.ryo",
                "fn f() -> int { let c = ^m\n g(^std, a.^b)\n ^m() }\n",
            ),
            ("m/m.ryo", "pub let z = 1\nfn h() -> int { ^m[1] }\n"),
            ("g.ryo", "fn g(a: int, b: int) -> int { 1 }\n"),
            ("a/b/x.ryo", "let b = 1\n"),
        ],
    );
    let solved = World::new()
        .needs("lib", Some(1))
        .file(
            "main.ryo",
            "let a = ^lib\nlet b = [^log, std.^log]\nlet c = ^lib()\n",
        )
        .package("lib")
        .solve();
    refused_in("R-4.5-1", &solved);
}

#[test]
fn behind_what_failed_nothing_is_reported() {
    let solved = World::new()
        .file(
            "main.ryo",
            "fn f(t: ^nope.^a.^T) -> int { ^nada.^b.^c + ^nada.^d() }\n",
        )
        .solve();
    assert_eq!(solved.reports().len(), 3, "{:#?}", solved.all_reports());
    // After a head that is no module the rest of an expression is open, as
    // after any value.
    assert_eq!(
        solved.meanings(),
        [
            "error", "error", "error", "error", "open", "open", "error", "open"
        ]
    );
}

// ── `use` ──────────────────────────────────────────────────────────────────

#[test]
fn a_use_brings_in_a_module_or_names_of_one() {
    let world = World::new()
        .needs("lib", Some(1))
        .files(&[
            (
                "main.ryo",
                "use ^a.^b\nuse ^a.^b.{ ^T, ^f }\nuse ^lib.{ ^y }\nuse ^std.^log\n\
                 use ^std.{ ^now }\n\
                 fn g(t: ^T, u: ^b.^T) -> int { ^f(1) + ^b.^x + ^y + ^log.^info(\"\") + ^now() }\n",
            ),
            (
                "a/b/b.ryo",
                "pub let x = 1\npub type T { x: int }\npub fn f(a: int) -> int { 1 }\n\
                 pub fn f(a: str) -> int { 1 }\nfn f(a: bool) -> int { 1 }\n",
            ),
            ("a/a.ryo", "let c = 1\n"),
        ])
        .package("lib")
        .file("m.ryo", "pub let y = 1\n");
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let found = solved.meanings();
    let b = ["module `a`", "module `a.b`"];
    assert_eq!(found[..2], b);
    assert_eq!(found[2..6], [b[0], b[1], "a.b.T", "fn a.b.f a.b.f~2"]);
    assert_eq!(found[6], "package lib");
    assert_eq!(
        found[8..12],
        ["std", "library std.log", "std", "fn base/now#0"]
    );
    assert_eq!(found[12..15], ["a.b.T", "module `a.b`", "a.b.T"]);
    assert_eq!(
        found[15..18],
        ["call fn a.b.f a.b.f~2", "module `a.b`", "a.b.x"]
    );
    assert_eq!(found[7], found[18]);
    assert_eq!(
        found[19..],
        ["library std.log", "fn std.log/info#0", "call fn base/now#0"]
    );
}

#[test]
fn the_program_has_what_a_use_brings() {
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "use a.{ f, T }\nuse std.{ len }\nuse a\nuse std.log\nuse ^nope.{ x }\n",
            ),
            (
                "a/a.ryo",
                "pub fn f(a: int) -> int { 1 }\npub fn f(a: str) -> int { 1 }\npub type T { x: int }\n",
            ),
        ])
        .solve();
    refused_in("R-4.5-2", &solved);
    let program = solved.program();
    let mut found = Vec::new();
    for one in solved.resolved.names.declarations() {
        if let (SyntaxKind::USE_DECL, DefKind::Use(it)) = (one.kind, &program.def(one.def).kind) {
            let module = match it.module {
                UseModule::Module(module) => format!("module {}", program.modules()[module].path),
                UseModule::Library(path) => format!("library {}", program.types.text(path)),
                UseModule::Error => "error".to_owned(),
            };
            let names = it.names.iter().flatten().map(|one| {
                let target = match one.target {
                    Target::Def(def) => solved.path(def).to_owned(),
                    Target::Entry(entry) => solved.entry(entry),
                    _ => "error".to_owned(),
                };
                format!("{}={target}", program.types.text(one.name.symbol))
            });
            let names: Vec<String> = names.collect();
            let path = program.types.text(it.path.symbol);
            found.push(format!("{path}: {module}: {}", names.join(" ")));
        }
    }
    assert_eq!(
        found,
        [
            "a: module a: f=a.f f=a.f~2 T=a.T",
            "std: library std: len=base/len#0",
            "a: module a: ",
            "std.log: library std.log: ",
            "nope: error: x=error",
        ]
    );
}

#[test]
fn a_use_that_brings_nothing_is_reported() {
    refused(
        "R-4.5-2",
        &[
            (
                "main.ryo",
                "use ^nope\nuse a.^nope\nuse a.^x\nuse a.{ ^nada, x, ^y, ^b }\nuse ^c\n\
                 use std.^nope\nuse std.{ ^nope, ^log }\nuse ^len\n",
            ),
            ("a/a.ryo", "pub let x = 1\nlet y = 1\n"),
            ("a/b/b.ryo", "pub let x = 1\n"),
            ("c/d/d.ryo", "pub let x = 1\n"),
        ],
    );
}

#[test]
fn a_use_cannot_bring_a_name_that_is_there() {
    refused(
        "R-4.5-2",
        &[
            (
                "main.ryo",
                "use a.{ ^x, y, ^z }\nuse b.{ ^y }\nuse a\nuse b.^a\nlet x = 1\n",
            ),
            ("other.ryo", "private let z = 1\n"),
            ("a/a.ryo", "pub let x = 1\npub let y = 1\npub let z = 1\n"),
            ("b/b.ryo", "pub let y = 1\n"),
            ("b/a/a.ryo", "pub let y = 1\n"),
        ],
    );
}

#[test]
fn a_use_beside_a_declaration_that_only_another_file_sees_brings_its_name() {
    // It is refused, and what the file goes on to say of the name is right.
    let solved = World::new()
        .files(&[
            ("a.ryo", "use m.{ x, T }\nfn f(t: ^T) -> int { ^x }\n"),
            ("b.ryo", "private let x = 1\nprivate type T { a: int }\n"),
            ("m/a.ryo", "pub let x = 1\npub type T { a: int }\n"),
        ])
        .solve();
    assert_eq!(
        solved.reports(),
        ["a.ryo:1:9 R-4.5-2", "a.ryo:1:12 R-4.5-2"]
    );
    assert_eq!(solved.meanings(), ["m.T", "m.x"]);
}

#[test]
fn a_name_that_a_use_could_not_bring_is_known_as_that() {
    let solved = World::new()
        .file(
            "main.ryo",
            "use ^nope.{ x, T }\nuse ^nada.m\nfn f(t: T, u: m.U) -> int { x + x() + m.y + m.z() }\n",
        )
        .solve();
    refused_in("R-4.5-2", &solved);
}

#[test]
fn a_use_that_breaks_off_brings_nothing() {
    // While somebody writes the line, the other names keep their meaning.
    for main in [
        "use a.;\nfn f() -> int { ^a.^x }\n",
        "fn f() -> int { ^a.^x }\nuse a.",
    ] {
        let solved = World::new()
            .files(&[("main.ryo", main), ("a/a.ryo", "pub let x = 1\n")])
            .solve();
        assert_eq!(solved.reports(), [""; 0], "{main}");
        assert_eq!(solved.all_reports().len(), 1, "{main}");
        assert_eq!(solved.meanings(), ["module `a`", "a.x"], "{main}");
    }
}

#[test]
fn the_path_of_a_use_sees_no_other_use() {
    refused(
        "R-4.5-2",
        &[
            ("main.ryo", "use a.b\nuse ^b.c\n"),
            ("a/b/b.ryo", "pub let x = 1\n"),
            ("a/b/c/c.ryo", "pub let x = 1\n"),
        ],
    );
}

// ── Dependencies ───────────────────────────────────────────────────────────

#[test]
fn a_dependency_that_is_not_there_is_silent() {
    let world = World::new().needs("gone", None).file(
        "main.ryo",
        "use gone.{ x }\nfn f(t: gone.T) -> int { x + gone.y }\n",
    );
    assert_eq!(world.solve().all_reports(), [""; 0]);
}

#[test]
fn an_unknown_head_is_silent_while_dependencies_are_missing() {
    let world = World::new().file(
        "main.ryo",
        "use maybe.{ x }\nfn f(t: other.T) -> int { third.y + ^plain }\n",
    );
    let solved = world.clone().incomplete().solve();
    refused_in("R-4.4-2", &solved);
    assert_eq!(world.solve().reports().len(), 4);
}

#[test]
fn a_second_run_over_the_same_files_finds_the_same() {
    let world = World::new()
        .needs("lib", Some(1))
        .files(&[
            (
                "main.ryo",
                "use lib.{ T }\nfn now(t: T) -> int { lib.x + nope }\nlet a = (\n",
            ),
            ("log/a.ryo", "pub let b = 1\n"),
        ])
        .package("lib")
        .file("a.ryo", "pub let x = 1\npub type T { a: int }\n");
    assert_eq!(world.solve_times(2).dump(), world.solve().dump());
}

// ── Questions ──────────────────────────────────────────────────────────────

/// A program in which a path can lead to everything.
fn with_paths(main: &str) -> World {
    with_paths_from(World::new(), main)
}

fn with_paths_from(world: World, main: &str) -> World {
    world
        .needs("lib", Some(1))
        .needs("gone", None)
        .files(&[
            (
                "m/a.ryo",
                "pub let top = 1\nlet low = 1\nprivate let own = 1\n",
            ),
            ("m/b.ryo", "fn f() -> int {\n 1\npub let lost = 1\n"),
            ("m/deep/a.ryo", "pub let x = 1\n"),
            ("m/std/a.ryo", "pub let x = 1\n"),
            ("dock/east/a.ryo", "pub let top = 1\nlet low = 1\n"),
            ("main.ryo", main),
        ])
        .package("lib")
        .file("a.ryo", "pub let x = 1\nlet y = 1\n")
}

#[test]
fn a_path_that_was_left_open_can_be_followed() {
    // Beside a spread, the first name may be a field; the answers say what
    // the same path means where it cannot be one.
    for (path, expected, is_mistake) in [
        ("m.top", "m.top", false),
        ("m.low", "hidden m.low", true),
        ("m.own", "hidden m.own", true),
        ("m.nope", "nothing: Unknown", true),
        ("m.lost", "nothing: Unread", false),
        ("m.deep.x", "m.deep.x", false),
        ("m.deep.nope", "nothing: Unknown", true),
        ("m.std.x", "error", false),
        // Through a directory that is no module.
        ("dock.east.top", "dock.east.top", false),
        ("dock.east.low", "hidden dock.east.low", true),
        ("dock.nope", "nothing: Unknown", true),
        ("dock.nope.x", "nothing: Unknown", true),
        ("lib.x", "lib.x", false),
        ("lib.y", "hidden lib.y", true),
        ("gone.x", "error", false),
        ("std.random.int", "fn std.random/int#0", false),
        ("std.nope", "nothing: Unknown", true),
        ("lost", "nothing: Unread", false),
        ("nope", "nothing: Unknown", true),
        // With a dependency that could not be read.
        ("other.x", "nothing: Dependencies", false),
        ("other", "nothing: Dependencies", true),
    ] {
        let ty = |fields: &str| {
            let require = format!("require a > 0 && ^{} else \"no\"", path.replace('.', ".^"));
            let text = format!("type S {{ a: int }}\ntype T {{ {fields}, b: int\n {require} }}\n");
            let world = match expected {
                "nothing: Dependencies" => World::new().incomplete(),
                _ => World::new(),
            };
            with_paths_from(world, &text).solve()
        };
        let names = path.split('.').count();
        let mut beside = ty("...S");
        assert_eq!(beside.meanings(), vec!["open"; names], "{path}");
        assert_eq!(beside.reports(), ["m/std/a.ryo:1:1 R-4.7-T1-3"], "{path}");
        let found = walk(&mut beside, "main.ryo", path);
        assert_eq!(found, (expected.to_owned(), is_mistake), "{path}");

        let alone = ty("a: int");
        assert_eq!(alone.reports().len(), 1 + usize::from(is_mistake), "{path}");
        if !is_mistake && !expected.starts_with("nothing") {
            let last = alone.meanings().pop();
            let last = last.expect("the path is marked");
            assert!(last == expected || last == "open", "{path}: {last}");
        }
    }
}

#[test]
fn what_a_path_finds_depends_on_the_file() {
    let mut solved = with_paths("").solve();
    let mut show = |file: &str, path: &str| walk(&mut solved, file, path).0;
    assert_eq!(show("m/a.ryo", "m.own"), "m.own");
    assert_eq!(show("m/b.ryo", "m.own"), "hidden m.own");
    assert_eq!(show("m/b.ryo", "m.low"), "m.low");
    assert_eq!(show("m/deep/a.ryo", "m.low"), "hidden m.low");
    // Another package knows neither this one nor what it depends on.
    assert_eq!(show("deps/lib/a.ryo", "m"), "nothing: Unknown");
    assert_eq!(show("deps/lib/a.ryo", "lib"), "nothing: Unknown");
}

#[test]
fn behind_a_value_or_a_type_there_is_no_answer() {
    let solved = World::new()
        .file(
            "main.ryo",
            "let a = 1\ntype T { a: int }\nfn f() -> int { 1 }\n",
        )
        .solve();
    let names = &solved.resolved.names;
    let file = solved.sources.find("main.ryo").expect("it was loaded");
    for name in ["a", "T", "f", "int", "len", "req"] {
        let Lookup::Found(item) = names.lookup(file, symbol(&solved, name)) else {
            panic!("{name} is known");
        };
        assert_eq!(
            names.member(file, item, symbol(&solved, "a")),
            None,
            "{name}"
        );
    }
}

#[test]
fn a_name_may_be_a_dependency_that_could_not_be_read() {
    let mut solved = with_paths("").solve();
    let (unknown, other) = ("nothing: Unknown".to_owned(), "nothing: Dependencies");
    assert_eq!(
        walk(&mut solved, "main.ryo", "other.x"),
        (unknown.clone(), true)
    );

    let mut solved = with_paths_from(World::new().incomplete(), "").solve();
    let mut show = |path: &str| walk(&mut solved, "main.ryo", path);
    assert_eq!(show("other.x"), (other.to_owned(), false));
    // A package is no value, and what a module lacks is in no package.
    assert_eq!(show("other"), (other.to_owned(), true));
    assert_eq!(show("m.other"), (unknown, true));
}

#[test]
fn a_lookup_passes_over_variables() {
    let solved = World::new()
        .files(&[
            (
                "main.ryo",
                "fn f(a: int) -> int { let b = a\n b }\ncontext org: int { 1 }\n",
            ),
            ("m/m.ryo", "private let b = 1\nlet req2 = 1\n"),
            ("m/n.ryo", "let len = 1\n"),
        ])
        .solve();
    assert_eq!(lookup(&solved, "main.ryo", "a"), "nothing: Unknown");
    assert_eq!(lookup(&solved, "main.ryo", "org"), "context org");
    assert_eq!(lookup(&solved, "m/m.ryo", "b"), "m.b");
    assert_eq!(lookup(&solved, "m/n.ryo", "b"), "hidden m.b");
    assert_eq!(lookup(&solved, "main.ryo", "req"), "request");
    assert_eq!(lookup(&solved, "main.ryo", "int"), "type int");
    assert_eq!(
        lookup(&solved, "main.ryo", "len"),
        "fn base/len#0 base/len#1"
    );
    assert_eq!(lookup(&solved, "m/n.ryo", "len"), "m.len");
    assert_eq!(
        functions(&solved, "m/n.ryo", "len"),
        ["let m.len", "fn base/len#0 base/len#1"]
    );
}

// ── Definitions ────────────────────────────────────────────────────────────

#[test]
fn every_declaration_has_a_definition_in_the_order_of_the_source() {
    let solved = World::new()
        .files(&[
            (
                "a.ryo",
                "use std.log\npub fn f(a: int) -> int { 1 }\nprivate fn f(a: str) -> int { 1 }\n\
                 get \"/a\" { 1 }\nget \"/a\" { 1 }\ngroup \"/g\" with { cors: true } {\n\
                 get \"/b\" { 1 }\n group { post \"/c\" { 1 } }\n}\non std.Money (e) { 1 }\n\
                 test \"it works\" { 1 }\nclient pay with { base: \"\" } {\n\
                 fn one(a: int) -> int = get \"/one\"\n}\n",
            ),
            (
                "b/b.ryo",
                "enum E { a, b }\nerror Bad(n: int) -> 400\njob j() { 1 }\n",
            ),
        ])
        .prelude(&[])
        .solve();
    let program = solved.program();
    let all = solved.resolved.names.declarations();
    let all = all.map(|one| {
        let def = program.def(one.def);
        let first = &solved.sources.file(def.span.file).text()[def.span.range.to_usize()];
        let first = first.lines().next().unwrap_or_default();
        format!("{} {:?} `{first}`", solved.path(one.def), def.visibility)
    });
    assert_eq!(
        all.collect::<Vec<_>>(),
        [
            "use std Module `use std.log`",
            "f Public `pub fn f(a: int) -> int { 1 }`",
            "f~2 File `private fn f(a: str) -> int { 1 }`",
            "get /a Module `get \"/a\" { 1 }`",
            "get /a~2 Module `get \"/a\" { 1 }`",
            "group /g Module `group \"/g\" with { cors: true } {`",
            "group /g.get /b Module `get \"/b\" { 1 }`",
            "group /g.group Module `group { post \"/c\" { 1 } }`",
            "group /g.group.post /c Module `post \"/c\" { 1 }`",
            "on std Module `on std.Money (e) { 1 }`",
            "test it works Module `test \"it works\" { 1 }`",
            "pay Module `client pay with { base: \"\" } {`",
            "pay.one Module `fn one(a: int) -> int = get \"/one\"`",
            "b.E Module `enum E { a, b }`",
            "b.Bad Module `error Bad(n: int) -> 400`",
            "b.j Module `job j() { 1 }`",
        ]
    );
}

#[test]
fn a_declaration_leads_back_to_its_syntax() {
    let solved = World::new()
        .file(
            "main.ryo",
            "/// About f.\npub fn f() -> int { 1 }\ntype T { a: int }\n",
        )
        .prelude(&[])
        .solve();
    let names = &solved.resolved.names;
    let tree = &solved.files[1].directories()[0].files[0].tree;
    let root = ryo_syntax::tree::SyntaxNode::new_root(tree.clone());
    let found = names.declarations().map(|one| {
        let node = ryo_syntax::tree::SyntaxNode::find(&root, one.node);
        assert_eq!(names.declaration(one.def), Some(one));
        (one.kind, node.expect("the tree has it").kind())
    });
    let found = found.collect::<Vec<_>>();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|one| one.0 == one.1));
    // The comment before it is not a part of a definition.
    let f = solved
        .program()
        .def(names.declarations().next().expect("f").def);
    assert_eq!(
        solved
            .sources
            .file(f.span.file)
            .slice(f.span.range)
            .map(|text| &text[..6]),
        Some("pub fn")
    );
}

#[test]
fn a_type_of_the_library_has_a_definition_in_its_manifest() {
    let solved = World::new().solve();
    let Lookup::Found(Item::Def(money)) = ({
        // Any file will do.
        let file = solved
            .sources
            .find("std/prelude/money.ryo")
            .expect("it is there");
        solved.resolved.names.lookup(file, symbol(&solved, "Money"))
    }) else {
        panic!("the library has the type");
    };
    let def = solved.program().def(money);
    let file = solved.sources.file(def.span.file);
    assert_eq!(file.name(), "core/base.sig");
    assert_eq!(
        file.slice(def.span.range),
        Some("type Money { cents: int }")
    );
    assert!(solved.resolved.names.declaration(money).is_none());
}
