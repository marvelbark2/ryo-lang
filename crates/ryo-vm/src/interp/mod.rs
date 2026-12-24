//! The LIR interpreter: it executes the functions of an image. Compiled code
//! is right if it does the same.
//!
//! - [`Program`] is an image that can be run: a view that all workers share.
//! - [`call`] calls one of its functions, with the contract of a call from
//!   outside. The frames that begin there are a [`Chain`](crate::frame::Chain).
//! - [`Runtime`] is what running code asks of its task: to wait, to run a
//!   plan, to open a reader, to log.
//! - [`Watch`] is told what the loop does, for comparisons and tests.
//! - [`testing`] has a runtime with a script, and a small load.
//! - [`forms`] has the text forms that `ryo-rt` does not have.
//!
//! What an instruction means is said by the notes of `ryo_ir::lir`, and is
//! not repeated here. What it does to numbers, texts and collections is left
//! to `ryo-rt`, so that the native tier, which calls the same functions, cannot
//! come to another result.
//!
//! # The loop
//!
//! A function is translated once, when it is first called: one *op* for each
//! instruction, with offsets in the frame for registers, places in the code
//! for blocks, descriptors for types, and for each site the handler that
//! takes each class of failure. What is released on the way there is listed
//! too, as long as a function has room for it: the translation takes no more
//! time and memory than a constant times the code, and where these lists
//! would, a failure reads the map of the image instead (`form.rs`). The loop is one `match`
//! over ops. It decodes nothing and looks nothing up by a key. What it needs
//! in each round, the frame, the ops and the place, are variables of its own.
//!
//! A call pushes a frame and goes on in the same loop: `call`, `call_wait`,
//! `call_value`, and `context_get` where the body has to run. So no call of
//! the program takes stack of the thread, and there is one place in the loop
//! where a function is entered, whoever calls it. A failure walks up the
//! frames in a loop as well. The loop runs a second time inside itself only
//! where a native calls a function value: that call has its own chain.
//!
//! # Who holds a count
//!
//! Each full register that is owned stands for one count of its object, which
//! goes with the value when it is moved. What is borrowed is not counted. The
//! word of a failure register is null, or points to a box with the failure,
//! its place and the calls that it has ended so far ([`Failed`]); that of a
//! reader points to a box with the [`Reader`]. The loop does not note which
//! registers are full: the maps of the function say it for each site, and a
//! debug build checks there that they are right.
//!
//! # Failures
//!
//! At a site, the operands that are moved are given back or have been used
//! up, the innermost handler that takes the class is entered, and what it
//! does not keep is released. Without one the frame goes, and the call fails
//! in the same way.
//!
//! - The channel of a call has no room for the trace of a failure, so the
//!   runtime gets it when the failure leaves the chain
//!   ([`Runtime::chain_failed`]; interim).
//! - A fault of `ryo-rt` keeps its kind and its message. Where the message is
//!   made here, it says what was tried and shows no data (interim).
//! - Only a site has a handler and a map. Some other instructions can find a
//!   state that no correct load leaves behind: a `let` without its value, a
//!   turn without the patterns, something that `ryo-rt` refuses. The failure
//!   is then `internal`, and the caller sees it at its call. Nothing is
//!   released in the function itself, since there is no map to go by. Its
//!   objects go with the region; a boxed failure or reader is never freed
//!   (interim).
//!
//! # Waits
//!
//! What an instruction calls may answer with a future. The loop has
//! [`Runtime::wait`] make a wait of it, unless it is the yield of a check, which
//! is one already, and ends. The caller of the chain gets one future for all
//! of it, which owns the chain and the future inside. When that is ready it
//! yields a
//! [`Completion::Finish`](ryo_rt::abi::Completion::Finish), and there the
//! chain goes on at the instruction that waited, with the context that it is
//! given. So a future never has a context and never runs code of the program.
//!
//! Before it waits, a chain frees the segments that no frame is in. Dropping
//! its future gives the chain up, and so does dropping what the future yields.
//! What was waited for is dropped before anything else, since it may borrow
//! from the frames. These follow, the callee before its caller, and each
//! releases what the map of its site lists. The memory and the count of frames
//! come last. That is no failure: no signal has been delivered, so deferred
//! code does not run (§11.5(3)).
//!
//! A panic can leave the loop between two sites, where there is no map. The
//! registers of its frames are then left alone, and the chain only gives back
//! its memory and its part of the depth.
//!
//! # What is not here
//!
//! What makes function values and calls natives is in `crate::closure` and
//! `crate::native`. The arms here gather the words, call those, and write
//! what comes back.
//!
//! ## Alternatives rejected
//!
//! - **A native call for each call of the program**: the depth of §1.4 would
//!   need a stack of megabytes for each task, and a task that waits would
//!   have to keep it.
//! - **A compiler from LIR to Rust futures** (`async` blocks inside each
//!   other): a boxed future for each call, and no frames that the native tier
//!   could share.
//! - **Registers with a flag for full and empty**: the loop would write one
//!   at each move, to find out what the maps say already.
//! - **Handlers looked up when something fails**: each failure would search
//!   the tables of the image from the innermost handler outwards.
//! - **A chain that is polled as a future itself, and runs in `poll`**: the
//!   context of a call is that of its caller and cannot be kept across a
//!   wait, so the future has to give the chain back to run it.
//! - **Results of a waiting chain written by its future**: the words of the
//!   caller may have gone. `NativeCx::complete` writes them, which can take
//!   one value. That is why a function with two results is refused by
//!   [`call`] (interim).

