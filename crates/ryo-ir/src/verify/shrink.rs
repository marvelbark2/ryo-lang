//! What a few sweeps over the blocks do not settle.
//!
//! A sweep brings a fact over every edge that goes with its order. A fact in
//! a loop may have to go against it, once for each loop that it leaves, and
//! for any orders that are chosen beforehand there are functions with loops
//! inside each other in which each sweep brings it one loop farther: n loops
//! would take n sweeps. So here the blocks are not visited again and again
//! but taken out of the graph, one after the other.
//!
//! All that an analysis asks is that a block has what the ones before it
//! have, but for what is killed on the way. When a block is taken out, each
//! way into it and each way out of it become one way past it, on which is
//! killed what either kills. Two ways between the same blocks become one,
//! which kills what both kill. What the block has goes to those behind it;
//! what comes to it from itself is nothing new. Once the others are known,
//! the block has what they bring by the ways that led into it when it was
//! taken out.
//!
//! The next one is always one of those with the fewest pairs of a way in and
//! a way out, and at first none is taken out with more than [`MOST`]. So the
//! work is a bounded number of set operations for each block and each edge.
//! What programs have comes down to nothing in this way: loops inside each
//! other, whatever leaves them and where, handlers around them, and cycles
//! with several entries too.
//!
//! If something is left, it is blocks that all have many ways in and many out
//! among themselves. Two things can be done with them, and which one is
//! short depends on the graph: to visit them, by how far each is from the
//! first, until nothing changes; or to take them out with more pairs. So both
//! are done by turns: they are visited for about as long as it could take to
//! take them out at this price, and if that does not do, the price becomes
//! four times as high. That is not much longer than the shorter one alone.
//! The ways that are made have a bound too ([`ROOM`]), for the memory that
//! they take; what is left at that is visited to the end.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use super::graph::Sweeps;
use super::set::{Set, Through};

/// How many pairs of ways a block that is taken out may have at first.
const MOST: usize = 36;

/// How many ways may be made, for each block and each way at the beginning.
/// Those that are gone count too.
const ROOM: usize = 16;

/// A way from a block to another, and what is killed on it.
type Way = (u32, u32, Set);

/// The graph as far as it is left.
struct Rest {
    ways: Vec<Way>,
    /// The number of the way from one block to another.
    between: HashMap<(u32, u32), u32>,
    /// For each block the ways into it, and those out of it. One is gone
    /// when the block at its other end is.
    ends: [Vec<Vec<u32>>; 2],
    /// How many of them are left.
    left: [Vec<u32>; 2],
    is_out: Vec<bool>,
}

const INTO: usize = 0;
const OUT: usize = 1;

impl Rest {
    fn new(blocks: usize) -> Rest {
        Rest {
            ways: Vec::new(),
            between: HashMap::new(),
            ends: [vec![Vec::new(); blocks], vec![Vec::new(); blocks]],
            left: [vec![0; blocks], vec![0; blocks]],
            is_out: vec![false; blocks],
        }
    }

    fn join(&mut self, from: u32, to: u32, kill: Set) {
        if from == to {
            return;
        }
        let n = self.ways.len() as u32;
        let known = *self.between.entry((from, to)).or_insert(n);
        if known < n {
            let both = &mut self.ways[known as usize].2;
            if !both.same(&kill) {
                *both = both.meet(&kill);
            }
            return;
        }
        self.ways.push((from, to, kill));
        for (side, b) in [(INTO, to), (OUT, from)] {
            self.ends[side][b as usize].push(n);
            self.left[side][b as usize] += 1;
        }
    }

    /// How many ways lead past a block when it is taken out, at most.
    fn pairs(&self, b: u32) -> usize {
        self.left[INTO][b as usize] as usize * self.left[OUT][b as usize] as usize
    }

    /// The ways of a block on one side that are left, as they are kept, and
    /// the blocks at their other ends.
    fn ways(&self, side: usize, b: u32) -> impl Iterator<Item = (u32, u32)> {
        self.ends[side][b as usize].iter().filter_map(move |w| {
            let (from, to, _) = self.ways[*w as usize];
            let other = if side == INTO { from } else { to };
            (!self.is_out[other as usize]).then_some((*w, other))
        })
    }

