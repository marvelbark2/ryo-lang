//! The maps of the sites: what is read later, and the comparison of the maps
//! with it and with what is full.
//!
//! The sites are gone through in their order. What a map has, what is full
//! and what is read later are each a bit of the register, and all of them
//! change from site to site by what differs from the last one: in the map,
//! that is its record. So nothing is compared as a whole; the registers for
//! which a map is wrong are counted.

use super::code::{Act, Code, Maps, NONE, Step};
use super::flow::{Change, Owned};
use super::graph::{Graph, Preds, Sweeps, Way};
use super::set::{Set, Through};
use super::{At, Reason};
use crate::lir::func::Function;
use crate::lir::id::{BlockId, Reg};
use crate::lir::sets::Record;

/// What is read later.
pub(super) struct Later {
    /// At each site that waits, in their order, what its live map must have.
    sites: Vec<Set>,
    /// How often the blocks were visited.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) visits: usize,
}

impl Later {
    /// Nothing is found out for a function without a site that waits.
    pub(super) fn of(code: &Code, g: &Graph, f: &Function) -> Later {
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
        later.visits = Sweeps::run(code, g, Way::Against, Some(&preds), |b, sweeps| {
            let mut here = before[b as usize].clone();
            let mut through = Through::default();
            let mut last: Option<Set> = None;
            let ways = code.ways(b);
            for (i, e) in ways.iter().enumerate() {
                let mut there = before[e.to as usize].clone();
                if let Some(h) = e.handler {
                    there.remove(code.handlers[h.index()].failure);
                }
                let read = through.go(&there, &e.kill, &nothing, i + 1 < ways.len());
                let was = here.clone();
                here.add_since(&read, last.as_ref().map(|l| (&was, l)));
                last = Some(read);
            }
            if !here.same(&before[b as usize]) {
                before[b as usize] = here;
                for (p, _) in preds.to(b) {
                    sweeps.mark(*p);
                }
            }
        });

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

/// The register is full after the moves of the site.
const FULL: u8 = 1;
/// The owned map has it.
const OWNED: u8 = 2;
/// It is read later.
const READ: u8 = 4;
/// The live map has it.
const LIVE: u8 = 8;

/// The registers of a map while its records are gone through.
struct Map<'f> {
    records: Maps<'f>,
    bit: u8,
    /// Every register that the map has is among these, once or more often.
    named: Vec<u32>,
}

impl<'f> Map<'f> {
    fn new(sets: &'f crate::lir::sets::RegSets, bit: u8) -> Map<'f> {
        Map {
            records: Maps::new(sets),
            bit,
            named: Vec::new(),
        }
    }

    /// Goes on to the next site.
    fn next(&mut self, code: &Code, now: &mut Now) {
        match self.records.next() {
            None => {}
            Some(Record::Changed(regs)) => {
                for r in regs {
                    let x = code.slots.slot(*r);
                    self.named.push(x);
                    now.toggle(x, self.bit);
                }
            }
            Some(Record::Full(regs)) => {
                // What the set had is taken out one by one: as many were
                // named since the last full record.
                for x in self.named.drain(..) {
                    now.put(x, self.bit, false);
                }
                for r in regs {
                    let x = code.slots.slot(*r);
                    self.named.push(x);
                    now.put(x, self.bit, true);
                }
            }
        }
    }
}

/// The bits of each register, by its slot.
struct Now {
    bits: Vec<u8>,
    /// The first slot of an owned register.
    owned: u32,
    /// For how many registers each map is wrong.
    wrong_owned: u32,
    wrong_live: u32,
}

/// Whether the owned map is wrong in an owned register.
fn is_wrong_owned(bits: u8) -> bool {
    (bits & FULL != 0) != (bits & OWNED != 0)
}

/// Whether the live map is wrong in a register: it lacks one that is read,
/// or has one that nobody reads and the owned map does not have either.
fn is_wrong_live(bits: u8) -> bool {
    match (bits & READ != 0, bits & LIVE != 0) {
        (true, live) => !live,
        (false, live) => live && bits & OWNED == 0,
    }
}

impl Now {
    #[inline]
    fn toggle(&mut self, x: u32, bit: u8) {
        let old = self.bits[x as usize];
        let new = old ^ bit;
        self.bits[x as usize] = new;
        if x >= self.owned {
            self.wrong_owned += u32::from(is_wrong_owned(new));
            self.wrong_owned -= u32::from(is_wrong_owned(old));
        }
        self.wrong_live += u32::from(is_wrong_live(new));
        self.wrong_live -= u32::from(is_wrong_live(old));
    }

    #[inline]
    fn put(&mut self, x: u32, bit: u8, on: bool) {
        if (self.bits[x as usize] & bit != 0) != on {
            self.toggle(x, bit);
        }
    }

    /// The first register for which a map is wrong, and whether it lacks it.
    fn first(&self, code: &Code, bit: u8, is_wrong: fn(u8) -> bool) -> Option<(Reg, bool)> {
        let regs = (0..self.bits.len() as u32).map(Reg);
        regs.map(|r| (r, code.slots.slot(r)))
            .filter(|(_, x)| bit == LIVE || *x >= self.owned)
            .map(|(r, x)| (r, self.bits[x as usize]))
            .find(|(_, bits)| is_wrong(*bits))
            .map(|(r, bits)| (r, bits & bit == 0))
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
        bits: vec![0; code.slots.len()],
        owned: code.slots.owned,
        wrong_owned: 0,
        wrong_live: 0,
    };
    let mut owned_map = Map::new(f.owned(), OWNED);
    let mut live_map = Map::new(f.live(), LIVE);
    let nothing = Set::new(code.slots.len());
    let (mut full, mut read) = (&nothing, &nothing);
    let mut later = later.sites.iter();
    for b in 0..code.blocks() {
        full.difference(&owned.starts[b], &mut |x, there| now.put(x, FULL, there));
        full = &owned.ends[b];
        for change in &owned.log[owned.logs[b].clone()] {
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
                && let Some((reg, missing)) = now.first(code, OWNED, is_wrong_owned)
            {
                return refuse(Reason::OwnedMap { reg, missing });
            }
            if f.sites()[n as usize].wait.is_none() {
                continue;
            }
            live_map.next(code, &mut now);
            if let Some(next) = later.next() {
                read.difference(next, &mut |x, there| now.put(x, READ, there));
                read = next;
            }
            if now.wrong_live != 0
                && let Some((reg, missing)) = now.first(code, LIVE, is_wrong_live)
            {
                return refuse(Reason::LiveMap { reg, missing });
            }
        }
    }
    Ok(())
}
