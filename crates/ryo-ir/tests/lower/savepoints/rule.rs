//! The rule by which a `catch` is a savepoint, as it is said: each operand is asked
//! for alone, and nothing is kept but what is asked of the whole program. The
//! lowering is held against it, here and in its own tests.

use ryo_sema::calls::held::Holds;
use ryo_sema::calls::order::each_use;
use ryo_sema::calls::{Act, Calls, Doer, Unit};
use ryo_sema::effects::{Within, can_wait};
use ryo_sema::hir::{BodyId, BodyOwner, ExprId, Node, WalkEvent};
use ryo_sema::ty::TyKind;
use std::collections::HashSet;

/// What the rule asks of a program.
pub struct Rule<'c, 'p> {
    calls: &'c Calls<'p>,
    within: Within<'c, 'p>,
    streams: Holds<'p, fn(TyKind<'p>) -> bool>,
    /// The units that hide something, or use one that does.
    open: HashSet<Unit>,
}

impl<'c, 'p> Rule<'c, 'p> {
    /// The slots of the program are filled.
    pub fn new(calls: &'c Calls<'p>) -> Rule<'c, 'p> {
        let types = &calls.program().types;
        let mut rule = Rule {
            calls,
            within: Within::new(calls),
            streams: Holds::new(types, |kind| matches!(kind, TyKind::Stream(_))),
            open: HashSet::new(),
        };
        rule.find_open();
        rule
    }

    fn find_open(&mut self) {
        let calls = self.calls;
        let mut units: Vec<Unit> = calls.decoders().map(Unit::Decoder).collect();
        for (id, body) in calls.program().bodies().iter() {
            units.push(Unit::Body(id));
            units.extend(body.lambdas().ids().map(|lambda| Unit::Lambda(id, lambda)));
        }
        let mut known: HashSet<Unit> = units.iter().copied().collect();
        let mut n = 0;
        while let Some(&unit) = units.get(n) {
            n += 1;
            each_use(calls, unit, &mut |used| {
                if known.insert(used) {
                    units.push(used);
                }
            });
        }
        for &unit in &units {
            let hides = match unit {
                Unit::Values(ty) => calls.values(ty).iter().any(is_unknown),
                Unit::Decoder(id) => calls.decoder(id).iter().any(runs_unknown),
                Unit::Body(id) | Unit::Lambda(id, _) => {
                    let of_header = matches!(unit, Unit::Body(_));
                    let nodes = calls.unit_nodes(unit);
                    of_header && calls.header(id).iter().any(runs_unknown)
                        || nodes.into_iter().any(|node| self.hides(id, node))
                }
            };
            if hides {
                self.open.insert(unit);
            }
        }
        loop {
            let before = self.open.len();
            for &unit in &units {
                let mut is_open = false;
                each_use(calls, unit, &mut |used| {
                    is_open |= self.open.contains(&used)
                });
                if is_open {
                    self.open.insert(unit);
                }
            }
            if self.open.len() == before {
                return;
            }
        }
    }

    /// Whether a node runs something that `Within` does not count, apart from what
    /// the units do that it uses.
    fn hides(&mut self, id: BodyId, node: Node) -> bool {
        let mut found = self.calls.acts(id, node).iter().any(runs_unknown);
        if can_wait(self.calls, id, node) {
            let body = self.calls.program().body(id);
            body.each_child(node, &mut |child| {
                if let Node::Expr(expr) = child {
                    found |= self.streams.ask(body.expr(expr).ty);
                }
            });
        }
        found
    }

    /// Whether the `catch` with this operand is a savepoint.
    pub fn wants(&mut self, id: BodyId, operand: ExprId) -> bool {
        let program = self.calls.program();
        let undone = ["db.read", "db.write", "emit", "publish"];
        let effects = self.within.effects(id, Node::Expr(operand));
        let mut may_send = effects.iter().any(|one| undone.contains(&one.name()));
        let mut waits = false;
        let mut walk = program.body(id).walk_from(Node::Expr(operand));
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            waits |= can_wait(self.calls, id, node);
            may_send |= self.hides(id, node);
            for act in self.calls.acts(id, node) {
                may_send |= match act {
                    Act::Runs(Doer::Unit(unit))
                    | Act::Names(Doer::Unit(unit))
                    | Act::Given {
                        what: Doer::Unit(unit),
                        ..
                    } => self.open.contains(unit),
                    Act::Policy { site, .. } => {
                        let mut bodies = program.bodies_of(BodyOwner::Site(*site));
                        bodies.any(|body| self.open.contains(&Unit::Body(body)))
                    }
                    _ => false,
                };
            }
            if matches!(node, Node::Lambda(_)) {
                walk.skip_children();
            }
        }
        waits && may_send
    }
}

fn is_unknown(doer: &Doer<'_>) -> bool {
    matches!(doer, Doer::Param(_) | Doer::Value)
}

fn runs_unknown(act: &Act<'_>) -> bool {
    match act {
        Act::Runs(who) | Act::Names(who) | Act::Given { what: who, .. } => is_unknown(who),
        _ => false,
    }
}