    /// The blocks that are left, each by how many ways it is behind the first
    /// of them. In a long row of blocks that go to others near by, a sweep in
    /// this order or against it goes from one end to the other; a search that
    /// goes deep first would have them in an order of which a sweep can use
    /// little.
    fn by_distance(&self, order: &[u32]) -> Vec<u32> {
        let mut seen = self.is_out.clone();
        let mut left = Vec::new();
        for first in order {
            if core::mem::replace(&mut seen[*first as usize], true) {
                continue;
            }
            let mut next = left.len();
            left.push(*first);
            while let Some(b) = left.get(next).copied() {
                next += 1;
                for (_, to) in self.ways(OUT, b) {
                    if !core::mem::replace(&mut seen[to as usize], true) {
                        left.push(to);
                    }
                }
            }
        }
        left
    }

    /// Leaves out the ways from these blocks to one that is out: of those that
    /// are left each can have had many, and is visited more than once.
    fn forget_what_is_out(&mut self, left: &[u32]) {
        for b in left {
            let ways = &mut self.ends[OUT][*b as usize];
            ways.retain(|w| !self.is_out[self.ways[*w as usize].1 as usize]);
        }
    }

    fn kill(&self, way: u32) -> &Set {
        &self.ways[way as usize].2
    }

    /// Takes a block out, and makes the ways past it. Gives the ways that led
    /// into it, each with the block that it came from, and the blocks at the
    /// other ends of all its ways.
    fn take_out(&mut self, b: u32) -> (Vec<(u32, u32)>, Vec<u32>) {
        let [into, on] = [INTO, OUT].map(|side| self.ways(side, b).collect::<Vec<_>>());
        self.is_out[b as usize] = true;
        for (_, from) in &into {
            self.left[OUT][*from as usize] -= 1;
        }
        for (_, to) in &on {
            self.left[INTO][*to as usize] -= 1;
        }
        for (first, from) in &into {
            for (second, to) in on.iter().filter(|(_, to)| to != from) {
                let mut kill = self.kill(*first).clone();
                kill.add(self.kill(*second));
                self.join(*from, *to, kill);
            }
        }
        // Nobody asks for these again.
        for (way, _) in &on {
            let kill = &mut self.ways[*way as usize].2;
            *kill = Set::new_as(kill);
        }
        let others = into.iter().chain(&on).map(|(_, other)| *other).collect();
        (into, others)
    }

    /// Brings what block `b` has to those behind it, and calls `f` with each
    /// that has more by it.
    fn bring(&self, b: u32, sets: &mut [&mut [Set]], mut f: impl FnMut(u32)) {
        for sets in sets {
            let here = sets[b as usize].clone();
            if here.is_empty() {
                continue;
            }
            let nothing = Set::new_as(&here);
            let mut through = Through::default();
            for (way, to) in self.ways(OUT, b) {
                let there = through.go(&here, self.kill(way), &nothing, true);
                if sets[to as usize].add(&there) {
                    f(to);
                }
            }
        }
    }
}

/// Adds to the set of each block, in each of `sets`, what comes to it from
/// others, until nothing does. `order` has every block once; `ways` are
/// those by which something comes. Gives how often blocks were visited that
/// could not be taken out at once.
pub(super) fn settle(
    order: &[u32],
    ways: impl Iterator<Item = Way>,
    sets: &mut [&mut [Set]],
) -> usize {
    settle_within(order, ways, sets, MOST, ROOM)
}

