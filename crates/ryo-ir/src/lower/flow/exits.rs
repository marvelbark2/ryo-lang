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
//! Not everything that ends there is a count ([`Held`]). An open mark is released
//! in a block of its own, a variable that deferred code names is stored in one,
//! and what is deferred has a block that was there before any way led to it: the
//! code of [`crate::lower::fail`] begins there, and goes on with the entry below.
//! So whatever there is to do, `n` ways out through `k` entries are `n + k`
//! blocks. What can fail on such a way has the handler that was there before its
//! entry, wherever the way comes from.
//!
//! A `return` puts its value into one register, which all of them share. It is
//! made with the first one, and is not on the stack: it is full only on the
//! chain. The end of a function that defers something is one more `return`.
//!
//! ## Alternatives rejected
//!
//! - **The releases written at each way out**: the square of the source.
//! - **A flag for "leaving"**, tested behind every statement: slower where
//!   nothing leaves, and the optimiser would have to find out what it says.
//! - **The deferred code at each way out**: as many copies as `return`s, and an
//!   entry of a loop would have to know which of them it stands on.

use crate::lir::id::BlockId;
use crate::lower::expr::Mark;
use crate::lower::expr::frame::{Held, Slot};
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_sema::hir::ExprId;

/// A loop, for the ways out of it.
#[derive(Debug, Clone, Copy)]
pub struct Loop {
    /// What is full where it goes on.
    pub(in crate::lower) base: Mark,
    /// Where `break` goes.
    pub(in crate::lower) done: BlockId,
    /// Where `continue` goes.
    pub(in crate::lower) next: BlockId,
}

/// The way of a `return`, those of a loop, and that of a test which has failed, as
/// places among the exits of an entry of the stack.
pub(in crate::lower) const RETURN: usize = 0;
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
    leave(&mut cx, mark, value);
    cx.after_the_end();
    None
}

/// Leaves the function with a value, which is all that is full above the mark.
/// The block that is written ends with it.
pub(in crate::lower) fn leave(cx: &mut Cx<'_, '_, '_>, mark: Mark, value: Value) {
    if let Some(ty) = cx.state.returns {
        let result = match cx.state.result {
            Some(result) => result,
            None => {
                let result = cx.fresh(ty);
                *cx.state.result.insert(result)
            }
        };
        // Where there is no value, nothing comes.
        if let Some(value) = value {
            cx.put(result, value);
        }
    }
    cx.settle(mark);
    let end = cx.end();
    go(cx, RETURN, Mark(None), end);
}

/// Leaves a function that defers something at its end, with the value of its body.
/// It is one more `return`, and the names of the outermost block are still there.
pub(in crate::lower) fn fall_out(cx: &mut Cx<'_, '_, '_>, value: Value) {
    let is_new = value.is_some_and(|value| cx.is_temporary(value));
    let top = cx.mark();
    let mark = match top.0 {
        // The value is the last thing that was filled.
        Some(slot) if is_new => Mark(cx.state.slots[slot as usize].below),
        _ => top,
    };
    leave(cx, mark, value);
}

impl Cx<'_, '_, '_> {
    /// The block in which all ways out of the function end.
    pub(in crate::lower) fn end(&mut self) -> BlockId {
        match self.state.end {
            Some(end) => end,
            None => *self.state.end.insert(self.func.block()),
        }
    }
}

/// `break`, or `continue` if `goes_on`.
pub(in crate::lower) fn out(cx: &mut Cx<'_, '_, '_>, goes_on: bool) -> Value {
    let Some(around) = cx.state.loops.last().copied() else {
        return cx.defect("a way out of no loop");
    };
    if goes_on {
        go(cx, CONTINUE, around.base, around.next);
    } else {
        go(cx, BREAK, around.base, around.done);
    }
    cx.after_the_end();
    None
}

/// Goes to `end`, by way of the blocks that end what is full above `base`. The
/// block that is written ends with it.
pub(in crate::lower) fn go(cx: &mut Cx<'_, '_, '_>, which: usize, base: Mark, end: BlockId) {
    let way = Way::of(cx, which, base, end);
    cx.jump(way.first());
    way.write(cx);
}

/// The blocks that end what is full above a height, on the way to a block where
/// that much is full.
#[derive(Debug)]
pub(in crate::lower) struct Way {
    /// Those that are not written yet, each with what it ends, and then where
    /// they lead.
    blocks: Vec<(BlockId, Slot)>,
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
            let slot = cx.state.slots[at as usize];
            debug_assert!(!cx.is_empty(slot), "{slot:?} is empty and on the stack");
            if let Some((block, of)) = slot.exits[which]
                && of == end
            {
                return Way { blocks, end: block };
            }
            debug_assert!(
                !matches!(slot.held, Held::Deferred),
                "a way past deferred code"
            );
            let block = cx.func.block();
            cx.state.slots[at as usize].exits[which] = Some((block, end));
            blocks.push((block, slot));
            top = slot.below;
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
        for (n, &(block, slot)) in self.blocks.iter().enumerate() {
            cx.func.start(block);
            cx.end_of(slot);
            cx.jump(self.blocks.get(n + 1).map_or(self.end, |&(next, _)| next));
        }
    }
}
