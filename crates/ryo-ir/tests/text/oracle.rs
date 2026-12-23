//! A second verifier, which is slow and says what the rules say: for each
//! register by itself, at each instruction, what may be in it on some way.
//!
//! It gives everything that is wrong with a function and not the first thing,
//! so it can be asked whether what `verify` says is among it. It shares no
//! code with `verify` but the rules of the table, and has no sets, no order
//! of blocks and no sweeps: it goes over all blocks until nothing changes.

#![allow(dead_code)]

use ryo_ir::image::Image;
use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::func::{Function, HandlerKind};
use ryo_ir::lir::id::{BlockId, HandlerId, Reg, SiteId};
use ryo_ir::lir::inst::{Inst, Op, Role};
use ryo_ir::lir::reg::{Hold, RegType};
use ryo_ir::lir::rules::{Broken, Scope};
use ryo_ir::lir::table::Waits;
use ryo_ir::verify::Reason;

/// A place and what is wrong there.
pub type Wrong = (Option<(BlockId, u32)>, Reason);

/// What may be in a register: a bit for each.
const EMPTY: u8 = 1;
const FULL: u8 = 2;
/// It borrowed, and what it borrowed from may be gone.
const GONE: u8 = 4;

const CLASSES: [FailureClass; 3] = [
    FailureClass::Error,
    FailureClass::Fault,
    FailureClass::Signal,
];

struct Oracle<'a> {
    image: &'a Image,
    f: &'a Function,
    wrong: Vec<Wrong>,
    /// What may be in each register where each block begins.
    before: Vec<Vec<u8>>,
    /// What is read later where each block begins.
    later: Vec<Vec<bool>>,
    changed: bool,
}

/// Everything that is wrong with a function. What is wrong with its flow is
/// only looked for if the rest is right.
pub fn wrong(image: &Image, f: &Function) -> Vec<Wrong> {
    let blocks = f.blocks() as usize;
    let mut o = Oracle {
        image,
        f,
        wrong: Vec::new(),
        before: vec![vec![0; f.regs().len()]; blocks],
        later: vec![vec![false; f.regs().len()]; blocks],
        changed: true,
    };
    o.form();
    if !o.wrong.is_empty() {
        return o.wrong;
    }
    let params = f.signature().params.len();
    for (r, state) in o.before[0].iter_mut().enumerate() {
        *state = if r < params { FULL } else { EMPTY };
    }
    while std::mem::take(&mut o.changed) {
        (0..blocks).for_each(|b| o.block(b));
    }
    o.changed = true;
    while std::mem::take(&mut o.changed) {
        (0..blocks).rev().for_each(|b| o.read_later(b, false));
    }
    o.wrong.clear();
    for b in 0..blocks {
        o.block(b);
        o.read_later(b, true);
    }
    o.wrong
}

