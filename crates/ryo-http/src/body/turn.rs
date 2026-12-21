//! Giving the worker thread back during a long run of work.

use std::pin::pin;
use std::task::Context;

/// Counts the bytes worked on since the task last let go of its thread.
///
/// A source that always has more ready would otherwise keep its task running
/// for as long as the data lasts. After [`Turn::spent`] says so, the owner
/// calls [`Turn::yield_now`] and returns `Pending`.
#[derive(Debug)]
pub(crate) struct Turn {
    budget: usize,
    used: usize,
}

impl Turn {
    /// A turn that ends once `budget` bytes have been worked on.
    pub(crate) const fn new(budget: usize) -> Turn {
        Turn { budget, used: 0 }
    }

    /// Adds `bytes` of work.
    pub(crate) fn work(&mut self, bytes: usize) {
        self.used = self.used.saturating_add(bytes);
    }

    /// Whether the budget is used up.
    pub(crate) fn spent(&self) -> bool {
        self.used >= self.budget
    }

    /// The task is about to wait for something else, so a new turn starts
    /// when it runs again.
    pub(crate) fn reset(&mut self) {
        self.used = 0;
    }

    /// Arranges for the task to be polled again after the other tasks and the
    /// runtime's I/O had their turn. The caller returns `Pending`.
    ///
    /// Waking the task directly would not do: a `LocalSet` runs woken tasks
    /// again, up to a count, before the thread looks at its sockets.
    /// `yield_now` hands the waker to the runtime, which wakes it after its
    /// next look (and at once outside a tokio runtime).
    pub(crate) fn yield_now(&mut self, cx: &mut Context<'_>) {
        self.reset();
        let first = pin!(tokio::task::yield_now()).poll(cx);
        debug_assert!(first.is_pending());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Wake, Waker};

    #[derive(Default)]
    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_turn_ends_at_its_budget_and_starts_again_after_a_yield() {
        let mut turn = Turn::new(100);
        turn.work(99);
        assert!(!turn.spent());
        turn.work(1);
        assert!(turn.spent());
        let count = Arc::new(Count::default());
        let waker = Waker::from(count.clone());
        turn.yield_now(&mut Context::from_waker(&waker));
        assert!(!turn.spent());
        assert_eq!(count.0.load(Ordering::SeqCst), 1, "woken outside a runtime");
        turn.work(usize::MAX);
        turn.work(1);
        assert!(turn.spent());
        turn.reset();
        assert!(!turn.spent());
    }
}
