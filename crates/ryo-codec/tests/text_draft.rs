//! The second step: records with their defaults and invariants, over a host
//! whose functions answer as they are told.

#![forbid(unsafe_code)]

mod form_support;

use std::future::Future;
use std::task::{Context, Waker};

use form_support::*;
use ryo_codec::form::{self, Pairs};
use ryo_codec::text::{
    Code, Detail, Draft, Findings, Image, NodeId, PartId, Position, Problem, Problems, Program,
    Shape, Step,
};
use ryo_plan::codec::Boundary;
use ryo_plan::id::FuncId;
use ryo_rt::abi::{Failure, Value};
use ryo_rt::layout::{Scalar, Word};

/// `Outer { a = f3(), inner: Inner, b = f4() }` with the invariants `f5` and
/// `f6`, and `Inner { x = f0(), y = f1() }` with the invariant `f2`.
fn nested() -> World {
    let inner = decl(
        "Inner",
        [computed("x", T::Int, 0), computed("y", T::Int, 1)],
    );
    let outer = decl(
        "Outer",
        [
            computed("a", T::Int, 3),
            req("inner", T::rec("Inner")),
            computed("b", T::Int, 4),
        ],
    );
    let decls = vec![
        inner.require(2, "inner"),
        outer.require(5, "outer").require(6, "outer too"),
    ];
    let functions = vec![
        (None, T::Int),
        (None, T::Int),
        (Some(T::rec("Inner")), T::Bool),
        (None, T::Int),
        (None, T::Int),
        (Some(T::rec("Outer")), T::Bool),
        (Some(T::rec("Outer")), T::Bool),
    ];
    let mut world = World::new(decls, &[T::rec("Outer")], functions);
    for (i, n) in [(0, 10), (1, 11), (3, 13), (4, 14)] {
        world = world.answers(i, [int(n)]);
    }
    world
        .answers(2, [yes()])
        .answers(5, [yes()])
        .answers(6, [yes()])
}

#[test]
fn records_are_finished_inner_before_outer() {
    let got = read(&nested(), 0, BODY, "");
    assert_eq!(got.good(), "{a: 13, inner: {x: 10, y: 11}, b: 14}");
    // Defaults in the order of the fields, and then the invariants.
    assert_eq!(got.calls, [0, 1, 2, 3, 4, 5, 6]);
}

#[test]
fn a_default_is_computed_only_for_what_is_absent() {
    let got = read(&nested(), 0, BODY, "inner.x=1&b=2");
    assert_eq!(got.good(), "{a: 13, inner: {x: 1, y: 11}, b: 2}");
    assert_eq!(got.calls, [1, 2, 3, 5, 6]);
}

#[test]
fn constants_come_before_what_is_computed() {
    let r = decl(
        "R",
        [
            computed("a", T::Int, 0),
            constant("b", T::Str, 0),
            constant("c", T::Int.null(), 1),
        ],
    );
    let world = World::new(vec![r], &[T::rec("R")], vec![(None, T::Int)])
        .answers(0, [int(1)])
        .constants([Answer::Str("text"), Answer::Null]);
    assert_eq!(
        read(&world, 0, BODY, "").good(),
        r#"{a: 1, b: "text", c: null}"#
    );
}

#[test]
fn a_default_is_not_checked_again() {
    let ty = T::Int.with([within(1, 9)]);
    let r = decl("R", [constant("a", ty.clone(), 0), computed("b", ty, 0)]);
    let world = World::new(vec![r], &[T::rec("R")], vec![(None, T::Int)])
        .answers(0, [int(-2)])
        .constants([int(-1)]);
    assert_eq!(read(&world, 0, BODY, "").good(), "{a: -1, b: -2}");
    assert_eq!(read(&world, 0, BODY, "a=-1").codes(), [("a", "range")]);
}

