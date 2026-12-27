//! Which `catch` is a savepoint (§9.4(5), §19.5(1)).
//!
//! *Interim:* one whose operand can wait, and has a statement, an event, a job or a
//! message to send, or may run something of which nobody can say it.
//!
//! - **It can wait.** All that sends, emits, enqueues or publishes can. Without
//!   such a node the function may be one that never waits, and those have no
//!   savepoints. What a lambda in the operand would do does not count, as long as
//!   it is only made: whoever calls it is a node that can wait.
//! - **It sends** what its nodes send, and what those send that they run, name or
//!   give on. That is what [`Within`](ryo_sema::effects::Within) tells of it. What
//!   is left for `after_commit` or `after_response` is not among it, nor is what a
//!   page does that a route has for its errors.
//! - **Nobody can say** what a parameter does that is called or given on, nor what
//!   a stream does that is read. A function that is called can hide both. So each
//!   unit of the program is *open* if it does one of the two itself, or uses one
//!   that is. An operand that uses an open one gets a savepoint.
//!
//! So there is a savepoint too many at times, and never one too few. A policy
//! counts also where a `sudo` has switched it off. Functions that use each other in
//! a circle share one answer, so what one of them leaves for `after_commit` counts
//! if it is one of the circle. What only sleeps or calls a server has none.
//!
//! # Cost
//!
//! A `catch` asks before those in its operand do, and the walk through its operand
//! answers for them too. So each node is looked at twice at most, however many
//! operands it is in: whether it can wait, and, if anything in the operand can,
//! what it does. What the units do is found once for the whole program, for the
//! first operand that can wait. A program that never waits does not pay for that.
//!
//! ## Alternatives rejected
//!
//! - **The effects alone**: a function that is given a callback would lose what the
//!   callback has written, and nobody would see why.
//! - **`Within` for each operand**: it goes through all nodes of the operand, so a
//!   thousand `catch`es around each other would cost the square of that.
//! - **A savepoint for each `catch` that can wait**: a trip to the database around
//!   each request to a server.
//! - **What the slots of the callee say**, in place of the open units: they lack
//!   what a parameter of the callee does, by their definition.

use crate::lower::Cx;
use ryo_sema::calls::held::Holds;
use ryo_sema::calls::order::Order;
use ryo_sema::calls::{Act, Calls, Doer, Place, Unit};
use ryo_sema::effects::can_wait;
use ryo_sema::hir::{Body, BodyId, BodyOwner, DefKind, ExprId, ExprKind, Node, WalkEvent};
use ryo_sema::ty::TyKind;
use std::collections::HashMap;
use std::ops::BitOrAssign;

/// The effects of what a transaction takes back, by their names: a statement that
/// is sent, an event or a job, and a message that is held.
const UNDONE: [&str; 4] = ["db.read", "db.write", "emit", "publish"];

/// Whether one of these effects, which this crate cannot name, is among
/// [`UNDONE`].
macro_rules! is_undone {
    ($effects:expr) => {
        $effects
            .iter()
            .any(|effect| UNDONE.contains(&effect.name()))
    };
}

/// What evaluating something can do, as far as a savepoint is for it.
#[derive(Debug, Clone, Copy, Default)]
struct Does {
    /// It sends something that a transaction takes back.
    sends: bool,
    /// It runs something of which nobody can say what it does.
    is_open: bool,
}

impl BitOrAssign for Does {
    fn bitor_assign(&mut self, other: Does) {
        self.sends |= other.sends;
        self.is_open |= other.is_open;
    }
}

impl Does {
    const OPEN: Does = Does {
        sends: false,
        is_open: true,
    };

    fn sends(sends: bool) -> Does {
        Does {
            sends,
            is_open: false,
        }
    }

    fn is_any(self) -> bool {
        self.sends || self.is_open
    }
}

/// What was found of the operands so far.
#[derive(Debug)]
pub(in crate::lower) struct Savepoints<'a, 'p> {
    calls: &'a Calls<'p>,
    /// Made for the first operand that can wait.
    units: Option<Units<'a, 'p>>,
    /// Whether an operand gets a savepoint, for those that were looked at.
    operands: HashMap<(BodyId, ExprId), bool>,
}

impl<'a, 'p> Savepoints<'a, 'p> {
    fn new(calls: &'a Calls<'p>) -> Savepoints<'a, 'p> {
        Savepoints {
            calls,
            units: None,
            operands: HashMap::new(),
        }
    }

    /// Whether this operand of a `catch` gets a savepoint.
    fn is_savepoint(&mut self, id: BodyId, operand: ExprId) -> bool {
        if let Some(&known) = self.operands.get(&(id, operand)) {
            return known;
        }
        let (calls, operands) = (self.calls, &mut self.operands);
        let body = calls.program().body(id);
        let mut waits = |node| can_wait(calls, id, node);
        let can_wait = each_operand(body, operand, &mut waits, &mut |inner, can_wait| {
            operands.insert((id, inner), can_wait);
        });
        if !can_wait {
            return false;
        }
        let units = self.units.get_or_insert_with(|| Units::new(calls));
        let mut of = |node| units.node(id, node);
        let does = each_operand(body, operand, &mut of, &mut |inner, does| {
            if !does.is_any() {
                operands.insert((id, inner), false);
            }
        });
        does.is_any()
    }
}

