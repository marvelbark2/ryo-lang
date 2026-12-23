//! Opening connections, in tasks of a worker.
//!
//! A task opens for the pool and not for one who waits: if each waiter opened
//! its own, deadlines shorter than an opening would break every one off and
//! nobody would ever have a connection.

use std::future::Future;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use super::lost;
use super::plans::Cache;
use super::queue::{Attempt, Refusal, Role};
use super::shared::{Held, Phase, Shared};
use super::worker::{Seat, Worker};
use crate::api::{DbError, Deadline};
use crate::conn::{Conn, ConnectError, Message};

/// One who opens a connection, as the queue counts them. If it is dropped on
/// the way, the queue is told and asks for another one.
struct Opener {
    worker: Rc<Worker>,
    counted: bool,
    attempting: bool,
}

impl Drop for Opener {
    fn drop(&mut self) {
        if self.counted {
            let me = Some(&self.worker.link);
            let attempting = self.attempting;
            self.worker
                .shared
                .with(me, |queue, now, fx| queue.given_up(attempting, now, fx));
        }
    }
}

/// Opens one connection if one is still needed, or tries until none is.
///
/// Whoever runs this is counted as an opener already. So the future has what
/// tells the queue of its end from the beginning, and not from its first
/// poll: the worker can end before that.
pub(super) fn run(worker: Rc<Worker>) -> impl Future<Output = ()> {
    open(Opener {
        worker,
        counted: true,
        attempting: false,
    })
}

async fn open(mut opener: Opener) {
    let worker = Rc::clone(&opener.worker);
    let shared = &worker.shared;
    let me = Some(&worker.link);
    loop {
        // Counts every change from here on.
        let sooner = shared.sooner.notified();
        let (attempt, started) = shared.with(me, |queue, now, _| (queue.attempt(now), now));
        match attempt {
            Attempt::Stop => {
                opener.counted = false;
                return;
            }
            Attempt::Pause(until) => {
                tokio::select! {
                    () = tokio::time::sleep_until(until.into()) => {}
                    () = sooner => {}
                    () = worker.until_stopped() => {}
                }
                shared.with(me, |queue, now, fx| queue.tick(now, fx));
            }
            Attempt::Go => {
                opener.attempting = true;
                let opened = tokio::select! {
                    opened = connect(&worker) => opened,
                    () = worker.until_stopped() => return,
                };
                opener.attempting = false;
                match opened {
                    Ok(conn) => {
                        opener.counted = false;
                        let held = held(shared, &worker, conn);
                        let left =
                            shared.with(me, |queue, now, fx| queue.opened(held, None, now, fx));
                        if let Some(held) = left {
                            // The pool was closed meanwhile.
                            Arc::clone(shared).goodbye(held).await;
                        }
                        return;
                    }
                    Err(error) => {
                        let goes_on = shared.with(me, |queue, now, fx| {
                            queue.failed(started, error, random(), now, fx)
                        });
                        if !goes_on {
                            opener.counted = false;
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// One attempt. It has succeeded when the server has answered in the session,
/// be it to nothing at all. Some, a proxy without a server behind it for one,
/// let a client in and end the session at once. If that were a success, all
/// who wait would send the next attempt after it without a pause, for ever.
async fn attempt(shared: &Shared, deadline: Deadline) -> Result<Conn, DbError> {
    let connecting = shared.connector.connect(deadline).await;
    let mut conn = connecting.map_err(ConnectError::into_db_error)?;
    let answered = async {
        conn.request(|_| Ok(()))
            .map_err(|error| lost(&error.to_string()))?;
        while !matches!(conn.message().await?, Message::Ready(_)) {}
        Ok(())
    };
    // Not longer than this: while it lasts it is the one attempt that there
    // is after a failure.
    let limit = Deadline::after(Instant::now(), shared.limits.grace).min(deadline);
    let answered = match limit.instant() {
        None => answered.await,
        Some(at) => tokio::time::timeout_at(at.into(), answered)
            .await
            .unwrap_or_else(|_| {
                Err(lost(if deadline.has_passed(Instant::now()) {
                    "the deadline passed before the server had answered in a new session"
                } else {
                    "the server let a session in and did not answer in it"
                }))
            }),
    };
    answered.map(|()| conn)
}

/// An attempt of an opener. Whoever waits meanwhile is told when it has
/// lasted too long for them, though this attempt has not failed yet.
async fn connect(worker: &Worker) -> Result<Conn, DbError> {
    let shared = &worker.shared;
    let me = Some(&worker.link);
    let mut connecting = std::pin::pin!(attempt(shared, Deadline::NONE));
    loop {
        // Another attempt can fail while this one hangs, and patience runs
        // from then on. So this looks again before that can have ended.
        let patience = shared.limits.patience;
        let look = shared.with(me, |queue, now, _| {
            let told = queue.down_at().filter(|at| *at > now);
            told.map_or_else(|| Deadline::after(now, patience), Deadline::at)
        });
        let Some(at) = look.instant() else {
            return connecting.await;
        };
        tokio::select! {
            biased;
            done = &mut connecting => return done,
            () = tokio::time::sleep_until(at.into()) => {
                shared.with(me, |queue, now, fx| queue.tick(now, fx));
            }
        }
    }
}

/// A connection just opened by this worker.
pub(super) fn held(shared: &Shared, worker: &Worker, conn: Conn) -> Box<Held> {
    Box::new(Held {
        conn,
        plans: Cache::new(shared.limits.statements, shared.schema()),
        home: worker.home(),
    })
}

/// Some number: the standard library's hash keys are the only ones at hand
/// that are random.
fn random() -> u32 {
    let number = RandomState::new().build_hasher().finish();
    u32::try_from(number >> 32).unwrap_or(0)
}

/// One attempt outside the turn of the openers, for whoever wants to see how
/// it ends ([`Pool::check`](super::Pool::check)). The connection is kept in
/// their hands. `None` if every connection that may be open is. The end of
/// the pool breaks it off.
pub(super) async fn once(worker: &Rc<Worker>, deadline: Deadline) -> Result<Option<Seat>, DbError> {
    let shared = &worker.shared;
    let me = Some(&worker.link);
    match shared.with(me, |queue, _, _| queue.reserve()) {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(refusal) => return Err(super::worker::refused(refusal)),
    }
    let mut opener = Opener {
        worker: Rc::clone(worker),
        counted: true,
        attempting: true,
    };
    let opened = tokio::select! {
        biased;
        () = shared.reached(Phase::Closing) => {
            return Err(super::worker::refused(Refusal::Closed));
        }
        opened = attempt(shared, deadline) => opened,
    };
    opener.counted = false;
    match opened {
        Ok(conn) => {
            let held = held(shared, worker, conn);
            let role = Role::Description;
            let held = shared.with(me, |queue, now, fx| queue.opened(held, Some(role), now, fx));
            Ok(held.map(|held| Seat::new(worker, role, held)))
        }
        Err(error) => {
            shared.with(me, |queue, now, fx| queue.failed_alone(now, fx));
            Err(error)
        }
    }
}
