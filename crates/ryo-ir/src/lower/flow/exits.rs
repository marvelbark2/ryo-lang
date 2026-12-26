//! The ways out: `return`, `break` and `continue`.
//!
//! Each may stand anywhere, inside an operand too, so what is full there is what
//! the names around it hold, and what the operands before it left. All of it is
//! released, the last first.
//!
//! The code for that is a chain of blocks. Each releases one register and goes to
//! the block for the one below it; the last block of `return` leaves the
//! function, that of `break` is the end of the loop, that of `continue` its next
//! step. A block belongs to an entry of the stack of what is full, and is made
//! when the first way out comes to it. So a function with a thousand `return`s in
//! the scope of a thousand names has a thousand such blocks, not a million.
//!
//! What is deferred runs before anything is released, at each `return` for
//! itself ([`leave`](crate::lower::fail::leave)): which entries there are
//! depends on where it stands.
//!
//! A `return` puts its value into one register, which all of them share. It is
//! made with the first one, and is not on the stack: it is full only on the
//! chain.
//!
//! ## Alternatives rejected
//!
//! - **The releases written at each way out**: the square of the source.
//! - **A flag for "leaving"**, tested behind every statement: slower where
//!   nothing leaves, and the optimiser would have to find out what it says.

use crate::lir::id::{BlockId, Reg};
use crate::lir::inst::Inst;
use crate::lower::expr::Mark;
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value, fail};
use ryo_sema::hir::ExprId;

/// A loop, for the ways out of it.
#[derive(Debug, Clone, Copy)]
pub struct Loop {
    /// What is full where it goes on.
    pub(in crate::lower) base: Mark,
    /// How many scopes are around it.
    pub(in crate::lower) scopes: usize,
    /// Where `break` goes.
    pub(in crate::lower) done: BlockId,
    /// Where `continue` goes.
    pub(in crate::lower) next: BlockId,
}

/// The way of a `return`, those of a loop, and that of a test which has failed, as
/// places among the exits of an entry of the stack.
const RETURN: usize = 0;
const BREAK: usize = 1;
const CONTINUE: usize = 2;
const FAILED: usize = 3;

/// `return`.
pub(in crate::lower) async fn back(f: Fx<'_, '_, '_, '_, '_>, value: Option<ExprId>) -> Value {
    let mark = f.cx().mark();
    let value = match value {
        Some(value) => f.value(value).await,
        None => None,
    };
    let mut cx = f.cx();
    let cx = &mut **cx;
    let result = match (cx.state.returns, value) {
        (Some(ty), Some(value)) => {
            let result = match cx.state.result {
                Some(result) => result,
                None => {
                    let result = cx.fresh(ty);
                    *cx.state.result.insert(result)
                }
            };
            cx.put(result, value);
            Some(result)
        }
        // Nothing came of it, or nobody takes it.
        (_, None) | (None, Some(_)) => None,
    };
    cx.settle(mark);
    fail::leave(cx, result);
    let end = match cx.state.end {
        Some(end) => end,
        None => *cx.state.end.insert(cx.func.block()),
    };
    way(cx, RETURN, Mark(None), end);
    None
}

/// `break`, or `continue` if `goes_on`.
pub(in crate::lower) fn out(cx: &mut Cx<'_, '_, '_>, goes_on: bool) -> Value {
    let Some(around) = cx.state.loops.last().copied() else {
        return cx.defect("a way out of no loop");
    };
    for scope in (around.scopes..cx.state.scopes.len()).rev() {
        let locals = cx.state.scopes[scope].clone();
        fail::end_scope(cx, &locals);
    }
    if goes_on {
        way(cx, CONTINUE, around.base, around.next);
    } else {
        way(cx, BREAK, around.base, around.done);
    }
    None
}

/// Goes to `end`, by way of the blocks that release what is full above `base`.
/// The code goes on in a new block.
fn way(cx: &mut Cx<'_, '_, '_>, which: usize, base: Mark, end: BlockId) {
    let way = Way::of(cx, which, base, end);
    cx.jump(way.first());
    way.write(cx);
    cx.after_the_end();
}

/// The blocks that release what is full above a height, on the way to a block
/// where that much is full.
#[derive(Debug)]
pub(in crate::lower) struct Way {
    /// Those that are not written yet, each with what it releases, and then
    /// where they lead.
    blocks: Vec<(BlockId, Reg)>,
    end: BlockId,
}

impl Way {
    /// That of a test in a pattern that has failed.
    pub(in crate::lower) fn failed(cx: &mut Cx<'_, '_, '_>, base: Mark, end: BlockId) -> Way {
        Way::of(cx, FAILED, base, end)
    }

    fn of(cx: &mut Cx<'_, '_, '_>, which: usize, base: Mark, end: BlockId) -> Way {
        // From the top down to the first that has its block already.
        let mut blocks = Vec::new();
        let mut top = cx.state.top;
        while top != base.0 {
            let Some(at) = top else { break };
            let slot = &cx.state.slots[at as usize];
            let (reg, below) = (slot.reg, slot.below);
            debug_assert!(!cx.was_taken(reg), "{reg} is empty and on the stack");
            if let Some((block, of)) = slot.exits[which]
                && of == end
            {
                return Way { blocks, end: block };
            }
            let block = cx.func.block();
            cx.state.slots[at as usize].exits[which] = Some((block, end));
            blocks.push((block, reg));
            top = below;
        }
        Way { blocks, end }
    }

    /// Where it begins.
    pub(in crate::lower) fn first(&self) -> BlockId {
        self.blocks.first().map_or(self.end, |&(block, _)| block)
    }

    /// Writes the blocks that are not there yet. The caller has ended the block
    /// before, and starts another.
    pub(in crate::lower) fn write(&self, cx: &mut Cx<'_, '_, '_>) {
        for (n, &(block, value)) in self.blocks.iter().enumerate() {
            cx.func.start(block);
            cx.emit(Inst::Release { value });
            cx.jump(self.blocks.get(n + 1).map_or(self.end, |&(next, _)| next));
        }
    }
}