#[test]
fn every_invariant_of_a_record_is_tested() {
    let world = nested().answers(5, [no()]).answers(6, [no()]);
    let got = read(&world, 0, BODY, "");
    let expected = [
        (String::new(), "require", "outer".to_owned()),
        (String::new(), "require", "outer too".to_owned()),
    ];
    assert_eq!(got.problems, expected);
    assert_eq!(got.value, None);
    // Each problem has the place of its check, which orders them.
    with_program(&world, world.root(0), |cx, image, _, program| {
        let finished = complete(cx, image, whole(program), Problems::new()).unwrap();
        let mut problems = finished.problems;
        let problem = |check, message| {
            Problem::new(Position::whole(0), Code::Require)
                .of_check(check)
                .with(Detail::Message(message))
        };
        assert_eq!(
            problems.in_order(),
            [problem(0, "outer"), problem(1, "outer too")]
        );
    });
}

#[test]
fn a_failed_invariant_makes_its_record_a_problem() {
    let got = read(&nested().answers(2, [no()]), 0, BODY, "");
    assert_eq!(
        got.problems,
        [(String::new(), "require", "inner".to_owned())]
    );
    // Neither the defaults nor the invariants of those around it.
    assert_eq!(got.calls, [0, 1, 2]);
}

/// `All { n: int, list: [Item], plain: Plain, x = f1() }`: an `Item { n: int,
/// d = f2() }` has the invariant `f0`, `Plain { y = f3() }` and `All` have
/// none.
fn siblings() -> World {
    let item = decl("Item", [req("n", T::Int), computed("d", T::Int, 2)]).require(0, "item");
    let plain = decl("Plain", [computed("y", T::Int, 3)]);
    let all = decl(
        "All",
        [
            req("n", T::Int),
            req("list", T::rec("Item").list()),
            req("plain", T::rec("Plain")),
            computed("x", T::Int, 1),
        ],
    );
    let functions = vec![
        (Some(T::rec("Item")), T::Bool),
        (None, T::Int),
        (None, T::Int),
        (None, T::Int),
    ];
    let world = World::new(vec![item, plain, all], &[T::rec("All")], functions);
    world
        .answers(0, [yes()])
        .answers(1, [int(1)])
        .answers(2, [int(2)])
        .answers(3, [int(3)])
}

#[test]
fn after_a_problem_only_sound_records_with_an_invariant_are_tested() {
    let text = "list.0.n=1&list.1.n=x&list.2.n=3";
    let got = read(&siblings().answers(0, [yes(), no()]), 0, BODY, text);
    let expected = [("n", "required"), ("list.1.n", "type"), ("", "require")];
    assert_eq!(got.codes(), expected);
    // Each with its default first; that of the broken element, of `Plain`
    // and of the whole are not asked for.
    assert_eq!(got.calls, [2, 0, 2, 0]);
}

#[test]
fn no_code_runs_after_a_problem_where_no_invariant_is() {
    let got = read(&siblings(), 0, BODY, "list.0.n=x");
    assert_eq!(got.codes(), [("n", "required"), ("list.0.n", "type")]);
    assert_eq!(got.calls, []);
}

#[test]
fn a_draft_with_a_problem_inside_is_broken_though_nobody_tells_of_it() {
    let world = siblings();
    for (text, calls) in [
        // `Plain` is sound and has no invariant, so nobody needs it.
        ("n=x&list.0.n=1", vec![2, 0]),
        ("n=1&list.0.n=x", vec![]),
        ("n=1", vec![]),
    ] {
        with_program(&world, world.root(0), |cx, image, called, program| {
            let pairs = Pairs::strict(text.as_bytes()).unwrap();
            let mut findings = Findings::new();
            let read = form::read(cx, program, BODY, &pairs, &mut |_| None, &mut findings);
            assert_eq!(findings.problems.len(), 1);
            let draft = read.unwrap().unwrap();
            let finished = complete(cx, image, draft, Problems::new()).unwrap();
            assert!(finished.value.is_none() && finished.problems.is_empty());
            let called: Vec<u32> = called.borrow().iter().map(|c| c.0).collect();
            assert_eq!(called, calls, "{text}");
        });
    }
}

#[test]
fn an_invariant_that_fails_is_a_problem_like_any_other() {
    let got = read(
        &siblings().answers(0, [no(), yes()]),
        0,
        BODY,
        "n=1&list.0.n=1&list.1.n=2",
    );
    assert_eq!(got.codes(), [("", "require")]);
    // The next element is still tested; `Plain` and the whole have no value.
    assert_eq!(got.calls, [2, 0, 2, 0]);
}

