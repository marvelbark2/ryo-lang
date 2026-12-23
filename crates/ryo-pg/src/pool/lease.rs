//! A connection that one turn has to itself until it drops it.

use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use super::cancel::{Cancelling, Request, cancel};
use super::queue::{End, Number, Refusal, Role};
use super::ready::{How, Reset, rollback};
use super::shared::{Held, Phase};
use super::worker::{Call, Comer, Job, Seat, Stop, Unserved, User, acquire, refused};
use super::{lost, worker::Worker};
use crate::api::{
    DbError, Deadline, ErrorKind, Flight, FlightReply, Lease, StatementSlot, TxStatus,
};
use crate::conn::{Conn, Message, Pending};

/// The lease of a [`WorkerDb`](super::WorkerDb): one connection, for one
/// transaction after another, until it is dropped.
///
/// Dropping it never waits and never panics. Where the connection goes, and
/// what [`Lease::keep_session`] saves, is told in the documentation of the
/// [module](super).
pub struct PoolLease {
    /// `None` when there is none: it was lost, given up, or was dead and the
    /// wait for another one ended without one.
    seat: Option<Seat>,
    /// The place in the queue that it was given for.
    number: Number,
    /// Why nothing more is sent, if so.
    broken: Option<DbError>,
    /// Whether anything was ever sent: from then on this connection is the
    /// only one that has the turn's transaction.
    sent: bool,
    /// The word of [`Lease::keep_session`].
    keep: bool,
    /// Whether a cancel request may still arrive at the server. Then nothing
    /// more is sent on this connection: the request could stop it.
    stray: bool,
    /// The request under way.
    cancelling: Option<Cancelling>,
    /// The bytes that the connection had written before the last sending.
    written: u64,
    /// Whether that was the second sending of a flight.
    again: bool,
    /// Last, so that the worker's task is there for all of the above.
    user: User,
}

impl PoolLease {
    pub(super) fn new(user: User, number: Number, seat: Seat) -> PoolLease {
        PoolLease {
            seat: Some(seat),
            number,
            broken: None,
            sent: false,
            keep: false,
            stray: false,
            cancelling: None,
            written: 0,
            again: false,
            user,
        }
    }

    /// Sends the flight on the connection there is, or on another one if that
    /// is dead and nothing was sent on it.
    async fn deliver(&mut self, flight: &Flight, deadline: Deadline) -> FlightReply {
        let mut again = false;
        loop {
            if self
                .seat
                .as_mut()
                .is_none_or(|seat| seat.conn().is_broken())
                && let Err(unserved) = self.replace(deadline).await
            {
                return self.unserved(flight, unserved);
            }
            let first = !self.sent;
            self.again = again;
            let (reply, out_of_date) = self.once(flight, deadline).await;
            if std::mem::take(&mut self.again) && !was_never_sent(&reply) {
                self.count_again();
            }
            if was_never_sent(&reply) && first {
                continue;
            }
            self.sent = true;
            if reply.status() == TxStatus::Broken {
                self.lose();
                return reply;
            }
            // What was prepared for the first statement is out of date, so
            // nothing of the flight ran but its `BEGIN`. (Had a statement
            // before it been answered, its text could have been `COMMIT`.)
            if out_of_date != Some(StatementSlot(0)) || !first || again {
                return reply;
            }
            again = true;
            let late =
                || DbError::cancelled("the statement was to be sent again, and time ran out");
            if deadline.has_passed(Instant::now()) {
                return not_sent(flight, late(), reply.status());
            }
            if reply.status() != TxStatus::Idle {
                let (rolled_back, _) = self.once(rollback(), deadline).await;
                match rolled_back.status() {
                    TxStatus::Idle
                        if rolled_back.is_ok() && !deadline.has_passed(Instant::now()) => {}
                    TxStatus::Broken => {
                        self.lose();
                        let error = self.broken.clone();
                        let error = error.unwrap_or_else(|| lost("the connection was lost"));
                        return not_sent(flight, error, TxStatus::Broken);
                    }
                    status => return not_sent(flight, late(), status),
                }
            }
        }
    }

    fn count_again(&self) {
        self.user.worker().link.counts.again.add(1);
    }

