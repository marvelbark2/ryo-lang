//! A deterministic executor for turns, and a back end without `unsafe`.
//!
//! [`Sim`] runs futures on the thread of the test, without tokio and without
//! real time. Its clock ([`TestTime`]) begins at 0 and stands still while a
//! task can run; then it is set to the first timer. So a test of an hour's
//! sleep takes no time, and runs the same way each time.
//!
//! Wherever several tasks are ready, [`Orders`] chooses the next: first come,
//! first served; by a given list; or, with [`every_order`], every list in
//! turn. A turn takes one step at a time here, so every order of the steps of
//! all tasks can be chosen. If a test fails, the list that repeats the run is
//! printed.
//!
//! A signal can be raised at a time ([`Sim::raise_at`]) or at a point of a task
//! ([`Sim::raise`]). A task is named by the number of its turn, in the order in
//! which [`crate::task::Runtime::turn`] made them, from 1, and the number of
//! its branch at each level, from 0: `1.0.2` is the third branch of a
//! `parallel` in the first branch of a `parallel` in turn 1. The first
//! continuation turn that a task starts is that task's name and `+0`, and the
//! first turn inside it `/0`; both kinds are counted together.
//!
//! The waits of a task are counted as the program sees them: a function that
//! waits is one wait, also through natives that call back, and a `parallel` is
//! none of its parent's. A run in which every task waits for another panics
//! with a list of them, without those that only wait for their branches.
//!
//! The code of function values is Rust ([`Program`]):
//!
//! ```
//! #![forbid(unsafe_code)]
//!
//! use std::rc::Rc;
//! use std::sync::Arc;
//! use std::time::Duration;
//! use ryo_rt::abi::{Completion, SignalKind, Status, Value};
//! use ryo_rt::desc::{DescTable, Kind, Ret};
//! use ryo_rt::task::{Task, TurnEnd, TurnFailure, TurnKind};
//! use ryo_rt::task::testing::{Point, Program, Sim};
//!
//! let mut b = DescTable::builder();
//! let unit = b.add("() -> void", Kind::Function { params: Box::new([]), result: Ret::Void });
//! let closure = b.add("nap", Kind::Closure { function: unit, captures: Box::new([]) });
//! let program = Rc::new(Program::new(Arc::new(b.build().unwrap())));
//! let nap = program.function(|cx, _, _| {
//!     let hour = cx.task().unwrap().sleep(Duration::from_secs(3_600));
//!     cx.wait(Box::pin(async {
//!         hour.await;
//!         Completion::Ready(Value::Void)
//!     }))
//! });
//!
//! let run = |sim: &Sim| {
//!     let program = program.clone();
//!     let turn = sim.runtime().turn(TurnKind::Test).run([], async move |task: Task<'_>, []| {
//!         let nap = task.with_cx(|cx| program.value(cx, closure, nap));
//!         task.call(&nap, vec![]).await.map(|_| ())
//!     });
//!     sim.block_on(turn)
//! };
//!
//! let sim = Sim::new(program.clone());
//! assert_eq!(run(&sim), TurnEnd::Value(()));
//! assert_eq!(sim.elapsed(), Duration::from_secs(3_600));
//!
//! let sim = Sim::new(program.clone());
//! sim.raise("1", Point::InWait(1), SignalKind::Cancel);
//! let cancelled = TurnFailure::Signal(SignalKind::Cancel);
//! assert_eq!(run(&sim), TurnEnd::Failed(cancelled));
//! assert_eq!(sim.elapsed(), Duration::ZERO);
//! ```
//!
//! # Alternatives rejected
//!
//! - **tokio with its clock paused**: it chooses the order itself, and Miri
//!   runs its scheduler slowly.
//! - **Random orders from a seed**: a list of choices repeats a run as well,
//!   shows what was chosen, and can be run through completely.
//! - **A back end in each crate's tests**: each would need `unsafe`, which
//!   most of those crates forbid.

use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::Task;
use super::host::Backend;
use super::ready::{Queue, TaskWaker};
use super::runtime::{Runtime, RuntimeBuilder};
use crate::abi::{
    Args, CallTypes, Channel, Completion, Failure, Fault, FaultKind, Host, NativeCx, NativeFuture,
    NativeSig, NewObj, Outcome, Owned, Param, ResultShape, Results, SignalKind, Status, Val, Value,
};
use crate::desc::{DescId, DescTable, Kind, Ret, TypeDesc};
use crate::layout::{Time, Word};
use crate::signal::node::{Node, Probe};
use crate::signal::{Moment, Monotonic, Signals, Timer, TimerState, monotonic_sealed};
use crate::time::Clock;

