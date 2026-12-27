//! The registers of a function, and which of them have a count to give back.
//!
//! # What a value is
//!
//! [`value`](super::value) gives back a register. What it holds is one of three
//! things, and [`Cx`] knows which:
//!
//! - **plain**: a scalar;
//! - **a temporary**: a count that nobody else has. It is the last thing on the
//!   stack of what is full, and whoever asked for the value gives it back;
//! - **borrowed**: a count that somebody else has, who keeps it at least until
//!   the node is done: a name, a constant, or what a name's value holds. A value
//!   never borrows from a temporary, so nobody has to look for one behind it.
//!
//! # The stack of what is full
//!
//! Every owned register that is full is on it, a name's as well as a
//! temporary's, in the order in which they were filled. So what is to be
//! released on a way out is what is above a [`Mark`], and it is known without a
//! look at the source. The stack is a chain in an arena: an entry that was taken
//! off stays there, for the blocks of the ways out that were made for it
//! ([`crate::lower::flow`]).
//!
//! Three more things end with what is around them, and are entries as well
//! ([`Held`]): the open mark of a `catch`, a variable whose value deferred code
//! wants when its scope ends, and what is deferred. Each of them began a
//! handler or stands around one. So an entry knows the handler that was there
//! before it, under which it ends and which is there again behind it.
//!
//! A node takes a mark, asks for its operands, writes its instruction with
//! [`Cx::take`] around each operand whose count the instruction keeps, and then
//! calls [`Cx::settle`], which releases the others. Nothing fails between the
//! instruction and that.
//!
//! # For `lower::fail`
//!
//! | To | Call |
//! |---|---|
//! | declare a register | [`Cx::plain`], [`Cx::owned`], [`Cx::fresh`], [`Cx::part_of`]: never [`FuncBuilder`]'s own, of which nothing here would know |
//! | say that an owned register was filled | [`Cx::keep`]: it is released when what is around it ends |
//! | have a count of a value | [`Cx::take`], and [`Cx::settle`] when the instruction has it |
//! | say that something else ends with what is around it | [`Cx::push`] |
//! | release all that was kept since | [`Cx::settle`], or [`Cx::release_down_to`], which leaves the stack as it is, for code that goes elsewhere |
//! | go on in a block that is entered with less | [`Cx::forget_down_to`], which writes nothing |
//!
//! ## Alternatives rejected
//!
//! - **Asking the builder what is full**: it finds out at the end, by a pass
//!   over the whole function.
//! - **A count for each operand, given back after the node**: right, and two
//!   instructions more for every name that is read.
//! - **A stack of its own for marks and stored variables**: they end between the
//!   releases of what stands around them, and each way out would have to merge
//!   the two.
//! - **A type in Rust for each of the three kinds**: a value would have to be
//!   moved into and out of it at each join, where the kind is decided by what
//!   the ways there have in common.
//!
//! [`FuncBuilder`]: crate::lir::builder::FuncBuilder

use super::facts::Facts;
use crate::image::{ConstValue, Constant, ImageErrorKind, PartError, Section};
use crate::lir::abi::FaultKind;
use crate::lir::func::Pos;
use crate::lir::id::{BlockId, ConstId, HandlerId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::Step;
use crate::lir::reg::{Hold, RegDecl, RegType, Use};
use crate::lir::rules::Env;
use crate::lir::ty::{Ret, TyRef};
use crate::lir::wire::List;
use crate::lower::flow::{Failed, Loop};
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::hir::{Body, ExprId, LocalId};
use ryo_sema::ty::Ty;
use std::rc::Rc;

/// What is known of a register.
#[derive(Debug, Clone, Copy)]
struct Known {
    ty: RegType,
    hold: Hold,
    /// The `var` whose register it is, or from whose value it borrows.
    var: Option<LocalId>,
    /// Whether a name stands for it: it holds its value until the name is gone.
    is_named: bool,
    /// Its entry on the stack, while it is full.
    slot: Option<u32>,
    /// Whether an instruction has taken its count.
    is_taken: bool,
}

/// What an entry of the stack is, which says what is done where it ends.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) enum Held {
    /// A count, which is released.
    Count(Reg),
    /// The mark of the `catch` that stands there, which is released as well.
    Mark(Reg, Span),
    /// A variable whose value deferred code has from here on.
    Kept(Kept),
    /// Deferred code. The block for a `return` is there from the beginning, and
    /// nothing else leads past it.
    Deferred,
}

