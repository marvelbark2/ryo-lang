//! A function as the analyses see it. It is read once: what each instruction
//! does with which registers, and what each edge changes. The rules that ask
//! for no flow are checked on the way.

use core::ops::Range;

use super::set::{Pending, Set};
use super::{At, Reason};
use crate::lir::abi::FailureClass;
use crate::lir::func::{Function, HandlerKind};
use crate::lir::id::{BlockId, HandlerId, Reg};
use crate::lir::inst::{Inst, Op, Role};
use crate::lir::reg::{Hold, RegType};
use crate::lir::rules::{Env, Scope};
use crate::lir::sets::{Record, RegSets};
use crate::lir::table::{Raises, Waits};

/// No register, no handler, no site.
pub(super) const NONE: u32 = u32::MAX;

/// The registers in the order in which the sets have them: those without an
/// owner, those that borrow, by their owner, and the owned ones. So the
/// borrowers of an owner are a range, which joins a set as a whole, and the
/// owned ones are in the order of their numbers, as in the maps. The place
/// of a register in this order is its *slot*.
pub(super) struct Slots {
    /// The slot of each register.
    of: Vec<u32>,
    /// The register of each slot.
    regs: Vec<Reg>,
    /// The first slot of those that borrow from an owner in this frame, and
    /// of the owned ones.
    borrowed: u32,
    pub(super) owned: u32,
    /// For each that borrows, from its first on, the slot of its owner.
    owners: Vec<u32>,
    /// For each owned one, where its borrowers begin. They end where those
    /// of the next begin.
    lent: Vec<u32>,
}

impl Slots {
    fn new(f: &Function) -> Slots {
        let regs = f.regs();
        let mut order = Vec::with_capacity(regs.len());
        let mut of = vec![0; regs.len()];
        // How many borrow from each register, then where they begin.
        let mut lent = vec![0u32; regs.len()];
        let mut owned = 0;
        for (i, r) in regs.iter().enumerate() {
            match r.hold {
                Hold::Plain | Hold::Borrowed(None) => order.push(Reg(i as u32)),
                Hold::Borrowed(Some(o)) => lent[o.index()] += 1,
                Hold::Owned => owned += 1,
            }
        }
        let borrowed = order.len();
        let mut at = borrowed as u32;
        for n in &mut lent {
            at += core::mem::replace(n, at);
        }
        let first_owned = at as usize;
        order.resize(first_owned, Reg(0));
        let mut owners = vec![0; first_owned - borrowed];
        let mut starts = Vec::with_capacity(owned + 1);
        // The owned ones first, which gives them their slots.
        for (i, r) in regs.iter().enumerate() {
            if r.hold == Hold::Owned {
                of[i] = order.len() as u32;
                order.push(Reg(i as u32));
                starts.push(lent[i]);
            }
        }
        starts.push(first_owned as u32);
        for (i, r) in regs.iter().enumerate() {
            if let Hold::Borrowed(Some(o)) = r.hold {
                let slot = &mut lent[o.index()];
                of[i] = *slot;
                order[*slot as usize] = Reg(i as u32);
                owners[*slot as usize - borrowed] = of[o.index()];
                *slot += 1;
            }
        }
        for (slot, r) in order[..borrowed].iter().enumerate() {
            of[r.index()] = slot as u32;
        }
        Slots {
            of,
            regs: order,
            borrowed: borrowed as u32,
            owned: first_owned as u32,
            owners,
            lent: starts,
        }
    }

    #[inline]
    pub(super) fn slot(&self, r: Reg) -> u32 {
        self.of[r.index()]
    }

    #[inline]
    pub(super) fn reg(&self, slot: u32) -> Reg {
        self.regs[slot as usize]
    }

    pub(super) fn len(&self) -> usize {
        self.regs.len()
    }

    #[inline]
    pub(super) fn is_owned(&self, slot: u32) -> bool {
        slot >= self.owned
    }

    /// The owner of one that borrows from this frame.
    #[inline]
    pub(super) fn owner(&self, slot: u32) -> Option<u32> {
        let i = slot.checked_sub(self.borrowed)?;
        self.owners.get(i as usize).copied()
    }

