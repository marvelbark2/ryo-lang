//! Streams (§16.1, §16.2, §26.11): what lies between a producer's task and the
//! one reader of its items.
//!
//! - `stream(T) { out => … }`, `map`, `filter`, `take`, `merge`, `collect` and
//!   `out.send` are the natives in [`natives`].
//! - [`Reader`] reads: the `for` of a back end, a native, or Rust.
//! - [`from_source`] makes a stream of a [`Source`], which is polled where it is
//!   read: a request's body, a subscription, the rows of a query.
//! - [`from_producer`] makes one of a [`Producer`], which runs in a turn of its
//!   own as the block of `stream` does.
//!
//! All of it is safe to use. The one unsafe step, which takes the lifetime of a
//! region off a value and puts it back, is in the private module `held`.
//!
//! # A stream is a handle
//!
//! The object of a stream holds the state that somebody has still to read, and
//! no more than that: a block, a source, a producer in Rust, or other such
//! states with what is done to them. [`Reader::open`] and the functions of
//! §26.11 take the state out of the object, which is closed from then on. So a
//! variable that still has the object keeps no producer and no socket alive, and
//! a second reader finds nothing: it gets the fault `internal` (*interim*). The
//! functions fail with it when they are called, and leave every stream alone
//! that they were given; for a [`Reader`] it is the first read that fails.
//!
//! What was never read has never run. It is dropped with its last count, or at
//! the end of the region, before that gives anything back. Streams that are
//! captured by the blocks of others, however many one behind the other, are
//! dropped in a loop, not one inside the other.
//!
//! # From the first read to the end
//!
//! The first read of a stream starts its producers. Each is a continuation turn
//! ([`Task::continuation`]) of the task that reads, whichever that is: a branch,
//! or a turn inside the one that has made the stream. The task that reads has to
//! be one that lives; when a signal is ending its turn, what its deferred code
//! reads for the first time starts under the same signal, and gives nothing.
//!
//! A reader and a producer meet at a pipe without a buffer. A `send` that finds a
//! read waiting gives it the item and goes on; any other waits in a queue, with
//! its item, for a read to take that. Hence the producer can be working on the
//! item after the one that its reader is busy with, and never on a later one.
//! Values change hands as counts. Only an item that comes from a turn inside the
//! producer's, whose region ends sooner, is copied.
//!
//! Dropping the [`Reader`] closes the stream, for whatever reason it is dropped.
//! `Drop` cannot wait, so the producer is cancelled and unwinds beside a reader
//! that has gone on (*interim*). It has the grace period of any task for that,
//! and the turn is not over before it is.
//!
//! A producer that succeeds ends the stream; one that fails ends it with the
//! failure, behind the items that it has sent. Somebody hears of each failure
//! once: the read that comes to it, or the recorder of the turn if there will be
//! no such read. A signal is no failure of the producer's, and is logged nowhere.
//! If a producer is stopped by somebody other than its reader, the reader gets
//! the signal `Cancel` (*interim*), and never waits for one that is gone.
//!
//! What a turn owes besides its body, such as the effects that wait for a commit,
//! is the business of [`ProducerTurns`], a service that a turn can carry.
//!
//! # For the back ends
//!
//! Two instructions read a stream.
//!
//! - `reader_open` is [`Reader::open`]. It has no failure and no wait, and does
//!   not change the register of its operand.
//! - `reader_next` is [`Reader::next`]. An item may be `null`, so the answer has
//!   *that there is one* apart from the item itself. For [`Next::Wait`] the
//!   back end makes the future a wait of the task ([`Task::wait`]), as it does
//!   for a native's, and repeats the instruction when it yields
//!   [`Value::Void`]; a failure of the wait is the failure of the read. The
//!   future does not borrow the reader, so the frame can keep that in a register
//!   meanwhile.
//!
//! After a failure the reader is still in its register, like after the end.
//! Nothing closes it but the release of that register: leaving a loop, in any
//! way, drops the [`Reader`].
//!
//! [`Reader::poll_next`] and the future of a native's are not waits either.
//! [`Reader::read`] and [`Sender::send`] are, and must not be wrapped again.
//!
//! # What it costs
//!
//! A read from a producer allocates nothing if an item is there. A read or a
//! `send` that has to wait allocates the one box of its wait, and through a
//! native or [`Reader::next`] a second one for the future; both ends keep the
//! waker of the other side from one wait to the next. A [`Source`], a `take` and
//! a `merge` are asked in a wait and nowhere else, so each read of these has that
//! cost, also of a source that is always ready; [`Reader::poll_next`] has none.
//! Starting a producer takes several allocations, for the turn, the pipe and the
//! sink. `benches/stream.rs` measures an item.
//!
//! # Alternatives rejected
//!
//! - **A channel with room for some items**: it would be faster for a producer
//!   that has them all at hand. But work that nobody has asked for is what a
//!   reader that stops early wants to be spared, and the size of the buffer would
//!   be one more thing to explain.
//! - **To poll the producer inside the reader's wait**, without a turn: cheaper
//!   again, but its effects, its signals and its deferred code would be the
//!   reader's. A [`Source`] has none of these, so it is polled so.
//! - **A turn for `take` and `merge`**: they call no Ryo code, and a turn costs
//!   more than all that they do.
//! - **`map` and `filter` without a turn**: `f` may wait and fail in the middle
//!   of a read, which another wait beside it can give up. The call would have to
//!   survive that, and to be stopped by two parties.
//! - **To wait for the producer's end when a stream is closed**: a `break` would
//!   become a point of suspension, and a slow `defer` in the producer would hold
//!   its reader up.
//! - **The state in the reader's object, or to close with the last count of the
//!   stream's**: a variable that nobody looks at any more would keep the producer
//!   going.
//! - **An error for a second reader that a program can catch**: §9.3 has it as a
//!   mistake of the program, and no signature in the library mentions one.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod held;
pub mod natives;
mod node;
mod ops;
mod pipe;
mod reader;
#[cfg(test)]
mod tests;
mod turn;

