//! What is in each register: the analysis with the edges.
//!
//! The edges into a block have to agree on which owned registers are full, so
//! what is full where a block begins follows from any one edge, and the
//! others are compared with it. Of any other register it is asked whether it *may* be
//! empty, and of one that borrows, whether what it had *may* be gone; both
//! are the least sets that hold on every edge.

use core::ops::Range;

use super::code::{Act, Code, Event, NONE, Step};
use super::graph::{Graph, Sweeps, Way};
use super::set::{Pending, Set, Through};
use super::shrink::settle;
use super::{At, Reason};
use crate::lir::id::{BlockId, HandlerId, Reg};

type Result<T> = core::result::Result<T, (At, Reason)>;

/// What may be wrong with the registers that are not owned, by the block in
/// whose beginning it is.
pub(super) struct May {
    /// Those that may be empty. What it says of owned ones means nothing.
    pub(super) empty: Vec<Set>,
    /// Those whose content may be gone.
    pub(super) gone: Vec<Set>,
}

/// The owned registers that are full.
pub(super) struct Owned {
    /// Where each block begins.
    pub(super) starts: Vec<Set>,
    /// Where it ends, on every edge but what a first edge alone is given.
    pub(super) ends: Vec<Set>,
    /// What happens to the owned registers, in the order in which the blocks
    /// were gone through, and where that of each block begins and ends.
    pub(super) log: Vec<Change>,
    pub(super) logs: Vec<Range<usize>>,
    /// The first site where a register is not full that a handler keeps, by
    /// its number, with the handler and the register.
    pub(super) not_kept: Option<(u32, HandlerId, Reg)>,
    /// How often blocks were visited for the sets of [`May`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) visits: usize,
}

/// What an instruction does that the maps have to do with: a site stands
/// between what it moves and what it writes.
#[derive(Clone, Copy)]
pub(super) enum Change {
    /// An owned register is empty now.
    Empty(u32),
    /// The maps of this site apply.
    Site(u32),
    /// An owned register is full now.
    Full(u32),
}

/// What may be wrong where each block begins, and how often the blocks were
/// visited to find it. `enough` is that of [`Graph::enough`]; what is found
/// does not hang on it.
pub(super) fn may(code: &Code, g: &Graph, params: usize, enough: usize) -> (May, usize) {
    let n = code.slots.len();
    let nothing = vec![Set::new(n); code.blocks()];
    let mut may = May {
        empty: nothing.clone(),
        gone: nothing,
    };
    let first = &mut may.empty[0];
    first.fill(0..code.slots.owned, true);
    for r in 0..params {
        first.remove(code.slots.slot(Reg(r as u32)));
    }
    for (gone, h) in may.gone.iter_mut().zip(&code.entry_of) {
        if let Some(h) = h {
            *gone = code.handlers[h.index()].gone.clone();
        }
    }
    let sweeps = Sweeps::run(code, g, Way::Along, None, enough, |b, sweeps| {
        let here = (may.empty[b as usize].clone(), may.gone[b as usize].clone());
        let (mut empty, mut gone) = (Through::default(), Through::default());
        let ways = code.ways(b);
        for (i, e) in ways.iter().enumerate() {
            let follows = i + 1 < ways.len();
            let empty = empty.go(&here.0, &e.kill, &e.empty, follows);
            let gone = gone.go(&here.1, &e.kill, &e.gone, follows);
            let there = e.to as usize;
            if may.empty[there].add(&empty) | may.gone[there].add(&gone) {
                sweeps.mark(e.to);
            }
        }
        ways.len()
    });
    let mut visits = sweeps.visits;
    if !sweeps.is_done() {
        // What the edges themselves add is there since the first sweep.
        let blocks = 0..code.blocks() as u32;
        let ways = blocks.flat_map(|b| code.ways(b).iter().map(move |e| (b, e.to, e.kill.clone())));
        visits += settle(&g.order, ways, &mut [&mut may.empty, &mut may.gone]);
    }
    (may, visits)
}

