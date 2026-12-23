//! A machine that runs functions, to judge what the verifier says of them.
//!
//! It is no analysis: it takes one way through the code, by chance at every
//! branch and at every site that can fail, and holds what is in the registers
//! there. An owned register has an object with a count and a version, one
//! that borrows remembers which object it was borrowed from and what version
//! that had. So a use after a release, a count that is lost, a map that is
//! not the truth and a cycle without a check are things that happen, and not
//! sets that disagree.
//!
//! It is told nothing by [`ryo_ir::verify`]: it asks the table what an
//! instruction does with its registers, and the function for its maps, which
//! it compares with what it holds. After a wait it treats every register
//! that the live map does not have as lost.

#![allow(dead_code)]

use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::func::{Function, HandlerKind};
use ryo_ir::lir::id::{BlockId, HandlerId, Reg};
use ryo_ir::lir::inst::{Inst, Op, Role};
use ryo_ir::lir::reg::Hold;
use ryo_ir::lir::table::Waits;
use ryo_ir::verify::Reason;

/// A place and what went wrong there, in the words of the verifier.
pub type Wrong = (Option<(BlockId, u32)>, Reason);

/// Numbers that look like any (splitmix64).
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }

    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn of<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

struct Object {
    /// Whether the count that a register holds is still held.
    is_alive: bool,
    /// How often it was changed in place.
    version: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Content {
    Empty,
    /// The number of an object, for an owned register.
    Owns(usize),
    /// The object that it was borrowed from and its version then.
    Borrows(usize, u32),
    /// Nothing that could be lost.
    Value,
}

/// One run.
struct Machine<'f, 'r> {
    f: &'f Function,
    random: &'r mut Random,
    /// One in so many of the sites that can fail does, in this run.
    fails: usize,
    objects: Vec<Object>,
    regs: Vec<Content>,
    /// For each register, the last wait whose live map lacked it, if it was
    /// not written since.
    lost: Vec<Option<(BlockId, u32)>>,
    wrong: Vec<Wrong>,
    /// Instructions so far, the last of them that was a check, and when each
    /// block was last begun.
    time: usize,
    checked: usize,
    begun: Vec<Option<usize>>,
    /// The handler that a failure has just come to.
    caught: Option<HandlerId>,
}

/// Runs a function once, for so many instructions at most, and adds what goes
/// wrong. The run goes on as if it had not, so one mistake does not hide the
/// next. Gives, for each block, whether it came there.
pub fn run(f: &Function, random: &mut Random, steps: usize, wrong: &mut Vec<Wrong>) -> Vec<bool> {
    let n = f.regs().len();
    let mut m = Machine {
        f,
        fails: *random.of(&[3, 12, 60]),
        random,
        objects: Vec::new(),
        regs: vec![Content::Empty; n],
        lost: vec![None; n],
        wrong: Vec::new(),
        time: 0,
        checked: 0,
        begun: vec![None; f.blocks() as usize],
        caught: None,
    };
    for r in 0..f.signature().params.len() {
        m.fill(Reg(r as u32));
    }
    let mut next = Some(BlockId(0));
    while let Some(b) = next.filter(|_| m.time < steps) {
        // Begun before, and no check since: this can go on for ever.
        if m.begun[b.index()].is_some_and(|t| m.checked <= t) {
            m.wrong.push((None, Reason::NoCheck(b)));
            break;
        }
        m.begun[b.index()] = Some(m.time);
        next = m.block(b);
    }
    // Every count was given back, or something was said of it.
    if next.is_none() && m.wrong.is_empty() {
        assert!(m.objects.iter().all(|o| !o.is_alive), "a count is lost");
    }
    wrong.append(&mut m.wrong);
    m.begun.iter().map(Option::is_some).collect()
}

impl Machine<'_, '_> {
    fn hold(&self, r: Reg) -> Hold {
        self.f.regs()[r.index()].hold
    }

    fn is_owned(&self, r: Reg) -> bool {
        self.hold(r) == Hold::Owned
    }

    fn is_full(&self, r: Reg) -> bool {
        self.regs[r.index()] != Content::Empty
    }

    fn object(&self, r: Reg) -> Option<usize> {
        match self.regs[r.index()] {
            Content::Owns(o) => Some(o),
            _ => None,
        }
    }

