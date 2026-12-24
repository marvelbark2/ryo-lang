//! The waits of a task: how a future is polled so that a signal can take its
//! place, and what a slow check does.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::rc::Rc;
use std::time::Duration;

use super::{Recorder, Task, caught, drop_logged};
use crate::abi::{Completion, Failure, Fault, HeldFuture, NativeFuture, SignalKind, Value};
use crate::signal::node::{Link, Node};
use crate::signal::{Budget, CheckMode, Sleep, Slow};

/// The place of a wait among the live ones of its task. Dropping it leaves
/// that place.
pub(crate) struct Place {
    pub(crate) node: Rc<Node>,
    id: u32,
}

impl Place {
    pub(crate) fn new(node: &Rc<Node>) -> Place {
        let id = node.begin_wait();
        if let Some(probe) = &node.turn.probe {
            probe.wait_made(node);
        }
        Place {
            id,
            node: node.clone(),
        }
    }

    fn is_innermost(&self) -> bool {
        self.node.is_innermost(self.id)
    }

    pub(crate) fn end(&self) {
        self.node.end_wait(self.id);
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.node.drop_wait(self.id);
    }
}

/// What a wait yields: it can say that the wait failed, and whether it did so
/// with a signal.
trait Yields<'r> {
    fn failed(failure: Failure<'r>) -> Self;
    fn signal(&self) -> Option<SignalKind>;
}

impl<'r> Yields<'r> for Completion<'r> {
    fn failed(failure: Failure<'r>) -> Self {
        Completion::Failed(failure)
    }

    fn signal(&self) -> Option<SignalKind> {
        match self {
            Completion::Failed(Failure::Signal(kind)) => Some(*kind),
            _ => None,
        }
    }
}

impl<'r, T> Yields<'r> for Result<T, Failure<'r>> {
    fn failed(failure: Failure<'r>) -> Self {
        Err(failure)
    }

    fn signal(&self) -> Option<SignalKind> {
        match self {
            Err(Failure::Signal(kind)) => Some(*kind),
            _ => None,
        }
    }
}

/// A future of a native, a plan or a yield, at which a signal is delivered.
struct Wait<'r, F> {
    place: Place,
    future: Option<F>,
    recorder: Rc<dyn Recorder>,
    begun: bool,
    /// Somebody has read the clock and the flags for it already.
    looked: bool,
    /// It fails with a signal that is due. The yield of a check that holds
    /// signals back does not.
    delivers: bool,
    _region: core::marker::PhantomData<&'r ()>,
}

impl<'r, F> Wait<'r, F> {
    fn new(task: &Task<'r>, future: F, delivers: bool) -> Wait<'r, F> {
        Wait {
            place: Place::new(&task.0.node),
            future: Some(future),
            recorder: task.0.turn.recorder.clone(),
            begun: false,
            looked: false,
            delivers,
            _region: core::marker::PhantomData,
        }
    }

    /// Drops the future, which cancels what it had in flight. A panic of its
    /// `Drop` is logged: the task has a failure already.
    fn give_up(&mut self) {
        drop_logged(&*self.recorder, self.future.take());
    }
}

impl<'r, F> Future for Wait<'r, F>
where
    F: Future + Unpin,
    F::Output: Yields<'r>,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let this = self.get_mut();
        // Of the waits that one suspension makes, a test counts the innermost.
        let begins = !std::mem::replace(&mut this.begun, true) && this.place.is_innermost();
        if begins {
            if let Some(probe) = &this.place.node.turn.probe {
                probe.wait_begins(&this.place.node);
            }
            // The deadline may have passed since the worker last looked.
            if !this.looked {
                this.place.node.look();
            }
        }
        if this.delivers
            && this.place.is_innermost()
            && let Some(kind) = this.place.node.due()
        {
            this.place.node.deliver(kind);
            this.give_up();
            this.place.end();
            return Poll::Ready(F::Output::failed(Failure::Signal(kind)));
        }
        let future = this.future.as_mut().expect("a wait polled after its end");
        match caught(|| Pin::new(future).poll(cx)) {
            Ok(Poll::Pending) => {
                let node = &this.place.node;
                if this.place.is_innermost() {
                    node.set_waker(cx.waker());
                    // One may have become due during the poll, when nobody was
                    // there to be woken.
                    if this.delivers && node.due().is_some() {
                        cx.waker().wake_by_ref();
                    }
                }
                if begins && let Some(probe) = &node.turn.probe {
                    probe.wait_suspends(node);
                }
                Poll::Pending
            }
            Ok(Poll::Ready(yielded)) => {
                if let Some(kind) = yielded.signal() {
                    this.place.node.begin_unwinding(kind, None);
                }
                this.give_up();
                this.place.end();
                Poll::Ready(yielded)
            }
            Err(fault) => {
                this.give_up();
                this.place.end();
                Poll::Ready(F::Output::failed(Failure::Fault(fault)))
            }
        }
    }
}