// ── Time ───────────────────────────────────────────────────────────────────

/// The time of a [`Sim`]: it starts at 0, and only the executor moves it. That
/// is when no task is ready, and it goes as far as the first timer. As a
/// [`Clock`] it says as much time after the start of 1970. It can be the base
/// of a [`crate::time::TestClock`].
#[derive(Debug, Default)]
pub struct TestTime(Mutex<Timers>);

#[derive(Debug, Default)]
struct Timers {
    now: Moment,
    next: u64,
    /// When each timer ends.
    at: BTreeMap<u64, Moment>,
    /// The wakers, by the moment and then in the order made.
    wakers: BTreeMap<(Moment, u64), Waker>,
}

impl TestTime {
    /// A clock at 0.
    pub fn new() -> TestTime {
        TestTime::default()
    }

    fn lock(&self) -> MutexGuard<'_, Timers> {
        // Nothing that can panic runs while it is held.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The timers that run.
    pub fn timers(&self) -> usize {
        self.lock().at.len()
    }

    fn next(&self) -> Option<Moment> {
        let timers = self.lock();
        timers.wakers.first_key_value().map(|(&(at, _), _)| at)
    }

    /// Goes to `at`, if it is still to come, and wakes whoever waits for it.
    fn go_to(&self, at: Moment) {
        let due = {
            let mut timers = self.lock();
            let now = timers.now.max(at);
            timers.now = now;
            let later = timers.wakers.split_off(&(now, u64::MAX));
            std::mem::replace(&mut timers.wakers, later)
        };
        for waker in due.into_values() {
            waker.wake();
        }
    }
}

impl Clock for TestTime {
    fn now(&self) -> Time {
        Time(i64::try_from(self.moment().as_micros()).unwrap_or(Time::MAX.0))
    }
}

impl monotonic_sealed::Sealed for TestTime {}

impl Monotonic for TestTime {
    fn moment(&self) -> Moment {
        self.lock().now
    }

    fn poll_until(&self, at: Moment, timer: &mut Timer, cx: &mut Context<'_>) -> Poll<()> {
        let mut timers = self.lock();
        if timers.now >= at {
            drop(timers);
            self.forget(timer);
            return Poll::Ready(());
        }
        let key = match timer.0 {
            TimerState::Listed(key, _) => key,
            _ => {
                let key = timers.next;
                timers.next += 1;
                timer.0 = TimerState::Listed(key, None);
                key
            }
        };
        if let Some(before) = timers.at.insert(key, at) {
            timers.wakers.remove(&(before, key));
        }
        timers.wakers.insert((at, key), cx.waker().clone());
        Poll::Pending
    }

    fn forget(&self, timer: &mut Timer) {
        if let TimerState::Listed(key, _) = std::mem::take(&mut timer.0) {
            let mut timers = self.lock();
            if let Some(at) = timers.at.remove(&key) {
                timers.wakers.remove(&(at, key));
            }
        }
    }
}

// ── Orders ─────────────────────────────────────────────────────────────────

/// Which of several ready tasks goes next. A clone is the same.
#[derive(Clone)]
pub struct Orders(Rc<Choices>);

struct Choices {
    given: Vec<usize>,
    /// What was chosen, and out of how many.
    made: RefCell<Vec<(usize, usize)>>,
}

impl Orders {
    /// First come, first served.
    pub fn first() -> Orders {
        Orders::given(Vec::new())
    }

    /// By `list`: at each choice the number, from 0, of the task that goes
    /// next among those that are ready, in the order in which they became so.
    /// After the list, first come, first served.
    pub fn given(list: Vec<usize>) -> Orders {
        Orders(Rc::new(Choices {
            given: list,
            made: RefCell::default(),
        }))
    }

    /// The list that repeats what was chosen so far.
    pub fn taken(&self) -> Vec<usize> {
        self.0.made.borrow().iter().map(|&(c, _)| c).collect()
    }

    fn choose(&self, of: usize) -> usize {
        let at = self.0.made.borrow().len();
        let chosen = self.0.given.get(at).copied().unwrap_or(0);
        assert!(
            chosen < of,
            "choice {at} is to be {chosen}, and {of} are ready: the list is of another run"
        );
        self.0.made.borrow_mut().push((chosen, of));
        chosen
    }

