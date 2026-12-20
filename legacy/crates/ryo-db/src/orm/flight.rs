//! Single-flight population guard (spec/trees-ryo.md §7.3).
//!
//! On a cache miss, the first caller for a key takes a per-key async lock and
//! populates the cache; concurrent callers for the *same* key block on that lock
//! and (re-checking the cache after acquiring it) reuse the populated value
//! instead of each issuing their own database load. This collapses the
//! cold-start / hot-key stampede into one load per key.
//!
//! The lock map is keyed by the full cache key, so different entities never
//! contend. Entries are removed when the last waiter releases, so the map stays
//! proportional to the set of keys *currently* being populated, not all keys
//! ever seen.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type FlightMap = Mutex<HashMap<String, Arc<AsyncMutex<()>>>>;

static FLIGHTS: OnceLock<FlightMap> = OnceLock::new();

fn flights() -> &'static FlightMap {
    FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Held for the duration of a single-flight population. Releasing it frees the
/// per-key lock and prunes the map entry once no other caller is waiting.
pub struct Flight {
    key: String,
    guard: Option<OwnedMutexGuard<()>>,
    arc: Arc<AsyncMutex<()>>,
}

impl Drop for Flight {
    fn drop(&mut self) {
        // Release the lock *before* inspecting the strong count: a custom `Drop`
        // runs before the struct's own fields would drop, and the guard holds an
        // `Arc` to this same mutex, so we must drop it explicitly first.
        self.guard.take();
        let mut map = flights().lock().unwrap();
        // strong_count == 2 means only this `Flight` (`self.arc`) and the map
        // hold the lock — no other caller is waiting, so the entry is dead.
        if Arc::strong_count(&self.arc) <= 2 {
            map.remove(&self.key);
        }
    }
}

/// Acquire the single-flight lock for `key`. Hold the returned guard across the
/// "re-check cache, else load + set" critical section so concurrent misses for
/// the same key serialize behind one database load.
pub async fn acquire(key: &str) -> Flight {
    let arc = {
        let mut map = flights().lock().unwrap();
        map.entry(key.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    };
    let guard = arc.clone().lock_owned().await;
    Flight {
        key: key.to_string(),
        guard: Some(guard),
        arc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_key_serializes_distinct_keys_dont() {
        // Two acquirers of the same key must not overlap; the map entry is pruned
        // once both release.
        static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
        static MAX_OVERLAP: AtomicUsize = AtomicUsize::new(0);

        let run = || async {
            let _f = acquire("k").await;
            let now = IN_FLIGHT.fetch_add(1, Ordering::SeqCst) + 1;
            MAX_OVERLAP.fetch_max(now, Ordering::SeqCst);
            tokio::task::yield_now().await;
            IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        };
        let (a, b) = tokio::join!(tokio::spawn(run()), tokio::spawn(run()));
        a.unwrap();
        b.unwrap();

        assert_eq!(
            MAX_OVERLAP.load(Ordering::SeqCst),
            1,
            "two acquirers of the same key must never hold it at once"
        );
        assert!(
            !flights().lock().unwrap().contains_key("k"),
            "the flight map entry should be pruned after the last release"
        );

        // A distinct key is independent and also self-cleans.
        {
            let _f = acquire("other").await;
            assert!(flights().lock().unwrap().contains_key("other"));
        }
        assert!(!flights().lock().unwrap().contains_key("other"));
    }
}