/// A future of the embedder's, at which a signal is delivered
/// ([`Task::until_signal`]).
struct UntilSignal<F> {
    node: Rc<Node>,
    recorder: Rc<dyn Recorder>,
    place: Option<Place>,
    future: Option<Pin<Box<F>>>,
    begun: bool,
}

impl<F: Future> Future for UntilSignal<F> {
    type Output = Result<F::Output, SignalKind>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let begins = !std::mem::replace(&mut this.begun, true);
        if begins {
            if let Some(probe) = &this.node.turn.probe {
                probe.wait_begins(&this.node);
            }
            this.node.look();
        }
        let delivers = match &this.place {
            Some(p) if this.node.is_live(p.id) => p.is_innermost(),
            _ => this.node.has_no_wait(),
        };
        if delivers && let Some(kind) = this.node.due() {
            this.node.deliver(kind);
            drop_logged(&*this.recorder, this.future.take());
            match this.place.take() {
                Some(place) => place.end(),
                None => this.node.refill(),
            }
            return Poll::Ready(Err(kind));
        }
        let before = this.node.waits_made();
        let future = this.future.as_mut().expect("a wait polled after its end");
        match future.as_mut().poll(cx) {
            Poll::Ready(v) => {
                drop_logged(&*this.recorder, this.future.take());
                if let Some(place) = this.place.take() {
                    place.end();
                }
                Poll::Ready(Ok(v))
            }
            Poll::Pending => {
                // The waits that the poll has made are inside this one, so it
                // takes its place behind them.
                let stays = this.node.waits_made() == before
                    && this.place.as_ref().is_some_and(|p| this.node.is_live(p.id));
                if !stays {
                    this.place = None;
                    this.place = Some(Place::new(&this.node));
                }
                if this.place.as_ref().is_some_and(Place::is_innermost) {
                    this.node.set_waker(cx.waker());
                    if this.node.due().is_some() {
                        cx.waker().wake_by_ref();
                    }
                }
                if begins && let Some(probe) = &this.node.turn.probe {
                    probe.wait_suspends(&this.node);
                }
                Poll::Pending
            }
        }
    }
}

/// Is ready at its second poll, behind all that is ready at its first, also
/// in the worker's other turns.
struct YieldNow<'r> {
    link: Rc<Link>,
    yielded: bool,
    _region: core::marker::PhantomData<&'r ()>,
}

impl<'r> Future for YieldNow<'r> {
    type Output = Completion<'r>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        if std::mem::replace(&mut self.yielded, true) {
            return Poll::Ready(Completion::Ready(Value::Void));
        }
        self.link.has_yielded();
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// The future of [`Task::sleep`]: it suspends its task at least once, however
/// short the time.
#[derive(Debug)]
#[must_use = "a future does nothing unless it is polled"]
pub struct Nap {
    sleep: Sleep,
    link: Rc<Link>,
    begun: bool,
}

impl Future for Nap {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let over = Pin::new(&mut this.sleep).poll(cx);
        if !std::mem::replace(&mut this.begun, true) && over.is_ready() {
            this.link.has_yielded();
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        over
    }
}

/// What the back end does after a slow check ([`Task::slow_check`]).
pub enum Checked<'r> {
    /// It goes on.
    GoOn,
    /// The check fails with this signal, and the task unwinds.
    Fail(SignalKind),
    /// It suspends the task until this future is ready: the task's turn has
    /// come again if it yields [`Value::Void`], and the check fails if it
    /// yields a failure. The future is a wait already; it is not given to
    /// [`Task::wait`].
    Wait(NativeFuture<'r>),
}

impl fmt::Debug for Checked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Checked::GoOn => f.write_str("GoOn"),
            Checked::Fail(kind) => f.debug_tuple("Fail").field(kind).finish(),
            Checked::Wait(_) => f.write_str("Wait(..)"),
        }
    }
}

