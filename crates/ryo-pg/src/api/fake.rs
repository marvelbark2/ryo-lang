//! A database that replays recorded flights, and the recorder that makes
//! recordings from any [`Database`].
//!
//! A [`Recording`] is plain data: the exchanges between a runtime and a
//! database, in order. It is written by hand in a test (with an injected
//! failure at any step, the commit included) or captured from a real server
//! by wrapping the client in a [`Recorder`]. A [`FakeDatabase`] then plays
//! the database's side: every call must be the next exchange of the
//! recording, with an equal flight, statement and parameters, and gets the
//! recorded reply. The fake simulates nothing: what a step does, which steps
//! are skipped and what status follows are all in the recorded
//! [`FlightReply`], built with the same checked constructors the real client
//! uses. A failure of the shared lane or of a description is checked
//! against the rules of [`Database::run_shared`] and [`Database::describe`]
//! when it is recorded, so a script cannot replay one that no database can
//! give.
//!
//! A call that does not match is a test failure: the fake panics with both
//! sides, and also remembers the mismatch so that [`FakeDatabase::verify`]
//! fails even if the panic was swallowed (in a spawned task, say). Call
//! `verify` at the end of a test: it also fails if exchanges are left over.
//!
//! ```
//! use std::sync::Arc;
//! use ryo_pg::api::fake::{DeadlineRule, FakeDatabase, Recording};
//! use ryo_pg::api::*;
//!
//! # tokio_test_block_on(async {
//! let insert = Arc::new(Statement::new("INSERT INTO t (v) VALUES ($1)", [TypeOid::INT8]).unwrap());
//! let mut params = Params::new();
//! params.push(TypeOid::INT8, Some(&7i64.to_be_bytes()));
//!
//! let mut flight = Flight::new();
//! flight.begin(Begin::new(Isolation::Serializable, Access::ReadWrite)).unwrap();
//! flight.execute(&insert, &params).unwrap();
//! flight.commit().unwrap();
//!
//! // The script: one lease, one flight whose commit cannot be serialised.
//! let mut script = Recording::new();
//! let lease = script.grant_lease(DeadlineRule::Any);
//! let error = DbError::server(SqlState::SERIALIZATION_FAILURE, Severity::Error, "could not serialize");
//! let reply = FlightReply::failed(
//!     &flight,
//!     vec![StatementResult::new(Rows::empty(), Some(1))],
//!     Failure::new(2, error),
//!     TxStatus::Idle,
//! ).unwrap();
//! script.flight(lease, flight.clone(), DeadlineRule::Unbounded, reply);
//! script.release(lease);
//!
//! let db = FakeDatabase::new(script);
//! let mut held = db.lease(Deadline::NONE).await.unwrap();
//! let reply = held.send(&flight, Deadline::NONE).await;
//! assert!(reply.failure().unwrap().kind().is_retryable());
//! drop(held);
//! db.verify();
//! # });
//! # fn tokio_test_block_on<F: std::future::Future>(f: F) -> F::Output {
//! #     // The fake's futures are ready at their first poll.
//! #     let mut f = std::pin::pin!(f);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     match f.as_mut().poll(&mut cx) { std::task::Poll::Ready(v) => v, _ => unreachable!() }
//! # }
//! ```

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::db::{Database, Deadline, Lease};
use super::error::{AcquireError, DbError, ErrorKind};
use super::flight::{
    Failure, Flight, FlightReply, ReplyError, SingleStatement, Statement, TxStatus,
};
use super::value::{Description, StatementResult};

/// A lease of a recording, numbered in the order leases were granted, from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LeaseId(pub u32);

/// What the deadline of a call must be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DeadlineRule {
    /// Any deadline, or none.
    #[default]
    Any,
    /// No deadline (as for a commit, §11.5(5)).
    Unbounded,
    /// Some deadline.
    Bounded,
}

impl DeadlineRule {
    /// The rule that a recording keeps for a call made with `deadline`.
    pub fn of(deadline: Deadline) -> DeadlineRule {
        if deadline.is_bounded() {
            DeadlineRule::Bounded
        } else {
            DeadlineRule::Unbounded
        }
    }

