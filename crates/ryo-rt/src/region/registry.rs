//! The worker's map from memory to regions: which region, if any, an
//! object's memory belongs to.
//!
//! An [`crate::abi::Owned`] is a bare pointer (the value contract fixes its
//! layout), so giving a count back must find the object's region from its
//! address alone. Every chunk and every large object of every region of
//! this thread is entered here, keyed by its start address; a lookup is a
//! range query, with a one-entry cache in front for the common case of
//! releasing many objects of one chunk in a row. An address that is in no
//! entry belongs to no region of this thread: an object of the test arena
//! ([`crate::abi::testing::TestArena`]), or one that some other host
//! allocated. Frozen objects are never looked up: their count is never
//! released.
//!
//! Regions never leave their thread (they are `!Send`), and neither do the
//! values that point into them, so a per-thread map is complete for every
//! lookup that can happen.

use core::cell::{Cell, RefCell};
use core::ptr::NonNull;
use std::collections::BTreeMap;

use super::Inner;

/// One entry: the chunk or large object `[start, end)` of a region.
#[derive(Clone, Copy)]
struct Hit {
    start: usize,
    end: usize,
    region: Option<NonNull<Inner>>,
}

impl Hit {
    const NONE: Hit = Hit {
        start: 0,
        end: 0,
        region: None,
    };
}

thread_local! {
    /// The last entry a lookup found.
    static LAST: Cell<Hit> = const { Cell::new(Hit::NONE) };
    /// Every entry, by start address.
    static MAP: RefCell<BTreeMap<usize, (usize, NonNull<Inner>)>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// Enters `[start, start + len)` as memory of `region`.
pub(super) fn register(start: usize, len: usize, region: NonNull<Inner>) {
    // `try_with`: during thread teardown the map may be gone; a region made
    // then is simply not found, and its objects are reclaimed when it ends.
    let _ = MAP.try_with(|m| m.borrow_mut().insert(start, (start + len, region)));
}

/// Removes the entry that starts at `start`.
pub(super) fn unregister(start: usize) {
    let _ = LAST.try_with(|l| {
        if l.get().start == start {
            l.set(Hit::NONE);
        }
    });
    let _ = MAP.try_with(|m| m.borrow_mut().remove(&start));
}

/// The region whose memory holds address `addr`, if any.
#[inline]
pub(crate) fn lookup(addr: usize) -> Option<NonNull<Inner>> {
    let cached = LAST.try_with(|l| l.get()).unwrap_or(Hit::NONE);
    if addr.wrapping_sub(cached.start) < cached.end - cached.start {
        return cached.region;
    }
    lookup_slow(addr)
}

#[cold]
fn lookup_slow(addr: usize) -> Option<NonNull<Inner>> {
    let hit = MAP
        .try_with(|m| {
            let m = m.borrow();
            let (&start, &(end, region)) = m.range(..=addr).next_back()?;
            (addr < end).then_some(Hit {
                start,
                end,
                region: Some(region),
            })
        })
        .ok()
        .flatten()?;
    let _ = LAST.try_with(|l| l.set(hit));
    hit.region
}

/// The number of entries (chunks and large objects) of this thread.
#[cfg(test)]
pub(crate) fn entries() -> usize {
    MAP.with(|m| m.borrow().len())
}
