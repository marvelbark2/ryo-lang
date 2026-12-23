//! Level 6 of §4.4 over manifests of these tests, the warning about names of
//! the library, and the functions of the prelude that are bodies of entries.

#![forbid(unsafe_code)]

#[path = "names_support.rs"]
mod support;

use ryo_base::Severity;
use ryo_sema::hir::Parent;
use ryo_sema::ty::LibraryPart;
use support::{Solved, World, means, refused};

/// Checks that a file has the warning at each mark and nothing else.
#[track_caller]
fn hides(files: &[(&str, &str)]) {
    refused("R-4.4-1", files);
}

// ── Level 6 ────────────────────────────────────────────────────────────────

#[test]
fn the_library_is_the_last_level() {
    means(
        &[
            (
                "main.ryo",
                "fn f(m: ^Money, p: ^std.^Money, q: ^Page<int>) -> int {\n ^log.^info(\"\")\n \
                 ^std.^log.^info(\"\")\n ^std.^len(\"\") + ^len(\"\") + ^random.^token().len()\n}\n",
            ),
            (
                "a/a.ryo",
                "pub type Money2 { a: int }\nfn f() -> time { ^now() }\n",
            ),
        ],
        &[
            "call fn base/now#0",
            "Money",
            "std",
            "Money",
            "Page",
            "library std.log",
            "fn std.log/info#0",
            "std",
            "library std.log",
            "fn std.log/info#0",
            "std",
            "fn base/len#0 base/len#1",
            "call fn base/len#0 base/len#1",
            "library std.random",
            "fn std.random/token#0",
        ],
    );
}

#[test]
fn a_function_of_a_module_or_a_type_is_no_name_of_the_library_itself() {
    refused(
        "R-4.4-2",
        &[(
            "main.ryo",
            "fn f() -> int { ^info(\"\")\n ^read(\"\")\n ^token()\n ^oops(\"\") }\n",
        )],
    );
    refused(
        "R-4.5-1",
        &[(
            "main.ryo",
            "fn f() -> int { std.^info(\"\")\n log.^nope()\n std.log.^len(\"\")\n std.^read(\"\") }\n",
        )],
    );
}

#[test]
fn a_member_function_is_known_and_left_to_the_checker() {
    means(
        &[("main.ryo", "fn f(d: date) -> int { d.^year + ^year(d) }\n")],
        &["open", "call fn base/year#0"],
    );
}

#[test]
fn a_word_that_names_a_type_has_both_meanings_in_an_expression() {
    // SFI-84: the type where a type is written; both where a value stands.
    means(
        &[(
            "main.ryo",
            "fn f(d: ^date) -> date { let g = ^date\n ^date.^parse(\"\")\n ^date(1, 2, 3) }\n\
             fn h(a: ^int) -> int { ^int(\"\") + ^int.^parse(\"\") }\n",
        )],
        &[
            "type date",
            "type date or fn base/date#0 base/date#1",
            "type date or fn base/date#0 base/date#1",
            "open",
            "call type date or fn base/date#0 base/date#1",
            "type int",
            // `std.random.int` gives the word no second meaning.
            "call type int",
            "type int",
            "open",
        ],
    );
}

#[test]
fn a_declaration_takes_a_word_over_in_expressions_alone() {
    let world = World::new().files(&[
        (
            "main.ryo",
            "fn f(d: ^date, i: ^int) -> int { ^int(1) + ^date(d) }\nfn g() -> int { let a = ^date\n 1 }\n",
        ),
        (
            "other.ryo",
            "fn int(a: str) -> int { 1 }\nfn date(a: bool) -> int { 1 }\n",
        ),
    ]);
    let solved = world.solve();
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(
        solved.meanings(),
        [
            "type date",
            "type int",
            "call fn int",
            "call fn date, fn base/date#0 base/date#1",
            "fn date",
        ]
    );
}

#[test]
fn the_construct_of_markup_is_known() {
    means(
        &[(
            "main.ryo",
            "use std.{ ^Deferred }\nfn f() -> html { <><^Deferred /><std.^Deferred /></> }\n",
        )],
        &["Deferred", "Deferred", "Deferred"],
    );
}

// ── The warning ────────────────────────────────────────────────────────────

#[test]
fn a_declaration_that_hides_a_name_of_the_library_draws_a_warning() {
    hides(&[
        (
            "main.ryo",
            "fn ^log(a: int, b: int) -> int { 1 }\nfn ^Page(n: int) -> html { <p /> }\nlet ^now = 1\n\
             type ^Money { a: int }\npub job ^join() { 1 }\nfn ^Deferred() -> html { <p /> }\n\
             private let ^random = 1\ntype Mode2 { a: int }\n",
        ),
        ("a/b/x.ryo", "enum ^Mode { a }\n"),
    ]);
}

