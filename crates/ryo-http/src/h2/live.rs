//! The exchanges in progress on one HTTP/2 connection, and the handle each
//! stream keeps to its events, on a drain or without one.

use std::rc::{Rc, Weak};
use std::time::Instant;

use crate::api::{Events, Signals};
use crate::limits::Exchanges;
use crate::shutdown::{Exchange, Handle, Lifecycle};

/// One stream's side of its exchange's events, shared by the exchange and,
/// after an upgrade, its stream. The exchange lasts until the last clone is
/// dropped.
#[derive(Clone, Debug)]
pub(crate) enum StreamHandle {
    /// The driver's own events.
    Own(Rc<Signals>),
    /// An exchange of the worker's drain.
    Drained(Rc<Exchange>),
}

impl StreamHandle {
    /// A handler-side handle.
    pub(crate) fn events(&self) -> Events {
        match self {
            StreamHandle::Own(signals) => signals.events(),
            StreamHandle::Drained(exchange) => exchange.events(),
        }
    }

    /// The client went away: it reset the stream, or the connection ended.
    pub(crate) fn close(&self) {
        match self {
            StreamHandle::Own(signals) => signals.close(),
            StreamHandle::Drained(exchange) => exchange.close(),
        }
    }
}

/// Weak handles to the exchanges in progress, for the connection's end,
/// which reaches all of them. The drain tells its own exchanges of a
/// shutdown; the driver's own are told here.
#[derive(Debug)]
pub(crate) struct Live {
    own: Exchanges,
    drained: Vec<Weak<Exchange>>,
}

impl Live {
    pub(crate) fn new() -> Live {
        Live {
            own: Exchanges::new(),
            drained: Vec::new(),
        }
    }

    /// Opens the exchange of a new stream.
    pub(crate) fn open(&mut self, life: &Lifecycle<'_>) -> StreamHandle {
        match life.open() {
            Handle::Own(signals) => {
                let signals = Rc::new(signals);
                self.own.add(&signals);
                StreamHandle::Own(signals)
            }
            Handle::Drained(exchange) => {
                let exchange = Rc::new(exchange);
                self.drained.retain(|w| w.strong_count() > 0);
                self.drained.push(Rc::downgrade(&exchange));
                StreamHandle::Drained(exchange)
            }
        }
    }

    /// Stopping began.
    pub(crate) fn shutdown(&mut self, deadline: Instant) {
        self.own.shutdown(deadline);
    }

    /// No exchange is in progress: the handles of finished ones go, and the
    /// lists' buffers with them, so that an idle connection holds neither.
    pub(crate) fn release(&mut self) {
        self.own.release();
        if self.drained.capacity() > 0 {
            self.drained.retain(|w| w.strong_count() > 0);
            if self.drained.is_empty() {
                self.drained = Vec::new();
            }
        }
    }

    /// The connection has ended: every exchange in progress is closed.
    pub(crate) fn close_all(&mut self) {
        self.own.close_all();
        for exchange in self.drained.iter().filter_map(Weak::upgrade) {
            exchange.close();
        }
    }
}
