//! Where errors go: a graph of units and `catch`es, and the least fixpoint
//! over it.
//!
//! What a `catch` or a use lets through depends on the error and on which of
//! the four sets it is in, and on nothing else that is thrown. So the errors
//! do not meet, and for each of them the least fixpoint is what can be reached
//! from where it is thrown. [`Flow::spread`] looks for that, one error after the
//! other: an error in one of the four sets of a unit goes along each use of the
//! unit once, and is decided once at each `catch` on the way.

use rustc_hash::FxHashMap;

/// Some of the four sets that a unit has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Kinds(u8);

impl Kinds {
    pub(super) const NONE: Kinds = Kinds(0);
    /// Its own errors.
    pub(super) const OWN: Kinds = Kinds(1);
    /// Those of policies that a `sudo` around the unit switches off.
    pub(super) const FIRST: Kinds = Kinds(2);
    /// Those of policies that nothing switches off.
    pub(super) const SECOND: Kinds = Kinds(4);
    /// Those of streams, thrown to whoever reads.
    pub(super) const LATER: Kinds = Kinds(8);

    const fn and(self, other: Kinds) -> Kinds {
        Kinds(self.0 | other.0)
    }

    const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// Notes that these have come, and returns those that had not before.
    fn arrive(&mut self, new: Kinds) -> Kinds {
        let fresh = Kinds(new.0 & !self.0);
        self.0 |= new.0;
        fresh
    }

    const fn only(self, other: Kinds) -> Kinds {
        Kinds(self.0 & other.0)
    }
}

/// Into which sets of the user the sets of a unit go: four bits for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Moves(u16);

impl Moves {
    /// Each into the same.
    pub(super) const AS_THEY_ARE: Moves =
        Moves::of([Kinds::OWN, Kinds::FIRST, Kinds::SECOND, Kinds::LATER]);
    /// The same without the first part of policies, which is switched off.
    pub(super) const WITHOUT_FIRST: Moves =
        Moves::of([Kinds::OWN, Kinds::NONE, Kinds::SECOND, Kinds::LATER]);
    /// The first part of policies into the second: nobody can switch it off.
    pub(super) const EXPOSED: Moves =
        Moves::of([Kinds::OWN, Kinds::SECOND, Kinds::SECOND, Kinds::LATER]);
    /// All into the first part of policies.
    pub(super) const POLICY: Moves = Moves::of([Kinds::FIRST; 4]);
    /// All into the later errors.
    pub(super) const LATER: Moves = Moves::of([Kinds::LATER; 4]);

    const fn of(to: [Kinds; 4]) -> Moves {
        let (mut all, mut n) = (0, 0);
        while n < to.len() {
            all |= (to[n].0 as u16) << (4 * n);
            n += 1;
        }
        Moves(all)
    }

    const fn apply(self, from: Kinds) -> Kinds {
        let (mut to, mut n) = (Kinds::NONE, 0);
        while n < 4 {
            if from.0 & (1 << n) != 0 {
                to = to.and(Kinds((self.0 >> (4 * n)) as u8 & 15));
            }
            n += 1;
        }
        to
    }
}

/// Where an error comes out next: at a `catch`, or of a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Spot(u32);

impl Spot {
    const IS_CATCH: u32 = 1 << 31;

    pub(super) fn unit(unit: u32) -> Spot {
        debug_assert!(unit & Spot::IS_CATCH == 0, "too many units");
        Spot(unit)
    }

    pub(super) fn catch(catch: u32) -> Spot {
        debug_assert!(catch & Spot::IS_CATCH == 0, "too many catches");
        Spot(catch | Spot::IS_CATCH)
    }
}

/// What a `catch` does with what its operand throws (§9.8(3)).
#[derive(Debug, Clone, Copy)]
pub(super) struct Catch {
    /// Where that comes out which it does not take.
    pub(super) outer: Spot,
    /// Whether it takes every error.
    pub(super) takes_all: bool,
    /// Whether it leaves the later errors, also of what it takes.
    pub(super) keeps_later: bool,
}