#[test]
fn the_warning_is_no_error() {
    let solved = World::new().file("main.ryo", "let now = 1\n").solve();
    let [one] = &solved.resolved.diagnostics[..] else {
        panic!("one warning");
    };
    assert_eq!(one.severity(), Severity::Warning);
}

#[test]
fn a_function_hides_functions_of_its_first_type_alone() {
    hides(&[(
        "main.ryo",
        "fn ^len(a: str, b: int) -> int { 1 }\nfn len(a: Money) -> int { 1 }\nfn ^len<X>(a: [X]) -> int { 1 }\n\
         fn ^now() -> int { 1 }\nfn show(m: Page<int>) -> int { 1 }\nfn join(a: int) -> int { 1 }\n\
         fn ^date(t: time) -> int { 1 }\nfn date(t: Money) -> int { 1 }\n",
    )]);
    hides(&[(
        "main.ryo",
        "fn ^show(m: std.Money, x: int) -> int { 1 }\nfn now(a: int) -> int { 1 }\n",
    )]);
}

#[test]
fn a_name_that_stands_only_after_a_value_hides_nothing() {
    means(
        &[(
            "main.ryo",
            "fn year(d: date) -> int { 1 }\nlet read = 1\nlet info = 1\nlet token = 1\n",
        )],
        &[],
    );
}

#[test]
fn a_use_that_hides_a_name_of_the_library_draws_a_warning() {
    let world = World::new()
        .needs("lib", Some(1))
        .file(
            "main.ryo",
            "use lib.{ ^now, x, ^Money, ^len, ^show }\nuse std.{ join, Page }\nuse std.log\n\
             use std.random.{ int, token }\n",
        )
        .package("lib")
        .file(
            "m.ryo",
            "pub let ^now = 1\npub let x = 1\npub type ^Money { a: int }\npub fn len(a: int) -> int { 1 }\n\
             pub fn ^len(a: str) -> int { 1 }\npub fn ^show(m: std.Money) -> int { 1 }\n",
        );
    support::refused_in("R-4.4-1", &world.solve());
}

#[test]
fn a_default_is_no_part_of_the_type_that_functions_are_compared_by() {
    let pick = "prelude two\n\n/// One of them.\nfn pick(n: int = 1) -> int\n    effects none\n    \
                errors none\n    native std_two_pick\n";
    let world = World::new().manifest("core/two.sig", pick).files(&[
        ("a/a.ryo", "fn ^pick(n: int) -> int { 1 }\n"),
        ("b/b.ryo", "fn ^pick(n: int = 2) -> int { 1 }\n"),
        ("c/c.ryo", "fn pick(n: str) -> int { 1 }\n"),
    ]);
    support::refused_in("R-4.4-1", &world.solve());
}

#[test]
fn a_function_whose_first_type_is_not_known_draws_no_warning() {
    refused(
        "R-4.4-2",
        &[(
            "main.ryo",
            "fn with_context(a: ^Nope) -> int { 1 }\nfn len(a: ^Nope) -> int { 1 }\n",
        )],
    );
}

#[test]
fn a_module_or_a_package_that_hides_a_name_of_the_library_draws_a_warning() {
    let solved = World::new()
        .needs("random", Some(1))
        .needs("fine", None)
        .files(&[
            ("log/b.ryo", "let a = 1\n"),
            ("log/a.ryo", "let b = 1\n"),
            ("shop/now/x/a.ryo", "let b = 1\n"),
        ])
        .package("random")
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "0/ryo.toml:1:1 R-4.4-1",
            "log/a.ryo:1:1 R-4.4-1",
            "shop/now/x/a.ryo:1:1 R-4.4-1",
        ]
    );
}

#[test]
fn a_directory_whose_name_is_refused_hides_nothing() {
    let solved = World::new()
        .files(&[
            ("Money/a.ryo", "let a = 1\n"),
            ("Mode/a.ryo", "let a = 1\n"),
        ])
        .solve();
    assert_eq!(
        solved.reports(),
        ["Mode/a.ryo:1:1 R-4.1-3", "Money/a.ryo:1:1 R-4.1-3"]
    );
}

