//! The programs of [`fixtures`] with an error node in one place after the
//! other. A checker that refuses an expression leaves such a node, around the
//! parts that it has looked at or without any.

use super::by_hand::shown;
use super::fold::{agrees, fold_requires};
use super::rules::agree;
use crate::calls::library::Library;
use crate::calls::{Calls, Gaps, Order};
use crate::errors::{Inferred, Refusal, Refusals, check_bare_requires, infer};
use crate::hir::fixtures::{self, Fixture};
use crate::hir::{BodyId, ErrorSet, ExprId, ExprKind, Node, Program, WalkEvent};
use crate::ty::Ty;
use ryo_base::Diagnostic;

/// Of all places only one in so many is tried, since each needs a program of its
/// own: all of them take more than a minute.
const ONE_IN: usize = 13;

/// Every expression of a program, with whether the parts of it are kept.
fn places(program: &Program) -> Vec<(BodyId, ExprId, bool)> {
    let mut all = Vec::new();
    for (id, body) in program.bodies().iter() {
        for event in body.walk() {
            if let WalkEvent::Enter(Node::Expr(expr)) = event {
                all.extend([(id, expr, true), (id, expr, false)]);
            }
        }
    }
    all
}

/// The program with that error node. `None` where nothing can be refused alone.
fn refuse(program: &Program, (body, expr, keeps): (BodyId, ExprId, bool)) -> Option<Program> {
    let mut program = program.clone();
    let edited = program.edit(body, |edit, _| match keeps {
        true => _ = edit.wrap(expr, Ty::ERROR, |expr| ExprKind::Error(vec![expr])),
        false => edit.replace(expr, Ty::ERROR, ExprKind::Error(Vec::new())),
    });
    (edited.is_ok() && program.verify().is_ok()).then_some(program)
}

/// Asks everything of a program, and compares it with what the rules say.
fn asked(calls: &Calls<'_>) -> Inferred {
    let order = Order::of(calls);
    let inferred = infer(calls, &order);
    agrees(calls, &inferred);
    let gaps = Gaps::of(calls, &order);
    let reports = check_bare_requires(calls, &gaps);
    let reports: Vec<_> = reports.iter().map(Diagnostic::span).collect();
    assert_eq!(reports, fold_requires(calls, &gaps));
    inferred
}

/// Who turns callers away: 0 for nobody, 1 if it is not clear, and 2.
fn answers(calls: &Calls<'_>) -> Vec<u8> {
    let mut refusals = Refusals::new(calls);
    let ids = calls.program().bodies().ids();
    let all = ids.map(|id| match refusals.of(id) {
        Refusal::Never => 0,
        Refusal::Unclear { .. } => 1,
        Refusal::Can => 2,
    });
    all.collect()
}

/// Whether `calls` itself finds something in the second program that was not in
/// the first. Behind an error node it does not know of a `sudo` that a lambda is
/// given to, nor which columns a new row has. So policies and defaults may count
/// that did not.
fn finds_more(before: &Calls<'_>, after: &Calls<'_>) -> bool {
    let program = before.program();
    program.bodies().iter().any(|(id, body)| {
        let lambdas = body.lambdas().ids().map(Some);
        let is_off = |calls: &Calls<'_>, lambda| calls.policies_are_off(id, lambda);
        let mut units = [None].into_iter().chain(lambdas);
        units.any(|lambda| is_off(before, lambda) && !is_off(after, lambda))
            || body.exprs().ids().any(|expr| {
                let node = Node::Expr(expr);
                let known = before.acts(id, node);
                let mut acts = after.acts(id, node).iter();
                acts.any(|act| !known.contains(act))
            })
    })
}

/// Checks that nothing is thrown that was not before.
fn has_no_more(program: &Program, before: &ErrorSet, after: &ErrorSet) {
    let mut errors = after.errors().iter();
    assert!(
        (before.any() || !after.any()) && errors.all(|&error| before.contains(error)),
        "{} became {}",
        shown(program, before),
        shown(program, after)
    );
}

fn one_error_node(fixture: &Fixture, first: usize, one_in: usize) {
    let library = Library::of_fixture(&fixture.program, &fixture.library);
    let calls_before = Calls::new(&fixture.program, &library);
    let before = asked(&calls_before);
    let refused_before = answers(&calls_before);
    let (mut tried, mut compared) = (0, 0);
    let places = places(&fixture.program);
    let places = places.iter().skip(first).step_by(one_in);
    let count = places.len();
    for &place in places {
        let Some(program) = refuse(&fixture.program, place) else {
            continue;
        };
        eprintln!("{}: an error node at {place:?}", fixture.name);
        let calls = Calls::new(&program, &library);
        let after = asked(&calls);
        // Each has an answer.
        assert_eq!(before.bodies.len(), after.bodies.len());
        assert_eq!(before.lambdas.len(), after.lambdas.len());
        assert_eq!(before.clients, after.clients);
        if tried % 8 == 0 {
            agree(&calls);
        }
        // No body refuses that did not, nor is one in doubt that was in none.
        let refused = answers(&calls);
        assert!(
            refused
                .iter()
                .zip(&refused_before)
                .all(|(after, before)| after <= before)
        );
        tried += 1;
        if finds_more(&calls_before, &calls) {
            continue;
        }
        compared += 1;
        for ((_, before), (_, after)) in before.bodies.iter().zip(&after.bodies) {
            has_no_more(&program, before, after);
        }
        for ((.., before), (.., after)) in before.lambdas.iter().zip(&after.lambdas) {
            has_no_more(&program, before, after);
        }
    }
    assert!(
        compared >= count * 8 / 10,
        "of {count} places {tried} were tried and {compared} compared"
    );
}

/// Whatever is refused, each unit has the set that the rules give, none has an
/// error that it did not have before, and nothing more is reported.
#[test]
fn an_error_node_adds_nothing() {
    for fixture in fixtures::all() {
        one_error_node(&fixture, 0, ONE_IN);
    }
}
