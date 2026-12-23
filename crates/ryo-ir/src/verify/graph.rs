//! The ways through a function: which blocks are reached, whether every cycle
//! is checked, and in which order the analyses go over the blocks.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use super::code::{Code, NONE};

/// The blocks in the order of a search from block 0.
pub(super) struct Graph {
    /// The blocks that are reached, each before those that it goes to, but
    /// for the ways back of loops.
    pub(super) order: Vec<u32>,
    /// For each block, when the search came to it, from 1 (0 if it did not),
    /// and when it left it.
    enter: Vec<u32>,
    leave: Vec<u32>,
}

impl Graph {
    pub(super) fn of(code: &Code) -> Graph {
        let n = code.blocks();
        let mut g = Graph {
            order: Vec::with_capacity(n),
            enter: vec![0; n],
            leave: vec![0; n],
        };
        let mut time = 1;
        g.enter[0] = time;
        let mut stack = vec![(0u32, 0)];
        while let Some((b, next)) = stack.last_mut() {
            if let Some(e) = code.ways(*b).get(*next) {
                *next += 1;
                if g.enter[e.to as usize] == 0 {
                    time += 1;
                    g.enter[e.to as usize] = time;
                    stack.push((e.to, 0));
                }
            } else {
                g.leave[*b as usize] = time;
                g.order.push(*b);
                stack.pop();
            }
        }
        g.order.reverse();
        g
    }

    /// The first block that the search did not come to.
    pub(super) fn unreached(&self) -> Option<u32> {
        let first = self.enter.iter().position(|e| *e == 0);
        first.map(|b| b as u32)
    }

    /// Whether the search came to `b` on its way on from `a`.
    fn is_under(&self, a: u32, b: u32) -> bool {
        let at = self.enter[b as usize];
        self.enter[a as usize] <= at && at <= self.leave[a as usize]
    }

    /// How much an analysis looks at before it leaves what is not settled to
    /// [`super::shrink`]: three times each block and each edge, and in a small
    /// function some more. To count the blocks alone would not do: one with
    /// many ways out can be visited in each sweep.
    pub(super) fn enough(&self, code: &Code) -> usize {
        3 * (self.order.len() + code.edges.len()) + 100
    }

    /// A block of a cycle of which no edge is checked: the one where the
    /// search closes it, which for a loop is where the loop begins.
    pub(super) fn unchecked(&self, code: &Code) -> Option<u32> {
        // 0: not seen. 1: on the way that is being searched. 2: done.
        let mut marks = vec![0u8; code.blocks()];
        let mut stack = Vec::new();
        for &root in &self.order {
            if marks[root as usize] != 0 {
                continue;
            }
            marks[root as usize] = 1;
            stack.push((root, 0));
            while let Some((b, next)) = stack.last_mut() {
                let Some(e) = code.ways(*b).get(*next) else {
                    marks[*b as usize] = 2;
                    stack.pop();
                    continue;
                };
                *next += 1;
                if e.checked {
                    continue;
                }
                match marks[e.to as usize] {
                    0 => {
                        marks[e.to as usize] = 1;
                        stack.push((e.to, 0));
                    }
                    1 => return Some(e.to),
                    _ => {}
                }
            }
        }
        None
    }
}

/// The edges by the block that they go to.
pub(super) struct Preds {
    starts: Vec<u32>,
    /// The block that each comes from, and whether it is a failure.
    from: Vec<(u32, bool)>,
}

impl Preds {
    pub(super) fn of(code: &Code) -> Preds {
        let mut starts = vec![0u32; code.blocks() + 1];
        code.edges.iter().for_each(|e| starts[e.to as usize] += 1);
        let mut at = 0;
        for n in &mut starts {
            at += core::mem::replace(n, at);
        }
        let mut next = starts.clone();
        let mut from = vec![(0, false); code.edges.len()];
        for b in 0..code.blocks() as u32 {
            for e in code.ways(b) {
                let place = &mut next[e.to as usize];
                from[*place as usize] = (b, e.handler.is_some());
                *place += 1;
            }
        }
        Preds { starts, from }
    }

    fn range(&self, b: u32) -> core::ops::Range<usize> {
        let b = b as usize;
        self.starts[b] as usize..self.starts[b + 1] as usize
    }

