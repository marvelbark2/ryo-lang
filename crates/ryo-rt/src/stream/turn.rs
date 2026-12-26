//! The turn in which a producer runs: how it starts, whom it tells of its end,
//! and what it does after that.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::rc::Rc;

use super::node::Runs;
use super::pipe::{End, Pipe, Sender};
use super::{ItemType, Producer, Read, Recorder, Task, caught, drop_logged, held, internal};
use crate::abi::{Due, Failure, Fault, HeldFuture, HeldStep, Owned, Value};
use crate::desc::{Kind, TyRef};
use crate::task::{Continuation, ContinuationBuilder};

/// What there is to run for the items of a stream.
pub(super) enum Work<'r> {
    /// The block of `stream(T) { out => … }`.
    Block(Owned<'r>),
    /// A producer in Rust.
    Producer(Box<dyn Producer + 'r>),
}

// ── The hook ───────────────────────────────────────────────────────────────

/// Has a say in the turns of producers.
///
/// Such a turn has the services of the one that reads first, and a producer
/// may not have all of them: not its transaction, for one (§16.2(5)). Whoever
/// gives a turn such a service gives it [`Producers`] too, with a value of this
/// trait. The turns of `map` and `filter`, and those of producers in Rust, go
/// through it like the others.
pub trait ProducerTurns {
    /// Changes the turn `turn` of a producer before it starts. `task` is the
    /// one that reads. As provided, it changes nothing.
    fn prepare<'r>(
        &self,
        task: &Task<'r>,
        turn: ContinuationBuilder<'r>,
    ) -> ContinuationBuilder<'r> {
        let _ = task;
        turn
    }

    /// Does what is left once the producer whose first task is `task` has
    /// succeeded, when the reader has been told of the end already (*interim*).
    /// It is not called for one that has failed or was stopped, and what that
    /// has recorded is dropped. A failure of the future is logged.
    ///
    /// As provided, it is [`run_after_commit`].
    fn finish<'r>(&self, task: Task<'r>) -> HeldFuture<'r, ()> {
        run_after_commit(task)
    }
}

/// The [`ProducerTurns`] that a turn carries for the producers it starts: a
/// service ([`crate::abi::NativeCx::service`]). A turn without one has the
/// provided functions.
#[derive(Clone)]
pub struct Producers(pub Rc<dyn ProducerTurns>);

impl fmt::Debug for Producers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Producers(..)")
    }
}

/// The provided functions.
struct Plain;

impl ProducerTurns for Plain {}

/// Runs what the turn of `task` has recorded for after the commit, in that
/// order: what [`ProducerTurns::finish`] does as provided, for one that has more
/// to do before it or behind it.
///
/// One that fails or panics is logged, and does not keep the next from running
/// (§19.6(1)). A signal does: the future fails with it, and what is left goes
/// with the turn. A block for after the response has no transaction to go with
/// here (§19.6(2)), so none runs, and each is logged as the fault `internal`
/// (*interim*). Whoever has a use for them takes them out before
/// ([`NativeCx::next_after_response`](crate::abi::NativeCx::next_after_response));
/// one that is recorded while this runs, by a block for after the commit, is
/// logged all the same.
pub fn run_after_commit<'r>(task: Task<'r>) -> HeldFuture<'r, ()> {
    Box::pin(after_commit(task))
}

async fn after_commit(task: Task<'_>) -> Result<(), Failure<'_>> {
    while let Some(due) = task.with_cx(|cx| cx.next_after_commit()) {
        let done = match due {
            Due::Block(block) => task.call(&block, Vec::new()).await.map(|_| ()),
            Due::Message(message) => {
                let step = caught(|| task.with_cx(|cx| message.run(cx)));
                match step.unwrap_or_else(|fault| HeldStep::Failed(Failure::Fault(fault))) {
                    HeldStep::Done(()) => Ok(()),
                    HeldStep::Failed(failure) => Err(failure),
                    HeldStep::Waiting(future) => task.wait_held(future).await,
                }
            }
        };
        match done {
            Ok(()) => {}
            Err(Failure::Signal(kind)) => return Err(Failure::Signal(kind)),
            Err(failure) => task.log(&failure),
        }
    }
    while let Some(_block) = task.with_cx(|cx| cx.next_after_response()) {
        task.log(&Failure::Fault(internal(
            "a producer has recorded a block for after the response, and has no transaction",
        )));
    }
    Ok(())
}

// ── The turn ───────────────────────────────────────────────────────────────

/// A producer that has started. Dropping this is what stops it.
pub(super) struct Running<'r> {
    pipe: Rc<Pipe<'r>>,
    turn: Continuation,
}

