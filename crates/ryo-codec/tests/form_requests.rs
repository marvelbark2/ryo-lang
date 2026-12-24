//! Requests with more than one input: a query string whose keys are inputs of
//! their own, and a body (§12.4), read into one [`Findings`] (§12.5(7)).

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use ryo_codec::form::{self, Keys, Pairs, Place};
use ryo_codec::text::{Findings, Problems, Program};
use ryo_plan::codec::Boundary;

const NAMES: [&str; 3] = ["port", "day", "gifts"];

/// `port`, `day` and `gifts` in the query string, and then the body.
fn world() -> World {
    let order = [
        req("name", T::Str.with([count(1, None)])),
        req("boxes", T::Int.with([within(1, 9)])),
        req("port", T::Int.null()),
    ];
    let port = T::Int.with([within(1, 99)]);
    let roots = [port, T::Date.null(), T::Str.list().null(), T::rec("Order")];
    World::new(vec![decl("Order", order)], &roots, vec![])
}

fn place(input: usize) -> Place<'static> {
    let (boundary, keys) = match NAMES.get(input) {
        Some(name) => {
            let default = false;
            (Boundary::Query, Keys::Named { name, default })
        }
        None => (Boundary::Form, Keys::Fields),
    };
    Place {
        input: input as u32,
        boundary,
        keys,
    }
}

/// Reads the inputs in this order and finishes them in that of their numbers:
/// the values, or else the field and the code of each problem.
fn answer((query, body): (&str, &str), order: [usize; 4]) -> String {
    let world = world();
    let programs: Vec<Program> = (0..4)
        .map(|n| world.program(world.root(n)).unwrap())
        .collect();
    let query = Pairs::strict(query.as_bytes()).unwrap();
    let body = Pairs::strict(body.as_bytes()).unwrap();
    within_region_of(&world, &programs, |cx, programs| {
        let mut findings = Findings::new();
        let mut drafts = Vec::new();
        for n in order {
            let pairs = if n < 3 { &query } else { &body };
            let program = &programs[n];
            let read = form::read(cx, program, place(n), pairs, &mut |_| None, &mut findings);
            drafts.push((n, read.unwrap().expect("no input has a default")));
        }
        drafts.sort_by_key(|(n, _)| *n);
        let mut problems = findings.problems;
        let mut values = Vec::new();
        for (_, draft) in drafts {
            // No input has a default or an invariant.
            let finished = complete(cx, &Plans(&world), draft, problems).unwrap();
            problems = finished.problems;
            values.extend(finished.value.as_ref().map(show_value));
        }
        if problems.is_empty() {
            return values.join(" ");
        }
        assert!(values.is_empty(), "a value beside a problem: {values:?}");
        let told = told(&mut problems);
        let one = |(field, code, _): &(String, &str, String)| format!("{field}:{code}");
        told.iter().map(one).collect::<Vec<_>>().join(" ")
    })
}

#[test]
fn a_request_has_one_answer_for_all_its_inputs_12_5_7() {
    let rows = [
        // All is well.
        (
            ("port=4&day=2024-05-31&gifts=a&gifts=b", "name=Ada&boxes=2"),
            r#"4 Date(Date(19874)) ["a", "b"] {name: "Ada", boxes: 2, port: null}"#,
        ),
        // Two of them may be absent.
        (
            ("port=4", "name=Ada&boxes=2"),
            r#"4 null null {name: "Ada", boxes: 2, port: null}"#,
        ),
        // A key is looked for in one place only, and one name in two places is
        // two keys.
        (
            ("port=4&name=Bob&boxes=x", "name=Ada&boxes=2&day=x&port=7"),
            r#"4 null null {name: "Ada", boxes: 2, port: 7}"#,
        ),
        (
            ("name=Ada&boxes=2", "port=4"),
            "port:required name:required boxes:required",
        ),
        // The last value of each place counts.
        (
            ("port=x&port=5", "boxes=0&boxes=3&name=&name=Ada"),
            r#"5 null null {name: "Ada", boxes: 3, port: null}"#,
        ),
        // The query string comes first, since its inputs are declared so.
        (
            ("port=x&day=soon", "boxes=y"),
            "port:type day:type name:required boxes:type",
        ),
        (
            ("port=100", "name=&boxes=10&port=z"),
            "port:range name:length boxes:range port:type",
        ),
        // One bad input is enough.
        (("port=4&day=x", "name=Ada&boxes=2"), "day:type"),
        (("port=4", "name=Ada&boxes=ten"), "boxes:type"),
        (("", ""), "port:required name:required boxes:required"),
    ];
    for (texts, expected) in rows {
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [2, 3, 0, 1]] {
            assert_eq!(answer(texts, order), expected, "{texts:?} {order:?}");
        }
    }
}

/// `Filter { page: int = f0(), word: str? }` with the invariant `f1` in the
/// query string, and `Order { name: str, code: int = f2() }` with the invariant
/// `f3` in the body.
fn defaults() -> World {
    let filter = decl("Filter", [computed("page", T::Int, 0), opt("word", T::Str)]);
    let order = decl("Order", [req("name", T::Str), computed("code", T::Int, 2)]);
    let functions = vec![
        (None, T::Int),
        (Some(T::rec("Filter")), T::Bool),
        (None, T::Int),
        (Some(T::rec("Order")), T::Bool),
    ];
    World::new(
        vec![filter.require(1, "filter"), order.require(3, "order")],
        &[T::rec("Filter"), T::rec("Order")],
        functions,
    )
    .answers(0, [int(10)])
    .answers(1, [yes()])
    .answers(2, [int(12)])
    .answers(3, [yes()])
}