    /// One sending of a flight and the end of it, whatever that is. Also the
    /// slot of the statement that was refused as out of date.
    async fn once(
        &mut self,
        flight: &Flight,
        deadline: Deadline,
    ) -> (FlightReply, Option<StatementSlot>) {
        let worker = self.user.worker();
        let Some(seat) = &mut self.seat else {
            unreachable!("there is a connection, or `replace` has said why not");
        };
        let shared = &worker.shared;
        let counts = &worker.link.counts;
        let grace = shared.limits.grace;
        let Held { conn, plans, .. } = seat.held();
        self.written = conn.traffic().bytes_out;
        let (mut closes, mut pending, uses) = plans.send(conn, flight, shared.schema(), counts);
        let reading = answer(conn, &mut closes, &mut pending);
        let reply = match worker.unless(deadline, reading).await {
            Ok(reply) => reply,
            // The connection still knows its place in the reply.
            Err(Stop::Deadline) => {
                stop(worker, conn, &mut self.cancelling, &mut self.stray).await;
                let reading = answer(conn, &mut closes, &mut pending);
                match tokio::time::timeout(grace, reading).await {
                    // Cancelled, or finished before the request arrived.
                    Ok(reply) => reply,
                    // Silence. The request may have come before the statement
                    // had begun, or before the rest of the flight: once more,
                    // since a closed socket stops nothing.
                    Err(_) => {
                        stop(worker, conn, &mut self.cancelling, &mut self.stray).await;
                        let reading = answer(conn, &mut closes, &mut pending);
                        match tokio::time::timeout(grace, reading).await {
                            Ok(reply) => reply,
                            Err(_) => {
                                conn.close_now("the server did not answer after a cancel request");
                                conn.reply(&mut pending).await
                            }
                        }
                    }
                }
            }
            Err(Stop::Forced) => {
                // A request would undo a commit that the server otherwise
                // finishes on its own (§11.5(5)).
                if flight.commit_step().is_none() {
                    stop(worker, conn, &mut self.cancelling, &mut self.stray).await;
                }
                conn.close_now("the pool was closed");
                conn.reply(&mut pending).await
            }
        };
        let out_of_date = plans.learn(&pending, &uses, &reply, counts);
        if out_of_date.is_some() {
            shared.schema_changed(plans.began());
        }
        (reply, out_of_date)
    }

    /// Takes another connection in place of one that was dead, or of none.
    async fn replace(&mut self, deadline: Deadline) -> Result<(), Unserved> {
        let worker = self.user.worker();
        if let Some(refusal) = worker.refuses() {
            return Err(Unserved::Refused(refusal));
        }
        let comer = Comer::Back(self.seat.take(), self.number);
        let (number, seat) = acquire(worker, Role::Lease, deadline, comer).await?;
        self.number = number;
        self.seat = Some(seat);
        Ok(())
    }

    /// The reply to a flight for which there was no connection.
    fn unserved(&mut self, flight: &Flight, unserved: Unserved) -> FlightReply {
        match unserved {
            // Nothing has happened yet: the next flight may find one.
            Unserved::Late => {
                let error = "no connection before the deadline: the one of the lease was dead";
                not_sent(flight, DbError::cancelled(error), TxStatus::Idle)
            }
            Unserved::Refused(refusal) => {
                let error = refused(refusal);
                self.broken = Some(error.clone());
                if let Some(seat) = self.seat.take() {
                    seat.close(End::Lost);
                }
                not_sent(flight, error, TxStatus::Broken)
            }
        }
    }

    /// The connection is gone, and with it the turn's transaction.
    fn lose(&mut self) {
        let Some(mut seat) = self.seat.take() else {
            return;
        };
        let why = seat.conn().lost().cloned();
        self.broken = Some(why.unwrap_or_else(|| lost("the connection was lost")));
        seat.close(End::Lost);
    }

    /// The future of [`Lease::send`] was dropped.
    fn give_up(&mut self) {
        self.broken = Some(lost(
            "an earlier flight was given up while its reply was awaited",
        ));
        let Some(mut seat) = self.seat.take() else {
            return;
        };
        let conn = seat.conn();
        if self.again && conn.traffic().bytes_out != self.written {
            self.count_again();
        }
        if conn.is_broken() {
            seat.close(End::Lost);
        } else if conn.replies_awaited() == 0 {
            // Between two sendings: no flight is out.
            self.hand_in(seat);
        } else if conn.traffic().bytes_out == self.written {
            // Not a byte has left. To read to the end would send the flight,
            // and a request to cancel it would be over before it ran.
            seat.close(End::Lost);
        } else {
            seat.begin_readying();
            let how = How::Flight {
                cancelling: self.cancelling.take(),
                stray: self.stray,
            };
            let worker = Rc::clone(seat.worker());
            worker.leave(Job::Reset(Reset { seat, how }));
        }
    }

