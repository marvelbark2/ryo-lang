//! The cancel request, for a connection that one turn has to itself.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::worker::Worker;
use crate::api::Deadline;
use crate::cancel::{Canceller, Outcome};
use crate::conn::Conn;

/// A cancel request under way. It has a life of its own, so that it can go
/// on when the `send` that began it is dropped: a request whose end nobody
/// has seen could stop a later statement.
pub(super) type Cancelling = Pin<Box<dyn Future<Output = Request>>>;

/// How a cancel request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    /// It is over, with the server's word for it.
    Over,
    /// It never left: nothing stops, now or later.
    Unsent,
    /// It left, and nobody has seen its end. It can still stop whatever the
    /// connection runs by then.
    Stray,
}

/// Asks the server to stop what `conn` is running.
pub(super) fn cancel(worker: &Worker, conn: &Conn, within: Duration) -> Cancelling {
    let link = Arc::clone(&worker.link);
    let canceller = Canceller::of(&worker.shared.connector, conn);
    Box::pin(async move {
        // Behind a pooler that gives no key, nothing can be cancelled.
        let Some(canceller) = canceller else {
            return Request::Unsent;
        };
        let limit = Deadline::after(Instant::now(), within);
        let sent = canceller.outcome(limit, || link.counts.cancels.add(1));
        match sent.await {
            Outcome::Over => Request::Over,
            Outcome::Unsent(_) => Request::Unsent,
            Outcome::Stray(_) => Request::Stray,
        }
    })
}