impl<'r> Running<'r> {
    /// Starts `work`, whose items are `item`s, for the task that reads.
    pub(super) fn start(task: &Task<'r>, work: Work<'r>, item: ItemType) -> Running<'r> {
        let pipe = Rc::new(Pipe::new(task, item));
        let turns: Rc<dyn ProducerTurns> = task
            .with_cx(|cx| cx.service::<Producers>().map(|p| p.0.clone()))
            .unwrap_or_else(|| Rc::new(Plain));
        let turn = turns.prepare(task, task.continuation());
        let tells = Tells(pipe.clone());
        let turn = turn.start(|task| produce(task, work, tells, turns));
        Running { pipe, turn }
    }
}

impl<'r> Runs for Running<'r> {
    fn poll<'x>(&self, cx: &mut Context<'_>) -> Poll<Read<'x>>
    where
        Self: 'x,
    {
        self.pipe.poll(cx)
    }

    fn ready<'x>(&self) -> Option<Read<'x>>
    where
        Self: 'x,
    {
        self.pipe.ready()
    }
}

impl Drop for Running<'_> {
    /// The reader goes, and so does the producer, unless its work is over: what
    /// it does after that is nobody else's business.
    fn drop(&mut self) {
        if self.pipe.close() {
            self.turn.cancel();
        }
    }
}

/// Tells the reader of the end. If the future of the producer is dropped before
/// it has one, this does it when it is dropped: no reader waits for ever.
struct Tells<'r>(Rc<Pipe<'r>>);

impl Drop for Tells<'_> {
    fn drop(&mut self) {
        let _ = self.0.end(End::Stopped);
    }
}

impl<'r> Tells<'r> {
    fn end(self, end: End<'r>) -> Result<(), Failure<'r>> {
        self.0.end(end)
    }
}

/// The body of a producer's turn.
async fn produce<'r>(
    task: Task<'r>,
    work: Work<'r>,
    tells: Tells<'r>,
    turns: Rc<dyn ProducerTurns>,
) -> Result<(), Failure<'r>> {
    match produce_all(&task, work, &tells.0).await {
        Ok(()) => {
            tells.end(End::Done)?;
            turns.finish(task).await
        }
        // What the turn has started is stopped if this is its result.
        Err(Failure::Signal(kind)) => Err(Failure::Signal(kind)),
        // The loop of the tasks logs what the turn ends with, so that is none
        // of a failure which the reader will be told of.
        Err(failure) => tells.end(End::Failed(failure, task.recorder().clone())),
    }
}

async fn produce_all<'r>(
    task: &Task<'r>,
    work: Work<'r>,
    pipe: &Rc<Pipe<'r>>,
) -> Result<(), Failure<'r>> {
    // Its reader may have gone before the first step.
    let signals = task.signals();
    if let Some(kind) = signals.due() {
        signals.begin_unwinding(kind);
        return Err(Failure::Signal(kind));
    }
    let sender = Sender::new(pipe);
    match work {
        Work::Block(block) => {
            let ty = sink_type(task, &block).map_err(Failure::Fault)?;
            let sink = held::sink(task, &task.descs()[ty.desc], sender).map_err(Failure::Fault)?;
            let _closes = Closes(sink.clone());
            task.call(&block, vec![Value::Obj(sink)]).await.map(|_| ())
        }
        Work::Producer(producer) => {
            let work = caught(|| producer.run(task.clone(), sender)).map_err(Failure::Fault)?;
            Guarded {
                work: Some(work),
                recorder: task.recorder().clone(),
            }
            .await
        }
    }
}

/// The type of the one parameter of the function value `block`.
fn sink_type(task: &Task<'_>, block: &Owned<'_>) -> Result<TyRef, Fault> {
    let descs = task.descs();
    let desc = block.val().desc();
    if descs.contains(desc)
        && let Kind::Closure { function, .. } = desc.kind()
        && let Kind::Function { params, .. } = descs[*function].kind()
        && let [sink] = **params
    {
        return Ok(sink);
    }
    Err(internal("the block of a stream takes no sink"))
}

/// Closes a sink when its block is over, however that ends.
struct Closes<'r>(Owned<'r>);

impl Drop for Closes<'_> {
    fn drop(&mut self) {
        held::close(&self.0);
    }
}

/// The work of a producer in Rust. If that panics it fails, so that the reader
/// is told what has happened.
struct Guarded<'r> {
    work: Option<HeldFuture<'r, ()>>,
    recorder: Rc<dyn Recorder>,
}

impl<'r> Future for Guarded<'r> {
    type Output = Result<(), Failure<'r>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Failure<'r>>> {
        let work = self.work.as_mut().expect("a producer polled after its end");
        let polled = caught(|| work.as_mut().poll(cx))
            .unwrap_or_else(|fault| Poll::Ready(Err(Failure::Fault(fault))));
        if polled.is_ready() {
            let work = self.work.take();
            drop_logged(&*self.recorder, work);
        }
        polled
    }
}

impl Drop for Guarded<'_> {
    fn drop(&mut self) {
        let work = self.work.take();
        drop_logged(&*self.recorder, work);
    }
}