/// Goes through every block, in the order of the search from the first one,
/// and gives the first instruction that uses or writes what it may not.
pub(super) fn check(code: &Code, g: &Graph, params: usize) -> Result<Owned> {
    let (may, visits) = may(code, g, params, g.enough(code));
    let nothing = Set::new(code.slots.len());
    let mut starts: Vec<Option<Set>> = vec![None; code.blocks()];
    let mut first = nothing.clone();
    for r in 0..params {
        let slot = code.slots.slot(Reg(r as u32));
        if code.slots.is_owned(slot) {
            first.insert(slot);
        }
    }
    starts[0] = Some(first);
    for (b, h) in code.entry_of.iter().enumerate() {
        if let Some(h) = h {
            let h = &code.handlers[h.index()];
            let mut full = h.kept.clone();
            full.insert(h.failure);
            starts[b] = Some(full);
        }
    }
    let mut c = Checker {
        code,
        full: nothing.clone(),
        pending: Pending::default(),
        empty: nothing.clone(),
        gone: nothing.clone(),
        named: vec![Named::default(); code.slots.len()],
        now: 0,
        began: 0,
        log: Vec::with_capacity(code.instructions()),
        kept: Kept::new(code),
        not_kept: None,
    };
    let mut logs = vec![0..0; code.blocks()];
    let mut ends = vec![nothing; code.blocks()];
    for &b in &g.order {
        // There is one: the search came to the block from one that is before
        // it in this order, or by a failure.
        if let Some(full) = &starts[b as usize] {
            c.full = full.clone();
        }
        c.empty = may.empty[b as usize].clone();
        c.gone = may.gone[b as usize].clone();
        c.began = c.now;
        let from = c.log.len();
        let mut last = None;
        for (i, step) in code.steps(b).enumerate() {
            c.instruction(step)
                .map_err(|r| (Some((BlockId(b), i as u32)), r))?;
            last = Some((i, step));
        }
        if let Some((i, step)) = last {
            c.leave(b, step, &mut starts)
                .map_err(|r| (Some((BlockId(b), i as u32)), r))?;
        }
        logs[b as usize] = from..c.log.len();
        ends[b as usize] = c.full.clone();
    }
    let starts = starts
        .into_iter()
        .map(|s| s.unwrap_or_else(|| c.full.clone()));
    Ok(Owned {
        starts: starts.collect(),
        ends,
        log: c.log,
        logs,
        not_kept: c.not_kept,
        visits,
    })
}

/// The last instructions that named a register, by their numbers in the
/// order in which they are gone through. What they did in this block is
/// known from these, and what was before from the sets.
#[derive(Clone, Copy, Default)]
struct Named {
    /// That used it, once or more often. This is only noted where an
    /// instruction changes an owned register.
    used: u32,
    twice: u32,
    /// That moved or updated it.
    changed: u32,
    written: u32,
    /// That moved it.
    moved: u32,
}

/// What was compared for the handlers before.
struct Kept {
    /// What was full at the last site that fails into each handler.
    full: Vec<Option<Set>>,
    /// For each class of failure, the last handler that was looked at.
    last: [Option<HandlerId>; 3],
}

impl Kept {
    fn new(code: &Code) -> Kept {
        Kept {
            full: vec![None; code.handlers.len()],
            last: [None; 3],
        }
    }
}

struct Checker<'c> {
    code: &'c Code,
    /// The owned registers that are full now, but for what is pending.
    full: Set,
    pending: Pending,
    /// What may be empty or gone where the block begins.
    empty: Set,
    gone: Set,
    named: Vec<Named>,
    /// The number of the instruction, from 1, and that of the last one
    /// before this block.
    now: u32,
    began: u32,
    log: Vec<Change>,
    kept: Kept,
    not_kept: Option<(u32, HandlerId, Reg)>,
}