    /// The list after this one, once the run is over.
    fn next(&self) -> Option<Vec<usize>> {
        let mut made = self.0.made.borrow().clone();
        while let Some((chosen, of)) = made.pop() {
            if chosen + 1 < of {
                let mut list: Vec<usize> = made.into_iter().map(|(c, _)| c).collect();
                list.push(chosen + 1);
                return Some(list);
            }
        }
        None
    }
}

impl fmt::Debug for Orders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Orders::given(vec!{:?})", self.taken())
    }
}

impl Drop for Choices {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let made: Vec<usize> = self.made.borrow().iter().map(|&(c, _)| c).collect();
            eprintln!("this run is repeated by Orders::given(vec!{made:?})");
        }
    }
}

/// Runs `test` once for each order in which the ready tasks can go, and gives
/// their number. Each run makes its [`Sim`] with the orders that it is given
/// ([`SimBuilder::orders`]), and does the same otherwise.
///
/// # Panics
///
/// If there are more than `bound` orders, so that a test never leaves some out
/// unnoticed; and if a run does.
pub fn every_order(bound: usize, mut test: impl FnMut(&Orders)) -> usize {
    let mut list = Vec::new();
    for run in 1..=bound {
        let orders = Orders::given(list);
        test(&orders);
        match orders.next() {
            Some(next) => list = next,
            None => return run,
        }
    }
    panic!("there are more than {bound} orders");
}

// ── The executor ───────────────────────────────────────────────────────────

/// A point of a task at which a test does something ([`Sim::at`]). Counted
/// from 1.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Point {
    /// Before the task's n-th wait has begun.
    BeforeWait(u32),
    /// When the task's n-th wait has suspended it.
    InWait(u32),
    /// At the task's n-th slow check, before it looks.
    AtCheck(u32),
}

type Action = Box<dyn FnOnce(&Signals)>;

/// What the executor and the runtime's probe share.
struct Watch {
    time: Arc<TestTime>,
    orders: Orders,
    /// What is done at a point of a task.
    at_points: RefCell<Vec<(String, Point, Action)>>,
    /// What is done at a moment, in the order asked for. It holds no turn,
    /// whose probe this is.
    at_times: RefCell<Vec<(Moment, Action, Weak<Node>)>>,
    /// The waits and the slow checks of each task.
    counts: RefCell<BTreeMap<String, (u32, u32)>>,
    /// The waits that each task has made.
    made: RefCell<BTreeMap<String, u32>>,
    /// Those that have waited.
    waited: RefCell<BTreeMap<String, Weak<Node>>>,
}

impl Watch {
    fn reached(&self, node: &Rc<Node>, path: &str, point: Point) {
        let actions: Vec<_> = self
            .at_points
            .borrow_mut()
            .extract_if(.., |(p, at, _)| p == path && *at == point)
            .collect();
        for (_, _, action) in actions {
            action(&Signals::of(node));
        }
    }
}

impl Probe for Watch {
    fn wait_made(&self, node: &Rc<Node>) {
        *self.made.borrow_mut().entry(node.path()).or_default() += 1;
    }

    fn wait_begins(&self, node: &Rc<Node>) {
        let path = node.path();
        let waits = {
            let mut counts = self.counts.borrow_mut();
            let (waits, _) = counts.entry(path.clone()).or_default();
            *waits += 1;
            *waits
        };
        self.waited
            .borrow_mut()
            .insert(path.clone(), Rc::downgrade(node));
        self.reached(node, &path, Point::BeforeWait(waits));
    }

    fn wait_suspends(&self, node: &Rc<Node>) {
        let path = node.path();
        let waits = self.counts.borrow()[&path].0;
        self.reached(node, &path, Point::InWait(waits));
    }

    fn slow_check(&self, node: &Rc<Node>) {
        let path = node.path();
        let checks = {
            let mut counts = self.counts.borrow_mut();
            let (_, checks) = counts.entry(path.clone()).or_default();
            *checks += 1;
            *checks
        };
        self.reached(node, &path, Point::AtCheck(checks));
    }

    fn choose(&self, ready: usize) -> usize {
        self.orders.choose(ready)
    }
}

/// A future that the executor runs, and its waker.
type Running<'a> = (Pin<Box<dyn Future<Output = ()> + 'a>>, Arc<TaskWaker>);

