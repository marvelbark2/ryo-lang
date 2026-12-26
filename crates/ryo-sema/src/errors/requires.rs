//! The `require`s that say nothing about their error, and may not (§9.5(3)).
//!
//! Whether a condition reads a context is asked of the acts of its nodes, and of
//! the slots of what they lead to. All that is wanted here is the certainty that
//! it reads none: a slot that is not computed counts like one that has a
//! context, since in both cases nothing is said.
//!
//! What counts at a `sudo`, and where policies are off, is an interim reading. A
//! slot does not say which contexts are left when a `sudo` runs its unit, so of
//! those of policies only a lambda in which they are off already is believed. And
//! a function of the library, or one that comes in as a parameter, reads none.
//!
//! Rejected: to find the contexts anew by folding over the acts. The slots have
//! them, and two answers to one question can differ. Rejected too: a report where
//! something is not known. The `require` may be right, and what is not known has a
//! report of its own.

use super::flow::step;
use crate::calls::{Act, Calls, DecoderId, Doer, Gaps, Place, Unit};
use crate::hir::{
    Body, BodyId, BodyOwner, ContextRef, ExprId, IdVec, LambdaId, Node, Otherwise, Slots, StmtId,
    StmtKind, WalkEvent,
};
use crate::ty::{Id, TypeId};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, Span, codes};

/// Finds them, in one walk over each body.
pub(super) fn check(calls: &Calls<'_>, gaps: &Gaps) -> Vec<Diagnostic> {
    let mut requires = Requires {
        calls,
        gaps,
        decoders: None,
        values: FxHashMap::default(),
        said: FxHashSet::default(),
        found: Vec::new(),
    };
    for (id, body) in calls.program().bodies().iter() {
        requires.body(id, body);
    }
    requires.found
}

/// The contexts that something may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Reads {
    /// Whether it may read some for itself.
    contexts: bool,
    /// Whether policies that it meets may.
    policies: bool,
    /// The same for what is left of them when a `sudo` runs it. It is known of a
    /// lambda in which they are off already. Of anything else the slot also has
    /// what the `sudo` switches off, and so nothing is said of it.
    in_sudo: bool,
}

impl Reads {
    const ALL: Reads = Reads {
        contexts: true,
        policies: true,
        in_sudo: true,
    };

    fn add(&mut self, other: Reads) {
        self.contexts |= other.contexts;
        self.policies |= other.policies;
        self.in_sudo |= other.in_sudo;
    }
}

/// A condition the walk is in.
struct Condition {
    root: ExprId,
    /// The `require`, by its place among those of the body.
    require: usize,
    /// Whether nothing is to be said about it.
    is_silent: bool,
}

/// Where the conditions are looked at.
struct Within {
    lambda: Option<LambdaId>,
    /// Whether policies are off there.
    is_off: bool,
    /// Those around the walk, without what is around the lambda.
    conditions: Vec<Condition>,
}

struct Requires<'c, 'p> {
    calls: &'c Calls<'p>,
    gaps: &'c Gaps,
    /// What the decoders read. Found when somebody asks.
    decoders: Option<IdVec<DecoderId, Reads>>,
    /// What the functions of a type read, each type once.
    values: FxHashMap<TypeId, Reads>,
    /// The places that have a report.
    said: FxHashSet<Span>,
    found: Vec<Diagnostic>,
}

impl<'c, 'p> Requires<'c, 'p> {
    fn body(&mut self, id: BodyId, body: &'p Body) {
        // Those of the body, with whether each has a report.
        let mut requires: Vec<(StmtId, bool)> = Vec::new();
        // Conditions that the walk comes to next, with their `require`s.
        let mut coming: Vec<(ExprId, usize)> = Vec::new();
        let calls = self.calls;
        let within = |lambda| Within {
            lambda,
            is_off: calls.policies_are_off(id, lambda),
            conditions: Vec::new(),
        };
        let mut around = vec![within(None)];
        for event in body.walk() {
            step(1);
            let here = around.last_mut().expect("the body is around all");
            match event {
                WalkEvent::Enter(node) => {
                    if let Node::Lambda(lambda) = node {
                        around.push(within(Some(lambda)));
                        continue;
                    }
                    if let Node::Stmt(stmt) = node
                        && let StmtKind::Require {
                            cond,
                            otherwise: Otherwise::Bare,
                        } = body.stmt(stmt).kind
                    {
                        coming.push((cond, requires.len()));
                        requires.push((stmt, false));
                    }
                    if let Node::Expr(root) = node
                        && let Some((_, require)) = coming.pop_if(|(cond, _)| *cond == root)
                    {
                        here.conditions.push(Condition {
                            root,
                            require,
                            is_silent: false,
                        });
                    }
                    let is_off = here.is_off;
                    if let Some(innermost) = here.conditions.last_mut()
                        && !innermost.is_silent
                    {
                        let mut acts = calls.acts(id, node).iter();
                        innermost.is_silent = acts.any(|act| self.may_read(act, is_off));
                    }
                }
                WalkEvent::Leave(Node::Lambda(_)) => {
                    around.pop();
                }
                WalkEvent::Leave(Node::Expr(expr)) => {
                    let Some(left) = here.conditions.pop_if(|last| last.root == expr) else {
                        continue;
                    };
                    // One in the condition of another is a part of it.
                    if let Some(outer) = here.conditions.last_mut() {
                        outer.is_silent |= left.is_silent;
                    }
                    let unit = match here.lambda {
                        Some(lambda) => Unit::Lambda(id, lambda),
                        None => Unit::Body(id),
                    };
                    requires[left.require].1 = !left.is_silent && !self.gaps.contains(unit);
                }
                WalkEvent::Leave(_) => {}
            }
        }
        for (stmt, _) in requires.iter().filter(|(_, is_wrong)| *is_wrong) {
            let span = body.stmt(*stmt).span;
            // Another instance of the body may have said it.
            if self.said.insert(span) {
                self.found.push(report(span));
            }
        }
    }

