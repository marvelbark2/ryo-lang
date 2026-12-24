//! What was begun and is not done, and which of it needs each other.
//!
//! A declaration that looks into another one needs all of it. Which ones it
//! looks into shows only while it is read. So the declarations are gone
//! through along the needs as they show: what is needed comes to the end of a
//! path, after the one that needs it. If something is needed that is on the
//! path already, then all from there to the end need each other. From then on
//! they are one *unit*: no member can look into another one, and all are done
//! when the last of them is.
//!
//! Only members of the last unit are gone on with, and everything that they
//! need outside of it is done before them, in units that come after theirs.
//! So whether a look is denied depends on one thing: whether the two need each
//! other in the end. No look has to be answered again when that comes out, and
//! where the reading began does not matter.
//!
//! What a member has found out can be there before its unit is done. Whoever
//! needs it from a later unit has come from there, so the two units are one.
//! That is why nobody may take anything without asking where it stands, also
//! if it is there.
//!
//! Each thing comes onto the path once and leaves it once, and two units that
//! have become one are never parted. So all of this takes time linear in the
//! things and in their needs.

use super::look::Need;
use rustc_hash::FxHashMap;

/// What was begun and is not done.
#[derive(Debug, Default)]
pub(super) struct Path {
    things: Vec<Need>,
    /// Where each of them stands.
    places: FxHashMap<Need, usize>,
    /// The units, each from where the one before ends.
    units: Vec<Unit>,
    /// What can be gone on with, also in the order of the units.
    ready: Vec<Need>,
    /// Aliases that wait for another member of their unit.
    waiting: FxHashMap<Need, Vec<Need>>,
}

#[derive(Debug, Clone, Copy)]
struct Unit {
    /// Where its things begin.
    things: usize,
    /// Where those begin that can be gone on with.
    ready: usize,
    /// Whether a member has asked for another one.
    is_ring: bool,
}

/// Where something is that is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Where {
    /// In the last unit, like the one that asks.
    Here,
    /// On the path, in a unit before that.
    Earlier,
    /// Not on the path: it is done, or not begun.
    Away,
}

/// A unit that is done.
#[derive(Debug)]
pub(super) struct Done {
    pub(super) members: Vec<Need>,
    /// Whether a declaration in it was denied a look at another one.
    pub(super) is_ring: bool,
}

impl Path {
    /// What to go on with, until nothing is left.
    pub(super) fn next(&self) -> Option<Need> {
        self.ready.last().copied()
    }

    pub(super) fn find(&self, need: Need) -> Where {
        match (self.places.get(&need), self.units.last()) {
            (Some(&place), Some(last)) if place >= last.things => Where::Here,
            (Some(_), _) => Where::Earlier,
            (None, _) => Where::Away,
        }
    }

    /// Says that a declaration of the last unit was denied a look at a member
    /// of it.
    pub(super) fn deny(&mut self) {
        if let Some(last) = self.units.last_mut() {
            last.is_ring = true;
        }
    }

    /// Puts something onto the path that is not begun.
    pub(super) fn begin(&mut self, need: Need) {
        self.units.push(Unit {
            things: self.things.len(),
            ready: self.ready.len(),
            is_ring: false,
        });
        self.places.insert(need, self.things.len());
        self.things.push(need);
        self.ready.push(need);
    }

    /// Says that the [`next`](Path::next) one needs something first.
    ///
    /// If that is earlier on the path, the next one asks again as a member of the
    /// larger unit. A declaration is denied the look then. An alias is not: it
    /// only wants to know where the other one leads, and is asked again when
    /// that is known. Aliases that wait for each other alone are left when
    /// the rest of their unit is done, and lead nowhere.
    #[must_use]
    pub(super) fn wait(&mut self, need: Need) -> Option<Done> {
        match self.find(need) {
            Where::Away => {
                self.begin(need);
                None
            }
            Where::Earlier => {
                let place = self.places[&need];
                let mut is_ring = false;
                while let Some(last) = self.units.pop_if(|last| last.things > place) {
                    is_ring |= last.is_ring;
                }
                if let Some(last) = self.units.last_mut() {
                    last.is_ring |= is_ring;
                }
                None
            }
            Where::Here => {
                if let Some(alias) = self.ready.pop() {
                    self.waiting.entry(need).or_default().push(alias);
                }
                self.close()
            }
        }
    }

    /// Says that the [`next`](Path::next) one is done, and gives its unit if
    /// all of it is.
    #[must_use]
    pub(super) fn done(&mut self) -> Option<Done> {
        let one = self.ready.pop()?;
        if let Some(waiting) = self.waiting.remove(&one) {
            self.ready.extend(waiting);
        }
        self.close()
    }

    /// Takes the last unit from the path if nothing in it can be gone on with.
    fn close(&mut self) -> Option<Done> {
        let last = self.units.pop_if(|last| last.ready == self.ready.len())?;
        let members: Vec<Need> = self.things.drain(last.things..).collect();
        for one in &members {
            self.places.remove(one);
            self.waiting.remove(one);
        }
        Some(Done {
            members,
            is_ring: last.is_ring,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::look::Way;
    use super::*;
    use crate::ty::{DefId, Id};

    fn all_of(n: usize) -> Need {
        Need::Contents(DefId::new(n))
    }

    fn root_of(n: usize) -> Need {
        Need::Lead(DefId::new(n), Way::Names)
    }

    #[test]
    fn a_ring_stays_one_in_a_larger_unit() {
        let mut path = Path::default();
        path.begin(root_of(0));
        assert!(path.wait(all_of(1)).is_none());
        assert_eq!(path.find(all_of(1)), Where::Here);
        path.deny();
        // The first one is an alias, and nobody is denied a look at it.
        assert!(path.wait(root_of(0)).is_none());
        assert_eq!(path.find(root_of(0)), Where::Here);
        assert!(path.done().is_none());
        let done = path.done().expect("both are done");
        assert_eq!(done.members, [root_of(0), all_of(1)]);
        assert!(done.is_ring);
        assert_eq!(path.next(), None);
    }

    #[test]
    fn aliases_that_wait_for_each_other_are_left_and_forgotten() {
        let mut path = Path::default();
        for _ in 0..2 {
            path.begin(root_of(0));
            assert!(path.wait(root_of(1)).is_none());
            assert!(path.wait(root_of(0)).is_none());
            assert_eq!(path.next(), Some(root_of(1)));
            assert!(path.wait(root_of(0)).is_none());
            let done = path.wait(root_of(1)).expect("nothing can go on");
            assert_eq!(done.members, [root_of(0), root_of(1)]);
            assert!(!done.is_ring);
            assert_eq!(path.find(root_of(1)), Where::Away);
        }
        // Nobody waits for it any more.
        path.begin(root_of(1));
        let done = path.done().expect("it is alone");
        assert_eq!(done.members, [root_of(1)]);
        assert_eq!(path.next(), None);
    }

    #[test]
    fn who_waits_goes_on_when_the_other_one_is_done() {
        let mut path = Path::default();
        path.begin(root_of(0));
        assert!(path.wait(all_of(0)).is_none());
        assert!(path.wait(root_of(1)).is_none());
        assert!(path.wait(root_of(0)).is_none());
        assert!(path.wait(root_of(0)).is_none());
        // The declaration does not need the second alias to be done.
        assert_eq!(path.next(), Some(all_of(0)));
        assert!(path.done().is_none());
        assert_eq!(path.next(), Some(root_of(0)));
        assert!(path.done().is_none());
        assert_eq!(path.next(), Some(root_of(1)));
        let done = path.done().expect("all are done");
        assert_eq!(done.members.len(), 3);
    }
}