/// A unit that something at a spot makes use of.
#[derive(Debug, Clone, Copy)]
struct Use {
    unit: u32,
    at: Spot,
    moves: Moves,
}

/// Units with what they throw by themselves and which others they use. Units,
/// `catch`es and errors are numbers here.
#[derive(Debug, Default)]
pub(super) struct Flow {
    units: u32,
    catches: Vec<Catch>,
    /// Each error with a `catch` that takes it by its name.
    named: Vec<(u32, u32)>,
    /// Each error with where it is thrown, and into which sets it goes.
    thrown: Vec<(u32, (Spot, Kinds))>,
    uses: Vec<Use>,
    /// The place in `uses` of a unit that is used at a spot, for the spots of the
    /// body that is read.
    places: FxHashMap<(u32, Spot), u32>,
}

fn number(count: usize) -> u32 {
    u32::try_from(count).expect("it is numbered by `u32`")
}

#[cfg(test)]
thread_local! {
    /// How many [steps](step) this thread has taken.
    pub(super) static STEPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Notes that something was looked at so many times. The loops over what grows with
/// a program say it, and the tests compare the sum with the bound that is promised.
/// Outside of tests it does nothing.
#[inline]
pub(super) fn step(count: usize) {
    #[cfg(test)]
    STEPS.set(STEPS.get() + count);
    #[cfg(not(test))]
    let _ = count;
}

impl Flow {
    /// Adds this many units, and returns the number of the first.
    pub(super) fn add_units(&mut self, count: usize) -> u32 {
        let first = self.units;
        self.units = number(first as usize + count);
        first
    }

    /// Adds a `catch`.
    pub(super) fn add_catch(&mut self, catch: Catch) -> u32 {
        self.catches.push(catch);
        number(self.catches.len() - 1)
    }

    /// How many there are.
    pub(super) fn catches(&self) -> u32 {
        number(self.catches.len())
    }

    /// Says of a `catch` that it leaves the later errors.
    pub(super) fn keep_later(&mut self, catch: u32) {
        self.catches[catch as usize].keeps_later = true;
    }

    /// Says of a `catch` that it takes this error.
    pub(super) fn take(&mut self, catch: u32, error: u32) {
        self.named.push((error, catch));
    }

    /// Says that an error is thrown at a spot.
    pub(super) fn throw(&mut self, at: Spot, error: u32, kinds: Kinds) {
        self.thrown.push((error, (at, kinds)));
    }

    /// Says that nothing more is used at the spots that there are, but for units
    /// of which nothing was said yet. The places of uses then need not be kept: the
    /// map stays as small as one body is.
    pub(super) fn close_body(&mut self) {
        // To clear a map costs what it has room for, so one that has much is not
        // worth it.
        if self.places.capacity() > 1 << 10 {
            self.places = FxHashMap::default();
        } else {
            self.places.clear();
        }
    }

    /// Says that a unit is used at a spot. However often it is before the
    /// [body ends](Flow::close_body), that is one use.
    pub(super) fn add_use(&mut self, at: Spot, unit: u32, moves: Moves) {
        let new = number(self.uses.len());
        let place = *self.places.entry((unit, at)).or_insert(new);
        if place == new {
            self.uses.push(Use { unit, at, moves });
        } else {
            self.uses[place as usize].moves.0 |= moves.0;
        }
    }

    /// Calls `found` with each error and each unit that throws it, once for the
    /// two: the errors by their numbers from 0 to `errors`, the units in some
    /// order that depends on nothing but the graph.
    ///
    /// The marks of one error are taken back before the next, by the list of
    /// what was marked, so an error costs what it reaches and nothing more.
    pub(super) fn spread(&self, errors: u32, mut found: impl FnMut(u32, u32)) {
        let thrown = Groups::of(errors, &self.thrown);
        let named = Groups::of(errors, &self.named);
        let uses: Vec<(u32, (Spot, Moves))> = self
            .uses
            .iter()
            .map(|u| (u.unit, (u.at, u.moves)))
            .collect();
        let users = Groups::of(self.units, &uses);
        drop(uses);
        let mut marks = Marks {
            catches: &self.catches,
            // The error that a `catch` was last seen to take by its name.
            takes: vec![u32::MAX; self.catches.len()],
            at_catches: vec![Kinds::NONE; self.catches.len()],
            of_units: vec![Kinds::NONE; self.units as usize],
            seen: Vec::new(),
            pending: Vec::new(),
        };
        for error in 0..errors {
            step(1 + named.get(error).len());
            for &catch in named.get(error) {
                marks.takes[catch as usize] = error;
            }
            for &(at, kinds) in thrown.get(error) {
                marks.arrive(error, at, kinds);
            }
            while let Some((unit, kinds)) = marks.pending.pop() {
                step(1);
                for &(at, moves) in users.get(unit) {
                    step(1);
                    marks.arrive(error, at, moves.apply(kinds));
                }
            }
            step(marks.seen.len());
            for spot in std::mem::take(&mut marks.seen) {
                if spot.0 & Spot::IS_CATCH != 0 {
                    marks.at_catches[(spot.0 & !Spot::IS_CATCH) as usize] = Kinds::NONE;
                } else {
                    marks.of_units[spot.0 as usize] = Kinds::NONE;
                    found(error, spot.0);
                }
            }
        }
    }
}

/// How far one error has come.
struct Marks<'f> {
    catches: &'f [Catch],
    takes: Vec<u32>,
    /// In which sets it came out of the operand of each `catch`.
    at_catches: Vec<Kinds>,
    /// In which sets of each unit it is.
    of_units: Vec<Kinds>,
    /// Every spot at which there is one.
    seen: Vec<Spot>,
    /// Sets of units that whoever uses these does not know yet.
    pending: Vec<(u32, Kinds)>,
}