#[test]
fn an_invariant_sees_a_record_whose_parts_are_there() {
    // An `Outer` with an invariant around an `Inner` without one, beside a
    // problem: the inner record is made too, with its default.
    let inner = decl("Inner", [computed("x", T::Int, 0)]);
    let outer = decl("Outer", [req("inner", T::rec("Inner"))]).require(1, "outer");
    let all = decl("All", [req("n", T::Int), req("outer", T::rec("Outer"))]);
    let functions = vec![(None, T::Int), (Some(T::rec("Outer")), T::Bool)];
    let world = World::new(vec![inner, outer, all], &[T::rec("All")], functions)
        .answers(0, [int(5)])
        .answers(1, [no()]);
    let got = read(&world, 0, BODY, "n=x");
    assert_eq!(got.codes(), [("n", "type"), ("", "require")]);
    assert_eq!(got.calls, [0, 1]);
}

#[test]
fn the_problems_of_other_inputs_count_too() {
    let world = nested();
    with_program(&world, world.root(0), |cx, image, calls, program| {
        let mut problems = Problems::new();
        problems.add(Problem::new(Position::named(0, "page"), Code::Type));
        let draft = whole(program);
        let finished = complete(cx, image, draft, problems).unwrap();
        assert!(finished.value.is_none());
        assert_eq!(finished.problems.len(), 1);
        // The records have invariants, so they are finished and tested.
        assert_eq!(calls.borrow().len(), 7);
    });
}

/// The draft of an `Outer` with nothing given.
fn whole(program: &Program) -> Draft<'_> {
    let mut draft = Draft::new(program, Boundary::Body);
    let root = program.root();
    let inner = field(program, root, "inner");
    let place = Position::whole(0);
    let (x, y) = (draft.default(), draft.default());
    let at = place.clone();
    let inner = draft.record(inner, &[x, y], false, || at.field(1, "inner"));
    let (a, b) = (draft.default(), draft.default());
    draft.record(root, &[a, inner, b], false, || place);
    draft
}

/// The node of a field.
fn field(program: &Program, record: NodeId, name: &str) -> NodeId {
    let Shape::Record(fields) = program[record].shape else {
        panic!("no record")
    };
    let fields = &program[fields];
    fields.list[fields.find(name).unwrap()].node
}

#[test]
fn a_test_is_given_the_finished_record() {
    let world = nested();
    with_program(&world, world.root(0), |cx, image, calls, program| {
        let finished = complete(cx, image, whole(program), Problems::new()).unwrap();
        let Some(Value::Obj(outer)) = finished.value else {
            panic!("no record")
        };
        let inner = outer.own_field(1).unwrap();
        let calls = calls.borrow();
        let args = |i: usize| -> &[Word] { &calls[i].1 };
        assert_eq!((calls[2].0, args(2)), (2, &[inner.val().word()][..]));
        assert_eq!((calls[5].0, args(5)), (5, &[outer.val().word()][..]));
        assert_eq!((calls[6].0, args(6)), (6, &[outer.val().word()][..]));
        assert!(calls[0].1.is_empty(), "a default takes nothing");
        drop(calls);
    });
}

#[test]
fn a_default_or_a_test_that_fails_ends_the_reading() {
    for function in 0..7 {
        for waits in [None, Some(0), Some(3)] {
            for (failure, shown) in [
                (Answer::Fault("it broke"), "it broke"),
                (Answer::Signal, "Signal(Cancel)"),
            ] {
                let answer = match waits {
                    None => failure,
                    Some(n) => Answer::After(n, Box::new(failure)),
                };
                let got = read(&nested().answers(function, [answer]), 0, BODY, "");
                assert_eq!(got.refused.as_deref(), Some(shown), "{function} {waits:?}");
                assert_eq!((got.value, got.problems.len()), (None, 0));
                // Nothing runs after it.
                assert_eq!(got.calls, (0..=function).collect::<Vec<_>>());
            }
        }
    }
}

