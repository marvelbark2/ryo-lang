//! One worker's part of the pool: its task, and the guard that every
//! connection in use sits in.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll, Waker, ready};
use std::time::Instant;

use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinSet;

use super::queue::{Come, End, Newcomer, Number, Place, Refusal, Role, Taken};
use super::ready::{self, Reset};
use super::shared::{Held, Home, Link, Phase, Shared};
use super::{lost, open};
use crate::api::{DbError, Deadline, ErrorKind, TxStatus};
use crate::conn::Conn;
use crate::lane::Lanes;

/// Work for a task of its own, which the worker's task starts. So a value
/// that is dropped anywhere, even outside the `LocalSet`, can leave some.
pub(super) enum Job {
    /// Make a connection ready for its next holder.
    Reset(Reset),
    /// Say goodbye with it.
    Goodbye(Seat),
}

/// One worker of the pool.
pub(crate) struct Worker {
    pub(crate) shared: Arc<Shared>,
    pub(crate) link: Arc<Link>,
    home: Home,
    /// Whether the task is there. Without it nobody drives a lane, opens or
    /// makes ready.
    alive: Cell<bool>,
    /// Whether there never is one ([`Worker::detached`]).
    detached: bool,
    /// The values above that can still ask for something.
    users: Cell<usize>,
    /// Connections that are in a [`Seat`] of this worker.
    seats: Cell<usize>,
    /// Calls that await an answer on a connection of their own.
    calls: Cell<usize>,
    pub(crate) lanes: RefCell<Lanes>,
    jobs: RefCell<Vec<Job>>,
    /// Told when nothing more is to be opened.
    stopped: Notify,
    /// Told when whatever runs is to be broken off.
    forced: Notify,
}

/// Why a wait was broken off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Deadline,
    /// The deadline of the pool's own end has passed, or the worker is gone.
    Forced,
}

impl Worker {
    fn new(shared: &Arc<Shared>, detached: bool) -> Worker {
        Worker {
            shared: Arc::clone(shared),
            link: Arc::default(),
            home: Handle::current().id(),
            alive: Cell::new(false),
            detached,
            users: Cell::new(0),
            seats: Cell::new(0),
            calls: Cell::new(0),
            lanes: RefCell::default(),
            jobs: RefCell::default(),
            stopped: Notify::new(),
            forced: Notify::new(),
        }
    }

    /// A worker without a task, for one who opens a connection and awaits
    /// everything in place.
    pub(crate) fn detached(shared: &Arc<Shared>) -> Rc<Worker> {
        Rc::new(Worker::new(shared, true))
    }

    /// A worker with its task, which ends at once if the pool is closed.
    pub(crate) fn start(shared: &Arc<Shared>) -> User {
        let worker = Rc::new(Worker::new(shared, false));
        shared.with_state(None, |state, _, _| {
            state.links.push((worker.home, Arc::clone(&worker.link)));
            worker.link.alive.store(true, Ordering::Relaxed);
            state.queue.welcome(worker.home);
        });
        worker.alive.set(true);
        let user = User::new(&worker);
        tokio::task::spawn_local(Task {
            worker,
            running: JoinSet::new(),
            opening: JoinSet::new(),
            forced: false,
        });
        user
    }

    pub(crate) fn home(&self) -> Home {
        self.home
    }

    pub(crate) fn wake(&self) {
        self.link.wake();
    }

    /// Why nothing can be asked of this worker any more, if so.
    pub(crate) fn refuses(&self) -> Option<Refusal> {
        if self.shared.phase() != Phase::Open {
            return Some(Refusal::Closed);
        }
        (!self.alive.get()).then(|| {
            Refusal::Down(lost(
                "the worker's `LocalSet`, which the pool's work for it ran in, has ended",
            ))
        })
    }

    /// Leaves a job to the task.
    pub(super) fn leave(&self, job: Job) {
        if self.alive.get() {
            self.jobs.borrow_mut().push(job);
            self.wake();
        }
        // Otherwise it is dropped here, and its connection closed with it.
    }

    /// Completes once whatever runs is to be broken off.
    pub(crate) async fn until_forced(&self) {
        loop {
            // Counts every notification from its creation on.
            let told = self.forced.notified();
            if self.shared.phase() == Phase::Forced || !self.alive.get() {
                return;
            }
            told.await;
        }
    }

    /// Completes once nothing more is to be opened.
    pub(crate) async fn until_stopped(&self) {
        loop {
            let told = self.stopped.notified();
            if self.shared.phase() != Phase::Open || !self.alive.get() {
                return;
            }
            told.await;
        }
    }

    /// Completes once the worker has ended; never for one without a task.
    async fn until_ended(&self) {
        loop {
            let told = self.stopped.notified();
            if !self.detached && !self.alive.get() {
                return;
            }
            told.await;
        }
    }

