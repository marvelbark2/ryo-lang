//! A turn as one future: how it is started, what runs in it, and how it ends.

use core::any::Any;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::{Future, poll_fn};
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::rc::Rc;
use std::time::Duration;

use super::contexts::Table;
use super::drive::{Drive, Driven, Role};
use super::effects::{Boxed, EffectsCell};
use super::host::Services;
use super::runtime::Runtime;
use super::{Ending, Recorder, Task, TurnData};
use crate::abi::{Failure, Fault, Owned, PlainEffects, SignalKind, Value};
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
    /// It had not ended by the limit of a signal, and was dropped with its
    /// region. Which signal it was stays readable ([`Turn::signals`]).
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
        let state = turn_state(runtime, Rc::new(Link::new()), label);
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
    /// are over as well. If a signal has stopped the body, they are cancelled
    /// (*interim*).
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
        let state = &self.node.turn;
        if let Some(timeout) = self.timeout {
            state.set_deadline(Some(state.source.moment().after(timeout)));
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

fn turn_state(runtime: &Runtime, link: Rc<Link>, label: String) -> Rc<TurnState> {
    let shared = &runtime.0;
    Rc::new(TurnState::new(
        shared.source.clone(),
        shared.grace,
        shared.steps,
        link,
        shared.probe.clone(),
        label,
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
    /// The turn's signals. They stay readable when it has ended.
    pub fn signals(&self) -> &Signals {
        &self.signals
    }

    /// A handle by which another thread can cancel the turn.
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
    let region = Region::new();
    let given: RefCell<Option<T>> = RefCell::new(None);
    let drive = Rc::new(Drive::new(
        turn.runtime,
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
        Rc::default(),
    );
    let (first, given_ref) = (task.clone(), &given);
    let future = Box::pin(async move {
        let value = body(first, counts).await?;
        given_ref.replace(Some(value));
        Ok(Value::Void)
    });
    drive.spawn(task, Role::Body, future);
    match poll_fn(|cx| drive.poll(cx)).await {
        Driven::Ended(Ok(())) => TurnEnd::Value(given.take().expect("the body has left its value")),
        Driven::Ended(Err(failure)) => TurnEnd::Failed(failure),
        Driven::Abandoned => TurnEnd::Abandoned,
    }
}

// ── Continuation turns ─────────────────────────────────────────────────────

/// What is known of a continuation turn outside it.
pub(crate) struct Started {
    node: Rc<Node>,
    pub(crate) key: Cell<u64>,
    ending: Cell<Option<Ending>>,
    waiting: RefCell<Vec<Waker>>,
}

impl Started {
    pub(crate) fn has_ended(&self, ending: Ending) {
        if self.ending.get().is_none() {
            self.ending.set(Some(ending));
            for waker in self.waiting.take() {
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

    /// Cancels the turn, which has the grace period to unwind.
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
        let started = self.0.clone();
        poll_fn(move |cx| match started.ending.get() {
            Some(ending) => Poll::Ready(ending),
            None => {
                let mut waiting = started.waiting.borrow_mut();
                if !waiting.iter().any(|w| w.will_wake(cx.waker())) {
                    waiting.push(cx.waker().clone());
                }
                Poll::Pending
            }
        })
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

    /// Starts it with a Rust future. It is ready at once and runs beside its
    /// creator, in the same region, with a copy of the contexts that its
    /// creator's table holds now (§11.3(2)); one that is still being computed
    /// is not among them.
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
        let state = turn_state(&drive.runtime, link, label);
        let deadline = self.timeout.map(|t| state.source.moment().after(t));
        state.set_deadline(deadline);
        let started = Rc::new(Started {
            node: Node::of_turn(state, None),
            key: Cell::new(0),
            ending: Cell::new(None),
            waiting: RefCell::default(),
        });
        let task = Task::new(
            started.node.clone(),
            drive.clone(),
            Rc::new(TurnData {
                kind: Cell::new(TurnKind::Continuation),
                recorder: creator.turn.recorder.clone(),
                services: creator.turn.services.clone(),
            }),
            EffectsCell::of_turn(self.effects),
            Rc::new(Table::copy(&creator.contexts.borrow())),
        );
        let work = body(task.clone());
        let future = Box::pin(async move { work.await.map(|()| Value::Void) });
        drive.spawn(task, Role::Turn(started.clone()), future);
        self.creator.has_started(&started);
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

impl<'r> Task<'r> {
    /// A turn that runs inside this task, with a region of its own that ends
    /// before this one: a message of a socket. The native that serves the
    /// socket polls its future as a part of its own.
    ///
    /// Until it ends, a signal of this task is delivered to it instead, and
    /// what it takes to unwind counts for both. Then the signal is this task's
    /// again. The new turn has this turn's services and recorder unless it is
    /// given others, counts on from this task's depth (*interim*), and starts
    /// with nothing held (§11.3(3)).
    pub fn inner_turn(&self, kind: TurnKind) -> TurnBuilder {
        TurnBuilder::new(&self.0.drive.runtime, kind, Some(self))
    }

    /// A continuation turn, which runs beside this task and can go on when it
    /// has ended (§11.3(2)). Neither the deadline nor the signals and effects
    /// of this turn are its. The [`Continuation`] cancels it.
    pub fn continuation(&self) -> ContinuationBuilder<'r> {
        ContinuationBuilder {
            creator: self.clone(),
            timeout: None,
            effects: Box::new(PlainEffects::new()),
        }
    }

    /// Says that this turn has ended while its task goes on, as when a socket
    /// has been opened. Until [`Task::go_over`] the task has no deadline and
    /// nothing held. A pending cancellation is kept, the other signals are
    /// not (*interim*). The fault `internal` in a branch, which has no turn of its
    /// own to leave.
    pub fn leave_turn(&self) -> Result<(), Fault> {
        if !self.0.node.is_root() {
            return Err(Fault::internal("a branch goes over to another turn"));
        }
        self.0.node.leave_turn();
        self.0.contexts.replace(Rc::default());
        Ok(())
    }

    /// Goes over to another turn, as from the messages of a socket to its
    /// closing: of the kind `kind`, with a deadline `timeout` from now, with
    /// `effects`, and with nothing held. Gives back the effects of the turn
    /// before. It leaves that turn as [`Task::leave_turn`] does, and has its
    /// fault.
    pub fn go_over(
        &self,
        kind: TurnKind,
        timeout: Option<Duration>,
        effects: Boxed<'r>,
    ) -> Result<Boxed<'r>, Fault> {
        self.leave_turn()?;
        let before = self
            .replace_effects(effects)
            .map_err(|_| Fault::internal("the effects of the task are in use"))?;
        let node = &self.0.node;
        node.turn
            .set_deadline(timeout.map(|t| node.turn.source.moment().after(t)));
        self.0.turn.kind.set(kind);
        Ok(before)
    }
}
