//! The interpreter as the back end of `ryo-rt`'s tasks.
//!
//! [`Loaded`] owns a program and all that the program borrows; the workers
//! share one. [`Vm`] is the [`Backend`] of one worker: it enters the program
//! for each call of a function value, and gives each chain of frames a
//! [`Runtime`](crate::interp::Runtime) that passes on to the
//! [`Task`] what the code asks.
//!
//! # What goes where
//!
//! | the code asks | the task gives |
//! |---|---|
//! | the words that count steps and frames | [`Task::words`] |
//! | to wait | [`Task::wait`], once for each future |
//! | what a slow check does | [`Task::slow_check`], whose yield is a wait already |
//! | to unwind by a signal | [`Signals::begin_unwinding`](ryo_rt::signal::Signals::begin_unwinding) |
//! | a context | [`Task::read_context`] |
//! | the branches of `parallel` | [`ryo_rt::task::parallel`] |
//! | to log a failure | [`Task::log`] |
//!
//! Plans and readers belong to later tasks. Until then both end with the fault
//! `internal`: a plan when it is run, a reader when it is asked for its first
//! item.
//!
//! # What a call that waits holds
//!
//! A call borrows its function value and its arguments, and only until it
//! returns. The frames of a chain that waits still read them, so the back end
//! counts every object that they refer to before it gives the future back, and
//! gives the counts up when the chain has ended or is dropped. A call that does
//! not wait counts nothing.
//!
//! # How deep calls go
//!
//! Frames of Ryo code are no frames of the thread's stack, but each native that
//! calls a function value enters the loop once more. The interpreter counts all
//! frames of a task together, those that wait too, and refuses the one after
//! [`MAX_DEPTH`](ryo_rt::signal::MAX_DEPTH) with the fault `stack_overflow`.
//! [`STACK_SIZE`](ryo_rt::task::STACK_SIZE) has to hold as many entries.
//!
//! # Alternatives rejected
//!
//! - **One runtime object for each task, or for each turn**: what a chain
//!   keeps over its wait has to go with the chain, and branches have budgets
//!   of their own.
//! - **A program that is leaked**, so that it lives for `'static`: whoever
//!   reloads a program would need more memory each time.
//! - **To log a failure when a chain ends with it**: a native may have called
//!   the chain and handle the failure (see [`Listener::chain_failed`]).

mod loaded;
mod on_task;
pub mod testing;

use core::fmt;
use std::rc::Rc;
use std::sync::Arc;

use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::{Channel, Failure, Fault, FaultKind, Host, NativeCx, Outcome, Status, Val};
use ryo_rt::desc::DescId;
use ryo_rt::layout::Word;
use ryo_rt::task::{Backend, Task};

use crate::closure::body_of;
use crate::interp::{self, Trace};

use on_task::OnTask;

pub use loaded::{Loaded, SetLetError};

/// Is told what the code of a worker does, beside what the task knows of it:
/// the places. A method that is not written does nothing.
///
/// It is told, and decides nothing. It may not call Ryo code, and what it does
/// is part of the time of the turn. If it panics, the call from which it was
/// told ends with the fault `internal`.
///
/// This is where the place of a failure can be had. A
/// [`Failure`] carries none, and neither does
/// [`LoggedFailure`](ryo_rt::task::LoggedFailure).
pub trait Listener {
    /// An instruction at `at` waits, and its future has just been given to
    /// [`Task::wait`].
    fn waits(&self, task: &Task<'_>, at: FrameSite) {
        let _ = (task, at);
    }

    /// A check at `at` yields.
    fn yields(&self, task: &Task<'_>, at: FrameSite) {
        let _ = (task, at);
    }

    /// A chain has failed to whoever entered it: a native, the group of a
    /// `parallel`, or the body of the turn.
    ///
    /// That is not the end of the failure. A native can handle it, and one that
    /// passes it on makes the chain around it fail too: this is then called
    /// again, for the same failure, with the trace of that chain, which begins
    /// at the call of the native or at the `parallel`. The place where a
    /// failure began is thus in the first trace of it. A signal has a trace as
    /// well, that of where it was delivered.
    ///
    /// The trace is empty if the chain could not begin, because the task has no
    /// frame left.
    fn chain_failed(&self, task: &Task<'_>, failure: &Failure<'_>, trace: &Trace) {
        let _ = (task, failure, trace);
    }

    /// A failure is logged, because another one takes its place: the one that
    /// [`Task::log`] gets, with its trace. The later failures of the branches
    /// of a `parallel` are not among them. The task logs those itself, and
    /// their places are in [`Listener::chain_failed`].
    fn logged(&self, task: &Task<'_>, failure: &Failure<'_>, trace: &Trace) {
        let _ = (task, failure, trace);
    }
}

