//! Invariants of connection events: sticky flags, earliest deadline, wake-up,
//! closing on drop.

mod common;

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use common::{Flag, block_on, poll_once};
use ryo_http::api::Signals;

/// Wakers kept by the events other than the test's own handle: an `Arc`'s
/// strong count, less the test's.
fn held(flags: &[Arc<Flag>]) -> usize {
    flags.iter().map(|f| Arc::strong_count(f) - 1).sum()
}

#[test]
fn close_is_sticky_and_wakes_every_waiter() {
    let (signals, events) = Signals::new();
    let other = events.clone();
    let (f1, w1) = Flag::new();
    let (f2, w2) = Flag::new();
    assert!(
        events
            .poll_closed(&mut Context::from_waker(&w1))
            .is_pending()
    );
    assert!(
        other
            .poll_closed(&mut Context::from_waker(&w2))
            .is_pending()
    );
    signals.close();
    assert!(f1.take() && f2.take());
    assert!(events.is_closed() && other.is_closed());
    signals.close();
    assert_eq!(
        events.poll_closed(&mut Context::from_waker(&w1)),
        Poll::Ready(())
    );
    block_on(other.closed());
}

#[test]
fn dropping_the_driver_side_closes() {
    let (signals, events) = Signals::new();
    let mut closed = pin!(events.closed());
    assert!(poll_once(closed.as_mut()).is_pending());
    drop(signals);
    assert!(events.is_closed());
    block_on(closed);
}

#[test]
fn the_earliest_shutdown_deadline_wins() {
    let (signals, events) = Signals::new();
    assert_eq!(events.shutdown_deadline(), None);
    let now = Instant::now();
    let later = now + Duration::from_secs(30);
    let sooner = now + Duration::from_secs(5);
    let (flag, waker) = Flag::new();
    assert!(
        events
            .poll_shutdown(&mut Context::from_waker(&waker))
            .is_pending()
    );
    signals.shutdown(later);
    assert!(flag.take());
    assert_eq!(block_on(events.shutdown()), later);
    signals.shutdown(sooner);
    assert_eq!(events.shutdown_deadline(), Some(sooner));
    signals.shutdown(later);
    assert_eq!(events.shutdown_deadline(), Some(sooner));
    // Shutting down is not closing.
    assert!(!events.is_closed());
}

#[test]
fn handles_made_later_see_earlier_signals() {
    let (signals, _events) = Signals::new();
    let deadline = Instant::now();
    signals.shutdown(deadline);
    signals.close();
    let late = signals.events();
    assert!(late.is_closed());
    assert_eq!(late.shutdown_deadline(), Some(deadline));
}

#[test]
fn a_waker_is_not_kept_after_the_wake() {
    let (signals, events) = Signals::new();
    let (flag, waker) = Flag::new();
    for _ in 0..10 {
        assert!(
            events
                .poll_closed(&mut Context::from_waker(&waker))
                .is_pending()
        );
    }
    signals.close();
    signals.shutdown(Instant::now());
    // Polled ten times with one waker: it is registered once and woken once
    // for the close; the shutdown finds nothing left to wake.
    assert_eq!(flag.count(), 1);
}

