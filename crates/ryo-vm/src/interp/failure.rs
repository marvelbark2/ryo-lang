//! What a failure register holds: a failure and where it came from.
//!
//! ## Alternatives rejected
//!
//! - **The trace inside the error value**: an error is a value of the
//!   program, compared and copied like any other; two errors with the same
//!   fields are equal wherever they were thrown.
//! - **Positions as text**: a trace is made for each failure and read for
//!   few. The numbers are turned into names by whoever prints them.

use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::func::Pos;
use ryo_ir::lir::id::FuncId;
use ryo_rt::abi::Failure;

/// A place in a program: a function, and a position in its file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct At {
    /// The function. Its name and its kind are in the image.
    pub func: FuncId,
    /// The position. It can name an inlined call of the function.
    pub pos: Pos,
}

/// Where a failure began, and what it has passed since.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Trace {
    /// Where it began. If that is an instruction without a site, or in a
    /// function that lowering added, it is the first call on the way that is
    /// neither; there may be none.
    pub began: Option<At>,
    /// The calls that were given up on its way since, from the innermost
    /// outwards, but for those in functions that lowering added.
    pub calls: Vec<At>,
}

/// A failure and its trace. A failure register is the address of one, or 0.
#[derive(Debug)]
pub struct Failed<'r> {
    /// What it is.
    pub failure: Failure<'r>,
    /// Where it has been.
    pub trace: Trace,
}

impl<'r> Failed<'r> {
    /// One that has passed no function yet.
    pub(super) fn new(failure: Failure<'r>) -> Box<Failed<'r>> {
        Box::new(Failed {
            failure,
            trace: Trace::default(),
        })
    }

    /// It has reached this place: where it begins, or a call that it gives
    /// up.
    pub(super) fn pass(&mut self, at: At) {
        match self.trace.began {
            None => self.trace.began = Some(at),
            Some(_) => self.trace.calls.push(at),
        }
    }

    /// Which handlers it can reach.
    pub fn class(&self) -> FailureClass {
        match self.failure {
            Failure::Error(_) => FailureClass::Error,
            Failure::Fault(_) => FailureClass::Fault,
            Failure::Signal(_) => FailureClass::Signal,
        }
    }
}
