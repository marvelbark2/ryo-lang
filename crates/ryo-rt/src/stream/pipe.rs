//! Where a producer and its reader meet: one item at a time, and no room for
//! any that nobody has asked for.

use core::cell::RefCell;
use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::collections::VecDeque;
use std::rc::Rc;

use super::{ItemType, Read, Recorder, Task, drop_logged, internal, log, wait};
use crate::abi::{Failure, Fault, SignalKind, Value};
use crate::desc::DescTable;
use crate::rc::copy_out;
use crate::region::{Region, RegionHost};

/// How a producer's work has ended.
pub(super) enum End<'r> {
    /// It has succeeded.
    Done,
    /// It has failed. Whoever reads it is told; if nobody does, the recorder.
    Failed(Failure<'r>, Rc<dyn Recorder>),
    /// It was stopped by a signal, or dropped, or never began.
    Stopped,
}

enum Phase<'r> {
    /// The producer may send, and the reader may read.
    Open,
    /// The producer has ended, and the reader is still to be told.
    Ended(End<'r>),
    /// The reader has gone, and the producer has not ended yet.
    Closed,
    /// Neither is there any more.
    Over,
}

/// An item whose sender waits.
struct Waiting<'r> {
    place: u64,
    item: Value<'r>,
    waker: Waker,
}

/// Whether the reader waits, and what it gets.
enum Asks<'r> {
    /// No read asks.
    Idle,
    /// A read has asked, and nobody has answered it. Whoever gives a read up
    /// leaves this behind; the item that comes is then for the next one.
    Asked,
    /// What a sender has handed over to a read that had asked, until that runs.
    Handed(Value<'r>),
}

struct State<'r> {
    phase: Phase<'r>,
    asks: Asks<'r>,
    /// Wakes the reader. It stays from one read to the next, since most come
    /// from the same task.
    reader: Option<Waker>,
    /// The senders that wait, in the order in which they came.
    waiting: VecDeque<Waiting<'r>>,
    /// The waker of the sender that was served last, for the same reason.
    spare: Option<Waker>,
    /// The place that was given last. They are counted from 1.
    last: u64,
    /// The place of the sender whose item was taken last. Those before it that
    /// are still asked for were taken as well.
    taken: u64,
}

impl<'r> State<'r> {
    /// Where in the queue the sender is that has `place`.
    fn at(&self, place: u64) -> Option<usize> {
        // The places grow from front to back.
        self.waiting.binary_search_by_key(&place, |w| w.place).ok()
    }

    /// Puts `item` at the end of the queue, and gives its place.
    fn queue_up(&mut self, item: Value<'r>, waker: &Waker) -> u64 {
        let waker = match self.spare.take() {
            Some(mut spare) => {
                spare.clone_from(waker);
                spare
            }
            None => waker.clone(),
        };
        self.last += 1;
        let place = self.last;
        self.waiting.push_back(Waiting { place, item, waker });
        place
    }
}

/// The meeting point of one producer and one reader.
pub(super) struct Pipe<'r> {
    /// The region of the turn that reads, where the items live.
    region: &'r Region,
    descs: &'r DescTable,
    item: ItemType,
    /// Is told of what breaks when items are given back.
    recorder: Rc<dyn Recorder>,
    state: RefCell<State<'r>>,
}

impl<'r> Pipe<'r> {
    /// For a producer that `task` is about to start.
    pub(super) fn new(task: &Task<'r>, item: ItemType) -> Pipe<'r> {
        Pipe {
            region: task.region(),
            descs: task.descs(),
            item,
            recorder: task.recorder().clone(),
            state: RefCell::new(State {
                phase: Phase::Open,
                asks: Asks::Idle,
                reader: None,
                waiting: VecDeque::new(),
                spare: None,
                last: 0,
                taken: 0,
            }),
        }
    }

    // ── The reader's side ──────────────────────────────────────────────

    /// What there is to read now. None if there is nothing, or a signal, which
    /// has to come out of a wait.
    #[inline]
    pub(super) fn ready(&self) -> Option<Read<'r>> {
        self.now(false)
    }

