//! The two ways to reach the database: the shared lane and leases.

use std::future::Future;
use std::time::{Duration, Instant};

use super::error::AcquireError;
use super::flight::{Failure, Flight, FlightReply, SingleStatement, Statement, TxStatus};
use super::value::{Description, StatementResult};

/// The latest instant by which an operation must finish, or none.
///
/// The transaction manager passes the time its turn has left with each
/// statement (§11.5(6)), and none with a commit already under way
/// (§11.5(5)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Deadline(Option<Instant>);

impl Deadline {
    /// No deadline.
    pub const NONE: Deadline = Deadline(None);

    /// A deadline at `instant`.
    pub fn at(instant: Instant) -> Deadline {
        Deadline(Some(instant))
    }

    /// A deadline `duration` after `now`; none if that instant cannot be
    /// represented.
    pub fn after(now: Instant, duration: Duration) -> Deadline {
        Deadline(now.checked_add(duration))
    }

    /// The instant, if there is a deadline.
    pub fn instant(&self) -> Option<Instant> {
        self.0
    }

    /// Whether there is a deadline.
    pub fn is_bounded(&self) -> bool {
        self.0.is_some()
    }

    /// Whether the deadline has passed at `now` (never, without one).
    pub fn has_passed(&self, now: Instant) -> bool {
        self.0.is_some_and(|instant| instant <= now)
    }

    /// The time left at `now`: `None` without a deadline, zero once passed.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        self.0.map(|instant| instant.saturating_duration_since(now))
    }

    /// The earlier of two deadlines.
    pub fn min(self, other: Deadline) -> Deadline {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Deadline(Some(a.min(b))),
            (Some(a), None) | (None, Some(a)) => Deadline(Some(a)),
            (None, None) => Deadline::NONE,
        }
    }
}

/// What the data runtime asks of a database (plan ch. 4.9): statements on
/// the shared lane, leases for transactions, and descriptions of
/// statements.
///
/// Implemented by the client of T-PG-02 and T-PG-03, by
/// [`FakeDatabase`](crate::api::fake::FakeDatabase), and by
/// [`Recorder`](crate::api::fake::Recorder). The runtime is generic over it.
///
/// # Threads
///
/// Workers are threads with single-threaded executors (plan ch. 4.7), and a
/// turn's futures hold values of its region, so no future or handle of this
/// trait is required to be `Send`. An implementation gives each worker its
/// own value. The connections behind these values are not shared out among
/// the workers: one bound, `database.pool` (§25.2), holds for the whole
/// process, and all workers wait in one queue. So a worker can have every
/// connection for a while, or none.
///
/// # Deadlines and dropped futures
///
/// A future that is dropped before it completes abandons its operation; the
/// rules for each method say what that leaves behind. When an operation's
/// deadline has already passed at the call, nothing is sent and the result
/// is a failure of kind [`Cancelled`](crate::api::ErrorKind::Cancelled) that
/// is not in doubt (or [`AcquireError::DeadlinePassed`] for a lease).
pub trait Database {
    /// A connection held for one transaction.
    type Lease: Lease;

    /// Leases a connection for a transaction, waiting in a fair queue until
    /// one is free or `deadline` passes ([`AcquireError::DeadlinePassed`]).
    ///
    /// The transaction manager calls this at a turn's first statement
    /// (§19.2(1)), not at the start of the turn. The lease starts in
    /// [`TxStatus::Idle`] with no session state left by an earlier holder.
    /// If the future is dropped before it completes, no lease is granted: the
    /// request leaves the queue, and a connection being opened or made ready
    /// for it goes back to the pool or is closed.
    fn lease(&self, deadline: Deadline) -> impl Future<Output = Result<Self::Lease, AcquireError>>;

    /// Runs one statement on the shared lane: outside any transaction, so its
    /// effect is committed as soon as it completes (§19.2(4)), on a
    /// connection that pipelines the statements of many turns.
    ///
    /// The statement's text is not inspected ([`SingleStatement`]). The
    /// implementation checks the transaction status the server reports after
    /// each statement on the lane. A connection whose status is not
    /// [`TxStatus::Idle`] (a statement such as `BEGIN` opened a transaction)
    /// serves no further statement: it is closed, which makes the server
    /// roll that transaction back, and the statement and every statement
    /// pipelined after it on that connection fail with
    /// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost), in doubt
    /// (on a pipelined connection they were already sent, so they may have
    /// run inside the transaction it opened, and one of them may have ended
    /// it). So no statement is sent on a connection after it reported a
    /// status other than Idle, and every statement that may have run in a
    /// transaction it did not open is reported as failed, in doubt; none is
    /// reported as committed. Session state that a statement changes
    /// (`SET`, `set_config`, an advisory lock) is not visible to the client
    /// and is not detected, so it must not reach the shared lane. The
    /// runtime cannot tell it from a statement's text, since it does not
    /// parse SQL (§20.1(1)); what it can tell is who wrote the text. So the
    /// guidance for the data runtime (T-DR-03) is: statements the runtime
    /// generates itself may use the shared lane, and statements whose text
    /// comes from the application (`sql` literals, §20.1) go on a lease,
    /// whose return discards session state (see [`Lease`]; specification
    /// issue SFI-48).
    ///
    /// The statement runs as an implicit transaction, which commits at the
    /// flight's `Sync`, after the statement was answered: an error the
    /// server reports there (a deferred constraint, say) is the statement's
    /// failure, and a connection lost there leaves it in doubt. The
    /// failure's step is always 0, and it is in doubt only if its kind is
    /// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost) or
    /// [`Cancelled`](crate::api::ErrorKind::Cancelled)
    /// ([`Recording::shared`](crate::api::fake::Recording::shared) checks
    /// both).
    ///
    /// Cancellation on the shared lane sends no cancel request: such a
    /// request stops whatever the connection's backend is running, and on a
    /// pipelined connection that may by then be another turn's statement.
    /// If the deadline passes before the reply, the implementation stops
    /// waiting, discards the reply when it comes, and reports the statement
    /// [`Cancelled`](crate::api::ErrorKind::Cancelled), **in doubt**: it may
    /// still run and, if it writes, commit. A dropped future (the turn was
    /// stopped, §11.5(3)) leaves the statement the same way, with no reply
    /// to report it in. Leases differ: a `send` dropped while its flight is
    /// out sends a cancel request for the lease's own connection
    /// ([`Lease::send`], built by T-PG-03). Specification issue SFI-49.
    fn run_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> impl Future<Output = Result<StatementResult, Failure>>;