impl<'r> Task<'r> {
    /// Makes `future` a wait of this task, at which a signal is delivered.
    /// **Whatever makes Ryo code wait goes through this**, each time that a
    /// frame suspends: the back end wraps the future of the native, the plan
    /// or the reader that its innermost frame waits for, and then that of
    /// each native around it, from the inside out.
    ///
    /// A signal is delivered at one of a task's waits, the innermost, which is
    /// the first that was made since the task last ran. Each of its polls asks
    /// for a due signal before it polls `future`, so a signal comes before a
    /// result that is there at the same time, and nothing is begun under one
    /// (*interim*). Then `future` is dropped, which cancels what was in flight,
    /// and the wait yields the signal as its failure: the innermost frame
    /// fails, and deferred code runs from there outwards.
    ///
    /// After a wait has ended, the waits further out cannot deliver before the
    /// task has suspended again, because its result may belong to frames with
    /// deferred code. A native whose future awaits a function value therefore
    /// resumes that call first, before any wait of its own.
    ///
    /// A wait that is not needed is dropped. One that is leaked before it has
    /// ended keeps its place, and no signal is delivered in its stead before
    /// another wait of the task has ended.
    ///
    /// If a poll panics, the wait fails with the fault `internal`.
    pub fn wait(&self, future: NativeFuture<'r>) -> NativeFuture<'r> {
        Box::pin(Wait::new(self, future, true))
    }

    /// [`Task::wait`] for the future of a savepoint
    /// ([`crate::abi::HeldStep::Waiting`]).
    pub fn wait_held<T: 'r>(&self, future: HeldFuture<'r, T>) -> HeldFuture<'r, T> {
        Box::pin(Wait::new(self, future, true))
    }

    /// Awaits a future of the embedder's own in the turn's body, unless a
    /// signal is due, now or later: then the future is dropped, the task
    /// unwinds, and the body ends with that signal once it has tidied up. It
    /// may hold a call of Ryo code ([`Task::call`]): the signal then goes to
    /// the frames in it first. It takes one allocation.
    pub fn until_signal<F: Future>(
        &self,
        future: F,
    ) -> impl Future<Output = Result<F::Output, SignalKind>> + use<'r, F> {
        UntilSignal {
            node: self.0.node.clone(),
            recorder: self.0.turn.recorder.clone(),
            place: None,
            future: Some(Box::pin(future)),
            begun: false,
        }
    }

    /// The slow path of `signal_check`: what the back end does when
    /// [`Budget::step`] says that the check is slow. `suspending` says
    /// whether the function can wait, and `mode` whether the check delivers.
    ///
    /// It takes in what other threads have raised, looks whether the deadline
    /// has passed, and stores the word that [`Budget::slow`] gives.
    ///
    /// A task that misses the limit of a signal is dropped where it waits. A
    /// function that cannot wait never gets there, and its loop would hold up
    /// the worker for good. So its checks that deliver fail once the limit has
    /// passed, with the signal by which the task unwinds, or by which the one
    /// around it does (*interim*). In a continuation turn the limits of the turn
    /// that has the region count as well while the body of that runs, and those
    /// of the turns around it: at these it would be dropped too. No check fails
    /// so while the task commits. The word is left spent then, so that the next
    /// loop of such a function ends as soon.
    pub fn slow_check(&self, suspending: bool, mode: CheckMode) -> Checked<'r> {
        let node = &self.0.node;
        if let Some(probe) = &node.turn.probe {
            probe.slow_check(node);
        }
        node.look();
        let (word, what) = Budget::slow(node.turn.steps, suspending, mode, node.state());
        node.words.budget.set(word);
        if (what, mode) == (Slow::GoOn, CheckMode::Deliver)
            && let Some(kind) = node.out_of_time()
        {
            node.words.budget.set(word.spend());
            node.begin_unwinding(kind, None);
            return Checked::Fail(kind);
        }
        match (what, node.due()) {
            (Slow::Deliver, Some(kind)) => {
                node.deliver(kind);
                Checked::Fail(kind)
            }
            (Slow::Deliver | Slow::GoOn, _) => Checked::GoOn,
            (Slow::Yield, _) => {
                let next = YieldNow {
                    link: node.turn.link.clone(),
                    yielded: false,
                    _region: core::marker::PhantomData,
                };
                let mut wait = Wait::new(self, next, mode == CheckMode::Deliver);
                // It has been looked for a signal just now.
                wait.looked = true;
                Checked::Wait(Box::pin(wait))
            }
        }
    }

    /// A future that ends when the time `d` has passed by the runtime's
    /// monotonic source. It suspends the task at least once, so that a `d` of
    /// zero lets the others run.
    pub fn sleep(&self, d: Duration) -> Nap {
        Nap {
            sleep: Sleep::lasting(self.0.node.turn.source.clone(), d),
            link: self.0.node.turn.link.clone(),
            begun: false,
        }
    }
}

/// The fault of a call that needs a task and has none.
pub(crate) fn no_task() -> Fault {
    Fault::internal("the host runs no task")
}
