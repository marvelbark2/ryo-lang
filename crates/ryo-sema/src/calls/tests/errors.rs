//! A fold over the acts for the errors, beside [`Fold`](super::fold::Fold) and
//! as slow. It goes up the tree of a body, since a `catch` takes errors away.
//!
//! Of what a node throws by itself it knows only the errors that are written
//! there, by `throw` or in a `require`. So it finds what the acts bring, and
//! never more than what the slot has.

use crate::calls::{Act, Calls, Doer, Order, Place, Unit};
use crate::hir::{
    Arm, Body, BodyOwner, DefKind, ErrorSet, ExprId, ExprKind, Handler, Node, Otherwise, PatKind,
    StmtKind,
};
use crate::ty::{DefId, TyKind};
use std::collections::BTreeMap;

/// What a unit throws, by what can take it away.
#[derive(Debug, Clone, Default, PartialEq)]
struct Thrown {
    own: ErrorSet,
    /// Those of policies that a `sudo` around the unit switches off.
    first: ErrorSet,
    /// Those of policies that nothing switches off.
    second: ErrorSet,
    /// Those of streams, which come when somebody reads. Whether a `catch`
    /// takes them depends on who can still read, so here none does.
    later: ErrorSet,
}

impl Thrown {
    fn own(errors: ErrorSet) -> Thrown {
        Thrown {
            own: errors,
            ..Thrown::default()
        }
    }

    fn add(&mut self, other: &Thrown) {
        self.own.add(&other.own);
        self.first.add(&other.first);
        self.second.add(&other.second);
        self.later.add(&other.later);
    }

    fn all(&self) -> ErrorSet {
        let mut all = self.own.clone();
        for more in [&self.first, &self.second, &self.later] {
            all.add(more);
        }
        all
    }

    /// Both parts of policies in the second.
    fn exposed(mut self) -> Thrown {
        let first = std::mem::take(&mut self.first);
        self.second.add(&first);
        self
    }

    fn switched_off(mut self) -> Thrown {
        self.first = ErrorSet::new();
        self
    }

    /// What the handler of a `catch` around it leaves (§9.8(3)).
    fn left_by(mut self, body: &Body, handler: &Handler) -> Thrown {
        for set in [&mut self.own, &mut self.first, &mut self.second] {
            match handler {
                Handler::All { .. } => *set = ErrorSet::new(),
                Handler::Arms(arms) => {
                    for arm in arms {
                        *set = left_by(body, arm, set);
                    }
                }
            }
        }
        self
    }
}

fn left_by(body: &Body, arm: &Arm, errors: &ErrorSet) -> ErrorSet {
    match &body.pat(arm.pat).kind {
        _ if arm.guard.is_some() => errors.clone(),
        PatKind::Wildcard | PatKind::Bind(_) => ErrorSet::new(),
        PatKind::ErrorType { error, fields, .. } => {
            let takes_all = fields.iter().all(|field| {
                let kind = &body.pat(field.pat).kind;
                matches!(kind, PatKind::Wildcard | PatKind::Bind(_))
            });
            let all = errors.errors().iter().copied();
            let left = all.filter(|other| !takes_all || other != error);
            ErrorSet::of(left, errors.any())
        }
        _ => errors.clone(),
    }
}

pub(super) struct Errors<'c, 'p> {
    calls: &'c Calls<'p>,
    forbidden: DefId,
    found: BTreeMap<Unit, Thrown>,
}

impl<'c, 'p> Errors<'c, 'p> {
    pub(super) fn of(calls: &'c Calls<'p>, forbidden: DefId) -> Errors<'c, 'p> {
        let mut errors = Errors {
            calls,
            forbidden,
            found: BTreeMap::new(),
        };
        for group in Order::of(calls).groups() {
            loop {
                let mut is_done = true;
                for &unit in group {
                    let new = errors.unit(unit);
                    if errors.found.get(&unit) != Some(&new) {
                        errors.found.insert(unit, new);
                        is_done = false;
                    }
                }
                if is_done {
                    break;
                }
            }
        }
        errors
    }

    /// All that a unit throws, as its slot has it.
    pub(super) fn answer(&self, unit: Unit) -> ErrorSet {
        self.found[&unit].all()
    }

