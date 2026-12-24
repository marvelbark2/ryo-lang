//! Tables: columns, relations, keys and policies (§17), as far as a row is a
//! type.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use std::iter;

use ryo_sema::decl::{Relation, relation};
use ryo_sema::ty::ColumnKind;
use support::{Solved, accepted, refused, solve};

/// Checks what is left out without a word: the contents, and that the table
/// is incomplete.
#[track_caller]
fn leaves_out(tables: &str, contents: &str) {
    let solved = accepted(tables);
    assert_eq!(solved.contents("A"), contents, "{tables}");
    assert!(solved.answers.is_incomplete(solved.def("A")), "{tables}");
    assert!(!solved.answers.is_incomplete(solved.def("B")), "{tables}");
}

#[test]
fn stored_columns() {
    let solved = accepted(
        "table Hut as \"old_huts\" {
  name: str key
  opened: time = f() as \"when\"
  code: str(1..9) unique
  tags: [str]
  meta: { a: int = 1 }?
  index(opened, name)
  index(code)
  unique(name, code)
}
fn f() -> time { f() }
",
    );
    assert_eq!(
        solved.contents("Hut"),
        "as \"old_huts\" name: str, opened: time as \"when\" =, code: str(1..9) unique, \
         tags: [str], meta: { a: int = Hut.a }?, key 0, index [1, 0], index [2], unique [0, 2]"
    );
    assert_eq!(solved.sites(), ["Hut.opened at `f()`", "Hut.a at `1`"]);
}

#[test]
fn the_first_key_column_counts() {
    let solved = solve("table A { a: int, b: int key, c: int key }\n");
    assert_eq!(solved.contents("A"), "a: int, b: int, c: int, key 1");
}

#[test]
fn relations_to_one() {
    let solved = accepted(
        "table A { b: B, maybe: B? cascade, named: Named, or: Maybe, twice: Maybe? }
table B { name: str }
type Named = B
type Maybe = Named?
",
    );
    assert_eq!(
        solved.contents("A"),
        "b: id<B> to B, maybe: id<B>? to B cascade, named: id<B> to B, or: id<B>? to B, \
         twice: id<B>? to B"
    );
}

#[test]
fn what_only_looks_like_a_relation() {
    let solved = accepted(
        "table A { b: id<B>, list: Rows, held: { b: B }, maybe: [B]?, some: [B](1..), page: Page<B> }
table B { name: str }
type Rows = [B]
",
    );
    assert_eq!(
        solved.contents("A"),
        "b: id<B>, list: Rows, held: { b: B }, maybe: [B]?, some: [B](1..), page: Page<B>"
    );
}

#[test]
fn relations_to_many() {
    let solved = accepted(
        "table A { bs: [B], named: [B] via a, alias: [Also], tags: [C] via J, same: ([B]) }
table B { a: A }
table C { a: int }
table J { c: C, a: A }
type Also = B
",
    );
    assert_eq!(
        solved.contents("A"),
        "bs: [B] via a, named: [B] via a, alias: [B] via a, tags: [C] via J.a and c, same: [B] via a"
    );
    // The way back may be an alias that may be null.
    let solved = accepted("table A { bs: [B] }\ntable B { x: int, a: Up }\ntype Up = A?\n");
    assert_eq!(solved.contents("A"), "bs: [B] via a");
}

#[test]
fn a_table_and_itself() {
    let solved = accepted("table A { up: A?, below: [A] }\n");
    assert_eq!(solved.contents("A"), "up: id<A>? to A, below: [A] via up");
}

#[test]
fn a_relation_without_a_way_back_is_left_out() {
    let b =
        "table B { x: A, y: A, z: int, w: C }\ntable C { b: B }\ntable J { b: B, b2: B, a: A }\n";
    for many in [
        "[B]",
        "[B] via z",
        "[B] via w",
        "[B] via nope",
        "[B] via C",
        "[B] via J",
        "[C]",
    ] {
        leaves_out(&format!("table A {{ n: int, bs: {many} }}\n{b}"), "n: int");
    }
    let solved = accepted(&format!("table A {{ bs: [B] via y }}\n{b}"));
    assert_eq!(solved.contents("A"), "bs: [B] via y");
}

