//! The accept loop's rules, over a scripted source: stopping comes first,
//! a worker at its limit stops accepting without dropping anything, and no
//! error ends the loop.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Waker;

use super::*;
use crate::shutdown::{ManualClock, ProcessShutdown, ShutdownConfig, WorkerShutdown};

#[derive(Default)]
struct Script {
    queue: VecDeque<io::Result<(u32, SocketAddr)>>,
    waker: Option<Waker>,
}

/// A source fed by the test: connections are numbers, errors are scripted.
#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Script>>);

impl Fake {
    fn push(&self, item: io::Result<u32>) {
        let peer: SocketAddr = "192.0.2.1:1000".parse().unwrap();
        let mut s = self.0.borrow_mut();
        s.queue.push_back(item.map(|n| (n, peer)));
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }

    fn waiting(&self) -> usize {
        self.0.borrow().queue.len()
    }
}

impl Source for Fake {
    type Conn = u32;
    fn poll_accept(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<(u32, SocketAddr)>> {
        let mut s = self.0.borrow_mut();
        match s.queue.pop_front() {
            Some(item) => Poll::Ready(item),
            None => {
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

fn local<F: Future>(f: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&runtime, f)
}

async fn settle() {
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
}

fn setup() -> (ManualClock, ProcessShutdown, WorkerShutdown) {
    let clock = ManualClock::new();
    let shutdown = ProcessShutdown::with_clock(ShutdownConfig::default(), Arc::new(clock.clone()));
    let worker = shutdown.worker();
    (clock, shutdown, worker)
}

type Kept = Rc<RefCell<Vec<(u32, ConnectionGuard)>>>;

/// Spawns the loop over `fake`, keeping every connection and its guard.
fn spawn_loop(
    fake: &Fake,
    drain: &Drain,
    limit: Option<usize>,
) -> (Kept, tokio::task::JoinHandle<AcceptReport>) {
    let kept: Kept = Rc::default();
    let k = kept.clone();
    let mut source = fake.clone();
    let drain = drain.clone();
    let limit = limit.and_then(NonZeroUsize::new);
    let handle = tokio::task::spawn_local(async move {
        run(&mut source, &drain, limit, |conn, _, guard| {
            k.borrow_mut().push((conn, guard))
        })
        .await
    });
    (kept, handle)
}

#[test]
fn hands_on_each_connection_with_a_guard_that_counts_it() {
    local(async {
        let (_clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        let (kept, handle) = spawn_loop(&fake, &drain, None);
        for n in 1..=3 {
            fake.push(Ok(n));
        }
        settle().await;
        let order: Vec<u32> = kept.borrow().iter().map(|(n, _)| *n).collect();
        assert_eq!(order, [1, 2, 3]);
        assert_eq!(drain.connections(), 3);
        kept.borrow_mut().pop();
        assert_eq!(drain.connections(), 2);
        shutdown.stop();
        settle().await;
        let report = handle.await.unwrap();
        assert_eq!(report.accepted, 3);
        assert_eq!(report.connection_errors + report.resource_errors, 0);
        kept.borrow_mut().clear();
        let drained = run_worker.await.unwrap();
        assert!(drained.within_grace);
    });
}

#[test]
fn stopping_comes_before_a_connection_already_waiting() {
    local(async {
        let (_clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        fake.push(Ok(1));
        shutdown.stop();
        settle().await;
        assert!(drain.is_stopping());
        let (kept, handle) = spawn_loop(&fake, &drain, None);
        let report = handle.await.unwrap();
        assert_eq!(report.accepted, 0);
        assert!(kept.borrow().is_empty());
        assert_eq!(fake.waiting(), 1, "the waiting connection was left alone");
        run_worker.await.unwrap();
    });
}

#[test]
fn a_worker_at_its_limit_waits_and_drops_nothing() {
    local(async {
        let (_clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let _run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        let (kept, handle) = spawn_loop(&fake, &drain, Some(2));
        for n in 1..=4 {
            fake.push(Ok(n));
        }
        settle().await;
        assert_eq!(kept.borrow().len(), 2);
        assert_eq!(fake.waiting(), 2, "the rest wait in the queue");
        // One connection ends: exactly one more is accepted.
        kept.borrow_mut().remove(0);
        settle().await;
        let order: Vec<u32> = kept.borrow().iter().map(|(n, _)| *n).collect();
        assert_eq!(order, [2, 3]);
        assert_eq!(fake.waiting(), 1);
        // Stopping ends the wait at the limit, without accepting.
        shutdown.stop();
        settle().await;
        let report = handle.await.unwrap();
        assert_eq!(report.accepted, 3);
        assert_eq!(fake.waiting(), 1);
    });
}

#[test]
fn a_connection_error_is_skipped_at_once() {
    local(async {
        let (_clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let _run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        let (kept, handle) = spawn_loop(&fake, &drain, None);
        fake.push(Err(io::ErrorKind::ConnectionAborted.into()));
        fake.push(Err(Errno::PROTO.into()));
        fake.push(Ok(7));
        settle().await;
        assert_eq!(kept.borrow().len(), 1, "no pause, the clock never moved");
        shutdown.stop();
        settle().await;
        let report = handle.await.unwrap();
        assert_eq!(report.accepted, 1);
        assert_eq!(report.connection_errors, 2);
        assert_eq!(report.resource_errors, 0);
    });
}

#[test]
fn running_out_of_descriptors_pauses_the_loop_then_it_goes_on() {
    local(async {
        let (clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let _run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        let (kept, handle) = spawn_loop(&fake, &drain, None);
        fake.push(Err(Errno::MFILE.into()));
        fake.push(Ok(1));
        settle().await;
        assert!(kept.borrow().is_empty(), "paused");
        clock.advance(BACKOFF - Duration::from_millis(1));
        settle().await;
        assert!(kept.borrow().is_empty(), "still paused");
        clock.advance(Duration::from_millis(1));
        settle().await;
        assert_eq!(kept.borrow().len(), 1);
        shutdown.stop();
        settle().await;
        let report = handle.await.unwrap();
        assert_eq!(report.resource_errors, 1);
        assert_eq!(report.accepted, 1);
    });
}

#[test]
fn stopping_ends_a_pause() {
    local(async {
        let (_clock, shutdown, worker) = setup();
        let drain = worker.drain();
        let _run_worker = tokio::task::spawn_local(worker.run());
        let fake = Fake::default();
        let (_kept, handle) = spawn_loop(&fake, &drain, None);
        fake.push(Err(Errno::NOBUFS.into()));
        fake.push(Ok(1));
        settle().await;
        shutdown.stop();
        settle().await;
        let report = handle.await.unwrap();
        assert_eq!(report.accepted, 0);
        assert_eq!(fake.waiting(), 1);
    });
}

#[test]
fn errors_are_classified_by_whose_they_are() {
    let connection: [io::Error; 6] = [
        io::ErrorKind::ConnectionAborted.into(),
        io::ErrorKind::ConnectionReset.into(),
        io::ErrorKind::Interrupted.into(),
        Errno::PROTO.into(),
        Errno::NETUNREACH.into(),
        Errno::PERM.into(),
    ];
    for e in &connection {
        assert_eq!(classify(e), ErrorClass::Connection, "{e}");
    }
    let resources: [io::Error; 5] = [
        Errno::MFILE.into(),
        Errno::NFILE.into(),
        Errno::NOBUFS.into(),
        Errno::NOMEM.into(),
        io::Error::other("not a system error"),
    ];
    for e in &resources {
        assert_eq!(classify(e), ErrorClass::Resources, "{e}");
    }
}
