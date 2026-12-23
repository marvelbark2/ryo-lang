//! What is worked out from a plan and not written in it: the steps of a
//! request, the parts in which its inputs are bound, how many statements there
//! are, and what a boundary is.

use ryo_plan::codec::{Boundary, Format};
use ryo_plan::common::{Setting, Verb};
use ryo_plan::examples::names::{functions, lets};
use ryo_plan::examples::nursery;
use ryo_plan::route::{RoutePlan, Source, Stage};
use ryo_plan::statement::{Fragment, Piece};

/// The numbers of the steps. The lookup of an idempotent route is 0.
fn steps(route: &RoutePlan) -> Vec<u32> {
    route.stages().map(|s| s.step().unwrap_or(0)).collect()
}

#[test]
fn the_stages_of_the_routes() {
    let n = nursery();
    let of = |id| steps(n.plans.route(id).unwrap());
    assert_eq!(of(n.trees), [1, 2, 3, 5, 7, 8, 9, 11, 12, 13, 14]);
    let page = [1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
    assert_eq!(of(n.bed_page), page);
    let rename: Vec<u32> = (1..=14).collect();
    assert_eq!(of(n.rename), rename);
    assert_eq!(of(n.order), [1, 2, 3, 4, 7, 0, 8, 9, 12, 13, 14]);
    let live = n.plans.socket(n.live).unwrap();
    let live: Vec<_> = live.stages().map(|s| s.step().unwrap()).collect();
    assert_eq!(live, [1, 2, 3, 4, 5, 7]);
}

/// What is always there, and what each thing in a plan adds.
#[test]
fn a_stage_is_there_if_it_has_work() {
    let n = nursery();
    let mut route = n.plans.route(n.order).unwrap().clone();
    route.endpoint.inputs = [].into();
    route.endpoint.ids = [].into();
    route.endpoint.rate_limit = None;
    route.idempotent = false;
    route.verb = Verb::Get;
    let always = vec![1, 2, 3, 8, 9, 12, 13, 14];
    assert_eq!(steps(&route), always);

    let with = |step: u32| {
        let mut all = always.clone();
        all.push(step);
        all.sort_unstable();
        all
    };
    // A `get` that is not safe, and another method that is.
    for verb in [Verb::Post, Verb::Put, Verb::Patch, Verb::Delete] {
        let other = RoutePlan {
            verb,
            ..route.clone()
        };
        assert_eq!(steps(&other), with(4), "{verb:?}");
        let safe = RoutePlan {
            safe: true,
            ..other
        };
        assert!(steps(&safe).contains(&4), "{verb:?}");
    }
    let safe = RoutePlan {
        safe: true,
        ..route.clone()
    };
    assert_eq!(steps(&safe), with(11));
    let transaction = RoutePlan {
        transaction: true,
        ..route.clone()
    };
    assert_eq!(steps(&transaction), with(11));
}

/// Every method with every choice of what brings a stage or leaves one out,
/// of routes and of socket routes.
#[test]
fn the_stages_of_every_choice() {
    let n = nursery();
    // It has each of these things.
    let full = n.plans.route(n.rename).unwrap();
    let limit = n.plans.route(n.trees).unwrap().endpoint.rate_limit.clone();
    let ids = n.plans.route(n.trees).unwrap().endpoint.ids.clone();
    let verbs = [Verb::Get, Verb::Post, Verb::Put, Verb::Patch, Verb::Delete];
    for (choice, verb) in (0u32..1 << 9).flat_map(|c| verbs.map(|v| (c, v))) {
        let has = |bit: u32| choice >> bit & 1 == 1;
        let (guards, inputs, ids_too, uses) = (has(0), has(1), has(2), has(3));
        let (limited, keyed) = (has(4), has(5));
        let (safe, transaction, idempotent) = (has(6), has(7), has(8));
        let mut route = full.clone();
        route.verb = verb;
        (route.safe, route.transaction, route.idempotent) = (safe, transaction, idempotent);
        let e = &mut route.endpoint;
        if !guards {
            e.guards = [].into();
        }
        if !inputs {
            e.inputs = [].into();
        }
        e.ids = if ids_too { ids.clone() } else { [].into() };
        e.rate_limit = limit.clone().filter(|_| limited);
        if let Some(limit) = &mut e.rate_limit {
            limit.keyed = keyed;
        }
        if !uses {
            route.middleware = [].into();
        }

        let mut expected = vec![1, 2, 3];
        let mut when = |is: bool, step: u32| expected.extend(is.then_some(step));
        when(verb != Verb::Get, 4);
        when(guards || limited && keyed, 5);
        when(uses, 6);
        when(inputs || ids_too, 7);
        when(idempotent, 0);
        when(true, 8);
        when(true, 9);
        when(uses, 10);
        when(transaction || safe, 11);
        expected.extend([12, 13, 14]);
        assert_eq!(steps(&route), expected, "{verb:?}, {choice:#b}");

        let mut socket = n.plans.socket(n.live).unwrap().clone();
        socket.endpoint = route.endpoint.clone();
        let of_socket = socket.stages().map(|s| s.step().unwrap());
        let mut before: Vec<u32> = expected
            .into_iter()
            .take_while(|s| (1..8).contains(s))
            .collect();
        before.retain(|s| *s != 6);
        if verb == Verb::Get {
            before.insert(3, 4);
        }
        assert_eq!(of_socket.collect::<Vec<_>>(), before, "{choice:#b}");

        // Each has what belongs to it.
        for stage in route.stages() {
            match stage {
                Stage::Admit { rate_limit, .. } => {
                    assert_eq!(rate_limit.is_some(), limited && !keyed);
                }
                Stage::Origin { cors } => assert_eq!(cors, route.endpoint.cors),
                Stage::Guards {
                    guards: all,
                    rate_limit,
                } => {
                    assert_eq!(all, &*route.endpoint.guards);
                    assert_eq!(rate_limit.is_some(), limited && keyed);
                }
                Stage::Result { results, cache } => {
                    assert_eq!((results, cache), (&*route.results, route.cache));
                }
                Stage::Commit {
                    transaction: is,
                    isolation,
                } => {
                    assert_eq!((is, isolation), (transaction, route.isolation));
                }
                _ => {}
            }
        }
    }
}

/// The key of a limit can need what a guard found, so such a limit comes after
/// them. One without a key comes first.
#[test]
fn where_a_limit_is_counted() {
    let n = nursery();
    let limits = |id| {
        let route = n.plans.route(id).unwrap();
        let mut found = [None, None];
        for stage in route.stages() {
            match stage {
                Stage::Admit { rate_limit, .. } => found[0] = rate_limit.map(|l| l.value),
                Stage::Guards { rate_limit, .. } => found[1] = rate_limit.map(|l| l.value),
                _ => {}
            }
        }
        found
    };
    assert_eq!(limits(n.trees), [None, Some(lets::API_RATE)]);
    assert_eq!(limits(n.order), [Some(lets::ORDER_RATE), None]);

    // It is a step of its own right, without a guard.
    let mut route = n.plans.route(n.trees).unwrap().clone();
    route.endpoint.guards = [].into();
    assert!(steps(&route).contains(&5));
    route.endpoint.rate_limit = None;
    assert!(!steps(&route).contains(&5));
}

#[test]
fn a_stage_has_what_it_takes() {
    let n = nursery();
    let route = n.plans.route(n.rename).unwrap();
    let mut seen = 0;
    for stage in route.stages() {
        seen += 1;
        match stage {
            Stage::Match { host, path } => {
                assert_eq!(host, None);
                assert_eq!(*path, *route.endpoint.path);
            }
            Stage::Admit { max_body, .. } => assert_eq!(max_body, Setting::Known(1 << 20)),
            Stage::MiddlewareIn(all) | Stage::MiddlewareOut(all) => {
                assert_eq!(all, [functions::TIMED]);
            }
            Stage::Inputs { endpoint, invalid } => {
                assert_eq!(endpoint, &route.endpoint);
                assert_eq!(invalid, route.invalid.as_ref());
            }
            Stage::Handler(f) => assert_eq!(f, functions::RENAME),
            Stage::Commit { transaction, .. } => assert!(transaction),
            _ => seen -= 1,
        }
    }
    assert_eq!(seen, 7);
}

/// The four parts of (7): the path, the rows, what is left, and the ids.
#[test]
fn the_parts_of_the_inputs() {
    let n = nursery();
    let numbers = |id| {
        let e = &n.plans.route(id).unwrap().endpoint;
        let path: Vec<u32> = e.path_inputs().map(|(i, _)| i).collect();
        let rows: Vec<u32> = e.row_inputs().map(|(i, _, _)| i).collect();
        let request: Vec<u32> = e.request_inputs().map(|(i, _)| i).collect();
        (path, rows, request, e.ids.len())
    };
    assert_eq!(numbers(n.trees), (vec![0], vec![0], vec![1], 1));
    assert_eq!(numbers(n.order), (vec![], vec![], vec![0], 1));
    // The row that the query string names is no value of the query string.
    assert_eq!(numbers(n.prunings), (vec![], vec![0], vec![1, 2, 3], 0));
}

/// The query for a row takes the inputs before it that are there by then.
#[test]
fn what_a_row_is_found_by() {
    let n = nursery();
    let mut endpoint = n.plans.route(n.prunings).unwrap().endpoint.clone();
    let Source::QueryRow(lookup) = endpoint.inputs[0].source else {
        panic!("a row of the query string");
    };
    let mut inputs = endpoint.inputs.to_vec();
    inputs.push(inputs[0].clone());
    inputs[2].source = Source::Path(lookup.key);
    endpoint.inputs = inputs.into();
    let of = |n| endpoint.find_inputs(n).map(|(i, _)| i).collect::<Vec<_>>();
    assert_eq!(of(0), []);
    // Not 1 and 3, which are values of the query string.
    assert_eq!(of(4), [0, 2]);
}

#[test]
fn how_many_statements_there_are() {
    let n = nursery();
    let bound = |id| n.plans.statement(id).unwrap().bound();
    assert_eq!(bound(n.tree_page), Some(1));
    assert_eq!(bound(n.overview), Some(2));
    assert_eq!(bound(n.labels), Some(1));
    // A query value brings its own further steps.
    assert_eq!(bound(n.pruning_page), None);
    assert_eq!(bound(n.forget), None);
    // An `Sql` value brings text.
    assert_eq!(bound(n.growth), Some(1));

    // Wherever the splice stands.
    let splicing = n.plans.statement(n.pruning_page).unwrap();
    let mut pieces = splicing.steps[0].fragments[0].pieces.iter();
    let splice = pieces.find(|p| matches!(p, Piece::Splice { .. })).unwrap();
    let mut overview = n.plans.statement(n.overview).unwrap().clone();
    overview.steps[1].fragments = [Fragment::always([splice.clone()])].into();
    assert_eq!(overview.bound(), None);
}

#[test]
fn what_a_boundary_is() {
    use Boundary::*;
    let of = |wanted: fn(Boundary) -> bool| {
        let all = Boundary::ALL.into_iter();
        all.filter(|b| wanted(*b)).collect::<Vec<_>>()
    };
    let text = of(|b| b.format() == Format::Text);
    assert_eq!(text, [Path, Query, Form, Environment]);
    assert_eq!(of(|b| b.format() == Format::Column), [Row]);
    let json = [Body, Message, Response, Client, Work, Topic];
    assert_eq!(of(|b| b.format() == Format::Json), json);
    assert_eq!(of(Boundary::refuses_unknown), [Body, Message]);
    assert_eq!(of(|b| !b.runs_checks()), [Row]);
}
