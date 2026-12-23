//! §4.6(4) over a whole library: functions of one namespace that share a
//! name have first parameters of different types.

use super::support::{TYPES, library, native};
use ryo_sema::sig::{SignatureErrorKind as K, Signatures, check_overloads};

/// The text of a part or a module with this header, holding `lines`.
fn file(header: &str, lines: &[&str]) -> String {
    let mut text = format!("{header}\n");
    let stem = header.replace([' ', '.'], "_");
    for (i, line) in lines.iter().enumerate() {
        text.push_str(&format!("\n{line}\n{}", native(&format!("{stem}_{i}"))));
    }
    text
}

/// The place of the later function and that of the earlier one, if the rule
/// is broken: file, line, column.
fn broken(files: &[(&str, &str)]) -> Option<[(String, u32, u32); 2]> {
    let library = library(files);
    let checked = check_overloads(&library);
    assert_eq!(checked, Signatures::new(&library).check_overloads());
    let error = checked.err()?;
    let K::SameFirstParameter { first } = error.kind() else {
        panic!("{error}");
    };
    Some([
        (error.file().to_owned(), error.line(), error.column()),
        (first.file.to_string(), first.line, first.column),
    ])
}

/// Whether `f` may be declared with each of the two signatures.
#[track_caller]
fn differ(one: &str, other: &str) -> bool {
    let text = file(
        "prelude t",
        &[&format!("fn f{one}"), &format!("fn f{other}")],
    );
    let found = broken(&[("t.sig", &text), ("types.sig", TYPES)]);
    if let Some(places) = &found {
        // At the later function's name; the earlier one is named.
        let at = |line| ("t.sig".to_owned(), line, 4);
        assert_eq!(*places, [at(8), at(3)], "{one} / {other}");
    }
    found.is_none()
}

#[test]
fn later_parameters_and_the_result_do_not_tell_functions_apart() {
    assert!(!differ(
        "(x: str, n: int) -> str",
        "(x: str, n: str) -> str"
    ));
    assert!(!differ("(x: str) -> str", "(x: str, n: str) -> str"));
    assert!(!differ("(x: str) -> str", "(y: str) -> int"));
    assert!(differ("(x: str, n: int) -> str", "(x: int, n: int) -> str"));
}

#[test]
fn a_default_and_var_make_no_difference() {
    assert!(!differ("(x: str = \"a\") -> str", "(x: str) -> int"));
    assert!(!differ("<T>(var xs: [T]) -> void", "<T>(xs: [T]) -> int"));
    assert!(differ("<T>(var xs: [T]) -> void", "<T>(xs: T) -> int"));
}

#[test]
fn a_refinement_or_a_bound_makes_no_difference() {
    assert!(!differ("(x: int(0..9)) -> str", "(x: int) -> str"));
    assert!(!differ("(x: str(re\"a\")) -> str", "(x: str(1..5)) -> str"));
    assert!(!differ("(x: [int](1..5)) -> str", "(x: [int]) -> str"));
    assert!(!differ("(x: Pattern) -> str", "(x: str) -> str"));
    // Nor inside another type.
    assert!(!differ("(x: [int(1..9)](..5)) -> str", "(x: [int]) -> str"));
    assert!(!differ(
        "(x: { a: int(0..), b: decimal }) -> str",
        "(x: { a: int, b: decimal(scale: 2) }) -> str"
    ));
    assert!(!differ(
        "(m: map<str(1..9), int>(..5)) -> str",
        "(m: map<str,int>) -> str"
    ));
    assert!(!differ(
        "<T: number>(x: T) -> str",
        "<T: ordered>(x: T) -> str"
    ));
    assert!(!differ("<T: number>(x: [T]) -> str", "<T>(x: [T]) -> str"));
    assert!(differ(
        "<T: number>(x: [T]) -> str",
        "<T: number>(x: T) -> str"
    ));
}

#[test]
fn type_parameters_compare_by_their_first_use() {
    assert!(!differ("<T>(x: [T]) -> str", "<K>(x: [K]) -> str"));
    assert!(!differ(
        "<K, V>(m: map<K, V>) -> K",
        "<V, K>(m: map<V, K>) -> str"
    ));
    assert!(!differ(
        "<A, B>(m: map<B, A>) -> A",
        "<A, B>(m: map<A, B>) -> A"
    ));
    assert!(differ(
        "<K, V>(m: map<K, V>) -> K",
        "<K>(m: map<K, K>) -> K"
    ));
    assert!(differ("<T>(x: [T]) -> str", "(x: [str]) -> str"));
    // It hides a type of the library with its name.
    assert!(!differ("<Reel>(x: [Reel]) -> str", "<T>(x: [T]) -> str"));
    assert!(differ("<Reel>(x: [Reel]) -> str", "(x: [Reel]) -> str"));
}

