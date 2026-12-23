//! The maps of the sites: what is read later, and the comparison of the maps
//! with it and with what is full.
//!
//! The sites are gone through in their order. What a map has, what is full
//! and what is read later are each a bit of the register, and all of them
//! change from site to site by what differs from the last one: in the map,
//! that is its record. The bits of 64 registers are one word, and the words
//! in which a map is wrong are counted. So nothing is compared as a whole,
//! and many registers that are full at one site and empty at the next cost a
//! step for 64 of them. A block without a site is not looked at.

use super::code::{Act, Code, Maps, NONE, Step};
use super::flow::{Change, Owned};
use super::graph::{Graph, Preds, Sweeps, Way};
use super::set::{Set, Through, step};
use super::shrink::settle;
use super::{At, Reason};
use crate::lir::func::Function;
use crate::lir::id::{BlockId, Reg};
use crate::lir::sets::Record;

/// What is read later.
pub(super) struct Later {
    /// At each site that waits, in their order, what its live map must have.
    pub(super) sites: Vec<Set>,
    /// How often blocks were visited for this.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) visits: usize,
}

impl Later {
    /// Nothing is found out for a function without a site that waits.
    /// `enough` is that of [`Graph::enough`]; what is found does not hang on
    /// it.
    pub(super) fn of(code: &Code, g: &Graph, f: &Function, enough: usize) -> Later {
        let mut later = Later {
            sites: Vec::new(),
            visits: 0,
        };
        if f.live().is_empty() {
            return later;
        }
        let n = code.slots.len();
        // What each block uses before it writes it, then also what is read
        // after it.
        let mut before: Vec<Set> = Vec::with_capacity(code.blocks());
        for b in 0..code.blocks() as u32 {
            let (mut uses, mut written) = (Set::new(n), Set::new(n));
            for s in code.steps(b) {
                for e in s.uses.iter().filter(|e| !written.has(e.slot())) {
                    uses.insert(e.slot());
                }
                s.writes.iter().for_each(|e| written.insert(e.slot()));
            }
            before.push(uses);
        }

        let preds = Preds::of(code);
        let nothing = Set::new(n);
        let sweeps = Sweeps::run(code, g, Way::Against, Some(&preds), enough, |b, sweeps| {
            let mut here = before[b as usize].clone();
            let mut through = Through::default();
            let mut last: Option<Set> = None;
            let ways = code.ways(b);
            for (i, e) in ways.iter().enumerate() {
                let there = &before[e.to as usize];
                let read = through.go(there, &e.kill, &nothing, i + 1 < ways.len());
                let was = here.clone();
                here.add_since(&read, last.as_ref().map(|l| (&was, l)));
                last = Some(read);
            }
            if here.same(&before[b as usize]) {
                return ways.len();
            }
            before[b as usize] = here;
            let to = preds.to(b);
            to.iter().for_each(|(p, _)| sweeps.mark(*p));
            ways.len() + to.len()
        });
        later.visits = sweeps.visits;
        if !sweeps.is_done() {
            let order: Vec<u32> = g.order.iter().rev().copied().collect();
            let ways = order.iter().flat_map(|b| {
                let ways = code.ways(*b).iter();
                ways.map(move |e| (e.to, *b, e.kill.clone()))
            });
            later.visits += settle(&order, ways, &mut [&mut before]);
        }

        // Once more through each block that has such a site, from its end.
        let handlers: Vec<Set> = f
            .handlers()
            .iter()
            .zip(&code.handlers)
            .map(|(h, info)| {
                let mut read = before[h.entry.index()].clone();
                read.remove(info.failure);
                read
            })
            .collect();
        let waits = |s: &Step<'_>| {
            let site = f.sites().get(s.ins.site as usize);
            site.is_some_and(|s| s.wait.is_some())
        };
        for b in 0..code.blocks() as u32 {
            let Some(first) = code.steps(b).position(|s| waits(&s)) else {
                continue;
            };
            let from = later.sites.len();
            let mut live = Set::new(n);
            let ways = code.ways(b).iter().filter(|e| e.handler.is_none());
            for (k, e) in ways.enumerate() {
                if k > 0 {
                    live.add(&before[e.to as usize]);
                    continue;
                }
                live = before[e.to as usize].clone();
                let last = code.steps(b).next_back();
                let writes = last.iter().flat_map(|s| s.writes);
                for w in writes.filter(|w| w.act() == Act::WriteOnFirst) {
                    live.remove(w.slot());
                }
            }
            // For each class of failure, what was read later at the site
            // after this one that has a handler for it, and what of that the
            // handler reads.
            let mut known: [Option<(Set, &Set)>; 3] = [None, None, None];
            for s in code.steps(b).skip(first).rev() {
                for w in s.writes.iter().filter(|w| w.act() == Act::Write) {
                    live.remove(w.slot());
                }
                if s.ins.site != NONE {
                    let targets = &code.targets[s.ins.site as usize];
                    for (h, known) in targets.iter().zip(&mut known) {
                        if let Some(h) = h {
                            let read = &handlers[h.index()];
                            let last = known.as_ref().map(|(a, b)| (a, *b));
                            live.add_since(read, last);
                            *known = Some((live.clone(), read));
                        }
                    }
                    if waits(&s) {
                        later.sites.push(live.clone());
                    }
                }
                s.uses.iter().for_each(|e| live.insert(e.slot()));
            }
            later.sites[from..].reverse();
        }
        later
    }
}

/// Which bit of a register says what: that it is full after the moves of the
/// site; that the owned map has it; that it is read later; that the live map
/// has it.
const FULL: usize = 0;
const OWNED: usize = 1;
const READ: usize = 2;
const LIVE: usize = 3;