/// The number, the boundary and the keys of the one and of the other.
const PLACES: [Place<'static>; 2] = [
    Place {
        input: 0,
        boundary: Boundary::Query,
        keys: Keys::Fields,
    },
    Place {
        input: 1,
        boundary: Boundary::Form,
        keys: Keys::Fields,
    },
];

/// What came of an input: its value, the codes that it had once it was
/// finished, and the functions that this called.
type Came = (Option<String>, Vec<&'static str>, Vec<u32>);

/// Reads both inputs into findings of their own, finishes each with the
/// problems of itself alone, and joins them all.
fn each_by_itself(world: &World, texts: [&str; 2]) -> ([Came; 2], Vec<String>) {
    let programs = [0, 1].map(|n| world.program(world.root(n)).unwrap());
    let pairs = texts.map(|text| Pairs::strict(text.as_bytes()).unwrap());
    with_programs(world, &programs, |cx, image, calls, programs| {
        let mut all = Problems::new();
        let came = [0, 1].map(|n| {
            let mut own = Findings::new();
            let (program, pairs) = (&programs[n], &pairs[n]);
            let read = form::read(cx, program, PLACES[n], pairs, &mut |_| None, &mut own);
            let draft = read.unwrap().unwrap();
            let before = calls.borrow().len();
            let mut finished = complete(cx, image, draft, own.problems).unwrap();
            let codes = told(&mut finished.problems).iter().map(|t| t.1).collect();
            all.append(finished.problems);
            let called = calls.borrow()[before..].iter().map(|c| c.0).collect();
            (finished.value.as_ref().map(show_value), codes, called)
        });
        let one = |(field, code, _): &(String, &str, String)| format!("{field}:{code}");
        (came, told(&mut all).iter().map(one).collect())
    })
}

/// A page that shows a rejected form gets the inputs that are sound.
#[test]
fn an_input_finished_by_itself_has_its_value_whatever_is_wrong_beside_it() {
    let filter: Came = (
        Some(r#"{page: 10, word: "a"}"#.to_owned()),
        vec![],
        vec![0, 1],
    );
    let order: Came = (
        Some(r#"{name: "Ada", code: 12}"#.to_owned()),
        vec![],
        vec![2, 3],
    );
    let world = defaults();
    let (came, all) = each_by_itself(&world, ["word=a", "name=Ada"]);
    assert_eq!(came, [filter.clone(), order.clone()]);
    assert!(all.is_empty());

    // Its default is computed and its invariant tested, though the other one
    // is broken, and for that one nothing runs.
    let broken: Came = (None, vec!["required", "type"], vec![]);
    let (came, all) = each_by_itself(&world, ["word=a", "code=x"]);
    assert_eq!(came, [filter, broken.clone()]);
    assert_eq!(all, ["name:required", "code:type"]);
    let (came, all) = each_by_itself(&world, ["page=x", "name=Ada"]);
    assert_eq!(came, [(None, vec!["type"], vec![]), order.clone()]);
    assert_eq!(all, ["page:type"]);

    // An invariant that fails is a problem of its own input alone. It joins the
    // others, and stands behind them, since it has no field (§24.6(4)).
    let refusing = defaults().answers(1, [no()]);
    let refused: Came = (None, vec!["require"], vec![0, 1]);
    let (came, all) = each_by_itself(&refusing, ["word=a", "name=Ada"]);
    assert_eq!(came, [refused.clone(), order]);
    assert_eq!(all, [":require"]);
    let (came, all) = each_by_itself(&refusing, ["word=a", "code=x"]);
    assert_eq!(came, [refused, broken]);
    assert_eq!(all, ["name:required", "code:type", ":require"]);
}

/// With the problems of all inputs none has a value beside a problem, and only
/// the invariant of the sound one is tested.
#[test]
fn an_input_finished_with_the_problems_of_all_has_no_value_beside_one() {
    let world = defaults();
    let programs = [0, 1].map(|n| world.program(world.root(n)).unwrap());
    let pairs = ["word=a", "code=x"].map(|text| Pairs::strict(text.as_bytes()).unwrap());
    with_programs(&world, &programs, |cx, image, calls, programs| {
        let mut all = Findings::new();
        let drafts = [0, 1].map(|n| {
            let (program, pairs) = (&programs[n], &pairs[n]);
            let read = form::read(cx, program, PLACES[n], pairs, &mut |_| None, &mut all);
            read.unwrap().unwrap()
        });
        let mut problems = all.problems;
        for draft in drafts {
            let finished = complete(cx, image, draft, problems).unwrap();
            assert!(finished.value.is_none());
            problems = finished.problems;
        }
        assert_eq!(problems.len(), 2);
        let called: Vec<u32> = calls.borrow().iter().map(|c| c.0).collect();
        assert_eq!(called, [0, 1]);
    });
}