/// The deterministic executor (this module's notes). It stays on its thread.
pub struct Sim {
    runtime: Runtime,
    watch: Rc<Watch>,
    queue: Arc<Queue>,
    next: Cell<u64>,
    spawned: RefCell<BTreeMap<u64, Option<Running<'static>>>>,
}

/// Makes a [`Sim`].
#[must_use]
pub struct SimBuilder {
    runtime: RuntimeBuilder,
    time: Arc<TestTime>,
    orders: Orders,
}

impl SimBuilder {
    /// Chooses by `orders`; without this it is first come, first served.
    pub fn orders(mut self, orders: &Orders) -> SimBuilder {
        self.orders = orders.clone();
        self
    }

    /// Changes the runtime of the executor: its services, its recorder, its
    /// grace period, the steps of a budget, or its clock, which must be over
    /// [`SimBuilder::time`].
    pub fn runtime(mut self, change: impl FnOnce(RuntimeBuilder) -> RuntimeBuilder) -> SimBuilder {
        self.runtime = change(self.runtime);
        self
    }

    /// The executor's time.
    pub fn time(&self) -> &Arc<TestTime> {
        &self.time
    }

    /// The executor.
    pub fn build(self) -> Sim {
        let watch = Rc::new(Watch {
            time: self.time,
            orders: self.orders,
            at_points: RefCell::default(),
            at_times: RefCell::default(),
            counts: RefCell::default(),
            made: RefCell::default(),
            waited: RefCell::default(),
        });
        let mut runtime = self.runtime;
        runtime.shared.probe = Some(watch.clone());
        Sim {
            runtime: runtime.build(),
            watch,
            queue: Arc::new(Queue::new()),
            next: Cell::new(0),
            spawned: RefCell::default(),
        }
    }
}

impl fmt::Debug for SimBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimBuilder")
            .field("orders", &self.orders)
            .finish_non_exhaustive()
    }
}

/// What a future given to [`Sim::spawn`] has yielded.
#[derive(Debug)]
pub struct Spawned<T>(Rc<RefCell<Option<T>>>);

impl<T> Spawned<T> {
    /// Takes its value; `None` while it runs, and when it was taken.
    pub fn take(&self) -> Option<T> {
        self.0.take()
    }
}

impl Sim {
    /// An executor whose function values run the code of `program`.
    pub fn new(program: Rc<Program>) -> Sim {
        Sim::of_program(program).build()
    }

    /// [`Sim::new`], to be changed first.
    pub fn of_program(program: Rc<Program>) -> SimBuilder {
        Sim::builder(program.descs.clone(), program)
    }

    /// An executor for the image with the descriptors `descs` and another back
    /// end.
    pub fn builder(descs: Arc<DescTable>, backend: Rc<dyn Backend>) -> SimBuilder {
        let time = Arc::new(TestTime::new());
        SimBuilder {
            runtime: Runtime::builder(descs, backend).clock(time.clone()),
            time,
            orders: Orders::first(),
        }
    }

    /// The runtime, which makes the turns.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }

    /// The executor's time.
    pub fn time(&self) -> &Arc<TestTime> {
        &self.watch.time
    }

    /// The time that has passed since the executor was made.
    pub fn elapsed(&self) -> Duration {
        self.time().moment().since(Moment::START)
    }

    /// Runs `action` with the signals of the task `task` when it is at `point`.
    pub fn at(&self, task: &str, point: Point, action: impl FnOnce(&Signals) + 'static) {
        self.watch
            .at_points
            .borrow_mut()
            .push((task.to_owned(), point, Box::new(action)));
    }

    /// Raises `kind` for the turn of the task `task` when that is at `point`.
    pub fn raise(&self, task: &str, point: Point, kind: SignalKind) {
        self.at(task, point, move |signals| signals.raise(kind));
    }

    /// Raises `kind` through `signals` when `time` has passed since the
    /// executor was made.
    pub fn raise_at(&self, signals: &Signals, time: Duration, kind: SignalKind) {
        let at = Moment::START.after(time);
        let action: Action = Box::new(move |signals| signals.raise(kind));
        self.watch
            .at_times
            .borrow_mut()
            .push((at, action, Rc::downgrade(&signals.node)));
    }

    /// Whether everything that was asked for at a point of a task has been
    /// done.
    pub fn reached_all_points(&self) -> bool {
        self.watch.at_points.borrow().is_empty()
    }