    /// The slots of those that borrow from an owned one.
    #[inline]
    pub(super) fn borrowers(&self, owner: u32) -> Range<u32> {
        let i = (owner - self.owned) as usize;
        self.lent[i]..self.lent[i + 1]
    }

    /// Changes `set` as a record of a map says.
    pub(super) fn go(&self, set: &mut Set, record: Record<'_>) {
        match record {
            Record::Changed(named) => named.iter().for_each(|r| set.toggle(self.slot(*r))),
            Record::Full(named) => {
                *set = Set::new(self.len());
                named.iter().for_each(|r| set.insert(self.slot(*r)));
            }
        }
    }
}

/// What an instruction does with a register: the [`Role`], and a `Take` is a
/// move or a read by the hold of the register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum Act {
    Read,
    /// Of an owned one.
    Move,
    Update,
    Write,
    WriteOnFirst,
}

/// An [`Act`] and the slot of its register in one word.
#[derive(Clone, Copy)]
pub(super) struct Event(u32);

impl Event {
    /// A register has fewer bits than this.
    const BITS: u32 = 29;

    fn new(act: Act, slot: u32) -> Event {
        Event((act as u32) << Event::BITS | slot)
    }

    #[inline]
    pub(super) fn slot(self) -> u32 {
        self.0 & ((1 << Event::BITS) - 1)
    }

    #[inline]
    pub(super) fn act(self) -> Act {
        match self.0 >> Event::BITS {
            0 => Act::Read,
            1 => Act::Move,
            2 => Act::Update,
            3 => Act::Write,
            _ => Act::WriteOnFirst,
        }
    }
}

/// An instruction. Its events are its uses and then its writes, and begin
/// where those of the instruction before end.
#[derive(Clone, Copy)]
pub(super) struct Ins {
    /// Where its writes begin, and where they end.
    writes: u32,
    end: u32,
    /// Its number as a site.
    pub(super) site: u32,
    /// Whether it moves or updates an owned register.
    pub(super) changes: bool,
    pub(super) returns: bool,
}

/// An instruction with its events.
#[derive(Clone, Copy)]
pub(super) struct Step<'c> {
    pub(super) ins: &'c Ins,
    pub(super) uses: &'c [Event],
    pub(super) writes: &'c [Event],
}

/// A way from a block to another.
///
/// The registers that may be empty where it arrives are those that may be
/// where the block begins, without `kill`, and `empty` besides; the same
/// holds of those whose content may be gone, with `gone`.
pub(super) struct Edge {
    pub(super) to: u32,
    /// The handler that a failure finds there.
    pub(super) handler: Option<HandlerId>,
    /// Whether a `signal_check` stands before what takes it.
    pub(super) checked: bool,
    /// What the block writes before it is taken, and a failure the register
    /// of its handler. For a handler that several sites of the block fail
    /// into, what is written before the first of them.
    pub(super) kill: Set,
    pub(super) empty: Set,
    pub(super) gone: Set,
}

/// Where the instructions, their events and the edges of a block begin.
#[derive(Clone, Copy)]
struct Start {
    ins: u32,
    event: u32,
    edge: u32,
}

pub(super) struct HandlerInfo {
    /// The slot of the register that it finds the failure in.
    pub(super) failure: u32,
    /// What it keeps.
    pub(super) kept: Set,
    /// What is gone where it begins, whatever fails into it: all that
    /// borrows from a register that it does not keep.
    pub(super) gone: Set,
    /// For each class of failure, who takes one that comes here: this
    /// handler, one around it, or the caller.
    takers: [Option<HandlerId>; 3],
}

const CLASSES: [FailureClass; 3] = [
    FailureClass::Error,
    FailureClass::Fault,
    FailureClass::Signal,
];

/// The handlers that a site can fail into, each once.
pub(super) type Targets = [Option<HandlerId>; 3];

pub(super) struct Code {
    pub(super) slots: Slots,
    events: Vec<Event>,
    ins: Vec<Ins>,
    /// One more than there are blocks.
    blocks: Vec<Start>,
    pub(super) edges: Vec<Edge>,
    pub(super) handlers: Vec<HandlerInfo>,
    /// The handler that begins at each block.
    pub(super) entry_of: Vec<Option<HandlerId>>,
    /// By site.
    pub(super) targets: Vec<Targets>,
}

