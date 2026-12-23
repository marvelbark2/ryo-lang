//! Sets of numbers for the analyses: four words for a function with up to 256
//! registers, as most have, and for others persistent trees with 1,024
//! numbers in a leaf and 16 parts in a node.
//!
//! [`RegSet`](crate::lir::sets::RegSet) is a tree of this kind for the maps
//! of the builder. This one has what the verifier needs beside: a part that
//! is full, so that whole ranges join a set at the cost of their ends; the
//! difference of two sets; and operations that are told what was known of an
//! earlier state and pass over all that is as it was. A part of which nothing
//! is there is always [`Part::Empty`], one of which everything is,
//! [`Part::Full`], and what two trees share is found by comparing addresses.
//! A clone of a tree costs nothing.
//!
//! The leaves are flat, so that a tree is allocated in few pieces: for a
//! function with up to 1,024 registers each operation is one loop.
//!
//! What an operation costs is counted in *steps*, the parts it looks at.

use std::rc::Rc;

/// How many parts a node has, and how many words a leaf.
const FAN: usize = 16;

type Words = [u64; FAN];

#[derive(Clone, Debug)]
pub(super) enum Part {
    Empty,
    Full,
    /// Neither all 0 nor all ones.
    Leaf(Rc<Words>),
    /// Neither all empty nor all full.
    Node(Rc<[Part; FAN]>),
}

/// How many words a set has that is no tree.
const FEW: usize = 4;

/// A set of the numbers below a bound that is stated when it is made. Two
/// sets that meet in an operation have the same bound.
#[derive(Clone, Debug)]
pub(super) enum Set {
    /// For a bound of 256 at most.
    Few([u64; FEW]),
    /// The root, and its height: 1 for a leaf, and one more for each level
    /// of nodes.
    Tree(Part, u32),
}

