//! The one reader of a stream.

use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::{Context, Poll};
use std::rc::Rc;
use std::time::Duration;

use super::node::{Node, read_before};
use super::{Read, Recorder, Task, drop_logged, held, internal, wait};
use crate::abi::{Completion, Failure, NativeCx, NativeFuture, Owned, Value};
use crate::signal::Pending;
use crate::task::Nap;

/// How many reads in a row may do without a wait.
const IN_A_ROW: u32 = 1_000;

/// Reads a stream, for a `for` or for Rust. Dropping it closes the stream: a
/// producer that is still at work is cancelled, and the reader does not wait
/// for its end (§16.1(4); this module's notes).
pub struct Reader<'r>(Rc<Core<'r>>);

/// What a [`Reader`] shares with the waits of its reads, which borrow nothing
/// of it.
struct Core<'r> {
    state: RefCell<State<'r>>,
    /// The reader was dropped while a source was asked for an item.
    closed: Cell<bool>,
}

struct State<'r> {
    node: Node<'r>,
    /// What a wait of [`Reader::next`] has got, until that is called again.
    got: Option<Option<Value<'r>>>,
    /// The items read since a read has last waited.
    in_a_row: u32,
    nap: Option<Nap>,
    recorder: Option<Rc<dyn Recorder>>,
}

/// What the next read of a `for` is ([`Reader::next`]).
pub enum Next<'r> {
    /// An item, which can be `null`.
    Item(Value<'r>),
    /// There are no more.
    End,
    /// The stream has ended with this, which the `for` throws.
    Failed(Failure<'r>),
    /// There is nothing yet. The future is not a wait of the task: whoever
    /// suspends the frame makes it one ([`Task::wait`]). It borrows nothing of
    /// the reader. It yields [`Value::Void`], and the reader is asked again
    /// then, or the failure with which the stream ends.
    Wait(NativeFuture<'r>),
}

impl<'r> Reader<'r> {
    /// Opens `stream`, of which it takes one count. It neither fails nor waits,
    /// and starts nothing. If the stream was read or passed on before, the
    /// first read has the fault `internal` (*interim*).
    pub fn open(stream: Owned<'r>) -> Reader<'r> {
        let unread = held::take(&stream);
        Reader::of(unread.map_or_else(|| Node::Fails(read_before()), |unread| unread.node))
    }

    /// A reader of what no object has any more.
    pub(super) fn of(node: Node<'r>) -> Reader<'r> {
        Reader(Rc::new(Core {
            state: RefCell::new(State {
                node,
                got: None,
                in_a_row: 0,
                nap: None,
                recorder: None,
            }),
            closed: Cell::new(false),
        }))
    }

    /// Asks for the next item, for `task`: the one that reads, and in whose turn
    /// a producer starts if it has not. `None` is the end, and every read after
    /// that or after a failure gives it again.
    ///
    /// It is for futures that become a wait of the task as a whole, those of a
    /// native or a wait that has more than one end: no signal is delivered
    /// here. A read can be given up. What came meanwhile is for the next one.
    ///
    /// After 1,000 reads in a row that had no need to wait it suspends the
    /// task once (*interim*), so that a loop over a source which always has
    /// something lets others run and hears of signals.
    pub fn poll_next(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        self.0.poll(task, cx)
    }

    /// The next item, for a turn's body or a [`Producer`](super::Producer) in
    /// Rust. If it has to wait, that is a wait of `task`, at which a signal is
    /// delivered; nothing starts under a signal that is due. A future that is
    /// dropped before its end has read nothing.
    pub async fn read(&mut self, task: &Task<'r>) -> Read<'r> {
        if let Some(read) = self.0.ready(task) {
            return read;
        }
        wait(task, poll_fn(|cx| self.0.poll(task, cx))).await
    }

    /// One step of a `for`: an item if there is one, or how to wait for it.
    pub fn next(&mut self, cx: &mut NativeCx<'_, 'r>) -> Next<'r> {
        let Some(task) = cx.task() else {
            return Next::Failed(Failure::Fault(internal("a stream is read by no task")));
        };
        match self.0.ready(task) {
            Some(Ok(Some(item))) => Next::Item(item),
            Some(Ok(None)) => Next::End,
            Some(Err(failure)) => Next::Failed(failure),
            None => {
                let (core, task) = (self.0.clone(), task.clone());
                Next::Wait(Box::pin(poll_fn(move |cx| core.ask(&task, cx))))
            }
        }
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        self.0.closed.set(true);
        self.0.close();
    }
}

impl fmt::Debug for Reader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let over = self.0.state.try_borrow().map(|s| match s.node {
            Node::Over => s.got.is_none(),
            _ => false,
        });
        f.debug_struct("Reader")
            .field("over", &over.unwrap_or(false))
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Next::Item(v) => f.debug_tuple("Item").field(v).finish(),
            Next::End => f.write_str("End"),
            Next::Failed(x) => f.debug_tuple("Failed").field(x).finish(),
            Next::Wait(_) => f.write_str("Wait(..)"),
        }
    }
}

impl<'r> Core<'r> {
    /// What can be read at once. None if the read has to be a wait: also if
    /// there is a signal for the task to hear of there.
    fn ready(&self, task: &Task<'r>) -> Option<Read<'r>> {
        let mut state = self.state.borrow_mut();
        if state.got.is_some() {
            return state.got.take().map(Ok);
        }
        if state.in_a_row >= IN_A_ROW || matches!(task.0.node.state(), Pending::Due) {
            return None;
        }
        let read = state.node.ready();
        if let Some(Ok(Some(_))) = read {
            state.in_a_row += 1;
        }
        read
    }

    fn poll(&self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        let mut state = self.state.borrow_mut();
        let polled = state.poll(task, cx);
        drop(state);
        if self.closed.get() {
            self.close();
        }
        polled
    }

    /// The wait of [`Reader::next`], which leaves an item with the reader.
    fn ask(&self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        self.poll(task, cx).map(|read| match read {
            Ok(got) => {
                self.state.borrow_mut().got = Some(got);
                Completion::Ready(Value::Void)
            }
            Err(failure) => Completion::Failed(failure),
        })
    }

    /// Drops all that is left, unless it is in use just now.
    fn close(&self) {
        let Ok(mut state) = self.state.try_borrow_mut() else {
            return;
        };
        let left = (
            core::mem::replace(&mut state.node, Node::Over),
            state.got.take(),
        );
        let recorder = state.recorder.take();
        drop(state);
        match recorder {
            Some(recorder) => drop_logged(&*recorder, left),
            // Nobody has read it yet.
            None => drop(left),
        }
    }
}

impl<'r> State<'r> {
    fn poll(&mut self, task: &Task<'r>, cx: &mut Context<'_>) -> Poll<Read<'r>> {
        if self.got.is_some() {
            return Poll::Ready(self.got.take().map_or(Ok(None), Ok));
        }
        if self.recorder.is_none() {
            self.recorder = Some(task.recorder().clone());
        }
        if self.in_a_row >= IN_A_ROW {
            let nap = self.nap.get_or_insert_with(|| task.sleep(Duration::ZERO));
            if Pin::new(nap).poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.nap = None;
            self.in_a_row = 0;
        }
        let polled = self.node.poll(task, cx);
        match polled {
            Poll::Pending => self.in_a_row = 0,
            Poll::Ready(Ok(Some(_))) => self.in_a_row += 1,
            Poll::Ready(_) => {}
        }
        polled
    }
}