    /// Returns a connection on which no reply is awaited.
    fn hand_in(&mut self, mut seat: Seat) {
        let worker = Rc::clone(seat.worker());
        let conn = seat.conn();
        if conn.is_broken() {
            seat.close(End::Lost);
        } else if self.stray {
            seat.close(End::AtReturn);
        } else if worker.shared.phase() == Phase::Forced {
            seat.close(End::Over);
        } else if self.keep && conn.status() == TxStatus::Idle {
            seat.give_back();
        } else {
            seat.begin_readying();
            worker.leave(Job::Reset(Reset {
                seat,
                how: How::Session { kept: self.keep },
            }));
        }
    }
}

/// Reads the reply to a flight, after the answer to the request that closed
/// names ahead of it.
async fn answer(conn: &mut Conn, closes: &mut bool, pending: &mut Pending<&Flight>) -> FlightReply {
    while *closes {
        // A connection that is lost here has not sent the flight, or does
        // not know it: the reply says which.
        if let Ok(Message::Ready(_)) | Err(_) = conn.message().await {
            *closes = false;
        }
    }
    conn.reply(pending).await
}

/// Sends a cancel request and waits until it is over, for the time of grace.
async fn stop(worker: &Worker, conn: &Conn, cancelling: &mut Option<Cancelling>, stray: &mut bool) {
    // Kept outside of this future: if the turn drops it, the request goes on
    // elsewhere and its end is still seen.
    let request = cancelling.insert(cancel(worker, conn, worker.shared.limits.grace));
    *stray |= request.await == Request::Stray;
    *cancelling = None;
}

/// Whether nothing of a flight left. A connection that is lost after a byte
/// of a flight with steps has left is in doubt, or was so before the reply
/// was complete; and to send a `Sync` alone once more does no harm.
fn was_never_sent(reply: &FlightReply) -> bool {
    reply.status() == TxStatus::Broken
        && reply.failure().is_some_and(|failure| {
            failure.kind() == ErrorKind::ConnectionLost
                && !failure.is_in_doubt()
                && failure.step() == 0
        })
}

/// The reply to a flight that was not sent.
fn not_sent(flight: &Flight, error: DbError, status: TxStatus) -> FlightReply {
    // Every caller gives a lost connection with `Broken`, or a cancelled
    // flight, and no error of the server's at severity `ERROR`.
    FlightReply::not_sent(flight, error, status)
        .unwrap_or_else(|error| unreachable!("a reply that breaks no rule was refused: {error}"))
}

impl Lease for PoolLease {
    async fn send(&mut self, flight: &Flight, deadline: Deadline) -> FlightReply {
        /// The lease while its flight is out.
        struct Sending<'a> {
            lease: &'a mut PoolLease,
            done: bool,
            _call: Call,
        }
        impl Drop for Sending<'_> {
            fn drop(&mut self) {
                if !self.done {
                    self.lease.give_up();
                }
            }
        }

        self.keep = false;
        if let Some(error) = &self.broken {
            return not_sent(flight, error.clone(), TxStatus::Broken);
        }
        if self.user.worker().shared.phase() == Phase::Forced {
            let error = refused(Refusal::Closed);
            self.broken = Some(error.clone());
            if let Some(seat) = self.seat.take() {
                seat.close(End::Over);
            }
            return not_sent(flight, error, TxStatus::Broken);
        }
        if self.stray {
            let error = lost("a cancel request whose end nobody saw may still arrive");
            self.broken = Some(error.clone());
            if let Some(seat) = self.seat.take() {
                seat.close(End::Lost);
            }
            return not_sent(flight, error, TxStatus::Broken);
        }
        if deadline.has_passed(Instant::now()) {
            let error = DbError::cancelled("the deadline had passed before the flight was sent");
            return not_sent(flight, error, self.status());
        }
        let call = Call::new(self.user.worker());
        let mut sending = Sending {
            lease: self,
            done: false,
            _call: call,
        };
        let reply = sending.lease.deliver(flight, deadline).await;
        sending.done = true;
        reply
    }

    fn status(&self) -> TxStatus {
        match (&self.broken, &self.seat) {
            (Some(_), _) => TxStatus::Broken,
            (None, Some(seat)) => seat.status(),
            (None, None) => TxStatus::Idle,
        }
    }

    fn keep_session(&mut self) {
        self.keep = true;
    }
}

impl Drop for PoolLease {
    fn drop(&mut self) {
        if let Some(seat) = self.seat.take() {
            self.hand_in(seat);
        }
    }
}

impl fmt::Debug for PoolLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PoolLease")
            .field("status", &self.status())
            .field("keep_session", &self.keep)
            .finish_non_exhaustive()
    }
}
