//! A turn as one future: how it is started, what runs in it, and how it ends.

use core::any::Any;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::{Context, Poll};
use std::panic::resume_unwind;
use std::rc::Rc;
use std::time::Duration;

use super::contexts::Tables;
use super::drive::{Drive, Driven, Role};
use super::effects::{Boxed, EffectsCell, in_use};
use super::host::Services;
use super::ready::Waiting;
use super::runtime::Runtime;
use super::{Ending, Recorder, Task, TurnData, caught, log_fault};
use crate::abi::{Failure, Fault, Owned, PlainEffects, SignalKind, Value};
use crate::handle::HandleTable;
use crate::region::Region;
use crate::signal::node::{Link, Node, TurnState};
use crate::signal::{Canceller, Signals};

/// What a turn is (§11.3): the rows of the table there.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TurnKind {
    /// A request.
    Request,
    /// The handler of a socket until it first waits for messages.
    SocketOpening,
    /// One message of a socket.
    SocketMessage,
    /// The handler of a socket once its messages are over.
    SocketClosing,
    /// One attempt of a job or an event handler.
    JobAttempt,
    /// A test.
    Test,
    /// Work that goes on beside the turn that started it, or after it.
    Continuation,
}

/// How a turn has ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TurnEnd<T> {
    /// Its body gave this.
    Value(T),
    /// Its body failed.
    Failed(TurnFailure),
    /// Its body had not ended by the limit of a signal. What was left then was
    /// dropped, and the region after that; commits that were under way have
    /// ended before ([`crate::signal`]). Which signal it was stays readable
    /// ([`Turn::signals`]).
    Abandoned,
}

/// What is left of a failure when the turn's region has ended. A body that
/// needs more of an error than its type reads it before it ends.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TurnFailure {
    /// An error of the type of this name.
    Error(Box<str>),
    /// A fault.
    Fault(Fault),
    /// A signal.
    Signal(SignalKind),
}

impl TurnFailure {
    pub(crate) fn of(failure: &Failure<'_>) -> TurnFailure {
        match failure {
            Failure::Error(e) => TurnFailure::Error(e.val().desc().name().into()),
            Failure::Fault(f) => TurnFailure::Fault(f.clone()),
            Failure::Signal(kind) => TurnFailure::Signal(*kind),
        }
    }
}

/// A turn that has not begun ([`Runtime::turn`], [`Task::inner_turn`]).
#[must_use]
pub struct TurnBuilder {
    runtime: Runtime,
    node: Rc<Node>,
    kind: TurnKind,
    timeout: Option<Duration>,
    recorder: Rc<dyn Recorder>,
    services: Vec<Rc<dyn Any>>,
    then: Rc<Services>,
}

impl TurnBuilder {
    pub(crate) fn new(runtime: &Runtime, kind: TurnKind, outer: Option<&Task<'_>>) -> TurnBuilder {
        let shared = &runtime.0;
        let label = match (&shared.probe, outer) {
            (None, _) => String::new(),
            (Some(_), Some(outer)) => outer.next_label('/'),
            (Some(_), None) => {
                let number = shared.turns.get() + 1;
                shared.turns.set(number);
                number.to_string()
            }
        };
        let state = turn_state(runtime, Rc::new(Link::new()), label, None);
        TurnBuilder {
            node: Node::of_turn(state, outer.map(|o| o.0.node.clone())),
            runtime: runtime.clone(),
            kind,
            timeout: None,
            recorder: outer.map_or_else(|| shared.recorder.clone(), |o| o.0.turn.recorder.clone()),
            services: Vec::new(),
            then: outer.map_or_else(|| shared.services.clone(), |o| o.0.turn.services.clone()),
        }
    }

    /// The turn's deadline: `timeout` after [`TurnBuilder::run`] is called.
    /// Without this it has none.
    pub fn timeout(mut self, timeout: Duration) -> TurnBuilder {
        self.timeout = Some(timeout);
        self
    }

    /// Its recorder.
    pub fn recorder(mut self, recorder: Rc<dyn Recorder>) -> TurnBuilder {
        self.recorder = recorder;
        self
    }

    /// Something that the turn carries, found by its Rust type
    /// ([`crate::abi::NativeCx::service`]).
    pub fn service<T: Any>(mut self, service: T) -> TurnBuilder {
        self.services.push(Rc::new(service));
        self
    }