#[test]
fn a_dropped_waiter_gives_its_waker_back_before_the_close() {
    // A socket's message turns each wait on the exchange's events and end:
    // what the events hold must not grow with every turn that ever waited.
    let (signals, events) = Signals::new();
    let flags: Vec<Arc<Flag>> = (0..10_000)
        .map(|i| {
            let (flag, waker) = Flag::new();
            let mut cx = Context::from_waker(&waker);
            if i % 2 == 0 {
                let mut closed = pin!(events.closed());
                assert!(closed.as_mut().poll(&mut cx).is_pending());
            } else {
                let mut shutdown = pin!(events.shutdown());
                assert!(shutdown.as_mut().poll(&mut cx).is_pending());
            }
            flag
        })
        .collect();
    assert_eq!(held(&flags), 0, "dropped futures still hold their wakers");
    // Handles made and dropped (each polled once) give theirs back too.
    let more: Vec<Arc<Flag>> = (0..1_000)
        .map(|_| {
            let (flag, waker) = Flag::new();
            let handle = signals.events();
            assert!(
                handle
                    .poll_closed(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            flag
        })
        .collect();
    assert_eq!(held(&more), 0, "dropped handles still hold their wakers");
    signals.close();
    assert!(flags.iter().chain(&more).all(|f| f.count() == 0));
}

#[test]
fn a_handle_keeps_the_last_waker_and_a_live_future_keeps_its_own() {
    let (signals, events) = Signals::new();
    let flags: Vec<Arc<Flag>> = (0..1_000)
        .map(|_| {
            let (flag, waker) = Flag::new();
            assert!(
                events
                    .poll_closed(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            flag
        })
        .collect();
    // One slot per handle: only the last task to poll through it is kept.
    assert_eq!(held(&flags), 1);
    assert_eq!(Arc::strong_count(flags.last().unwrap()), 2);
    // A future and a clone have slots of their own, beside the handle's.
    let (fut_flag, fut_waker) = Flag::new();
    let mut closed = pin!(events.closed());
    assert!(
        closed
            .as_mut()
            .poll(&mut Context::from_waker(&fut_waker))
            .is_pending()
    );
    let clone = events.clone();
    let (clone_flag, clone_waker) = Flag::new();
    assert!(
        clone
            .poll_shutdown(&mut Context::from_waker(&clone_waker))
            .is_pending()
    );
    drop((fut_waker, clone_waker));
    assert_eq!(Arc::strong_count(&fut_flag) - 1, 1);
    assert_eq!(Arc::strong_count(&clone_flag) - 1, 1);
    // Shutdown wakes every live waiter, whatever it waits for.
    signals.shutdown(Instant::now());
    assert_eq!(flags.last().unwrap().count(), 1);
    assert_eq!((fut_flag.count(), clone_flag.count()), (1, 1));
    assert_eq!(held(&flags), 0);
    assert_eq!(Arc::strong_count(&fut_flag), 1);
    assert_eq!(Arc::strong_count(&clone_flag), 1);
    // The close is still to come, and reaches the future polled again.
    let (again, again_waker) = Flag::new();
    assert!(
        closed
            .as_mut()
            .poll(&mut Context::from_waker(&again_waker))
            .is_pending()
    );
    signals.close();
    assert_eq!(again.count(), 1);
    assert!(poll_once(closed.as_mut()).is_ready());
}

#[test]
fn slots_stay_with_their_owners_across_a_wake() {
    let (signals, events) = Signals::new();
    let poll = |fut: std::pin::Pin<&mut ryo_http::api::Closed<'_>>| {
        let (flag, waker) = Flag::new();
        assert!(fut.poll(&mut Context::from_waker(&waker)).is_pending());
        flag
    };
    let mut a = Box::pin(events.closed());
    let mut b = Box::pin(events.closed());
    let a1 = poll(a.as_mut());
    let b1 = poll(b.as_mut());
    // A shutdown wakes every waiter and keeps none of their wakers.
    signals.shutdown(Instant::now() + Duration::from_secs(5));
    assert_eq!((a1.count(), b1.count()), (1, 1));
    assert_eq!((Arc::strong_count(&a1), Arc::strong_count(&b1)), (1, 1));
    // A newcomer waits beside them, then both wait again, then one leaves.
    let c = events.clone();
    let (c1, c_waker) = Flag::new();
    assert!(
        c.poll_closed(&mut Context::from_waker(&c_waker))
            .is_pending()
    );
    drop(c_waker);
    let a2 = poll(a.as_mut());
    let b2 = poll(b.as_mut());
    for f in [&a2, &b2, &c1] {
        assert_eq!(Arc::strong_count(f), 2, "one waker held per waiter");
    }
    drop(b);
    assert_eq!(
        Arc::strong_count(&b2),
        1,
        "a dropped waiter's waker is kept"
    );
    // The close reaches exactly the waiters still there, once each.
    signals.close();
    assert_eq!((a2.count(), b2.count(), c1.count()), (1, 0, 1));
    assert_eq!(a1.count() + b1.count(), 2, "an old waker was woken again");
    assert!(poll_once(a.as_mut()).is_ready());
    assert!(c.is_closed());
}
