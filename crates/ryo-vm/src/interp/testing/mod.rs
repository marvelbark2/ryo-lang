//! What it takes to run code in a test: a [`ScriptedRuntime`] that does what
//! a test says, [`run_chain`], which takes a chain from its first poll to its
//! last, and [`with_program`], which makes a program of an image.
//!
//! Like `ryo_rt::abi::testing` it is public for the crates whose tests run
//! programs. It is not a runtime: it has one chain at a time and no clock,
//! what waits is ready when it is polled again, and the branches of
//! `parallel` are not called.
//!
//! ## Alternatives rejected
//!
//! - **The task of `ryo-rt`**: it has a clock and a scheduler, so a test
//!   could not say at which wait a signal comes.
//! - **A runtime with a closure for each question**: a script is a value, so
//!   a test can say the same thing with one part changed, which is how each
//!   way out of a function is tried.

mod load;
mod runtime;

use core::fmt;
use core::task::{Context, Poll, Waker};
use std::rc::Rc;

use ryo_ir::lir::abi::Pass;
use ryo_ir::lir::id::FuncId;
use ryo_rt::abi::{CallTypes, Failure, Host, NativeCx, Outcome, ResultShape, Value};
use ryo_rt::layout::Word;

pub use load::{MakeConstant, OpaqueType, constants, descs, evaluate_lets, patterns, with_program};
pub use runtime::{Answer, Asked, Reply, ScriptedRuntime, SeenWait};

use super::regs;
use super::runtime::fits;
use super::{Program, Watch, call_watched};

/// Whether a chain is given up, and when. The number is that of a wait of the
/// chain, from 0.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GiveUp {
    /// It runs to its end.
    Never,
    /// While it waits: its future is dropped.
    Waiting(u32),
    /// Once the wait has ended, before the chain goes on: what its future
    /// yields is dropped.
    Ended(u32),
}

/// How a chain ends.
#[derive(Debug)]
pub enum Ended<'r> {
    /// Its function has returned this, or [`Value::Void`].
    Done(Value<'r>),
    /// It has failed.
    Failed(Failure<'r>),
    /// It was given up.
    GivenUp,
}

/// Calls `func` and polls the chain to its end. An argument whose parameter
/// is borrowed is given back after that.
///
/// # Panics
///
/// If the arguments are not those of the function, or if the chain does not
/// end.
pub fn run_chain<'r, W: Watch + 'r>(
    host: &mut (dyn Host<'r> + '_),
    program: &'r Program<'_>,
    runtime: &ScriptedRuntime<'r>,
    watch: W,
    func: FuncId,
    args: Vec<Value<'r>>,
    give_up: GiveUp,
) -> Ended<'r> {
    let body = program.body(func);
    let sig = program.image().functions()[func.index()].signature();
    assert_eq!(args.len(), sig.params.len(), "arguments");
    let mut words = Vec::new();
    let mut borrowed = Vec::new();
    for ((v, place), param) in args.into_iter().zip(&body.places).zip(&sig.params) {
        let (slot, ty) = place.value().expect("a parameter");
        fits(program.descs(), slot, ty, &v).unwrap_or_else(|e| panic!("an argument: {e}"));
        let at = words.len();
        words.resize(at + slot.words() as usize, Word::ZERO);
        if param.pass == Pass::Borrow {
            borrowed.push(regs::again(&v));
            if let Value::Obj(o) = v {
                words[at] = o.val().word();
                continue;
            }
        }
        regs::write_value(&mut words[at..], slot, v);
    }
    let result = body.results.first().and_then(|p| p.value());
    let (shape, types) = match result {
        None => (ResultShape::Void, CallTypes::NONE),
        Some((slot, ty)) => (ResultShape::Value(slot), CallTypes::NONE.with_result(ty)),
    };
    let mut out = [Word::ZERO; regs::VALUE_WORDS];
    let out = &mut out[..shape.words() as usize];
    let mut outcome = {
        let mut cx = NativeCx::new(host);
        // SAFETY: each argument fits its parameter. What is moved has a
        // count, and what is borrowed is kept in `borrowed` until the chain
        // has ended.
        let status = unsafe {
            call_watched(
                &mut cx,
                program,
                Rc::new(runtime.clone()),
                watch,
                func,
                &words,
                out,
            )
        };
        cx.channel().outcome(status)
    };
    let mut waits = 0;
    let ended = loop {
        let mut future = match outcome {
            // SAFETY: the call is done, so the words are its result, whose
            // count is ours.
            Outcome::Done => {
                break Ended::Done(match result {
                    None => Value::Void,
                    Some((slot, _)) => unsafe { regs::value_of(out, slot) },
                });
            }
            Outcome::Failed(f) => break Ended::Failed(f),
            Outcome::Waiting(future) => future,
        };
        if give_up == GiveUp::Waiting(waits) {
            drop(future);
            break Ended::GivenUp;
        }
        let mut polls = 0;
        let completion = loop {
            match future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            {
                Poll::Ready(completion) => break completion,
                Poll::Pending => polls += 1,
            }
            assert!(polls < 1_000, "a wait does not end");
        };
        drop(future);
        if give_up == GiveUp::Ended(waits) {
            drop(completion);
            break Ended::GivenUp;
        }
        waits += 1;
        outcome = NativeCx::new(host).complete_with(completion, shape, types, out);
    };
    drop(borrowed);
    ended
}

/// For the messages of assertions.
impl fmt::Display for GiveUp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GiveUp::Never => f.write_str("not given up"),
            GiveUp::Waiting(n) => write!(f, "given up in wait {n}"),
            GiveUp::Ended(n) => write!(f, "given up after wait {n}"),
        }
    }
}