    /// The turn's signals, for whoever stops it from outside.
    pub fn signals(&self) -> Signals {
        Signals::of(&self.node)
    }

    /// Makes the turn's future, which does nothing before it is polled.
    ///
    /// `body` is given the turn's first task. It calls function values
    /// ([`Task::call`]), awaits futures of its own by [`Task::until_signal`],
    /// commits, and starts continuation turns. The future is ready once these
    /// are over as well.
    ///
    /// They are cancelled when the turn is stopped, in what is left of its time
    /// (*interim*): at the end of a body that a signal has stopped, and also if
    /// it ended well with a cancellation pending, or if one is raised after
    /// that. What stops a turn around this one does the same. The deadline of
    /// this turn is for its body alone.
    ///
    /// A body that misses the limit of a signal is dropped, and all that runs
    /// beside it too, but for commits: the future is ready when the last of
    /// these is over, with [`TurnEnd::Abandoned`].
    ///
    /// The region is made, used and dropped inside the future. `counts` are
    /// counts of a region that outlives it, which the body gets as counts of
    /// its own region's lifetime: a turn inside another is given what it needs
    /// of the outer region so, a function value with a handle too, which could
    /// not be copied. A turn that stands alone takes none, and its future is
    /// `'static` if the body is. What must outlast the region goes through
    /// [`crate::rc::copy_out`].
    ///
    /// ```
    /// use std::rc::Rc;
    /// use ryo_rt::task::{Task, TurnEnd, TurnKind, testing::Sim};
    ///
    /// let sim = Sim::new(Rc::default());
    /// let turn = sim.runtime().turn(TurnKind::Test).run([], async |task: Task<'_>, []| {
    ///     task.with_cx(|cx| assert!(cx.task().is_some()));
    ///     Ok(1)
    /// });
    /// assert_eq!(sim.block_on(turn), TurnEnd::Value(1));
    /// ```
    ///
    /// Nothing of the region gets out:
    ///
    /// ```compile_fail
    /// # use std::rc::Rc;
    /// # use ryo_rt::task::{Task, TurnKind, testing::Sim};
    /// # let sim = Sim::new(Rc::default());
    /// let turn = sim.runtime().turn(TurnKind::Test).run([], async |task: Task<'_>, []| {
    ///     Ok(task.region())
    /// });
    /// ```
    pub fn run<'a, const N: usize, T, F>(self, counts: [Owned<'a>; N], body: F) -> Turn<'a, T>
    where
        T: 'a,
        F: for<'r> AsyncFnOnce(Task<'r>, [Owned<'r>; N]) -> Result<T, Failure<'r>> + 'a,
    {
        if let Some(timeout) = self.timeout {
            let now = self.node.turn.source.moment();
            self.node.set_deadline(Some(now.after(timeout)));
        }
        Turn {
            signals: self.signals(),
            future: Box::pin(run(self, counts, body)),
        }
    }
}

impl fmt::Debug for TurnBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnBuilder")
            .field("kind", &self.kind)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// `owner` is the first task of the turn whose region a continuation turn uses.
fn turn_state(
    runtime: &Runtime,
    link: Rc<Link>,
    label: String,
    owner: Option<Rc<Node>>,
) -> Rc<TurnState> {
    let shared = &runtime.0;
    Rc::new(TurnState::new(
        shared.source.clone(),
        shared.grace,
        shared.steps,
        link,
        shared.probe.clone(),
        label,
        owner,
    ))
}

/// A turn that runs: a future on its worker. Dropping it drops everything in
/// it, and then its region.
#[must_use = "a turn does nothing unless it is polled"]
pub struct Turn<'a, T> {
    signals: Signals,
    future: Pin<Box<dyn Future<Output = TurnEnd<T>> + 'a>>,
}

impl<T> Turn<'_, T> {
    /// The turn's signals. They stay readable when it has ended. Once its body
    /// has, a cancellation raised here goes to the continuation turns that
    /// still run, and the other signals to nobody.
    pub fn signals(&self) -> &Signals {
        &self.signals
    }

    /// A handle by which another thread can cancel the turn, for as long as
    /// its future lasts: with the body, or after it with the continuation turns
    /// that still run.
    pub fn canceller(&self) -> Canceller {
        self.signals.canceller()
    }
}