    pub(super) fn to(&self, b: u32) -> &[(u32, bool)] {
        &self.from[self.range(b)]
    }

    /// How many loops each block stands in: Tarjan's search, which goes from
    /// the inner loops outwards and takes one that is found for one block.
    /// Where a cycle can be entered in two places the number is one of those
    /// that could be given; only the order of the work hangs on it.
    fn depths(&self, g: &Graph) -> Vec<u32> {
        let n = self.starts.len() - 1;
        // For each block, the one that begins the loop around it, and the
        // shortcuts that lead there.
        let mut around = vec![NONE; n];
        let mut known: Vec<u32> = (0..n as u32).collect();
        let find = |known: &mut Vec<u32>, mut b: u32| {
            while known[b as usize] != b {
                let next = known[known[b as usize] as usize];
                known[b as usize] = next;
                b = next;
            }
            b
        };
        let mut begins = vec![false; n];
        let mut by_enter: Vec<u32> = (0..n as u32).collect();
        by_enter.sort_unstable_by_key(|b| g.enter[*b as usize]);
        let mut work = Vec::new();
        for &h in by_enter.iter().rev() {
            for (p, _) in self.to(h) {
                if g.is_under(h, *p) {
                    begins[h as usize] = true;
                    work.push(find(&mut known, *p));
                }
            }
            while let Some(b) = work.pop() {
                if find(&mut known, b) == h {
                    continue;
                }
                around[b as usize] = h;
                known[b as usize] = h;
                for (p, _) in self.to(b) {
                    let p = find(&mut known, *p);
                    if p != h && g.is_under(h, p) {
                        work.push(p);
                    }
                }
            }
        }
        let mut depths = vec![0; n];
        for &b in &by_enter {
            let outer = match around[b as usize] {
                NONE => 0,
                h => depths[h as usize],
            };
            depths[b as usize] = outer + u32::from(begins[b as usize]);
        }
        depths
    }

    /// The blocks in an order that leads from the outer loops into the inner
    /// ones against the direction of the edges: a loop is entered where it is
    /// left. It is the order of a search backwards that takes what is
    /// outermost first, and goes against failures only when nothing else is
    /// left.
    fn inwards(&self, code: &Code, g: &Graph) -> Vec<u32> {
        let depths = self.depths(g);
        let n = depths.len();
        let mut from = self.from.clone();
        for b in 0..n as u32 {
            from[self.range(b)].sort_by_key(|(p, _)| depths[*p as usize]);
        }
        let mut ends: Vec<u32> = (0..n as u32)
            .filter(|b| code.ways(*b).iter().all(|e| e.handler.is_some()))
            .collect();
        ends.sort_by_key(|b| depths[*b as usize]);
        let mut roots: VecDeque<u32> = ends.into();
        // From a loop without an end nothing leads to one.
        let mut others = g.order.iter().copied();
        let mut seen = vec![false; n];
        let mut order = Vec::with_capacity(n);
        let mut stack: Vec<(u32, usize)> = Vec::new();
        while let Some(root) = roots.pop_front().or_else(|| others.next()) {
            if core::mem::replace(&mut seen[root as usize], true) {
                continue;
            }
            let first = order.len();
            stack.push((root, 0));
            while let Some((b, next)) = stack.last_mut() {
                match from[self.range(*b)].get(*next) {
                    Some((p, failure)) => {
                        *next += 1;
                        if !failure && !core::mem::replace(&mut seen[*p as usize], true) {
                            stack.push((*p, 0));
                        }
                    }
                    None => {
                        order.push(*b);
                        stack.pop();
                    }
                }
            }
            order[first..].reverse();
            for b in &order[first..] {
                let failures = self.to(*b).iter().filter(|(_, failure)| *failure);
                roots.extend(failures.map(|(p, _)| *p));
            }
        }
        order
    }
}

/// Which way facts travel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// With the edges: what was written, what is gone.
    Along,
    /// Against them: what is read later.
    Against,
}