    /// `work`, unless the deadline passes or it is to be broken off before.
    pub(crate) async fn unless<F: Future>(
        &self,
        deadline: Deadline,
        work: F,
    ) -> Result<F::Output, Stop> {
        let late = async {
            match deadline.instant() {
                Some(at) => tokio::time::sleep_until(at.into()).await,
                None => std::future::pending().await,
            }
        };
        let forced = async {
            // Without a task nobody else would tell.
            match self.detached {
                true => self.shared.reached(Phase::Forced).await,
                false => self.until_forced().await,
            }
        };
        tokio::select! {
            biased;
            done = work => Ok(done),
            () = late => Err(Stop::Deadline),
            () = forced => Err(Stop::Forced),
        }
    }

    /// Whether the task has nothing left to do for anybody.
    fn is_done(&self) -> bool {
        match self.shared.phase() {
            Phase::Open => self.users.get() == 0,
            // The leases that are still out come back to a task.
            Phase::Closing => self.seats.get() == 0 && self.calls.get() == 0,
            Phase::Forced => self.calls.get() == 0,
        }
    }

    /// The task ends, or its `LocalSet` does: nothing works here any more.
    fn end(&self) {
        if !self.alive.replace(false) {
            return;
        }
        // Not borrowed, unless this is an unwinding out of the lanes; then
        // they go with the worker.
        if let Ok(mut lanes) = self.lanes.try_borrow_mut() {
            lanes.end(self);
        }
        let jobs = std::mem::take(&mut *self.jobs.borrow_mut());
        drop(jobs);
        self.stopped.notify_waiters();
        self.forced.notify_waiters();
        self.shared.with_state(None, |state, now, fx| {
            self.link.alive.store(false, Ordering::Relaxed);
            state
                .links
                .retain(|(_, link)| !Arc::ptr_eq(link, &self.link));
            state.ended.push(Arc::clone(&self.link));
            state
                .queue
                .decline(self.link.openers.swap(0, Ordering::Relaxed));
            if state.links.iter().any(|(home, _)| *home == self.home) {
                state.queue.tick(now, fx);
            } else {
                // The runtime may end now, and its sockets with it.
                state.queue.retire(self.home, now, fx);
            }
        });
    }
}

/// The last who could count something goes.
impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.with_state(None, |state, _, _| {
            state.ended.retain(|link| !Arc::ptr_eq(link, &self.link));
            state.retired.add_all(&self.link.counts);
        });
    }
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker")
            .field("home", &self.home)
            .field("alive", &self.alive.get())
            .field("seats", &self.seats.get())
            .finish_non_exhaustive()
    }
}

/// Somebody above who can still ask the worker for something. The task goes
/// on while there is one.
#[derive(Debug)]
pub(crate) struct User(Rc<Worker>);

impl User {
    fn new(worker: &Rc<Worker>) -> User {
        worker.users.set(worker.users.get() + 1);
        User(Rc::clone(worker))
    }

    pub(crate) fn worker(&self) -> &Rc<Worker> {
        &self.0
    }
}

impl Clone for User {
    fn clone(&self) -> User {
        User::new(&self.0)
    }
}

impl Drop for User {
    fn drop(&mut self) {
        let left = self.0.users.get() - 1;
        self.0.users.set(left);
        if left == 0 {
            self.0.wake();
        }
    }
}

/// A call that awaits an answer on a connection of its own.
pub(crate) struct Call(Rc<Worker>);

impl Call {
    pub(crate) fn new(worker: &Rc<Worker>) -> Call {
        worker.calls.set(worker.calls.get() + 1);
        Call(Rc::clone(worker))
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.0.calls.set(self.0.calls.get() - 1);
        self.0.wake_if_ending();
    }
}

impl Worker {
    fn wake_if_ending(&self) {
        if self.shared.phase() != Phase::Open {
            self.wake();
        }
    }
}

// ── The task ────────────────────────────────────────────────────────────────

/// The one task of a worker. It drives the lanes, and starts a task for each
/// connection that is to be opened or made ready.
struct Task {
    worker: Rc<Worker>,
    running: JoinSet<()>,
    opening: JoinSet<()>,
    forced: bool,
}

