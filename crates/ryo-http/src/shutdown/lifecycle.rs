//! How a connection driver lives through a shutdown: on the worker's drain,
//! or, for a caller that runs a driver without one, on a future that
//! announces the shutdown and a timer of the driver's own.
//!
//! The protocol drivers have one body for both. What differs is here: where
//! an exchange's events come from, how stopping and the end of the grace
//! period are heard, and what becomes of a handler still running then. The
//! drain lets it unwind ([`Lifecycle::unwinds`]); without a drain nobody
//! would wait for it, so it is abandoned.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

use super::{CancelledFuture, ConnectionGuard, Drain, Exchange, StoppingFuture};
use crate::api::{Events, Signals};
use crate::limits::Timer;

/// Connections whose events one turn of the reactor reports at most, as
/// tokio builds a runtime (`max_io_events_per_tick`).
const EVENTS_PER_TURN: usize = 1024;

/// One connection's view of the shutdown.
pub(crate) enum Lifecycle<'a> {
    /// No drain: the caller's future completes with the end of the grace
    /// period when stopping begins, and the driver times it.
    Own {
        shutdown: Pin<Box<dyn Future<Output = Instant> + 'a>>,
        stopping: Option<Instant>,
        grace: Timer,
    },
    /// The worker's drain, which owns every exchange's events, tells them
    /// itself and says when the grace period is over. No deadline is kept
    /// here: a second request to stop may move it.
    Drained {
        stopping: StoppingFuture,
        cancelled: CancelledFuture,
        /// Counts the connection for as long as its driver runs.
        guard: ConnectionGuard,
    },
}

impl<'a> Lifecycle<'a> {
    pub(crate) fn own(shutdown: impl Future<Output = Instant> + 'a) -> Lifecycle<'a> {
        Lifecycle::Own {
            shutdown: Box::pin(shutdown),
            stopping: None,
            grace: Timer::new(),
        }
    }

    pub(crate) fn drained(guard: ConnectionGuard) -> Lifecycle<'a> {
        Lifecycle::Drained {
            stopping: guard.drain().stopping(),
            cancelled: guard.drain().cancelled(),
            guard,
        }
    }

    /// The end of the grace period now in force, once stopping has begun;
    /// keeps the waker until then. May be polled again after it completed.
    pub(crate) fn poll_stopping(&mut self, cx: &mut Context<'_>) -> Option<Instant> {
        match self {
            Lifecycle::Own {
                shutdown,
                stopping,
                grace,
            } => {
                if stopping.is_none()
                    && let Poll::Ready(deadline) = shutdown.as_mut().poll(cx)
                {
                    *stopping = Some(deadline);
                    grace.arm(deadline);
                }
                *stopping
            }
            Lifecycle::Drained { stopping, .. } => match Pin::new(stopping).poll(cx) {
                Poll::Ready(deadline) => Some(deadline),
                Poll::Pending => None,
            },
        }
    }

    /// Whether stopping has begun, as far as this connection has heard.
    pub(crate) fn is_stopping(&self) -> bool {
        match self {
            Lifecycle::Own { stopping, .. } => stopping.is_some(),
            Lifecycle::Drained { guard, .. } => guard.drain().is_stopping(),
        }
    }

    /// `Ready` once the grace period is over. Polled after
    /// [`Lifecycle::poll_stopping`] in the same turn, whose waker is enough
    /// until stopping begins: only then is one kept here.
    pub(crate) fn poll_over(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        match self {
            Lifecycle::Own { grace, .. } => grace.poll_expired(cx),
            Lifecycle::Drained {
                cancelled, guard, ..
            } => {
                if !guard.drain().is_stopping() {
                    return Poll::Pending;
                }
                Pin::new(cancelled).poll(cx)
            }
        }
    }

    /// Whether handlers still running when the grace period is over are
    /// polled to their end, so that they unwind (§11.5(3)).
    pub(crate) fn unwinds(&self) -> bool {
        matches!(self, Lifecycle::Drained { .. })
    }

    /// The drain's guard, when there is a drain.
    pub(crate) fn guard(&self) -> Option<&ConnectionGuard> {
        match self {
            Lifecycle::Own { .. } => None,
            Lifecycle::Drained { guard, .. } => Some(guard),
        }
    }

    /// Opens an exchange, told of a shutdown already begun.
    pub(crate) fn open(&self) -> Handle {
        match self {
            Lifecycle::Own { stopping, .. } => {
                let (signals, _) = Signals::new();
                if let Some(deadline) = *stopping {
                    signals.shutdown(deadline);
                }
                Handle::Own(signals)
            }
            Lifecycle::Drained { guard, .. } => Handle::Drained(guard.drain().exchange().0),
        }
    }

    /// Stopping began while the connection was idle: looks once more for a
    /// request that had already arrived ([`last_look`]). `None` when nothing
    /// had, and always without a drain.
    pub(crate) async fn last_look<T>(
        &self,
        poll: impl FnMut(&mut Context<'_>) -> Poll<T>,
    ) -> Option<T> {
        last_look(self.guard()?.drain(), poll).await
    }
}

/// Stopping began while a connection waited for its client: polls for what
/// had already arrived, and gives up when that completes nothing.
///
/// `poll` reads the socket. Its first answer may be out of date: a worker
/// that was busy when the bytes and the request to stop arrived runs its
/// tasks before its reactor, and a socket the reactor has not reported yet
/// reads as empty. So the reactor is given a turn (tokio wakes a task that
/// yields only after polling it), and one more for every
/// [`EVENTS_PER_TURN`] connections, since a turn reports no more than that
/// many.
pub(crate) async fn last_look<T>(
    drain: &Drain,
    mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>,
) -> Option<T> {
    let turns = 1 + drain.connections() / EVENTS_PER_TURN;
    for turn in 0..=turns {
        if turn > 0 {
            tokio::task::yield_now().await;
        }
        if let Poll::Ready(read) = poll_fn(|cx| Poll::Ready(poll(cx))).await {
            return Some(read);
        }
    }
    None
}

impl fmt::Debug for Lifecycle<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Lifecycle::Own { stopping, .. } => {
                f.debug_struct("Own").field("stopping", stopping).finish()
            }
            Lifecycle::Drained { guard, .. } => f.debug_tuple("Drained").field(guard).finish(),
        }
    }
}

/// The driver's side of one exchange's events. Dropping it ends the
/// exchange, which closes them.
#[derive(Debug)]
pub(crate) enum Handle {
    /// The driver's own.
    Own(Signals),
    /// The drain's.
    Drained(Exchange),
}

impl Handle {
    /// A handler-side handle.
    pub(crate) fn events(&self) -> Events {
        match self {
            Handle::Own(signals) => signals.events(),
            Handle::Drained(exchange) => exchange.events(),
        }
    }

    /// The client went away.
    pub(crate) fn close(&self) {
        match self {
            Handle::Own(signals) => signals.close(),
            Handle::Drained(exchange) => exchange.close(),
        }
    }

    /// Stopping began. The drain tells its exchanges itself.
    pub(crate) fn shutdown(&self, deadline: Instant) {
        if let Handle::Own(signals) = self {
            signals.shutdown(deadline);
        }
    }
}
