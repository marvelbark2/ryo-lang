//! The live exchanges of one connection, for events that reach all of them:
//! the connection's death and shutdown (obligation 6 of the crate root).

use std::rc::{Rc, Weak};
use std::time::Instant;

use crate::api::Signals;

/// Weak handles to the [`Signals`] of every exchange in progress on one
/// HTTP/2 connection. A handle does not keep an exchange alive; handles of
/// finished exchanges are pruned as new ones are added.
///
/// The exchange owns its `Signals` through an `Rc`, so that this list can
/// hold a `Weak`: the contract's own weak link (`SignalLink`) is private to
/// the `api` module, which costs one small allocation per HTTP/2 exchange
/// (a change to the contract would remove it).
#[derive(Default)]
pub(crate) struct Exchanges {
    links: Vec<Weak<Signals>>,
    shutdown: Option<Instant>,
}

impl Exchanges {
    pub(crate) fn new() -> Exchanges {
        Exchanges::default()
    }

    /// Records a new exchange; if shutdown has begun, tells it at once.
    pub(crate) fn add(&mut self, signals: &Rc<Signals>) {
        if let Some(deadline) = self.shutdown {
            signals.shutdown(deadline);
        }
        self.links.retain(|w| w.strong_count() > 0);
        self.links.push(Rc::downgrade(signals));
    }

    /// Shutdown has begun: every live exchange, and every later one, learns
    /// the end of the grace period. An earlier deadline replaces a later one.
    pub(crate) fn shutdown(&mut self, deadline: Instant) {
        if self.shutdown.is_none_or(|d| deadline < d) {
            self.shutdown = Some(deadline);
        }
        for s in self.links.iter().filter_map(Weak::upgrade) {
            s.shutdown(deadline);
        }
    }

    /// No exchange is in progress: the handles of finished ones are dropped,
    /// and the list's buffer with them, so that an idle connection keeps no
    /// finished exchange's `Signals` allocation alive through a `Weak`.
    pub(crate) fn release(&mut self) {
        if self.links.capacity() > 0 {
            self.links.retain(|w| w.strong_count() > 0);
            if self.links.is_empty() {
                self.links = Vec::new();
            }
        }
    }

    /// The client went away: every live exchange is closed.
    pub(crate) fn close_all(&mut self) {
        for s in self.links.iter().filter_map(Weak::upgrade) {
            s.close();
        }
    }
}

impl std::fmt::Debug for Exchanges {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Exchanges")
            .field("links", &self.links.len())
            .field("shutdown", &self.shutdown)
            .finish()
    }
}
