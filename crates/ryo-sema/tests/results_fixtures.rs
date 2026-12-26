//! The two passes over the three fixtures of `hir`, against what `complete`
//! puts into them.
//!
//! `complete` was written for the tests of `hir`, with rules of its own: it
//! lists the routes, takes the most specific by a rank, and looks for markup in
//! a type by a plain walk. The bare fixtures have neither conversions nor
//! links. Both are walked at once, and each node has to be of one kind, one
//! type and one place, with the same row, facts and target.

#![forbid(unsafe_code)]

use ryo_sema::hir::fixtures::{Fixture, complete, harbour, leftovers, reading_room};
use ryo_sema::hir::{Body, ExprKind, Node, Program, WalkEvent};
use ryo_sema::web::{links, results, routes};
use std::mem::discriminant;

/// The program after `convert` and `check`, in the order of the driver.
fn passed(fixture: Fixture) -> Program {
    let name = fixture.name;
    let mut program = fixture.program;
    let is_asset = |file: &str| fixture.assets.iter().any(|(path, _)| *path == file);
    routes::fill_origins(&mut program);
    let (routes, _) = routes::check(&program);
    let reports = results::convert(&mut program);
    assert!(reports.is_empty(), "{name}: {reports:#?}");
    program.verify().expect("the program stays right");
    let reports = links::check(&mut program, &routes, true, &is_asset);
    assert!(reports.is_empty(), "{name}: {reports:#?}");
    program.verify().expect("the program stays right");
    let before = program.clone();
    assert!(results::convert(&mut program).is_empty());
    assert!(links::check(&mut program, &routes, true, &is_asset).is_empty());
    assert_eq!(program.bodies(), before.bodies(), "{name}, a second time");
    program
}

/// The nodes that are entered, in order.
fn nodes(body: &Body) -> Vec<Node> {
    let entered = body.walk().filter_map(|event| match event {
        WalkEvent::Enter(node) => Some(node),
        WalkEvent::Leave(_) => None,
    });
    entered.collect()
}

/// Compares two bodies, and counts the conversions and the links in them.
fn compare(what: &str, own: &Body, other: &Body) -> (usize, usize) {
    assert_eq!(own.owner, other.owner, "{what}");
    assert_eq!(own.result, other.result, "{what}");
    let (all, others) = (nodes(own), nodes(other));
    assert_eq!(all.len(), others.len(), "{what}");
    let (mut conversions, mut links) = (0, 0);
    for (n, (one, two)) in all.into_iter().zip(others).enumerate() {
        let what = format!("{what}, node {n}");
        assert_eq!(own.span_of(one), other.span_of(two), "{what}");
        match (one, two) {
            (Node::Expr(one), Node::Expr(two)) => {
                let (one, two) = (own.expr(one), other.expr(two));
                assert_eq!(one.ty, two.ty, "{what}: {:?} {:?}", one.kind, two.kind);
                assert_eq!(discriminant(&one.kind), discriminant(&two.kind), "{what}");
                match (&one.kind, &two.kind) {
                    (ExprKind::ResultConversion(one), ExprKind::ResultConversion(two)) => {
                        assert_eq!(one.operand.is_some(), two.operand.is_some(), "{what}");
                        assert_eq!(one.row, two.row, "{what}");
                        assert!(one.effects.is_some() && one.can_wait.is_some(), "{what}");
                        assert_eq!(one.effects, two.effects, "{what}");
                        assert_eq!(one.can_wait, two.can_wait, "{what}");
                        conversions += 1;
                    }
                    (ExprKind::Link { target: one, .. }, ExprKind::Link { target: two, .. }) => {
                        assert_eq!(one, two, "{what}");
                        links += 1;
                    }
                    _ => {}
                }
            }
            (Node::Stmt(one), Node::Stmt(two)) => {
                let (one, two) = (&own.stmt(one).kind, &other.stmt(two).kind);
                assert_eq!(discriminant(one), discriminant(two), "{what}");
            }
            (Node::Pat(_), Node::Pat(_)) | (Node::Lambda(_), Node::Lambda(_)) => {}
            _ => panic!("{what}: {one:?} and {two:?}"),
        }
    }
    (conversions, links)
}

#[test]
fn the_fixtures_get_the_nodes_that_complete_gives_them() {
    let makes: [fn() -> Fixture; 3] = [reading_room, harbour, leftovers];
    let mut found = Vec::new();
    for make in makes {
        let name = make().name;
        let own = passed(make());
        let other = complete(make()).program;
        assert_eq!(own.bodies().len(), other.bodies().len(), "{name}");
        let mut count = (0, 0);
        for ((id, one), (_, two)) in own.bodies().iter().zip(other.bodies().iter()) {
            let (conversions, links) = compare(&format!("{name}, {id:?}"), one, two);
            count = (count.0 + conversions, count.1 + links);
        }
        found.push((name, count.0, count.1));
    }
    eprintln!("{found:?}");
    // Each kind of node is in the fixtures, so the comparison is about something.
    let sum = |of: fn(&(&str, usize, usize)) -> usize| found.iter().map(of).sum::<usize>();
    assert!(sum(|one| one.1) > 20 && sum(|one| one.2) > 5, "{found:?}");
}
