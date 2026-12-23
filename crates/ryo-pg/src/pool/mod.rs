//! The connections of a process: at most `database.pool` of them (§25.2), for
//! any number of workers.
//!
//! A [`Pool`] is one for a process and database. Each worker, a thread with a
//! current-thread runtime and a `LocalSet`, has a [`WorkerDb`] from it, which
//! is the [`Database`] that the turns on that thread see. Through it a turn
//! has a connection to itself, a [`PoolLease`], or runs single statements on
//! the worker's shared lane ([`lane`](crate::lane)).
//!
//! # One bound, one queue
//!
//! No connection belongs to a worker or has a fixed role. It is *free*,
//! *leased* to a turn, a *lane* of one worker, with a *description*, or being
//! *made ready* for whoever is next. All of these, and those being opened,
//! count towards the one bound. (Interim: cancel requests do not count,
//! though each takes a connection of its own for a moment. Otherwise the
//! bound would have to keep one back for them.)
//!
//! Whoever wants a connection and finds none free waits in one queue for the
//! whole process, in the order of coming: leases, descriptions, and each
//! worker once for its lane, however many statements it has for it. A
//! connection goes to the first in the queue even if that worker's thread is
//! busy. There is one exception. With two connections or more, leases never
//! hold the last one: a turn may run a statement outside of its transaction
//! while it holds a lease, and with every connection leased, turns that do so
//! could all be stuck. So a lane or a description may go ahead of leases that
//! this limit holds back. That is the only way to get ahead of a waiter;
//! [`PoolStats::overtakings`] counts any other case, and stays 0. (Interim: in a pool of 1 the rule
//! cannot hold, and such a statement ends at its deadline.)
//!
//! The queue is a type without sockets, locks or clock (`queue`), which is
//! tested against a model. It keeps those who wait in two maps ordered by
//! their number, leases and all others; its documentation says why. Rejected:
//!
//! - *a share of the bound for each worker*: with more workers than
//!   connections some would have none, and one worker's burst would wait
//!   while connections of others are idle;
//! - *a semaphore and a list of free connections*: the semaphore's order is
//!   not that of the list, so somebody can be overtaken; and neither the rule
//!   for leases nor a place to come back to can be said in it;
//! - *a channel for each waiter, or a task that owns the queue*: a waiter that
//!   leaves at the moment it is served would lose the connection with the
//!   message, and a task has to run on one worker, whose turns would then
//!   hold up all others. Under a lock the state is one, and a waiter that
//!   finds itself served after its deadline passes the connection on.
//!
//! The lock is held for a few steps of bookkeeping and never over an await.
//!
//! # A connection on another thread
//!
//! A connection's socket is registered with the runtime that opened it, and
//! stays so. Another worker can use it: it writes and reads at once if the
//! socket can, but is woken only when the opener's thread turns its driver,
//! which it does between tasks and when idle, not while a turn computes. So a
//! worker is given a free connection of its own if there is one, the one used
//! last first, and any other one otherwise. And when a worker ends, the
//! connections that it opened are closed, since they would fail anyway.
//! Rejected: to close one and open another for the worker that needs it,
//! which costs what the pool is there to save.
//!
//! # Leases
//!
//! A lease that is dropped leaves its connection to the worker's task, which
//! makes it ready for the next holder; dropping never waits and never panics.
//! In this order: a flight whose reply nobody read is cancelled and read to
//! its end; an open transaction is rolled back; the session is discarded
//! (`DISCARD ALL`), unless the holder has given the word of
//! [`Lease::keep_session`](crate::api::Lease::keep_session); and the settings
//! that decoding relies on are checked. What fails or takes longer than
//! [`Limits::ready`] closes the connection. A connection that is idle and
//! whose session was kept goes to the next holder without a round trip.
//!
//! *Stopping a flight* takes a second connection that carries the cancel
//! request. The request names a server process and not a statement, so until
//! the server has closed that second connection it may still hit whatever
//! runs then; nobody has the connection before that. If the request is not
//! seen to its end, the connection is closed. And a request is without
//! effect if it arrives before the statement has begun, or while only a part
//! of the flight is there; nor would closing the socket end a statement that
//! is blocked on a lock. So if the flight has not ended after the time of
//! grace, the request is sent again. When a connection that is made ready is
//! given up after that, one more goes ahead of the closing.
//!
//! *A free connection can be dead* without anybody knowing. If a lease finds
//! that out with its first flight, and not a byte of it was sent, it takes
//! another connection, and waits for one in front of all who came after it.
//! From the first answer on its connection is the turn's transaction, and a
//! loss is final.
//!
//! *A plan out of date.* If the first statement of the first flight is
//! refused because its result has changed its type since it was prepared,
//! the lease rolls back and sends the flight once more. Later, or behind
//! another statement, it does not: that one's text may have committed.
//!
//! # Opening, and a database that is down
//!
//! A connection is opened when somebody waits and the bound allows, by a task
//! of a worker and for the pool, not for the one who waits. (Rejected: that
//! each opens its own. Deadlines shorter than an opening would break off
//! every one.) Age and idleness are no reasons to close one.
//!
//! An attempt has succeeded when the server has answered an empty flight, one
//! round trip after it let the session in. (Rejected: to call it a success
//! before that, and count later which sessions were of no use. A proxy that
//! has lost its server can let everybody in and end each session at once;
//! some of those then clear the failures that the others have noted.)
//!
//! After a failed attempt there is one at a time, with growing pauses. (One
//! that hangs keeps the next one back until it ends, for the time that the
//! connector gives it and [`Limits::grace`] at most.) While another
//! connection is open that fails nobody: it will come free. If none is, those
//! who wait go on waiting for [`Limits::patience`], so a restart of the
//! server is not seen; after that they are told the last error, and so is
//! whoever comes, at once. The attempts go on although nobody waits, so that
//! the first who comes after the database is back finds a connection.
//!
//! # How somebody stops waiting
//!
//! In two ways: the deadline passes, or the future is dropped. In the queue
//! both remove the one who waits, and a connection that was meanwhile given
//! to it goes to the next.
//!
//! # Allocations
//!
//! To take a free connection and to return one that needs no more than the
//! check allocates nothing. To wait for one allocates its place in the queue
//! now and then. Making a connection ready and stopping a flight allocate a
//! task.