    /// Whether `deadline` satisfies the rule.
    pub fn admits(self, deadline: Deadline) -> bool {
        match self {
            DeadlineRule::Any => true,
            DeadlineRule::Unbounded => !deadline.is_bounded(),
            DeadlineRule::Bounded => deadline.is_bounded(),
        }
    }
}

/// One exchange between the runtime and the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exchange {
    /// A call of [`Database::lease`].
    Lease {
        /// The deadline the call must have.
        deadline: DeadlineRule,
        /// The lease granted, or why none was.
        reply: Result<LeaseId, AcquireError>,
    },
    /// A call of [`Lease::send`].
    Flight {
        /// The lease it is sent on.
        lease: LeaseId,
        /// The flight, which the call's must equal.
        flight: Flight,
        /// The deadline the call must have.
        deadline: DeadlineRule,
        /// The reply.
        reply: FlightReply,
    },
    /// A lease was dropped.
    Release {
        /// The lease.
        lease: LeaseId,
    },
    /// A call of [`Database::run_shared`].
    Shared {
        /// The statement and parameters, which the call's must equal.
        statement: SingleStatement,
        /// The deadline the call must have.
        deadline: DeadlineRule,
        /// The reply.
        reply: Result<StatementResult, Failure>,
    },
    /// A call of [`Database::describe`].
    Describe {
        /// The statement, which the call's must equal.
        statement: Statement,
        /// The deadline the call must have.
        deadline: DeadlineRule,
        /// The reply.
        reply: Result<Description, Failure>,
    },
}

/// The exchanges of a run, in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    exchanges: Vec<Exchange>,
    leases: u32,
}

impl Recording {
    /// No exchanges.
    pub fn new() -> Recording {
        Recording::default()
    }

    /// Expects a lease request and grants the next lease.
    pub fn grant_lease(&mut self, deadline: DeadlineRule) -> LeaseId {
        let lease = LeaseId(self.leases);
        self.leases += 1;
        self.exchanges.push(Exchange::Lease {
            deadline,
            reply: Ok(lease),
        });
        lease
    }

    /// Expects a lease request and refuses it.
    pub fn refuse_lease(&mut self, deadline: DeadlineRule, error: AcquireError) {
        self.exchanges.push(Exchange::Lease {
            deadline,
            reply: Err(error),
        });
    }

    /// Expects `flight` on `lease` and answers `reply`.
    pub fn flight(
        &mut self,
        lease: LeaseId,
        flight: Flight,
        deadline: DeadlineRule,
        reply: FlightReply,
    ) {
        self.exchanges.push(Exchange::Flight {
            lease,
            flight,
            deadline,
            reply,
        });
    }

    /// Expects `lease` to be dropped.
    pub fn release(&mut self, lease: LeaseId) {
        self.exchanges.push(Exchange::Release { lease });
    }

    /// Expects `statement` on the shared lane and answers `reply`.
    ///
    /// A failure must be one the lane can report
    /// ([`Database::run_shared`]): at step 0 ([`ReplyError::StepOutOfRange`]),
    /// and in doubt only if its kind is
    /// [`ConnectionLost`](ErrorKind::ConnectionLost) or
    /// [`Cancelled`](ErrorKind::Cancelled) ([`ReplyError::DoubtfulKind`]).
    /// Otherwise nothing is recorded.
    pub fn shared(
        &mut self,
        statement: SingleStatement,
        deadline: DeadlineRule,
        reply: Result<StatementResult, Failure>,
    ) -> Result<(), ReplyError> {
        if let Err(failure) = &reply {
            check_shared(failure)?;
        }
        self.exchanges.push(Exchange::Shared {
            statement,
            deadline,
            reply,
        });
        Ok(())
    }