    /// Asks for the next item.
    pub(super) fn poll(&self, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        if let Some(read) = self.now(true) {
            return Poll::Ready(read);
        }
        let mut state = self.state.borrow_mut();
        match &mut state.reader {
            Some(waker) => waker.clone_from(cx.waker()),
            none => *none = Some(cx.waker().clone()),
        }
        state.asks = Asks::Asked;
        Poll::Pending
    }

    /// What there is to read now: an item that was handed over, then one that
    /// waits, then the end. A signal only if `waited`.
    #[inline]
    fn now(&self, waited: bool) -> Option<Read<'r>> {
        let mut state = self.state.borrow_mut();
        if let Asks::Handed(_) = state.asks
            && let Asks::Handed(item) = core::mem::replace(&mut state.asks, Asks::Idle)
        {
            return Some(Ok(Some(item)));
        }
        if let Some(Waiting { place, item, waker }) = state.waiting.pop_front() {
            state.taken = place;
            drop(state);
            waker.wake_by_ref();
            let old = self.state.borrow_mut().spare.replace(waker);
            drop(old);
            return Some(Ok(Some(item)));
        }
        match state.phase {
            Phase::Open => return None,
            Phase::Ended(End::Stopped) if !waited => return None,
            _ => {}
        }
        let phase = core::mem::replace(&mut state.phase, Phase::Over);
        Some(match phase {
            Phase::Ended(End::Failed(failure, _)) => Err(failure),
            Phase::Ended(End::Stopped) => Err(Failure::Signal(SignalKind::Cancel)),
            _ => Ok(None),
        })
    }

    /// The reader goes. What was not read is given back, and a failure that
    /// nobody was told of is logged. Says whether the producer is still at
    /// work.
    pub(super) fn close(&self) -> bool {
        let (phase, asks, waiting) = {
            let mut state = self.state.borrow_mut();
            let next = match state.phase {
                Phase::Open => Phase::Closed,
                _ => Phase::Over,
            };
            (
                core::mem::replace(&mut state.phase, next),
                core::mem::replace(&mut state.asks, Asks::Idle),
                core::mem::take(&mut state.waiting),
            )
        };
        let at_work = matches!(phase, Phase::Open);
        if let Phase::Ended(End::Failed(failure, recorder)) = phase {
            log(&*recorder, &failure);
            drop_logged(&*self.recorder, failure);
        }
        drop_logged(&*self.recorder, asks);
        self.give_back(waiting);
        at_work
    }

    // ── The producer's side ────────────────────────────────────────────

    /// The producer's work has ended, and nobody may send any more. A failure
    /// comes back if the reader has gone. A second end changes nothing.
    pub(super) fn end(&self, end: End<'r>) -> Result<(), Failure<'r>> {
        let (told, reader, waiting) = {
            let mut state = self.state.borrow_mut();
            let told = match (&state.phase, end) {
                (Phase::Open, end) => {
                    state.phase = Phase::Ended(end);
                    Ok(())
                }
                (phase, end) => {
                    if matches!(phase, Phase::Closed) {
                        state.phase = Phase::Over;
                    }
                    match end {
                        End::Failed(failure, _) => Err(failure),
                        End::Done | End::Stopped => Ok(()),
                    }
                }
            };
            let waiting = core::mem::take(&mut state.waiting);
            let reader = match state.asks {
                Asks::Asked => state.reader.take(),
                _ => None,
            };
            (told, reader, waiting)
        };
        if let Some(reader) = reader {
            reader.wake();
        }
        self.give_back(waiting);
        told
    }

    /// Wakes the senders of `waiting`, whose items nobody takes.
    fn give_back(&self, waiting: VecDeque<Waiting<'r>>) {
        for one in waiting {
            one.waker.wake();
            drop_logged(&*self.recorder, one.item);
        }
    }

    /// Whether `item`, which `task` sends, may stay with the reader as it is.
    /// One of a turn inside has to be copied first, since the region of that
    /// ends before.
    #[inline]
    fn may_stay(&self, task: &Task<'r>, item: &Value<'r>) -> bool {
        core::ptr::eq(task.region(), self.region) || !matches!(item, Value::Obj(_))
    }

    /// A copy of `item` in the region of the reader.
    #[cold]
    fn copy_in(&self, item: Value<'r>) -> Result<Value<'r>, Fault> {
        let Value::Obj(object) = item else {
            return Ok(item);
        };
        let host = RegionHost::new(self.region, self.descs);
        copy_out(object.val(), &host, &[])
            .map(Value::Obj)
            .map_err(|e| internal(format!("an item cannot leave the turn that sends it: {e}")))
    }
}

/// The end of a stream at which its producer puts the items in: what a
/// [`Producer`](super::Producer) is given, and what a `Sink` holds. A clone is
/// the same. It is of use until the producer's work has ended, and to every task
/// that has it by then.
#[derive(Clone)]
pub struct Sender<'r>(Rc<Pipe<'r>>);