#[test]
fn the_type_of_an_entry_ends_where_its_default_begins() {
    let two = "prelude two\n\n/// One of them.\n\
               fn pick(o: { n: int = 1 } = { n: 2 }) -> int\n    effects none\n    errors none\n    \
               native std_two_pick\n\n/// Another.\n\
               fn part(m: Money.{ cents } = { cents: 1 }) -> int\n    effects none\n    errors none\n    \
               native std_two_part\n";
    let world = World::new().manifest("core/two.sig", two).files(&[
        ("a/a.ryo", "fn ^pick(o: { n: int = 1 }) -> int { 1 }\n"),
        ("b/b.ryo", "fn pick(o: { n: int }) -> int { 1 }\n"),
        ("c/c.ryo", "fn ^part(m: Money.{ cents }) -> int { 1 }\n"),
    ]);
    support::refused_in("R-4.4-1", &world.solve());
}

#[test]
fn the_warning_says_how_to_name_what_is_hidden() {
    let both = "/// The number of a page.\nfn random(n: int) -> int\n    effects none\n    \
                errors none\n    native std_two_random\n";
    let hints = |world: World| {
        let solved = world.file("main.ryo", "let random = 1\n").solve();
        assert_eq!(solved.reports(), ["main.ryo:1:5 R-4.4-1"]);
        solved.resolved.diagnostics[0].hints().join("")
    };
    assert!(hints(World::new()).contains("`std.random`"));
    // There, that is the function, and no path leads to the module.
    let world = World::new().manifest("core/two.sig", &format!("prelude two\n\n{both}"));
    assert_eq!(hints(world), "");
}

#[test]
fn what_is_refused_draws_no_warning() {
    let solved = World::new()
        .file(
            "main.ryo",
            "let x = 1\nlet x = 2\nlet now = 1\nlet now = 2\n",
        )
        .solve();
    assert_eq!(
        solved.reports(),
        [
            "main.ryo:2:5 R-4.2-3",
            "main.ryo:3:5 R-4.4-1",
            "main.ryo:4:5 R-4.2-3",
        ]
    );
}

#[test]
fn a_variable_that_hides_a_name_of_the_library_draws_no_warning() {
    means(
        &[(
            "main.ryo",
            "fn f(now: int, log: int) -> int { let len = 1\n now + ^len }\n",
        )],
        &["let len 1:39"],
    );
}

// ── The prelude's files ────────────────────────────────────────────────────

fn bodies(solved: &Solved) -> Vec<String> {
    let bodies = solved.resolved.bodies.iter();
    bodies
        .map(|one| {
            let declared = solved.resolved.names.declaration(one.function);
            let declared = declared.expect("a function has its syntax");
            let file = solved.sources.file(declared.file).name();
            let file = file.trim_start_matches("std/prelude/");
            let text = solved.sources.file(declared.file);
            let span = solved.program().def(one.function).span;
            let head = text.slice(span.range).unwrap_or_default();
            let head = head.split(" ->").next().unwrap_or_default();
            format!("{}: {file} {head}", solved.entry(one.entry))
        })
        .collect()
}

#[test]
fn an_entry_finds_its_body() {
    let solved = World::new().solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    // `join` has no function, and `now` needs none.
    assert_eq!(
        bodies(&solved),
        [
            "base/show#0: money.ryo pub fn show(m: Money)",
            "base/len#0: text.ryo pub fn len(s: str)",
            "base/len#1: text.ryo pub fn len<A>(xs: [A])",
            "std.log/oops#0: log/oops.ryo pub fn oops(message: str)",
        ]
    );
}

#[test]
fn a_body_written_for_one_overload_serves_that_one() {
    let solved = World::new()
        .prelude(&[("a.ryo", "pub fn len<Item>(list: [Item]) -> int { 0 }\n")])
        .solve();
    assert_eq!(
        bodies(&solved),
        ["base/len#1: a.ryo pub fn len<Item>(list: [Item])"]
    );
}

#[test]
fn an_entry_without_overloads_is_found_by_its_name() {
    // Whether the function fits is a question for whoever checks it. If there
    // are two, the one that is written like the entry is its body.
    for (prelude, expected) in [
        (
            "pub fn show(a: int) -> str { \"\" }\npub fn show(a: str) -> str { \"\" }\n",
            "a: int",
        ),
        (
            "pub fn show(a: int) -> str { \"\" }\npub fn show(m: Money) -> str { \"\" }\n",
            "m: Money",
        ),
        (
            "pub fn show(m: Money) -> str { \"\" }\npub fn show(a: int) -> str { \"\" }\n",
            "m: Money",
        ),
    ] {
        let solved = World::new().prelude(&[("a.ryo", prelude)]).solve();
        let expected = format!("base/show#0: a.ryo pub fn show({expected})");
        assert_eq!(bodies(&solved), [expected], "{prelude}");
    }
}