/// A variable that has an item for the value that it ends with.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Kept {
    /// Its register.
    pub own: Reg,
    /// The list with the item.
    pub list: Reg,
    /// The place of the item.
    pub at: Reg,
    /// The statement that the store belongs to.
    pub span: Span,
}

/// An entry of the stack of what is full.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Slot {
    /// What it is.
    pub held: Held,
    /// The handler that was there before it.
    pub around: Option<HandlerId>,
    /// The entry below it.
    pub below: Option<u32>,
    /// How many are below it.
    depth: u32,
    /// For each kind of way out, the block that releases it and goes on with the
    /// entry below, and where that way ends. In the condition of a loop a way
    /// leads out of the loop around it, and in its body out of this one.
    pub exits: [Option<(BlockId, BlockId)>; 4],
}

impl Slot {
    /// The register that is full.
    pub(in crate::lower) fn reg(&self) -> Option<Reg> {
        match self.held {
            Held::Count(reg) | Held::Mark(reg, _) => Some(reg),
            Held::Kept(kept) => Some(kept.own),
            Held::Deferred => None,
        }
    }
}

/// A height of the stack of what is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark(pub(in crate::lower) Option<u32>);

/// What lowering knows of the function that it writes.
#[derive(Debug, Default)]
pub struct State {
    regs: Vec<Option<Known>>,
    pub(in crate::lower) slots: Vec<Slot>,
    pub(in crate::lower) top: Option<u32>,
    /// The loops around, the inner ones last.
    pub(in crate::lower) loops: Vec<Loop>,
    /// The way on from the last `&&` whose left side holds and whose right side
    /// does not.
    pub(in crate::lower) failed: Option<Failed>,
    /// The outermost block of the function, whose names stay until its end.
    pub(in crate::lower) whole: Option<ExprId>,
    /// The register for the value of a `return`.
    pub(in crate::lower) result: Option<Reg>,
    /// What the function gives back.
    pub(in crate::lower) returns: Option<TyRef>,
    /// The block in which the ways out of `return` end.
    pub(in crate::lower) end: Option<BlockId>,
    /// The value whose fields an invariant names.
    pub(in crate::lower) own: Option<Reg>,
    /// When each thing in the body happens.
    pub(in crate::lower) facts: Rc<Facts>,
    /// Whether a value or the end of a block is not there, for something that is
    /// not lowered yet.
    pub(in crate::lower) lacks: bool,
    /// Whether it runs a plan, and is finished when the plans are written.
    pub(in crate::lower) runs_plan: bool,
    /// The register that is never filled, which is read where a value should be
    /// and is not.
    pub(in crate::lower) empty: Option<Reg>,
    /// The first thing that a checked program does not have.
    defect: Option<&'static str>,
    /// The last position that was worked out.
    at: Option<(Span, Pos)>,
}

impl State {
    /// That of a function of this body, before any of it is written.
    pub fn of(body: &Body) -> State {
        State {
            facts: Rc::new(Facts::of(body)),
            ..State::default()
        }
    }

    /// Whether the function is dropped or refused already.
    pub(in crate::lower) fn is_refused(&self) -> bool {
        self.lacks || self.defect.is_some()
    }

    /// The first thing that was found which a checked program does not have.
    pub(in crate::lower) fn defect(&self, func: u32) -> Option<PartError> {
        self.defect.map(|what| PartError {
            section: Section::Functions,
            entry: func,
            kind: ImageErrorKind::Structure(what),
        })
    }
}