use core::any::Any;
use core::future::Future;
use core::task::{Context, Poll};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

pub use natives::{FUNCTIONS, TYPES};
pub use node::MAX_DEPTH;
pub use pipe::Sender;
pub use reader::{Next, Reader};
pub use turn::{ProducerTurns, Producers, run_after_commit};

use crate::abi::{Failure, Fault, HeldFuture, NativeCx, Owned, Value};
use crate::desc::{DescTable, Kind, TyRef, TypeDesc};
use crate::layout::{Repr, Slot};
use crate::task::{LoggedFailure, Recorder, Task, caught, drop_logged};
use node::{Node, Unread};
use turn::Work;

/// What a read gives: an item, `None` for the end, or the failure that the
/// stream has ended with.
pub type Read<'r> = Result<Option<Value<'r>>, Failure<'r>>;

/// Items that Rust code has at hand or waits for, without a turn of their own
/// ([`from_source`]).
///
/// It is asked only when a reader wants an item: not before the first read, not
/// between two of them, and not after it has given an end or a failure, upon
/// which it is dropped. So it holds its peer back by not reading ahead. What it
/// receives all the same is its own to keep, or to refuse.
///
/// Dropping it closes it, at any time, also while it waits. It cannot wait
/// there, so it cancels what is on its way.
///
/// It runs no Ryo code. What waits for another thread may be woken from there.
///
/// A stream that nobody reads can be left to the end of its turn. It is dropped
/// then while the region is still whole, so a source that has a [`Task`] of the
/// turn in which it was made can use that in its `Drop` too, to make a value or
/// to look at the region. No task runs any more by then, and none is to be
/// started. The task that a poll is given is good for that poll.
pub trait Source {
    /// The next item, which has to be of the stream's type; `None` for the end.
    ///
    /// It is polled in a wait of `task`, which it must not make itself. A value
    /// is made with [`Task::with_cx`], in the region of `task`. That can be one
    /// inside the region in which the source was made.
    ///
    /// The wait can be given up between two polls. What has arrived by then is
    /// for the poll after that. A panic is the fault `internal` of the read, and
    /// ends the stream.
    fn poll_next<'r>(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r;
}

/// A producer written in Rust: what `stream(T) { out => … }` is in Ryo
/// ([`from_producer`]).
///
/// What was said of [`Source`] about a stream that nobody has read goes for this
/// as well.
pub trait Producer {
    /// Sends the items through `out`, and ends the stream when the future does:
    /// with its failure if it has one.
    ///
    /// It runs in a turn of its own, whose task is `task`. It may call Ryo code
    /// ([`Task::call`]) and read other streams. Each wait that it makes itself
    /// goes through [`Task::wait`] or [`Task::wait_held`], or no signal reaches
    /// it there; those of [`Sender::send`] and [`Reader::read`] do already.
    ///
    /// When the reader goes, a signal ends the wait that the future is at. It
    /// tidies up then and passes the signal on. A panic, here or in the
    /// future, is a failure with the fault `internal`.
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r;
}

impl<S: Source + ?Sized> Source for Box<S> {
    fn poll_next<'r>(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>>
    where
        Self: 'r,
    {
        (**self).poll_next(task, cx)
    }
}