impl Oracle<'_> {
    fn hold(&self, r: Reg) -> Hold {
        self.f.regs()[r.index()].hold
    }

    fn is_owned(&self, r: Reg) -> bool {
        self.hold(r) == Hold::Owned
    }

    fn owner(&self, r: Reg) -> Option<Reg> {
        match self.hold(r) {
            Hold::Borrowed(owner) => owner,
            _ => None,
        }
    }

    fn say(&mut self, b: usize, i: usize, reason: Reason) {
        let place = Some((BlockId(b as u32), i as u32));
        self.wrong.push((place, reason));
    }

    /// The handlers that a site can fail into, by the class.
    fn handlers(&self, inst: &Inst<'_>, site: Option<SiteId>) -> Vec<HandlerId> {
        let raises = inst.info().raises;
        let raised = [raises.error, raises.fault, raises.signal];
        let classes = CLASSES.into_iter().zip(raised).filter(|(_, r)| *r);
        let found = classes.filter_map(|(c, _)| self.f.handler_for(site?, c));
        found.collect()
    }

    /// Everything but the flow.
    fn form(&mut self) {
        let f = self.f;
        let scope = Scope {
            env: self.image,
            regs: f.regs(),
            sig: f.signature(),
        };
        for r in (0..f.regs().len() as u32).map(Reg) {
            if let Err(b) = scope.check_decl(r) {
                self.wrong.push((None, Reason::Register(r, b)));
            }
        }
        if let Err(Broken::Pass(r)) = scope.check_params() {
            self.wrong.push((None, Reason::Param(r)));
        }
        for (i, h) in f.handlers().iter().enumerate() {
            let id = HandlerId(i as u32);
            let r = f.regs()[h.failure.index()];
            if (r.ty, r.hold) != (RegType::Failure, Hold::Owned) {
                self.wrong.push((None, Reason::FailureRegister(id)));
            }
            let earlier = f.handlers()[..i].iter().any(|o| o.entry == h.entry);
            if earlier || h.entry == BlockId(0) {
                self.wrong.push((None, Reason::SharedEntry(id)));
            }
            if f.kept().to_vec(i).contains(&h.failure) {
                self.wrong.push((None, Reason::FailureKept(id)));
            }
        }
        let is_entry = |b: BlockId| f.handlers().iter().any(|h| h.entry == b);
        // All edges, and those before which no check stands.
        let blocks = f.blocks() as usize;
        let mut edges = vec![Vec::new(); blocks];
        let mut unchecked = vec![Vec::new(); blocks];
        for b in 0..blocks {
            let mut checked = false;
            for (i, instr) in f.code(BlockId(b as u32)).enumerate() {
                let inst = instr.inst;
                if let Err(e) = scope.check(&inst) {
                    self.say(b, i, Reason::Rule(e));
                }
                if inst.info().waits == Waits::Always && !f.signature().suspending {
                    self.say(b, i, Reason::WaitInDirect);
                }
                if let Inst::Rollback { failure, .. } = inst {
                    let mut handlers = f.handlers().iter();
                    let in_place = handlers.any(|h| {
                        let catches = matches!(h.kind, HandlerKind::Catch { .. });
                        catches && h.entry.index() == b && h.failure == failure
                    });
                    if i > 0 || !in_place {
                        self.say(b, i, Reason::Rollback);
                    }
                }
                checked |= inst.op() == Op::SignalCheck;
                let mut to = Vec::new();
                inst.for_each_successor(|b| to.push(b));
                for t in &to {
                    if *t == BlockId(0) {
                        self.say(b, i, Reason::ToStart);
                    } else if is_entry(*t) {
                        self.say(b, i, Reason::IntoHandler(*t));
                    }
                }
                let handlers = self.handlers(&inst, instr.site).into_iter();
                to.extend(handlers.map(|h| f.handlers()[h.index()].entry));
                edges[b].extend(to.iter().map(|b| b.index()));
                if !checked {
                    unchecked[b].extend(to.iter().map(|b| b.index()));
                }
            }
        }
        let reach = |edges: &[Vec<usize>], from: &[usize]| {
            let mut seen = vec![false; blocks];
            let mut work = from.to_vec();
            while let Some(b) = work.pop() {
                if !std::mem::replace(&mut seen[b], true) {
                    work.extend(&edges[b]);
                }
            }
            seen
        };
        let seen = reach(&edges, &[0]);
        // What leads only to an end is in no cycle.
        let mut left: Vec<bool> = unchecked.iter().map(|to| !to.is_empty()).collect();
        while let Some(b) =
            (0..blocks).find(|b| left[*b] && unchecked[*b].iter().all(|to| !left[*to]))
        {
            left[b] = false;
        }
        for b in 0..blocks {
            let id = BlockId(b as u32);
            if !seen[b] {
                self.wrong.push((None, Reason::Unreached(id)));
            } else if left[b] && reach(&unchecked, &unchecked[b])[b] {
                self.wrong.push((None, Reason::NoCheck(id)));
            }
        }
    }

    /// Brings the state of an edge into a block.
    fn arrive(&mut self, to: BlockId, state: &[u8]) {
        for (there, new) in self.before[to.index()].iter_mut().zip(state) {
            self.changed |= *there | new != *there;
            *there |= new;
        }
    }

    /// Goes through a block with what may be in the registers, and says what
    /// is wrong on some way.
    fn block(&mut self, b: usize) {
        let f = self.f;
        let regs = || (0..f.regs().len() as u32).map(Reg);
        let all_owned: Vec<Reg> = regs().filter(|r| self.is_owned(*r)).collect();
        let mut now = self.before[b].clone();
        for (i, instr) in f.code(BlockId(b as u32)).enumerate() {
            let inst = instr.inst;
            let (mut uses, mut moved, mut updated) = (Vec::new(), Vec::new(), Vec::new());
            let (mut writes, mut on_first) = (Vec::new(), Vec::new());
            inst.for_each_reg(|r, role, _| match role {
                Role::Read => uses.push(r),
                Role::Take if !self.is_owned(r) => uses.push(r),
                Role::Take | Role::Move => {
                    uses.push(r);
                    moved.push(r);
                }
                Role::Update => {
                    uses.push(r);
                    updated.push(r);
                }
                Role::Write => writes.push(r),
                Role::WriteOnFirst => on_first.push(r),
            });

            // Everything that it uses is full.
            for &r in &uses {
                if now[r.index()] & EMPTY != 0 {
                    self.say(b, i, Reason::Empty(r));
                }
                if now[r.index()] & GONE != 0 {
                    let owner = self.owner(r).unwrap();
                    self.say(b, i, Reason::Borrowed { owner, by: r });
                }
            }
            // What it moves or updates it uses once, and nothing of it.
            let changed: Vec<Reg> = moved.iter().chain(&updated).copied().collect();
            for c in changed.iter().copied().filter(|r| all_owned.contains(r)) {
                if uses.iter().filter(|r| **r == c).count() > 1 {
                    self.say(b, i, Reason::MovedAndRead(c));
                }
                for &r in &uses {
                    if self.owner(r) == Some(c) {
                        self.say(b, i, Reason::Borrowed { owner: c, by: r });
                    }
                }
            }
            for &r in &moved {
                now[r.index()] = EMPTY;
            }
            let lose = |o: &Self, now: &mut [u8], owners: &[Reg]| {
                for r in regs().filter(|r| o.owner(*r).is_some_and(|o| owners.contains(&o))) {
                    let s = &mut now[r.index()];
                    if *s & FULL != 0 {
                        *s = *s & !FULL | GONE;
                    }
                }
            };

            if let Some(site) = instr.site {
                let owned = f.owned().to_vec(site.index());
                for r in all_owned.iter().copied() {
                    if owned.contains(&r) && now[r.index()] & EMPTY != 0 {
                        self.say(
                            b,
                            i,
                            Reason::OwnedMap {
                                reg: r,
                                missing: false,
                            },
                        );
                    }
                    if !owned.contains(&r) && now[r.index()] & FULL != 0 {
                        self.say(
                            b,
                            i,
                            Reason::OwnedMap {
                                reg: r,
                                missing: true,
                            },
                        );
                    }
                }
                for h in self.handlers(&inst, Some(site)) {
                    let handler = f.handlers()[h.index()];
                    let kept = f.kept().to_vec(h.index());
                    let mut state = now.clone();
                    let mut lost = moved.clone();
                    // What was gone in one of them is gone still.
                    for &r in &writes {
                        state[r.index()] = EMPTY | state[r.index()] & GONE;
                    }
                    for r in all_owned.iter().copied() {
                        if !kept.contains(&r) {
                            state[r.index()] = EMPTY;
                            lost.push(r);
                            continue;
                        }
                        if now[r.index()] & EMPTY != 0 {
                            let reason = Reason::EmptyInHandler { handler: h, reg: r };
                            self.say(b, i, reason);
                        }
                        // It is what the function says.
                        state[r.index()] = FULL;
                    }
                    lose(self, &mut state, &lost);
                    state[handler.failure.index()] = FULL;
                    self.arrive(handler.entry, &state);
                }
            }
            lose(self, &mut now, &changed);

            for (k, &r) in writes.iter().chain(&on_first).enumerate() {
                let is_updated = !self.is_owned(r) && updated.contains(&r);
                if is_updated || writes.iter().chain(&on_first).take(k).any(|w| *w == r) {
                    self.say(b, i, Reason::Twice(r));
                }
                if self.is_owned(r) && now[r.index()] & FULL != 0 {
                    self.say(b, i, Reason::Full(r));
                }
            }
            let mut first = now.clone();
            for &r in &writes {
                now[r.index()] = FULL;
            }
            for &r in writes.iter().chain(&on_first) {
                first[r.index()] = FULL;
            }
            for &by in writes.iter().chain(&on_first) {
                if let Some(owner) = self.owner(by)
                    && first[owner.index()] & EMPTY != 0
                {
                    self.say(b, i, Reason::NoOwner { owner, by });
                }
            }
            if inst.op() == Op::Return {
                for r in all_owned.iter().copied() {
                    if now[r.index()] & FULL != 0 {
                        self.say(b, i, Reason::LostCount(r));
                    }
                }
            }
            let mut to = Vec::new();
            inst.for_each_successor(|b| to.push(b));
            for (k, block) in to.into_iter().enumerate() {
                let state = if k == 0 { first.clone() } else { now.clone() };
                self.arrive(block, &state);
                for r in all_owned.iter().copied() {
                    let all = self.before[block.index()][r.index()];
                    if all & EMPTY != 0 && all & FULL != 0 {
                        self.say(b, i, Reason::EdgesDisagree { block, reg: r });
                    }
                }
            }
        }
    }

    /// Goes through a block backwards with what is read later, and compares
    /// the live maps if `compare`.
    fn read_later(&mut self, b: usize, compare: bool) {
        let f = self.f;
        let mut later = vec![false; f.regs().len()];
        let code: Vec<_> = f.code(BlockId(b as u32)).collect();
        for (i, instr) in code.iter().enumerate().rev() {
            let inst = instr.inst;
            let mut writes = Vec::new();
            let mut on_first = Vec::new();
            let mut uses = Vec::new();
            inst.for_each_reg(|r, role, _| match role {
                Role::Write => writes.push(r),
                Role::WriteOnFirst => on_first.push(r),
                _ => uses.push(r),
            });
            let mut k = 0;
            inst.for_each_successor(|to| {
                for r in (0..later.len() as u32).map(Reg) {
                    let given = k == 0 && on_first.contains(&r);
                    later[r.index()] |= !given && self.later[to.index()][r.index()];
                }
                k += 1;
            });
            writes.iter().for_each(|r| later[r.index()] = false);
            for h in self.handlers(&inst, instr.site) {
                let h = f.handlers()[h.index()];
                for (r, read) in self.later[h.entry.index()].iter().enumerate() {
                    later[r] |= *read && r != h.failure.index();
                }
            }
            let wait = instr.site.and_then(|s| Some((s, f.site(s)?.wait?)));
            if let Some((site, wait)) = wait.filter(|_| compare) {
                let live = f.live().to_vec(wait as usize);
                let owned = f.owned().to_vec(site.index());
                for reg in (0..later.len() as u32).map(Reg) {
                    let (read, has) = (later[reg.index()], live.contains(&reg));
                    if read && !has {
                        self.say(b, i, Reason::LiveMap { reg, missing: true });
                    }
                    if has && !read && !owned.contains(&reg) {
                        self.say(
                            b,
                            i,
                            Reason::LiveMap {
                                reg,
                                missing: false,
                            },
                        );
                    }
                }
            }
            uses.iter().for_each(|r| later[r.index()] = true);
        }
        self.changed |= later != self.later[b];
        self.later[b] = later;
    }
}