impl Cx<'_, '_, '_> {
    // ── Registers ──────────────────────────────────────────────────────────

    fn declare(&mut self, ty: RegType, hold: Hold, var: Option<LocalId>) -> Reg {
        let reg = self.func.reg(RegDecl { ty, hold });
        self.known_as(reg, ty, hold, var);
        reg
    }

    /// Says what a register is that somebody else has declared.
    fn known_as(&mut self, reg: Reg, ty: RegType, hold: Hold, var: Option<LocalId>) {
        let regs = &mut self.state.regs;
        if regs.len() <= reg.index() {
            regs.resize(reg.index() + 1, None);
        }
        regs[reg.index()] = Some(Known {
            ty,
            hold,
            var,
            is_named: false,
            slot: None,
            is_taken: false,
        });
    }

    /// Says that a register is a parameter, which the caller keeps. Its name
    /// stands for it to the end, so it never becomes the register of a `var`.
    pub fn known_as_param(&mut self, reg: Reg, ty: TyRef) {
        let hold = if self.is_counted(ty) {
            Hold::Borrowed(None)
        } else {
            Hold::Plain
        };
        self.known_as(reg, ty.into(), hold, None);
        self.hold(reg);
    }

    fn known(&self, reg: Reg) -> Option<&Known> {
        self.state.regs.get(reg.index())?.as_ref()
    }

    fn known_mut(&mut self, reg: Reg) -> Option<&mut Known> {
        self.state.regs.get_mut(reg.index())?.as_mut()
    }

    /// Whether a value of this type has a count.
    pub fn is_counted(&self, ty: impl Into<RegType>) -> bool {
        let types = self.whole.image.types();
        ty.into().is_counted(types).unwrap_or(false)
    }

    /// Declares a register for a scalar, a mark or a cursor.
    pub fn plain(&mut self, ty: impl Into<RegType>) -> Reg {
        self.declare(ty.into(), Hold::Plain, None)
    }

    /// Declares a register that holds a count.
    pub fn owned(&mut self, ty: impl Into<RegType>) -> Reg {
        self.declare(ty.into(), Hold::Owned, None)
    }

    /// Declares a register for a new value of any type: owned if it has a count,
    /// else plain.
    pub fn fresh(&mut self, ty: impl Into<RegType>) -> Reg {
        let ty = ty.into();
        if self.is_counted(ty) {
            self.owned(ty)
        } else {
            self.plain(ty)
        }
    }

    /// Declares a register for something that outlives the function: a constant
    /// or a top-level `let`.
    pub fn lasting(&mut self, ty: impl Into<RegType>) -> Reg {
        let ty = ty.into();
        if self.is_counted(ty) {
            self.declare(ty, Hold::Borrowed(None), None)
        } else {
            self.plain(ty)
        }
    }

    /// Declares a register for a part of what `whole` holds, or for the whole of
    /// it: borrowed from whoever has the count.
    pub fn part_of(&mut self, whole: Reg, ty: impl Into<RegType>) -> Reg {
        let ty = ty.into();
        if !self.is_counted(ty) {
            return self.plain(ty);
        }
        let (hold, var) = match self.known(whole) {
            Some(known) => (known.hold, known.var),
            None => (Hold::Plain, None),
        };
        let owner = match hold {
            Hold::Owned => Some(whole),
            Hold::Borrowed(owner) => owner,
            Hold::Plain => None,
        };
        self.declare(ty, Hold::Borrowed(owner), var)
    }

    /// The type of what a register holds.
    pub fn type_of_reg(&self, reg: Reg) -> TyRef {
        match self.known(reg).map(|known| known.ty) {
            Some(RegType::Value(ty)) => ty,
            // Nobody asks it of any other.
            _ => TyRef::of(TypeId::BOOL),
        }
    }

    fn has_count(&self, reg: Reg) -> bool {
        self.known(reg)
            .is_some_and(|known| known.hold != Hold::Plain)
    }

    /// Whether it is a count that nobody but the next reader has.
    pub fn is_temporary(&self, reg: Reg) -> bool {
        self.known(reg)
            .is_some_and(|known| known.slot.is_some() && !known.is_named)
    }

    /// Whether an instruction has its count. Nothing leaves before what follows
    /// such an instruction is settled.
    pub(in crate::lower) fn was_taken(&self, reg: Reg) -> bool {
        self.known(reg).is_some_and(|known| known.is_taken)
    }

    /// The `var` that a register is of, or borrows from.
    pub(in crate::lower) fn var_of(&self, reg: Reg) -> Option<LocalId> {
        self.known(reg)?.var
    }

    /// How an instruction is given a value that may take its count, and the
    /// register for what follows from it: a temporary is moved, and what comes
    /// of it owned; all else is read, and what comes of it borrowed.
    pub(in crate::lower) fn follow(&mut self, reg: Reg, ty: TyRef) -> (Use, Reg) {
        if self.is_temporary(reg) {
            let given = self.take(reg);
            (Use::take(given), self.owned(ty))
        } else {
            (Use::read(reg), self.part_of(reg, ty))
        }
    }

    // ── What is full ───────────────────────────────────────────────────────

    /// How much is full now.
    pub fn mark(&self) -> Mark {
        Mark(self.state.top)
    }

    fn depth(&self, slot: Option<u32>) -> u32 {
        slot.map_or(0, |slot| self.state.slots[slot as usize].depth + 1)
    }

    /// Whether a register is full and was filled after the mark.
    fn is_above(&self, reg: Reg, mark: Mark) -> bool {
        let slot = self.known(reg).and_then(|known| known.slot);
        slot.is_some_and(|slot| self.depth(Some(slot)) > self.depth(mark.0))
    }

    /// Notes that an owned register is full from here on. It does nothing for a
    /// plain one.
    pub fn keep(&mut self, reg: Reg) {
        if !matches!(self.known(reg), Some(known) if known.hold == Hold::Owned) {
            return;
        }
        self.push(Held::Count(reg), self.handler);
    }

    /// Puts an entry on the stack. `around` is the handler under which it ends.
    pub(in crate::lower) fn push(&mut self, held: Held, around: Option<HandlerId>) {
        let slot = self.state.slots.len() as u32;
        let below = self.state.top;
        let entry = Slot {
            held,
            around,
            below,
            depth: self.depth(below),
            exits: [None; 4],
        };
        self.state.slots.push(entry);
        self.state.top = Some(slot);
        if let Some(reg) = entry.reg()
            && let Some(known) = self.known_mut(reg)
        {
            (known.slot, known.is_taken) = (Some(slot), false);
        }
    }

    /// Keeps the value of a variable for deferred code, whatever ends its scope.
    /// If its register is owned, it is the last thing on the stack.
    pub(in crate::lower) fn push_kept(&mut self, kept: Kept, around: Option<HandlerId>) {
        let slot = self.known(kept.own).and_then(|known| known.slot);
        if let Some(slot) = slot {
            debug_assert_eq!(self.state.top, Some(slot), "{} is buried", kept.own);
            self.state.top = self.state.slots[slot as usize].below;
        }
        self.push(Held::Kept(kept), around);
    }

    /// Changes the handler of the code that comes next, and gives back the one
    /// before.
    pub(in crate::lower) fn guard(&mut self, handler: Option<HandlerId>) -> Option<HandlerId> {
        let before = std::mem::replace(&mut self.handler, handler);
        self.func.protect(handler);
        before
    }

    /// The same, as the value of a node.
    pub(in crate::lower) fn made(&mut self, reg: Reg) -> Value {
        self.keep(reg);
        Some(reg)
    }

    /// A register whose count the next instruction can keep: that of a temporary
    /// itself, and for any other a new one with a count of its own. A plain one
    /// is itself. When the instruction is written, [`Cx::settle`] is called.
    pub fn take(&mut self, reg: Reg) -> Reg {
        if !self.has_count(reg) {
            return reg;
        }
        if self.is_temporary(reg)
            && let Some(known) = self.known_mut(reg)
            && !known.is_taken
        {
            known.is_taken = true;
            return reg;
        }
        self.retained(reg)
    }

    /// A register with a count that outlives everything on the stack: that of
    /// the value itself, if it is on it, a name's too.
    pub(in crate::lower) fn given_away(&mut self, reg: Reg) -> Reg {
        match self.known_mut(reg) {
            Some(known) if known.slot.is_some() && !known.is_taken => {
                known.is_taken = true;
                reg
            }
            _ => self.retained(reg),
        }
    }

    /// A new count of a value, in a register of its own that is not kept yet.
    pub(in crate::lower) fn retained(&mut self, reg: Reg) -> Reg {
        let dst = self.owned(self.type_of_reg(reg));
        self.emit(Inst::Retain { dst, src: reg });
        dst
    }

    /// Releases what was filled since the mark, the last first, but for what an
    /// instruction has taken.
    pub fn settle(&mut self, mark: Mark) {
        while self.state.top != mark.0 {
            let Some(slot) = self.state.top else { break };
            let slot = self.state.slots[slot as usize];
            if !slot.reg().is_some_and(|reg| self.was_taken(reg)) {
                self.end_of(slot);
            }
            self.pop(slot);
        }
    }

    /// Takes the last entry off, and goes back to the handler before it.
    fn pop(&mut self, slot: Slot) {
        if let Some(reg) = slot.reg() {
            self.off(reg);
        }
        self.state.top = slot.below;
        if !matches!(slot.held, Held::Count(_)) {
            self.guard(slot.around);
        }
    }

    /// Writes what is done where an entry ends. What can fail there has the
    /// handler and the position of the entry, wherever this is written.
    pub(in crate::lower) fn end_of(&mut self, slot: Slot) {
        let (before, at) = (self.handler, self.state.at);
        match slot.held {
            Held::Count(value) => {
                self.emit(Inst::Release { value });
                return;
            }
            Held::Deferred => return,
            Held::Mark(mark, span) => {
                self.guard(slot.around);
                self.emit_at(span, Inst::ReleaseSavepoint { mark });
            }
            Held::Kept(kept) => {
                self.guard(slot.around);
                self.store_kept(kept);
            }
        }
        self.guard(before);
        if let Some((_, pos)) = at {
            self.state.at = at;
            self.func.at(pos);
        }
    }

    /// Puts the value of a variable into its item, which leaves its register
    /// empty if it is owned.
    pub(in crate::lower) fn store_kept(&mut self, kept: Kept) {
        let ty = self.type_of_reg(kept.own);
        let value = if self.is_counted(ty) && !ty.nullable {
            let dst = self.owned(ty.or_null());
            let src = Use::take(kept.own);
            self.emit(Inst::ToNullable { dst, src });
            dst
        } else {
            kept.own
        };
        let (at, proved) = (kept.at, false);
        let step = [Step::Index { at, proved }];
        let store = Inst::Store {
            root: kept.list,
            path: List::of(&step),
            value,
        };
        self.emit_at(kept.span, store);
    }

    fn off(&mut self, reg: Reg) {
        if let Some(known) = self.known_mut(reg) {
            (known.slot, known.is_taken, known.is_named) = (None, false, false);
        }
    }

    /// Releases what was filled since the mark, for code that goes elsewhere: the
    /// stack stays as it is, for the code that does not.
    pub fn release_down_to(&mut self, mark: Mark) {
        let mut top = self.state.top;
        while top != mark.0 {
            let Some(slot) = top else { break };
            let slot = self.state.slots[slot as usize];
            debug_assert!(!self.is_empty(slot), "{slot:?} is empty and on the stack");
            self.end_of(slot);
            top = slot.below;
        }
    }

    /// What was filled since the mark, the last first.
    pub(in crate::lower) fn regs_above(&self, mark: Mark) -> Vec<Reg> {
        let mut regs = Vec::new();
        let mut top = self.state.top;
        while top != mark.0 {
            let Some(slot) = top else { break };
            let slot = &self.state.slots[slot as usize];
            regs.extend(slot.reg());
            top = slot.below;
        }
        regs
    }

    /// Says how much is full in the code that comes next, and gives back how much
    /// was until now: for a block that is entered with less, written while more is
    /// full elsewhere.
    pub fn set_height(&mut self, mark: Mark) -> Mark {
        Mark(std::mem::replace(&mut self.state.top, mark.0))
    }

    /// Whether an instruction has taken what an entry holds.
    pub(in crate::lower) fn is_empty(&self, slot: Slot) -> bool {
        slot.reg().is_some_and(|reg| self.was_taken(reg))
    }

    /// Whether nothing is full above the mark but the value.
    pub(in crate::lower) fn is_balanced(&self, mark: Mark, value: Value) -> bool {
        let above = self.regs_above(mark);
        match above[..] {
            [] => true,
            [reg] => Some(reg) == value,
            _ => false,
        }
    }

    /// Goes on as if nothing were filled since the mark, and writes nothing: the
    /// code comes from where it was so.
    pub fn forget_down_to(&mut self, mark: Mark) {
        while self.state.top != mark.0 {
            let Some(slot) = self.state.top else { break };
            self.pop(self.state.slots[slot as usize]);
        }
    }

    // ── Values ─────────────────────────────────────────────────────────────

    /// The value of a node that is a part of something evaluated since the mark:
    /// if it borrows from a temporary, it gets a count of its own, and the
    /// temporaries are released.
    pub(in crate::lower) fn part(&mut self, mark: Mark, reg: Reg) -> Value {
        self.leave_with(mark, Some(reg))
    }

    /// Ends what was begun at the mark, but for its value: all that was filled
    /// since then is released, names and temporaries.
    pub(in crate::lower) fn leave_with(&mut self, mark: Mark, value: Value) -> Value {
        let Some(reg) = value else {
            self.settle(mark);
            return None;
        };
        let (hold, var) = match self.known(reg) {
            Some(known) => (known.hold, known.var),
            None => (Hold::Plain, None),
        };
        match hold {
            Hold::Plain => {
                self.settle(mark);
                Some(reg)
            }
            Hold::Owned if self.is_kept(reg) && self.is_above(reg, mark) => {
                // Deferred code has the value as well.
                let own = self.retained(reg);
                self.settle(mark);
                self.made(own)
            }
            Hold::Owned if self.is_above(reg, mark) => {
                // A name that ends here gives its count away.
                if let Some(known) = self.known_mut(reg) {
                    known.is_taken = true;
                }
                self.settle(mark);
                if let Some(known) = self.known_mut(reg) {
                    known.var = None;
                }
                self.made(reg)
            }
            Hold::Borrowed(Some(owner)) if self.is_above(owner, mark) => {
                let own = self.retained(reg);
                self.settle(mark);
                self.made(own)
            }
            Hold::Owned | Hold::Borrowed(_) => {
                debug_assert!(var.is_none() || self.known(reg).is_some());
                self.settle(mark);
                Some(reg)
            }
        }
    }

    /// Whether it is the register of a variable whose value deferred code gets.
    fn is_kept(&self, reg: Reg) -> bool {
        let slot = self.known(reg).and_then(|known| known.slot);
        let held = slot.map(|slot| self.state.slots[slot as usize].held);
        matches!(held, Some(Held::Kept(_)))
    }

    /// The same value where no change of a variable can reach it: what is read
    /// from a `var` is copied, or gets a count.
    pub(in crate::lower) fn secured(&mut self, reg: Reg) -> Reg {
        if self.var_of(reg).is_none() {
            return reg;
        }
        self.apart(reg)
    }

    /// The same value in a register that nobody else writes.
    pub(in crate::lower) fn apart(&mut self, reg: Reg) -> Reg {
        if self.has_count(reg) {
            let own = self.retained(reg);
            self.keep(own);
            own
        } else {
            let own = self.plain(self.type_of_reg(reg));
            self.emit(Inst::Copy { dst: own, src: reg });
            own
        }
    }

    /// Moves a value into a register that is empty: a count of its own, or a
    /// copy. What it leaves is for [`Cx::settle`].
    pub(in crate::lower) fn put(&mut self, dst: Reg, value: Reg) {
        if !self.has_count(value) {
            self.emit(Inst::Copy { dst, src: value });
        } else if self.is_temporary(value) {
            let src = self.take(value);
            self.emit(Inst::Move { dst, src });
        } else {
            self.emit(Inst::Retain { dst, src: value });
        }
    }

    /// Lets a name stand for a register until what is around it ends. A
    /// temporary stays full until then.
    pub(in crate::lower) fn name(&mut self, local: LocalId, reg: Reg) {
        if let Some(known) = self.known_mut(reg) {
            known.is_named = true;
        }
        self.locals.insert(local, reg);
    }

    /// Keeps a temporary until what is around it ends, though no name stands for
    /// it: names borrow from it.
    pub(in crate::lower) fn hold(&mut self, reg: Reg) {
        if let Some(known) = self.known_mut(reg) {
            known.is_named = true;
        }
    }

    /// Makes a register that of a `var`.
    pub(in crate::lower) fn vary(&mut self, reg: Reg, local: LocalId) {
        if let Some(known) = self.known_mut(reg) {
            known.var = Some(local);
        }
    }

    /// Whether a register can become that of a new name which is written later:
    /// a new value that no other name stands for.
    pub(in crate::lower) fn is_free(&self, reg: Reg) -> bool {
        self.known(reg).is_some_and(|known| {
            known.var.is_none()
                && !known.is_named
                && match known.hold {
                    Hold::Owned => known.slot.is_some(),
                    Hold::Plain => true,
                    Hold::Borrowed(_) => false,
                }
        })
    }

    // ── Code ───────────────────────────────────────────────────────────────

    /// Writes an instruction.
    pub fn emit(&mut self, inst: Inst<'_>) {
        self.func.push(inst);
    }

    /// Writes an instruction that can fail, for a node that begins there.
    pub fn emit_at(&mut self, span: Span, inst: Inst<'_>) {
        self.at(span);
        self.func.push(inst);
    }

    /// The sites that follow stand at the start of this span.
    pub fn at(&mut self, span: Span) {
        let pos = match self.state.at {
            Some((known, pos)) if known == span => pos,
            _ => {
                let pos = self.whole.position(span);
                self.state.at = Some((span, pos));
                pos
            }
        };
        self.func.at(pos);
    }

    /// Goes to a block.
    pub fn jump(&mut self, to: BlockId) {
        self.emit(Inst::Jump { to });
    }

    /// Goes to one of two blocks.
    pub fn branch(&mut self, cond: Reg, then: BlockId, otherwise: BlockId) {
        self.emit(Inst::Branch {
            cond,
            then,
            otherwise,
        });
    }

    /// Goes on in a new block, which nothing reaches.
    pub fn after_the_end(&mut self) {
        let next = self.func.block();
        self.func.start(next);
    }

    /// Fails with the fault `internal`, for what no program comes to, and goes on
    /// in a new block.
    pub fn never(&mut self, span: Span, message: &str) {
        self.fault(span, FaultKind::Internal, message);
    }

    /// Fails with a fault, and goes on in a new block.
    pub fn fault(&mut self, span: Span, kind: FaultKind, message: &str) {
        let text = self.whole.str_const(message);
        let message = self.lasting(TypeId::STR);
        self.emit(Inst::Const {
            dst: message,
            value: text,
        });
        self.emit_at(span, Inst::Fault { kind, message });
        self.after_the_end();
    }

    /// Reads a constant.
    pub fn constant(&mut self, value: ConstId, ty: impl Into<TyRef>) -> Reg {
        let dst = self.lasting(ty.into());
        self.emit(Inst::Const { dst, value });
        dst
    }

    /// An `int`.
    pub fn int(&mut self, n: i64) -> Reg {
        let value = self.constant_of(TypeId::INT, ConstValue::Int(n));
        self.constant(value, TypeId::INT)
    }

    /// The number of a constant.
    pub(in crate::lower) fn constant_of(
        &mut self,
        ty: impl Into<TyRef>,
        value: ConstValue,
    ) -> ConstId {
        self.whole.image.add_constant(Constant::new(ty, value))
    }

    /// `null` of this type.
    pub(in crate::lower) fn null(&mut self, ty: TyRef) -> Reg {
        let value = self.constant_of(ty.or_null(), ConstValue::Null);
        self.constant(value, ty.or_null())
    }

    /// Returns from the function.
    pub(in crate::lower) fn ret(&mut self, value: Value) {
        let values = List::from(value.as_slice());
        self.emit(Inst::Return { values });
    }

    // ── Types ──────────────────────────────────────────────────────────────

    /// How a type is held. A function that needs a type without end is dropped.
    pub fn ret_of(&mut self, ty: Ty) -> Ret {
        let ret = self.whole.type_of(ty);
        if self.whole.is_endless(ty) && !self.state.lacks {
            self.state.lacks = true;
            self.missing("a type without end", self.body.span);
        }
        ret
    }

    /// The type of a value; `None` for `void` and `never`.
    pub fn ty(&mut self, ty: Ty) -> Option<TyRef> {
        self.ret_of(ty).value()
    }

    // ── What is not there ──────────────────────────────────────────────────

    /// Notes that something is not lowered yet, without which the function
    /// cannot be finished.
    pub(in crate::lower) fn lacks(&mut self, what: &'static str, span: Span) -> Value {
        self.state.lacks = true;
        self.missing(what, span)
    }

    /// Notes that the program has something that a checked one does not have.
    pub(in crate::lower) fn defect(&mut self, what: &'static str) -> Value {
        self.state.defect.get_or_insert(what);
        None
    }
}
