//! Stopping a statement that runs: [`Canceller`]. Owned by T-PG-04
//! (Describe, errors, cancellation and notifications).
//!
//! PostgreSQL takes a request to stop what a session runs on a connection of
//! its own, which carries that one message and which the server then closes
//! without a word. The connection whose statement is to stop hears of it only
//! by the reply to its flight.
//!
//! # What the caller must keep to
//!
//! - **Until [`Canceller::request`] has returned, the connection gets no
//!   other flight.** The request stops whatever the session runs when the
//!   server passes it on, not the statement it was meant for. The end of the
//!   stream is the sign that it was passed on; it is what `request` waits
//!   for. (The reply to the flight that was to stop may be read meanwhile;
//!   nothing new may be sent.)
//! - **After an `Err`, or when the future was dropped, the connection is not
//!   used again.** The request may still be on its way, and nothing will say
//!   when it has arrived. This holds for every error, also where the text
//!   says that the server was not reached: there is no gain in telling the
//!   cases apart that would be worth one of them told wrong.
//! - **Never for a connection that several turns share**
//!   ([`Database::run_shared`](crate::api::Database::run_shared)): it would
//!   hit the statement of another.
//!
//! # What comes of it
//!
//! `Ok` is about the request alone: it has reached the session. How the
//! statement ended, only the reply to its flight tells:
//!
//! - a failure with the code 57014
//!   ([`ErrorKind::Cancelled`](crate::api::ErrorKind::Cancelled)): the step
//!   was stopped, the steps after it were skipped. That step can be the
//!   `COMMIT`, while a deferred trigger runs; then nothing was stored;
//! - its result, where that was ready before the request came.
//!
//! If the session has nothing to stop any more, the request has no effect.
//!
//! # Example
//!
//! ```no_run
//! # use std::time::{Duration, Instant};
//! # use ryo_pg::api::{Deadline, Flight, FlightReply};
//! # use ryo_pg::cancel::Canceller;
//! # use ryo_pg::conn::{Conn, Connector, Unprepared};
//! async fn at_most(
//!     connector: &Connector,
//!     conn: &mut Conn,
//!     flight: &Flight,
//!     time: Duration,
//! ) -> FlightReply {
//!     let mut pending = conn.send(flight, &mut Unprepared);
//!     if let Ok(reply) = tokio::time::timeout(time, conn.reply(&mut pending)).await {
//!         return reply;
//!     }
//!     let grace = Deadline::after(Instant::now(), Duration::from_secs(1));
//!     let passed_on = match Canceller::of(connector, conn) {
//!         Some(canceller) => canceller.request(grace).await.is_ok(),
//!         None => false,
//!     };
//!     if !passed_on {
//!         conn.close_now("a statement could not be cancelled");
//!     }
//!     conn.reply(&mut pending).await
//! }
//! ```
//!
//! # Alternatives rejected
//!
//! - **A method of `Conn`**: whoever stops a statement often has no
//!   connection in hand. A lease that is dropped gives its connection away and
//!   leaves the request to a task; a value that borrows nothing can go there.
//! - **Not waiting for the end of the stream**, as `PQcancel` of old did not:
//!   the request then reaches statements that were sent after it.
//! - **`SELECT pg_cancel_backend(…)`** on another session: it needs a free
//!   session just when all may be busy, and the right to signal the process.
//! - **Trying again** after a failure: the first request may still arrive.
//! - **Telling "never sent" from "not known"** in the error: see above. The
//!   pool of this crate, which has a use for it, asks for that.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::api::{DbError, Deadline};
use crate::conn::{BackendKey, Channel, Conn, ConnectError, Connector, Peer};

/// How a cancel request ended, for whoever wants to go on with the connection
/// where that is safe.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// It is over, with the server's word for it.
    Over,
    /// No byte of it left: it stops nothing, now or later.
    Unsent(DbError),
    /// It left, or a part of it, and nobody has seen its end. It can still
    /// stop whatever the session runs by then.
    Stray(DbError),
}

