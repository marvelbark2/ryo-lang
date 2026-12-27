//! Which `catch` is a savepoint (§9.4(5), §19.5(1)).
//!
//! *Interim:* one whose operand can wait, and can send a statement, emit, enqueue
//! or publish, or may run something of which nobody can say it.
//!
//! - **It can wait.** All that sends, emits, enqueues or publishes can. Without
//!   such a node the function may be one that never waits, and those have no
//!   savepoints. What a lambda in the operand would do does not count, as long as
//!   it is only made: whoever calls it is a node that can wait.
//! - **What it can do** is what [`Within`] tells of it, which counts what the
//!   functions that it calls do.
//! - **What `Within` does not count** is what a parameter does that is called or
//!   given on, and what a stream does that is read. A function that is called can
//!   hide both. So each unit of the program is *open* if it does one of the two
//!   itself, or uses one that is. An operand that uses an open one gets a
//!   savepoint.
//!
//! So there is a savepoint too many at times, and never one too few. What only
//! sleeps or calls a server has none.
//!
//! Both tables are made when the first `catch` asks, once for the whole program.
//! The nodes of an operand are looked at for each `catch` around them.
//!
//! ## Alternatives rejected
//!
//! - **The effects alone**: a function that is given a callback would lose what the
//!   callback has written, and nobody would see why.
//! - **A savepoint for each `catch` that can wait**: a trip to the database around
//!   each request to a server.
//! - **What the slots of the callee say**, in place of the open units: they lack
//!   what a parameter of the callee does, by their definition.

use crate::lower::Cx;
use ryo_sema::calls::held::Holds;
use ryo_sema::calls::order::{Order, each_use};
use ryo_sema::calls::{Act, Calls, Doer, Unit};
use ryo_sema::effects::{Within, can_wait};
use ryo_sema::hir::{BodyId, BodyOwner, ExprId, Node, WalkEvent};
use ryo_sema::ty::TyKind;
use std::collections::HashSet;

/// The effects of what a transaction takes back, by their names: a statement that
/// is sent, an event or a job, and a message that is held.
const UNDONE: [&str; 4] = ["db.read", "db.write", "emit", "publish"];

/// Which types can hold a stream.
type Streams<'p> = Holds<'p, fn(TyKind<'p>) -> bool>;

/// What is known of the whole program.
#[derive(Debug)]
pub(in crate::lower) struct Savepoints<'a, 'p> {
    within: Within<'a, 'p>,
    streams: Streams<'p>,
    /// The units of which not all is counted.
    open: HashSet<Unit>,
}

impl<'a, 'p> Savepoints<'a, 'p> {
    fn new(calls: &'a Calls<'p>) -> Savepoints<'a, 'p> {
        let types = &calls.program().types;
        let mut streams: Streams<'p> = Holds::new(types, |kind| matches!(kind, TyKind::Stream(_)));
        let mut open = HashSet::new();
        for group in Order::of(calls).groups() {
            let is_open = group.iter().any(|&unit| {
                let mut found = is_open_itself(calls, unit, &mut streams);
                each_use(calls, unit, &mut |used| found |= open.contains(&used));
                found
            });
            if is_open {
                open.extend(group);
            }
        }
        Savepoints {
            within: Within::new(calls),
            streams,
            open,
        }
    }

    fn is_open(&self, act: &Act<'_>, calls: &Calls<'_>) -> bool {
        match act {
            Act::Runs(who) | Act::Names(who) | Act::Given { what: who, .. } => match who {
                Doer::Unit(unit) => self.open.contains(unit),
                Doer::Param(_) | Doer::Value => true,
                Doer::Entry { .. } | Doer::Client(_) => false,
            },
            Act::Policy { site, .. } => {
                let mut bodies = calls.program().bodies_of(BodyOwner::Site(*site));
                bodies.any(|body| self.open.contains(&Unit::Body(body)))
            }
            Act::Does { .. } | Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => false,
        }
    }
}

/// Whether a unit calls a function of which nobody knows what it is, or reads a
/// stream.
fn is_open_itself<'p>(calls: &Calls<'p>, unit: Unit, streams: &mut Streams<'p>) -> bool {
    let is_unknown = |doer: &Doer<'_>| matches!(doer, Doer::Param(_) | Doer::Value);
    let is_open = |act: &Act<'_>| match act {
        Act::Runs(who) | Act::Names(who) | Act::Given { what: who, .. } => is_unknown(who),
        _ => false,
    };
    let body = match unit {
        Unit::Values(ty) => return calls.values(ty).iter().any(is_unknown),
        Unit::Decoder(id) => return calls.decoder(id).iter().any(is_open),
        Unit::Body(body) => {
            if calls.header(body).iter().any(is_open) {
                return true;
            }
            body
        }
        Unit::Lambda(body, _) => body,
    };
    let mut nodes = calls.unit_nodes(unit).into_iter();
    nodes.any(|node| {
        calls.acts(body, node).iter().any(is_open) || reads_a_stream(calls, body, node, streams)
    })
}

/// Whether a node can wait and is given something that can hold a stream.
fn reads_a_stream<'p>(
    calls: &Calls<'p>,
    id: BodyId,
    node: Node,
    streams: &mut Streams<'p>,
) -> bool {
    if !can_wait(calls, id, node) {
        return false;
    }
    let body = calls.program().body(id);
    let mut found = false;
    body.each_child(node, &mut |child| {
        if let Node::Expr(expr) = child {
            found |= streams.ask(body.expr(expr).ty);
        }
    });
    found
}

impl Cx<'_, '_, '_> {
    /// Whether the `catch` with this operand is a savepoint.
    pub(super) fn is_savepoint(&mut self, operand: ExprId) -> bool {
        let calls = self.whole.calls;
        let (id, body) = (self.id, self.body);
        let mut nodes = Vec::new();
        let mut walk = body.walk_from(Node::Expr(operand));
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            nodes.push(node);
            if matches!(node, Node::Lambda(_)) {
                walk.skip_children();
            }
        }
        if !nodes.iter().any(|&node| can_wait(calls, id, node)) {
            return false;
        }
        let known = self.whole.made.savepoints.take();
        let mut known = known.unwrap_or_else(|| Box::new(Savepoints::new(calls)));
        let effects = known.within.effects(id, Node::Expr(operand));
        let is_savepoint = effects.iter().any(|effect| UNDONE.contains(&effect.name()))
            || nodes.iter().any(|&node| {
                let mut acts = calls.acts(id, node).iter();
                acts.any(|act| known.is_open(act, calls))
                    || reads_a_stream(calls, id, node, &mut known.streams)
            });
        self.whole.made.savepoints = Some(known);
        is_savepoint
    }
}