    /// Writes to a register. What borrows does so from what its owner holds
    /// now; if that is nothing, from an object that nobody has.
    fn fill(&mut self, r: Reg) {
        self.lost[r.index()] = None;
        self.regs[r.index()] = match self.hold(r) {
            Hold::Owned => {
                self.objects.push(Object {
                    is_alive: true,
                    version: 0,
                });
                Content::Owns(self.objects.len() - 1)
            }
            Hold::Borrowed(Some(owner)) => match self.object(owner) {
                Some(o) => Content::Borrows(o, self.objects[o].version),
                None => Content::Borrows(usize::MAX, 0),
            },
            _ => Content::Value,
        };
    }

    /// The count of an owned register is given away or back.
    fn let_go(&mut self, r: Reg) {
        if let Some(o) = self.object(r) {
            assert!(self.objects[o].is_alive, "released twice");
            self.objects[o].is_alive = false;
        }
        self.regs[r.index()] = Content::Empty;
    }

    fn is_gone(&self, r: Reg) -> bool {
        match self.regs[r.index()] {
            Content::Borrows(o, version) => self
                .objects
                .get(o)
                .is_none_or(|o| !o.is_alive || o.version != version),
            _ => false,
        }
    }

    fn owned(&self) -> Vec<Reg> {
        let all = (0..self.f.regs().len() as u32).map(Reg);
        all.filter(|r| self.is_owned(*r)).collect()
    }

    /// Runs a block, and gives the one that comes after it, if one does.
    fn block(&mut self, b: BlockId) -> Option<BlockId> {
        let f = self.f;
        for (i, instr) in f.code(b).enumerate() {
            let at = (b, i as u32);
            let inst = instr.inst;
            let info = inst.info();
            self.time += 1;
            if info.waits == Waits::Always && !f.signature().suspending {
                self.wrong.push((Some(at), Reason::WaitInDirect));
            }
            let caught = self.caught.take();
            if let Inst::Rollback { failure, .. } = inst {
                let is_right = caught.is_some_and(|h| {
                    let h = f.handlers()[h.index()];
                    matches!(h.kind, HandlerKind::Catch { .. }) && h.failure == failure
                });
                if !is_right {
                    self.wrong.push((Some(at), Reason::Rollback));
                }
            }

            let (mut uses, mut moves, mut updates) = (Vec::new(), Vec::new(), Vec::new());
            let (mut writes, mut on_first) = (Vec::new(), Vec::new());
            inst.for_each_reg(|r, role, _| {
                match role {
                    Role::Write => return writes.push(r),
                    Role::WriteOnFirst => return on_first.push(r),
                    Role::Move => moves.push(r),
                    Role::Take if self.is_owned(r) => moves.push(r),
                    Role::Update => updates.push(r),
                    Role::Read | Role::Take => {}
                }
                uses.push(r);
            });
            self.use_all(at, &uses, &moves, &updates);
            moves.iter().for_each(|r| self.let_go(*r));

            if inst.op() == Op::SignalCheck {
                self.checked = self.time;
            }
            if let Some(site) = instr.site {
                self.compare_owned(at, site.index());
                if let Some(wait) = f.sites()[site.index()].wait {
                    let live = f.live().to_vec(wait as usize);
                    for r in (0..f.regs().len() as u32).map(Reg) {
                        if !live.contains(&r) {
                            self.lost[r.index()] = Some(at);
                        }
                    }
                }
                let mut to = Vec::new();
                inst.for_each_successor(|b| to.push(b));
                let ends_here = info.ends && to.is_empty();
                let raises = info.raises;
                let classes = [
                    (FailureClass::Error, raises.error),
                    (FailureClass::Fault, raises.fault),
                    (FailureClass::Signal, raises.signal),
                ];
                let handler = f.sites()[site.index()].handler;
                for (class, _) in classes.into_iter().filter(|c| c.1) {
                    // One that nothing takes ends the run, and is rare.
                    let taken = self.taker(handler, class);
                    let rare = if taken.is_none() { 40 } else { self.fails };
                    if self.random.one_in(rare) {
                        return self.fail(at, taken, &writes);
                    }
                }
                if ends_here {
                    let classes: Vec<_> = classes.iter().filter(|c| c.1).collect();
                    let class = self.random.of(&classes).0;
                    return self.fail(at, self.taker(handler, class), &writes);
                }
            }

            for r in &updates {
                if let Some(o) = self.object(*r) {
                    self.objects[o].version += 1;
                }
            }
            let mut to = Vec::new();
            inst.for_each_successor(|b| to.push(b));
            let way = self.random.below(to.len());
            if way == 0 {
                writes.extend(&on_first);
            }
            self.write_all(at, &writes, &updates);
            if inst.op() == Op::Return {
                for r in self.owned() {
                    if self.is_full(r) {
                        self.wrong.push((Some(at), Reason::LostCount(r)));
                    }
                }
                return None;
            }
            if info.ends {
                return to.get(way).copied();
            }
        }
        unreachable!("a block has an end")
    }

