//! Which types are complete, while some of them are still being defined.
//!
//! What follows from a type depends on the types that it names, and on those
//! that they name. So it can be known as soon as each of them is there, and
//! no other type has to be. [`Open`] is told of each type what it names, and
//! says which types have become complete by that.
//!
//! # How
//!
//! Types that name each other in a circle become complete together, so they
//! are one *group*. A group that is not complete has a *way*: a type that one
//! of its members names and that is missing, or is in another group that is
//! not complete. Whoever follows the ways comes to a missing type at last.
//!
//! When a type is defined, what it names is looked at in turn. Complete types
//! are nothing to wait for. A type whose ways do not lead back to the group
//! is the way of the group from now on, and that is all. If they do lead
//! back, all groups on them are in one circle and become one group, whose
//! names are looked at further. A group with no names left is complete, and
//! those that had their way to it look for another one.
//!
//! So each name is looked at once, and two groups are joined once for each
//! type at most. What is left is the question whether the ways from one group
//! lead to another. It is asked from both sides at once, one step at a time,
//! and so costs no more than the shorter answer: the ways upwards, or all
//! that wait for the other group. A type for which nobody waits, as each has
//! that is added after what it names, costs one step.
//!
//! ## Alternatives rejected
//!
//! - **Nothing is known before every type is there**: a function is built
//!   while an enum of the function around it is still open, and it can
//!   compare values of types that have nothing to do with that enum.
//! - **A search from each type that is defined** through all that it leads
//!   to: an enum of n cases that are defined one after the other is then
//!   searched n times.
//! - **To count what is missing for each set of types that hang together in
//!   any way**: a type would also wait for those that only name it.

use std::collections::HashMap;

/// What is known of a type.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum State {
    /// It is not defined, or not there.
    #[default]
    Missing,
    /// It is not complete. It is in the group of this type, and the first
    /// one of a group names itself.
    Waits(u32),
    Complete,
}

/// Types that name each other in a circle, or one alone.
#[derive(Clone, Debug, Default)]
struct Group {
    members: Vec<u32>,
    /// What the members name and nobody has looked at yet.
    names: Vec<u32>,
    /// Why it is not complete; none while that is asked.
    way: Option<u32>,
    /// A member of each group whose way leads here, and of some that have
    /// become a part of this one since.
    waiting: Vec<u32>,
}

impl Group {
    fn size(&self) -> usize {
        self.members.len() + self.names.len() + self.waiting.len()
    }
}

/// The types that are not complete (this module's notes).
#[derive(Clone, Debug, Default)]
pub(super) struct Open {
    states: Vec<State>,
    /// By their first types.
    groups: HashMap<u32, Group>,
    /// For each missing type, a member of each group whose way it is.
    missing: HashMap<u32, Vec<u32>>,
}

impl Open {
    fn state(&self, t: u32) -> State {
        self.states.get(t as usize).copied().unwrap_or_default()
    }

    fn set(&mut self, t: u32, state: State) {
        let t = t as usize;
        if self.states.len() <= t {
            self.states.resize(t + 1, State::Missing);
        }
        self.states[t] = state;
    }

    /// Notes that a type is complete, before anything names it.
    pub(super) fn complete(&mut self, t: u32) {
        self.set(t, State::Complete);
    }

    /// Defines a type that names these ones, and gives the groups that are
    /// complete by that: each after those that it names.
    pub(super) fn define(&mut self, t: u32, names: Vec<u32>) -> Vec<Vec<u32>> {
        self.set(t, State::Waits(t));
        let group = Group {
            members: vec![t],
            names,
            way: None,
            waiting: self.missing.remove(&t).unwrap_or_default(),
        };
        self.groups.insert(t, group);
        let (mut ask, mut complete) = (vec![t], Vec::new());
        while let Some(t) = ask.pop() {
            let Some(g) = self.find_way(t) else { continue };
            let Some(group) = self.groups.remove(&g) else {
                continue;
            };
            for m in &group.members {
                self.set(*m, State::Complete);
            }
            for w in group.waiting {
                // The others have become a part of this group.
                if let Some(w) = self.group_of(w)
                    && let Some(group) = self.groups.get_mut(&w)
                {
                    group.way = None;
                    ask.push(w);
                }
            }
            complete.push(group.members);
        }
        complete
    }

    /// The group of a type that waits.
    fn group_of(&self, t: u32) -> Option<u32> {
        let mut at = t;
        // The smaller group always joins the larger one, so this is short.
        loop {
            match self.state(at) {
                State::Waits(next) if next == at => return Some(at),
                State::Waits(next) => at = next,
                State::Missing | State::Complete => return None,
            }
        }
    }