    /// Expects a description of `statement` and answers `reply`.
    ///
    /// A failure must be one a description can have
    /// ([`Database::describe`]): at step 0 ([`ReplyError::StepOutOfRange`])
    /// and never in doubt ([`ReplyError::DescriptionInDoubt`]). Otherwise
    /// nothing is recorded.
    pub fn describe(
        &mut self,
        statement: Statement,
        deadline: DeadlineRule,
        reply: Result<Description, Failure>,
    ) -> Result<(), ReplyError> {
        if let Err(failure) = &reply {
            check_describe(failure)?;
        }
        self.exchanges.push(Exchange::Describe {
            statement,
            deadline,
            reply,
        });
        Ok(())
    }

    /// The exchanges, in order.
    pub fn exchanges(&self) -> &[Exchange] {
        &self.exchanges
    }
}

/// The rules of a shared-lane failure (see [`Database::run_shared`]).
fn check_shared(failure: &Failure) -> Result<(), ReplyError> {
    if failure.step() != 0 {
        return Err(ReplyError::StepOutOfRange);
    }
    let may_doubt = matches!(
        failure.kind(),
        ErrorKind::ConnectionLost | ErrorKind::Cancelled
    );
    if failure.is_in_doubt() && !may_doubt {
        return Err(ReplyError::DoubtfulKind);
    }
    Ok(())
}

/// The rules of a description's failure (see [`Database::describe`]).
fn check_describe(failure: &Failure) -> Result<(), ReplyError> {
    if failure.step() != 0 {
        return Err(ReplyError::StepOutOfRange);
    }
    if failure.is_in_doubt() {
        return Err(ReplyError::DescriptionInDoubt);
    }
    Ok(())
}

#[derive(Debug)]
struct Replay {
    script: Vec<Exchange>,
    next: usize,
    mismatch: Option<String>,
}

/// A [`Database`] that replays a [`Recording`].
///
/// Clones share the replay. Its futures are ready at their first poll; it
/// works on any executor and from any thread.
#[derive(Clone, Debug)]
pub struct FakeDatabase {
    replay: Arc<Mutex<Replay>>,
}

/// A lease of a [`FakeDatabase`].
#[derive(Debug)]
pub struct FakeLease {
    db: FakeDatabase,
    id: LeaseId,
    status: TxStatus,
}

impl FakeDatabase {
    /// A database that will play `recording`.
    pub fn new(recording: Recording) -> FakeDatabase {
        FakeDatabase {
            replay: Arc::new(Mutex::new(Replay {
                script: recording.exchanges,
                next: 0,
                mismatch: None,
            })),
        }
    }

    /// The number of exchanges not yet played.
    pub fn remaining(&self) -> usize {
        let replay = self.lock();
        replay.script.len() - replay.next
    }

    /// `Ok` if every exchange was played and every call matched; otherwise
    /// what went wrong.
    pub fn check(&self) -> Result<(), String> {
        let replay = self.lock();
        if let Some(mismatch) = &replay.mismatch {
            return Err(mismatch.clone());
        }
        if replay.next < replay.script.len() {
            return Err(format!(
                "fake database: {} exchange(s) not played, the next being #{}: {:?}",
                replay.script.len() - replay.next,
                replay.next,
                replay.script[replay.next]
            ));
        }
        Ok(())
    }

    /// Panics unless [`FakeDatabase::check`] is `Ok`.
    pub fn verify(&self) {
        if let Err(message) = self.check() {
            panic!("{message}");
        }
    }

    fn lock(&self) -> MutexGuard<'_, Replay> {
        self.replay.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the next exchange if `accept` maps it to a reply; otherwise
    /// records the mismatch and panics.
    fn take<R>(&self, call: &dyn fmt::Debug, accept: impl FnOnce(&Exchange) -> Option<R>) -> R {
        let message = {
            let mut replay = self.lock();
            let next = replay.next;
            let outcome = replay.script.get(next).map(|exchange| {
                accept(exchange).ok_or_else(|| {
                    format!(
                        "fake database: exchange #{next} does not match\n  expected: {exchange:?}\n  got:      {call:?}"
                    )
                })
            });
            let message = match outcome {
                Some(Ok(reply)) => {
                    replay.next += 1;
                    return reply;
                }
                Some(Err(message)) => message,
                None => format!("fake database: no exchange left (#{next})\n  got: {call:?}"),
            };
            replay.mismatch.get_or_insert_with(|| message.clone());
            message
        };
        panic!("{message}");
    }
}