impl<T> Future for Turn<'_, T> {
    type Output = TurnEnd<T>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<TurnEnd<T>> {
        self.future.as_mut().poll(cx)
    }
}

impl<T> fmt::Debug for Turn<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Turn")
            .field("signals", &self.signals)
            .finish_non_exhaustive()
    }
}

/// While it lives, the task around the turn runs it: its signals go to the
/// turn.
struct Hosted(Rc<Node>);

impl Drop for Hosted {
    fn drop(&mut self) {
        Node::unhost(&self.0);
    }
}

/// Closes the handles that are left in the region of a turn when that is over,
/// however it ends; one that panics then is logged.
///
/// The region ends after this, and stays where it is until then: what a handle
/// holds can have a [`Task`], and use that and its region while it is dropped.
struct Closed<'a> {
    region: &'a Region,
    recorder: Rc<dyn Recorder>,
}

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        let close = || {
            if let Some(panic) = HandleTable::close_all(&self.region.inner().handles) {
                resume_unwind(panic);
            }
        };
        // Until none is left: what a handle has thrown can panic when it is
        // dropped, and then some of the others are still open.
        while let Err(fault) = caught(close) {
            log_fault(&*self.recorder, fault);
        }
    }
}

/// Drops the tasks before the region that they use, whatever ends the
/// future.
struct Cleared<'a, 'r>(&'a Drive<'r>);

impl Drop for Cleared<'_, '_> {
    fn drop(&mut self) {
        self.0.clear();
    }
}

async fn run<const N: usize, T, F>(turn: TurnBuilder, counts: [Owned<'_>; N], body: F) -> TurnEnd<T>
where
    F: for<'r> AsyncFnOnce(Task<'r>, [Owned<'r>; N]) -> Result<T, Failure<'r>>,
{
    Node::host(&turn.node);
    let _hosted = Hosted(turn.node.clone());
    let descs = turn.runtime.0.descs.clone();
    // Declared before the region, so dropped after it.
    let backend = turn.runtime.0.backend.clone();
    let region = Region::new();
    let _closed = Closed {
        region: &region,
        recorder: turn.recorder.clone(),
    };
    let given: RefCell<Option<T>> = RefCell::new(None);
    let drive = Rc::new(Drive::new(
        turn.runtime,
        &*backend,
        &region,
        &descs,
        turn.recorder.clone(),
        turn.node.clone(),
    ));
    let _cleared = Cleared(&drive);
    let task = Task::new(
        turn.node,
        drive.clone(),
        Rc::new(TurnData {
            kind: Cell::new(turn.kind),
            recorder: turn.recorder,
            services: Rc::new(Services {
                own: turn.services,
                then: Some(turn.then),
            }),
        }),
        EffectsCell::of_turn(Box::new(PlainEffects::new())),
        Tables::new(Rc::default()),
    );
    let (first, given_ref) = (task.clone(), &given);
    let future = Box::pin(async move {
        let value = body(first, counts).await?;
        given_ref.replace(Some(value));
        Ok(Value::Void)
    });
    drive.spawn(task, Role::Body, future);
    // A task whose own time is over starts no other work.
    if let Some(kind) = drive.root.around().and_then(|outer| outer.is_late()) {
        drive.root.ends_now(kind);
    }
    match poll_fn(|cx| drive.poll(cx)).await {
        Driven::Ended(Ok(())) => TurnEnd::Value(given.take().expect("the body has left its value")),
        Driven::Ended(Err(failure)) => TurnEnd::Failed(failure),
        Driven::Abandoned => TurnEnd::Abandoned,
    }
}

// ── Continuation turns ─────────────────────────────────────────────────────

/// What is known of a continuation turn outside it.
pub(crate) struct Started {
    /// Of its first task.
    pub(crate) node: Rc<Node>,
    /// Its number among the continuation turns of the region.
    pub(crate) number: Cell<u64>,
    ending: Cell<Option<Ending>>,
    waiting: RefCell<Waiting>,
}

impl Started {
    pub(crate) fn has_ended(&self, ending: Ending) {
        if self.ending.get().is_none() {
            self.ending.set(Some(ending));
            let waiting = self.waiting.borrow_mut().take();
            for waker in waiting {
                waker.wake();
            }
        }
    }
}

/// A continuation turn, for whoever started it. Dropping this changes nothing
/// for the turn.
#[derive(Clone)]
pub struct Continuation(pub(crate) Rc<Started>);

impl Continuation {
    /// The turn's signals.
    pub fn signals(&self) -> Signals {
        Signals::of(&self.0.node)
    }

    /// Cancels the turn, which has the grace period to unwind; a commit that is
    /// under way comes to its end first ([`crate::signal`]). When the turn has
    /// ended, those that it has started are cancelled too, in what is left of
    /// that (*interim*). A turn that has ended before is not changed by this,
    /// and nor are they.
    pub fn cancel(&self) {
        self.signals().raise(SignalKind::Cancel);
    }

    /// How the turn has ended, if it has. An error or a fault has been logged
    /// then ([`Recorder::failure_logged`]).
    pub fn ending(&self) -> Option<Ending> {
        self.0.ending.get()
    }

    /// Ends when the turn has, and says how.
    pub fn ended(&self) -> impl Future<Output = Ending> + use<> {
        Ended {
            started: self.0.clone(),
            place: None,
        }
    }
}

/// The future of [`Continuation::ended`].
struct Ended {
    started: Rc<Started>,
    /// Its place among those who wait for the turn.
    place: Option<u64>,
}

impl Future for Ended {
    type Output = Ending;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Ending> {
        let this = self.get_mut();
        match this.started.ending.get() {
            Some(ending) => Poll::Ready(ending),
            None => {
                let mut waiting = this.started.waiting.borrow_mut();
                waiting.enter(&mut this.place, cx.waker());
                Poll::Pending
            }
        }
    }
}

impl Drop for Ended {
    fn drop(&mut self) {
        self.started.waiting.borrow_mut().leave(self.place);
    }
}

impl fmt::Debug for Continuation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Continuation")
            .field("ending", &self.ending())
            .field("signals", &self.0.node)
            .finish()
    }
}

/// A continuation turn that has not begun ([`Task::continuation`]).
#[must_use]
pub struct ContinuationBuilder<'r> {
    creator: Task<'r>,
    timeout: Option<Duration>,
    recorder: Rc<dyn Recorder>,
    services: Vec<Rc<dyn Any>>,
    effects: Boxed<'r>,
}