/// Adds up what is found of the nodes of an operand, without those in its lambdas.
/// Tells it of each operand that is in it, and of itself.
fn each_operand<T: Copy + Default + BitOrAssign>(
    body: &Body,
    operand: ExprId,
    of: &mut dyn FnMut(Node) -> T,
    tell: &mut dyn FnMut(ExprId, T),
) -> T {
    let mut total = T::default();
    // The operands on the way down to a node.
    let mut path: Vec<(ExprId, T)> = Vec::new();
    let mut next = Some(operand);
    let mut walk = body.walk_from(Node::Expr(operand));
    while let Some(event) = walk.next() {
        let node = match event {
            WalkEvent::Enter(node) => node,
            WalkEvent::Leave(node) => {
                if let Some((own, all)) = path.pop_if(|own| Node::Expr(own.0) == node) {
                    tell(own, all);
                    *path.last_mut().map_or(&mut total, |outer| &mut outer.1) |= all;
                }
                continue;
            }
        };
        if let Some(own) = next.take_if(|own| Node::Expr(*own) == node) {
            path.push((own, T::default()));
        }
        if let Some(own) = path.last_mut() {
            own.1 |= of(node);
        }
        match node {
            Node::Lambda(_) => walk.skip_children(),
            Node::Expr(expr) => {
                if let ExprKind::Catch { operand, .. } = &body.expr(expr).kind {
                    next = Some(*operand);
                }
            }
            Node::Stmt(_) | Node::Pat(_) => {}
        }
    }
    total
}

/// What the units of the program do.
#[derive(Debug)]
struct Units<'a, 'p> {
    calls: &'a Calls<'p>,
    /// Which types can hold a stream.
    streams: Holds<'p, fn(TyKind<'p>) -> bool>,
    /// Those that do any of it.
    does: HashMap<Unit, Does>,
}

impl<'a, 'p> Units<'a, 'p> {
    fn new(calls: &'a Calls<'p>) -> Units<'a, 'p> {
        let types = &calls.program().types;
        let mut known = Units {
            calls,
            streams: Holds::new(types, |kind| matches!(kind, TyKind::Stream(_))),
            does: HashMap::new(),
        };
        // What a unit uses comes before it, or is in its group.
        for group in Order::of(calls).groups() {
            let mut does = Does::default();
            for &unit in group {
                does |= known.unit(unit);
            }
            if does.is_any() {
                known.does.extend(group.iter().map(|&unit| (unit, does)));
            }
        }
        known
    }

    /// What a unit does, as far as those are known that it uses.
    fn unit(&mut self, unit: Unit) -> Does {
        let calls = self.calls;
        let mut does = Does::default();
        let body = match unit {
            Unit::Values(ty) => {
                for doer in calls.values(ty) {
                    does |= self.doer(doer);
                }
                return does;
            }
            Unit::Decoder(id) => return self.acts(calls.decoder(id)),
            Unit::Body(body) => {
                does |= self.acts(calls.header(body));
                body
            }
            Unit::Lambda(body, _) => body,
        };
        for node in calls.unit_nodes(unit) {
            does |= self.node(body, node);
        }
        does
    }

    /// What a node does, apart from the nodes in it.
    fn node(&mut self, id: BodyId, node: Node) -> Does {
        let mut does = self.acts(self.calls.acts(id, node));
        does.is_open = does.is_open || self.reads_a_stream(id, node);
        does
    }

    fn acts(&self, acts: &[Act<'_>]) -> Does {
        let mut does = Does::default();
        for act in acts {
            does |= self.act(act);
        }
        does
    }

    fn act(&self, act: &Act<'_>) -> Does {
        match act {
            Act::Does { effects, .. } => Does::sends(is_undone!(effects)),
            Act::Runs(who) | Act::Names(who) => self.doer(who),
            Act::Given { place, what } => {
                let mut does = self.doer(what);
                does.sends &= !matches!(
                    place,
                    Place::AfterCommit | Place::AfterResponse | Place::Page
                );
                does
            }
            Act::Policy { site, .. } => {
                let mut does = Does::default();
                for body in self.calls.program().bodies_of(BodyOwner::Site(*site)) {
                    does |= self.known(Unit::Body(body));
                }
                does
            }
            // Each stands beside the act that does it.
            Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => Does::default(),
        }
    }

    fn doer(&self, doer: &Doer<'_>) -> Does {
        match doer {
            Doer::Unit(unit) => self.known(*unit),
            Doer::Param(_) | Doer::Value => Does::OPEN,
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                Does::sends(info.is_some_and(|info| is_undone!(info.effects)))
            }
            Doer::Client(def) => Does::sends(match &self.calls.program().def(*def).kind {
                DefKind::ClientFn(client) => client.effects.is_none_or(|all| is_undone!(all)),
                _ => false,
            }),
        }
    }

    fn known(&self, unit: Unit) -> Does {
        self.does.get(&unit).copied().unwrap_or_default()
    }

    /// Whether a node can wait and is given something that can hold a stream.
    fn reads_a_stream(&mut self, id: BodyId, node: Node) -> bool {
        let body = self.calls.program().body(id);
        let mut found = false;
        body.each_child(node, &mut |child| {
            if let Node::Expr(expr) = child {
                found = found || self.streams.ask(body.expr(expr).ty);
            }
        });
        found && can_wait(self.calls, id, node)
    }
}

impl Cx<'_, '_, '_> {
    /// Whether the `catch` with this operand is a savepoint.
    pub(super) fn is_savepoint(&mut self, operand: ExprId) -> bool {
        let (calls, id) = (self.whole.calls, self.id);
        let known = &mut self.whole.made.savepoints;
        let known = known.get_or_insert_with(|| Box::new(Savepoints::new(calls)));
        known.is_savepoint(id, operand)
    }
}

#[cfg(test)]
mod tests;
