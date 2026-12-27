//! A fold over the acts, written from the rules at the head of
//! [`calls`](crate::calls) and from nothing else, and slow: it goes round until
//! nothing changes. The tests of the rules look at its answers, since the acts
//! of one node do not show what becomes of a policy.

use crate::calls::order::Order;
use crate::calls::{Act, Calls, Doer, Place, Unit};
use crate::hir::{ContextRef, DefKind};
use crate::ty::{DefId, SiteId};
use ryo_sig::Effects;
use std::collections::{BTreeMap, BTreeSet};

/// When something runs, seen from the unit that asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum When {
    Now,
    Commit,
    Response,
    /// In a turn of its own, for which this unit does not answer.
    Elsewhere,
}

/// What a unit does, as far as it is known.
#[derive(Debug, Clone, Default, PartialEq)]
struct Found {
    effects: BTreeMap<When, Effects>,
    contexts: BTreeSet<ContextRef>,
    read: BTreeSet<DefId>,
    written: BTreeSet<DefId>,
    sql: bool,
    waits: bool,
    /// The policies that a `sudo` around the unit switches off.
    first: BTreeSet<SiteId>,
    /// Those that nothing switches off.
    second: BTreeSet<(When, SiteId)>,
}

/// The answer for a unit, in the words of its slots.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Answer {
    pub(super) effects: Effects,
    pub(super) after_commit: Effects,
    pub(super) after_response: Effects,
    pub(super) contexts: BTreeSet<ContextRef>,
    pub(super) policy_contexts: BTreeSet<ContextRef>,
    pub(super) read: BTreeSet<DefId>,
    pub(super) written: BTreeSet<DefId>,
    pub(super) sql: bool,
    pub(super) waits: bool,
}

/// What becomes of the two parts of a doer.
#[derive(Clone, Copy)]
enum Parts {
    AsTheyAre,
    /// Only the second is left.
    SwitchedOff,
    /// Both go to the second.
    Exposed,
}

pub(super) struct Fold<'c, 'p> {
    calls: &'c Calls<'p>,
    found: BTreeMap<Unit, Found>,
}

impl<'c, 'p> Fold<'c, 'p> {
    pub(super) fn of(calls: &'c Calls<'p>) -> Fold<'c, 'p> {
        let mut fold = Fold {
            calls,
            found: BTreeMap::new(),
        };
        let order = Order::of(calls);
        for group in order.groups() {
            loop {
                let mut is_done = true;
                for &unit in group {
                    let new = fold.unit(unit);
                    if fold.found.get(&unit) != Some(&new) {
                        fold.found.insert(unit, new);
                        is_done = false;
                    }
                }
                if is_done {
                    break;
                }
            }
        }
        fold
    }

    fn unit(&self, unit: Unit) -> Found {
        let mut found = Found::default();
        let (body, lambda) = match unit {
            Unit::Body(body) => (body, None),
            Unit::Lambda(body, lambda) => (body, Some(lambda)),
            Unit::Values(ty) => {
                for doer in self.calls.values(ty) {
                    self.add(&mut found, doer, Parts::AsTheyAre, When::Now, false);
                }
                return found;
            }
            Unit::Decoder(id) => {
                let known = |unit| self.waits(unit);
                for act in self.calls.decoder(id) {
                    self.act(&mut found, act, false);
                    found.waits |= self.calls.act_waits(act, &known);
                }
                return found;
            }
        };
        let is_off = self.calls.policies_are_off(body, lambda);
        if lambda.is_none() {
            for act in self.calls.header(body) {
                self.act(&mut found, act, is_off);
            }
        }
        let known = |unit| self.waits(unit);
        for node in self.calls.unit_nodes(unit) {
            for act in self.calls.acts(body, node) {
                self.act(&mut found, act, is_off);
            }
            found.waits |= self.calls.waits(body, node, &known);
        }
        found
    }

    fn waits(&self, unit: Unit) -> bool {
        self.found.get(&unit).is_some_and(|found| found.waits)
    }