impl Future for Task {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let worker = Rc::clone(&self.worker);
        // Before anything is looked at, so that no change is missed.
        worker.link.set_waker(cx.waker());
        let phase = worker.shared.phase();
        if phase != Phase::Open {
            worker.stopped.notify_waiters();
        }
        if phase == Phase::Forced && !std::mem::replace(&mut self.forced, true) {
            worker.forced.notify_waiters();
        }
        worker.lanes.borrow_mut().poll(&worker, cx);
        for _ in 0..worker.link.openers.swap(0, Ordering::Relaxed) {
            self.opening.spawn_local(open::run(Rc::clone(&worker)));
        }
        let jobs = std::mem::take(&mut *worker.jobs.borrow_mut());
        for job in jobs {
            self.running.spawn_local(run(job));
        }
        while let Poll::Ready(Some(_)) = self.running.poll_join_next(cx) {}
        while let Poll::Ready(Some(_)) = self.opening.poll_join_next(cx) {}
        let idle = worker.lanes.borrow().is_idle() && self.running.is_empty();
        if idle && worker.is_done() {
            worker.end();
            self.opening.abort_all();
            while !self.opening.is_empty() {
                ready!(self.opening.poll_join_next(cx));
            }
            return Poll::Ready(());
        }
        Poll::Pending
    }
}

/// Also when the `LocalSet` is dropped with the task in it.
impl Drop for Task {
    fn drop(&mut self) {
        self.worker.end();
    }
}

async fn run(job: Job) {
    match job {
        Job::Reset(reset) => ready::run(reset).await,
        Job::Goodbye(mut seat) => {
            let grace = seat.worker.shared.limits.grace;
            if let Some(held) = seat.held.take() {
                let _ = tokio::time::timeout(grace, held.conn.close()).await;
            }
            seat.close(End::Over);
        }
    }
}

// ── A connection in use ─────────────────────────────────────────────────────

/// The owner of a connection that is not free. However it goes, the queue is
/// told: there is no way to lose a connection out of the books. If it is
/// merely dropped (a panic, a runtime that ends), the connection is closed.
pub(crate) struct Seat {
    worker: Rc<Worker>,
    /// Where the queue has the connection; `None` once it knows better.
    place: Option<Place>,
    /// `None` only while the seat itself goes.
    held: Option<Box<Held>>,
}

impl Seat {
    /// For a connection that the queue has given out for `role`.
    pub(crate) fn new(worker: &Rc<Worker>, role: Role, held: Box<Held>) -> Seat {
        Seat::at(worker, Place::Held(role), held)
    }

    fn at(worker: &Rc<Worker>, place: Place, held: Box<Held>) -> Seat {
        worker.seats.set(worker.seats.get() + 1);
        Seat {
            worker: Rc::clone(worker),
            place: Some(place),
            held: Some(held),
        }
    }

    pub(crate) fn worker(&self) -> &Rc<Worker> {
        &self.worker
    }

    pub(crate) fn held(&mut self) -> &mut Held {
        match &mut self.held {
            Some(held) => held,
            None => unreachable!("a seat is emptied only by what consumes it"),
        }
    }

    pub(crate) fn conn(&mut self) -> &mut Conn {
        &mut self.held().conn
    }

    pub(crate) fn status(&self) -> TxStatus {
        self.held
            .as_ref()
            .map_or(TxStatus::Broken, |held| held.conn.status())
    }

    /// The connection is as anybody would want it: it goes to the next who
    /// waits, or is free. It does not if one of the settings that values
    /// rely on has been changed.
    pub(crate) fn give_back(mut self) {
        if self.conn().check_session().is_err() {
            return self.close(End::AtReturn);
        }
        let (Some(held), Some(place)) = (self.held.take(), self.place.take()) else {
            return;
        };
        let me = Some(&self.worker.link);
        let left = self
            .worker
            .shared
            .with(me, |queue, now, fx| queue.put(place, held, now, fx));
        if let Some(held) = left {
            // The pool is closed, and the queue has it among those that say
            // goodbye.
            let seat = Seat::at(&self.worker, Place::Readying, held);
            self.worker.leave(Job::Goodbye(seat));
        }
    }

    /// The connection is to be made ready before anybody has it.
    pub(crate) fn begin_readying(&mut self) {
        let Some(from) = self.place.replace(Place::Readying) else {
            return;
        };
        let me = Some(&self.worker.link);
        self.worker
            .shared
            .with(me, |queue, now, fx| queue.begin_readying(from, now, fx));
    }

    /// Closes the connection.
    pub(crate) fn close(mut self, end: End) {
        self.tell(end);
    }

    /// The connection is dead, and nothing was sent on it by its holder, who
    /// comes back under the old number.
    pub(crate) fn trade(mut self, who: Newcomer<Home>, waker: &Waker) -> Come<Box<Held>> {
        self.held = None;
        let me = Some(&self.worker.link);
        let place = self.place.take().unwrap_or(Place::Held(who.role));
        self.worker.shared.with(me, |queue, now, fx| {
            queue.gone_and_back(place, who, || waker.clone(), now, fx)
        })
    }

