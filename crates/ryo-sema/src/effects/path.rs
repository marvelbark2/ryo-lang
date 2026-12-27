//! The way from a unit to where one of its effects begins.
//!
//! The slots say that a route writes. Who refuses that wants to show where: in
//! which function, called from which. Nobody keeps this. [`Paths`] finds it for
//! one effect when a report needs it, for all units at once, so that thousands
//! of reports share one pass.
//!
//! It goes backwards from everything that has the effect by itself, one step in
//! each round. So the first way that reaches a unit is one of the shortest, and
//! all of the same length are there to compare. The time is linear in the acts.
//! Kept is a single step for each part of a unit's answer that has the effect,
//! with how far it is from there to the end, and which step that is.
//!
//! A step leads only to a part whose slot has the effect too, and never through
//! a policy that is off in the very unit that has the statement. But a policy
//! that a `sudo` further out switches off can be on the way, in a function that
//! the policy reaches on another way as well (interim): to rule that out would
//! take three times the memory, for a report that is right in any case about
//! what is refused.
//!
//! Rejected: *to keep the way in the fixpoint*, as a reason beside each effect.
//! It costs in each compilation what only a refused program needs, and the
//! first reason found is not the shortest.

use super::marks::When;
use super::units::Units;
use crate::calls::{Act, Calls, Doer, Unit};
use crate::hir::{BodyOwner, DefKind, Node, Slots};
use ryo_sig::{Effect, Effects};

/// Which slot of a unit has the effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// `Slots::effects`.
    Effects,
    /// `Slots::after_commit`.
    AfterCommit,
    /// `Slots::after_response`.
    AfterResponse,
}

impl Part {
    /// All of them.
    pub const ALL: [Part; 3] = [Part::Effects, Part::AfterCommit, Part::AfterResponse];

    /// The slot.
    #[must_use]
    pub const fn of(self, slots: &Slots) -> Option<Effects> {
        match self {
            Part::Effects => slots.effects,
            Part::AfterCommit => slots.after_commit,
            Part::AfterResponse => slots.after_response,
        }
    }
}

/// A step of a way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Step {
    /// The unit that has the effect.
    pub unit: Unit,
    /// The node of it that brings the effect in. `None` where no node does: a
    /// route's header, the summary of a type, a decoder.
    pub node: Option<Node>,
    /// The unit that it comes from. `None` if the node has it by itself, or
    /// from an entry of the library or a `client` function.
    pub to: Option<Unit>,
}

/// The ways to one effect.
#[derive(Debug, Clone)]
pub struct Paths {
    units: Units,
    /// For each part of each unit one more than its place in `ways`, or 0.
    places: Vec<u32>,
    ways: Vec<Way>,
}

#[derive(Debug, Clone, Copy)]
struct Way {
    step: Step,
    /// The place in `ways` of what comes next, and of what comes last: its own
    /// if nothing comes next.
    next: usize,
    end: usize,
    length: usize,
}

/// Something that a unit does with another.
#[derive(Debug, Clone, Copy)]
struct Use {
    used: usize,
    user: usize,
    when: When,
    /// Its number among all acts, in the order of the units and of their nodes.
    at: usize,
    node: Option<Node>,
}

/// A way that was found in the round at hand. It may give way to another.
#[derive(Debug, Clone, Copy)]
struct New {
    state: usize,
    /// Where it differs from others of the same length: at the act, and if that
    /// is the same, by the rank of what follows.
    key: (usize, usize),
    way: Way,
}

impl Paths {
    /// Finds the ways to `effect`. The slots are filled.
    #[must_use]
    pub fn of(calls: &Calls<'_>, effect: Effect) -> Paths {
        Paths::counted(calls, effect).0
    }