mod cancel;
mod counts;
mod lease;
mod open;
pub(crate) mod plans;
pub(crate) mod queue;
mod ready;
pub(crate) mod shared;
pub(crate) mod worker;

use std::fmt;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use lease::PoolLease;

use crate::api::{
    AcquireError, Database, DbError, Deadline, Description, Failure, SingleStatement, Statement,
    StatementResult,
};
use crate::conn::{Conn, Connector, ServerInfo};
use crate::describe::{Refusal as Refused, describe_one};
use queue::{End, Refusal, Role};
use ready::{How, Reset};
use shared::{Phase, Shared};
use worker::{Call, Comer, Job, Seat, Stop, Unserved, User, Worker, acquire, refused};

/// The connections of a process to its database, at most as many as
/// `database.pool` says (§25.2).
///
/// A handle: clones are the same pool. Any thread can hold one; what asks for
/// connections is a [`WorkerDb`], which [`Pool::worker`] makes.
#[derive(Clone)]
pub struct Pool {
    shared: Arc<Shared>,
}

/// What the pool rests on: a connection can be used on another thread than
/// the one that opened it, and the pool by all.
const _: () = {
    const fn is_send<T: Send>() {}
    const fn is_shared<T: Clone + Send + Sync>() {}
    is_send::<Conn>();
    is_shared::<Pool>();
};

impl Pool {
    /// A pool of at most `connections` connections. Opens none.
    pub fn new(connector: Connector, connections: NonZeroU32, limits: Limits) -> Pool {
        Pool {
            shared: Arc::new(Shared::new(connector, connections.get(), limits)),
        }
    }