impl Marks<'_> {
    /// Takes the error from a spot outwards, to the unit or to the `catch` that
    /// takes it, or to where it has been before.
    fn arrive(&mut self, error: u32, mut at: Spot, mut kinds: Kinds) {
        while !kinds.is_none() {
            step(1);
            let is_catch = at.0 & Spot::IS_CATCH != 0;
            let place = (at.0 & !Spot::IS_CATCH) as usize;
            let mark = match is_catch {
                true => &mut self.at_catches[place],
                false => &mut self.of_units[place],
            };
            if mark.is_none() {
                self.seen.push(at);
            }
            kinds = mark.arrive(kinds);
            if !is_catch {
                if !kinds.is_none() {
                    self.pending.push((at.0, kinds));
                }
                return;
            }
            let catch = &self.catches[place];
            if catch.takes_all || self.takes[place] == error {
                kinds = match catch.keeps_later {
                    true => kinds.only(Kinds::LATER),
                    false => Kinds::NONE,
                };
            }
            at = catch.outer;
        }
    }
}

/// Items by a number, those of one number side by side in the order given.
pub(super) struct Groups<T> {
    /// Where the items of each number start, and the end of the last.
    starts: Vec<u32>,
    items: Vec<T>,
}

impl<T: Copy> Groups<T> {
    /// Items with numbers below `count`.
    pub(super) fn of(count: u32, all: &[(u32, T)]) -> Groups<T> {
        // The places are counted by `u32`, so there cannot be more.
        number(all.len());
        step(count as usize + all.len());
        let mut starts = vec![0_u32; count as usize + 1];
        for &(n, _) in all {
            starts[n as usize + 1] += 1;
        }
        for n in 1..starts.len() {
            starts[n] += starts[n - 1];
        }
        let Some(&(_, any)) = all.first() else {
            return Groups {
                starts,
                items: Vec::new(),
            };
        };
        let mut next = starts.clone();
        let mut items = vec![any; all.len()];
        for &(n, item) in all {
            let place = &mut next[n as usize];
            items[*place as usize] = item;
            *place += 1;
        }
        Groups { starts, items }
    }

    pub(super) fn get(&self, n: u32) -> &[T] {
        let (start, end) = (self.starts[n as usize], self.starts[n as usize + 1]);
        &self.items[start as usize..end as usize]
    }
}
