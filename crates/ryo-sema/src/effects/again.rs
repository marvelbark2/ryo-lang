//! Where a context that needs its own value needs it (§12.7(2)).
//!
//! That it does is in its slots. They do not say where, so its acts are gone
//! through, and what has no slots is [added up](super::sums) as for any other
//! question. A sum has a bit for each context that is looked for, which are 128 at
//! once. So one that many contexts reach is found once for each 128 of them.

use super::sums::{Adds, Sum, Sums};
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{BodyOwner, ContextRef};
use crate::ty::DefId;
use rustc_hash::FxHashMap;
use ryo_base::Span;

/// A place in the body of a context where it needs its own value.
#[derive(Debug, Clone, Copy)]
pub(super) struct Again {
    pub(super) at: Span,
    /// What it is reached through, if the context does not name itself there.
    pub(super) through: Option<Unit>,
    /// Whether that is given to a `sudo`.
    pub(super) in_sudo: bool,
}

/// The first such place of each of these contexts, and how often a loop looked
/// at a context in a slot or at a part of a sum.
///
/// The slots of a function do not say which of its policies are off in a `sudo`
/// that is given it. So that is taken for the place only if there is no other. Of
/// several, the first that comes to the context at all is taken, which may be one
/// that does no harm there while a later one does.
pub(super) fn places(calls: &Calls<'_>, contexts: &[DefId]) -> (FxHashMap<DefId, Again>, usize) {
    let mut found = FxHashMap::default();
    let mut steps = 0;
    for some in contexts.chunks(u128::BITS as usize) {
        let bits = some.iter().zip(0..).map(|(&context, n)| (context, 1 << n));
        let mut needs = Needs {
            calls,
            bits: bits.collect(),
            units: FxHashMap::default(),
            sums: Sums::default(),
        };
        for &context in some {
            let mut ways = [false, true].into_iter();
            let again = ways.find_map(|is_last| needs.place(context, is_last));
            found.extend(again.map(|again| (context, again)));
        }
        steps += needs.sums.steps;
    }
    (found, steps)
}

/// Which of the contexts that are looked for something needs.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Needed {
    /// In a `sudo` as well.
    always: u128,
    /// For a policy, which a `sudo` switches off.
    by_policy: u128,
}

impl Sum for Needed {
    fn union(self, other: Needed) -> Needed {
        Needed {
            always: self.always | other.always,
            by_policy: self.by_policy | other.by_policy,
        }
    }
}

struct Needs<'c, 'p> {
    calls: &'c Calls<'p>,
    /// The contexts that are looked for.
    bits: FxHashMap<DefId, u128>,
    /// What the slots that were read say.
    units: FxHashMap<Unit, Needed>,
    sums: Sums<Needed>,
}

impl Needs<'_, '_> {
    /// `is_last`: whether there is no better place.
    fn place(&mut self, context: DefId, is_last: bool) -> Option<Again> {
        let calls = self.calls;
        let program = calls.program();
        for id in program.bodies_of(BodyOwner::Def(context)) {
            for node in calls.unit_nodes(Unit::Body(id)) {
                for act in calls.acts(id, node) {
                    if let Some(through) = self.leads_back(context, act, is_last) {
                        let place = match act {
                            Act::Given { place, .. } => Some(*place),
                            _ => None,
                        };
                        return Some(Again {
                            at: program.body(id).span_of(node),
                            through,
                            in_sudo: place == Some(Place::Sudo),
                        });
                    }
                }
            }
        }
        None
    }

    /// Whether the context needs itself for this act, and through what if it
    /// does not name itself there.
    fn leads_back(&mut self, context: DefId, act: &Act<'_>, is_last: bool) -> Option<Option<Unit>> {
        let own = self.bits[&context];
        match act {
            Act::Context(name) => (*name == ContextRef::Def(context)).then_some(None),
            Act::Runs(Doer::Unit(unit)) | Act::Names(Doer::Unit(unit)) => {
                self.needs(*unit, own, true).then_some(Some(*unit))
            }
            Act::Given {
                place,
                what: Doer::Unit(unit),
            } => {
                // Policies are off in a lambda that a `sudo` is given, so its
                // slots have only those that are not switched off.
                let is_known = *place != Place::Sudo || matches!(unit, Unit::Lambda(..));
                self.needs(*unit, own, is_known || is_last)
                    .then_some(Some(*unit))
            }
            Act::Policy { site, .. } => {
                let bodies = self.calls.program().bodies_of(BodyOwner::Site(*site));
                let mut bodies = bodies.map(Unit::Body);
                bodies.find(|&unit| self.needs(unit, own, true)).map(Some)
            }
            Act::Runs(_)
            | Act::Names(_)
            | Act::Given { .. }
            | Act::Does { .. }
            | Act::Reads(_)
            | Act::Writes(_)
            | Act::Sql => None,
        }
    }

    fn needs(&mut self, unit: Unit, own: u128, with_policies: bool) -> bool {
        let needed = self.doer(&Doer::Unit(unit));
        let by_policy = if with_policies { needed.by_policy } else { 0 };
        (needed.always | by_policy) & own != 0
    }

    fn of_list(&mut self, list: Option<&Vec<ContextRef>>) -> u128 {
        self.sums.steps += list.map_or(0, Vec::len);
        let bits = list.into_iter().flatten().filter_map(|name| match name {
            ContextRef::Def(def) => self.bits.get(def),
            ContextRef::Request => None,
        });
        bits.fold(0, |all, bit| all | bit)
    }
}

impl<'c, 'p> Adds<'c, 'p> for Needs<'c, 'p> {
    type Sum = Needed;

    fn calls(&self) -> &'c Calls<'p> {
        self.calls
    }

    fn sums(&mut self) -> &mut Sums<Needed> {
        &mut self.sums
    }

    /// What reads a value runs defaults, and asks a policy for the row of a key.
    fn act(&mut self, act: &Act<'_>) -> Needed {
        match act {
            Act::Runs(doer) => self.doer(doer),
            Act::Policy { site, .. } => {
                let bodies = self.calls.program().bodies_of(BodyOwner::Site(*site));
                let needed = bodies.fold(Needed::default(), |needed, body| {
                    needed.union(self.doer(&Doer::Unit(Unit::Body(body))))
                });
                Needed {
                    always: 0,
                    by_policy: needed.always | needed.by_policy,
                }
            }
            Act::Names(_)
            | Act::Given { .. }
            | Act::Does { .. }
            | Act::Context(_)
            | Act::Reads(_)
            | Act::Writes(_)
            | Act::Sql => Needed::default(),
        }
    }

    fn doer(&mut self, doer: &Doer<'_>) -> Needed {
        let program = self.calls.program();
        let (unit, slots) = match *doer {
            Doer::Unit(unit @ Unit::Body(id)) => (unit, &program.body(id).slots),
            Doer::Unit(unit @ Unit::Lambda(id, lambda)) => {
                (unit, &program.body(id).lambda(lambda).slots)
            }
            Doer::Unit(Unit::Values(ty)) => return self.values(ty),
            Doer::Unit(Unit::Decoder(id)) => return self.decoder(id),
            Doer::Entry { .. } | Doer::Client(_) | Doer::Param(_) | Doer::Value => {
                return Needed::default();
            }
        };
        if let Some(&known) = self.units.get(&unit) {
            return known;
        }
        let needed = Needed {
            always: self.of_list(slots.contexts.as_ref()),
            by_policy: self.of_list(slots.policy_contexts.as_ref()),
        };
        self.units.insert(unit, needed);
        needed
    }
}