#[test]
fn what_waits_goes_on_where_it_was() {
    let after = |n, answer| [Answer::After(n, Box::new(answer))];
    let mut world = nested();
    for (i, n) in [(0, 10), (1, 11), (3, 13), (4, 14)] {
        world = world.answers(i, after(i, int(n)));
    }
    let world = world
        .answers(2, after(5, yes()))
        .answers(5, after(0, yes()));
    let got = read(&world, 0, BODY, "");
    assert_eq!(got.good(), "{a: 13, inner: {x: 10, y: 11}, b: 14}");
    assert_eq!(got.calls, [0, 1, 2, 3, 4, 5, 6]);
    let got = read(&world.answers(6, after(2, no())), 0, BODY, "");
    assert_eq!(got.codes(), [("", "require")]);
}

#[test]
fn what_waits_owns_what_it_holds() {
    let world = nested().answers(5, [Answer::After(1, Box::new(yes()))]);
    // `with_program` finds what is not given back.
    with_program(&world, world.root(0), |cx, image, _, program| {
        let Step::Waiting(pending) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        drop(pending);
        let Step::Waiting(pending) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        // Neither the context nor the image is lent while it waits.
        let wait = Box::pin(pending.wait());
        let Step::Waiting(other) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        let next = finish(wait);
        drop(other);
        assert!(matches!(next.go_on(cx, image), Step::Done(f) if f.value.is_some()));
        let Step::Waiting(pending) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        drop(finish(pending.wait()));
    });
}

#[test]
fn what_waits_holds_the_function_that_it_called() {
    let world = nested().answers(5, [Answer::After(1, Box::new(yes()))]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        // An image may give a function away with its last count.
        let counts = || image.function(FuncId(5)).unwrap().val().count();
        let before = counts();
        let Step::Waiting(pending) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        assert_eq!(counts(), before + 1);
        let next = finish(pending.wait());
        assert_eq!(counts(), before + 1);
        assert!(matches!(next.go_on(cx, image), Step::Done(_)));
        assert_eq!(counts(), before);
    });
}

#[test]
fn what_waits_can_be_given_up_at_every_wait() {
    // Every default and every invariant waits once. `with_program` finds what
    // is not given back.
    let slow = |answer| [Answer::After(1, Box::new(answer))];
    let mut world = nested();
    for (i, n) in [(0, 10), (1, 11), (3, 13), (4, 14)] {
        world = world.answers(i, slow(int(n)));
    }
    for i in [2, 5, 6] {
        world = world.answers(i, slow(yes()));
    }
    // With a problem elsewhere the records are finished for their invariants.
    for problem in [false, true] {
        for given_up in 0..7 {
            for how in 0..3 {
                with_program(&world, world.root(0), |cx, image, calls, program| {
                    let mut problems = Problems::new();
                    if problem {
                        problems.add(Problem::new(Position::named(1, "id"), Code::Type));
                    }
                    let mut step = whole(program).finish(cx, image, problems);
                    for wait in 0..=given_up {
                        let Step::Waiting(pending) = step else {
                            panic!("it does not wait")
                        };
                        assert_eq!(calls.borrow().len(), wait + 1);
                        if wait < given_up {
                            step = finish(pending.wait()).go_on(cx, image);
                            continue;
                        }
                        match how {
                            0 => drop(pending),
                            1 => {
                                // In the middle of the wait.
                                let mut wait = Box::pin(pending.wait());
                                let mut waker = Context::from_waker(Waker::noop());
                                assert!(wait.as_mut().poll(&mut waker).is_pending());
                            }
                            _ => drop(finish(pending.wait())),
                        }
                        break;
                    }
                });
            }
        }
    }
}

#[test]
fn a_part_without_a_value_can_stand_in_many_places() {
    let r = decl(
        "R",
        [
            req("a", T::Int.null()),
            opt("b", T::Int.null()),
            constant("c", T::Int, 0),
            opt("d", T::Int),
            req("e", T::Int.null()),
            computed("f", T::Int, 0),
            constant("g", T::Int, 1),
        ],
    );
    let roots = [T::rec("R"), T::Int.null()];
    let world = World::new(vec![r], &roots, vec![(None, T::Int)])
        .constants([int(1), int(2)])
        .answers(0, [int(3)]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        let mut draft = Draft::new(program, Boundary::Body);
        let (null, absent, default) = (draft.null(), draft.absent(), draft.default());
        let parts = [null, null, default, absent, null, default, default];
        draft.record(program.root(), &parts, false, || Position::whole(0));
        let finished = complete(cx, image, draft, Problems::new()).unwrap();
        assert_eq!(
            outcome(finished).good(),
            "{a: null, b: null, c: 1, d: absent, e: null, f: 3, g: 2}"
        );
    });
    // The whole is what was added last, also if it is there already.
    with_program(&world, world.root(1), |cx, image, _, program| {
        let mut draft = Draft::new(program, Boundary::Body);
        draft.null();
        draft.scalar(Scalar::Int(1));
        draft.null();
        let finished = complete(cx, image, draft, Problems::new()).unwrap();
        assert_eq!(outcome(finished).good(), "null");
    });
}