#[test]
fn a_part_that_names_no_column_is_left_out() {
    leaves_out(
        "table A { a: int, index(a, z), index(a) }\ntable B { a: int }\n",
        "a: int, index [0]",
    );
    leaves_out(
        "table A { a: int, unique(z) }\ntable B { a: int }\n",
        "a: int",
    );
    leaves_out(
        "table A { a: int, id: int }\ntable B { a: int }\n",
        "a: int",
    );
}

#[test]
fn a_default_of_a_relation_to_many_has_no_site() {
    let solved =
        accepted("table A { bs: [B] = f(), n: int = 1 }\ntable B { a: A }\nfn f() -> int { 1 }\n");
    assert_eq!(solved.sites(), ["A.n at `1`"]);
}

#[test]
fn a_column_named_twice() {
    let solved = refused(
        "table A { a: int, ^a: str = \"\", bs: [B], ^bs: int, ^a: [B] }
table B { a: A }
",
        &["R-5.4-5"; 3],
    );
    assert_eq!(solved.contents("A"), "a: int, bs: [B] via a");
    assert_eq!(solved.sites(), [""; 0]);
}

#[test]
fn a_policy_for_one_action_twice() {
    let solved = refused(
        "table A { a: int
  policy read = true
  policy create = 1 > 0
  policy ^read = false
  policy write = true
  policy ^create = true
}
",
        &["R-21.1-1"; 2],
    );
    assert_eq!(
        solved.contents("A"),
        "a: int, policy Read, policy Create, policy Write"
    );
    assert_eq!(
        solved.sites(),
        [
            "A.read at `true`",
            "A.create at `1 > 0`",
            "A.write at `true`",
        ]
    );
}

#[test]
fn a_mistake_in_the_type_of_a_column() {
    let solved = refused(
        "table A { a: ^Nope, b: [^Nope], c: ^void, d: map<^json, int>, e: ^Page }\n",
        &["R-4.4-2", "R-4.4-2", "R-5.1-P3", "R-5.3-2", "R-5.9-2"],
    );
    assert_eq!(
        solved.contents("A"),
        "a: <error>, b: [<error>], c: <error>, d: map<json, int>, e: <error>"
    );
}

#[test]
fn a_column_may_look_back_through_a_projection() {
    let solved = accepted(
        "table Post { title: str, old: Old?, all: [Old] }
type Old = Post.{ title }
",
    );
    assert_eq!(solved.contents("Post"), "title: str, old: Old?, all: [Old]");
}

#[test]
fn invariants_of_a_table() {
    let solved =
        accepted("table A { a: int, b: int\n  require a < b && id != null else \"no\"\n}\n");
    assert_eq!(solved.contents("A"), "a: int, b: int require \"no\"");
}

fn show(solved: &mut Solved, of: &str, name: &str) -> String {
    let of = solved.def(of);
    let name = solved.program.name(name);
    match relation(solved.types(), of, name) {
        None => "none".to_owned(),
        Some(Relation {
            target,
            many,
            nullable,
        }) => {
            let many = if many { " many" } else { "" };
            let null = if nullable { " or null" } else { "" };
            format!("{}{many}{null}", solved.path(target))
        }
    }
}

#[test]
fn what_a_name_of_a_table_leads_to() {
    let mut solved = accepted(
        "table A { b: B, c: Maybe, bs: [B] via a, n: int, i: id<B>, tags: [C] via J, x: B? }
table B { a: A? }
table C { a: int }
table J { a: A, c: C }
type Maybe = B?
type R { b: B }
",
    );
    for (name, found) in [
        ("b", "B"),
        ("c", "B or null"),
        ("x", "B or null"),
        ("bs", "B many"),
        ("tags", "C many"),
        ("n", "none"),
        ("i", "none"),
        ("id", "none"),
        ("nope", "none"),
    ] {
        assert_eq!(show(&mut solved, "A", name), found, "{name}");
    }
    // Only a table has relations.
    assert_eq!(show(&mut solved, "R", "b"), "none");
}

#[test]
fn a_list_of_what_may_be_null_is_no_relation() {
    let solved = accepted("table T { a: int, us: [U?] }\ntable U { t: T }\n");
    assert_eq!(solved.contents("T"), "a: int, us: [U?]");
    assert!(!solved.answers.is_incomplete(solved.def("T")));
}