    fn act(&self, found: &mut Found, act: &Act<'p>, is_off: bool) {
        match act {
            Act::Does { effects, .. } => {
                let now = found.effects.entry(When::Now).or_insert(Effects::NONE);
                *now = now.union(*effects);
            }
            Act::Runs(doer) => self.add(found, doer, Parts::AsTheyAre, When::Now, is_off),
            Act::Names(doer) => self.add(found, doer, Parts::Exposed, When::Now, is_off),
            Act::Given { place, what } => {
                let parts = match place {
                    Place::Sudo => Parts::SwitchedOff,
                    place if place.is_over() => Parts::AsTheyAre,
                    _ => Parts::Exposed,
                };
                let when = match place {
                    Place::AfterCommit => When::Commit,
                    Place::AfterResponse => When::Response,
                    Place::Page => When::Elsewhere,
                    _ => When::Now,
                };
                self.add(found, what, parts, when, is_off);
            }
            Act::Context(context) => {
                found.contexts.insert(*context);
            }
            Act::Reads(table) => {
                found.read.insert(*table);
            }
            Act::Writes(table) => {
                found.written.insert(*table);
            }
            Act::Policy { site, is_later, .. } => {
                if *is_later {
                    found.second.insert((When::Now, *site));
                } else if !is_off {
                    found.first.insert(*site);
                }
            }
            Act::Sql => found.sql = true,
        }
    }

    fn add(&self, found: &mut Found, doer: &Doer<'p>, parts: Parts, when: When, is_off: bool) {
        // What a block does later is later still if the block itself is.
        let later = |then: When| match (when, then) {
            (When::Now, then) => then,
            (When::Commit, When::Now) => When::Commit,
            (When::Commit, then) => then,
            (When::Response, _) => When::Response,
            (When::Elsewhere, _) => When::Elsewhere,
        };
        let mut effects = |then: When, effects: Effects| {
            let own = found.effects.entry(later(then)).or_insert(Effects::NONE);
            *own = own.union(effects);
        };
        let other = match doer {
            Doer::Unit(unit) => self.found.get(unit).cloned().unwrap_or_default(),
            Doer::Entry { entry, .. } => {
                let info = self.calls.library().get(*entry);
                effects(When::Now, info.expect("a known entry").effects);
                return;
            }
            Doer::Client(def) => {
                let DefKind::ClientFn(client) = &self.calls.program().def(*def).kind else {
                    panic!("{def:?} is no client function");
                };
                effects(When::Now, client.effects.expect("the slot is filled"));
                return;
            }
            Doer::Param(_) | Doer::Value => return,
        };
        for (&then, &all) in &other.effects {
            effects(then, all);
        }
        found.contexts.extend(&other.contexts);
        found.read.extend(&other.read);
        found.written.extend(&other.written);
        found.sql |= other.sql && when != When::Elsewhere;
        let second = other.second.iter();
        found
            .second
            .extend(second.map(|&(then, site)| (later(then), site)));
        match parts {
            Parts::AsTheyAre if !is_off => found.first.extend(&other.first),
            Parts::AsTheyAre | Parts::SwitchedOff => {}
            Parts::Exposed => {
                let first = other.first.iter();
                found
                    .second
                    .extend(first.map(|&site| (later(When::Now), site)));
            }
        }
    }

    /// The answer for a unit: its own, and what its policies do.
    pub(super) fn answer(&self, unit: Unit) -> Answer {
        let found = &self.found[&unit];
        let mut effects = found.effects.clone();
        let mut answer = Answer {
            contexts: found.contexts.clone(),
            read: found.read.clone(),
            written: found.written.clone(),
            sql: found.sql,
            waits: found.waits,
            ..Answer::default()
        };
        let first = found.first.iter().map(|&site| (When::Now, site));
        let mut pending: Vec<(When, SiteId)> = first.chain(found.second.iter().copied()).collect();
        let mut seen = BTreeSet::new();
        while let Some((when, site)) = pending.pop() {
            if !seen.insert((when, site)) {
                continue;
            }
            let program = self.calls.program();
            for body in program.bodies_of(crate::hir::BodyOwner::Site(site)) {
                let policy = &self.found[&Unit::Body(body)];
                answer.policy_contexts.extend(&policy.contexts);
                answer.read.extend(&policy.read);
                let own = effects.entry(when).or_insert(Effects::NONE);
                for &all in policy.effects.values() {
                    *own = own.union(all);
                }
                pending.extend(policy.first.iter().map(|&site| (when, site)));
                pending.extend(policy.second.iter().map(|&(_, site)| (when, site)));
            }
        }
        let of = |when| effects.get(&when).copied().unwrap_or(Effects::NONE);
        answer.effects = of(When::Now);
        answer.after_commit = of(When::Commit);
        answer.after_response = of(When::Response);
        answer
    }

    /// The contexts that a unit can read, for whatever reason.
    pub(super) fn all_contexts(&self, unit: Unit) -> BTreeSet<ContextRef> {
        let answer = self.answer(unit);
        answer
            .contexts
            .union(&answer.policy_contexts)
            .copied()
            .collect()
    }
}