#[test]
fn an_answer_of_another_type_is_a_fault() {
    // The host refuses one that does not fit the function's type, and the
    // record one that does not fit its field.
    let r = decl("R", [computed("a", T::Int, 0)]).require(1, "no");
    let functions = |test| vec![(None, T::Str), (Some(T::rec("R")), test)];
    let world = World::new(vec![r.clone()], &[T::rec("R")], functions(T::Bool))
        .answers(0, [Answer::Str("text")])
        .answers(1, [yes()]);
    assert!(read(&world, 0, BODY, "").refused.is_some());
    let world = World::new(vec![r], &[T::rec("R")], functions(T::Int)).answers(1, [int(1)]);
    let refused = read(&world, 0, BODY, "a=1").refused;
    assert!(refused.is_some_and(|m| m.contains("gave no `bool`")));
}

#[test]
fn what_the_image_does_not_have_is_a_fault() {
    let r = |f| decl("R", [f]);
    let world = World::new(vec![r(constant("a", T::Int, 3))], &[T::rec("R")], vec![]);
    let refused = read(&world, 0, BODY, "").refused;
    assert!(refused.is_some_and(|m| m.contains("no constant 3")));
    let world = World::new(vec![r(computed("a", T::Int, 4))], &[T::rec("R")], vec![]);
    let refused = read(&world, 0, BODY, "").refused;
    assert!(refused.is_some_and(|m| m.contains("no function 4")));
    // Where nobody needs it, nobody asks.
    assert_eq!(read(&world, 0, BODY, "a=1").good(), "{a: 1}");
}

#[test]
fn parts_can_be_put_in_as_they_arrive() {
    // As the members of a JSON object do: `b` first, then `a`.
    let r = decl(
        "R",
        [req("a", T::Int), opt("b", T::Str), req("c", T::Bool.null())],
    );
    let world = World::new(vec![r], &[T::rec("R")], vec![]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        let mut draft = Draft::new(program, Boundary::Body);
        let b = draft.object(ryo_rt::text::value::new_str(cx, "b").unwrap());
        let c = draft.null();
        let a = draft.scalar(Scalar::Int(1));
        draft.record(program.root(), &[a, b, c], false, || Position::whole(0));
        assert_eq!(format!("{draft:?}"), "Draft(4 parts)");
        let finished = complete(cx, image, draft, Problems::new()).unwrap();
        assert_eq!(outcome(finished).good(), r#"{a: 1, b: "b", c: null}"#);
    });
}

#[test]
fn maps_and_cases_are_made_too() {
    // For the decoder of JSON.
    let sum = decl(
        "E",
        [req("one", T::Int), req("two", T::Map(Box::new(T::Int)))],
    )
    .sum();
    let r = decl("R", [req("e", T::Sum("E".into()))]);
    let world = World::new(vec![sum, r], &[T::rec("R")], vec![]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        let node = field(program, program.root(), "e");
        let Shape::Enum(cases) = &program[node].shape else {
            panic!("no enum")
        };
        assert_eq!((&*cases[0].0, &*cases[1].0), ("one", "two"));
        let map = program[cases[1].1].list[0].node;
        let mut draft = Draft::new(program, Boundary::Body);
        let mut entries: Vec<PartId> = Vec::new();
        for (key, value) in [("b", 1), ("a", 2), ("b", 3)] {
            let key = ryo_rt::text::value::new_str(cx, key).unwrap();
            entries.push(draft.object(key));
            entries.push(draft.scalar(Scalar::Int(value)));
        }
        let map = draft.map(map, &entries, false);
        let case = draft.case(node, 1, &[map], false);
        draft.record(program.root(), &[case], false, || Position::whole(0));
        let finished = complete(cx, image, draft, Problems::new()).unwrap();
        let shown = outcome(finished);
        // Two entries: the later value of a key counts.
        assert!(shown.good().starts_with("{e: {value: map["));
        assert!(shown.good().contains("\"b\": 3") && shown.good().contains("\"a\": 2"));
        assert!(!shown.good().contains(": 1"));
    });
}

