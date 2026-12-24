//! Names that two things have at once, which has its report (§4.2(3),
//! §4.5(2)): nobody knows which of them a type means, so nothing is said of
//! the types that are written with such a name.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_sema::package::PackageFiles;
use support::{Solved, World, accepted, refused, solve};

/// Checks the reports about files: a rule for each mark, in the order of the
/// files and of the text, and no other.
#[track_caller]
fn refused_in(files: &[(&str, &str)], rules: &[&str]) -> Solved {
    let solve = || World::new(files).solve();
    let solved = solve();
    assert_eq!(solved.marks.len(), rules.len(), "a rule for each mark");
    let marks = solved.marks.iter();
    let marks = marks.map(|&(file, at)| solved.place(file, at));
    let mut wanted: Vec<String> = marks
        .zip(rules)
        .map(|(place, rule)| format!("{place} {rule}"))
        .collect();
    wanted.sort();
    let said = solved.all_reports();
    let first = |one: &String| one.split_once(": ").map(|one| one.0.to_owned());
    let mut given: Vec<String> = said.iter().filter_map(first).collect();
    given.sort();
    assert_eq!(given, wanted, "{said:#?}");
    assert_eq!(solve().broken(), [""; 0]);
    solved
}

/// Declarations of one name, and types that at least one of them refuses.
const PAIRS: &[(&str, &str, &str)] = &[
    ("type A { a: int }", "type A { b: int }", "type U = A.{ b }"),
    (
        "type A { a: int }",
        "enum A { x, y }",
        "type U { a: map<A, int> }",
    ),
    (
        "type A { a: int }",
        "enum A { x, y }",
        "type U { ...A, u: int }",
    ),
    (
        "type A { a: int }",
        "table A { a: int }",
        "type U { a: id<A> }",
    ),
    (
        "type A { a: int }",
        "type A<T> { a: T }",
        "type U { a: A<int>, b: A }",
    ),
    ("type A { a: int }", "type A = str", "type U = A(1..9)"),
    (
        "type A { a: int }",
        "fn A() -> html { <p>a</p> }",
        "type U { a: A }",
    ),
    (
        "type A { a: int }",
        "table A { a: int }",
        "table U { a: A?, b: [A] }",
    ),
    (
        "table A { us: [U] }",
        "type A { a: int }",
        "table U { a: A }",
    ),
    (
        "type A { a: int }",
        "type A = (int) -> int",
        "error U(a: A) -> 404",
    ),
    ("type A = U", "type A { a: int }", "type U = A"),
    ("type A { u: U }", "type A { a: int }", "type U { a: A }"),
    (
        "type A { a: int }",
        "type A { a: str }",
        "type W { a: int }\ntype U = W.{ ...A }",
    ),
];

#[test]
fn a_type_that_only_one_of_two_declarations_fits() {
    for (one, other, uses) in PAIRS {
        for (first, second) in [(one, other), (other, one)] {
            let (word, rest) = second.split_once(' ').expect("a word and a name");
            for text in [
                format!("{first}\n{word} ^{rest}\n{uses}\n"),
                format!("{uses}\n{first}\n{word} ^{rest}\n"),
            ] {
                refused(&text, &["R-4.2-3"]);
            }
        }
    }
}

#[test]
fn the_two_stand_in_two_files() {
    let uses = "fn f(a: map<A, int>, b: A.{ b }) { }\n";
    let (record, plain) = ("type A { a: int }\n", "enum A { x, y }\n");
    let (marked_record, marked_plain) = ("type ^A { a: int }\n", "enum ^A { x, y }\n");
    for (first, second) in [(record, marked_plain), (plain, marked_record)] {
        // The one that a file cannot see counts as well.
        for word in ["", "private ", "pub "] {
            let first = format!("{word}{first}");
            let files = [
                ("a.ryo", first.as_str()),
                ("b.ryo", second),
                ("c.ryo", uses),
                ("m/m.ryo", "pub type A { a: int }\ntype U = A.{ a }\n"),
            ];
            refused_in(&files, &["R-4.2-3"]);
        }
    }
}

#[test]
fn a_use_brings_in_what_another_thing_is_called() {
    let uses = "type U { ...A, u: map<A, int>, v: A.{ b }, w: { x: A.{ ...A } } }\n";
    let two = [
        ("m/m.ryo", "pub type A { a: int }\n"),
        ("n/n.ryo", "pub enum A { x, y }\n"),
    ];
    for lines in [
        "use m.{ A }\nuse n.{ ^A }\n",
        "use n.{ A }\nuse m.{ ^A }\n",
        "use m.{ ^A }\ntype A { c: int }\n",
        "use n.{ ^A }\ntype A { c: int }\n",
    ] {
        let main = format!("{lines}{uses}");
        let files = [two[0], two[1], ("main.ryo", main.as_str())];
        refused_in(&files, &["R-4.5-2"]);
    }
}