    /// Everything that an instruction uses is there, and what it changes it
    /// names once.
    fn use_all(&mut self, at: (BlockId, u32), uses: &[Reg], moves: &[Reg], updates: &[Reg]) {
        for &r in uses {
            if !self.is_full(r) {
                self.wrong.push((Some(at), Reason::Empty(r)));
            } else if self.is_gone(r) {
                let Hold::Borrowed(Some(owner)) = self.hold(r) else {
                    unreachable!("only what borrows can be gone")
                };
                let gone = Reason::Borrowed { owner, by: r };
                self.wrong.push((Some(at), gone));
            }
            if let Some(wait) = self.lost[r.index()] {
                let lost = Reason::LiveMap {
                    reg: r,
                    missing: true,
                };
                self.wrong.push((Some(wait), lost));
            }
        }
        let changed = moves.iter().chain(updates).copied();
        let changed: Vec<Reg> = changed.filter(|r| self.is_owned(*r)).collect();
        for c in changed {
            if uses.iter().filter(|r| **r == c).count() > 1 {
                self.wrong.push((Some(at), Reason::MovedAndRead(c)));
            }
            for &r in uses {
                if self.hold(r) == Hold::Borrowed(Some(c)) {
                    let gone = Reason::Borrowed { owner: c, by: r };
                    self.wrong.push((Some(at), gone));
                }
            }
        }
    }

    fn write_all(&mut self, at: (BlockId, u32), writes: &[Reg], updates: &[Reg]) {
        for (k, &r) in writes.iter().enumerate() {
            let is_updated = !self.is_owned(r) && updates.contains(&r);
            if is_updated || writes[..k].contains(&r) {
                self.wrong.push((Some(at), Reason::Twice(r)));
            }
            if self.is_owned(r) && self.is_full(r) {
                self.wrong.push((Some(at), Reason::Full(r)));
                self.let_go(r);
            }
        }
        // The owners first: one instruction may write both.
        let (owners, others): (Vec<_>, Vec<_>) = writes.iter().partition(|r| self.is_owned(**r));
        for r in owners.into_iter().chain(others) {
            self.fill(r);
            if let Hold::Borrowed(Some(owner)) = self.hold(r)
                && !self.is_full(owner)
            {
                let by = r;
                self.wrong.push((Some(at), Reason::NoOwner { owner, by }));
            }
        }
    }

    fn compare_owned(&mut self, at: (BlockId, u32), site: usize) {
        let map = self.f.owned().to_vec(site);
        for reg in self.owned() {
            let missing = self.is_full(reg);
            if missing != map.contains(&reg) {
                let reason = Reason::OwnedMap { reg, missing };
                self.wrong.push((Some(at), reason));
            }
        }
    }

    /// The first handler from this one outwards that takes a failure.
    fn taker(&self, mut handler: Option<HandlerId>, class: FailureClass) -> Option<HandlerId> {
        while let Some(h) = handler {
            let info = self.f.handlers()[h.index()];
            if info.kind.takes(class) {
                break;
            }
            handler = info.outer;
        }
        handler
    }

    /// Unwinds to a handler, or to the caller.
    fn fail(
        &mut self,
        at: (BlockId, u32),
        handler: Option<HandlerId>,
        writes: &[Reg],
    ) -> Option<BlockId> {
        for r in writes {
            if !self.is_owned(*r) {
                self.regs[r.index()] = Content::Empty;
            }
        }
        let Some(h) = handler else {
            self.owned().into_iter().for_each(|r| self.let_go(r));
            return None;
        };
        let info = self.f.handlers()[h.index()];
        let kept = self.f.kept().to_vec(h.index());
        for r in self.owned() {
            if !kept.contains(&r) {
                self.let_go(r);
            } else if !self.is_full(r) {
                let reason = Reason::EmptyInHandler { handler: h, reg: r };
                self.wrong.push((Some(at), reason));
                // It goes on as the function says that it is.
                self.fill(r);
            }
        }
        self.fill(info.failure);
        self.caught = Some(h);
        Some(info.entry)
    }
}
