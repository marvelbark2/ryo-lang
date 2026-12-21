//! A re-armable deadline, one per connection or exchange, made on first use.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Instant;

use tokio::time::Sleep;

/// A deadline that can be armed, moved and disarmed without allocating
/// again: the `Sleep` is boxed once, the first time it is armed, so a
/// connection that never waits on a timer never allocates one.
#[derive(Default)]
pub(crate) struct Timer {
    sleep: Option<Pin<Box<Sleep>>>,
    deadline: Option<Instant>,
}

impl Timer {
    pub(crate) fn new() -> Timer {
        Timer::default()
    }

    /// Fires at `deadline`, replacing any earlier arming.
    pub(crate) fn arm(&mut self, deadline: Instant) {
        if self.deadline == Some(deadline) {
            return;
        }
        self.deadline = Some(deadline);
        let at = tokio::time::Instant::from_std(deadline);
        match &mut self.sleep {
            Some(s) => s.as_mut().reset(at),
            None => self.sleep = Some(Box::pin(tokio::time::sleep_until(at))),
        }
    }

    /// Never fires until armed again.
    pub(crate) fn disarm(&mut self) {
        self.deadline = None;
    }

    /// The deadline, when armed.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// `Ready` once the armed deadline has passed; `Pending` while disarmed.
    pub(crate) fn poll_expired(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.deadline.is_none() {
            return Poll::Pending;
        }
        match &mut self.sleep {
            Some(s) => s.as_mut().poll(cx),
            None => Poll::Pending,
        }
    }
}

impl std::fmt::Debug for Timer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Timer")
            .field("deadline", &self.deadline)
            .finish()
    }
}
