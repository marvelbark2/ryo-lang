//! Waker slots: one per waiting future, reused once freed.
//!
//! A future that may be polled many times while pending (one branch of a
//! `select` beside a busy connection) must not leave a waker behind each
//! time. Each waiter therefore owns one slot: polling again replaces the
//! waker in that slot, and dropping the waiter gives the slot back. The
//! wakers held are bounded by the waiters alive now.

use std::cell::Cell;
use std::task::Waker;

use smallvec::SmallVec;

/// The slots of one kind of event.
#[derive(Default)]
pub(crate) struct Waiters {
    slots: Vec<Option<Waker>>,
    free: Vec<usize>,
}

impl Waiters {
    /// Stores `waker` in the slot `slot` names, taking a slot if it names
    /// none. Returns the waker it displaced, for the caller to drop once its
    /// own borrow has ended (dropping a waker may drop a task).
    pub(crate) fn register(&mut self, slot: &Cell<Option<usize>>, waker: &Waker) -> Option<Waker> {
        let i = match slot.get() {
            Some(i) => i,
            None => {
                let i = self.free.pop().unwrap_or_else(|| {
                    self.slots.push(None);
                    self.slots.len() - 1
                });
                slot.set(Some(i));
                i
            }
        };
        if self.slots[i].as_ref().is_some_and(|w| w.will_wake(waker)) {
            None
        } else {
            self.slots[i].replace(waker.clone())
        }
    }

    /// Gives back the slot `slot` names, returning its waker as `register`
    /// does.
    pub(crate) fn release(&mut self, slot: &Cell<Option<usize>>) -> Option<Waker> {
        let i = slot.take()?;
        self.free.push(i);
        self.slots[i].take()
    }

    /// Takes every waker, leaving the slots owned but empty, so that a
    /// waiter polled again re-registers in its own slot. Up to two wakers
    /// stay inline: the usual waiters of one event on a worker are its
    /// accept loop and its drain.
    pub(crate) fn take_all(&mut self) -> SmallVec<[Waker; 2]> {
        self.slots.iter_mut().filter_map(Option::take).collect()
    }
}