/// Sends cancel requests for one session.
///
/// It holds nothing of the connection, so it can be made in advance, cloned,
/// and given to a task that outlives the connection's owner. (The future of
/// [`Canceller::request`] is not `Send`: a task on the same thread runs it.)
///
/// Its [`Debug`](std::fmt::Debug) form does not have the secret that lets the
/// server believe the request.
#[derive(Clone, Debug)]
pub struct Canceller {
    connector: Connector,
    peer: Peer,
    key: BackendKey,
}

impl Canceller {
    /// For the session of `conn`, which `connector` opened. `None` if the
    /// server gave no key for it ([`Conn::backend_key`]): its statements
    /// cannot be stopped.
    pub fn of(connector: &Connector, conn: &Conn) -> Option<Canceller> {
        Some(Canceller {
            connector: connector.clone(),
            peer: conn.peer().clone(),
            key: conn.backend_key()?,
        })
    }

    /// Asks the server to stop what the session runs, and waits until it has
    /// passed that on. The [module](self) says what `Ok` and `Err` allow the
    /// caller to do with the connection.
    ///
    /// The request takes the way that the connection has: to the same
    /// address, and over TLS if that is. All of it ends by `deadline` or
    /// after the `connect_timeout` of the settings, whichever comes first. If
    /// the deadline has passed at the call, nothing is sent.
    ///
    /// The error has the kind [`Cancelled`](crate::api::ErrorKind::Cancelled)
    /// if the time was up, and otherwise says what went wrong on the way.
    pub async fn request(&self, deadline: Deadline) -> Result<(), DbError> {
        match self.outcome(deadline, || ()).await {
            Outcome::Over => Ok(()),
            Outcome::Unsent(error) | Outcome::Stray(error) => Err(error),
        }
    }

    /// The same as [`Canceller::request`], and tells a request that never left
    /// from one whose end nobody saw. `leaves` is called right before the
    /// first byte is written.
    pub(crate) async fn outcome(&self, deadline: Deadline, leaves: impl FnOnce()) -> Outcome {
        let timeout = self.connector.settings().connect_timeout();
        let limit = Deadline::after(std::time::Instant::now(), timeout).min(deadline);
        let channel = match self.connector.dial(&self.peer, limit).await {
            Ok(channel) => channel,
            Err(error @ ConnectError::TimedOut { .. }) => {
                let error = DbError::cancelled(format!("no cancel request: {error}"));
                return Outcome::Unsent(error);
            }
            Err(error) => return Outcome::Unsent(error.into_db_error()),
        };
        leaves();
        let passed_on = self.pass_on(channel);
        let outcome = match limit.instant() {
            Some(end) => tokio::time::timeout_at(end.into(), passed_on).await,
            None => Ok(passed_on.await),
        };
        match outcome {
            Ok(Ok(())) => Outcome::Over,
            Ok(Err(error)) => Outcome::Stray(error),
            Err(_) => Outcome::Stray(DbError::cancelled(
                "the server did not confirm a cancel request in time",
            )),
        }
    }

    async fn pass_on(&self, mut channel: Channel) -> Result<(), DbError> {
        let lost = |error: std::io::Error| {
            DbError::connection_lost(format!("a cancel request was not confirmed: {error}"))
        };
        channel
            .write_all(&self.key.cancel_request())
            .await
            .map_err(lost)?;
        channel.flush().await.map_err(lost)?;
        match channel.read(&mut [0; 64]).await {
            Ok(0) => Ok(()),
            // Over TLS: the end of the stream without the server's goodbye.
            // Whoever could forge that could as well keep the request back.
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(()),
            Err(error) => Err(lost(error)),
            // A server that did as asked says nothing. One that could not
            // start a process for the connection says so.
            Ok(_) => Err(DbError::connection_lost(
                "the server answered a cancel request instead of closing the connection",
            )),
        }
    }
}