/// The registers of a map while its records are gone through.
struct Map<'f> {
    records: Maps<'f>,
    bit: usize,
    /// Every register that the map has is among these, once or more often.
    named: Vec<u32>,
}

impl<'f> Map<'f> {
    fn new(sets: &'f crate::lir::sets::RegSets, bit: usize) -> Map<'f> {
        Map {
            records: Maps::new(sets),
            bit,
            named: Vec::new(),
        }
    }

    /// Goes on to the next site.
    fn next(&mut self, code: &Code, now: &mut Now) {
        let regs = match self.records.next() {
            None => return,
            Some(Record::Changed(regs)) => regs,
            Some(Record::Full(regs)) => {
                // What the set had is taken out one by one: as many were
                // named since the last full record.
                for x in self.named.drain(..) {
                    now.put(x, self.bit, false);
                }
                regs
            }
        };
        for r in regs {
            let x = code.slots.slot(*r);
            self.named.push(x);
            now.toggle(x, self.bit);
        }
    }
}

/// Four words for each 64 slots, one for each of the bits of a register.
type Bits = [u64; 4];

struct Now {
    words: Vec<Bits>,
    /// In how many of them each map is wrong.
    wrong_owned: u32,
    wrong_live: u32,
}

/// For which registers the owned map is wrong. Only owned ones are ever full
/// or in it.
fn wrong_owned(bits: Bits) -> u64 {
    bits[FULL] ^ bits[OWNED]
}

/// For which registers the live map is wrong: it lacks one that is read, or
/// has one that nothing reads and the owned map does not have either.
fn wrong_live(bits: Bits) -> u64 {
    bits[READ] & !bits[LIVE] | bits[LIVE] & !bits[READ] & !bits[OWNED]
}

impl Now {
    #[inline]
    fn set(&mut self, word: u32, bit: usize, to: u64) {
        step();
        let bits = &mut self.words[word as usize];
        let old = *bits;
        bits[bit] = to;
        self.wrong_owned += u32::from(wrong_owned(*bits) != 0);
        self.wrong_owned -= u32::from(wrong_owned(old) != 0);
        self.wrong_live += u32::from(wrong_live(*bits) != 0);
        self.wrong_live -= u32::from(wrong_live(old) != 0);
    }

    #[inline]
    fn toggle(&mut self, x: u32, bit: usize) {
        let old = self.words[x as usize / 64][bit];
        self.set(x / 64, bit, old ^ 1 << (x % 64));
    }

    #[inline]
    fn put(&mut self, x: u32, bit: usize, on: bool) {
        if (self.words[x as usize / 64][bit] >> (x % 64) & 1 == 1) != on {
            self.toggle(x, bit);
        }
    }

    /// Goes from what was full, or read later, to what is.
    fn go(&mut self, bit: usize, from: &Set, to: &Set) {
        from.words_apart(to, &mut |word, _, new| self.set(word, bit, new));
    }

    /// The first register for which a map is wrong, and whether it lacks it.
    fn first(&self, code: &Code, bit: usize, wrong: fn(Bits) -> u64) -> Option<(Reg, bool)> {
        let regs = (0..code.slots.len() as u32).map(Reg);
        regs.map(|r| (r, code.slots.slot(r)))
            .map(|(r, x)| (r, self.words[x as usize / 64], x % 64))
            .find(|(_, bits, i)| wrong(*bits) >> i & 1 == 1)
            .map(|(r, bits, i)| (r, bits[bit] >> i & 1 == 0))
    }
}

/// Compares the maps of every site, in the order of the sites.
pub(super) fn check(
    code: &Code,
    f: &Function,
    owned: &Owned,
    later: &Later,
) -> Result<(), (At, Reason)> {
    let mut now = Now {
        words: vec![[0; 4]; code.slots.len().div_ceil(64)],
        wrong_owned: 0,
        wrong_live: 0,
    };
    let mut owned_map = Map::new(f.owned(), OWNED);
    let mut live_map = Map::new(f.live(), LIVE);
    let nothing = Set::new(code.slots.len());
    let (mut full, mut read) = (&nothing, &nothing);
    let mut later = later.sites.iter();
    for b in 0..code.blocks() {
        let log = &owned.log[owned.logs[b].clone()];
        if !log.iter().any(|c| matches!(c, Change::Site(_))) {
            continue;
        }
        now.go(FULL, full, &owned.starts[b]);
        full = &owned.ends[b];
        for change in log {
            let n = match *change {
                Change::Empty(x) => {
                    now.put(x, FULL, false);
                    continue;
                }
                Change::Full(x) => {
                    now.put(x, FULL, true);
                    continue;
                }
                Change::Site(n) => n,
            };
            let refuse = |reason| {
                let mut steps = code.steps(b as u32);
                let i = steps.position(|s| s.ins.site == n);
                Err((i.map(|i| (BlockId(b as u32), i as u32)), reason))
            };
            if let Some((at, handler, reg)) = owned.not_kept
                && at == n
            {
                return refuse(Reason::EmptyInHandler { handler, reg });
            }
            owned_map.next(code, &mut now);
            if now.wrong_owned != 0
                && let Some((reg, missing)) = now.first(code, OWNED, wrong_owned)
            {
                return refuse(Reason::OwnedMap { reg, missing });
            }
            if f.sites()[n as usize].wait.is_none() {
                continue;
            }
            live_map.next(code, &mut now);
            if let Some(next) = later.next() {
                now.go(READ, read, next);
                read = next;
            }
            if now.wrong_live != 0
                && let Some((reg, missing)) = now.first(code, LIVE, wrong_live)
            {
                return refuse(Reason::LiveMap { reg, missing });
            }
        }
    }
    Ok(())
}