    fn tell(&mut self, end: End) {
        // First the socket: whoever opens another one in its place may be
        // counted by the server beside it.
        self.held = None;
        if let Some(place) = self.place.take() {
            let me = Some(&self.worker.link);
            self.worker
                .shared
                .with(me, |queue, now, fx| queue.gone(place, end, now, fx));
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let end = match self.place {
            _ if self.worker.shared.phase() != Phase::Open => End::Over,
            Some(Place::Readying) => End::AtReturn,
            _ => End::Lost,
        };
        self.tell(end);
        self.worker.seats.set(self.worker.seats.get() - 1);
        self.worker.wake_if_ending();
    }
}

// ── Waiting for one ─────────────────────────────────────────────────────────

/// Why somebody who waited has no connection.
#[derive(Debug)]
pub(crate) enum Unserved {
    /// The deadline passed first.
    Late,
    Refused(Refusal),
}

/// Who asks for a connection.
pub(crate) enum Comer {
    /// Somebody new.
    New,
    /// The holder of a connection that was dead before anything was sent on
    /// it, under the number that this one was given under.
    Back(Option<Seat>, Number),
}

/// Waits for a connection in the queue. Dropped, it leaves the queue.
pub(crate) async fn acquire(
    worker: &Rc<Worker>,
    role: Role,
    deadline: Deadline,
    comer: Comer,
) -> Result<(Number, Seat), Unserved> {
    /// The place in the queue.
    struct Waiting<'a> {
        worker: &'a Rc<Worker>,
        number: Option<Number>,
    }
    impl Drop for Waiting<'_> {
        fn drop(&mut self) {
            if let Some(number) = self.number {
                let me = Some(&self.worker.link);
                self.worker
                    .shared
                    .with(me, |queue, now, fx| queue.leave(number, now, fx));
            }
        }
    }

    if deadline.has_passed(Instant::now()) {
        // A dead connection that was brought back goes with `comer`.
        return Err(Unserved::Late);
    }
    let shared = &worker.shared;
    let me = Some(&worker.link);
    let mut waiting = Waiting {
        worker,
        number: None,
    };
    let mut comer = Some(comer);
    let mut late = std::pin::pin!(None::<tokio::time::Sleep>);
    let mut ended = std::pin::pin!(worker.until_ended());
    std::future::poll_fn(|cx| {
        if let Some(comer) = comer.take() {
            let (seat, old) = match comer {
                Comer::New => (None, None),
                Comer::Back(seat, number) => (seat, Some(number)),
            };
            let who = Newcomer {
                role,
                home: worker.home,
                deadline,
                old,
            };
            let come = match seat {
                Some(seat) => seat.trade(who, cx.waker()),
                None => shared.with(me, |queue, now, fx| {
                    queue.come(who, || cx.waker().clone(), now, fx)
                }),
            };
            match come {
                Come::Now(number, held) => {
                    return Poll::Ready(Ok((number, Seat::new(worker, role, held))));
                }
                Come::Refused(refusal) => return Poll::Ready(Err(Unserved::Refused(refusal))),
                Come::Waits(number) => {
                    waiting.number = Some(number);
                    // Tokio's timer never fires early.
                    let at = deadline.instant();
                    late.set(at.map(|at| tokio::time::sleep_until(at.into())));
                }
            }
        } else if let Some(number) = waiting.number {
            let taken = shared.with(me, |queue, now, fx| {
                let taken = queue.take(number, now, fx);
                if matches!(taken, Taken::Waits) {
                    queue.rewake(number, |waker| waker.clone_from(cx.waker()));
                }
                taken
            });
            let outcome = match taken {
                Taken::Waits => None,
                Taken::Granted(held) => Some(Ok((number, Seat::new(worker, role, held)))),
                Taken::Late => Some(Err(Unserved::Late)),
                Taken::Refused(refusal) => Some(Err(Unserved::Refused(refusal))),
            };
            if let Some(outcome) = outcome {
                waiting.number = None;
                return Poll::Ready(outcome);
            }
        }
        if ended.as_mut().poll(cx).is_ready() {
            // Nobody may be left who could open a connection, and with one
            // from another nothing could be done here.
            let refusal = worker.refuses().unwrap_or(Refusal::Closed);
            return Poll::Ready(Err(Unserved::Refused(refusal)));
        }
        if let Some(sleep) = late.as_mut().as_pin_mut()
            && sleep.poll(cx).is_ready()
        {
            // Once more, to be told by the queue.
            late.set(None);
            cx.waker().wake_by_ref();
        }
        Poll::Pending
    })
    .await
}

/// What a refusal is to one whose statement was not sent.
pub(crate) fn refused(refusal: Refusal) -> DbError {
    match refusal {
        Refusal::Closed => lost("the pool is closed"),
        // The server's own words for refusing a connection (too many
        // clients, say) can be of any kind.
        Refusal::Down(error) => match error.kind() {
            ErrorKind::ConnectionLost => error,
            _ => lost(&format!("no connection could be opened: {error}")),
        },
    }
}