    /// The waits and the slow checks that the task `task` has made.
    pub fn counts(&self, task: &str) -> (u32, u32) {
        let counts = self.watch.counts.borrow();
        counts.get(task).copied().unwrap_or_default()
    }

    /// The waits that the task `task` has made: each call of [`Task::wait`],
    /// each yield of [`Task::slow_check`], and one for each `parallel` that
    /// waits. [`Sim::counts`] has only the innermost wait of each suspension,
    /// and none for one at a `parallel`. This number tells a future that was
    /// made a wait twice from one that was made a wait once.
    ///
    /// A [`Task::until_signal`] in the body makes a wait whenever a poll of it
    /// has made others, so a body that is counted should do without.
    pub fn waits_made(&self, task: &str) -> u32 {
        let made = self.watch.made.borrow();
        made.get(task).copied().unwrap_or_default()
    }

    /// Adds a future that runs beside the others.
    pub fn spawn<T: 'static>(&self, future: impl Future<Output = T> + 'static) -> Spawned<T> {
        let slot = Rc::new(RefCell::new(None));
        let given = slot.clone();
        let (key, waker) = self.enter();
        let future = Box::pin(async move {
            let value = future.await;
            given.replace(Some(value));
        });
        self.spawned.borrow_mut().insert(key, Some((future, waker)));
        Spawned(slot)
    }

    fn enter(&self) -> (u64, Arc<TaskWaker>) {
        let key = self.next.get();
        self.next.set(key + 1);
        (key, TaskWaker::queued(key, &self.queue))
    }

    /// Runs all that was spawned to its end.
    ///
    /// # Panics
    ///
    /// If a future does, or if all that are left wait for something that will
    /// not come.
    pub fn run(&self) {
        self.drive(None);
    }

    /// Runs `future` to its end, and what was spawned beside it.
    ///
    /// # Panics
    ///
    /// As [`Sim::run`].
    pub fn block_on<T>(&self, future: impl Future<Output = T>) -> T {
        let mut value = None;
        let (key, waker) = self.enter();
        let slot = &mut value;
        let future = Box::pin(async move {
            *slot = Some(future.await);
        });
        self.drive(Some((key, (future, waker))));
        value.expect("the future has ended")
    }

    /// Runs until `main` has ended, or without one until all have.
    fn drive(&self, mut main: Option<(u64, Running<'_>)>) {
        let has_main = main.is_some();
        loop {
            let done = match has_main {
                true => main.is_none(),
                false => self.spawned.borrow().is_empty(),
            };
            if done {
                return;
            }
            let Some(key) = self.queue.pick(|n| self.watch.orders.choose(n)) else {
                self.go_on();
                continue;
            };
            let poll = |(future, ready): &mut Running<'_>| {
                ready.taken();
                let waker = Waker::from(ready.clone());
                future.as_mut().poll(&mut Context::from_waker(&waker))
            };
            if let Some((k, running)) = &mut main
                && *k == key
            {
                if poll(running).is_ready() {
                    main = None;
                }
                continue;
            }
            // Out of the list while it runs, since it may spawn others.
            let taken = self
                .spawned
                .borrow_mut()
                .get_mut(&key)
                .and_then(Option::take);
            let Some(mut running) = taken else { continue };
            let polled = poll(&mut running);
            let mut spawned = self.spawned.borrow_mut();
            match polled {
                Poll::Ready(()) => {
                    spawned.remove(&key);
                    drop(spawned);
                }
                Poll::Pending => {
                    spawned.insert(key, Some(running));
                }
            }
        }
    }

    /// Nothing is ready: lets time pass until something may be.
    fn go_on(&self) {
        let time = &self.watch.time;
        let actions = &self.watch.at_times;
        let next_action = actions.borrow().iter().map(|&(at, ..)| at).min();
        let next = match (time.next(), next_action) {
            (Some(a), Some(b)) => a.min(b),
            (Some(at), None) | (None, Some(at)) => at,
            (None, None) => panic!("nothing is ready and no timer runs{}", self.who_waits()),
        };
        time.go_to(next);
        let due: Vec<_> = actions
            .borrow_mut()
            .extract_if(.., |&mut (at, ..)| at <= next)
            .collect();
        for (_, action, node) in due {
            // The signal of a turn that is gone reaches nobody.
            if let Some(node) = node.upgrade() {
                action(&Signals::of(&node));
            }
        }
    }

    fn who_waits(&self) -> String {
        let waited = self.watch.waited.borrow();
        let waiting: Vec<&str> = waited
            .iter()
            .filter(|(_, node)| node.upgrade().is_some_and(|n| !n.has_no_wait()))
            .map(|(path, _)| path.as_str())
            .collect();
        if waiting.is_empty() {
            "; no task of a turn waits".to_owned()
        } else {
            format!("; these tasks wait: {}", waiting.join(", "))
        }
    }
}