#[test]
fn the_whole_can_be_a_value_without_parts() {
    let world = World::new(vec![], &[T::Int.null()], vec![]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        type Make = for<'r> fn(&mut Draft<'r>) -> PartId;
        let cases: [(Make, Option<&str>); 3] = [
            (|d| d.scalar(Scalar::Int(1)), Some("1")),
            (|d| d.null(), Some("null")),
            (|d| d.bad(), None),
        ];
        for (make, value) in cases {
            let mut draft = Draft::new(program, Boundary::Body);
            make(&mut draft);
            let finished = complete(cx, image, draft, Problems::new()).unwrap();
            assert_eq!(finished.value.map(|v| show_value(&v)).as_deref(), value);
        }
        // Nothing stands for a value that is absent as a whole.
        for absent in [true, false] {
            let mut draft = Draft::new(program, Boundary::Body);
            if absent {
                draft.absent()
            } else {
                draft.default()
            };
            let failed = complete(cx, image, draft, Problems::new());
            assert!(matches!(failed, Err(Failure::Fault(_))));
        }
    });
}

#[test]
fn a_draft_that_does_not_fit_its_program_is_a_fault() {
    let world = nested();
    with_program(&world, world.root(0), |cx, image, _, program| {
        // A field too few, and an absent one that has to be there.
        for parts in [1, 3] {
            let mut draft = Draft::new(program, Boundary::Body);
            let parts: Vec<PartId> = (0..parts).map(|_| draft.absent()).collect();
            draft.record(program.root(), &parts, false, || Position::whole(0));
            let failed = complete(cx, image, draft, Problems::new());
            assert!(matches!(failed, Err(Failure::Fault(_))));
        }
    });
}

#[test]
fn a_boundary_without_checks_tests_no_invariant() {
    let world = nested();
    with_program(&world, world.root(0), |cx, image, calls, program| {
        let mut draft = Draft::new(program, Boundary::Row);
        let inner = field(program, program.root(), "inner");
        let one = |draft: &mut Draft<'_>| draft.scalar(Scalar::Int(1));
        let parts = [one(&mut draft), one(&mut draft)];
        let inner = draft.record(inner, &parts, false, || panic!("no position is needed"));
        let parts = [one(&mut draft), inner, one(&mut draft)];
        draft.record(program.root(), &parts, false, || {
            panic!("no position is needed")
        });
        let finished = complete(cx, image, draft, Problems::new()).unwrap();
        assert!(finished.value.is_some());
        assert!(calls.borrow().is_empty());
    });
}

#[test]
fn a_draft_can_be_nested_deeply() {
    let r = decl("R", [opt("next", T::rec("R"))]);
    let world = World::new(vec![r], &[T::rec("R")], vec![]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        let node = field(program, program.root(), "next");
        for wrong in [false, true] {
            let mut draft = Draft::new(program, Boundary::Body);
            let mut part = if wrong { draft.bad() } else { draft.absent() };
            for _ in 0..100_000 {
                part = draft.record(node, &[part], false, || Position::whole(0));
            }
            let finished = complete(cx, image, draft, Problems::new()).unwrap();
            assert_eq!(finished.value.is_some(), !wrong);
        }
    });
}

#[test]
fn what_is_waited_for_shows_nothing() {
    let world = nested().answers(0, [Answer::After(0, Box::new(int(1)))]);
    with_program(&world, world.root(0), |cx, image, _, program| {
        let Step::Waiting(pending) = whole(program).finish(cx, image, Problems::new()) else {
            panic!("it does not wait")
        };
        assert_eq!(format!("{pending:?}"), "Pending(..)");
        assert_eq!(format!("{:?}", finish(pending.wait())), "Next(..)");
    });
    assert!(Findings::new().ids.is_empty());
}