#[test]
fn a_join_has_a_relation_for_each_side() {
    leaves_out(
        "table A { a: int, bs: [A] via J }\ntable J { l: A }\ntable B { a: int }\n",
        "a: int",
    );
}

#[test]
fn a_way_back_is_a_relation_to_the_table() {
    leaves_out(
        "table A { a: int, bs: [B] via zz }\ntable B { a: A, zz: int }\n",
        "a: int",
    );
    leaves_out(
        "table A { a: int, bs: [B] via zz }\ntable B { a: A, b: A, c: C, zz: int }\ntable C { a: int }\n",
        "a: int",
    );
    leaves_out(
        "table A { a: int, bs: [B] via c }\ntable B { a: A, b: A, c: C }\ntable C { a: int }\n",
        "a: int",
    );
    let solved = accepted("table A { a: int, bs: [B] via b }\ntable B { a: A, b: A }\n");
    assert_eq!(solved.contents("A"), "a: int, bs: [B] via b");
}

#[test]
fn a_relation_whose_type_cannot_be_looked_at() {
    // `Row` and `T` need each other, so nobody can look at what the condition
    // is put on. It is a row all the same, and no condition fits one. That
    // none fits a type with a `?` is known without a look at the row.
    for (column, also) in [
        ("Row(1..)", None),
        ("Row(1..)?", None),
        ("Same<Row(1..)>(..2)", None),
        ("Maybe(1..)", Some("R-5.5-P1 at `1..`")),
    ] {
        let expected: Vec<&str> = iter::once("R-5.1-P2 at `Row`").chain(also).collect();
        let names = "type Row = T\ntype Maybe = Row?\ntype Same<X> = X\n";
        // In the table itself, and in another one of the ring.
        for (tables, of) in [
            (format!("table T {{ a: {column}, b: Row.{{ a }} }}\n"), "T"),
            (
                format!("table T {{ b: U.{{ a }} }}\ntable U {{ a: {column}, c: Row.{{ b }} }}\n"),
                "U",
            ),
        ] {
            let solved = solve(&format!("{names}{tables}"));
            assert_eq!(solved.reports(), expected, "{tables}");
            let table = solved.types().table(solved.def(of)).expect("a table");
            assert!(table.columns[0].kind != ColumnKind::Stored, "{tables}");
            assert_eq!(solved.broken(), [""; 0], "{tables}");
        }
    }
    // The way back is a list of what the condition is put on.
    let solved = solve(
        "table T { a: int, us: [Row(1..)], b: Row.{ a } }
type Row = U
table U { a: T, b: T.{ b } }
",
    );
    assert_eq!(solved.reports(), ["R-5.1-P2 at `T`"]);
    assert_eq!(solved.types().table(solved.def("T")).unwrap().many.len(), 1);
    assert_eq!(solved.broken(), [""; 0]);
}

#[test]
fn a_relation_whose_type_reaches_itself() {
    // `S` leads to a row only if its type argument may be anything. It is
    // written with itself, so it stands for the error type.
    let text = "table U { a: int }
type Of<T> = U
type S = Of<S>
table V { s: S, all: [S] }
";
    let solved = solve(text);
    assert_eq!(solved.reports(), ["R-5.1-P2 at `S`"]);
    assert_eq!(solved.contents("V"), "s: S, all: [S]");
    assert_eq!(solved.broken(), [""; 0]);
}

#[test]
fn a_relation_whose_type_turns_out_late_to_reach_itself() {
    // Only without the `items` of `First` does `R` have those of `Q`, and only
    // then is `S` written with itself. The relations are there by then.
    let text = "table U { a: int, vs: [V] }
type Of<T> = U
type First = Page<First>
type R { ...First, ...Q }
type Q { items: S, rows: Back }
type S = Of<R.{ items }>
table V { s: S, all: [Back], maybe: S? }
table W { v: Late }
type Late = Of2<R.{ items }>
type Of2<T> = V
type Back = Of3<R.{ rows }>
type Of3<T> = W
";
    let solved = solve(text);
    assert_eq!(solved.reports(), ["R-5.1-P2 at `First`"]);
    assert_eq!(solved.types().table(solved.def("V")).unwrap().many.len(), 1);
    assert_eq!(solved.broken(), [""; 0]);
}