#[test]
fn aliases_are_followed() {
    assert!(!differ("(x: Count) -> str", "(x: int) -> str"));
    assert!(!differ("(x: Spares) -> str", "(x: Reel) -> str"));
    assert!(!differ("(x: Same<Reel>) -> str", "(x: Spare) -> str"));
    assert!(!differ("<T>(x: Same<[T]>) -> str", "<K>(x: [K]) -> str"));
    assert!(!differ("(x: Skeins) -> str", "(x: [Dyed]) -> str"));
    assert!(!differ("(x: Lost) -> str", "(x: Reel?) -> str"));
    assert!(!differ("(x: Lost?) -> str", "(x: Reel?) -> str"));
    assert!(!differ("(x: Reel?) -> str", "(x: Lost?) -> str"));
    assert!(!differ("(x: Lost?) -> str", "(x: Same<Lost>?) -> str"));
    assert!(!differ("(x: Dye) -> str", "(x: (Yarn) -> Yarn) -> str"));
    assert!(!differ("(x: Wound) -> str", "(x: Reel) -> str"));
    assert!(differ("(x: Lost) -> str", "(x: Reel) -> str"));
    assert!(differ("(x: Same<Reel>) -> str", "(x: Same<str>) -> str"));
    assert!(differ("(x: Weave) -> str", "(x: Knot) -> str"));
}

#[test]
fn a_cycle_of_aliases_ends_here_too() {
    assert!(!differ("(x: Ring) -> str", "(x: Ring) -> int"));
    assert!(!differ("<T>(x: Coil<T>) -> str", "<T>(x: Coil<T>) -> int"));
    assert!(differ("(x: Ring) -> str", "(x: str) -> int"));
}

#[test]
fn record_types_compare_by_their_fields() {
    assert!(!differ(
        "(x: { a: str, b: int }) -> str",
        "(x: { b: int, a: str }) -> str"
    ));
    assert!(!differ("(x: Yarn) -> str", "(x: Dyed) -> str"));
    assert!(!differ(
        "(x: Yarn) -> str",
        "(x: { length: int, colour: str }) -> str"
    ));
    assert!(!differ(
        "(x: Pair<int, str>) -> str",
        "(x: { right: str, left: int }) -> str"
    ));
    assert!(!differ("(x: Ply) -> str", "(x: { strands: Count }) -> str"));
    assert!(!differ(
        "<T, K>(x: { a: T, b: K }) -> str",
        "<T, K>(x: { b: T, a: K }) -> str"
    ));
    // At every depth, and whatever a default says.
    assert!(!differ(
        "(x: [{ a: int, b: { c: str, d?: int } }]) -> str",
        "(x: [{ b: { d?: int, c: str }, a: int }]) -> str"
    ));
    assert!(!differ(
        "(x: map<str, (Yarn) -> Dyed>) -> str",
        "(x: map<str, (Dyed) -> Yarn>) -> str"
    ));
    assert!(!differ(
        "(x: { a: int = 1 }) -> str",
        "(x: { a: int }) -> str"
    ));
    assert!(differ(
        "(x: { a: str, b: int }) -> str",
        "(x: { a: str }) -> str"
    ));
    assert!(differ("(x: { a: str }) -> str", "(x: { b: str }) -> str"));
    assert!(differ("(x: { a: str }) -> str", "(x: { a: int }) -> str"));
    assert!(differ("(x: { a?: str }) -> str", "(x: { a: str }) -> str"));
    assert!(differ(
        "(x: Pair<int, str>) -> str",
        "(x: Pair<str, int>) -> str"
    ));
}

/// Records that hold themselves or others that do, spreads and an invariant.
const KIN: &str = "\
prelude kin

type Loop { next: Loop? }

type Noose { next: Noose? }

type Chain<T> { next: Chain<T>?, item: T }

type Links { next: Links?, item: int }

type Grow<T> { next: Grow<[T]>?, item: T }

type Base { a: str, b: int }

type More { c: bool, ...Base }