    fn unit(&self, unit: Unit) -> Thrown {
        let mut found = Thrown::default();
        let (id, lambda) = match unit {
            Unit::Body(id) => (id, None),
            Unit::Lambda(id, lambda) => (id, Some(lambda)),
            Unit::Values(ty) => {
                for doer in self.calls.values(ty) {
                    found.add(&self.doer(doer));
                }
                return found;
            }
            Unit::Decoder(id) => {
                for act in self.calls.decoder(id) {
                    self.act(&mut found, act, false);
                }
                return found;
            }
        };
        let body = self.calls.program().body(id);
        let is_off = self.calls.policies_are_off(id, lambda);
        // Of each node with all that is in it, until what is around it is met.
        let mut open: BTreeMap<Node, Thrown> = BTreeMap::new();
        for node in self.calls.unit_nodes(unit) {
            let mut own = Thrown::default();
            let expr = match node {
                Node::Expr(id) => Some(&body.expr(id).kind),
                _ => None,
            };
            body.each_child(node, &mut |child| {
                let Some(inner) = open.remove(&child) else {
                    return;
                };
                own.add(&match expr {
                    Some(ExprKind::Catch { operand, handler }) if child == Node::Expr(*operand) => {
                        inner.left_by(body, handler)
                    }
                    _ => inner,
                });
            });
            let error = match (node, expr) {
                (_, Some(ExprKind::Throw(error))) => Some(*error),
                (Node::Stmt(id), _) => match body.stmt(id).kind {
                    StmtKind::Require {
                        otherwise: Otherwise::Error(error),
                        ..
                    } => Some(error),
                    _ => None,
                },
                _ => None,
            };
            if let Some(error) = error {
                own.add(&self.thrown(body, error));
            }
            for act in self.calls.acts(id, node) {
                self.act(&mut own, act, is_off);
            }
            open.insert(node, own);
        }
        open.values().for_each(|own| found.add(own));
        if lambda.is_none() {
            for act in self.calls.header(id) {
                self.act(&mut found, act, is_off);
            }
        }
        found
    }

    /// `throw error`: one that is caught and thrown again may be any.
    fn thrown(&self, body: &Body, error: ExprId) -> Thrown {
        match self.calls.program().types.kind(body.expr(error).ty) {
            TyKind::Declared(def, _) if self.is_error(def) => {
                Thrown::own(ErrorSet::of([def], false))
            }
            _ => Thrown::default(),
        }
    }

    fn is_error(&self, def: DefId) -> bool {
        matches!(self.calls.program().def(def).kind, DefKind::Error(_))
    }

    fn doer(&self, doer: &Doer<'p>) -> Thrown {
        match doer {
            Doer::Unit(unit) => self.found.get(unit).cloned().unwrap_or_default(),
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                Thrown::own(info.expect("a known entry").errors.clone())
            }
            Doer::Client(def) => {
                let DefKind::ClientFn(client) = &self.calls.program().def(*def).kind else {
                    panic!("{def:?} is no client function");
                };
                Thrown::own(client.errors.clone().expect("the slot is filled"))
            }
            Doer::Param(_) | Doer::Value => Thrown::default(),
        }
    }

    fn act(&self, into: &mut Thrown, act: &Act<'p>, is_off: bool) {
        let as_it_is = |thrown: Thrown| match is_off {
            true => thrown.switched_off(),
            false => thrown,
        };
        match act {
            Act::Runs(doer) => into.add(&as_it_is(self.doer(doer))),
            Act::Names(doer) => into.add(&self.doer(doer).exposed()),
            Act::Given { place, .. } if !place.throws() => {}
            Act::Given { place, what } => {
                let thrown = self.doer(what);
                into.add(&match place {
                    Place::Sudo => thrown.switched_off(),
                    Place::Producer => Thrown {
                        later: thrown.all(),
                        ..Thrown::default()
                    },
                    place if place.is_over() => as_it_is(thrown),
                    _ => thrown.exposed(),
                });
            }
            Act::Policy {
                site,
                refuses,
                is_later,
            } if *is_later || !is_off => {
                let into = match is_later {
                    true => &mut into.later,
                    false => &mut into.first,
                };
                if *refuses {
                    into.add(&ErrorSet::of([self.forbidden], false));
                }
                for body in self.calls.program().bodies_of(BodyOwner::Site(*site)) {
                    let policy = self.doer(&Doer::Unit(Unit::Body(body)));
                    into.add(&policy.all());
                }
            }
            Act::Policy { .. }
            | Act::Does { .. }
            | Act::Context(_)
            | Act::Reads(_)
            | Act::Writes(_)
            | Act::Sql => {}
        }
    }
}