    /// [`Database::run_shared`], together with the time from the call until a
    /// connection first took the statement; if none did, until the call
    /// ended. With this the caller can tell a database that is slow from one whose
    /// connections are all in use.
    ///
    /// An implementation that does not measure it says zero, as this one
    /// does.
    fn run_shared_timed(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> impl Future<Output = (Result<StatementResult, Failure>, Duration)> {
        async move {
            let result = self.run_shared(statement, deadline).await;
            (result, Duration::ZERO)
        }
    }

    /// Describes a statement without running it: the server parses it and
    /// reports the parameter types it resolved (unspecified types are
    /// inferred) and the result columns (§20.3). The statement has no
    /// effect.
    ///
    /// Since a description has no effect, no failure of `describe` is in
    /// doubt, and its step is 0: the server's error; a
    /// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost) if the
    /// connection is lost; or, if the deadline passes or the future is
    /// dropped before the reply, a
    /// [`Cancelled`](crate::api::ErrorKind::Cancelled) failure, after which
    /// the implementation discards the reply when it comes. It sends no
    /// cancel request, for the shared lane's reason: the connection may be
    /// serving another turn's statement by then. [`Recording::describe`]
    /// checks that a failure is at step 0 and not in doubt.
    ///
    /// [`Recording::describe`]: crate::api::fake::Recording::describe
    fn describe(
        &self,
        statement: &Statement,
        deadline: Deadline,
    ) -> impl Future<Output = Result<Description, Failure>>;
}

/// A connection held by one turn for its transaction.
///
/// Flights go one at a time: [`Lease::send`] takes `&mut self`, so a turn
/// cannot have two flights outstanding on its lease.
///
/// # Returning the connection
///
/// Dropping the lease returns the connection. If a transaction is still
/// open (the turn failed or was cancelled), the implementation rolls it back
/// before the connection serves anyone else, or closes the connection. It
/// never hands out a connection in a transaction, with session state, or
/// with a statement of an earlier holder still running or still to be
/// answered (plan T-PG-03).
pub trait Lease {
    /// Sends a flight and reads its reply. A flight with no steps is a
    /// `Sync` alone, which reports the status.
    ///
    /// When `deadline` has already passed, or the lease is
    /// [`TxStatus::Broken`], nothing is sent and the reply is a failure at
    /// step 0 that is not in doubt ([`FlightReply::not_sent`]):
    /// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost) for a
    /// broken lease, [`Cancelled`](crate::api::ErrorKind::Cancelled) for the
    /// deadline. Which failures are in doubt is the rule of [`Failure`].
    ///
    /// If `deadline` passes while the reply is awaited, the implementation
    /// sends a cancel request; the reply then reports what the server
    /// answered (a step that failed with
    /// [`Cancelled`](crate::api::ErrorKind::Cancelled), or the flight's real
    /// outcome if it finished first). If the server does not answer within a
    /// short grace period after that, the implementation closes the
    /// connection and reports
    /// [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost), in doubt.
    ///
    /// If the future is dropped before it completes (this is how a turn's
    /// cancellation or deadline signal stops it while it waits, §11.5(3)),
    /// the flight is abandoned: it may or may not have run, in whole or in
    /// part. Then:
    ///
    /// - if any of the flight was written and its `ReadyForQuery` has not
    ///   been read, the implementation sends a cancel request for the
    ///   connection's backend, without waiting for its effect in the dropped
    ///   future, so that a statement still running stops and releases its
    ///   locks (closing the socket alone does not stop it: the server
    ///   notices a closed client only when it next reads or writes, or at
    ///   its `client_connection_check_interval` if that is set);
    /// - the lease is [`TxStatus::Broken`]: every later `send` fails at once
    ///   with `ConnectionLost`, not in doubt, without sending anything;
    /// - the connection serves no other holder until the cancel request has
    ///   been delivered and the connection has been read up to that
    ///   flight's `ReadyForQuery` and rolled back, or until it is closed, so
    ///   that a late cancel request cannot reach another holder's
    ///   statement. Dropping the lease lets the implementation do either.
    fn send(&mut self, flight: &Flight, deadline: Deadline) -> impl Future<Output = FlightReply>;

    /// The transaction status after the last flight; [`TxStatus::Idle`]
    /// before the first.
    fn status(&self) -> TxStatus;

    /// The holder's word that the session is as it was: every statement it
    /// has sent was written by the runtime itself, and none of those changes
    /// a setting, takes an advisory lock, makes a temporary table, listens or
    /// prepares. It holds until the next [`Lease::send`], so it is given
    /// last, before the lease is dropped.
    ///
    /// Without it an implementation discards the session when the lease is
    /// returned. That is always safe, and costs a round trip, and another
    /// one's worth for each statement that then has to be prepared again.
    /// Given wrongly, it hands one turn's session state to another. An open
    /// transaction is rolled back in either case.
    ///
    /// An implementation that has no use for it does nothing, as this one
    /// does.
    fn keep_session(&mut self) {}
}