#[test]
fn a_name_that_a_use_makes_unclear_is_clear_behind_its_module() {
    let main = "use m
use m.{ A }
use n.{ ^A }
type U = m.A.{ ^b }
type V = A.{ b }
type X =
  // The one of the first file.
  A.{ b }
type Y = m. // the one behind this
  A.{ ^b }
type Z { ...m . A, ^a: int }
";
    let files = [
        ("m/m.ryo", "pub type A { a: int }\n"),
        ("n/n.ryo", "pub type A { b: int }\n"),
        ("main.ryo", main),
        // Another file knows which one it has.
        ("other.ryo", "use n.{ A }\ntype W = A.{ ^a }\n"),
    ];
    refused_in(
        &files,
        &[
            "R-4.5-2",
            "R-5.8-T1-1",
            "R-5.8-T1-1",
            "R-5.4-5",
            "R-5.8-T1-1",
        ],
    );
}

#[test]
fn one_thing_that_is_brought_in_twice_is_known() {
    let main = "use m.{ A }\nuse m.{ ^A }\ntype U = A.{ ^b }\n";
    let files = [("m/m.ryo", "pub type A { a: int }\n"), ("main.ryo", main)];
    refused_in(&files, &["R-4.5-2", "R-5.8-T1-1"]);
}

#[test]
fn a_use_of_the_own_module_brings_in_no_second_thing() {
    let files = [
        ("m/x.ryo", "use m.{ ^A }\ntype U = A.{ ^b }\n"),
        ("m/y.ryo", "type A { a: int }\n"),
    ];
    refused_in(&files, &["R-4.5-2", "R-5.8-T1-1"]);
}

#[test]
fn a_type_of_the_library_beside_a_component_of_its_name() {
    let text = "use std.{ ^Page }
fn ^Page() -> html { <p>a</p> }
type U = Page<int>.{ zz }
";
    // The second is the warning for any name that hides one of the library.
    refused(text, &["R-4.5-2", "R-4.4-1"]);
}

#[test]
fn a_component_that_a_use_brings_in_beside_a_type() {
    let main = "use m.{ ^A }\ntype A { a: int }\ntype U = A.{ b }\n";
    let files = [
        ("m/m.ryo", "pub fn A() -> html { <p>a</p> }\n"),
        ("main.ryo", main),
    ];
    refused_in(&files, &["R-4.5-2"]);
}

#[test]
fn a_mistake_inside_of_either_declaration_is_said() {
    refused(
        "type A { a: int, ^a: int, b: ^Nope }
type ^A<T> { b: T(^1..), c: map<^json, int> }
type B { ...A, b: map<^json, int>, c: int, ^c: int }
",
        &[
            "R-5.4-5", "R-4.4-2", "R-4.2-3", "R-5.5-P1", "R-5.3-2", "R-5.3-2", "R-5.4-5",
        ],
    );
}

#[test]
fn one_of_the_two_has_a_mistake_of_the_parser() {
    // That is the only report: name resolution leaves such a declaration
    // alone, whichever of the two it is.
    for text in [
        "type A { a: int }\ntype A { b int }\ntype U = A.{ b, c }\n",
        "type A { b int }\ntype U = A.{ b, c }\n",
    ] {
        let solved = solve(text);
        let parsed = solved.files.iter().flat_map(PackageFiles::diagnostics);
        assert_eq!(solved.all_reports().len(), parsed.count(), "{text}");
        assert!(solved.earlier.is_empty() && solved.diagnostics.is_empty());
    }
}

#[test]
fn what_only_looks_like_two_declarations_of_one_name() {
    // Functions, of which there may be several; a type parameter; and a type
    // of the library, which hides nothing.
    refused(
        "fn A(a: int) -> html { <p>a</p> }
fn A(a: str) -> html { <p>a</p> }
type U { a: ^A }
",
        &["R-5.1-P2"],
    );
    let components = "pub fn A() -> html { <p>a</p> }\n";
    let files = [
        ("m/m.ryo", components),
        ("n/n.ryo", components),
        ("main.ryo", "use m.{ A }\nuse n.{ ^A }\ntype U { a: ^A }\n"),
    ];
    refused_in(&files, &["R-4.5-2", "R-5.1-P2"]);
    accepted("type A { a: int }\ntype B<A> { a: map<A, int> }\ntype C = B<int>\n");
    let hiding = solve("type Label { a: int }\ntype U = Label.{ b }\n");
    assert_eq!(hiding.placed(), ["main.ryo:2:18 R-5.8-T1-1"]);
}

#[test]
fn nobody_misses_anything_in_either_declaration() {
    let solved = refused(
        "type A { a: int }
type ^A { b: int }
type B { ...A, c: int }
type C { a: A, c: int }
type D = B.{ b }
",
        &["R-4.2-3"],
    );
    let known = solved.names.declarations();
    let known = known.map(|one| solved.answers.is_incomplete(one.def));
    assert_eq!(known.collect::<Vec<_>>(), [true, true, true, false, false]);
    // Both keep what is written in them.
    let types = solved.names.declarations().take(2);
    let types: Vec<String> = types.map(|one| solved.contents_of(one.def)).collect();
    assert_eq!(types, ["{ a: int }", "{ b: int }"]);
}
