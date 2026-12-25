//! An order of the units in which what a unit uses comes before it.

use super::{Act, Calls, Doer, Unit};
use crate::hir::BodyOwner;
use rustc_hash::{FxHashMap, FxHashSet};

/// The strongly connected components of the units. A component comes after all
/// that its units use, and has the units that use each other.
///
/// Every unit is in one, also one without a use. The order depends on the
/// program alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    units: Vec<Unit>,
    /// Where each group ends in `units`.
    ends: Vec<usize>,
}

impl Order {
    /// Finds them, in time proportional to the acts.
    #[must_use]
    pub fn of(calls: &Calls<'_>) -> Order {
        let mut units: Vec<Unit> = Vec::new();
        for (id, body) in calls.program().bodies().iter() {
            units.push(Unit::Body(id));
            units.extend(body.lambdas().ids().map(|lambda| Unit::Lambda(id, lambda)));
        }
        units.extend(calls.value_types().into_iter().map(Unit::Values));
        units.extend(calls.decoders().map(Unit::Decoder));
        let places: FxHashMap<Unit, usize> = units
            .iter()
            .enumerate()
            .map(|(n, &unit)| (unit, n))
            .collect();
        let uses: Vec<Vec<usize>> = units
            .iter()
            .map(|&unit| {
                let mut used: Vec<usize> = Vec::new();
                each_use(calls, unit, &mut |unit| used.extend(places.get(&unit)));
                used.sort_unstable();
                used.dedup();
                used
            })
            .collect();
        let (sorted, ends) = components(&uses);
        Order {
            units: sorted.into_iter().map(|n| units[n]).collect(),
            ends,
        }
    }

    /// The components, callees first.
    pub fn groups(&self) -> impl Iterator<Item = &[Unit]> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(start, &end)| &self.units[start..end])
    }
}

/// The units of which not everything is known, because an error was reported in
/// them or in something that they use, or because something that they use has no
/// body or is in no manifest. Their slots are filled, and may lack
/// something. A rule that refuses what it does *not* find there says nothing
/// about such a unit; one that refuses what it finds does.
#[derive(Debug, Clone, Default)]
pub struct Gaps(FxHashSet<Unit>);

impl Gaps {
    /// Finds them.
    #[must_use]
    pub fn of(calls: &Calls<'_>, order: &Order) -> Gaps {
        let mut gaps = FxHashSet::default();
        for group in order.groups() {
            let has_gap = group.iter().any(|&unit| {
                let mut found = calls.has_gap(unit);
                each_use(calls, unit, &mut |used| found |= gaps.contains(&used));
                found
            });
            if has_gap {
                gaps.extend(group);
            }
        }
        Gaps(gaps)
    }

    /// Whether the unit is one.
    #[must_use]
    pub fn contains(&self, unit: Unit) -> bool {
        self.0.contains(&unit)
    }
}

/// Calls `f` with each unit whose answer the answer for `unit` needs.
pub fn each_use(calls: &Calls<'_>, unit: Unit, f: &mut dyn FnMut(Unit)) {
    let program = calls.program();
    let mut doer = |doer: &Doer<'_>| {
        if let Doer::Unit(unit) = doer {
            f(*unit);
        }
    };
    let mut act = |act: &Act<'_>| match act {
        Act::Runs(who) | Act::Names(who) | Act::Given { what: who, .. } => doer(who),
        Act::Policy { site, .. } => {
            for body in program.bodies_of(BodyOwner::Site(*site)) {
                doer(&Doer::Unit(Unit::Body(body)));
            }
        }
        Act::Does { .. } | Act::Context(_) | Act::Reads(_) | Act::Writes(_) | Act::Sql => {}
    };
    let body = match unit {
        Unit::Body(body) => {
            calls.header(body).iter().for_each(&mut act);
            body
        }
        Unit::Lambda(body, _) => body,
        Unit::Values(ty) => {
            calls.values(ty).iter().for_each(doer);
            return;
        }
        Unit::Decoder(id) => {
            calls.decoder(id).iter().for_each(act);
            return;
        }
    };
    for node in calls.unit_nodes(unit) {
        calls.acts(body, node).iter().for_each(&mut act);
    }
}

/// Tarjan's algorithm with its stack in a vector.
fn components(uses: &[Vec<usize>]) -> (Vec<usize>, Vec<usize>) {
    const NEW: usize = usize::MAX;
    let mut number = vec![NEW; uses.len()];
    let mut low = vec![0; uses.len()];
    let mut is_open = vec![false; uses.len()];
    let (mut open, mut path) = (Vec::new(), Vec::new());
    let (mut sorted, mut ends) = (Vec::new(), Vec::new());
    let mut next = 0;
    for start in 0..uses.len() {
        if number[start] != NEW {
            continue;
        }
        path.push((start, 0));
        while let Some(&mut (n, ref mut at)) = path.last_mut() {
            if *at == 0 {
                (number[n], low[n], is_open[n]) = (next, next, true);
                open.push(n);
                next += 1;
            }
            if let Some(&used) = uses[n].get(*at) {
                *at += 1;
                if number[used] == NEW {
                    path.push((used, 0));
                } else if is_open[used] {
                    low[n] = low[n].min(number[used]);
                }
                continue;
            }
            path.pop();
            if let Some(&(user, _)) = path.last() {
                low[user] = low[user].min(low[n]);
            }
            if low[n] == number[n] {
                let begin = sorted.len();
                while let Some(one) = open.pop() {
                    is_open[one] = false;
                    sorted.push(one);
                    if one == n {
                        break;
                    }
                }
                sorted[begin..].sort_unstable();
                ends.push(sorted.len());
            }
        }
    }
    (sorted, ends)
}