#[cfg(test)]
thread_local! {
    /// The steps of all sets of this thread.
    pub(super) static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Counts a step, for the tests.
#[inline]
pub(super) fn step() {
    #[cfg(test)]
    STEPS.set(STEPS.get() + 1);
}

/// How far the number of a part of a node at `height`, or of a word of a
/// leaf, is shifted.
#[inline]
const fn shift(height: u32) -> u32 {
    6 + 4 * (height - 1)
}

/// The part of a node at `height`, or the word of a leaf, that has `x`.
#[inline]
const fn child(height: u32, x: u32) -> usize {
    (x >> shift(height)) as usize % FAN
}

/// The bits from `from` up to `to` and without it, as far as a word has them.
#[inline]
fn bits(from: u64, to: u64) -> u64 {
    let below = |n: u64| if n >= 64 { u64::MAX } else { (1 << n) - 1 };
    below(to) & !below(from)
}

/// The first number of `a` that `b` does not have; both are words that begin
/// with the number `base`.
#[inline]
fn first_of(a: u64, b: u64, base: u32) -> Option<u32> {
    let missing = a & !b;
    (missing != 0).then(|| base + missing.trailing_zeros())
}

/// The leaf of these words, which is one of `old` if it has the same: so the
/// next comparison with that one is short.
#[inline]
fn leaf_or(words: Words, old: &[&Part]) -> Part {
    if let Some(p) = old.iter().find(|p| *p.words() == words) {
        (*p).clone()
    } else if words == [0; FAN] {
        Part::Empty
    } else if words == [u64::MAX; FAN] {
        Part::Full
    } else {
        Part::Leaf(Rc::new(words))
    }
}

/// The same for a node.
fn node_or(parts: [Part; FAN], old: &[&Part]) -> Part {
    let is = |p: &&&Part| (0..FAN).all(|i| parts[i].same(p.part(i)));
    if let Some(p) = old.iter().find(is) {
        (*p).clone()
    } else if parts.iter().all(|p| matches!(p, Part::Empty)) {
        Part::Empty
    } else if parts.iter().all(|p| matches!(p, Part::Full)) {
        Part::Full
    } else {
        Part::Node(Rc::new(parts))
    }
}

impl Part {
    #[inline]
    fn same(&self, other: &Part) -> bool {
        match (self, other) {
            (Part::Empty, Part::Empty) | (Part::Full, Part::Full) => true,
            (Part::Leaf(a), Part::Leaf(b)) => Rc::ptr_eq(a, b),
            (Part::Node(a), Part::Node(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The words of a leaf, or of what stands for one.
    #[inline]
    fn words(&self) -> &Words {
        match self {
            Part::Leaf(words) => words,
            Part::Full => &[u64::MAX; FAN],
            _ => &[0; FAN],
        }
    }

    /// Part `i` of a node, or of what stands for one.
    #[inline]
    fn part(&self, i: usize) -> &Part {
        match self {
            Part::Node(parts) => &parts[i],
            whole => whole,
        }
    }

    /// The words of a leaf that can be written. `self` becomes a leaf.
    fn words_mut(&mut self) -> &mut Words {
        if !matches!(self, Part::Leaf(_)) {
            *self = Part::Leaf(Rc::new(*self.words()));
        }
        match self {
            Part::Leaf(words) => Rc::make_mut(words),
            _ => unreachable!("it was made a leaf"),
        }
    }

    /// The parts of a node that can be written. `self` becomes a node.
    fn parts_mut(&mut self) -> &mut [Part; FAN] {
        if !matches!(self, Part::Node(_)) {
            let parts = core::array::from_fn(|_| self.clone());
            *self = Part::Node(Rc::new(parts));
        }
        match self {
            Part::Node(parts) => Rc::make_mut(parts),
            _ => unreachable!("it was made a node"),
        }
    }

    /// After a change: what stands for it if it is all one now.
    #[inline]
    fn settle(&mut self) {
        let whole = match self {
            Part::Leaf(words) => match words[0] {
                0 if **words == [0; FAN] => Part::Empty,
                u64::MAX if **words == [u64::MAX; FAN] => Part::Full,
                _ => return,
            },
            Part::Node(parts) => match parts[0] {
                Part::Empty if parts.iter().all(|p| matches!(p, Part::Empty)) => Part::Empty,
                Part::Full if parts.iter().all(|p| matches!(p, Part::Full)) => Part::Full,
                _ => return,
            },
            _ => return,
        };
        *self = whole;
    }

    /// Changes the 64 numbers from `64 * at`. It is known that this changes
    /// the set.
    fn change(&mut self, height: u32, at: u32, change: impl Fn(u64) -> u64) {
        step();
        if height == 1 {
            let w = &mut self.words_mut()[child(1, at << 6)];
            *w = change(*w);
        } else {
            self.parts_mut()[child(height, at << 6)].change(height - 1, at, change);
        }
        self.settle();
    }

    /// Puts in, or takes out, the numbers from `from` up to `to` and without
    /// it, of which this part has some; they are counted from its first.
    fn fill(&mut self, height: u32, from: u64, to: u64, on: bool) {
        step();
        let len = 64u64 << (4 * height);
        let whole = if on { Part::Full } else { Part::Empty };
        if self.same(&whole) {
            return;
        }
        if from == 0 && to >= len {
            *self = whole;
            return;
        }
        let each = len / FAN as u64;
        for i in from / each..=(to.min(len) - 1) / each {
            let start = i * each;
            let (from, to) = (from.saturating_sub(start), to - start);
            if height == 1 {
                let w = &mut self.words_mut()[i as usize];
                let range = bits(from, to);
                *w = if on { *w | range } else { *w & !range };
            } else {
                self.parts_mut()[i as usize].fill(height - 1, from, to, on);
            }
        }
        self.settle();
    }

    /// This part and `other` together. `known` is an earlier state of the
    /// two, of which the first had all of the second.
    fn union(&self, other: &Part, known: Option<(&Part, &Part)>, height: u32) -> Part {
        step();
        match (self, other) {
            (Part::Full, _) | (_, Part::Empty) => return self.clone(),
            (_, Part::Full) | (Part::Empty, _) => return other.clone(),
            _ => {}
        }
        if self.same(other) || known.is_some_and(|(a, b)| self.same(a) && other.same(b)) {
            return self.clone();
        }
        if height == 1 {
            let (a, b) = (self.words(), other.words());
            return leaf_or(core::array::from_fn(|i| a[i] | b[i]), &[self, other]);
        }
        let both = core::array::from_fn(|i| {
            let known = known.map(|(a, b)| (a.part(i), b.part(i)));
            self.part(i).union(other.part(i), known, height - 1)
        });
        node_or(both, &[self, other])
    }

    /// This part without `kill`, and with `more`. `last` is an earlier state
    /// of the three and what came of them.
    fn through(&self, kill: &Part, more: &Part, last: Option<[&Part; 4]>, height: u32) -> Part {
        step();
        match (self, kill, more) {
            (_, _, Part::Full) => return Part::Full,
            (Part::Empty, _, _) | (_, Part::Full, _) => return more.clone(),
            (_, Part::Empty, Part::Empty) => return self.clone(),
            _ => {}
        }
        if let Some([this, k, m, out]) = last
            && self.same(this)
            && kill.same(k)
            && more.same(m)
        {
            return out.clone();
        }
        let out = last.map_or(self, |[.., out]| out);
        if height == 1 {
            let (a, k, m) = (self.words(), kill.words(), more.words());
            let words = core::array::from_fn(|i| a[i] & !k[i] | m[i]);
            return leaf_or(words, &[self, more, out]);
        }
        let parts = core::array::from_fn(|i| {
            let last = last.map(|last| last.map(|p| p.part(i)));
            let (kill, more) = (kill.part(i), more.part(i));
            self.part(i).through(kill, more, last, height - 1)
        });
        node_or(parts, &[self, more, out])
    }

    /// The first number of this part that `other` does not have. `known` is
    /// an earlier state of the two for which there was none.
    fn first_missing(
        &self,
        other: &Part,
        known: Option<(&Part, &Part)>,
        height: u32,
        base: u32,
    ) -> Option<u32> {
        step();
        if matches!(self, Part::Empty)
            || matches!(other, Part::Full)
            || self.same(other)
            || known.is_some_and(|(a, b)| self.same(a) && other.same(b))
        {
            return None;
        }
        if height == 1 {
            let (a, b) = (self.words(), other.words());
            return (0..FAN).find_map(|i| first_of(a[i], b[i], base + 64 * i as u32));
        }
        (0..FAN).find_map(|i| {
            let base = base + ((i as u32) << shift(height));
            let known = known.map(|(a, b)| (a.part(i), b.part(i)));
            self.part(i)
                .first_missing(other.part(i), known, height - 1, base)
        })
    }

    fn words_apart(&self, to: &Part, height: u32, base: u32, f: &mut dyn FnMut(u32, u64, u64)) {
        step();
        if self.same(to) {
            return;
        }
        if height == 1 {
            let (a, b) = (self.words(), to.words());
            (base / 64..)
                .zip(a.iter().zip(b))
                .filter(|(_, (a, b))| a != b)
                .for_each(|(i, (a, b))| f(i, *a, *b));
            return;
        }
        for i in 0..FAN {
            let base = base + ((i as u32) << shift(height));
            self.part(i).words_apart(to.part(i), height - 1, base, f);
        }
    }
}

/// Two sets that meet have one bound, so both are trees or neither.
const ONE_BOUND: &str = "sets of one function";

impl Set {
    /// The empty set, for numbers below `bound`.
    pub(super) fn new(bound: usize) -> Set {
        if bound <= 64 * FEW {
            return Set::Few([0; FEW]);
        }
        let mut height = 1;
        while (64usize << (4 * height)) < bound {
            height += 1;
        }
        Set::Tree(Part::Empty, height)
    }

    /// The empty set, for the numbers of another.
    pub(super) fn new_as(other: &Set) -> Set {
        match other {
            Set::Few(_) => Set::Few([0; FEW]),
            Set::Tree(_, height) => Set::Tree(Part::Empty, *height),
        }
    }

    #[inline]
    fn few(&self) -> &[u64; FEW] {
        match self {
            Set::Few(words) => words,
            Set::Tree(..) => unreachable!("{ONE_BOUND}"),
        }
    }

    #[inline]
    fn root(&self) -> &Part {
        match self {
            Set::Tree(root, _) => root,
            Set::Few(_) => unreachable!("{ONE_BOUND}"),
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Set::Few(words) => *words == [0; FEW],
            Set::Tree(root, _) => matches!(root, Part::Empty),
        }
    }

    /// The 64 numbers from `64 * word`, a bit each.
    #[inline]
    fn at(&self, word: u32) -> u64 {
        match self {
            Set::Few(words) => words[word as usize % FEW],
            Set::Tree(root, height) => {
                let (mut part, mut height) = (root, *height);
                while let Part::Node(parts) = part {
                    part = &parts[child(height, word << 6)];
                    height -= 1;
                }
                part.words()[child(1, word << 6)]
            }
        }
    }

    #[inline]
    pub(super) fn has(&self, x: u32) -> bool {
        self.at(x / 64) >> (x % 64) & 1 == 1
    }

    #[inline]
    pub(super) fn insert(&mut self, x: u32) {
        if !self.has(x) {
            self.toggle(x);
        }
    }

    #[inline]
    pub(super) fn remove(&mut self, x: u32) {
        if self.has(x) {
            self.toggle(x);
        }
    }

    /// Puts a number in that is not there, or takes it out.
    #[inline]
    pub(super) fn toggle(&mut self, x: u32) {
        self.change(x / 64, 1 << (x % 64));
    }

    /// Changes those of the 64 numbers from `64 * word` whose bits are set;
    /// one is at least.
    #[inline]
    fn change(&mut self, word: u32, bits: u64) {
        match self {
            Set::Few(words) => words[word as usize % FEW] ^= bits,
            Set::Tree(root, height) => root.change(*height, word, |w| w ^ bits),
        }
    }

    /// Puts a range of numbers in, or takes it out.
    pub(super) fn fill(&mut self, range: core::ops::Range<u32>, on: bool) {
        if range.is_empty() {
            return;
        }
        let (from, to) = (u64::from(range.start), u64::from(range.end));
        match self {
            Set::Few(words) => {
                step();
                for (w, start) in words.iter_mut().zip((0..).step_by(64)) {
                    let range = bits(from.saturating_sub(start), to.saturating_sub(start));
                    *w = if on { *w | range } else { *w & !range };
                }
            }
            Set::Tree(root, height) => root.fill(*height, from, to, on),
        }
    }

    /// Whether the two are known to be equal, because they share all or are
    /// small.
    #[inline]
    pub(super) fn same(&self, other: &Set) -> bool {
        match self {
            Set::Few(words) => words == other.few(),
            Set::Tree(root, _) => root.same(other.root()),
        }
    }

    /// Puts in all that `other` has, and says whether that changed anything.
    #[inline]
    pub(super) fn add(&mut self, other: &Set) -> bool {
        self.add_since(other, None)
    }

    /// The same, where an earlier state of the two is known in which this
    /// set had all that the other had. It costs what changed since.
    #[inline]
    pub(super) fn add_since(&mut self, other: &Set, known: Option<(&Set, &Set)>) -> bool {
        match self {
            Set::Few(words) => {
                step();
                let (old, other) = (*words, other.few());
                *words = core::array::from_fn(|i| old[i] | other[i]);
                *words != old
            }
            Set::Tree(root, height) => {
                let known = known.map(|(a, b)| (a.root(), b.root()));
                let both = root.union(other.root(), known, *height);
                let changed = !both.same(root);
                *root = both;
                changed
            }
        }
    }

    /// This set without what `other` has.
    pub(super) fn without(&self, other: &Set) -> Set {
        Through::default().go(self, other, &Set::new_as(self), false)
    }

    /// What is in both.
    pub(super) fn meet(&self, other: &Set) -> Set {
        self.without(&self.without(other))
    }

    /// The first number that `other` does not have. If an earlier state of
    /// the two is known in which there was none, it costs what changed since.
    #[inline]
    pub(super) fn first_missing(&self, other: &Set, known: Option<(&Set, &Set)>) -> Option<u32> {
        match self {
            Set::Few(words) => {
                step();
                let other = other.few();
                (0..FEW).find_map(|i| first_of(words[i], other[i], 64 * i as u32))
            }
            Set::Tree(root, height) => {
                let known = known.map(|(a, b)| (a.root(), b.root()));
                root.first_missing(other.root(), known, *height, 0)
            }
        }
    }

    /// The first number.
    pub(super) fn first(&self) -> Option<u32> {
        self.first_missing(&Set::new_as(self), None)
    }

    /// The first number that is in one of the sets and not in the other.
    pub(super) fn first_difference(&self, other: &Set) -> Option<u32> {
        let one = self.first_missing(other, None);
        let two = other.first_missing(self, None);
        [one, two].into_iter().flatten().min()
    }

    /// Calls `f` for each 64 numbers of which one is in one of the two sets
    /// alone, in ascending order: with their place, and with those that this
    /// set has and those that `to` has, a bit each.
    pub(super) fn words_apart(&self, to: &Set, f: &mut dyn FnMut(u32, u64, u64)) {
        match self {
            Set::Few(words) => {
                step();
                (0..)
                    .zip(words.iter().zip(to.few()))
                    .filter(|(_, (a, b))| a != b)
                    .for_each(|(i, (a, b))| f(i, *a, *b));
            }
            Set::Tree(root, height) => root.words_apart(to.root(), *height, 0, f),
        }
    }

    /// Calls `f` with each number that is in one of the two sets alone, in
    /// ascending order, and with whether it is in `to`.
    pub(super) fn difference(&self, to: &Set, mut f: impl FnMut(u32, bool)) {
        self.words_apart(to, &mut |word, old, new| {
            let mut changed = old ^ new;
            while changed != 0 {
                let i = changed.trailing_zeros();
                f(64 * word + i, new >> i & 1 == 1);
                changed &= changed - 1;
            }
        });
    }
}

/// Numbers that are to change in a set, together where they are of one word.
/// Registers that follow each other in the code have numbers near each other,
/// so a block changes few words, however many registers it names. In a set
/// that is no tree they change at once.
#[derive(Default)]
pub(super) struct Pending {
    words: [(u32, u64); 8],
}

impl Pending {
    /// Notes that `x` joins the set if it is not there and leaves it if it
    /// is.
    #[inline]
    pub(super) fn toggle(&mut self, set: &mut Set, x: u32) {
        match set {
            Set::Few(_) => set.toggle(x),
            Set::Tree(..) => *self.word(set, x / 64) ^= 1 << (x % 64),
        }
    }

    /// Notes that `x` joins the set, where it may be already.
    #[inline]
    pub(super) fn insert(&mut self, set: &mut Set, x: u32) {
        let bit = 1 << (x % 64);
        if let Set::Few(words) = set {
            words[(x / 64) as usize % FEW] |= bit;
            return;
        }
        let word = self.word(set, x / 64);
        if *word & bit == 0 && !set.has(x) {
            *word |= bit;
        }
    }

    #[inline]
    fn word(&mut self, set: &mut Set, word: u32) -> &mut u64 {
        let place = &mut self.words[word as usize % 8];
        if place.0 != word {
            let (old, change) = core::mem::replace(place, (word, 0));
            Pending::apply(set, old, change);
        }
        &mut place.1
    }

    fn apply(set: &mut Set, word: u32, change: u64) {
        if change != 0 {
            set.change(word, change);
        }
    }

    /// Makes the changes. Until then the set is as it was, or has some.
    #[inline]
    pub(super) fn settle(&mut self, set: &mut Set) {
        if matches!(set, Set::Few(_)) {
            return;
        }
        for (word, change) in &mut self.words {
            Pending::apply(set, *word, core::mem::take(change));
        }
    }
}

/// What comes through a stretch of code: a set, without one and with another.
/// It keeps the last three and what came of them, so a row of stretches, of
/// which each differs little from the one before, costs what differs.
#[derive(Default)]
pub(super) struct Through {
    last: Option<[Set; 4]>,
}

impl Through {
    /// `follows` says whether there is another one after this.
    #[inline]
    pub(super) fn go(&mut self, from: &Set, kill: &Set, more: &Set, follows: bool) -> Set {
        let (root, height) = match from {
            Set::Few(from) => {
                step();
                let (kill, more) = (kill.few(), more.few());
                return Set::Few(core::array::from_fn(|i| from[i] & !kill[i] | more[i]));
            }
            Set::Tree(root, height) => (root, *height),
        };
        let last = self.last.as_ref().map(|l| l.each_ref().map(Set::root));
        let out = root.through(kill.root(), more.root(), last, height);
        let out = Set::Tree(out, height);
        if follows {
            self.last = Some([from.clone(), kill.clone(), more.clone(), out.clone()]);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    fn elements(s: &Set) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        Set::new_as(s).difference(s, |x, there| {
            assert!(there);
            out.insert(x);
        });
        out
    }

    /// Whether every part has the one form of what it is.
    fn is_settled(s: &Set) -> bool {
        match s {
            Set::Few(_) => true,
            Set::Tree(root, _) => part_is_settled(root),
        }
    }

    fn part_is_settled(p: &Part) -> bool {
        match p {
            Part::Empty | Part::Full => true,
            Part::Leaf(words) => ![[0; FAN], [u64::MAX; FAN]].contains(words),
            Part::Node(parts) => {
                parts.iter().all(part_is_settled)
                    && !parts.iter().all(|p| matches!(p, Part::Empty))
                    && !parts.iter().all(|p| matches!(p, Part::Full))
            }
        }
    }

    /// One for four words, one for a leaf, one for a node.
    const BOUNDS: [u32; 3] = [200, 1000, 3000];

    type Known = (Set, BTreeSet<u32>);

    /// Three sets of one bound, and that.
    fn sets() -> impl Strategy<Value = (u32, [Known; 3])> {
        prop::sample::select(&BOUNDS)
            .prop_flat_map(|b| (Just(b), [one_set(b), one_set(b), one_set(b)]))
    }

    fn one_set(bound: u32) -> impl Strategy<Value = Known> {
        let change = (0..4u8, 0..bound, 1..900u32);
        prop::collection::vec(change, 0..40).prop_map(move |changes| {
            let (mut s, mut b) = (Set::new(bound as usize), BTreeSet::new());
            for (kind, x, n) in changes {
                match kind {
                    0 => {
                        s.insert(x);
                        b.insert(x);
                    }
                    1 => {
                        for x in x..(x + n % 70).min(bound) {
                            s.remove(x);
                            b.remove(&x);
                        }
                    }
                    2 => {
                        let range = x..(x + n).min(bound);
                        s.fill(range.clone(), true);
                        b.extend(range);
                    }
                    _ => {
                        let range = x..(x + n).min(bound);
                        s.fill(range.clone(), false);
                        b.retain(|x| !range.contains(x));
                    }
                }
            }
            (s, b)
        })
    }

    proptest! {
        #[test]
        fn a_set_is_what_was_put_in((bound, [(s, b), (t, c), (u, _)]) in sets()) {
            let s_and_u = s.meet(&u);
            let both: BTreeSet<u32> = b.intersection(&elements(&u)).copied().collect();
            prop_assert_eq!(elements(&s_and_u), both);
            prop_assert!(is_settled(&s));
            prop_assert_eq!(&elements(&s), &b);
            prop_assert_eq!(s.is_empty(), b.is_empty());
            for x in 0..bound {
                prop_assert_eq!(s.has(x), b.contains(&x));
            }

            let mut both = s.clone();
            let changed = both.add(&t);
            prop_assert!(is_settled(&both));
            let union: BTreeSet<u32> = b.union(&c).copied().collect();
            prop_assert_eq!(changed, union != b);
            prop_assert_eq!(elements(&both), union);
            // What was put in changes nothing the second time, and it is
            // seen by the address.
            prop_assert!(!both.add(&t) && !both.add(&s));

            // An earlier state that is known changes nothing in what comes.
            let mut again = both.clone();
            prop_assert!(!again.add_since(&t, Some((&both, &t))));
            let mut all = t.clone();
            all.add(&u);
            let mut other = all.clone();
            other.add_since(&s, Some((&u, &s_and_u)));
            all.add(&s);
            prop_assert_eq!(elements(&other), elements(&all));
            prop_assert_eq!(s_and_u.first_missing(&u, None), None);
            prop_assert_eq!(s.first_missing(&t, Some((&s_and_u, &u))), s.first_missing(&t, None));

            // Without t, with u; then with other sets after it.
            let mut through = Through::default();
            for (from, kill, more) in [(&s, &t, &u), (&s, &t, &s_and_u), (&u, &t, &s), (&s, &u, &t)] {
                let out = through.go(from, kill, more, true);
                prop_assert!(is_settled(&out));
                let (from, kill, more) = (elements(from), elements(kill), elements(more));
                let left = from.difference(&kill).copied();
                prop_assert_eq!(elements(&out), left.chain(more).collect());
            }

            prop_assert_eq!(s.first(), b.first().copied());
            prop_assert_eq!(s.first_missing(&t, None), b.difference(&c).next().copied());
            let apart: Vec<u32> = b.symmetric_difference(&c).copied().collect();
            prop_assert_eq!(s.first_difference(&t), apart.first().copied());
            let mut seen = Vec::new();
            let mut right = true;
            s.difference(&t, |x, there| {
                seen.push(x);
                right &= there == c.contains(&x);
            });
            prop_assert!(right);
            prop_assert_eq!(seen, apart);
        }

        #[test]
        fn what_was_pending_is_done(
            (bound, [(s, b), ..]) in sets(),
            xs in prop::collection::vec(any::<u32>(), 0..60),
        ) {
            let (mut added, mut changed) = (s.clone(), s);
            let (mut c, mut d) = (b.clone(), b);
            let (mut adding, mut changing) = (Pending::default(), Pending::default());
            for x in xs.into_iter().map(|x| x % bound) {
                adding.insert(&mut added, x);
                c.insert(x);
                changing.toggle(&mut changed, x);
                if !d.remove(&x) {
                    d.insert(x);
                }
            }
            adding.settle(&mut added);
            changing.settle(&mut changed);
            prop_assert!(is_settled(&added) && is_settled(&changed));
            prop_assert_eq!(elements(&added), c);
            prop_assert_eq!(elements(&changed), d);
        }

        #[test]
        fn all_is_what_a_full_range_gives(bound in prop::sample::select(&BOUNDS), x in 0..200u32) {
            let mut all = Set::new(bound as usize);
            all.fill(0..1 << 14, true);
            prop_assert!(all.has(x));
            all.remove(x);
            prop_assert!(!all.has(x));
            all.toggle(x);
            prop_assert!(matches!(all, Set::Few([u64::MAX, .., u64::MAX]) | Set::Tree(Part::Full, _)));
        }
    }
}