impl<'r> Sender<'r> {
    pub(super) fn new(pipe: &Rc<Pipe<'r>>) -> Sender<'r> {
        Sender(pipe.clone())
    }

    /// Passes `item` to the reader, and waits until it has it, unless it has
    /// asked already. The wait is one of `task`, which is the task that sends:
    /// the producer's, or any other in its region.
    ///
    /// Those who wait at the same time are served in the order in which they
    /// came. If the wait is dropped before the item was taken, nobody gets that.
    /// A failure does not always mean so: a signal of the task's is told before a
    /// result that is there at the same time, so the reader may have taken the
    /// item of a `send` that fails with a signal, and have gone after that.
    ///
    /// It fails
    ///
    /// - with the signal `Cancel` if the reader has gone and the task is
    ///   being stopped, as a producer is by its reader. That goes for deferred
    ///   code as well, where no other signal would be delivered.
    /// - with the fault `internal` if the reader has gone and the task goes on
    ///   all the same, if the producer's work is over, if the item is of
    ///   another type than those of the stream, or if it has to be copied for
    ///   the reader and cannot be (*interim*).
    pub async fn send(&self, task: &Task<'r>, item: Value<'r>) -> Result<(), Failure<'r>> {
        let mut sending = Sending::new(self, task, item);
        match sending.at_once() {
            Some(sent) => sent,
            None => wait(task, sending).await,
        }
    }

    /// Why nothing can be sent any more, for the task that wants to.
    #[cold]
    fn refused(&self, task: &Task<'r>) -> Failure<'r> {
        if !matches!(self.0.state.borrow().phase, Phase::Closed) {
            return Failure::Fault(internal(
                "an item is sent to a stream whose producer has ended",
            ));
        }
        let signals = task.signals();
        if signals.unwinding().is_some() || signals.is_pending(SignalKind::Cancel) {
            Failure::Signal(SignalKind::Cancel)
        } else {
            Failure::Fault(internal("an item is sent to a stream that nobody reads"))
        }
    }
}

impl fmt::Debug for Sender<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.0.state.borrow();
        f.debug_struct("Sender")
            .field("open", &matches!(state.phase, Phase::Open))
            .field("waiting", &state.waiting.len())
            .finish_non_exhaustive()
    }
}

/// One `send`, and its wait if it has to. That is none of the task's yet:
/// whoever has it makes it one.
///
/// It is polled only after [`Sending::at_once`] has seen its item, or has seen it
/// in the one before ([`Sending::into_item`]): that is where an item is checked
/// and copied.
pub(super) struct Sending<'a, 'r> {
    sender: &'a Sender<'r>,
    task: &'a Task<'r>,
    /// The item, until it is handed over or in the queue.
    item: Value<'r>,
    /// The place in the queue; 0 for none.
    place: u64,
}

