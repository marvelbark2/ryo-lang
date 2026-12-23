//! Who is ready: the queue of the tasks of one region, and their wakers.

use core::fmt;
use core::task::Waker;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Wake;

/// The tasks of one region that are ready, in the order in which they became
/// so, and how the loop that runs them is woken. Its wakers may be used on
/// any thread.
pub(crate) struct Queue(Mutex<Ready>);

#[derive(Default)]
struct Ready {
    keys: VecDeque<u64>,
    /// The waker of the future that runs the tasks.
    driver: Option<Waker>,
    /// It is being polled, and looks here before it returns.
    polling: bool,
    /// Another thread has set a flag that it is to look at.
    poked: bool,
    /// Its timer has woken it, and has to be polled again.
    rang: bool,
}

impl Queue {
    pub(crate) fn new() -> Queue {
        Queue(Mutex::default())
    }

    fn lock(&self) -> MutexGuard<'_, Ready> {
        // Nothing that can panic runs while it is held.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes the queue and wakes whoever runs it, unless that is under way.
    fn change(&self, f: impl FnOnce(&mut Ready)) {
        let driver = {
            let mut ready = self.lock();
            f(&mut ready);
            if ready.polling {
                None
            } else {
                ready.driver.take()
            }
        };
        if let Some(driver) = driver {
            driver.wake();
        }
    }

    pub(crate) fn push(&self, key: u64) {
        self.change(|r| r.keys.push_back(key));
    }

    /// Wakes the driver, which looks at the flags of its turns.
    pub(crate) fn poke(&self) {
        self.change(|r| r.poked = true);
    }

    /// Wakes the driver, which sets its timer. While it is polled it is about
    /// to do so.
    pub(crate) fn nudge(&self) {
        self.change(|_| {});
    }

    /// The driver, whose waker is `waker`, begins a poll. All that is ready
    /// goes to `round`, if there is one and nothing is left in it. Says whether
    /// it was poked, and whether its timer rang.
    pub(crate) fn begin(&self, waker: &Waker, round: Option<&mut VecDeque<u64>>) -> (bool, bool) {
        let mut ready = self.lock();
        ready.polling = true;
        match &mut ready.driver {
            Some(d) => d.clone_from(waker),
            none => *none = Some(waker.clone()),
        }
        if let Some(round) = round.filter(|round| round.is_empty()) {
            std::mem::swap(round, &mut ready.keys);
        }
        (
            std::mem::take(&mut ready.poked),
            std::mem::take(&mut ready.rang),
        )
    }

    /// Moves all that is ready by now to `round`, which is empty. Says
    /// whether there is any.
    pub(crate) fn next_round(&self, round: &mut VecDeque<u64>) -> bool {
        std::mem::swap(round, &mut self.lock().keys);
        !round.is_empty()
    }

    /// The driver ends its poll. Says whether there is something to do.
    pub(crate) fn end(&self) -> bool {
        let mut ready = self.lock();
        ready.polling = false;
        ready.poked || ready.rang || !ready.keys.is_empty()
    }

    /// Takes the task that `choose` picks out of those that are ready.
    pub(crate) fn pick(&self, choose: impl FnOnce(usize) -> usize) -> Option<u64> {
        let len = self.lock().keys.len();
        let at = match len {
            0 => return None,
            1 => 0,
            _ => choose(len),
        };
        self.lock().keys.remove(at)
    }
}

impl fmt::Debug for Queue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Queue").field(&self.lock().keys).finish()
    }
}

/// Those who wait for one thing, in the order in which they came. A future
/// that is dropped gives its place back, so that no more are kept than wait.
#[derive(Default)]
pub(crate) struct Waiting {
    /// The place given last. None is given twice, also after all were taken.
    last: u64,
    wakers: BTreeMap<u64, Waker>,
}

impl Waiting {
    /// Enters `waker` at `place`, which a future gets at the first time.
    pub(crate) fn enter(&mut self, place: &mut Option<u64>, waker: &Waker) {
        let place = *place.get_or_insert_with(|| {
            self.last += 1;
            self.last
        });
        self.wakers
            .entry(place)
            .and_modify(|w| w.clone_from(waker))
            .or_insert_with(|| waker.clone());
    }

    pub(crate) fn leave(&mut self, place: Option<u64>) {
        if let Some(place) = place {
            self.wakers.remove(&place);
        }
    }

    /// Takes all, to be woken once nothing is borrowed.
    pub(crate) fn take(&mut self) -> impl Iterator<Item = Waker> + use<> {
        std::mem::take(&mut self.wakers).into_values()
    }
}

/// The waker of the driver's timer. It is not the driver's own, so that the
/// timer is polled only when it has something to say.
pub(crate) struct Bell(pub(crate) Arc<Queue>);

impl Wake for Bell {
    fn wake(self: Arc<Self>) {
        self.0.change(|r| r.rang = true);
    }
}

/// The waker of one task: it enters the task's key in the queue, once until
/// the task is polled.
pub(crate) struct TaskWaker {
    key: u64,
    queued: AtomicBool,
    queue: Arc<Queue>,
}

impl TaskWaker {
    /// The waker of a task that is entered at once.
    pub(crate) fn queued(key: u64, queue: &Arc<Queue>) -> Arc<TaskWaker> {
        queue.push(key);
        Arc::new(TaskWaker {
            key,
            queued: AtomicBool::new(true),
            queue: queue.clone(),
        })
    }

    /// Makes this the waker of another task, which is entered at once, unless
    /// somebody still holds one of the task that it had.
    pub(crate) fn reuse(this: &mut Arc<Self>, key: u64) -> bool {
        let Some(waker) = Arc::get_mut(this) else {
            return false;
        };
        waker.key = key;
        *waker.queued.get_mut() = true;
        waker.queue.push(key);
        true
    }

    /// The task is about to be polled: from now on it is entered again. What
    /// was done before a wake that found it entered is seen by the poll.
    pub(crate) fn taken(&self) {
        self.queued.swap(false, Ordering::AcqRel);
    }
}

impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            self.queue.push(self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One that was woken and waits again takes the place of nobody who has
    /// come since.
    #[test]
    fn a_place_is_given_once() {
        let mut waiting = Waiting::default();
        let (mut first, mut second) = (None, None);
        waiting.enter(&mut first, Waker::noop());
        waiting.enter(&mut first, Waker::noop());
        assert_eq!(waiting.take().count(), 1);
        waiting.enter(&mut second, Waker::noop());
        waiting.enter(&mut first, Waker::noop());
        assert_eq!(waiting.take().count(), 2);
        waiting.enter(&mut first, Waker::noop());
        waiting.enter(&mut second, Waker::noop());
        waiting.leave(first);
        waiting.leave(None);
        assert_eq!(waiting.take().count(), 1);
    }
}