impl Checker<'_> {
    /// Whether an owned register is full.
    #[inline]
    fn is_full(&self, x: u32) -> bool {
        let Named { written, moved, .. } = self.named[x as usize];
        if written.max(moved) > self.began {
            // One instruction moves before it writes.
            written >= moved
        } else {
            self.full.has(x)
        }
    }

    /// Whether one that is not owned may be empty.
    #[inline]
    fn may_be_empty(&self, x: u32) -> bool {
        self.named[x as usize].written <= self.began && self.empty.has(x)
    }

    /// Whether what one borrowed from its owner may be gone.
    #[inline]
    fn may_be_gone(&self, owner: u32, x: u32) -> bool {
        let written = self.named[x as usize].written.max(self.began);
        self.named[owner as usize].changed > written || written == self.began && self.gone.has(x)
    }

    /// Checks one instruction and goes past it, on the edge to its first
    /// successor.
    #[inline]
    fn instruction(&mut self, step: Step<'_>) -> core::result::Result<(), Reason> {
        let slots = &self.code.slots;
        let Step { ins, uses, writes } = step;
        self.now += 1;

        let mut updated = NONE;
        for e in uses {
            let x = e.slot();
            if slots.is_owned(x) {
                if !self.is_full(x) {
                    return Err(Reason::Empty(slots.reg(x)));
                }
            } else if self.may_be_empty(x) {
                return Err(Reason::Empty(slots.reg(x)));
            } else if let Some(owner) = slots.owner(x)
                && self.may_be_gone(owner, x)
            {
                return Err(self.borrowed(owner, x));
            }
            if e.act() == Act::Update {
                updated = x;
            }
        }
        if ins.changes {
            self.change(uses)?;
        }
        if ins.site != NONE {
            self.log.push(Change::Site(ins.site));
            if !self.code.handlers.is_empty() {
                self.compare_kept(ins.site);
            }
        }

        for (k, e) in writes.iter().enumerate() {
            let x = e.slot();
            let is_owned = slots.is_owned(x);
            let written = self.named[x as usize].written;
            if x == updated && !is_owned || k > 0 && written == self.now {
                return Err(Reason::Twice(slots.reg(x)));
            }
            if is_owned {
                if self.is_full(x) {
                    return Err(Reason::Full(slots.reg(x)));
                }
                self.pending.toggle(&mut self.full, x);
                // On the first edge alone it is of no site.
                if e.act() == Act::Write {
                    self.log.push(Change::Full(x));
                }
            }
            self.named[x as usize].written = self.now;
        }
        for e in writes {
            let x = e.slot();
            if let Some(owner) = slots.owner(x).filter(|o| !self.is_full(*o)) {
                let (owner, by) = (slots.reg(owner), slots.reg(x));
                return Err(Reason::NoOwner { owner, by });
            }
        }
        if ins.returns {
            self.pending.settle(&mut self.full);
            if let Some(x) = self.full.first() {
                return Err(Reason::LostCount(slots.reg(x)));
            }
        }
        Ok(())
    }

    fn borrowed(&self, owner: u32, by: u32) -> Reason {
        Reason::Borrowed {
            owner: self.code.slots.reg(owner),
            by: self.code.slots.reg(by),
        }
    }

    /// The uses of an instruction that moves or updates an owned register:
    /// it uses that one once, and none that borrows from it. Then what it
    /// moves leaves.
    fn change(&mut self, uses: &[Event]) -> core::result::Result<(), Reason> {
        let slots = &self.code.slots;
        for e in uses {
            let named = &mut self.named[e.slot() as usize];
            if core::mem::replace(&mut named.used, self.now) == self.now {
                named.twice = self.now;
            }
            if e.act() != Act::Read {
                named.changed = self.now;
            }
        }
        for e in uses {
            let x = e.slot();
            let named = self.named[x as usize];
            if slots.is_owned(x) {
                if named.changed == self.now && named.twice == self.now {
                    return Err(Reason::MovedAndRead(slots.reg(x)));
                }
            } else if let Some(owner) = slots.owner(x)
                && self.named[owner as usize].changed == self.now
            {
                return Err(self.borrowed(owner, x));
            }
        }
        for e in uses.iter().filter(|e| e.act() == Act::Move) {
            self.named[e.slot() as usize].moved = self.now;
            self.pending.toggle(&mut self.full, e.slot());
            self.log.push(Change::Empty(e.slot()));
        }
        Ok(())
    }

    /// Compares what is full at a site with what the handlers keep that it
    /// can fail into.
    fn compare_kept(&mut self, site: u32) {
        let code = self.code;
        for (class, h) in code.targets[site as usize].iter().enumerate() {
            let Some(h) = *h else { continue };
            let kept = &code.handlers[h.index()].kept;
            if kept.is_empty() {
                continue;
            }
            self.pending.settle(&mut self.full);
            // Known from before: the same handler, or else another one.
            let before = match &self.kept.full[h.index()] {
                Some(full) => Some((kept, full)),
                None => self.kept.last[class].and_then(|h| {
                    let full = self.kept.full[h.index()].as_ref()?;
                    Some((&code.handlers[h.index()].kept, full))
                }),
            };
            match kept.first_missing(&self.full, before) {
                None => {
                    self.kept.full[h.index()] = Some(self.full.clone());
                    self.kept.last[class] = Some(h);
                }
                Some(x) if self.not_kept.is_none_or(|(first, ..)| site < first) => {
                    self.not_kept = Some((site, h, code.slots.reg(x)));
                }
                Some(_) => {}
            }
        }
    }

    /// Compares what is full at the end of a block with where it goes, by
    /// its last instruction. What that writes for the first edge only is not
    /// full any more after this.
    fn leave(
        &mut self,
        b: u32,
        last: Step<'_>,
        starts: &mut [Option<Set>],
    ) -> core::result::Result<(), Reason> {
        let code = self.code;
        self.pending.settle(&mut self.full);
        let mut first = self.full.clone();
        let mut given = None;
        for e in last.writes {
            if e.act() == Act::WriteOnFirst && code.slots.is_owned(e.slot()) {
                self.full.remove(e.slot());
                given.get_or_insert(e.slot());
            }
        }
        let ways = code.ways(b);
        let failures = ways.iter().take_while(|e| e.handler.is_some()).count();
        let ways = &ways[failures..];
        let disagree = |to: u32, x: u32| {
            Err(Reason::EdgesDisagree {
                block: BlockId(to),
                reg: code.slots.reg(x),
            })
        };
        for (k, e) in ways.iter().enumerate() {
            let full = if k == 0 { &mut first } else { &mut self.full };
            if let Some(x) = given
                && k > 0
                && e.to == ways[0].to
            {
                return disagree(e.to, x);
            }
            if let Some(there) = &starts[e.to as usize] {
                if let Some(x) = full.first_difference(there) {
                    return disagree(e.to, x);
                }
                // They are equal: from here on they are one, and the next
                // comparison is short.
                *full = there.clone();
            }
        }
        if given.is_none() {
            // The ways are alike, so the first one shares this too.
            first = self.full.clone();
        }
        for (k, e) in ways.iter().enumerate() {
            let full = if k == 0 { &first } else { &self.full };
            starts[e.to as usize].get_or_insert_with(|| full.clone());
        }
        Ok(())
    }
}