fn settle_within(
    order: &[u32],
    ways: impl Iterator<Item = Way>,
    sets: &mut [&mut [Set]],
    mut most: usize,
    room: usize,
) -> usize {
    let mut rest = Rest::new(order.len());
    ways.for_each(|(from, to, kill)| rest.join(from, to, kill));
    let room = room * (order.len() + rest.ways.len());
    // Each block with how many pairs it had when that changed last.
    let pairs = order.iter().map(|b| Reverse((rest.pairs(*b), *b)));
    let mut next: BinaryHeap<_> = pairs.collect();
    // Those that are out, with the ways that led into them.
    let mut out = Vec::with_capacity(order.len());
    let mut visits = 0;
    loop {
        let mut is_full = false;
        while let Some(Reverse((pairs, b))) = next.peek().copied() {
            is_full = rest.ways.len() + pairs > room;
            if is_full || pairs > most {
                break;
            }
            next.pop();
            if rest.is_out[b as usize] || pairs != rest.pairs(b) {
                continue;
            }
            rest.bring(b, sets, |_| {});
            let (into, others) = rest.take_out(b);
            next.extend(others.iter().map(|b| Reverse((rest.pairs(*b), *b))));
            out.push((b, into));
        }

        let left = rest.by_distance(order);
        rest.forget_what_is_out(&left);
        let enough = if is_full {
            usize::MAX
        } else {
            most * left.len()
        };
        let sweeps = Sweeps::both_ways(order.len(), &left, enough, |b, sweeps| {
            rest.bring(b, sets, |to| sweeps.mark(to));
            rest.left[OUT][b as usize] as usize
        });
        visits += sweeps.visits;
        if sweeps.is_done() {
            break;
        }
        most = 4 * most.max(1);
    }

    for (b, into) in out.into_iter().rev() {
        for sets in &mut *sets {
            let mut here = sets[b as usize].clone();
            let nothing = Set::new_as(&here);
            let mut through = Through::default();
            let mut last: Option<Set> = None;
            for (way, from) in &into {
                let there = through.go(&sets[*from as usize], rest.kill(*way), &nothing, true);
                let was = here.clone();
                here.add_since(&there, last.as_ref().map(|l| (&was, l)));
                last = Some(there);
            }
            sets[b as usize] = here;
        }
    }
    visits
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Blocks, ways with what they kill, and what each block has.
    type System = (usize, Vec<(u32, u32, Vec<u32>)>, Vec<Vec<u32>>);

    /// One for four words, one for a leaf, one for a node.
    const BOUNDS: [u32; 3] = [200, 1000, 3000];

    fn system() -> impl Strategy<Value = (u32, System)> {
        let some = |bound: u32| prop::collection::vec(0..bound, 0..12);
        let sizes = (1..14usize, 0..6usize, prop::sample::select(&BOUNDS));
        sizes.prop_flat_map(move |(blocks, each, bound)| {
            let b = 0..blocks as u32;
            let ways = prop::collection::vec((b.clone(), b, some(bound)), 0..=blocks * each);
            let sets = prop::collection::vec(some(bound), blocks);
            (Just(bound), (Just(blocks), ways, sets))
        })
    }

    fn set(bound: u32, xs: &[u32]) -> Set {
        let mut s = Set::new(bound as usize);
        xs.iter().for_each(|x| s.insert(*x));
        s
    }

    /// The same as going around until nothing changes, for two kinds of sets
    /// at once. Gives how often blocks were visited that could not be taken
    /// out at once.
    fn settles(bound: u32, (blocks, ways, has): System, most: usize, room: usize) -> usize {
        let ways: Vec<Way> = ways
            .iter()
            .map(|(from, to, kill)| (*from, *to, set(bound, kill)))
            .collect();
        let one: Vec<Set> = has.iter().map(|xs| set(bound, xs)).collect();
        let other: Vec<Set> = one.iter().rev().cloned().collect();
        let slow = |mut sets: Vec<Set>| {
            loop {
                let mut changed = false;
                for (from, to, kill) in &ways {
                    let there = sets[*from as usize].without(kill);
                    changed |= sets[*to as usize].add(&there);
                }
                if !changed {
                    return sets;
                }
            }
        };
        let expected = [slow(one.clone()), slow(other.clone())];
        let (mut one, mut other) = (one, other);
        let order: Vec<u32> = (0..blocks as u32).collect();
        let sets: &mut [&mut [Set]] = &mut [&mut one, &mut other];
        let visits = settle_within(&order, ways.into_iter(), sets, most, room);
        for (sets, expected) in [one, other].iter().zip(&expected) {
            for (a, b) in sets.iter().zip(expected) {
                assert_eq!(a.first_difference(b), None);
            }
        }
        visits
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        #[test]
        fn nothing_is_lost_or_added((bound, system) in system()) {
            settles(bound, system, MOST, ROOM);
        }
    }

    /// Where visits alone would go around once for each layer, the blocks are
    /// taken out after some, and where that would take long, visits do it.
    #[test]
    fn the_shorter_way_is_taken() {
        // Layers of two kinds of blocks, as in the tests of growth.
        const K: u32 = 5;
        const LAYERS: u32 = 40;
        let at = |layer: u32, kind: u32, i: u32| K * (2 * layer + kind) + i;
        let mut ways = Vec::new();
        for layer in 0..LAYERS {
            for (i, j) in (0..K).flat_map(|i| (0..K).map(move |j| (i, j))) {
                ways.push((at(layer, 0, i), at(layer, 1, j), vec![]));
                if layer > 0 {
                    ways.push((at(layer, 1, i), at(layer - 1, 0, j), vec![]));
                    let on = |kind| (at(layer - 1, kind, i), at(layer, kind, j), vec![]);
                    ways.extend([on(0), on(1)]);
                }
            }
        }
        let blocks = (2 * K * LAYERS) as usize;
        let has = |b: usize| {
            if b % 10 == 5 {
                vec![b as u32 / 10]
            } else {
                vec![]
            }
        };
        let system = (blocks, ways, (0..blocks).map(has).collect());
        let visits = settles(200, system, MOST, ROOM);
        assert!(visits <= 5 * blocks, "{visits}");

        // A row in which each goes to some near by, numbered as chance has it.
        let mut seed = 1u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        let blocks = 1_000;
        let mut names: Vec<u32> = (0..blocks as u32).collect();
        (2..blocks).for_each(|i| names.swap(i, 1 + below(i)));
        let mut ways = Vec::new();
        for b in 0..blocks {
            let near = (0..5).map(|_| (b + below(21)).saturating_sub(10));
            for to in near.chain([b + 1]).map(|to| to.min(blocks - 1)) {
                ways.push((names[b], names[to], vec![]));
            }
        }
        let has = |b: usize| {
            if b.is_multiple_of(5) {
                vec![b as u32 / 5]
            } else {
                vec![]
            }
        };
        let system = (blocks, ways, (0..blocks).map(has).collect());
        let visits = settles(200, system, MOST, ROOM);
        assert!(visits <= 5 * blocks / 2, "{visits}");
    }

    /// A row, all of which can be taken out, but not where there is no room
    /// for the ways past them.
    #[test]
    fn no_more_ways_are_made_than_have_room() {
        let ways = (0..9).map(|b| (b, b + 1, vec![b])).collect();
        let row = (10, ways, vec![vec![3, 7, 100]; 10]);
        assert_eq!(settles(200, row.clone(), MOST, ROOM), 0);
        assert!(settles(200, row, MOST, 0) >= 10);
    }

    /// With so many ways between the blocks that not all can be taken out at
    /// once, by all of the turns, or with no room for more ways, by visits.
    #[test]
    fn nor_where_blocks_are_left() {
        let mut seed = 1u64;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        let mut some = |most: usize, of: usize| -> Vec<u32> {
            let n = below(most);
            (0..n).map(|_| below(of) as u32).collect()
        };
        for (most, room) in [(MOST, ROOM), (1, ROOM), (0, 1), (4, 2), (4, 1), (1, 0)] {
            let mut left = 0;
            for i in 0..200 {
                let (blocks, each) = (10 + i % 40, 3 + i % 9);
                // Numbers from everywhere, or few, of which much is killed.
                let bound = BOUNDS[i % 3];
                let of = [bound as usize, 20][i % 2];
                let has = (0..blocks).map(|_| some(4, of)).collect();
                let mut ways = Vec::new();
                for from in 0..blocks as u32 {
                    for to in some(2 * each, blocks) {
                        ways.push((from, to, some(30, of)));
                    }
                }
                let visits = settles(bound, (blocks, ways, has), most, room);
                left += usize::from(visits > 0);
            }
            assert!(left >= 100, "{most} {room}: {left}");
        }
    }
}