/// The interpreter as the back end of one worker
/// ([`Runtime::builder`](ryo_rt::task::Runtime::builder)).
///
/// Its program is entered through function values: those that the code makes,
/// and those among the constants of the image ([`Loaded::constant`]). A turn
/// brings one of these into its body and calls it there ([`Task::call`]).
///
/// ```no_run
/// use std::rc::Rc;
/// use std::sync::Arc;
///
/// use ryo_ir::lir::id::ConstId;
/// use ryo_rt::task::{Runtime, Task, TurnKind};
/// use ryo_vm::backend::{Loaded, Vm};
/// use ryo_vm::interp::Frozen;
///
/// /// Calls the function that is the constant `start` in a turn of its own.
/// async fn turn(loaded: Arc<Loaded>, start: ConstId) {
///     let vm = Rc::new(Vm::new(loaded.clone()));
///     let runtime = Runtime::builder(loaded.descs().clone(), vm).build();
///     let Some(Frozen::Obj(start)) = loaded.constant(start) else {
///         panic!("a function value");
///     };
///     let turn = runtime.turn(TurnKind::Test);
///     let end = turn.run([start.owned()], async |task: Task<'_>, [start]| {
///         task.call(&start, Vec::new()).await.map(drop)
///     });
///     end.await;
/// }
/// ```
pub struct Vm {
    loaded: Arc<Loaded>,
    listener: Option<Rc<dyn Listener>>,
}

impl Vm {
    /// A back end for `loaded`. The runtime that it is given to needs the
    /// descriptors of the same program ([`Loaded::descs`]): a function value of
    /// others is the fault `internal`.
    pub fn new(loaded: Arc<Loaded>) -> Vm {
        Vm {
            loaded,
            listener: None,
        }
    }

    /// The same, which tells `listener`.
    pub fn with_listener(self, listener: Rc<dyn Listener>) -> Vm {
        Vm {
            listener: Some(listener),
            ..self
        }
    }

    /// Its program.
    pub fn loaded(&self) -> &Arc<Loaded> {
        &self.loaded
    }
}

impl fmt::Debug for Vm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vm")
            .field("loaded", &self.loaded)
            .finish_non_exhaustive()
    }
}

/// The words of the first arguments of a call lie on the stack. More than that
/// are rare, and take a buffer of their own.
const INLINE_WORDS: usize = 8;

// SAFETY: What a task relies on, and where it is seen to:
//
// - Only a body is entered. `body_of` refuses a value of another table, one
//   that is no function value, and a number whose function does not take this
//   environment or has another signature than the function type.
// - Its registers get what they are typed for. The first is the function value,
//   for which `body_of` answers; for the rest the caller does, by that function
//   type, and no call goes on with more words or fewer. None of them is a count
//   that is given away: function types know no moved parameter.
// - Nothing dangles over a wait. `keep` counts all that was lent, and `self`,
//   which has the program, is there for all of `'r`.
// - Status, `out` and `channel` agree: they are those of `interp::call`, or a
//   fault with `Failed`.
unsafe impl Backend for Vm {
    unsafe fn call<'r>(
        &'r self,
        task: &Task<'r>,
        host: &mut dyn Host<'r>,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        let program = self.loaded.program();
        let image = program.image();
        // The interpreter takes its descriptors from the program.
        if !core::ptr::eq(task.descs(), program.descs()) {
            return refuse(channel, "a task of another program");
        }
        let func = match body_of(image, program.descs(), function) {
            Ok(func) => func,
            Err(fault) => return channel.fail(Failure::Fault(fault)),
        };
        let sig = image.functions()[func.index()].signature();
        let slot = |ty: TyRef| program.descs()[DescId(ty.ty.0)].slot(ty.nullable);
        // `body_of` has found the first one.
        let params = sig.params[1..].iter().map(|p| slot(p.ty));
        let wanted: usize = params.clone().map(|s| s.words() as usize).sum();
        let result: usize = sig.results.iter().map(|r| slot(*r).words() as usize).sum();
        if args.len() != wanted || out.len() != result {
            return refuse(channel, "a call with the words of another function type");
        }

        let mut few = [Word::ZERO; INLINE_WORDS];
        let mut many = Vec::new();
        let words = match few.get_mut(..=args.len()) {
            Some(few) => few,
            None => {
                many.resize(1 + args.len(), Word::ZERO);
                &mut many[..]
            }
        };
        words[0] = function.word();
        words[1..].copy_from_slice(args);

        let on = Rc::new(OnTask::new(task.clone(), self.listener.as_deref()));
        let mut cx = NativeCx::new(host);
        // SAFETY: `words` suits the parameters of `func`, for the reasons given
        // at the `impl`, and program, task and `cx` share one table. Until this
        // returns the caller keeps alive what is borrowed; the counts below do
        // so afterwards.
        let status = unsafe { interp::call(&mut cx, program, on.clone(), func, words, out) };
        if status == Status::Waiting {
            // From now on the frames outlive this call. They own `on` with
            // their chain, and so what is counted in it.
            // SAFETY: the caller has lent live objects, of the task's region or
            // of one that is dropped later, and `params` are their slots.
            unsafe { on.keep(function, args, params) };
        }
        match cx.channel().outcome(status) {
            Outcome::Done => Status::Done,
            Outcome::Failed(failure) => channel.fail(failure),
            Outcome::Waiting(future) => channel.wait(future),
        }
    }
}

#[cold]
fn refuse(channel: &mut Channel<'_>, what: &'static str) -> Status {
    channel.fail(Failure::Fault(Fault::new(FaultKind::Internal, what)))
}
