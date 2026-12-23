//! A seam in the loop: [`Watch`] is told what it does.
//!
//! The comparison of two back ends step by step hangs its checks here, and so
//! do the tests. The loop is generic over it, and with [`Unwatched`] nothing
//! of it is left in the code.
//!
//! ## Alternatives rejected
//!
//! - **A trait object that is asked for at each instruction**: one load and
//!   one branch for each, also where nobody watches.
//! - **Events in a buffer**: a check wants to look at the frame as it is when
//!   something happens, and not at a copy of all of it.

use ryo_ir::lir::id::{FuncId, SiteId};
use ryo_rt::abi::Failure;
use ryo_rt::layout::Word;

use super::failure::Trace;

/// An instruction that is executed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Spot {
    /// Its function.
    pub func: FuncId,
    /// Where it is in the function's code: what
    /// [`Function::instr`](ryo_ir::lir::func::Function::instr) takes.
    pub at: u32,
    /// Its site, if it is one.
    pub site: Option<SiteId>,
}

/// Is told what the loop does. A chain owns one from its start to its end.
///
/// `frame` is the whole frame as [`FrameLayout`] lays it out. The words of a
/// register mean something while it is full, by the maps of the function; the
/// others are whatever they are.
///
/// [`FrameLayout`]: ryo_ir::lir::frame::FrameLayout
pub trait Watch {
    /// Whether anything is told. The loop asks when it is compiled.
    const WATCHES: bool = true;

    /// A frame has been made for a call of `func`, and has its arguments.
    fn frame_made(&mut self, func: FuncId, frame: &[Word]) {
        let _ = (func, frame);
    }

    /// The frame goes: its function has returned, or has failed, or is given
    /// up, and what its registers held is released.
    fn frame_gone(&mut self, func: FuncId, frame: &[Word]) {
        let _ = (func, frame);
    }

    /// The instruction is about to be executed.
    fn before(&mut self, spot: Spot, frame: &[Word]) {
        let _ = (spot, frame);
    }

    /// The instruction is done, with its results written: a call when it has
    /// returned, one that waited when it has ended. One that fails is not
    /// done, and neither is `return`, whose frame goes.
    fn after(&mut self, spot: Spot, frame: &[Word]) {
        let _ = (spot, frame);
    }

    /// The instruction has failed, and nothing is released yet: so each call
    /// too that the failure gives up on its way.
    fn failed(&mut self, spot: Spot, failure: &Failure<'_>, trace: &Trace) {
        let _ = (spot, failure, trace);
    }
}

/// Watches nothing, and costs nothing.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Unwatched;

impl Watch for Unwatched {
    const WATCHES: bool = false;
}