type Checked { a: str, b: int, require b > 0 else \"positive\" }

type Endless { ...Endless, a: str }

type Here { ...There, a: str }

type There { ...Here, b: str }

type Mirror { x: Mirror.{ x }, y: int }

type Left { r: Right.{ l } }

type Right { l: Left.{ r } }

type Row { base: Base, bases: [Base], maybe: Base?, many: Bases, n: int }

type Bases = [Base]

type Box<T> { item: T, n: int }

type Tree { kids: [Tree] }

type Ewe { lambs: [Lamb], age: int }

type Lamb { mothers: [Ewe] }

type Goat { lambs: [Lamb], age: int }

type Even { odd: Odd?, end: str }

type Odd { odd: Even?, end: str }

type Near { a: { a: Near?, b: int }?, b: str }

type Far { a: Deep?, b: str }

type Deep { a: Deep?, b: int }

type Twist<T, K> { a: [Twist<T, K>], k: K, t: T }

type Turn<K, T> { a: [Turn<K, T>], k: K, t: T }

type Swap<T, K> { a: Swap<K, T>?, k: K, t: T }

type Grove { tree: Tree, at: int }

type Slim<T> = T.{ a }

type Drip<T, K> = Hollow<K>

type Five<A, B, C, D, E> { ...A, ...B, ...C, ...D, ...E }

type Once<T> { a: str, ...T }

type Twice<T> { ...Base.{ a, ...T }, ...T }

type Slimmer<T> = (Slim<(T)>)

type Swell<T> { next: Swell<[T]>?, item: T }

type Burst<T> { next: Burst<[T]>?, item: T, end: str }

type Perhaps { c?: int, d: str }

type Nest { a: { b: int, c: int }, l: [{ b: int, c: int }] }

type Narrow = Nest.{ a.{ b, c }, l.{ b, c } }

type Part<T> = T.{ a, b }

type Deeper<T> = T.{ a.{ x, y } }

type Loose<T> = T.{ a?, b.{ x?, y.{ p, q } } }

type Only { b: int }

type Mixed<T> = T.{ a.{ x, ...Base } }

type Extra<T> { ...T, n: int }

type Both<T, K> { ...T, ...K }

type Led<T, K> { p: T, ...T, ...K }

type Three<A, B, C> { ...A, ...B, ...C }

type Two<T> { a: T, b: T }

type Perfect<T> { item: T, next: Perfect<Two<T>>? }

type Hollow<T> { next: Hollow<Two<T>>? }

type Blind<A, B> { next: Blind<[A], Two<B>>?, both: Both<A, B> }

type Num = int
";

/// Functions of another name, which are compared before those of a test. They
/// name the letters of the type parameters in another order.
const UNRELATED: [&str; 2] = [
    "fn e<V, K, T, C, B, A>(x: (V, K, T, C, B, A) -> Both<K, T>) -> int",
    "fn e(x: str) -> int",
];

/// As [`differ`], beside [`KIN`]. Neither the order of the two nor what was
/// compared before them makes a difference.
#[track_caller]
fn kin_differ(one: &str, other: &str) -> bool {
    let [one, other] = [one, other].map(|f| format!("fn f{f}"));
    let unrelated = file("prelude a", &UNRELATED);
    let found = [[&*one, &other], [&other, &one]].map(|two| {
        let text = file("prelude t", &two);
        let files = [("a.sig", &*unrelated), ("kin.sig", KIN), ("t.sig", &text)];
        [&files[1..], &files].map(|files| broken(files).is_none())
    });
    let answer = found[0][0];
    assert_eq!(found, [[answer; 2]; 2], "{one} / {other}");
    answer
}

#[test]
fn records_that_hold_themselves_end() {
    let differ = kin_differ;
    assert!(!differ("(x: Loop) -> str", "(x: Noose) -> str"));
    assert!(!differ("(x: Chain<int>) -> str", "(x: Chain<int>) -> int"));
    assert!(differ("(x: Chain<int>) -> str", "(x: Chain<str>) -> str"));
    assert!(differ("(x: Loop) -> str", "(x: Chain<int>) -> str"));
    assert!(!differ("(x: Chain<int>) -> str", "(x: Links) -> str"));
    // Inside itself with other arguments.
    assert!(!differ("(x: Grow<int>) -> str", "(x: Grow<int>) -> int"));
    assert!(differ("(x: Grow<int>) -> str", "(x: Chain<int>) -> str"));
}

#[test]
fn records_that_hold_themselves_compare_however_far_they_are_written_out() {
    let differ = kin_differ;
    // One round of the record written out, and two.
    assert!(!differ("(x: Tree) -> str", "(x: { kids: [Tree] }) -> str"));
    assert!(!differ(
        "(x: Tree) -> str",
        "(x: { kids: [{ kids: [Tree] }] }) -> str"
    ));
    assert!(!differ("(x: Loop) -> str", "(x: { next: Noose? }) -> str"));
    assert!(differ("(x: Tree) -> str", "(x: { kids: Tree }) -> str"));
    assert!(differ("(x: Tree) -> str", "(x: { kids: [Loop] }) -> str"));
    // By way of another record, and as two records of each other.
    assert!(!differ("(x: Ewe) -> str", "(x: Goat) -> str"));
    assert!(differ("(x: Ewe) -> str", "(x: Lamb) -> str"));
    assert!(!differ("(x: Even) -> str", "(x: Odd.{ odd, end }) -> str"));
    assert!(!differ("(x: Even) -> str", "(x: Odd) -> str"));
    // The first difference may be two rounds in: `b` of the third record is
    // of type `str` in the one and `int` in the other.
    assert!(differ("(x: Near) -> str", "(x: Far) -> str"));
    assert!(!differ(
        "(x: Far) -> str",
        "(x: { a: { a: Deep?, b: int }?, b: str }) -> str"
    ));
}

#[test]
fn a_record_that_holds_itself_may_be_a_part_of_another_type() {
    let differ = kin_differ;
    assert!(differ("(x: Grove) -> str", "(x: str) -> str"));
    assert!(!differ(
        "(x: Grove) -> str",
        "(x: { at: int, tree: Tree }) -> str"
    ));
    assert!(!differ(
        "(x: Grove) -> str",
        "(x: { at: int, tree: { kids: [Tree] } }) -> str"
    ));
    assert!(differ(
        "(x: Grove) -> str",
        "(x: { at: int, tree: Loop }) -> str"
    ));
    assert!(!differ("(x: [Tree]?) -> str", "(x: [Tree]?) -> int"));
    assert!(differ("(x: [Loop]?) -> str", "(x: [Tree]?) -> str"));
}

#[test]
fn type_parameters_of_records_that_hold_themselves_are_renamed_once() {
    let differ = kin_differ;
    // The two declare their parameters in another order and are one record.
    assert!(!differ(
        "<T, K>(x: Twist<T, K>) -> str",
        "<T, K>(x: Turn<K, T>) -> str"
    ));
    assert!(!differ(
        "<T, K>(x: Twist<T, K>) -> str",
        "<A, B>(x: Turn<A, B>) -> str"
    ));
    assert!(differ(
        "<T, K>(x: Twist<T, K>) -> str",
        "<T>(x: Turn<T, T>) -> str"
    ));
    assert!(differ(
        "<T>(x: Turn<T, T>) -> str",
        "<T, K>(x: Twist<T, K>) -> str"
    ));
    assert!(!differ(
        "<T>(x: Twist<T, int>) -> str",
        "<K>(x: Turn<int, K>) -> str"
    ));
    assert!(differ(
        "<T>(x: Twist<T, int>) -> str",
        "<K>(x: Turn<K, int>) -> str"
    ));
    // A round later the arguments have changed places.
    assert!(differ(
        "<T, K>(x: Swap<T, K>) -> str",
        "<T, K>(x: Twist<T, K>) -> str"
    ));
    assert!(!differ(
        "<T, K>(x: Swap<T, K>) -> str",
        "<T, K>(x: { a: { a: Swap<T, K>?, k: T, t: K }?, k: K, t: T }) -> str"
    ));
    assert!(differ(
        "<T, K>(x: Swap<T, K>) -> str",
        "<T, K>(x: { a: { a: Swap<T, K>?, k: K, t: T }?, k: K, t: T }) -> str"
    ));
}

#[test]
fn types_without_end_differ_where_a_difference_is_near() {
    let differ = kin_differ;
    // Each holds itself with a larger argument, so no pair comes twice.
    assert!(differ("(x: Grow<int>) -> str", "(x: Swell<str>) -> str"));
    assert!(differ("(x: Grow<int>) -> str", "(x: Burst<int>) -> str"));
}

#[test]
fn types_that_cannot_be_compared_are_refused_at_the_later_function() {
    let text = file(
        "prelude t",
        &[
            "fn f(x: str) -> str",
            "fn f(x: Grow<int>) -> str",
            "fn f(x: Swell<int>) -> str",
        ],
    );
    let library = library(&[("kin.sig", KIN), ("t.sig", &text)]);
    let error = check_overloads(&library).unwrap_err();
    let K::UndecidedFirstParameter { first } = error.kind() else {
        panic!("{error}");
    };
    assert_eq!(
        (error.file(), error.line(), error.column()),
        ("t.sig", 13, 4)
    );
    assert_eq!((&*first.file, first.line, first.column), ("t.sig", 8, 4));
    assert!(error.to_string().contains(" at t.sig:8:4 are too large"));
}

#[test]
fn a_spread_gives_the_record_its_fields() {
    let differ = kin_differ;
    assert!(!differ(
        "(x: More) -> str",
        "(x: { a: str, b: int, c: bool }) -> str"
    ));
    assert!(differ("(x: More) -> str", "(x: Base) -> str"));
    // An invariant is a refinement (§5.4(6)).
    assert!(!differ("(x: Checked) -> str", "(x: Base) -> str"));
    // A circle of spreads ends, and gives each field once.
    assert!(!differ("(x: Endless) -> str", "(x: { a: str }) -> str"));
    assert!(!differ("(x: Here) -> str", "(x: There) -> str"));
    assert!(!differ(
        "(x: Here) -> str",
        "(x: { a: str, b: str }) -> str"
    ));
}

#[test]
fn a_projection_is_the_record_of_what_it_takes() {
    let differ = kin_differ;
    let same = |projection: &str, record: &str| {
        let [one, other] = [projection, record].map(|ty| format!("(x: {ty}) -> str"));
        assert!(!differ(&one, &other), "{projection} is {record}");
    };
    same("Base.{ a }", "{ a: str }");
    same("Base.{ b, a }", "Base");
    same("Base.{ a? }", "{ a?: str }");
    same("More.{ a, c }", "{ a: str, c: bool }");
    same("More.{ c, ...Base }", "More");
    same("Box<int>.{ item }", "{ item: int }");
    // Into a field: a record, a list, a nullable type, and an alias of one.
    same("Row.{ base.{ a } }", "{ base: { a: str } }");
    same("Row.{ bases.{ a } }", "{ bases: [{ a: str }] }");
    same("Row.{ maybe.{ a } }", "{ maybe: { a: str }? }");
    same("Row.{ many.{ a } }", "{ many: [{ a: str }] }");
    // By way of an alias of one.
    same("Slim<Base>", "{ a: str }");
    same("Slimmer<More>", "{ a: str }");
    same("Slimmer<[Base]>", "[{ a: str }]");
    same("Slim<Base?>", "{ a: str }?");
    same("Box<Base>.{ item.{ a } }", "{ item: { a: str } }");
    same("Box<[Base]>.{ item.{ b } }", "{ item: [{ b: int }] }");
    // Of a projection: what the outer one takes of the inner one.
    same("Narrow.{ a.{ b } }", "{ a: { b: int } }");
    same("Narrow.{ l.{ c } }", "{ l: [{ c: int }] }");
    // A field that may be absent stays one.
    same("Perhaps.{ c }", "{ c?: int }");
    assert!(differ(
        "(x: Perhaps.{ c }) -> str",
        "(x: { c: int }) -> str"
    ));
    assert!(differ("(x: Base.{ a }) -> str", "(x: Base) -> str"));
    assert!(differ("(x: Base.{ a }) -> str", "(x: Base.{ a? }) -> str"));
    assert!(differ(
        "(x: Row.{ base }) -> str",
        "(x: Row.{ base.{ a } }) -> str"
    ));
    // What is not there makes a difference, and is left to the checker.
    assert!(differ(
        "(x: Base.{ a }) -> str",
        "(x: Base.{ a, z }) -> str"
    ));
}

#[test]
fn a_projection_of_a_type_parameter_is_the_record_of_what_it_takes() {
    let same = |one: &str, other: &str| {
        let [one, other] = [format!("{one} -> str"), format!("{other} -> int")];
        !kin_differ(&one, &other)
    };
    for (one, other) in [
        // In any order, at every depth.
        ("<T>(x: T.{ a, b })", "<T>(x: T.{ b, a })"),
        ("<T>(x: [T.{ a, b }])", "<K>(x: [K.{ b, a }])"),
        (
            "<T>(x: map<str, T.{ a.{ x, y } }>)",
            "<T>(x: map<str, T.{ a.{ y, x } }>)",
        ),
        // By way of another projection.
        ("<T>(x: Part<T>.{ a })", "<T>(x: T.{ a })"),
        ("<T>(x: Part<T>.{ b, a? })", "<K>(x: K.{ a?, b })"),
        ("<T>(x: Slim<Part<T>>)", "<T>(x: Slim<T>)"),
        ("<T>(x: Deeper<T>.{ a.{ x } })", "<T>(x: T.{ a.{ x } })"),
        ("<T>(x: Deeper<T>.{ a })", "<T>(x: Deeper<T>)"),
        ("<T>(x: Loose<T>.{ a })", "<T>(x: T.{ a? })"),
        ("<T>(x: Loose<T>.{ b.{ x } })", "<T>(x: T.{ b.{ x? } })"),
        (
            "<T>(x: Loose<T>.{ b.{ y? } })",
            "<T>(x: T.{ b.{ y? .{ q, p } } })",
        ),
        (
            "<T>(x: Loose<T>.{ b.{ y.{ q } } })",
            "<T>(x: T.{ b.{ y.{ q } } })",
        ),
        (
            "<T>(x: Mixed<T>.{ a.{ b } })",
            "<T>(x: T.{ a.{ ...Only } })",
        ),
        // With the fields of a record type that is known.
        ("<T>(x: T.{ z, ...Base })", "<T>(x: T.{ ...Base, z })"),
        ("<T>(x: Slim<T.{ z, ...Base }>)", "(x: { a: str })"),
        ("<T>(x: T.{ ...Base })", "(x: Base)"),
        (
            "<T, K>(x: { p: T.{ a }, q: K.{ a } })",
            "<T, K>(x: { p: K.{ a }, q: T.{ a } })",
        ),
    ] {
        assert!(same(one, other), "{one} / {other}");
    }
    for (one, other) in [
        ("<T>(x: T.{ a })", "<T>(x: T.{ b })"),
        ("<T>(x: T.{ a, b })", "<T>(x: T.{ a })"),
        ("<T>(x: T.{ a })", "<T>(x: T.{ a? })"),
        ("<T>(x: T.{ a })", "<T>(x: T)"),
        ("<T>(x: T.{ a })", "(x: Base.{ a })"),
        ("<T>(x: T.{ a.{ x } })", "<T>(x: T.{ a })"),
        ("<T>(x: T.{ a.{ x } })", "<T>(x: T.{ a.{ y } })"),
        ("<T>(x: T.{ z, ...Base })", "(x: Base)"),
        // `a` may be a list of records, or nullable (§5.8).
        ("<T>(x: T.{ a.{ ...Base } })", "(x: { a: Base })"),
        (
            "<T, K>(x: { p: T.{ a }, q: K.{ a } })",
            "<T, K>(x: { p: T.{ a }, q: T.{ a } })",
        ),
    ] {
        assert!(!same(one, other), "{one} / {other}");
    }
}

#[test]
fn the_fields_of_a_type_parameter_may_be_spread() {
    let same = |one: &str, other: &str| {
        let [one, other] = [format!("{one} -> str"), format!("{other} -> int")];
        !kin_differ(&one, &other)
    };
    assert!(!same("<T>(x: Extra<T>)", "(x: { n: int })"));
    assert!(!same("<T>(x: Extra<T>)", "(x: Extra<Slim<Base>>)"));
    assert!(!same("<T, K>(x: Both<T, K>)", "<T>(x: Both<T, T>)"));
    assert!(same("<T>(x: Extra<T>)", "<K>(x: Extra<K>)"));
    assert!(same("<T, K>(x: Both<T, K>)", "<T, K>(x: Both<K, T>)"));
    assert!(same("(x: Extra<Slim<Base>>)", "(x: { a: str, n: int })"));
    // A field that the record does not have itself is one of the spread type.
    assert!(same("<T>(x: Extra<T>.{ n })", "(x: { n: int })"));
    assert!(same("<T>(x: Extra<T>.{ a })", "<T>(x: T.{ a })"));
    assert!(!same("<T>(x: Extra<T>.{ a })", "<T>(x: T.{ b })"));
}

#[test]
fn spread_type_parameters_are_renamed_like_any_other() {
    let same = |one: &str, other: &str| {
        let [one, other] = [format!("{one} -> int"), format!("{other} -> str")];
        !kin_differ(&one, &other)
    };
    for (one, other) in [
        // What stands beside the spreads says which is which.
        (
            "<A, B>(join: (A, B) -> Both<A, B>)",
            "<A, B>(join: (B, A) -> Both<B, A>)",
        ),
        (
            "<A, B>(join: (A, B) -> Both<A, B>)",
            "<T, K>(join: (T, K) -> Both<T, K>)",
        ),
        ("<T, K>(x: Led<T, K>)", "<T, K>(x: Led<K, T>)"),
        ("<T, K>(x: Led<T, K>)", "<K, T>(x: Led<K, T>)"),
        ("<T, K>(x: Led<T, K>)", "<A, B>(x: Led<B, A>)"),
        // It may stand before them, after them, or in several places.
        (
            "<A, B, C>(x: { a: B, m: Three<A, B, C>, z: C })",
            "<A, B, C>(x: { a: C, m: Three<A, B, C>, z: A })",
        ),
        // No spread says it alone, and the three together do.
        (
            "<A, B, C>(x: { m: Both<A, B>, n: Both<B, C>, o: Both<A, C> })",
            "<A, B, C>(x: { m: Both<A, C>, n: Both<A, B>, o: Both<B, C> })",
        ),
        // Nothing says it, so it makes no difference.
        (
            "<A, B, C>(x: Three<A, B, C>)",
            "<A, B, C>(x: Three<C, A, B>)",
        ),
        ("<T, K>(x: Both<T, Both<K, T>>)", "<T, K>(x: Both<K, T>)"),
        ("<T>(x: Twice<T>)", "<K>(x: Once<K>)"),
    ] {
        assert!(same(one, other), "{one} / {other}");
    }
    for (one, other) in [
        // The field is of a type that is spread, or of another.
        (
            "<A, B, C>(x: { m: Both<A, B>, p: B, q: C })",
            "<A, B, C>(x: { m: Both<A, B>, p: C, q: A })",
        ),
        (
            "<A, B, C>(x: { m: Both<A, B>, p: C })",
            "<A, B, C>(x: { m: Both<A, B>, p: B })",
        ),
        ("<T, K>(x: Led<T, K>)", "<T, K>(x: Both<T, K>)"),
        ("<T, K>(x: Led<T, K>)", "<T>(x: Led<T, T>)"),
        (
            "<A, B, C>(x: { m: Both<A, B>, n: Both<B, C>, o: Both<A, C> })",
            "<A, B, C>(x: { m: Both<A, B>, n: Both<B, C>, o: Both<A, B> })",
        ),
        ("<A, B, C>(x: Three<A, B, C>)", "<A, B>(x: Three<A, B, B>)"),
        // One that a projection spreads, at any depth.
        (
            "<T, K>(x: { p: Base.{ ...T }, q: T, r: K })",
            "<T, K>(x: { p: Base.{ ...T }, q: K, r: T })",
        ),
        (
            "<T, K>(x: { p: Row.{ base.{ ...T } }, q: T, r: K })",
            "<T, K>(x: { p: Row.{ base.{ ...T } }, q: K, r: T })",
        ),
        (
            "<A, B, C>(x: { p: Row.{ base.{ ...A } }, q: Both<A, B>, r: C })",
            "<A, B, C>(x: { p: Row.{ base.{ ...A } }, q: Both<B, C>, r: A })",
        ),
        // The same without the third, which says where `A` belongs.
        (
            "<A, B, C>(x: { p: Row.{ base.{ ...A } }, q: Both<A, B>, r: Both<A, C> })",
            "<A, B, C>(x: { p: Row.{ base.{ ...A } }, q: Both<B, C>, r: Both<B, A> })",
        ),
    ] {
        assert!(!same(one, other), "{one} / {other}");
    }
}

#[test]
fn a_type_that_grows_is_itself_whatever_its_type_parameters_are_called() {
    let same = |one: &str, other: &str| {
        let [one, other] = [format!("{one} -> int"), format!("{other} -> str")];
        !kin_differ(&one, &other)
    };
    for (one, other) in [
        ("<T>(x: Perfect<T>)", "<T>(x: Perfect<T>)"),
        ("<T>(x: Perfect<T>)", "<K>(x: Perfect<K>)"),
        ("<T>(x: Grow<T>)", "<K>(x: Grow<K>)"),
        ("<T>(x: [Grow<T>])", "<T>(x: [Grow<T>])"),
        // No field is of the type `T` itself, however far one looks.
        ("<T>(x: Hollow<T>)", "<K>(x: Hollow<K>)"),
        ("<T, K>(x: Blind<T, K>)", "<T, K>(x: Blind<K, T>)"),
        (
            "<T, K>(x: { a: Perfect<T>, b: Grow<K> })",
            "<T, K>(x: { b: Grow<T>, a: Perfect<K> })",
        ),
        (
            "<T, K>(x: { a: Blind<T, K>, b: int })",
            "<T, K>(x: { b: int, a: Blind<T, K> })",
        ),
        // One of the two has a type parameter that it has no use for.
        ("<T, K>(x: Drip<T, K>)", "<T>(x: Hollow<T>)"),
        // More of them than there is time to try in every order.
        (
            "<A, B, C, D, E>(x: Grow<Five<A, B, C, D, E>>)",
            "<A, B, C, D, E>(x: Grow<Five<C, E, B, D, A>>)",
        ),
        // By way of an alias in the argument.
        ("(x: Perfect<int>)", "(x: Perfect<Num>)"),
        (
            "<T>(x: { a: T, b: Grow<[Num]> })",
            "<T>(x: { a: T, b: Grow<[int]> })",
        ),
        (
            "(x: Perfect<Perfect<{ a: Num }>>)",
            "(x: Perfect<Perfect<{ a: int }>>)",
        ),
    ] {
        assert!(same(one, other), "{one} / {other}");
    }
    for (one, other) in [
        ("<T>(x: Perfect<T>)", "(x: Perfect<int>)"),
        ("<T>(x: Perfect<T>)", "<T>(x: Perfect<[T]>)"),
        ("<T>(x: Perfect<T>)", "<T>(x: Grow<T>)"),
        (
            "<T, K>(x: { a: Perfect<T>, b: K })",
            "<T>(x: { a: Perfect<T>, b: T })",
        ),
        ("(x: Perfect<int>)", "(x: Perfect<str>)"),
    ] {
        assert!(!same(one, other), "{one} / {other}");
    }
}

#[test]
fn projections_that_hold_themselves_end() {
    let differ = kin_differ;
    for ty in ["Mirror", "Mirror.{ x }", "Left", "Right", "Left.{ r }"] {
        let [one, again] = ["str", "int"].map(|ret| format!("(x: {ty}) -> {ret}"));
        assert!(!differ(&one, &again), "{ty}");
        assert!(differ(&one, "(x: Base) -> str"), "{ty}");
    }
    assert!(differ("(x: Left) -> str", "(x: Right) -> str"));
    // The projection is another record than the one it takes a field of.
    assert!(differ(
        "(x: Chain<int>.{ next }) -> str",
        "(x: Loop) -> str"
    ));
}

#[test]
fn aliases_that_double_with_every_step_end() {
    // `B39` is `A39` but for its last word, which stands behind 2^39 others.
    let mut text = "prelude wide\n\ntype A0 = str\n\ntype B0 = int\n".to_owned();
    for i in 1..40 {
        let below = i - 1;
        text.push_str(&format!("\ntype A{i} = (A{below}) -> A{below}\n"));
        text.push_str(&format!("\ntype B{i} = (A{below}) -> B{below}\n"));
    }
    let broken = |one: &str, other: &str| {
        let [one, other] = [one, other].map(|ty| format!("fn f(x: {ty}) -> str"));
        let two = file("prelude t", &[&one, &other]);
        broken(&[("wide.sig", &text), ("t.sig", &two)]).is_some()
    };
    assert!(!broken("A39", "str"));
    assert!(!broken("A5", "B5"));
    assert!(!broken("A39", "B39"));
    assert!(broken("B39", "(A38) -> B38"));
}

#[test]
fn a_type_of_the_library_is_its_name_and_its_arguments() {
    assert!(differ("(x: Reel) -> str", "(x: Snapped) -> str"));
    assert!(differ("(x: Knot) -> str", "(x: Fibre) -> str"));
    assert!(differ("(x: Bobbin<int>) -> str", "(x: Bobbin<str>) -> str"));
    assert!(!differ(
        "(x: Bobbin<int>) -> str",
        "(x: Bobbin<Count>) -> str"
    ));
    assert!(differ("(x: stream<int>) -> str", "(x: query<int>) -> str"));
    assert!(differ("(x: id<Yarn>) -> str", "(x: id<Reel>) -> str"));
}

#[test]
fn function_types_compare_by_their_parts() {
    assert!(!differ(
        "<T>(f: (T) -> int) -> str",
        "<K>(f: (K) -> int) -> str"
    ));
    assert!(differ("(f: (str) -> int) -> str", "(f: () -> int) -> str"));
    assert!(differ("(f: () -> int) -> str", "(f: () -> str) -> str"));
    assert!(!differ("(f: (() -> int)) -> str", "(f: () -> int) -> str"));
    assert!(differ("(f: (() -> int)?) -> str", "(f: () -> int?) -> str"));
}

#[test]
fn projections_compare_by_what_they_take() {
    assert!(!differ(
        "(x: Yarn.{ colour }) -> str",
        "(x: Yarn.{ colour }) -> int"
    ));
    assert!(!differ(
        "(x: Yarn.{ colour, length }) -> str",
        "(x: Yarn.{ length, colour }) -> int"
    ));
    assert!(differ(
        "(x: Yarn.{ colour }) -> str",
        "(x: Yarn.{ length }) -> str"
    ));
}

#[test]
fn a_type_argument_is_equal_to_another_and_to_nothing_else() {
    assert!(!differ(
        "<T>(t: type<T>) -> T",
        "<K>(k: type<K>, x: str) -> K"
    ));
    assert!(!differ(
        "<T, K>(t: type<K>) -> T",
        "<T, K>(t: type<T>) -> T"
    ));
    assert!(differ("<T>(t: type<T>) -> T", "<T>(t: T) -> T"));
    assert!(differ("<T>(t: type<T>) -> T", "(t: Reel) -> str"));
}

#[test]
fn a_job_and_contexts_are_equal_to_their_own_form_only() {
    assert!(!differ("(j: job) -> void", "(k: job, ...job) -> void"));
    assert!(differ("(j: job) -> void", "<T>(t: type<T>) -> T"));
    assert!(differ("(j: job) -> void", "(j: str) -> void"));
    assert!(!differ(
        "(...context) -> void",
        "(...context, body: () -> void) -> void"
    ));
    assert!(differ("(...context) -> void", "(j: job) -> void"));
}

// ── The scope is the namespace ──────────────────────────────────────────────

#[test]
fn the_whole_prelude_is_one_namespace() {
    let one = file("prelude a", &["fn f(x: str) -> str"]);
    let other = file("prelude b", &["fn g(x: str) -> str", "fn f(y: str) -> int"]);
    assert_eq!(
        broken(&[("a.sig", &one), ("b.sig", &other)]),
        Some([("b.sig".to_owned(), 8, 4), ("a.sig".to_owned(), 3, 4)])
    );
    // Given in the other order, the parts are still compared by name of file.
    assert_eq!(
        broken(&[("b.sig", &other), ("a.sig", &one)]),
        Some([("b.sig".to_owned(), 8, 4), ("a.sig".to_owned(), 3, 4)])
    );
}

#[test]
fn each_module_is_its_own_namespace() {
    let prelude = file("prelude a", &["fn f(x: str) -> str"]);
    let one = file("module std.one", &["fn f(x: str) -> str"]);
    let two = file("module std.two", &["fn f(x: str) -> str"]);
    let files = [("a.sig", &*prelude), ("one.sig", &one), ("two.sig", &two)];
    assert_eq!(broken(&files), None);
    let twice = file(
        "module std.two",
        &["fn f(x: str) -> str", "fn f(y: str) -> str"],
    );
    let files = [("a.sig", &*prelude), ("one.sig", &one), ("two.sig", &twice)];
    assert_eq!(
        broken(&files),
        Some([("two.sig".to_owned(), 8, 4), ("two.sig".to_owned(), 3, 4)])
    );
}

#[test]
fn the_owner_is_a_part_of_the_name() {
    let text = file(
        "prelude a",
        &[
            "fn f(x: str) -> str",
            "fn Reel.f(x: str) -> str",
            "fn Yarn.f(x: str) -> str",
        ],
    );
    assert_eq!(broken(&[("a.sig", &text), ("types.sig", TYPES)]), None);
    let text = file(
        "prelude a",
        &["fn Reel.f(x: str) -> str", "fn Reel.f(y: str) -> str"],
    );
    let at = |line| ("a.sig".to_owned(), line, 4);
    assert_eq!(
        broken(&[("a.sig", &text), ("types.sig", TYPES)]),
        Some([at(8), at(3)])
    );
}

#[test]
fn the_first_later_function_in_the_order_of_the_library_is_reported() {
    let text = file(
        "prelude a",
        &[
            "fn g(x: str) -> str",
            "fn f(x: str) -> str",
            "fn f(x: int) -> str",
            "fn f(y: int) -> str",
            "fn g(y: str) -> str",
        ],
    );
    let at = |line| ("a.sig".to_owned(), line, 4);
    assert_eq!(broken(&[("a.sig", &text)]), Some([at(18), at(13)]));
}

#[test]
fn a_type_is_nullable_once() {
    let differ = kin_differ;
    assert!(!differ("(x: (Base?)?) -> str", "(x: Base?) -> str"));
    assert!(!differ("(x: Base?) -> str", "(x: ((Base?)?)?) -> str"));
    assert!(differ("(x: (Base?)?) -> str", "(x: Base) -> str"));
    // `b` is nullable in one of the two only, whatever stands beside it.
    assert!(differ(
        "(x: { a: (Base?)?, b: Base?, c: (Base?)? }) -> str",
        "(x: { a: Base?, b: Base, c: Base? }) -> str"
    ));
}

#[test]
fn what_nothing_declares_is_itself() {
    // The checker reports the name and the argument that is not there.
    let differ = kin_differ;
    assert!(!differ("(x: Nothing) -> str", "(x: Nothing) -> int"));
    assert!(differ("(x: Nothing) -> str", "(x: Nobody) -> str"));
    assert!(differ(
        "(x: Both<Base>) -> str",
        "(x: Both<Base, Base>) -> str"
    ));
}

#[test]
fn each_of_many_functions_is_compared_with_every_earlier_one() {
    let at = |line| ("a.sig".to_owned(), line, 4);
    // Only the first and the last are alike, then only two in the middle.
    let text = file(
        "prelude a",
        &[
            "fn f(x: int) -> int",
            "fn f(x: str) -> int",
            "fn f(x: int, z: int) -> int",
        ],
    );
    assert_eq!(broken(&[("a.sig", &text)]), Some([at(13), at(3)]));
    let text = file(
        "prelude a",
        &[
            "fn f(x: int) -> int",
            "fn f(x: str) -> int",
            "fn f(x: bytes) -> int",
            "fn f(y: str) -> int",
            "fn f(x: json) -> int",
        ],
    );
    assert_eq!(broken(&[("a.sig", &text)]), Some([at(18), at(8)]));
    let text = text.replace("fn f(y: str)", "fn f(y: html)");
    assert_eq!(broken(&[("a.sig", &text)]), None);
}

#[test]
fn a_signature_that_cannot_be_read_is_reported_as_it_is() {
    let text = file(
        "prelude a",
        &["fn f(x: str) -> str", "fn f(x: strr) -> str"],
    );
    let library = library(&[("a.sig", &text)]);
    let error = check_overloads(&library).unwrap_err();
    assert!(matches!(error.kind(), K::Syntax { .. }), "{error}");
    assert_eq!((error.line(), error.column()), (8, 9));
    // One that shares its name with no other is not read.
    let text = file("prelude a", &["fn f(x: strr) -> str"]);
    let library = super::support::library(&[("a.sig", &text)]);
    assert_eq!(check_overloads(&library), Ok(()));
}