    /// The same, and how often a loop looked at an act or a use.
    pub(super) fn counted(calls: &Calls<'_>, effect: Effect) -> (Paths, usize) {
        let units = Units::of(calls);
        let mut find = Find {
            calls,
            units: &units,
            effect,
            uses: Vec::new(),
            starts: Vec::new(),
            count: 0,
        };
        for (n, &unit) in units.all().iter().enumerate() {
            find.unit(n, unit);
        }
        let Find {
            mut uses,
            starts,
            mut count,
            ..
        } = find;
        uses.sort_unstable_by_key(|one| (one.used, one.at));

        let states = units.len() * Part::ALL.len();
        let mut places = vec![0_u32; states];
        let mut ways: Vec<Way> = Vec::new();
        // Of each way: how it compares with those of the other parts of its
        // unit that are as long.
        let mut ranks: Vec<usize> = Vec::new();
        // Where a state stands in `new`, in the round that is noted beside it.
        let mut in_new = vec![(0_usize, 0_usize); states];
        let mut round = 1;
        let mut new: Vec<New> = Vec::new();
        for start in starts {
            offer(&mut new, &mut in_new, round, start);
        }
        while !new.is_empty() {
            let first = ways.len();
            for one in &new {
                let (n, mut way) = (ways.len(), one.way);
                if way.length == 1 {
                    (way.next, way.end) = (n, n);
                }
                ways.push(way);
                places[one.state] = u32::try_from(n + 1).expect("fewer states than that");
            }
            for one in &new {
                let unit = one.state / Part::ALL.len() * Part::ALL.len();
                let others = in_new[unit..unit + Part::ALL.len()].iter();
                let others = others.filter(|other| other.0 == round);
                let smaller = others.filter(|other| new[other.1].key < one.key);
                ranks.push(smaller.count());
            }
            let found = std::mem::take(&mut new);
            round += 1;
            for (n, one) in found.iter().enumerate() {
                let (used, part) = split(one.state);
                let at = first + n;
                let start = uses.partition_point(|one| one.used < used);
                for one in uses[start..].iter().take_while(|one| one.used == used) {
                    count += 1;
                    let state = state(one.user, one.when.part(part));
                    if places[state] != 0 || !has(calls, &units, state, effect) {
                        continue;
                    }
                    let step = Step {
                        unit: units.all()[one.user],
                        node: one.node,
                        to: Some(units.all()[used]),
                    };
                    let way = Way {
                        step,
                        next: at,
                        end: ways[at].end,
                        length: ways[at].length + 1,
                    };
                    let key = (one.at, ranks[at]);
                    offer(&mut new, &mut in_new, round, New { state, key, way });
                }
            }
        }
        let paths = Paths {
            units,
            places,
            ways,
        };
        (paths, count)
    }

    fn way(&self, unit: Unit, part: Part) -> Option<usize> {
        let place = self.places[state(self.units.number(unit)?, part)];
        (place as usize).checked_sub(1)
    }

    /// The shortest way from a unit to where the effect begins, found step by
    /// step. Of several, the one that is first where they part, by the order of
    /// the nodes in the unit there: each comes after what is in it, and the
    /// header of a route before all. Empty where there is no such effect.
    pub fn steps(&self, unit: Unit, part: Part) -> impl Iterator<Item = Step> {
        let next = |&n: &usize| (self.ways[n].next != n).then_some(self.ways[n].next);
        std::iter::successors(self.way(unit, part), next).map(|n| self.ways[n].step)
    }

    /// The length of that way, and where it ends.
    #[must_use]
    pub fn end(&self, unit: Unit, part: Part) -> Option<(usize, Step)> {
        let way = self.ways[self.way(unit, part)?];
        Some((way.length, self.ways[way.end].step))
    }
}

/// The number of a part of a unit's answer.
const fn state(unit: usize, part: Part) -> usize {
    unit * Part::ALL.len() + part as usize
}

const fn split(state: usize) -> (usize, Part) {
    let count = Part::ALL.len();
    (state / count, Part::ALL[state % count])
}