impl<'r> ContinuationBuilder<'r> {
    /// Its deadline: `timeout` after it is started. Without this it has none.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// The effects that it holds back; [`PlainEffects`] without this.
    pub fn effects(mut self, effects: Boxed<'r>) -> Self {
        self.effects = effects;
        self
    }

    /// Its recorder; its creator's without this.
    pub fn recorder(mut self, recorder: Rc<dyn Recorder>) -> Self {
        self.recorder = recorder;
        self
    }

    /// Something that it carries in place of what its creator's turn has of
    /// this Rust type ([`crate::abi::NativeCx::service`]): a transaction or a
    /// snapshot of its own (§19.2). Everything else it has from there. One that
    /// is to be without a service is given a value of its type that says so.
    pub fn service<T: Any>(mut self, service: T) -> Self {
        self.services.push(Rc::new(service));
        self
    }

    /// Starts it with a Rust future. It is ready at once and runs beside its
    /// creator, in the same region, with a copy of the contexts that its
    /// creator's table holds now (§11.3(2)); one that is still being computed
    /// is not among them.
    ///
    /// If the creator's turn is stopped, as when deferred code starts this one,
    /// it is cancelled from the beginning and has the time that is left to that
    /// turn (*interim*): it ends at its first wait or check.
    ///
    /// What the turn records is for `body` to take at its end.
    pub fn start<F>(self, body: impl FnOnce(Task<'r>) -> F) -> Continuation
    where
        F: Future<Output = Result<(), Failure<'r>>> + 'r,
    {
        let creator = &self.creator.0;
        let drive = &creator.drive;
        let label = match &drive.runtime.0.probe {
            Some(_) => self.creator.next_label('+'),
            None => String::new(),
        };
        let link = creator.node.turn.link.clone();
        let state = turn_state(&drive.runtime, link, label, Some(drive.root.clone()));
        let deadline = self.timeout.map(|t| state.source.moment().after(t));
        let node = Node::of_turn(state, None);
        node.set_deadline(deadline);
        let started = Rc::new(Started {
            node: node.clone(),
            number: Cell::new(0),
            ending: Cell::new(None),
            waiting: RefCell::default(),
        });
        let task = Task::new(
            node,
            drive.clone(),
            Rc::new(TurnData {
                kind: Cell::new(TurnKind::Continuation),
                recorder: self.recorder,
                services: creator.turn.services.with(self.services),
            }),
            EffectsCell::of_turn(self.effects),
            Tables::new(Rc::new(creator.contexts.borrow().now().copy())),
        );
        let work = body(task.clone());
        let future = Box::pin(async move { work.await.map(|()| Value::Void) });
        drive.spawn_turn(task, &started, future, &creator.node);
        Continuation(started)
    }

    /// Starts it with a call of `function` with `args`.
    pub fn call(self, function: Owned<'r>, args: Vec<Value<'r>>) -> Continuation {
        self.start(|task| async move { task.call(&function, args).await.map(|_| ()) })
    }
}

impl fmt::Debug for ContinuationBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContinuationBuilder")
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

fn in_a_branch() -> Fault {
    Fault::internal("a branch goes over to another turn")
}

impl<'r> Task<'r> {
    /// A turn that runs inside this task, with a region of its own that ends
    /// before this one: a message of a socket. The native that serves the
    /// socket polls its future as a part of its own.
    ///
    /// Until it ends, a signal of this task is delivered to it instead, and
    /// what it takes to unwind counts for both. Then the signal is this task's
    /// again. The new turn has this turn's services and recorder unless it is
    /// given others, counts on from this task's depth (*interim*), and starts
    /// with nothing held (§11.3(3)) and none of the values that blocks have set
    /// ([`Task::with_value`]).
    pub fn inner_turn(&self, kind: TurnKind) -> TurnBuilder {
        TurnBuilder::new(&self.0.drive.runtime, kind, Some(self))
    }

    /// A continuation turn, which runs beside this task and can go on when it
    /// has ended (§11.3(2)). Neither the deadline nor the signals and effects
    /// of this turn are its, nor what a block sets for its own time
    /// ([`Task::with_value`]). The [`Continuation`] cancels it, and so does the
    /// end of this turn if that is stopped ([`TurnBuilder::run`]).
    pub fn continuation(&self) -> ContinuationBuilder<'r> {
        ContinuationBuilder {
            creator: self.clone(),
            timeout: None,
            recorder: self.0.turn.recorder.clone(),
            services: Vec::new(),
            effects: Box::new(PlainEffects::new()),
        }
    }

    /// Says that this turn has ended while its task goes on, as when a socket
    /// has been opened. Until [`Task::go_over`] the task has no deadline and
    /// nothing held. The blocks around it still run, so it keeps their values
    /// ([`Task::with_value`]). A pending cancellation is kept, the other signals
    /// are not (*interim*). The fault `internal` in a branch, which has no turn
    /// of its own to leave.
    pub fn leave_turn(&self) -> Result<(), Fault> {
        if !self.0.node.is_root() {
            return Err(in_a_branch());
        }
        self.0.node.leave_turn();
        let before = self.0.contexts.borrow_mut().start_anew();
        // Outside the borrow: giving a value back can close a handle.
        self.0.drive.drop_logged(before);
        Ok(())
    }

    /// Goes over to another turn, as from the messages of a socket to its
    /// closing: of the kind `kind`, with a deadline `timeout` from now, with
    /// `effects`, and with nothing held. Gives back the effects of the turn
    /// before. It leaves that turn as [`Task::leave_turn`] does, and has its
    /// fault; it has that too if a step of this task is under way that has
    /// asked for the effects. After a fault nothing has changed.
    pub fn go_over(
        &self,
        kind: TurnKind,
        timeout: Option<Duration>,
        effects: Boxed<'r>,
    ) -> Result<Boxed<'r>, Fault> {
        let node = &self.0.node;
        if !node.is_root() {
            return Err(in_a_branch());
        }
        let before = self.replace_effects(effects).map_err(|_| in_use())?;
        self.leave_turn()?;
        node.set_deadline(timeout.map(|t| node.turn.source.moment().after(t)));
        self.0.turn.kind.set(kind);
        Ok(before)
    }
}