impl<'a, 'r> Sending<'a, 'r> {
    pub(super) fn new(
        sender: &'a Sender<'r>,
        task: &'a Task<'r>,
        item: Value<'r>,
    ) -> Sending<'a, 'r> {
        Sending {
            sender,
            task,
            item,
            place: 0,
        }
    }

    /// Hands the item over if a read has asked for one. None if it has to be
    /// waited for: that nobody has asked, or for a signal, since only a wait
    /// can begin the unwinding of its task.
    ///
    /// It is the one way into the pipe, and so it checks the type and the
    /// region of the item.
    #[inline]
    pub(super) fn at_once(&mut self) -> Option<Result<(), Failure<'r>>> {
        let pipe = &*self.sender.0;
        if !matches!(pipe.state.borrow().phase, Phase::Open) {
            return match self.sender.refused(self.task) {
                Failure::Signal(_) => None,
                fault => Some(Err(fault)),
            };
        }
        if !pipe.item.fits(pipe.descs, &self.item) {
            return Some(Err(Failure::Fault(internal(
                "an item that is not of the stream's type",
            ))));
        }
        if !pipe.may_stay(self.task, &self.item) {
            match pipe.copy_in(self.take_item()) {
                Ok(copy) => self.item = copy,
                Err(fault) => return Some(Err(Failure::Fault(fault))),
            }
        }
        self.hand_over().then_some(Ok(()))
    }

    /// The item, for a `Sending` that takes the place of this one.
    pub(super) fn into_item(mut self) -> Value<'r> {
        self.take_item()
    }

    fn take_item(&mut self) -> Value<'r> {
        core::mem::replace(&mut self.item, Value::Void)
    }

    /// Gives the item to a read that has asked. Says whether there is one.
    #[inline]
    fn hand_over(&mut self) -> bool {
        let pipe = &*self.sender.0;
        let mut state = pipe.state.borrow_mut();
        let Asks::Asked = state.asks else {
            return false;
        };
        state.asks = Asks::Handed(self.take_item());
        let reader = state.reader.take();
        drop(state);
        if let Some(reader) = reader {
            reader.wake_by_ref();
            pipe.state.borrow_mut().reader.get_or_insert(reader);
        }
        true
    }
}

impl<'r> Future for Sending<'_, 'r> {
    type Output = Result<(), Failure<'r>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Failure<'r>>> {
        let this = self.get_mut();
        let pipe = &*this.sender.0;
        if this.place != 0 {
            let mut state = pipe.state.borrow_mut();
            if this.place <= state.taken {
                this.place = 0;
                return Poll::Ready(Ok(()));
            }
            if let Some(one) = state
                .at(this.place)
                .and_then(|at| state.waiting.get_mut(at))
            {
                one.waker.clone_from(cx.waker());
                return Poll::Pending;
            }
            // Its item was given back.
            this.place = 0;
            drop(state);
            return Poll::Ready(Err(this.sender.refused(this.task)));
        }
        if !matches!(pipe.state.borrow().phase, Phase::Open) {
            return Poll::Ready(Err(this.sender.refused(this.task)));
        }
        if this.hand_over() {
            return Poll::Ready(Ok(()));
        }
        let item = this.take_item();
        this.place = pipe.state.borrow_mut().queue_up(item, cx.waker());
        Poll::Pending
    }
}

impl Drop for Sending<'_, '_> {
    /// Takes the item back if nobody has it yet.
    fn drop(&mut self) {
        if self.place == 0 {
            return;
        }
        let mut state = self.sender.0.state.borrow_mut();
        let mine = state.at(self.place).and_then(|at| state.waiting.remove(at));
        // Outside the borrow: an item can hold a handle, which closes.
        drop(state);
        drop(mine);
    }
}