type Result<T> = core::result::Result<T, (At, Reason)>;

impl Code {
    /// Reads a function and checks what stands first in the order of the
    /// checks (the notes of [`super`]): the declarations, the handlers, and
    /// each instruction by itself.
    pub(super) fn read<E: Env + ?Sized>(env: &E, f: &Function) -> Result<Code> {
        let scope = Scope {
            env,
            regs: f.regs(),
            sig: f.signature(),
        };
        for r in (0..f.regs().len() as u32).map(Reg) {
            let declared = scope.check_decl(r);
            declared.map_err(|b| (None, Reason::Register(r, b)))?;
        }
        scope.check_params().map_err(|b| {
            use crate::lir::rules::Broken as B;
            let reason = match b {
                B::Pass(r) => Reason::Param(r),
                // `Function::check` has compared the rest.
                b => Reason::Register(Reg(0), b),
            };
            (None, reason)
        })?;
        let slots = Slots::new(f);
        // A register takes a byte in the code at least, and an instruction
        // three or four with its operands.
        let mut code = Code {
            events: Vec::with_capacity(f.code_len()),
            ins: Vec::with_capacity(f.code_len() / 2),
            blocks: Vec::with_capacity(f.blocks() as usize + 1),
            edges: Vec::with_capacity(3 * f.blocks() as usize),
            handlers: Vec::with_capacity(f.handlers().len()),
            entry_of: vec![None; f.blocks() as usize],
            targets: Vec::with_capacity(f.sites().len()),
            slots,
        };
        code.read_handlers(f)?;
        code.read_blocks(&scope, f)?;
        Ok(code)
    }

    fn read_handlers(&mut self, f: &Function) -> Result<()> {
        let n = self.slots.len();
        let mut kept = Set::new(n);
        let mut gone = Set::new(n);
        let all = self.slots.borrowed..self.slots.owned;
        gone.fill(all.clone(), true);
        let mut maps = Maps::new(f.kept());
        for (i, h) in f.handlers().iter().enumerate() {
            let id = HandlerId(i as u32);
            let refuse = |reason| Err((None, reason));
            let is_owned = f
                .reg(h.failure)
                .is_some_and(|r| r.ty == RegType::Failure && r.hold == Hold::Owned);
            if !is_owned {
                return refuse(Reason::FailureRegister(id));
            }
            let entry = &mut self.entry_of[h.entry.index()];
            if h.entry == BlockId(0) || entry.replace(id).is_some() {
                return refuse(Reason::SharedEntry(id));
            }

            // What is gone follows the registers that are kept, as they
            // change from one handler to the next.
            if let Some(record) = maps.next() {
                let before = kept.clone();
                self.slots.go(&mut kept, record);
                if !all.is_empty() {
                    before.difference(&kept, |owner, is_kept| {
                        gone.fill(self.slots.borrowers(owner), !is_kept);
                    });
                }
            }
            let failure = self.slots.slot(h.failure);
            if kept.has(failure) {
                return refuse(Reason::FailureKept(id));
            }
            let around = h.outer.map(|o| self.handlers[o.index()].takers);
            let around = around.unwrap_or_default();
            self.handlers.push(HandlerInfo {
                failure,
                kept: kept.clone(),
                gone: gone.clone(),
                takers: core::array::from_fn(|c| {
                    if h.kind.takes(CLASSES[c]) {
                        Some(id)
                    } else {
                        around[c]
                    }
                }),
            });
        }
        Ok(())
    }

    /// The handlers that a site in `handler` can fail into, the inner ones
    /// first.
    fn targets_of(&self, handler: Option<HandlerId>, raises: Raises) -> Targets {
        let Some(h) = handler else {
            return [None; 3];
        };
        let takers = self.handlers[h.index()].takers;
        let raised = [raises.error, raises.fault, raises.signal];
        let mut targets = [None; 3];
        for (class, raised) in raised.into_iter().enumerate() {
            let taker = takers[class].filter(|_| raised);
            if taker.is_some() && !targets.contains(&taker) {
                targets[class] = taker;
            }
        }
        targets
    }