    /// Makes one attempt to open a connection, and asks the server what it
    /// is. The start of a program calls this, and stops on an error: then
    /// nothing starts with a database that cannot be reached.
    ///
    /// A server that lacks something is no error here;
    /// [`ServerInfo::missing`] names it. The connection stays in the pool. If
    /// every connection that may be open already is, one of them is asked
    /// instead, in its turn.
    ///
    /// Await this on a worker: the runtime it is awaited in holds the
    /// connection's socket from then on, and has to go on running for as
    /// long as the connection is used.
    ///
    /// [`Pool::close`] ends it: at once while it waits or connects, and at
    /// the deadline of the closing while it asks.
    pub async fn check(&self, deadline: Deadline) -> Result<ServerInfo, DbError> {
        let shared = &self.shared;
        let worker = Worker::detached(shared);
        loop {
            // Counts every change from here on.
            let changed = shared.changed.notified();
            let mut is_new = true;
            let mut seat = match open::once(&worker, deadline).await? {
                Some(seat) => seat,
                None => {
                    let served = tokio::select! {
                        biased;
                        served = acquire(&worker, Role::Description, deadline, Comer::New) => served,
                        // The pool ends, or there is room for a connection
                        // and no worker to open it: then it is opened here.
                        () = changed => continue,
                    };
                    is_new = false;
                    match served {
                        Ok((_, seat)) => seat,
                        Err(Unserved::Refused(refusal)) => return Err(refused(refusal)),
                        Err(Unserved::Late) => {
                            return Err(DbError::cancelled("no connection before the deadline"));
                        }
                    }
                }
            };
            // Dropped on the way, the connection is closed with its seat.
            let before = seat.conn().traffic().bytes_out;
            let asking = seat.conn().inspect_server();
            return match worker.unless(deadline, asking).await {
                Ok(Ok(info)) => {
                    seat.give_back();
                    Ok(info)
                }
                Ok(Err(error)) => {
                    let conn = seat.conn();
                    let (broken, asked) = (conn.is_broken(), conn.traffic().bytes_out != before);
                    if !broken {
                        seat.give_back();
                    } else {
                        seat.close(End::Lost);
                        if !asked && !is_new {
                            // It died while it was free, which says nothing
                            // of the database now.
                            continue;
                        }
                    }
                    Err(error)
                }
                Err(Stop::Deadline) => {
                    seat.close(End::Lost);
                    let error = "the deadline passed while the server was asked for its version";
                    Err(DbError::cancelled(error))
                }
                Err(Stop::Forced) => {
                    seat.close(End::Over);
                    Err(refused(Refusal::Closed))
                }
            };
        }
    }

    /// One worker's value: the shared lane and the leases for the turns of
    /// one thread. Clones are the same worker.
    ///
    /// Call this in the worker's `LocalSet`: it starts a task there, which
    /// ends when the last value and the last lease of this worker are gone,
    /// or the pool is closed. The connections that this worker opened work,
    /// for others too, as long as its runtime runs; so they are closed when
    /// the task ends, and a program keeps a value for as long as the worker
    /// is there.
    ///
    /// # Panics
    ///
    /// Outside of a `LocalSet`, or of a Tokio runtime.
    pub fn worker(&self) -> WorkerDb {
        WorkerDb {
            user: Worker::start(&self.shared),
        }
    }

    /// Ends the pool. From now on whoever waits for a connection or asks for
    /// one is refused ([`AcquireError::Closed`]). Statements handed to a
    /// connection are finished, leases go on until they are returned, and
    /// free connections say goodbye.
    ///
    /// At the deadline the rest is broken off. What a lease still runs is
    /// cancelled, but not a flight that has a `COMMIT`: the server finishes
    /// that one although its client is gone, and a request would undo it
    /// (§11.5(5)). A lease that awaits nothing at that moment is not waited
    /// for: it closes its connection when it is next used or dropped.
    ///
    /// When this returns, the pool has no task any more. For that the
    /// workers have to go on running until then: a runtime that is not
    /// driven finishes nothing. If one is not, this waits after the deadline
    /// for as long as breaking off can take (five times [`Limits::grace`]),
    /// and no longer. Without a deadline it waits until all is done.
    pub async fn close(&self, deadline: Deadline) {
        let shared = &self.shared;
        shared.advance(Phase::Closing);
        let free = shared.with(None, |queue, now, fx| queue.close(now, fx));
        let mut goodbyes = tokio::task::JoinSet::new();
        for held in free {
            goodbyes.spawn(Arc::clone(shared).goodbye(held));
        }
        if !until(shared, deadline, Shared::is_quiet).await {
            shared.advance(Phase::Forced);
            // A request, its reply, both once more, and the last request of a
            // `send` that is dropped at the end of these.
            let breaking_off = shared.limits.grace.saturating_mul(5);
            let limit = Deadline::after(Instant::now(), breaking_off);
            until(shared, limit, Shared::is_quiet).await;
        }
        // Each of them takes the time of grace at most.
        while goodbyes.join_next().await.is_some() {}
    }

    /// The numbers of the pool at this moment. Cheap: it takes the lock of
    /// the pool once, for some additions.
    pub fn stats(&self) -> PoolStats {
        self.shared.stats()
    }
}

