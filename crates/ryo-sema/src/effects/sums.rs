//! What the function values of a type do together, and what reads a value.
//!
//! Neither [a type](Unit::Values) nor [a decoder](Unit::Decoder) has slots, so
//! whoever wants to know adds up what is in it. Three do, each by a measure of
//! its own: [`Found`](super::found::Found) by effects, the rule on idle calls by
//! whether anything can happen at all, and [the places](super::again::places) at
//! which contexts need themselves by which of them something needs.
//!
//! A sum is kept, and serves whoever asks next. Otherwise a program in which
//! each function calls one value of the same type would cost the square of its
//! functions.

use crate::calls::{Act, Calls, DecoderId, Doer, Unit};
use crate::ty::TypeId;
use rustc_hash::FxHashMap;

/// Something that acts add up to. Its default is what nothing adds up to.
pub(super) trait Sum: Copy + Default + PartialEq {
    fn union(self, other: Self) -> Self;
}

/// The sums that are known so far.
#[derive(Debug, Clone)]
pub(super) struct Sums<S> {
    values: FxHashMap<TypeId, S>,
    decoders: FxHashMap<DecoderId, S>,
    /// How often a loop looked at a member of a type, or at an act or a user
    /// of a decoder.
    pub(super) steps: usize,
}

impl<S> Default for Sums<S> {
    fn default() -> Sums<S> {
        Sums {
            values: FxHashMap::default(),
            decoders: FxHashMap::default(),
            steps: 0,
        }
    }
}

/// Adds up by some measure.
pub(super) trait Adds<'c, 'p: 'c> {
    type Sum: Sum;

    fn calls(&self) -> &'c Calls<'p>;

    fn sums(&mut self) -> &mut Sums<Self::Sum>;

    /// What an act comes to.
    fn act(&mut self, act: &Act<'_>) -> Self::Sum;

    /// What a doer comes to.
    fn doer(&mut self, doer: &Doer<'_>) -> Self::Sum;

    /// All that a function value of this type may do. No member is a summary.
    fn values(&mut self, ty: TypeId) -> Self::Sum {
        if let Some(&known) = self.sums().values.get(&ty) {
            return known;
        }
        let mut sum = Self::Sum::default();
        for doer in self.calls().values(ty) {
            self.sums().steps += 1;
            sum = sum.union(self.doer(doer));
        }
        self.sums().values.insert(ty, sum);
        sum
    }

    /// A decoder with all that it uses. These are found together, so that each
    /// is looked at once, whoever asks first.
    fn decoder(&mut self, id: DecoderId) -> Self::Sum {
        if let Some(&known) = self.sums().decoders.get(&id) {
            return known;
        }
        let calls = self.calls();
        let mut places = FxHashMap::default();
        places.insert(id, 0);
        // Each with what it has so far, and by whom it is used.
        let mut all = vec![(id, Self::Sum::default(), Vec::new())];
        let mut at = 0;
        while at < all.len() {
            for act in calls.decoder(all[at].0) {
                self.sums().steps += 1;
                let sum = match act {
                    Act::Runs(Doer::Unit(Unit::Decoder(held))) => {
                        match self.sums().decoders.get(held) {
                            Some(&known) => known,
                            None => {
                                let place = *places.entry(*held).or_insert(all.len());
                                if place == all.len() {
                                    all.push((*held, Self::Sum::default(), Vec::new()));
                                }
                                all[place].2.push(at);
                                continue;
                            }
                        }
                    }
                    act => self.act(act),
                };
                all[at].1 = all[at].1.union(sum);
            }
            at += 1;
        }
        let mut pending: Vec<usize> = (0..all.len()).collect();
        while let Some(at) = pending.pop() {
            let sum = all[at].1;
            for n in 0..all[at].2.len() {
                self.sums().steps += 1;
                let user = all[at].2[n];
                let more = all[user].1.union(sum);
                if more != all[user].1 {
                    all[user].1 = more;
                    pending.push(user);
                }
            }
        }
        let answer = all[0].1;
        let answers = all.into_iter().map(|(id, sum, _)| (id, sum));
        self.sums().decoders.extend(answers);
        answer
    }
}