    fn read_blocks<E: Env + ?Sized>(&mut self, scope: &Scope<'_, E>, f: &Function) -> Result<()> {
        // For each handler, the last edge into it, which is one of this
        // block if it is not older than the block, and what was gone where
        // the last site failed into it.
        let mut edge_into: Vec<Option<(usize, Set)>> = vec![None; f.handlers().len()];
        let nothing = Set::new(self.slots.len());
        let mut successors = Vec::new();
        for b in (0..f.blocks()).map(BlockId) {
            let first_edge = self.edges.len();
            self.blocks.push(self.end());
            let (mut kill, mut written) = (nothing.clone(), Pending::default());
            let mut gone = nothing.clone();
            let mut checked = false;
            for (i, instr) in f.code(b).enumerate() {
                let inst = instr.inst;
                successors.clear();
                self.alone(scope, f, b, i, &inst, &mut successors)
                    .map_err(|r| (Some((b, i as u32)), r))?;
                let first = self.events.len();
                let ins = self.push(&inst, instr.site.map_or(NONE, |s| s.0));
                let (uses, writes) = self.events[first..].split_at(ins.writes as usize - first);
                if ins.changes {
                    let moved = uses.iter().filter(|e| e.act() == Act::Move);
                    moved.for_each(|e| gone.fill(self.slots.borrowers(e.slot()), true));
                }
                if let Some(s) = instr.site.and_then(|s| f.site(s)) {
                    let info = inst.info();
                    checked |= info.op == Op::SignalCheck;
                    let targets = self.targets_of(s.handler, info.raises);
                    self.targets.push(targets);
                    if targets != [None; 3] {
                        written.settle(&mut kill);
                    }
                    for h in targets.into_iter().flatten() {
                        let known = &mut edge_into[h.index()];
                        let edge = match known {
                            Some((edge, last)) if *edge >= first_edge => {
                                let edge = &mut self.edges[*edge];
                                let was = edge.gone.clone();
                                edge.gone.add_since(&gone, Some((&was, last)));
                                *last = gone.clone();
                                edge
                            }
                            _ => {
                                *known = Some((self.edges.len(), gone.clone()));
                                let mut kill = kill.clone();
                                kill.insert(self.handlers[h.index()].failure);
                                self.edges.push(Edge {
                                    to: f.handlers()[h.index()].entry.0,
                                    handler: Some(h),
                                    checked,
                                    kill,
                                    empty: nothing.clone(),
                                    gone: gone.clone(),
                                });
                                let last = self.edges.len() - 1;
                                &mut self.edges[last]
                            }
                        };
                        let writes = writes.iter().map(|e| e.slot());
                        let writes = writes.filter(|x| !self.slots.is_owned(*x));
                        writes.for_each(|x| edge.empty.insert(x));
                    }
                }
                if ins.changes {
                    let updated = uses.iter().filter(|e| e.act() == Act::Update);
                    let updated = updated.filter(|e| self.slots.is_owned(e.slot()));
                    updated.for_each(|e| gone.fill(self.slots.borrowers(e.slot()), true));
                }
                for e in writes.iter().filter(|e| e.act() == Act::Write) {
                    written.insert(&mut kill, e.slot());
                    gone.remove(e.slot());
                }

                // The ways that the last instruction takes.
                if successors.is_empty() {
                    continue;
                }
                written.settle(&mut kill);
                let (mut first_kill, mut first_gone) = (kill.clone(), gone.clone());
                for e in writes.iter().filter(|e| e.act() == Act::WriteOnFirst) {
                    first_kill.insert(e.slot());
                    first_gone.remove(e.slot());
                }
                let mut ways = (&first_kill, &first_gone);
                for to in &successors {
                    let (kill, gone) = core::mem::replace(&mut ways, (&kill, &gone));
                    self.edges.push(Edge {
                        to: to.0,
                        handler: None,
                        checked,
                        kill: kill.clone(),
                        empty: nothing.clone(),
                        gone: gone.clone(),
                    });
                }
            }
        }
        self.blocks.push(self.end());
        Ok(())
    }

    /// The end of what was read, where the next block begins.
    fn end(&self) -> Start {
        Start {
            ins: self.ins.len() as u32,
            event: self.events.len() as u32,
            edge: self.edges.len() as u32,
        }
    }

