//! Making a connection ready for its next holder.
//!
//! What an earlier holder left behind goes, in this order: a statement that
//! still runs (cancelled, and its reply read to the end), an open
//! transaction (`ROLLBACK`), and whatever else the session keeps (`DISCARD
//! ALL`). Then the settings that values rely on are checked. A connection for
//! which any of this fails or takes too long is closed.

use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::cancel::{Cancelling, Request, cancel};
use super::queue::End;
use super::worker::Seat;
use crate::api::{Flight, Params, Statement, TxStatus};
use crate::conn::{Conn, Unprepared};

/// A connection that is to be made ready.
pub(super) struct Reset {
    /// In [`Place::Readying`](super::queue::Place::Readying).
    pub seat: Seat,
    pub how: How,
}

/// What an earlier holder may have left behind.
pub(super) enum How {
    /// A transaction; every reply was read. And any state of the session,
    /// unless the holder has given their word that there is none (`kept`).
    Session { kept: bool },
    /// A flight as well, whose reply was not read. The request to stop it is
    /// under way, or still to be sent. If an earlier request may still
    /// arrive (`stray`), the connection serves nobody any more.
    Flight {
        cancelling: Option<Cancelling>,
        stray: bool,
    },
    /// The answer to a description, and nothing else.
    Description,
}

/// The connection is not fit for anybody.
struct Unfit;

pub(super) async fn run(mut reset: Reset) {
    let worker = Rc::clone(reset.seat.worker());
    let limit = worker.shared.limits.ready;
    let made = tokio::select! {
        biased;
        made = tokio::time::timeout(limit, reset.make_ready()) => made.ok(),
        () = worker.until_forced() => None,
    };
    match made {
        Some(Ok(())) => reset.seat.give_back(),
        Some(Err(Unfit)) => reset.seat.close(End::AtReturn),
        // Silence. The server may have been waiting for the rest of the
        // flight when the last request came, and have got it since; and it
        // goes on with a statement whose client is gone.
        None => {
            let conn = reset.seat.conn();
            let runs = !conn.is_broken() && conn.replies_awaited() > 0;
            if runs && !matches!(reset.how, How::Description) {
                cancel(&worker, conn, worker.shared.limits.grace).await;
            }
            reset.seat.close(End::AtReturn);
        }
    }
}

impl Reset {
    async fn make_ready(&mut self) -> Result<(), Unfit> {
        let worker = Rc::clone(self.seat.worker());
        let held = self.seat.held();
        let conn = &mut held.conn;
        if let How::Flight { cancelling, stray } = &mut self.how {
            let limits = &worker.shared.limits;
            let request = cancelling.get_or_insert_with(|| cancel(&worker, conn, limits.ready));
            let request = request.await;
            *cancelling = None;
            if request != Request::Over || *stray {
                return Err(Unfit);
            }
            // The server drops a request that comes before the statement has
            // begun, so one that changes nothing is sent again.
            match tokio::time::timeout(limits.grace, read_to_the_end(conn)).await {
                Ok(read) => read?,
                Err(_) => {
                    // One that never left stops nothing later either, and
                    // the first may have worked: the reply can still come.
                    if cancel(&worker, conn, limits.ready).await == Request::Stray {
                        return Err(Unfit);
                    }
                }
            }
        }
        read_to_the_end(conn).await?;
        let discards = match self.how {
            How::Description => return Ok(()),
            How::Session { kept } => !kept,
            How::Flight { .. } => true,
        };
        // Two flights in one write. The second is alone in its own because
        // the server refuses it inside a transaction, which several steps
        // would make.
        let rollback = conn.status() != TxStatus::Idle;
        let flights = [
            rollback.then(|| conn.send(self::rollback(), &mut Unprepared)),
            discards.then(|| conn.send(discard(), &mut Unprepared)),
        ];
        for mut pending in flights.into_iter().flatten() {
            let reply = conn.reply(&mut pending).await;
            if !reply.is_ok() || reply.status() != TxStatus::Idle {
                return Err(Unfit);
            }
        }
        if discards {
            held.plans.discarded(worker.shared.schema());
            worker.link.counts.discards.add(1);
        }
        // The settings are checked when the seat is given back.
        Ok(())
    }
}

/// Reads what the server still owes. What was read stays read if this is
/// dropped.
async fn read_to_the_end(conn: &mut Conn) -> Result<(), Unfit> {
    while conn.replies_awaited() > 0 {
        conn.message().await.map_err(|_| Unfit)?;
    }
    Ok(())
}

/// `ROLLBACK`, which ends a failed transaction too, savepoints included.
pub(super) fn rollback() -> &'static Flight {
    static FLIGHT: OnceLock<Flight> = OnceLock::new();
    FLIGHT.get_or_init(|| {
        let mut flight = Flight::new();
        match flight.rollback() {
            Ok(_) => flight,
            Err(error) => unreachable!("the first step of a flight: {error}"),
        }
    })
}

/// `DISCARD ALL`.
fn discard() -> &'static Flight {
    static FLIGHT: OnceLock<Flight> = OnceLock::new();
    FLIGHT.get_or_init(|| {
        let mut flight = Flight::new();
        let statement = match Statement::new("DISCARD ALL", []) {
            Ok(statement) => Arc::new(statement),
            Err(error) => unreachable!("a short text without parameters: {error}"),
        };
        match flight.execute(&statement, &Params::new()) {
            Ok(_) => flight,
            Err(error) => unreachable!("the first step of a flight: {error}"),
        }
    })
}
