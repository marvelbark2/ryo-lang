//! Giving the worker thread back during a long run of work.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use futures_util::task::AtomicWaker;

/// What one chunk is charged on top of its length: what it costs to take it,
/// code it and flush it, in bytes of a long chunk that take as long. A budget
/// of bytes alone would let a source of one-byte chunks run for as many
/// chunks as the budget has bytes.
const CHUNK_WORK: usize = 256;

/// Counts the work done since the task last let go of its thread, in bytes.
///
/// A source that always has more ready would otherwise keep its task running
/// for as long as the data lasts. Before each piece of work the owner asks
/// [`Turn::poll_work`], and after it reports the work with [`Turn::chunk`].
pub(crate) struct Turn {
    budget: usize,
    used: usize,
    /// The budget is used up, and the wake-up that ends the wait has been
    /// asked for.
    waiting: bool,
    /// Made when a budget is first used up.
    round: Option<Arc<Round>>,
}

/// The wake-up that comes after the runtime went round its other tasks and
/// its sockets once.
#[derive(Default)]
struct Round {
    came: AtomicBool,
    task: AtomicWaker,
}

impl Wake for Round {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.came.store(true, Ordering::Release);
        self.task.wake();
    }
}

impl Turn {
    /// A turn that ends with the chunk that brings the work to `budget`.
    pub(crate) const fn new(budget: usize) -> Turn {
        Turn {
            budget,
            used: 0,
            waiting: false,
            round: None,
        }
    }

    /// Adds the work of one chunk of `len` bytes.
    pub(crate) fn chunk(&mut self, len: usize) {
        self.used = self.used.saturating_add(len).saturating_add(CHUNK_WORK);
    }

    /// Ready while there is budget left. Once it is used up, pending until
    /// the other tasks and the runtime's I/O had their turn; then a new
    /// budget starts.
    ///
    /// Waking the task directly would not do: a `LocalSet` runs woken tasks
    /// again, up to a count, before the thread looks at its sockets.
    /// `yield_now` hands a waker to the runtime, which wakes it after its
    /// next look (and at once outside a tokio runtime). Nor is it enough to
    /// be polled again: the HTTP/2 driver runs a connection and its streams
    /// as one task, which wakes itself whenever it has written a frame. Only
    /// the wake-up asked for here ends the wait.
    pub(crate) fn poll_work(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if self.used < self.budget {
            return Poll::Ready(());
        }
        let round = self.round.get_or_insert_default();
        round.task.register(cx.waker());
        if !self.waiting {
            self.waiting = true;
            round.came.store(false, Ordering::Relaxed);
            let waker = Waker::from(round.clone());
            let first = pin!(tokio::task::yield_now()).poll(&mut Context::from_waker(&waker));
            debug_assert!(first.is_pending());
            return Poll::Pending;
        }
        if !round.came.load(Ordering::Acquire) {
            return Poll::Pending;
        }
        self.waiting = false;
        self.used = 0;
        // The wait is over: nothing here keeps the task alive.
        drop(round.task.take());
        Poll::Ready(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl Count {
        fn waker() -> (Arc<Count>, Waker) {
            let count = Arc::new(Count::default());
            (count.clone(), Waker::from(count))
        }
        fn get(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn a_turn_ends_at_its_budget_and_starts_again_after_a_yield() {
        let (count, waker) = Count::waker();
        let mut cx = Context::from_waker(&waker);
        let mut turn = Turn::new(1000);
        for _ in 0..3 {
            let before = count.get();
            assert!(turn.poll_work(&mut cx).is_ready());
            turn.chunk(1000 - CHUNK_WORK - 1);
            assert!(turn.poll_work(&mut cx).is_ready());
            assert_eq!(count.get(), before);
            turn.chunk(0);
            assert!(turn.poll_work(&mut cx).is_pending(), "an empty chunk too");
            assert_eq!(count.get(), before + 1, "woken outside a runtime");
        }
        turn.chunk(usize::MAX);
        turn.chunk(1);
        assert!(
            turn.poll_work(&mut cx).is_ready(),
            "the third yield is over"
        );
        turn.chunk(usize::MAX);
        turn.chunk(1);
        assert!(turn.poll_work(&mut cx).is_pending());
    }

    #[test]
    fn inside_a_runtime_only_its_next_round_ends_the_wait() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (old, old_waker) = Count::waker();
            let (new, new_waker) = Count::waker();
            let mut turn = Turn::new(1);
            turn.chunk(1);
            // Polled again and again for other reasons, and moved.
            for waker in [&old_waker, &old_waker, &new_waker, &new_waker] {
                let mut cx = Context::from_waker(waker);
                assert!(turn.poll_work(&mut cx).is_pending());
            }
            assert_eq!((old.get(), new.get()), (0, 0));
            tokio::task::yield_now().await;
            assert_eq!((old.get(), new.get()), (0, 1), "the last task is woken");
            drop(old_waker);
            let mut cx = Context::from_waker(&new_waker);
            assert!(turn.poll_work(&mut cx).is_ready());
            assert_eq!(Arc::strong_count(&old), 1);
            assert_eq!(Arc::strong_count(&new), 2, "held by the task's waker only");
        });
    }
}
