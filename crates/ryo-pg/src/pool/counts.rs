//! What is counted outside the queue.

use std::sync::atomic::{AtomicU64, Ordering};

/// A number that one thread counts up and any may read.
///
/// With a single writer the addition need not be atomic, only the store: no
/// core waits for another's cache line in the path of a statement.
#[derive(Debug, Default)]
pub(crate) struct Counter(AtomicU64);

impl Counter {
    pub(crate) fn add(&self, more: u64) {
        let count = self.0.load(Ordering::Relaxed);
        self.0.store(count + more, Ordering::Relaxed);
    }

    pub(crate) fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// The counters of one worker, written by its thread alone. (Those of the
/// workers that have ended are added up under the lock of the pool.)
#[derive(Debug, Default)]
pub(crate) struct Counts {
    /// Shared statements whose deadline passed in the list of their worker.
    pub(crate) late: Counter,
    pub(crate) discards: Counter,
    pub(crate) cancels: Counter,
    /// Shared statements handed to a connection, each counted once.
    pub(crate) shared: Counter,
    pub(crate) abandoned: Counter,
    pub(crate) again: Counter,
    pub(crate) prepared: Counter,
    pub(crate) found: Counter,
    pub(crate) dropped: Counter,
}

impl Counts {
    pub(crate) fn add_all(&self, other: &Counts) {
        let pairs = [
            (&self.late, &other.late),
            (&self.discards, &other.discards),
            (&self.cancels, &other.cancels),
            (&self.shared, &other.shared),
            (&self.abandoned, &other.abandoned),
            (&self.again, &other.again),
            (&self.prepared, &other.prepared),
            (&self.found, &other.found),
            (&self.dropped, &other.dropped),
        ];
        for (sum, counter) in pairs {
            sum.add(counter.get());
        }
    }
}