/// The blocks that have to be visited, in sweeps over all of them.
///
/// A sweep in the order of [`Graph::order`], or against it, settles a
/// function without loops. A fact that is made in a loop, or read there, can
/// have to go through each loop around it, or into each inside it, and one
/// such sweep would bring it one loop farther. So the sweeps take turns with
/// ones in the order of [`Preds::inwards`]: facts go outwards in one sweep
/// and inwards in the next, all together. That settles what programs have,
/// but there are loops in which both orders bring a fact only one loop
/// farther. So after [`Graph::enough`] the rest is left to
/// [`super::shrink`].
pub(super) struct Sweeps {
    /// Whether each block is to be visited, now or in the next sweep.
    marked: Vec<bool>,
    now: BinaryHeap<Reverse<u32>>,
    next: Vec<u32>,
    /// The place of each block in the order of this sweep, and the place
    /// where it is.
    place: Vec<u32>,
    here: u32,
    /// How often a block was visited.
    pub(super) visits: usize,
    /// The visits, and the ways that were looked at in them.
    work: usize,
}

impl Sweeps {
    fn new(blocks: usize) -> Sweeps {
        Sweeps {
            marked: vec![false; blocks],
            now: BinaryHeap::new(),
            next: Vec::new(),
            place: vec![0; blocks],
            here: 0,
            visits: 0,
            work: 0,
        }
    }

    /// Says that what a block is told has changed.
    pub(super) fn mark(&mut self, b: u32) {
        if core::mem::replace(&mut self.marked[b as usize], true) {
            return;
        }
        let place = self.place[b as usize];
        if place > self.here {
            self.now.push(Reverse(place));
        } else {
            self.next.push(b);
        }
    }

    pub(super) fn is_done(&self) -> bool {
        self.next.is_empty()
    }

    /// Calls `visit` with every block, and again with each that it marks,
    /// until none is left or it has looked at enough. It gives how many ways
    /// it looked at.
    pub(super) fn run(
        code: &Code,
        g: &Graph,
        way: Way,
        preds: Option<&Preds>,
        enough: usize,
        mut visit: impl FnMut(u32, &mut Sweeps) -> usize,
    ) -> Sweeps {
        let mut s = Sweeps::new(code.blocks());
        s.marked.fill(true);
        let mut plain = g.order.clone();
        if way == Way::Against {
            plain.reverse();
        }
        s.go_by(&plain);
        for (i, &b) in plain.iter().enumerate() {
            s.here = i as u32;
            // Marked by a block after its own turn, it comes again.
            s.marked[b as usize] = false;
            s.visits += 1;
            s.work += 1 + visit(b, &mut s);
        }
        s.now.clear();
        if s.is_done() || s.work >= enough {
            return s;
        }
        let own;
        let preds = match preds {
            Some(preds) => preds,
            None => {
                own = Preds::of(code);
                &own
            }
        };
        let mut nested = preds.inwards(code, g);
        if way == Way::Along {
            nested.reverse();
        }
        s.by_turns([&nested, &plain], enough, &mut visit);
        s
    }

    /// The same for some of the blocks, in this order and against it.
    pub(super) fn both_ways(
        blocks: usize,
        some: &[u32],
        enough: usize,
        mut visit: impl FnMut(u32, &mut Sweeps) -> usize,
    ) -> Sweeps {
        let mut s = Sweeps::new(blocks);
        some.iter().for_each(|b| s.mark(*b));
        let back: Vec<u32> = some.iter().rev().copied().collect();
        s.by_turns([some, &back], enough, &mut visit);
        s
    }

    /// Visits what is marked, and what becomes so, in sweeps by these orders
    /// in turn, until none is left or it has looked at enough.
    fn by_turns(
        &mut self,
        orders: [&[u32]; 2],
        enough: usize,
        visit: &mut impl FnMut(u32, &mut Sweeps) -> usize,
    ) {
        for order in orders.into_iter().cycle() {
            if self.is_done() || self.work >= enough {
                break;
            }
            self.go_by(order);
            let marked = core::mem::take(&mut self.next);
            let places = marked.iter().map(|b| Reverse(self.place[*b as usize]));
            self.now.extend(places);
            while let Some(Reverse(place)) = self.now.pop() {
                let b = order[place as usize];
                self.here = place;
                self.marked[b as usize] = false;
                self.visits += 1;
                self.work += 1 + visit(b, self);
            }
        }
    }

    fn go_by(&mut self, order: &[u32]) {
        for (i, &b) in order.iter().enumerate() {
            self.place[b as usize] = i as u32;
        }
    }
}