/// Waits until `reached`, at most until the deadline; whether it was.
async fn until(shared: &Shared, deadline: Deadline, reached: fn(&Shared) -> bool) -> bool {
    loop {
        // Counts every change from here on.
        let changed = shared.changed.notified();
        if reached(shared) {
            return true;
        }
        match deadline.instant() {
            None => changed.await,
            Some(at) => {
                if tokio::time::timeout_at(at.into(), changed).await.is_err() {
                    return reached(shared);
                }
            }
        }
    }
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Pool").field(&self.shared).finish()
    }
}

/// One worker's way to the database ([`Pool::worker`]): the [`Database`] of
/// the turns that run on it.
///
/// Not `Send`: it is made and used in the `LocalSet` of its worker. Clones
/// are the same worker and share its lane.
#[derive(Clone)]
pub struct WorkerDb {
    user: User,
}

impl Database for WorkerDb {
    type Lease = PoolLease;

    async fn lease(&self, deadline: Deadline) -> Result<PoolLease, AcquireError> {
        let worker = self.user.worker();
        let served = match worker.refuses() {
            Some(refusal) => Err(Unserved::Refused(refusal)),
            None => acquire(worker, Role::Lease, deadline, Comer::New).await,
        };
        match served {
            Ok((number, seat)) => Ok(PoolLease::new(self.user.clone(), number, seat)),
            Err(Unserved::Late) => Err(AcquireError::DeadlinePassed),
            Err(Unserved::Refused(Refusal::Closed)) => Err(AcquireError::Closed),
            Err(Unserved::Refused(Refusal::Down(error))) => Err(AcquireError::Failed(error)),
        }
    }

    async fn run_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> Result<StatementResult, Failure> {
        self.run_shared_timed(statement, deadline).await.0
    }

    async fn run_shared_timed(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> (Result<StatementResult, Failure>, Duration) {
        crate::lane::run(self.user.worker(), statement, deadline).await
    }

    async fn describe(
        &self,
        statement: &Statement,
        deadline: Deadline,
    ) -> Result<Description, Failure> {
        let worker = self.user.worker();
        let mut comer = Comer::New;
        loop {
            if let Some(refusal) = worker.refuses() {
                return Err(Failure::new(0, refused(refusal)));
            }
            let served = acquire(worker, Role::Description, deadline, comer).await;
            let (number, seat) = match served {
                Ok(served) => served,
                Err(Unserved::Late) => {
                    let error = "no connection for the description before the deadline";
                    return Err(Failure::new(0, DbError::cancelled(error)));
                }
                Err(Unserved::Refused(refusal)) => {
                    return Err(Failure::new(0, refused(refusal)));
                }
            };
            let _call = Call::new(worker);
            let mut asking = Describing { seat: Some(seat) };
            let Some(seat) = &mut asking.seat else {
                unreachable!("just given")
            };
            let before = seat.conn().traffic().bytes_out;
            let described = describe_one(seat.conn(), statement);
            let described = match worker.unless(deadline, described).await {
                Ok(described) => described,
                Err(Stop::Deadline) => {
                    let error = "the deadline passed while the description was awaited";
                    return Err(Failure::new(0, DbError::cancelled(error)));
                }
                Err(Stop::Forced) => {
                    return Err(Failure::new(0, refused(Refusal::Closed)));
                }
            };
            let dead = seat.conn().is_broken() && seat.conn().traffic().bytes_out == before;
            if dead {
                // It was dead before anything was sent: another one is.
                comer = Comer::Back(asking.seat.take(), number);
                continue;
            }
            let described = described.and_then(|answer| answer.map_err(Refused::into_error));
            return described.map_err(|error| Failure::new(0, error));
        }
    }
}

/// The connection of a description. However the description ends, what is
/// left of its answer is read before anybody else has the connection. No
/// cancel request is sent for one.
struct Describing {
    seat: Option<Seat>,
}

impl Drop for Describing {
    fn drop(&mut self) {
        let Some(mut seat) = self.seat.take() else {
            return;
        };
        if seat.conn().is_broken() {
            seat.close(End::Lost);
        } else if seat.conn().replies_awaited() == 0 {
            seat.give_back();
        } else {
            seat.begin_readying();
            let worker = Rc::clone(seat.worker());
            worker.leave(Job::Reset(Reset {
                seat,
                how: How::Description,
            }));
        }
    }
}

impl fmt::Debug for WorkerDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WorkerDb").field(self.user.worker()).finish()
    }
}

