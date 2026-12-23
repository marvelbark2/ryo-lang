//! Opening connections, in tasks of a worker.
//!
//! A task opens for the pool and not for one who waits: if each waiter opened
//! its own, deadlines shorter than an opening would break every one off and
//! nobody would ever have a connection.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::rc::Rc;
use std::sync::Arc;

use super::plans::Cache;
use super::queue::{Attempt, Role};
use super::shared::{Held, Shared};
use super::worker::{Seat, Worker};
use crate::api::{DbError, Deadline};
use crate::conn::Conn;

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
pub(super) async fn run(worker: Rc<Worker>) {
    let mut opener = Opener {
        worker: Rc::clone(&worker),
        counted: true,
        attempting: false,
    };
    let shared = &worker.shared;
    let me = Some(&worker.link);
    loop {
        let (attempt, started) = shared.with(me, |queue, now, _| (queue.attempt(now), now));
        match attempt {
            Attempt::Stop => {
                opener.counted = false;
                return;
            }
            Attempt::Pause(until) => {
                tokio::select! {
                    () = tokio::time::sleep_until(until.into()) => {}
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

/// One attempt. Whoever waits meanwhile is told when it has lasted too long
/// for them, though this attempt has not failed yet.
async fn connect(worker: &Worker) -> Result<Conn, DbError> {
    let shared = &worker.shared;
    let mut connecting = std::pin::pin!(shared.connector.connect(Deadline::NONE));
    loop {
        let down_at = shared.with(Some(&worker.link), |queue, now, _| {
            queue.down_at().filter(|at| *at > now)
        });
        let Some(at) = down_at else {
            return connecting.await.map_err(|error| error.into_db_error());
        };
        tokio::select! {
            done = &mut connecting => return done.map_err(|error| error.into_db_error()),
            () = tokio::time::sleep_until(at.into()) => {
                shared.with(Some(&worker.link), |queue, now, fx| queue.tick(now, fx));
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
/// their hands. `None` if every connection that may be open is.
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
    let opened = shared.connector.connect(deadline).await;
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
            Err(error.into_db_error())
        }
    }
}