    /// What is asked of an instruction whatever comes before it. The blocks
    /// that it goes to are noted.
    fn alone<E: Env + ?Sized>(
        &self,
        scope: &Scope<'_, E>,
        f: &Function,
        b: BlockId,
        i: usize,
        inst: &Inst<'_>,
        successors: &mut Vec<BlockId>,
    ) -> core::result::Result<(), Reason> {
        scope.check(inst).map_err(Reason::Rule)?;
        let info = inst.info();
        if info.waits == Waits::Always && !f.signature().suspending {
            return Err(Reason::WaitInDirect);
        }
        if let Inst::Rollback { failure, .. } = *inst {
            let handler = self.entry_of[b.index()].map(|h| f.handlers()[h.index()]);
            let in_place = i == 0
                && handler.is_some_and(|h| {
                    matches!(h.kind, HandlerKind::Catch { .. }) && h.failure == failure
                });
            if !in_place {
                return Err(Reason::Rollback);
            }
        }
        if info.ends {
            inst.for_each_successor(|to| successors.push(to));
        }
        for &to in &*successors {
            if to == BlockId(0) {
                return Err(Reason::ToStart);
            }
            if self.entry_of[to.index()].is_some() {
                return Err(Reason::IntoHandler(to));
            }
        }
        Ok(())
    }

    /// Notes the events of an instruction.
    fn push(&mut self, inst: &Inst<'_>, site: u32) -> Ins {
        let mut writes = None;
        let mut changes = false;
        inst.for_each_reg(|r, role, _| {
            let slot = self.slots.slot(r);
            let owned = self.slots.is_owned(slot);
            let act = match role {
                Role::Read => Act::Read,
                Role::Take if !owned => Act::Read,
                Role::Take | Role::Move => Act::Move,
                Role::Update => Act::Update,
                Role::Write => Act::Write,
                Role::WriteOnFirst => Act::WriteOnFirst,
            };
            if matches!(act, Act::Write | Act::WriteOnFirst) {
                writes.get_or_insert(self.events.len() as u32);
            } else {
                changes |= owned && act != Act::Read;
            }
            self.events.push(Event::new(act, slot));
        });
        let end = self.events.len() as u32;
        let ins = Ins {
            writes: writes.unwrap_or(end),
            end,
            site,
            changes,
            returns: inst.op() == Op::Return,
        };
        self.ins.push(ins);
        ins
    }

    pub(super) fn instructions(&self) -> usize {
        self.ins.len()
    }

    pub(super) fn blocks(&self) -> usize {
        self.blocks.len() - 1
    }

    /// The instructions of a block.
    #[inline]
    pub(super) fn steps(
        &self,
        b: u32,
    ) -> impl DoubleEndedIterator<Item = Step<'_>> + ExactSizeIterator {
        let (this, next) = (self.blocks[b as usize], self.blocks[b as usize + 1]);
        let ins = &self.ins[this.ins as usize..next.ins as usize];
        let first = this.event as usize;
        (0..ins.len()).map(move |i| {
            let from = if i == 0 {
                first
            } else {
                ins[i - 1].end as usize
            };
            let events = &self.events[from..ins[i].end as usize];
            let (uses, writes) = events.split_at(ins[i].writes as usize - from);
            Step {
                ins: &ins[i],
                uses,
                writes,
            }
        })
    }

    /// The ways from a block, those of its failures first.
    #[inline]
    pub(super) fn ways(&self, b: u32) -> &[Edge] {
        let (this, next) = (self.blocks[b as usize], self.blocks[b as usize + 1]);
        &self.edges[this.edge as usize..next.edge as usize]
    }
}

/// The records of a map, in order. `Function::check` has read them, so none
/// of them is malformed.
pub(super) struct Maps<'f>(crate::lir::sets::Records<'f>);

impl<'f> Maps<'f> {
    pub(super) fn new(sets: &'f RegSets) -> Maps<'f> {
        Maps(sets.walk())
    }

    pub(super) fn next(&mut self) -> Option<Record<'_>> {
        self.0.next().ok().flatten()
    }
}
