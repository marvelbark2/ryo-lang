//! Every operand that two whole programs could have, against the rule. They have
//! what the lowering does not know yet: tables with policies, jobs and routes.

use super::Savepoints;
use rule::Rule;
use ryo_sema::calls::library::Library;
use ryo_sema::calls::{Calls, Order};
use ryo_sema::effects::infer;
use ryo_sema::hir::fixtures::{Fixture, complete, harbour, reading_room};
use ryo_sema::hir::{ExprKind, Handler, Literal, LiteralKind, Node, WalkEvent};

#[path = "../../../../tests/lower/savepoints/rule.rs"]
mod rule;

/// The program with a `catch` around each expression.
fn caught_everywhere(mut fixture: Fixture) -> Fixture {
    let program = &mut fixture.program;
    for id in program.bodies().ids() {
        let done = program.edit(id, |edit, _| {
            for node in edit.post_order() {
                let Node::Expr(expr) = node else { continue };
                let (ty, span) = (edit.body().expr(expr).ty, edit.body().expr(expr).span);
                let null = Literal {
                    kind: LiteralKind::Null,
                    text: "null".into(),
                    value: None,
                };
                let body = edit.add(ty, span, ExprKind::Literal(null));
                let handler = Handler::All { error: None, body };
                edit.wrap(expr, ty, |operand| ExprKind::Catch { operand, handler });
            }
        });
        done.expect("a tree");
    }
    fixture
}

/// How many operands a program has, and how many of them get a savepoint. Both are
/// the same by the rule.
fn compared(fixture: &mut Fixture) -> (usize, usize) {
    let library = Library::of_fixture(&fixture.program, &fixture.library);
    let calls = Calls::new(&fixture.program, &library);
    let inferred = infer(&calls, &Order::of(&calls));
    inferred.fill(&mut fixture.program);
    let calls = Calls::new(&fixture.program, &library);
    let (mut rule, mut known) = (Rule::new(&calls), Savepoints::new(&calls));
    let mut count = (0, 0);
    for (id, body) in fixture.program.bodies().iter() {
        for event in body.walk() {
            if let WalkEvent::Enter(Node::Expr(expr)) = event
                && let ExprKind::Catch { operand, .. } = body.expr(expr).kind
            {
                let is_savepoint = rule.wants(id, operand);
                assert_eq!(
                    known.is_savepoint(id, operand),
                    is_savepoint,
                    "{:?}",
                    body.owner
                );
                count.0 += 1;
                count.1 += usize::from(is_savepoint);
            }
        }
    }
    count
}

#[test]
fn every_operand_is_asked_for_by_the_rule() {
    for fixture in [reading_room(), harbour()] {
        let mut fixture = caught_everywhere(complete(fixture));
        let (operands, savepoints) = compared(&mut fixture);
        assert!(savepoints > 20 && savepoints * 4 < operands);
    }
}
