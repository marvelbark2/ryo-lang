//! Calls that block, made on another thread than the worker's, and the wait
//! for what they give.

use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

/// Runs a call that blocks on a thread where that does no harm: for a server
/// on tokio, `spawn_blocking`.
pub trait Blocking: Send + Sync {
    /// Takes `job` over and comes back at once. Whoever writes it promises:
    ///
    /// - It may be called on any thread, inside of a job, and while a value is
    ///   being dropped, so it does not panic. An executor that cannot be
    ///   reached any more is no reason to.
    /// - No lock of its own is held while a job runs or is dropped: a job that
    ///   ends can hand in the next one.
    /// - It may drop the job without running it, when the server stops, say.
    ///   Whoever waits for it is told, and a file that the job would have
    ///   closed is closed where the job is dropped.
    ///
    /// The file of a body has a count of the pool that it was made with, and can
    /// go in one of its jobs. So the last count of a pool can too: whatever lets
    /// go of it there must not wait for the jobs to end.
    ///
    /// Jobs may run in any order and at the same time. None waits for another.
    fn run(&self, job: Box<dyn FnOnce() + Send>);
}

/// Hands `work` to `blocking` now. What it gives is to be awaited; `None` means
/// that it panicked, or that nobody ran it.
///
/// What `work` holds is gone before the answer is there. The wait can be
/// dropped at any time: the work goes on, and what it gives is dropped with it.
pub(super) fn run<T: Send + 'static>(
    blocking: &dyn Blocking,
    work: impl FnOnce() -> T + Send + 'static,
) -> Answer<T> {
    let place = Arc::new(Place(Mutex::new(State::Open(None))));
    let job = Job {
        work,
        report: Report(place.clone()),
    };
    blocking.run(Box::new(move || job.run()));
    Answer(place)
}

/// Where the answer of a job goes.
struct Place<T>(Mutex<State<T>>);

enum State<T> {
    /// There is no answer yet. Who waits for it, if anybody does.
    Open(Option<Waker>),
    Given(Option<T>),
    Taken,
}

impl<T> Place<T> {
    /// No code of anybody else runs under the lock, so nothing is left half
    /// done where a panic has let go of it.
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts `next` in the place of a state that is still open, and says who
    /// waited.
    fn change(&self, next: State<T>) -> Option<Waker> {
        let mut state = self.lock();
        if !matches!(*state, State::Open(_)) {
            return None;
        }
        match std::mem::replace(&mut *state, next) {
            State::Open(waker) => waker,
            _ => None,
        }
    }
}

/// Work with the place for its answer. Dropped as it is, it lets go of what the
/// work holds first.
struct Job<W, T> {
    work: W,
    report: Report<T>,
}

impl<T, W: FnOnce() -> T> Job<W, T> {
    fn run(self) {
        let answer = (self.work)();
        self.report.give(Some(answer));
    }
}

/// The duty to give an answer. If it is dropped before, that is the answer.
struct Report<T>(Arc<Place<T>>);

impl<T> Report<T> {
    fn give(&self, answer: Option<T>) {
        if let Some(waker) = self.0.change(State::Given(answer)) {
            waker.wake();
        }
    }
}

impl<T> Drop for Report<T> {
    fn drop(&mut self) {
        self.give(None);
    }
}

/// The wait for a job.
#[must_use = "a job runs without it, but its answer is lost"]
pub(super) struct Answer<T>(Arc<Place<T>>);

impl<T> Future for Answer<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<T>> {
        let waker = cx.waker().clone();
        let mut state = self.0.lock();
        let before = match &mut *state {
            State::Open(place) => place.replace(waker),
            _ => match std::mem::replace(&mut *state, State::Taken) {
                State::Given(answer) => return Poll::Ready(answer),
                _ => panic!("a wait that has ended is waited for"),
            },
        };
        drop(state);
        drop(before);
        Poll::Pending
    }
}

/// Nobody waits any more, so no job holds on to the task that did.
impl<T> Drop for Answer<T> {
    fn drop(&mut self) {
        drop(self.0.change(State::Open(None)));
    }
}