#[derive(Debug)]
#[allow(dead_code)] // Read through `Debug` in mismatch messages.
enum Call<'a> {
    Lease {
        deadline: Deadline,
    },
    Flight {
        lease: LeaseId,
        flight: &'a Flight,
        deadline: Deadline,
    },
    Shared {
        statement: &'a SingleStatement,
        deadline: Deadline,
    },
    Describe {
        statement: &'a Statement,
        deadline: Deadline,
    },
}

impl Database for FakeDatabase {
    type Lease = FakeLease;

    async fn lease(&self, deadline: Deadline) -> Result<FakeLease, AcquireError> {
        let reply = self.take(&Call::Lease { deadline }, |exchange| match exchange {
            Exchange::Lease {
                deadline: rule,
                reply,
            } if rule.admits(deadline) => Some(reply.clone()),
            _ => None,
        });
        let id = reply?;
        Ok(FakeLease {
            db: self.clone(),
            id,
            status: TxStatus::Idle,
        })
    }

    async fn run_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> Result<StatementResult, Failure> {
        self.take(
            &Call::Shared {
                statement,
                deadline,
            },
            |exchange| match exchange {
                Exchange::Shared {
                    statement: expected,
                    deadline: rule,
                    reply,
                } if expected == statement && rule.admits(deadline) => Some(reply.clone()),
                _ => None,
            },
        )
    }

    async fn describe(
        &self,
        statement: &Statement,
        deadline: Deadline,
    ) -> Result<Description, Failure> {
        self.take(
            &Call::Describe {
                statement,
                deadline,
            },
            |exchange| match exchange {
                Exchange::Describe {
                    statement: expected,
                    deadline: rule,
                    reply,
                } if expected == statement && rule.admits(deadline) => Some(reply.clone()),
                _ => None,
            },
        )
    }
}

impl Lease for FakeLease {
    async fn send(&mut self, flight: &Flight, deadline: Deadline) -> FlightReply {
        let id = self.id;
        let reply = self.db.take(
            &Call::Flight {
                lease: id,
                flight,
                deadline,
            },
            |exchange| match exchange {
                Exchange::Flight {
                    lease,
                    flight: expected,
                    deadline: rule,
                    reply,
                } if *lease == id && expected == flight && rule.admits(deadline) => {
                    Some(reply.clone())
                }
                _ => None,
            },
        );
        self.status = reply.status();
        reply
    }

    fn status(&self) -> TxStatus {
        self.status
    }
}

impl Drop for FakeLease {
    /// Plays the `Release` exchange. A mismatch is recorded for
    /// [`FakeDatabase::verify`] but does not panic here: a panic in `drop`
    /// during unwinding would abort the test process.
    fn drop(&mut self) {
        let mut replay = self.db.lock();
        let next = replay.next;
        match replay.script.get(next) {
            Some(Exchange::Release { lease }) if *lease == self.id => replay.next += 1,
            other => {
                let message = format!(
                    "fake database: exchange #{next} does not match\n  expected: {other:?}\n  got:      Release {{ lease: {:?} }}",
                    self.id
                );
                replay.mismatch.get_or_insert(message);
            }
        }
    }
}

#[derive(Debug, Default)]
struct Log {
    recording: Recording,
}

/// A [`Database`] that passes every call to another and records the
/// exchanges, for replay by a [`FakeDatabase`].
///
/// Exchanges are recorded as they complete, so calls made concurrently are
/// recorded in the order their replies arrived, and a replay must make them
/// in that order.
///
/// A flight's reply was built by the checked constructors of
/// [`FlightReply`]; a failure of the shared lane or of a description is
/// checked when it is recorded ([`Recording::shared`],
/// [`Recording::describe`]). If the database recorded answers one that
/// breaks those rules, the recorder panics: the database under test broke
/// the contract.
#[derive(Debug)]
pub struct Recorder<D> {
    inner: D,
    log: Arc<Mutex<Log>>,
}