#[test]
fn what_only_the_prelude_has_is_there_for_the_prelude_alone() {
    let prelude = [
        (
            "log/deep/a.ryo",
            "pub type Deep { a: int }\npub let x = 1\n",
        ),
        (
            "b.ryo",
            "fn f(d: std.log.deep.Deep) -> int { std.log.deep.x }\nlost nope\n",
        ),
    ];
    let world = World::new().prelude(&prelude).file(
        "main.ryo",
        "fn f(d: std.log.^deep.Deep) -> int { std.log.^deep.x + std.^nope }\n",
    );
    support::refused_in_spite_of("R-4.5-1", &world.solve(), 1);
}

#[test]
fn only_a_pub_function_with_an_entry_of_the_prelude_is_a_body() {
    let solved = World::new()
        .prelude(&[
            (
                "a.ryo",
                "fn show(m: Money) -> str { \"\" }\npub fn extra() -> int { 1 }\npub fn now() -> time { now() }\n\
                 pub fn oops(m: str) -> void { }\npub job join() { 1 }\npub fn len(a: bool) -> int { 1 }\n",
            ),
            ("log/a.ryo", "pub fn info(message: str) -> void { }\npub fn show(m: Money) -> str { \"\" }\n"),
        ])
        .solve();
    assert_eq!(bodies(&solved), [""; 0]);
    // Nor is one of them reported.
    assert_eq!(solved.reports(), [""; 0]);
}

#[test]
fn the_files_of_the_prelude_belong_to_the_library() {
    let solved = World::new()
        .prelude(&[
            (
                "a.ryo",
                "use std.log\npub fn show(m: Money) -> str { helper() }\nfn helper() -> str { \"\" }\n\
                 job clean() { log.info(\"\") }\n",
            ),
            ("log/a.ryo", "pub fn oops(message: str) -> void { note(message) }\nfn note(m: str) -> void { }\n"),
        ])
        .solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let program = solved.program();
    let parts = solved.resolved.names.declarations().map(|one| {
        let def = program.def(one.def);
        let part = match def.parent {
            Parent::Library(LibraryPart::Module(path)) => {
                format!("module {}", program.types.text(path))
            }
            Parent::Library(LibraryPart::Prelude(label)) => program.types.text(label).to_owned(),
            other => format!("{other:?}"),
        };
        let name = def.name.map_or("-", |name| program.types.text(name.symbol));
        format!("{name}: {part}")
    });
    assert_eq!(
        parts.collect::<Vec<_>>(),
        [
            "-: prelude",
            "show: base",
            "helper: prelude",
            "clean: prelude",
            "oops: module std.log",
            "note: module std.log",
        ]
    );
    // The one module is the root of the program's own package.
    let modules = program.modules();
    assert_eq!(modules.len(), 1);
    assert!(
        modules
            .iter()
            .all(|one| one.1.path.is_empty() && one.1.files.is_empty())
    );
}

#[test]
fn the_prelude_sees_its_own_functions_and_a_program_the_entries() {
    let world = World::new()
        .prelude(&[(
            "a.ryo",
            "pub fn show(m: Money) -> str { ^helper() }\nfn helper() -> str { \"\" }\n\
             fn f(m: Money) -> str { ^show(m) + ^std.^show(m) }\n",
        )])
        .file("main.ryo", "fn f(m: Money) -> str { ^show(m) }\n");
    let solved = world.solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let found = solved.meanings();
    assert!(found[0].ends_with("helper"), "{found:?}");
    assert!(found[1].ends_with("show, fn base/show#0"), "{found:?}");
    assert_eq!(found[2..], ["std", "fn base/show#0", "call fn base/show#0"]);
    // What the prelude keeps to itself, a program cannot name.
    refused("R-4.4-2", &[("main.ryo", "fn f() -> int { ^helper(1) }\n")]);
}

#[test]
fn the_real_library_and_its_prelude_can_stand_beside_a_program() {
    let library = ryo_sig::std_library().expect("the manifests are right");
    let mut world = World::new().prelude(&[]);
    world = world.without_manifests();
    for one in ryo_sig::std_files() {
        world = world.manifest(one.path, one.text);
    }
    let solved = world
        .file(
            "main.ryo",
            "fn f(d: ^date, e: Error) -> int { let a = ^date\n ^std.^random.^int(1, 2) }\n",
        )
        .solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    let types = library
        .entries()
        .filter(|one| matches!(one.1, ryo_sig::Entry::Type(_)));
    let types = types.count();
    let declared = solved.resolved.names.declarations().len();
    assert_eq!(solved.program().types.def_count(), types + declared);
    let found = solved.meanings();
    assert_eq!(found[0], "type date");
    assert!(found[1].starts_with("type date or fn "), "{found:?}");
}