impl fmt::Debug for Sim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sim")
            .field("elapsed", &self.elapsed())
            .field("orders", &self.watch.orders)
            .finish_non_exhaustive()
    }
}

// ── The back end ───────────────────────────────────────────────────────────

/// A call of a function value, as its code gets it.
#[derive(Debug)]
pub struct Given<'r> {
    /// The function value, whose fields are what it has captured.
    pub function: Owned<'r>,
    /// The arguments.
    pub args: Vec<Value<'r>>,
}

impl<'r> Given<'r> {
    /// The object that the function value has captured in its field `i`.
    ///
    /// # Panics
    ///
    /// If there is none.
    pub fn captured(&self, i: usize) -> Owned<'r> {
        self.function.own_field(i).expect("a captured object")
    }

    /// The argument `i`, an `int`.
    ///
    /// # Panics
    ///
    /// If it is none.
    pub fn int(&self, i: usize) -> i64 {
        match &self.args[i] {
            Value::Scalar(crate::layout::Scalar::Int(n)) => *n,
            other => panic!("argument {i} is no `int`: {other:?}"),
        }
    }
}

type Code =
    dyn for<'c, 'o, 'r> Fn(&mut NativeCx<'c, 'r>, Given<'r>, &mut Results<'o, 'r>) -> Status;

/// The code of an image, in Rust: a back end for tests. A function value of
/// the number `n` runs the n-th closure added, which gets a context as a
/// native does, and may wait and call back as a native may.
///
/// Its waits deliver signals. Each call counts as a frame until it has ended,
/// those that wait too.
pub struct Program {
    descs: Arc<DescTable>,
    code: RefCell<Vec<Rc<Code>>>,
}

impl Default for Program {
    /// One without types of its own.
    fn default() -> Program {
        let descs = DescTable::builder().build();
        Program::new(Arc::new(descs.expect("the built-in types")))
    }
}

impl Program {
    /// One without code yet, for the types `descs`.
    pub fn new(descs: Arc<DescTable>) -> Program {
        Program {
            descs,
            code: RefCell::default(),
        }
    }

    /// The types.
    pub fn descs(&self) -> &Arc<DescTable> {
        &self.descs
    }

    /// Adds `code` and gives its number.
    pub fn function(
        &self,
        code: impl for<'c, 'o, 'r> Fn(&mut NativeCx<'c, 'r>, Given<'r>, &mut Results<'o, 'r>) -> Status
        + 'static,
    ) -> u32 {
        let mut all = self.code.borrow_mut();
        all.push(Rc::new(code));
        all.len() as u32 - 1
    }

    /// A function value of the closure type `ty` that captures nothing and
    /// runs the code of number `function`.
    ///
    /// # Panics
    ///
    /// If `ty` is no such type of the context's table.
    pub fn value<'r>(&self, cx: &mut NativeCx<'_, 'r>, ty: DescId, function: u32) -> Owned<'r> {
        self.capturing(cx, ty, function, vec![])
    }

    /// [`Program::value`] of a type that captures objects, which are
    /// `captured`.
    ///
    /// # Panics
    ///
    /// If `ty` is no such type of the context's table.
    pub fn capturing<'r>(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        ty: DescId,
        function: u32,
        captured: Vec<Owned<'r>>,
    ) -> Owned<'r> {
        let desc = &cx.descs()[ty];
        let mut value = NewObj::closure(cx, desc, function).expect("a closure type");
        for (i, object) in captured.into_iter().enumerate() {
            value.set(i, object).expect("a captured value that fits");
        }
        value.finish().expect("every captured value is given")
    }
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Program")
            .field("descs", &self.descs.len())
            .field("functions", &self.code.borrow().len())
            .finish()
    }
}

/// One frame counted in the depth of its task.
struct Frame<'r>(Task<'r>);

impl<'r> Frame<'r> {
    fn enter(task: &Task<'r>) -> Result<Frame<'r>, Fault> {
        task.words().enter()?;
        Ok(Frame(task.clone()))
    }
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.0.words().leave();
    }
}