/// A lease of a [`Recorder`].
#[derive(Debug)]
pub struct RecordingLease<L> {
    inner: L,
    id: LeaseId,
    log: Arc<Mutex<Log>>,
}

impl<D> Recorder<D> {
    /// A recorder around `inner`.
    pub fn new(inner: D) -> Recorder<D> {
        Recorder {
            inner,
            log: Arc::default(),
        }
    }

    /// The database recorded.
    pub fn inner(&self) -> &D {
        &self.inner
    }

    /// The exchanges so far.
    pub fn recording(&self) -> Recording {
        lock(&self.log).recording.clone()
    }
}

impl<D> Recorder<D> {
    fn record_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
        reply: &Result<StatementResult, Failure>,
    ) {
        let recorded = lock(&self.log).recording.shared(
            statement.clone(),
            DeadlineRule::of(deadline),
            reply.clone(),
        );
        if let Err(error) = recorded {
            panic!("recorder: the shared lane answered a failure it cannot report: {error}");
        }
    }
}

fn lock(log: &Mutex<Log>) -> MutexGuard<'_, Log> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<D: Database> Database for Recorder<D> {
    type Lease = RecordingLease<D::Lease>;

    async fn lease(&self, deadline: Deadline) -> Result<Self::Lease, AcquireError> {
        let outcome = self.inner.lease(deadline).await;
        let mut log = lock(&self.log);
        let rule = DeadlineRule::of(deadline);
        match outcome {
            Ok(inner) => {
                let id = log.recording.grant_lease(rule);
                Ok(RecordingLease {
                    inner,
                    id,
                    log: Arc::clone(&self.log),
                })
            }
            Err(error) => {
                log.recording.refuse_lease(rule, error.clone());
                Err(error)
            }
        }
    }

    async fn run_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> Result<StatementResult, Failure> {
        let reply = self.inner.run_shared(statement, deadline).await;
        self.record_shared(statement, deadline, &reply);
        reply
    }

    /// Recorded as a call of [`Database::run_shared`]: a replay does not wait.
    async fn run_shared_timed(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> (Result<StatementResult, Failure>, Duration) {
        let (reply, waited) = self.inner.run_shared_timed(statement, deadline).await;
        self.record_shared(statement, deadline, &reply);
        (reply, waited)
    }

    async fn describe(
        &self,
        statement: &Statement,
        deadline: Deadline,
    ) -> Result<Description, Failure> {
        let reply = self.inner.describe(statement, deadline).await;
        let recorded = lock(&self.log).recording.describe(
            statement.clone(),
            DeadlineRule::of(deadline),
            reply.clone(),
        );
        if let Err(error) = recorded {
            panic!("recorder: a description answered a failure it cannot have: {error}");
        }
        reply
    }
}

impl<L: Lease> Lease for RecordingLease<L> {
    async fn send(&mut self, flight: &Flight, deadline: Deadline) -> FlightReply {
        let reply = self.inner.send(flight, deadline).await;
        lock(&self.log).recording.flight(
            self.id,
            flight.clone(),
            DeadlineRule::of(deadline),
            reply.clone(),
        );
        reply
    }

    fn status(&self) -> TxStatus {
        self.inner.status()
    }

    /// Passed on and not recorded: it changes no reply.
    fn keep_session(&mut self) {
        self.inner.keep_session();
    }
}

impl<L> Drop for RecordingLease<L> {
    fn drop(&mut self) {
        lock(&self.log).recording.release(self.id);
    }
}

/// A reply for a flight that failed because the connection was lost after it
/// was written: every step from `step` on is in doubt. A shorthand for
/// scripts that inject a lost connection.
pub fn lost_connection_reply(
    flight: &Flight,
    results: Vec<StatementResult>,
    step: usize,
) -> Result<FlightReply, super::flight::ReplyError> {
    FlightReply::failed(
        flight,
        results,
        Failure::in_doubt(step, DbError::connection_lost("connection lost (scripted)")),
        TxStatus::Broken,
    )
}
