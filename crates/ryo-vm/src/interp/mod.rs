//! The LIR interpreter: it executes the functions of an image, and is what
//! every other back end is compared with.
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
//! not repeated here. Arithmetic, comparison, text and collections are the
//! functions of `ryo-rt`, which the native tier calls too.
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
//! frames in a loop as well. Only a native that calls back enters a second
//! one, with a chain of its own.
//!
//! # Who holds a count
//!
//! An owned register that is full holds one count, and a move empties it. A
//! borrowed register holds none. A failure register is 0 or the address of a
//! [`Failed`]: the failure, where it began, and the calls that it has given
//! up. A reader is the address of a boxed [`Reader`]. Which registers are
//! full at a site is what the maps of the function say. The loop keeps no
//! record of its own; a debug build compares the two at each site.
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
//! - A fault of `ryo-rt` keeps its kind and its message. A message made here
//!   names the operation, and no value of the program (interim).
//! - An instruction that is no site has no handler and no map. If it meets
//!   what must not be (a `let` that is not evaluated, a turn without its
//!   patterns, a refusal of `ryo-rt`), its function ends with the fault
//!   `internal`, as if the call that entered it had failed. Its registers are
//!   not released: the region has their counts, and what is boxed is lost
//!   (interim).
//!
//! # Waits
//!
//! What an instruction calls may answer with a future. It goes through
//! [`Runtime::wait`], whatever it is of, and the loop ends. The caller of the
//! chain gets one future for all of it, which owns the chain and the future
//! inside. When that is ready it yields a
//! [`Completion::Finish`](ryo_rt::abi::Completion::Finish), and there the
//! chain goes on at the instruction that waited, with the context that it is
//! given. So a future never has a context and never runs code of the program.
//!
//! A chain that waits has given back the memory that no frame needs (interim:
//! there is no other compaction). If its future is dropped, or what that
//! yields, the chain is given up: first what it waits for goes, then the
//! frames from the innermost outwards, each by the map of the site where it
//! stands, then memory and depth. No handler runs, for nothing was delivered
//! (§11.5(3)).
//!
//! If a panic unwinds through the loop, nobody knows which registers are
//! full. None is released; memory and depth are given back.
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

use exec::{Args, End, Exec, Waiting, internal, too_deep};
use form::Body;

/// Calls a function of the program, and runs it to its end or to its first
/// wait. It has the contract of [`Host::call`](ryo_rt::abi::Host::call), with
/// a function for the function value.
///
/// `args` are the words of the arguments, one after the other, and `out`
/// receives those of the result. A borrowed argument stays alive until the
/// call has ended, its waits included; a moved one is the callee's, whatever
/// the outcome.
///
/// A failure or a future is in the channel of `cx`. The future is that of the
/// whole chain of frames that begins here, and [`NativeCx::complete`] ends
/// the call when it is ready. Dropped, it gives up the chain and everything
/// that the chain holds; so does what it yields.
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
            Err(e) => too_deep(e),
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