impl<P: Producer + ?Sized> Producer for Box<P> {
    fn run<'r>(self: Box<Self>, task: Task<'r>, out: Sender<'r>) -> HeldFuture<'r, ()>
    where
        Self: 'r,
    {
        (*self).run(task, out)
    }
}

/// A stream of the type `ty` over the source `s`, in the region of the task
/// that runs. It asks the source for nothing yet.
///
/// The fault `internal` if `ty` is no stream of the image, or where no task
/// runs.
pub fn from_source<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    s: impl Source + 'r,
) -> Result<Owned<'r>, Fault> {
    let (task, item) = made_for(cx, ty)?;
    held::stream(&task, ty, Unread::new(Node::Source(Box::new(s), item)))
}

/// A stream of the type `ty` whose items `p` sends, in the region of the task
/// that runs. The producer starts when the stream is first read.
///
/// The fault `internal` if `ty` is no stream of the image, or where no task
/// runs.
pub fn from_producer<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    p: impl Producer + 'r,
) -> Result<Owned<'r>, Fault> {
    let (task, item) = made_for(cx, ty)?;
    let work = Work::Producer(Box::new(p));
    held::stream(&task, ty, Unread::new(Node::Unstarted(work, item)))
}

/// The task that makes a stream of the type `ty`, and the type of the items.
fn made_for<'r>(cx: &NativeCx<'_, 'r>, ty: &TypeDesc) -> Result<(Task<'r>, ItemType), Fault> {
    let task = cx.task().cloned();
    let task = task.ok_or_else(|| internal("a stream is made where no task runs"))?;
    match ty.kind() {
        Kind::Stream { item } if cx.descs().contains(ty) => {
            Ok((task, ItemType::new(cx.descs(), *item)))
        }
        _ => Err(internal(format!(
            "`{}` is no stream of this image",
            ty.name()
        ))),
    }
}

/// What an item of a stream is.
#[derive(Clone, Copy)]
struct ItemType {
    ty: TyRef,
    /// How such a value is held.
    slot: Slot,
}

impl ItemType {
    fn new(descs: &DescTable, ty: TyRef) -> ItemType {
        let slot = descs[ty.desc].slot(ty.nullable);
        ItemType { ty, slot }
    }

    /// Whether `v` can be such an item.
    #[inline]
    fn fits(&self, descs: &DescTable, v: &Value<'_>) -> bool {
        match (v, self.slot.repr) {
            (Value::Null, _) => self.slot.nullable,
            (Value::Scalar(s), Repr::Scalar(kind)) => s.is_of(kind),
            (Value::Obj(o), Repr::Ref) => descs.accepts(self.ty.desc, o.val().desc()),
            _ => false,
        }
    }
}

fn internal(message: impl Into<std::borrow::Cow<'static, str>>) -> Fault {
    Fault::internal(message)
}

/// Makes `future` a wait of `task`, for a body in Rust: like
/// [`Task::wait_held`], with an allocation less.
async fn wait<'r, T: 'r>(
    task: &Task<'r>,
    future: impl Future<Output = Result<T, Failure<'r>>>,
) -> Result<T, Failure<'r>> {
    match task.until_signal(future).await {
        // A signal of this module's making. This wait begins the unwinding.
        Ok(Err(Failure::Signal(kind))) => {
            let signal = core::future::ready(Err(Failure::Signal(kind)));
            task.wait_held(Box::pin(signal)).await
        }
        Ok(yielded) => yielded,
        Err(kind) => Err(Failure::Signal(kind)),
    }
}

/// Logs a failure that nobody is told of. A recorder that panics changes
/// nothing.
fn log(recorder: &dyn Recorder, failure: &Failure<'_>) {
    let _ = caught(|| recorder.failure_logged(&LoggedFailure::of(failure)));
}

/// Drops values one after the other, whichever of them panics, and has the first
/// panic at the end.
#[derive(Default)]
struct DropsAll(Option<Box<dyn Any + Send>>);

impl DropsAll {
    fn drop<T>(&mut self, v: T) {
        if let Err(thrown) = catch_unwind(AssertUnwindSafe(|| drop(v))) {
            match self.0 {
                None => self.0 = Some(thrown),
                // What was thrown may panic as well when it goes.
                Some(_) => {
                    let _ = caught(|| drop(thrown));
                }
            }
        }
    }

    /// Goes on with the panic, if there was one.
    fn end(self) {
        if let Some(thrown) = self.0 {
            resume_unwind(thrown);
        }
    }
}