    /// Looks for a way for the group of `t`, if it has none, and gives the
    /// group if there is none: it is complete.
    fn find_way(&mut self, t: u32) -> Option<u32> {
        let mut g = self.group_of(t)?;
        loop {
            let group = self.groups.get_mut(&g)?;
            if group.way.is_some() {
                return None;
            }
            let Some(name) = group.names.pop() else {
                return Some(g);
            };
            let waiting = match self.state(name) {
                State::Complete => continue,
                State::Missing => self.missing.entry(name).or_default(),
                State::Waits(_) => {
                    let to = self.group_of(name)?;
                    if self.leads_to(to, g) {
                        g = self.join(to, g);
                        continue;
                    }
                    &mut self.groups.get_mut(&to)?.waiting
                }
            };
            waiting.push(g);
            self.groups.get_mut(&g)?.way = Some(name);
            return None;
        }
    }

    /// The group to which the way of a group leads, if it leads to one.
    fn next(&self, g: u32) -> Option<u32> {
        self.group_of(self.groups.get(&g)?.way?)
    }

    /// Whether the ways from one group come to another one, which has none
    /// itself, or both are the same.
    fn leads_to(&self, from: u32, to: u32) -> bool {
        let mut up = from;
        // From `to` down to all that lead there: a group, and how many of
        // those that wait for it were looked at.
        let mut down = vec![(to, 0)];
        loop {
            if up == to {
                return true;
            }
            let Some(next) = self.next(up) else {
                return false;
            };
            up = next;
            let Some((g, looked_at)) = down.last_mut() else {
                return false;
            };
            let waiting = self.groups.get(g).map_or(&[][..], |g| &g.waiting);
            let Some(w) = waiting.get(*looked_at) else {
                down.pop();
                continue;
            };
            *looked_at += 1;
            let w = self.group_of(*w).filter(|w| w != g);
            if w == Some(from) {
                return true;
            }
            down.extend(w.map(|w| (w, 0)));
        }
    }

    /// Makes one group of all on the ways from one group to another one,
    /// and gives it.
    fn join(&mut self, from: u32, to: u32) -> u32 {
        let on_the_way = std::iter::successors(Some(from), |g| self.next(*g));
        let on_the_way: Vec<u32> = on_the_way.take_while(|g| *g != to).collect();
        on_the_way.into_iter().fold(to, |a, b| self.unite(a, b))
    }

    /// Makes one group of two, without a way, and gives it.
    fn unite(&mut self, a: u32, b: u32) -> u32 {
        let size = |g: u32| self.groups.get(&g).map_or(0, Group::size);
        let (large, small) = if size(a) < size(b) { (b, a) } else { (a, b) };
        let part = self.groups.remove(&small).unwrap_or_default();
        self.set(small, State::Waits(large));
        let group = self.groups.entry(large).or_default();
        group.members.extend(part.members);
        group.names.extend(part.names);
        group.waiting.extend(part.waiting);
        group.way = None;
        large
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The types to which a type leads, itself among them.
    fn led_to(names: &[Vec<u32>], from: u32) -> Vec<bool> {
        let (mut seen, mut work) = (vec![false; names.len()], vec![from]);
        while let Some(t) = work.pop() {
            if !std::mem::replace(&mut seen[t as usize], true) {
                work.extend(&names[t as usize]);
            }
        }
        seen
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(3000))]
        /// Types that name each other in any way are defined in any order.
        /// Each is complete as soon as all that it leads to are defined, and
        /// comes together with those that lead back to it.
        #[test]
        fn a_type_is_complete_when_all_that_it_leads_to_is_there(
            types in prop::collection::vec(
                (any::<u16>(), prop::collection::vec(any::<u8>(), 0..4)),
                1..24,
            ),
        ) {
            let n = types.len();
            let names = types.iter().map(|(_, names)| {
                names.iter().map(|t| u32::from(*t) % n as u32).collect()
            });
            let names: Vec<Vec<u32>> = names.collect();
            let leads: Vec<_> = (0..n).map(|t| led_to(&names, t as u32)).collect();
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by_key(|t| types[*t].0);

            let (mut open, mut defined) = (Open::default(), vec![false; n]);
            let mut complete = vec![false; n];
            for t in order {
                defined[t] = true;
                for group in open.define(t as u32, names[t].clone()) {
                    let first = group[0] as usize;
                    for t in 0..n {
                        let in_circle = leads[first][t] && leads[t][first];
                        prop_assert_eq!(group.contains(&(t as u32)), in_circle);
                    }
                    for t in &group {
                        prop_assert!(!std::mem::replace(&mut complete[*t as usize], true));
                    }
                    // What it leads to has come before it.
                    prop_assert!((0..n).all(|t| !leads[first][t] || complete[t]));
                }
                for t in 0..n {
                    let all = (0..n).all(|to| !leads[t][to] || defined[to]);
                    prop_assert_eq!(complete[t], all, "{}", t);
                }
            }
        }
    }
}