/// The wait of a frame: what it waits for is a wait of the task, and so is
/// each that its last step goes on to.
fn suspended<'r>(frame: Frame<'r>, future: NativeFuture<'r>) -> NativeFuture<'r> {
    let waited = frame.0.wait(future);
    Box::pin(async move {
        match waited.await {
            Completion::Finish(finish) => Completion::Finish(Box::new(move |cx, out| {
                let status = finish(cx, out);
                match (status, cx.channel().take_pending()) {
                    (Status::Waiting, Some(future)) => cx.wait(suspended(frame, future)),
                    (Status::Failed, _) => match cx.channel().take_failure() {
                        Some(failure) => {
                            if let Failure::Signal(kind) = failure {
                                frame.0.signals().begin_unwinding(kind);
                            }
                            cx.fail(failure)
                        }
                        None => Status::Failed,
                    },
                    (status, _) => status,
                }
            })),
            other => other,
        }
    })
}

/// The parameters of the closure type `ty` of `descs`, the form of its result,
/// and the result's type. None if it is no such type.
fn signature(
    descs: &DescTable,
    ty: &TypeDesc,
) -> Option<(Vec<Param>, ResultShape, CallTypes<'static>)> {
    if !descs.contains(ty) {
        return None;
    }
    let Kind::Closure { function, .. } = ty.kind() else {
        return None;
    };
    let Kind::Function { params, result } = descs[*function].kind() else {
        return None;
    };
    let slot = |t: &crate::desc::TyRef| descs[t.desc].slot(t.nullable);
    let params = params.iter().map(|p| Param::new(slot(p))).collect();
    Some(match result {
        Ret::Void => (params, ResultShape::Void, CallTypes::NONE),
        Ret::Never => (params, ResultShape::Never, CallTypes::NONE),
        Ret::Value(t) => (
            params,
            ResultShape::Value(slot(t)),
            CallTypes::NONE.with_result(t.desc),
        ),
    })
}

// SAFETY: `call` checks that `function` is a closure of the task's table, that
// the program has its code, and the numbers of words, before anything runs.
// `out` is written by `NativeCx::complete_with` alone, which checks each value
// against the function's result type and leaves nothing there unless the call
// is done; a failure or a future goes to `channel` with its status.
unsafe impl Backend for Program {
    unsafe fn call<'r>(
        &'r self,
        task: &Task<'r>,
        host: &mut dyn Host<'r>,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        let descs = task.descs();
        let mut fail =
            |kind, message: String| channel.fail(Failure::Fault(Fault::new(kind, message)));
        let Some((params, shape, types)) = signature(descs, function.desc()) else {
            return fail(FaultKind::Internal, "a call of what is no closure".into());
        };
        let sig = NativeSig::new(&params, shape);
        let number = function.closure_function().unwrap_or(u32::MAX);
        let code = self.code.borrow().get(number as usize).cloned();
        let Some(code) = code else {
            return fail(
                FaultKind::Internal,
                format!("the program has no function {number}"),
            );
        };
        if args.len() != sig.arg_words() || out.len() != sig.result_words() {
            return fail(
                FaultKind::Internal,
                "a call with words of another number".into(),
            );
        }
        let frame = match Frame::enter(task) {
            Ok(frame) => frame,
            Err(fault) => return channel.fail(Failure::Fault(fault)),
        };
        let given = {
            // SAFETY: the caller answers for the words, by the contract of
            // `Backend::call`: they are those of the function's parameters,
            // whose number was compared above, and each reference is a live
            // object of the task's region or of one that outlives it. No
            // parameter is moved.
            let args: Args<'_, 'r> = unsafe { Args::new(args, &sig) };
            Given {
                // SAFETY: by the same contract the function value is a live
                // object of such a region, so it may be counted for 'r.
                function: unsafe { Owned::retain(function) },
                args: (0..args.len()).map(|i| args.value(i)).collect(),
            }
        };
        let outcome = NativeCx::new(host).complete_with(
            Completion::Finish(Box::new(move |cx, out| code(cx, given, out))),
            shape,
            types,
            out,
        );
        match outcome {
            Outcome::Done => Status::Done,
            Outcome::Failed(failure) => {
                if let Failure::Signal(kind) = failure {
                    task.signals().begin_unwinding(kind);
                }
                channel.fail(failure)
            }
            Outcome::Waiting(future) => channel.wait(suspended(frame, future)),
        }
    }
}