/// Whether the slot of a state has the effect. What has no slots may have it.
fn has(calls: &Calls<'_>, units: &Units, state: usize, effect: Effect) -> bool {
    let (unit, part) = split(state);
    let slots = match units.all()[unit] {
        Unit::Body(body) => &calls.program().body(body).slots,
        Unit::Lambda(body, lambda) => &calls.program().body(body).lambda(lambda).slots,
        Unit::Values(_) | Unit::Decoder(_) => return true,
    };
    part.of(slots).is_some_and(|set| set.contains(effect))
}

/// Takes a way for a state that has none yet, or a better one.
fn offer(new: &mut Vec<New>, in_new: &mut [(usize, usize)], round: usize, one: New) {
    let place = &mut in_new[one.state];
    if place.0 != round {
        *place = (round, new.len());
        new.push(one);
    } else if one.key < new[place.1].key {
        new[place.1] = one;
    }
}

/// The one look at each node: who uses whom, and who has the effect by itself.
struct Find<'a, 'c, 'p> {
    calls: &'c Calls<'p>,
    units: &'a Units,
    effect: Effect,
    uses: Vec<Use>,
    starts: Vec<New>,
    count: usize,
}

impl Find<'_, '_, '_> {
    fn unit(&mut self, n: usize, unit: Unit) {
        let calls = self.calls;
        let (body, lambda) = match unit {
            Unit::Values(ty) => {
                for doer in calls.values(ty) {
                    self.doer((n, None), doer, When::Now);
                }
                return;
            }
            Unit::Decoder(id) => {
                for act in calls.decoder(id) {
                    self.act((n, None), act, false);
                }
                return;
            }
            Unit::Body(body) => (body, None),
            Unit::Lambda(body, lambda) => (body, Some(lambda)),
        };
        let is_off = calls.policies_are_off(body, lambda);
        if lambda.is_none() {
            for act in calls.header(body) {
                self.act((n, None), act, is_off);
            }
        }
        for node in calls.unit_nodes(unit) {
            for act in calls.acts(body, node) {
                self.act((n, Some(node)), act, is_off);
            }
        }
    }

    fn act(&mut self, at: (usize, Option<Node>), act: &Act<'_>, is_off: bool) {
        match act {
            Act::Does { effects, .. } => self.start(at, *effects, When::Now),
            Act::Runs(doer) | Act::Names(doer) => self.doer(at, doer, When::Now),
            Act::Given { place, what } => {
                // The handler may have the effect as well, so that the slot does
                // not tell that no way leads through a page.
                if let Some(when) = When::of(*place) {
                    self.doer(at, what, when);
                }
            }
            Act::Policy { site, is_later, .. } => {
                if is_off && !is_later {
                    return;
                }
                for body in self.calls.program().bodies_of(BodyOwner::Site(*site)) {
                    self.doer(at, &Doer::Unit(Unit::Body(body)), When::Now);
                }
            }
            Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => {}
        }
    }

    fn doer(&mut self, at: (usize, Option<Node>), doer: &Doer<'_>, when: When) {
        match doer {
            Doer::Unit(unit) => {
                self.count += 1;
                if let Some(used) = self.units.number(*unit) {
                    self.uses.push(Use {
                        used,
                        user: at.0,
                        when,
                        at: self.count,
                        node: at.1,
                    });
                }
            }
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                self.start(at, info.map(|info| info.effects).unwrap_or_default(), when);
            }
            Doer::Client(def) => {
                if let DefKind::ClientFn(client) = &self.calls.program().def(*def).kind {
                    self.start(at, client.effects.unwrap_or_default(), when);
                }
            }
            Doer::Param(_) | Doer::Value => {}
        }
    }

    fn start(&mut self, (unit, node): (usize, Option<Node>), effects: Effects, when: When) {
        self.count += 1;
        let state = state(unit, when.part(Part::Effects));
        if effects.contains(self.effect) && has(self.calls, self.units, state, self.effect) {
            let step = Step {
                unit: self.units.all()[unit],
                node,
                to: None,
            };
            // The other two are known once it has a place.
            let (next, end, length) = (0, 0, 1);
            let way = Way {
                step,
                next,
                end,
                length,
            };
            let key = (self.count, 0);
            self.starts.push(New { state, key, way });
        }
    }
}