impl<T> fmt::Debug for Answer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answer").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;

    use super::*;

    type Queued = Box<dyn FnOnce() + Send>;

    /// Keeps the jobs until the test takes them.
    #[derive(Default)]
    struct Queue(Mutex<Vec<Queued>>);

    impl Blocking for Queue {
        fn run(&self, job: Queued) {
            self.0.lock().unwrap().push(job);
        }
    }

    impl Queue {
        fn take(&self) -> Queued {
            self.0.lock().unwrap().pop().unwrap()
        }
    }

    #[derive(Default)]
    struct Woken(AtomicUsize);

    impl Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn poll<T>(answer: &mut Answer<T>, woken: &Arc<Woken>) -> Poll<Option<T>> {
        let waker = Waker::from(woken.clone());
        pin!(answer).poll(&mut Context::from_waker(&waker))
    }

    #[test]
    fn an_answer_wakes_who_waited_last() {
        let (queue, first, second) = (Queue::default(), Arc::default(), Arc::default());
        let mut answer = run(&queue, || 7);
        assert_eq!(poll(&mut answer, &first), Poll::Pending);
        assert_eq!(poll(&mut answer, &second), Poll::Pending);
        assert_eq!(Arc::strong_count(&first), 1);
        queue.take()();
        assert_eq!(
            (
                first.0.load(Ordering::SeqCst),
                second.0.load(Ordering::SeqCst)
            ),
            (0, 1)
        );
        assert_eq!(poll(&mut answer, &second), Poll::Ready(Some(7)));
        assert_eq!(Arc::strong_count(&second), 1);
    }

    #[test]
    fn a_job_that_gives_no_answer_ends_the_wait() {
        let (queue, woken) = (Queue::default(), Arc::default());
        let mut panics = run(&queue, || panic!("on purpose"));
        assert_eq!(poll::<()>(&mut panics, &woken), Poll::Pending);
        assert!(catch_unwind(AssertUnwindSafe(queue.take())).is_err());
        assert_eq!(poll(&mut panics, &woken), Poll::Ready(None));
        let mut dropped = run(&queue, || 7);
        assert_eq!(poll(&mut dropped, &woken), Poll::Pending);
        drop(queue.take());
        assert_eq!(poll(&mut dropped, &woken), Poll::Ready(None));
        assert_eq!(woken.0.load(Ordering::SeqCst), 2);
    }

    /// What a job holds: it notes how often it was let go before the answer
    /// could be seen.
    struct Held(Arc<Mutex<Vec<&'static str>>>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.lock().unwrap().push("let go");
        }
    }

    struct Notes(Arc<Mutex<Vec<&'static str>>>);

    impl Wake for Notes {
        fn wake(self: Arc<Self>) {
            self.0.lock().unwrap().push("woken");
        }
    }

    #[test]
    fn what_a_job_holds_is_gone_when_the_wait_ends() {
        for runs in [true, false] {
            let (queue, seen) = (Queue::default(), Arc::default());
            let held = Held(Arc::clone(&seen));
            let mut answer = run(&queue, move || {
                let _held = &held;
            });
            let waker = Waker::from(Arc::new(Notes(seen.clone())));
            let waits = pin!(&mut answer).poll(&mut Context::from_waker(&waker));
            assert!(waits.is_pending());
            let job = queue.take();
            match runs {
                true => job(),
                false => drop(job),
            }
            assert_eq!(*seen.lock().unwrap(), ["let go", "woken"]);
        }
    }

    #[test]
    fn a_wait_that_is_dropped_leaves_the_job_alone_and_the_task_too() {
        let (queue, woken) = (Queue::default(), Arc::default());
        let given = Arc::new(());
        let work = given.clone();
        let mut answer = run(&queue, move || work);
        assert!(poll(&mut answer, &woken).is_pending());
        drop(answer);
        assert_eq!(Arc::strong_count(&woken), 1);
        assert_eq!(Arc::strong_count(&given), 2);
        queue.take()();
        assert_eq!(Arc::strong_count(&given), 1);
        assert_eq!(woken.0.load(Ordering::SeqCst), 0);
    }
}