/// The constants of a pool. [`Limits::default`] gives those the pool is meant
/// to run with; tests change them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// The most flights that a lane has handed over and are not answered
    /// (16). Zero is taken as one.
    pub pipe: usize,
    /// How long the front of a pipe may run before its lane takes no more
    /// (10 ms).
    pub slow: Duration,
    /// How many more flights a lane takes while somebody else waits for its
    /// connection (64).
    pub give_way_flights: u32,
    /// For how long it goes on taking them (10 ms).
    pub give_way_time: Duration,
    /// How long a cancel request may take, and then how long the flight may
    /// take to end before the request is sent again (1 s). At the deadline
    /// of a flight the connection is closed when that time has passed once
    /// more. While a connection is made ready, [`Limits::ready`] is the limit
    /// for its requests. Also how long the server may be silent in a session
    /// that it has just let in.
    pub grace: Duration,
    /// How long making a connection ready again may take (5 s).
    pub ready: Duration,
    /// The most statements that are kept prepared on one connection (256).
    /// Zero is taken as one.
    pub statements: usize,
    /// The pause after a failed attempt to open a connection (50 ms). It
    /// doubles with each failure that follows. Less than a millisecond is
    /// taken as one.
    pub first_pause: Duration,
    /// The longest such pause (5 s). More than a day is taken as a day.
    pub longest_pause: Duration,
    /// How long attempts have to fail, with no connection open, before those
    /// who wait are told that the database is down (5 s).
    pub patience: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            pipe: 16,
            slow: Duration::from_millis(10),
            give_way_flights: 64,
            give_way_time: Duration::from_millis(10),
            grace: Duration::from_secs(1),
            ready: Duration::from_secs(5),
            statements: 256,
            first_pause: Duration::from_millis(50),
            longest_pause: Duration::from_secs(5),
            patience: Duration::from_secs(5),
        }
    }
}

/// The numbers of a pool at one moment ([`Pool::stats`]).
///
/// The first nine say what is now. The rest count since the pool was made and
/// only grow.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PoolStats {
    /// The most connections there may be: `database.pool`.
    pub bound: u32,
    /// Connections that are open: the sum of the five kinds below.
    pub open: u32,
    /// Connections being opened. With those open never more than the bound.
    pub opening: u32,
    /// Open and not in use.
    pub free: u32,
    /// Held by a lease, or granted to one.
    pub leased: u32,
    /// Carrying shared statements of a worker.
    pub lanes: u32,
    /// Describing a statement, or in the hands of [`Pool::check`].
    pub describing: u32,
    /// Being made ready for the next holder, or saying goodbye.
    pub readying: u32,
    /// Waiting for a connection: leases, descriptions, and workers whose
    /// shared statements want one (more).
    pub waiting: u32,

    /// Leases granted.
    pub leases_granted: u64,
    /// Waits for a connection that the deadline ended: of leases, of
    /// descriptions, and of shared statements that were not sent.
    pub waits_expired: u64,
    /// Connections opened.
    pub opened: u64,
    /// Attempts to open one that failed.
    pub attempts_failed: u64,
    /// Connections that were lost, or had to be broken off, while in use.
    pub lost: u64,
    /// Connections that came back and were closed because they could not be
    /// made ready again.
    pub closed_at_return: u64,
    /// Sessions discarded (`DISCARD ALL`).
    pub discards: u64,
    /// Cancel requests sent.
    pub cancel_requests: u64,
    /// Shared statements handed to a connection, each counted once.
    pub shared_statements: u64,
    /// Those of them whose caller stopped waiting before the reply.
    pub shared_abandoned: u64,
    /// Statements, and first flights of leases, that were sent once more
    /// because what had been prepared for them was out of date.
    pub sent_again: u64,
    /// Statements prepared.
    pub statements_prepared: u64,
    /// Times that a statement was found prepared.
    pub statements_found: u64,
    /// Prepared statements dropped from a cache: to make room, or because a
    /// changed schema made the cache out of date. (Those that a discarded
    /// session takes along are not counted.)
    pub statements_dropped: u64,
    /// Times that somebody was served before another who came first and
    /// could have been served. Always 0: it counts mistakes of the queue.
    pub overtakings: u64,
}

/// A failure that the pool itself has seen.
pub(crate) fn lost(why: &str) -> DbError {
    DbError::connection_lost(why)
}
