//! What the records of an input may have together, and the length of a path
//! that nobody writes.

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use proptest::prelude::*;
use ryo_codec::text::{
    Budget, Exceeded, Fields, MAX_FIELDS, MAX_PATHS, PathLen, Position, Program, Shape,
};

/// The program of a record with these fields.
fn record(names: &[&str]) -> Program {
    let fields: Vec<F> = names.iter().map(|n| opt(*n, T::Int)).collect();
    let world = World::new(vec![decl("R", fields)], &[T::rec("R")], vec![]);
    world.program(world.root(0)).unwrap()
}

fn fields(program: &Program) -> &Fields {
    let Shape::Record(fields) = program[program.root()].shape else {
        panic!("no record")
    };
    &program[fields]
}

/// The steps to a place: a name, and whether it is a field, an element, or a
/// member.
fn steps() -> impl Strategy<Value = Vec<(u8, String)>> {
    let step = prop_oneof![
        ("[a-zé]{0,5}").prop_map(|s| (0, s)),
        ("0|[1-9][0-9]{0,30}").prop_map(|s| (1, s)),
        // The key of a map can be any text, and none.
        ("[.a-z\u{1F600}]{0,9}").prop_map(|s| (2, s)),
    ];
    proptest::collection::vec(step, 0..12)
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn a_path_is_as_long_as_it_is_counted(
        name in proptest::option::of("[a-z]{0,4}"),
        steps in steps(),
    ) {
        let (mut position, mut len) = match &name {
            None => (Position::whole(0), PathLen::whole()),
            Some(name) => (Position::named(0, name), PathLen::named(name)),
        };
        prop_assert_eq!(len.bytes(), position.path().len());
        for (kind, name) in &steps {
            position = match kind {
                0 => position.field(0, name),
                1 => position.element(name),
                _ => position.member(0, name),
            };
            len = len.step(name);
            prop_assert_eq!(len.bytes(), position.path().len(), "{}", position.path());
        }
        // A record there pays for the path of each of its fields.
        let program = record(&["a", "bcd", "é"]);
        let paths = ["a", "bcd", "é"].map(|name| position.field(0, name).path().len());
        let paths: usize = paths.iter().sum();
        let (mut one, mut other) = (Budget::new(), Budget::new());
        prop_assert_eq!(one.record(len, fields(&program)), Ok(()));
        // What is left is as much, and not one more.
        let rest = "x".repeat(MAX_PATHS - paths);
        prop_assert_eq!(one.path(PathLen::named(&rest)), Ok(()));
        prop_assert_eq!(one.path(PathLen::named("x")), Err(Exceeded::Paths));
        prop_assert_eq!(other.path(PathLen::named(&rest)), Ok(()));
        prop_assert_eq!(other.record(len, fields(&program)), Ok(()));
    }
}

#[test]
fn a_budget_ends_at_its_limits() {
    let program = record(&["", "a"]);
    let two = fields(&program);
    // Fields, whose names are nearly nothing.
    let mut budget = Budget::new();
    for _ in 0..MAX_FIELDS / 2 {
        assert_eq!(budget.record(PathLen::whole(), two), Ok(()));
    }
    let more = budget.record(PathLen::whole(), two);
    assert_eq!(more, Err(Exceeded::Fields));

    // Paths: the two fields have the name before them, a point, and one letter.
    let name = |len: usize| "k".repeat(len);
    let half = MAX_PATHS / 2 - 1;
    let mut budget = Budget::new();
    let at = PathLen::whole().step(&name(half - 1));
    assert_eq!(budget.record(at, two), Ok(()));
    // 2 * half + 1 of 2 * half + 2 are gone.
    assert_eq!(budget.path(PathLen::whole()), Ok(()));
    assert_eq!(budget.path(PathLen::named("")), Ok(()));
    assert_eq!(budget.path(PathLen::named("k")), Ok(()));
    assert_eq!(budget.path(PathLen::named("k")), Err(Exceeded::Paths));
    let at = PathLen::whole().step(&name(half));
    assert_eq!(Budget::new().record(at, two), Err(Exceeded::Paths));

    // A record without fields costs nothing, wherever it is.
    let none = record(&[]);
    let long = PathLen::named(&name(MAX_PATHS + 1));
    assert_eq!(Budget::new().record(long, fields(&none)), Ok(()));
}

#[test]
fn a_length_beyond_all_numbers_is_too_long() {
    // More than a `u32` holds.
    let long = "k".repeat(1 << 20);
    let mut len = PathLen::whole();
    for _ in 0..10_000 {
        len = len.step(&long);
    }
    assert_eq!(len.bytes(), 10_000 * (1 << 20) + 9_999);
    let program = record(&["a", "b"]);
    let refused = Budget::new().record(len, fields(&program));
    assert_eq!(refused, Err(Exceeded::Paths));
}
