//! What the slots say of whoever does something.

use super::marks::{Marks, When};
use super::sums::{Adds, Sum, Sums};
use crate::calls::{Act, Calls, Doer, Unit};
use crate::hir::{BodyId, BodyOwner, DefKind, Node, WalkEvent};
use ryo_sig::Effects;

/// Looks things up in filled slots, and keeps what it had to add up.
#[derive(Debug, Clone)]
pub(super) struct Found<'c, 'p> {
    calls: &'c Calls<'p>,
    /// What a slot has that is not computed.
    unknown: Effects,
    pub(super) sums: Sums<Marks>,
}

impl Sum for Marks {
    fn union(self, other: Marks) -> Marks {
        Marks::union(self, other)
    }
}

impl<'c, 'p> Found<'c, 'p> {
    pub(super) fn new(calls: &'c Calls<'p>, unknown: Effects) -> Found<'c, 'p> {
        Found {
            calls,
            unknown,
            sums: Sums::default(),
        }
    }

    /// What a node does at once with all that is in it. A lambda in it is a
    /// unit of its own, which counts as the acts say.
    pub(super) fn within(&mut self, body: BodyId, node: Node) -> Effects {
        let mut effects = Effects::NONE;
        let mut walk = self.calls.program().body(body).walk_from(node);
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(at) = event else {
                continue;
            };
            if matches!(at, Node::Lambda(_)) && at != node {
                walk.skip_children();
                continue;
            }
            for act in self.calls.acts(body, at) {
                effects = effects.union(self.act(act).effects);
            }
        }
        effects
    }
}

impl<'c, 'p> Adds<'c, 'p> for Found<'c, 'p> {
    type Sum = Marks;

    fn calls(&self) -> &'c Calls<'p> {
        self.calls
    }

    fn sums(&mut self) -> &mut Sums<Marks> {
        &mut self.sums
    }

    /// What an act adds to the unit that has it. The policies count whether or
    /// not they are off there.
    fn act(&mut self, act: &Act<'_>) -> Marks {
        match act {
            Act::Does { effects, .. } => Marks::of(*effects),
            Act::Runs(doer) | Act::Names(doer) => self.doer(doer),
            Act::Given { place, what } => match When::of(*place) {
                Some(when) => when.marks(self.doer(what)),
                None => Marks::default(),
            },
            Act::Policy { site, .. } => {
                let bodies = self.calls.program().bodies_of(BodyOwner::Site(*site));
                bodies.fold(Marks::default(), |marks, body| {
                    marks.union(self.doer(&Doer::Unit(Unit::Body(body))))
                })
            }
            Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => Marks::default(),
        }
    }

    fn doer(&mut self, doer: &Doer<'_>) -> Marks {
        let program = self.calls.program();
        match doer {
            Doer::Unit(Unit::Body(body)) => {
                Marks::of_slots(&program.body(*body).slots, self.unknown)
            }
            Doer::Unit(Unit::Lambda(body, lambda)) => {
                Marks::of_slots(&program.body(*body).lambda(*lambda).slots, self.unknown)
            }
            Doer::Unit(Unit::Values(ty)) => self.values(*ty),
            Doer::Unit(Unit::Decoder(id)) => self.decoder(*id),
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                Marks::of(info.map(|info| info.effects).unwrap_or_default())
            }
            Doer::Client(def) => match &program.def(*def).kind {
                DefKind::ClientFn(client) => Marks::of(client.effects.unwrap_or(self.unknown)),
                _ => Marks::default(),
            },
            Doer::Param(_) | Doer::Value => Marks::default(),
        }
    }
}