    /// Whether an act of a unit in which policies are on, or off, may read a
    /// context.
    fn may_read(&mut self, act: &Act<'p>, is_off: bool) -> bool {
        step(1);
        match act {
            Act::Context(_) => true,
            Act::Runs(doer) => {
                let reads = self.doer(doer);
                reads.contexts || (!is_off && reads.policies)
            }
            Act::Names(doer) => {
                let reads = self.doer(doer);
                reads.contexts || reads.policies
            }
            Act::Given { place, what } => {
                let reads = self.doer(what);
                let policies = match place {
                    _ if is_off && place.is_over() => false,
                    Place::Sudo => reads.in_sudo,
                    _ => reads.policies,
                };
                reads.contexts || policies
            }
            Act::Policy { site, is_later, .. } => {
                let mut bodies = self.calls.program().bodies_of(BodyOwner::Site(*site));
                (*is_later || !is_off)
                    && bodies.any(|body| {
                        let reads = self.unit(Unit::Body(body));
                        reads.contexts || reads.policies
                    })
            }
            Act::Does { .. } | Act::Reads(_) | Act::Writes(_) | Act::Sql => false,
        }
    }

    /// Nothing of a function of the library, or of one that is a parameter.
    fn doer(&mut self, doer: &Doer<'p>) -> Reads {
        match doer {
            Doer::Unit(unit) => self.unit(*unit),
            Doer::Entry { .. } | Doer::Client(_) | Doer::Param(_) | Doer::Value => Reads::default(),
        }
    }

    fn unit(&mut self, unit: Unit) -> Reads {
        let calls = self.calls;
        match unit {
            Unit::Body(id) => of_slots(&calls.program().body(id).slots, false),
            Unit::Lambda(id, lambda) => {
                let is_off = calls.policies_are_off(id, Some(lambda));
                of_slots(&calls.program().body(id).lambda(lambda).slots, is_off)
            }
            Unit::Values(ty) => {
                if let Some(&known) = self.values.get(&ty) {
                    return known;
                }
                let mut reads = Reads::default();
                for doer in calls.values(ty) {
                    step(1);
                    reads.add(self.doer(doer));
                }
                self.values.insert(ty, reads);
                reads
            }
            Unit::Decoder(id) => {
                if self.decoders.is_none() {
                    self.decoders = Some(self.of_decoders());
                }
                self.decoders.as_ref().map_or(Reads::ALL, |all| all[id])
            }
        }
    }

    /// What the decoders read. They hold each other, also in a ring, so each
    /// hands on what is new in it to those that hold it.
    fn of_decoders(&mut self) -> IdVec<DecoderId, Reads> {
        let calls = self.calls;
        let count = calls.decoders().count();
        let mut holders = vec![Vec::new(); count];
        let mut found = vec![Reads::default(); count];
        for id in calls.decoders() {
            for act in calls.decoder(id) {
                step(1);
                match act {
                    Act::Runs(Doer::Unit(Unit::Decoder(held))) => holders[held.index()].push(id),
                    Act::Runs(doer) => {
                        let reads = self.doer(doer);
                        found[id.index()].add(reads);
                    }
                    // The look-up of a key, which is a statement (§21.5(1)).
                    Act::Policy {
                        is_later: false, ..
                    } => found[id.index()].policies |= self.may_read(act, false),
                    act => found[id.index()].contexts |= self.may_read(act, false),
                }
            }
        }
        let mut pending: Vec<DecoderId> = calls.decoders().collect();
        while let Some(id) = pending.pop() {
            let reads = found[id.index()];
            for &holder in &holders[id.index()] {
                step(1);
                let own = &mut found[holder.index()];
                let before = *own;
                own.add(reads);
                if *own != before {
                    pending.push(holder);
                }
            }
        }
        found.into()
    }
}

fn of_slots(slots: &Slots, is_off: bool) -> Reads {
    let may_read = |slot: &Option<Vec<ContextRef>>| slot.as_ref().is_none_or(|all| !all.is_empty());
    let policies = may_read(&slots.policy_contexts);
    Reads {
        contexts: may_read(&slots.contexts),
        policies,
        in_sudo: is_off && policies,
    }
}

fn report(at: Span) -> Diagnostic {
    let message = "this `require` names no error, and its condition reads no context";
    Diagnostic::new(codes::ERR0001, at, message).with_hint(
        "name the error after `else`, as in `else NotFound()`, or give a message there, as in \
         `else \"Only small letters\"`",
    )
}
