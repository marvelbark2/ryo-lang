//! Which of several ways of one length is the first, found by looking at every
//! act that could begin one.

use crate::calls::{Act, Calls, Doer, Unit};
use crate::effects::marks::When;
use crate::effects::path::{Part, Paths, Step};
use crate::hir::{BodyOwner, DefKind, Node};
use ryo_sig::{Effect, Effects};
use std::cmp::Ordering;

/// What an act of a unit leads to: another unit, or an effect right there.
#[derive(Clone, Copy)]
struct Lead {
    node: Option<Node>,
    to: Option<Unit>,
    when: When,
}

/// The leads of a unit to an effect, in the order of its acts.
fn leads(calls: &Calls<'_>, unit: Unit, effect: Effect) -> Vec<Lead> {
    let mut all = Vec::new();
    let mut act = |node: Option<Node>, act: &Act<'_>, is_off: bool| {
        let mut lead = |to, when| all.push(Lead { node, to, when });
        let mut doer = |doer: &Doer<'_>, when: When| {
            let effects = match doer {
                Doer::Unit(unit) => return lead(Some(*unit), when),
                Doer::Entry { entry, .. } => calls.library().get(*entry).map(|info| info.effects),
                Doer::Client(def) => match &calls.program().def(*def).kind {
                    DefKind::ClientFn(client) => client.effects,
                    _ => None,
                },
                Doer::Param(_) | Doer::Value => None,
            };
            if effects.is_some_and(|effects| effects.contains(effect)) {
                lead(None, when);
            }
        };
        match act {
            Act::Does { effects, .. } if Effects::contains(*effects, effect) => {
                lead(None, When::Now);
            }
            Act::Runs(who) | Act::Names(who) => doer(who, When::Now),
            Act::Given { place, what } => {
                if let Some(when) = When::of(*place) {
                    doer(what, when);
                }
            }
            Act::Policy { site, is_later, .. } if *is_later || !is_off => {
                for body in calls.program().bodies_of(BodyOwner::Site(*site)) {
                    lead(Some(Unit::Body(body)), When::Now);
                }
            }
            _ => {}
        }
    };
    let (body, lambda) = match unit {
        Unit::Body(body) => (body, None),
        Unit::Lambda(body, lambda) => (body, Some(lambda)),
        Unit::Values(ty) => {
            for doer in calls.values(ty) {
                act(None, &Act::Runs(doer.clone()), false);
            }
            return all;
        }
        Unit::Decoder(id) => {
            for one in calls.decoder(id) {
                act(None, one, false);
            }
            return all;
        }
    };
    if lambda.is_none() {
        for one in calls.header(body) {
            act(None, one, false);
        }
    }
    let is_off = calls.policies_are_off(body, lambda);
    for node in calls.unit_nodes(unit) {
        for one in calls.acts(body, node) {
            act(Some(node), one, is_off);
        }
    }
    all
}

/// The way that has to be shown from here, if those from everywhere else are
/// right.
pub fn first_way(
    calls: &Calls<'_>,
    paths: &Paths,
    effect: Effect,
    unit: Unit,
    part: Part,
) -> Vec<Step> {
    let Some((length, _)) = paths.end(unit, part) else {
        return Vec::new();
    };
    for lead in leads(calls, unit, effect) {
        let Lead { node, to, when } = lead;
        let step = Step { unit, node, to };
        let Some(to) = to else {
            if length == 1 && when.part(Part::Effects) == part {
                return vec![step];
            }
            continue;
        };
        let parts = Part::ALL.into_iter();
        let parts = parts.filter(|&then| when.part(then) == part);
        let on = parts.filter(|&then| paths.end(to, then).is_some_and(|end| end.0 + 1 == length));
        let ways = on.map(|then| paths.steps(to, then).collect::<Vec<Step>>());
        let best = ways.min_by(|one, other| compare(calls, effect, one, other));
        if let Some(rest) = best {
            return std::iter::once(step).chain(rest).collect();
        }
    }
    Vec::new()
}

/// Two ways from one unit, by where they part.
fn compare(calls: &Calls<'_>, effect: Effect, one: &[Step], other: &[Step]) -> Ordering {
    let mut pairs = one.iter().zip(other);
    let Some((one, other)) = pairs.find(|(one, other)| one != other) else {
        return Ordering::Equal;
    };
    let all = leads(calls, one.unit, effect);
    let place = |step: &Step| {
        all.iter()
            .position(|lead| (lead.node, lead.to) == (step.node, step.to))
    };
    place(one).cmp(&place(other))
}