mod arms;
mod asks;
mod exec;
mod failure;
mod form;
pub mod forms;
mod program;
mod regs;
mod runtime;
pub mod testing;
mod translate;
mod update;
mod watch;

use std::rc::Rc;

use ryo_ir::lir::id::FuncId;
use ryo_rt::abi::{Failure, NativeCx, Owned, Status};
use ryo_rt::layout::Word;

pub use failure::{At, Failed, Trace};
pub use program::{Frozen, Lets, Program};
pub use runtime::{Answers, Checked, ContextStep, Held, Operands, Reader, Report, Runtime};
pub use watch::{Spot, Unwatched, Watch};

use exec::{Args, End, Exec, Waiting, internal};
use form::Body;

/// Calls a function of the program, and runs it to its end or to its first
/// wait. It has the contract of [`Host::call`](ryo_rt::abi::Host::call), with
/// a function for the function value.
///
/// `args` are the words of the arguments, one after the other, and `out`
/// receives those of the result. The call takes over what is moved to it, also
/// if it fails. What it borrows the caller keeps alive for as long as it can
/// run: if it waits, until its future is done or dropped.
///
/// A failure or a future is in the channel of `cx`. The future is that of the
/// whole chain of frames that begins here, and [`NativeCx::complete`] ends
/// the call when it is ready. If it is dropped instead, or what it yields is,
/// the chain is given up.
///
/// A function with two results ends with the fault `internal` (interim): what
/// ends a call that has waited can give one.
///
/// # Safety
///
/// `args` are the words of values of the types of the function's parameters,
/// a moved one with its count, and `cx` is one of a region whose descriptors
/// are those of the program.
///
/// # Panics
///
/// If the number of words is not that of the parameters, or of the one
/// result.
pub unsafe fn call<'r>(
    cx: &mut NativeCx<'_, 'r>,
    program: &'r Program<'_>,
    runtime: Rc<dyn Runtime<'r> + 'r>,
    func: FuncId,
    args: &[Word],
    out: &mut [Word],
) -> Status {
    // SAFETY: the caller's obligation.
    unsafe { call_watched(cx, program, runtime, Unwatched, func, args, out) }
}

/// [`call`], with somebody who is told of every step.
///
/// # Safety
///
/// As [`call`].
///
/// # Panics
///
/// As [`call`].
pub unsafe fn call_watched<'r, W: Watch + 'r>(
    cx: &mut NativeCx<'_, 'r>,
    program: &'r Program<'_>,
    runtime: Rc<dyn Runtime<'r> + 'r>,
    watch: W,
    func: FuncId,
    args: &[Word],
    out: &mut [Word],
) -> Status {
    let body = program.body(func);
    assert_eq!(args.len(), body.param_words as usize, "argument words");
    let mut exec = Exec::new(program, runtime, func, watch);
    let refused = if body.results.len() > 1 {
        internal("a function with two results is called from outside")
    } else {
        assert_eq!(out.len(), body.result_words as usize, "result words");
        // SAFETY: the caller's obligation: the words are those of the
        // parameters, and what is moved is given up.
        match unsafe { exec.enter(func, Args::Given(args)) } {
            Ok(()) => {
                return match exec.run(cx, None) {
                    End::Done => {
                        exec.take_results(out);
                        Status::Done
                    }
                    End::Failed(failed) => exec.failed(cx, *failed),
                    End::Waiting(future) => cx.wait(Waiting::of(Box::new(exec), future)),
                };
            }
            Err(fault) => fault,
        }
    };
    // SAFETY: the caller's obligation: what is moved has a count, and the
    // function has not been entered.
    unsafe { give_back(body, args) };
    exec.failed(cx, *Failed::new(Failure::Fault(refused)))
}

/// Gives back the counts of the moved arguments of a call that is not made.
///
/// # Safety
///
/// `args` are the words of the arguments of `body`, and nobody uses the
/// counts of the moved ones after this.
unsafe fn give_back(body: &Body, args: &[Word]) {
    for r in &body.moved_params {
        // SAFETY: the caller's obligation: the word is null, or a reference
        // with a count.
        drop(unsafe { Owned::from_word(args[(r.at - body.params_at()) as usize]) });
    }
}
