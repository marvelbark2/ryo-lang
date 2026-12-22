//! Shutdown, from §11.8 and the signal rows of §11.5(1), in virtual time:
//! the order of the phases, the grace period and its default, cancellation
//! at the deadline and not before, and 1,000 requests in flight through the
//! in-memory transport.

mod serving;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    ConnectionInfo, ConnectionLimits, Handler, HeaderList, Refusal, Request, Response, Scheme,
    Status, TrustedProxies,
};
use ryo_http::limits::{ConnectionConfig, ConnectionEnd, LINGER};
use ryo_http::shutdown::{
    Clock, DEFAULT_GRACE, DEFAULT_UNWIND, Drain, Exchange, ManualClock, Phase, ProcessShutdown,
    ShutdownConfig, WorkerShutdown,
};
use serving::wire::{http2_frame, http2_get};
use serving::{local, settle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn setup(grace: Duration) -> (ManualClock, ProcessShutdown, WorkerShutdown) {
    let clock = ManualClock::new();
    let shutdown =
        ProcessShutdown::with_clock(ShutdownConfig::with_grace(grace), Arc::new(clock.clone()));
    let worker = shutdown.worker();
    (clock, shutdown, worker)
}

#[test]
fn the_grace_period_is_thirty_seconds_unless_configured() {
    assert_eq!(DEFAULT_GRACE, Duration::from_secs(30));
    assert_eq!(ShutdownConfig::default().grace, Duration::from_secs(30));
    let clock = ManualClock::new();
    let t0 = clock.now();
    let shutdown = ProcessShutdown::with_clock(ShutdownConfig::default(), Arc::new(clock.clone()));
    assert_eq!(shutdown.deadline(), None);
    assert!(!shutdown.is_stopping());
    assert_eq!(shutdown.stop(), t0 + Duration::from_secs(30));
    assert!(shutdown.is_stopping());

    let configured = ProcessShutdown::with_clock(
        ShutdownConfig::with_grace(Duration::from_secs(5)),
        Arc::new(clock.clone()),
    );
    assert_eq!(configured.stop(), t0 + Duration::from_secs(5));
}

#[test]
fn the_grace_period_counts_from_the_request_to_stop() {
    let (clock, shutdown, _worker) = setup(Duration::from_secs(10));
    clock.advance(Duration::from_secs(100));
    let asked = clock.now();
    assert_eq!(shutdown.stop(), asked + Duration::from_secs(10));
}

#[test]
fn every_open_exchange_learns_the_deadline_and_runs_on() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (_a, events_a) = drain.exchange();
        let (_b, events_b) = drain.exchange();
        settle().await;
        assert_eq!(drain.phase(), Phase::Running);
        assert_eq!(events_a.shutdown_deadline(), None);

        let deadline = shutdown.stop();
        settle().await;
        assert_eq!(drain.phase(), Phase::Stopping { deadline });
        assert_eq!(drain.deadline(), Some(deadline));
        for events in [&events_a, &events_b] {
            assert_eq!(events.shutdown_deadline(), Some(deadline));
            assert!(!events.is_closed(), "work in progress runs on");
        }
        assert_eq!(deadline, clock.now() + Duration::from_secs(30));
        drop(run);
    });
}

#[test]
fn cancellation_comes_when_the_grace_period_passes_and_not_before() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (exchange, events) = drain.exchange();
        shutdown.stop();
        settle().await;

        clock.advance(Duration::from_secs(30) - Duration::from_nanos(1));
        settle().await;
        assert!(!events.is_closed());
        assert!(matches!(drain.phase(), Phase::Stopping { .. }));

        clock.advance(Duration::from_nanos(1));
        settle().await;
        assert!(
            events.is_closed(),
            "§11.8(4): remaining tasks receive cancellation"
        );
        assert_eq!(drain.phase(), Phase::Cancelling);

        drop(exchange);
        let report = run.await.unwrap();
        assert!(!report.within_grace);
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.completed_in_grace, 0);
        assert_eq!(report.abandoned_exchanges, 0);
        assert_eq!(drain.phase(), Phase::Stopped);
    });
}

#[test]
fn a_drain_whose_work_ends_in_time_cancels_nothing() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let guard = drain.connection();
        let exchanges: Vec<_> = (0..3).map(|_| drain.exchange()).collect();
        let deadline = shutdown.stop();
        settle().await;
        clock.advance(Duration::from_secs(1));
        let events: Vec<_> = exchanges.iter().map(|(_, e)| e.clone()).collect();
        drop(exchanges);
        settle().await;
        assert!(!run.is_finished(), "a connection is still open");
        drop(guard);
        let report = run.await.unwrap();
        assert!(report.within_grace);
        assert_eq!(report.cancelled, 0);
        assert_eq!(report.completed_in_grace, 3);
        assert_eq!(report.deadline, deadline);
        assert!(report.finished_at < deadline);
        // Ending normally reads as closed (the exchange is over), but none
        // of them was cancelled: each ended before the deadline.
        assert!(events.iter().all(|e| e.is_closed()));
    });
}

#[test]
fn a_drain_with_nothing_open_ends_at_once() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let run = tokio::task::spawn_local(worker.run());
        let t0 = clock.now();
        shutdown.stop();
        let report = run.await.unwrap();
        assert!(report.within_grace);
        assert_eq!(report.finished_at, t0);
        assert_eq!(report.cancelled, 0);
    });
}

#[test]
fn an_exchange_opened_while_stopping_learns_the_deadline_at_once() {
    local(async {
        let (_clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let _run = tokio::task::spawn_local(worker.run());
        let _guard = drain.connection();
        let deadline = shutdown.stop();
        settle().await;
        // A request already on its way on an open connection.
        let (_late, events) = drain.exchange();
        assert_eq!(events.shutdown_deadline(), Some(deadline));
        assert!(!events.is_closed());
    });
}

#[test]
fn an_exchange_opened_after_the_deadline_is_cancelled_at_once() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(1));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let guard = drain.connection();
        shutdown.stop();
        settle().await;
        clock.advance(Duration::from_secs(1));
        settle().await;
        assert_eq!(drain.phase(), Phase::Cancelling);
        let (late, events) = drain.exchange();
        assert!(events.is_closed());
        assert!(events.shutdown_deadline().is_some());
        drop(late);
        drop(guard);
        let report = run.await.unwrap();
        assert_eq!(report.cancelled, 1);
        // After the drain, too.
        let (_after, events) = drain.exchange();
        assert!(events.is_closed());
    });
}

#[test]
fn cancelled_work_that_unwinds_ends_the_drain_early() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(2));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (exchange, events) = drain.exchange();
        // The turn: waits for its exchange to close, unwinds, ends.
        let unwound = Rc::new(Cell::new(false));
        let u = unwound.clone();
        tokio::task::spawn_local(async move {
            events.closed().await;
            u.set(true);
            drop(exchange);
        });
        shutdown.stop();
        settle().await;
        clock.advance(Duration::from_secs(2));
        settle().await;
        assert!(unwound.get());
        let report = run.await.unwrap();
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.abandoned_exchanges, 0);
        assert!(report.finished_at < report.deadline + DEFAULT_UNWIND);
    });
}

#[test]
fn work_that_does_not_unwind_is_abandoned_after_the_allowance() {
    local(async {
        let clock = ManualClock::new();
        let mut config = ShutdownConfig::with_grace(Duration::from_secs(2));
        config.unwind = Duration::from_secs(3);
        let shutdown = ProcessShutdown::with_clock(config, Arc::new(clock.clone()));
        let worker = shutdown.worker();
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        // §11.5(2): a task that never suspends is not interrupted.
        let (_stuck, _events) = drain.exchange();
        let _conn = drain.connection();
        let deadline = shutdown.stop();
        settle().await;
        clock.advance(Duration::from_secs(2));
        settle().await;
        assert_eq!(drain.phase(), Phase::Cancelling);
        clock.advance(Duration::from_secs(3) - Duration::from_nanos(1));
        settle().await;
        assert!(!run.is_finished());
        clock.advance(Duration::from_nanos(1));
        let report = run.await.unwrap();
        assert_eq!(report.abandoned_exchanges, 1);
        assert_eq!(report.abandoned_connections, 1);
        assert_eq!(report.finished_at, deadline + Duration::from_secs(3));
        assert_eq!(drain.phase(), Phase::Stopped);
    });
}

#[test]
fn a_worker_that_reaches_the_deadline_late_still_lets_its_turns_unwind() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(2));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (exchange, events) = drain.exchange();
        let unwound = Rc::new(Cell::new(false));
        let u = unwound.clone();
        tokio::task::spawn_local(async move {
            events.closed().await;
            u.set(true);
            drop(exchange);
        });
        let deadline = shutdown.stop();
        settle().await;
        // A blocking call, or a suspended machine: the worker's next poll
        // comes after the deadline and the whole unwind allowance.
        clock.advance(Duration::from_secs(2) + DEFAULT_UNWIND + Duration::from_secs(1));
        let report = run.await.unwrap();
        assert!(unwound.get(), "§11.5(3): the turn unwound");
        assert_eq!((report.cancelled, report.abandoned_exchanges), (1, 0));
        assert_eq!(report.deadline, deadline);
        assert!(!report.within_grace);
    });
}

#[test]
fn the_unwind_allowance_counts_from_the_cancellation() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(2));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (_stuck, _events) = drain.exchange();
        shutdown.stop();
        settle().await;
        // Cancelled three seconds late.
        clock.advance(Duration::from_secs(5));
        let cancelled_at = clock.now();
        settle().await;
        assert_eq!(drain.phase(), Phase::Cancelling);
        clock.advance(DEFAULT_UNWIND - Duration::from_nanos(1));
        settle().await;
        assert!(!run.is_finished());
        clock.advance(Duration::from_nanos(1));
        let report = run.await.unwrap();
        assert_eq!(report.finished_at, cancelled_at + DEFAULT_UNWIND);
        assert_eq!(report.abandoned_exchanges, 1);
    });
}

thread_local! {
    /// The exchange [`EndsAnother`] ends when it is woken.
    static ANOTHER: RefCell<Option<Exchange>> = const { RefCell::new(None) };
}

/// A waker that ends an exchange of the same drain, as an executor that
/// runs or drops a task inside `wake` may.
struct EndsAnother;

impl std::task::Wake for EndsAnother {
    fn wake(self: Arc<Self>) {
        let another = ANOTHER.take();
        drop(another);
    }
}

#[test]
fn a_waker_may_use_the_drain_it_was_woken_by() {
    let waker = std::task::Waker::from(Arc::new(EndsAnother));
    local(async {
        // Closed by its driver.
        let (_clock, _shutdown, worker) = setup(Duration::from_secs(1));
        let drain = worker.drain();
        let (first, events) = drain.exchange();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(events.poll_closed(&mut cx).is_pending());
        ANOTHER.set(Some(drain.exchange().0));
        first.close();
        assert!(ANOTHER.take().is_none(), "the waker ran");
        assert_eq!(drain.exchanges(), 1);

        // Told of the shutdown, then of the cancellation.
        let (clock, shutdown, worker) = setup(Duration::from_secs(1));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (first, events) = drain.exchange();
        let (last, last_events) = drain.exchange();
        assert!(events.poll_shutdown(&mut cx).is_pending());
        ANOTHER.set(Some(drain.exchange().0));
        shutdown.stop();
        settle().await;
        assert!(ANOTHER.take().is_none(), "the waker ran");
        assert!(
            last_events.shutdown_deadline().is_some(),
            "the walk went on"
        );
        assert!(events.poll_closed(&mut cx).is_pending());
        ANOTHER.set(Some(last));
        clock.advance(Duration::from_secs(1));
        settle().await;
        assert!(ANOTHER.take().is_none(), "the waker ran");
        assert!(events.is_closed() && last_events.is_closed());
        drop(first);
        assert_eq!(run.await.unwrap().abandoned_exchanges, 0);
    });
}

#[test]
fn a_second_request_may_bring_the_deadline_forward_never_back() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (_exchange, events) = drain.exchange();
        let t0 = clock.now();
        let first = shutdown.stop();
        settle().await;
        assert_eq!(first, t0 + Duration::from_secs(30));

        assert_eq!(shutdown.stop_by(t0 + Duration::from_secs(40)), first);
        clock.advance(Duration::from_secs(1));
        assert_eq!(shutdown.stop(), first, "a repeated stop restarts nothing");
        settle().await;
        assert_eq!(events.shutdown_deadline(), Some(first));

        let sooner = t0 + Duration::from_secs(5);
        assert_eq!(shutdown.stop_by(sooner), sooner);
        settle().await;
        assert_eq!(events.shutdown_deadline(), Some(sooner));
        assert_eq!(drain.deadline(), Some(sooner));

        clock.advance_to(sooner);
        settle().await;
        assert!(events.is_closed());
        drop(_exchange);
        let report = run.await.unwrap();
        assert_eq!(report.deadline, sooner);
    });
}

#[test]
fn stopping_by_now_cancels_at_once() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(30));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (exchange, events) = drain.exchange();
        shutdown.stop();
        settle().await;
        shutdown.stop_by(clock.now());
        settle().await;
        assert!(events.is_closed());
        drop(exchange);
        assert_eq!(run.await.unwrap().cancelled, 1);
    });
}

#[test]
fn connection_drivers_see_stopping_then_cancellation() {
    local(async {
        let (clock, shutdown, worker) = setup(Duration::from_secs(10));
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let guard = drain.connection();
        let seen: Rc<RefCell<Vec<&'static str>>> = Rc::default();
        let s = seen.clone();
        let d = guard.drain().clone();
        let driver = tokio::task::spawn_local(async move {
            let deadline = d.stopping().await;
            s.borrow_mut().push("stopping");
            d.cancelled().await;
            s.borrow_mut().push("cancelled");
            deadline
        });
        settle().await;
        assert!(seen.borrow().is_empty());
        let deadline = shutdown.stop();
        settle().await;
        assert_eq!(*seen.borrow(), ["stopping"]);
        clock.advance(Duration::from_secs(10));
        settle().await;
        assert_eq!(*seen.borrow(), ["stopping", "cancelled"]);
        assert_eq!(driver.await.unwrap(), deadline);
        drop(guard);
        run.await.unwrap();
    });
}

#[test]
fn closing_an_exchange_is_the_client_going_away() {
    local(async {
        let (_clock, _shutdown, worker) = setup(Duration::from_secs(10));
        let drain = worker.drain();
        let (exchange, events) = drain.exchange();
        let other = exchange.events();
        assert!(!events.is_closed());
        exchange.close();
        assert!(events.is_closed() && other.is_closed());
        assert_eq!(drain.exchanges(), 1, "closed, but its turn still unwinds");
        drop(exchange);
        assert_eq!(drain.exchanges(), 0);
    });
}

#[test]
fn exchange_slots_are_reused() {
    let (_clock, _shutdown, worker) = setup(Duration::from_secs(10));
    let drain = worker.drain();
    let (a, _) = drain.exchange();
    let (b, _) = drain.exchange();
    let (ka, kb) = (a.key(), b.key());
    assert_ne!(ka, kb);
    drop(a);
    let (c, _) = drain.exchange();
    assert_eq!(c.key(), ka);
    drop((b, c));
}

#[test]
fn every_worker_hears_one_request() {
    let clock = ManualClock::new();
    let shutdown = ProcessShutdown::with_clock(
        ShutdownConfig::with_grace(Duration::from_secs(10)),
        Arc::new(clock.clone()),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let threads: Vec<_> = (0..3)
        .map(|_| {
            let shutdown = shutdown.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                local(async move {
                    let worker = shutdown.worker();
                    let drain = worker.drain();
                    let (exchange, events) = drain.exchange();
                    tokio::task::spawn_local(async move {
                        let deadline = events.shutdown().await;
                        tx.send(deadline).unwrap();
                        drop(exchange);
                    });
                    worker.run().await
                })
            })
        })
        .collect();
    drop(tx);
    let deadline = shutdown.stop();
    let heard: Vec<Instant> = rx.iter().collect();
    assert_eq!(heard, [deadline; 3]);
    for t in threads {
        assert!(t.join().unwrap().within_grace);
    }
}

#[test]
fn the_manual_clock_wakes_sleeps_only_when_advanced() {
    local(async {
        let clock = ManualClock::new();
        let t0 = clock.now();
        let done = Rc::new(Cell::new(false));
        let d = done.clone();
        let sleep = clock.sleep_until(t0 + Duration::from_secs(5));
        tokio::task::spawn_local(async move {
            sleep.await;
            d.set(true);
        });
        settle().await;
        assert_eq!(clock.sleepers(), 1);
        clock.advance(Duration::from_secs(4));
        settle().await;
        assert!(!done.get());
        clock.advance_to(t0);
        assert_eq!(clock.now(), t0 + Duration::from_secs(4), "never backwards");
        clock.advance(Duration::from_secs(1));
        settle().await;
        assert!(done.get());
        assert_eq!(clock.sleepers(), 0);
    });
}

/// A handler whose turns are in flight when the shutdown arrives: each
/// counts itself in, waits until its events learn of the shutdown, then
/// works for `work(n)` of virtual time and answers 200, unless its exchange
/// closes first (cancellation), in which case it is not answered
/// (§11.5(4)).
struct InFlight {
    clock: ManualClock,
    in_flight: Cell<usize>,
    work: fn(usize) -> Duration,
    told: RefCell<Vec<Instant>>,
    started: Cell<usize>,
}

impl Handler for InFlight {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let n = self.started.get();
        self.started.set(n + 1);
        self.in_flight.set(self.in_flight.get() + 1);
        let deadline = request.events.shutdown().await;
        self.told.borrow_mut().push(deadline);
        let mut work = self.clock.sleep_until(self.clock.now() + (self.work)(n));
        let closed = std::future::poll_fn(|cx| {
            if request.events.poll_closed(cx).is_ready() {
                return std::task::Poll::Ready(true);
            }
            work.as_mut().poll(cx).map(|()| false)
        })
        .await;
        self.in_flight.set(self.in_flight.get() - 1);
        if closed {
            return None;
        }
        let body = Bytes::from(format!("done {}", request.head.path()));
        Response::full(Status::OK, HeaderList::new(), body).ok()
    }

    async fn refuse<'r>(&'r self, _refusal: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// Glue between a worker's drain and one in-memory connection: the
/// connection is counted while its exchanges run, learns of stopping and of
/// cancellation from the drain, and passes both to the transport's
/// exchanges (as a protocol driver does for its own).
fn attach(
    drain: &Drain,
    transport: Rc<MemoryTransport>,
) -> Rc<RefCell<Option<ryo_http::shutdown::ConnectionGuard>>> {
    let guard = Rc::new(RefCell::new(Some(drain.connection())));
    let d = drain.clone();
    tokio::task::spawn_local(async move {
        let deadline = d.stopping().await;
        transport.shutdown(deadline);
        d.cancelled().await;
        transport.disconnect();
    });
    guard
}

fn run_in_flight(requests: usize, grace: Duration, work: fn(usize) -> Duration) -> Outcome {
    local(async move {
        let clock = ManualClock::new();
        let shutdown =
            ProcessShutdown::with_clock(ShutdownConfig::with_grace(grace), Arc::new(clock.clone()));
        let worker = shutdown.worker();
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let transport = Rc::new(MemoryTransport::new());
        let handler = Rc::new(InFlight {
            clock: clock.clone(),
            in_flight: Cell::new(0),
            work,
            told: RefCell::new(Vec::new()),
            started: Cell::new(0),
        });
        let connection = attach(&drain, transport.clone());
        let tasks: Vec<_> = (0..requests)
            .map(|n| {
                let (t, h) = (transport.clone(), handler.clone());
                tokio::task::spawn_local(async move {
                    let request = MemoryRequest::get(&format!("/{n}")).header("host", "app.test");
                    t.exchange(&*h, request).await
                })
            })
            .collect();
        settle().await;
        assert_eq!(
            handler.in_flight.get(),
            requests,
            "every request is in flight"
        );

        let t0 = clock.now();
        let deadline = shutdown.stop();
        settle().await;
        // Advance in steps of 10 ms of virtual time until every exchange has
        // ended, or well past the grace period and the unwind allowance.
        let limit = grace + DEFAULT_UNWIND + Duration::from_secs(1);
        let mut finished_at = None;
        while clock.now() - t0 <= limit {
            if tasks.iter().all(|t| t.is_finished()) {
                finished_at = Some(clock.now());
                break;
            }
            clock.advance(Duration::from_millis(10));
            settle().await;
        }
        let mut answered = Vec::new();
        for t in tasks {
            answered.push(t.await.unwrap());
        }
        connection.borrow_mut().take();
        let report = run.await.unwrap();
        let told = handler.told.borrow().clone();
        Outcome {
            t0,
            deadline,
            finished_at: finished_at.expect("every exchange ended"),
            answered: answered
                .iter()
                .map(|r| (r.answered, r.status, r.body_bytes()))
                .collect(),
            told,
            within_grace: report.within_grace,
        }
    })
}

struct Outcome {
    t0: Instant,
    deadline: Instant,
    finished_at: Instant,
    answered: Vec<(bool, Option<Status>, Vec<u8>)>,
    told: Vec<Instant>,
    within_grace: bool,
}

#[test]
fn a_shutdown_during_1000_requests_in_flight_completes_them_all_within_the_grace_period() {
    let grace = Duration::from_secs(30);
    // Work from 1 ms to 10 s after the shutdown, spread over the requests.
    let out = run_in_flight(1000, grace, |n| {
        Duration::from_millis(1 + (n as u64 * 10) % 10_000)
    });
    assert_eq!(out.deadline, out.t0 + grace);
    assert_eq!(out.told.len(), 1000, "every turn was told of the shutdown");
    assert!(out.told.iter().all(|d| *d == out.deadline));
    for (n, (answered, status, body)) in out.answered.iter().enumerate() {
        assert!(*answered, "request {n} answered");
        assert_eq!(*status, Some(Status::OK));
        assert_eq!(body, format!("done /{n}").as_bytes());
    }
    assert!(out.finished_at - out.t0 <= grace);
    assert!(out.within_grace);
}

#[test]
fn requests_still_running_at_the_deadline_are_cancelled_and_not_answered() {
    let grace = Duration::from_secs(30);
    // Every tenth request would need 60 s: past the grace period.
    let out = run_in_flight(100, grace, |n| {
        if n % 10 == 0 {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(1)
        }
    });
    for (n, (answered, status, _)) in out.answered.iter().enumerate() {
        if n % 10 == 0 {
            assert!(!answered, "request {n} ended by cancellation (§11.5(4))");
            assert_eq!(*status, None);
        } else {
            assert!(*answered, "request {n} finished within the grace period");
        }
    }
    assert_eq!(out.finished_at, out.deadline, "cancelled at the deadline");
}

/// Answers with this many bytes once it has heard of the shutdown.
struct Answers(usize);

impl Handler for Answers {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        request.events.shutdown().await;
        let body = Bytes::from(vec![b'x'; self.0]);
        Response::full(Status::OK, HeaderList::new(), body).ok()
    }
    async fn refuse<'r>(&'r self, _refusal: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// A closing HTTP/2 connection whose client has acknowledged the server's
/// `PING`, and reads no more once it has all but `unread` bytes of an answer
/// of `answer`. The transport holds 16 KiB, as a kernel's buffer would, so
/// the server has written everything by then.
struct Waits {
    answer: usize,
    unread: usize,
    /// The client goes on giving back window, a byte at a time.
    nags: bool,
    send_timeout: Duration,
}

impl Waits {
    fn new(answer: usize, unread: usize) -> Waits {
        Waits {
            answer,
            unread,
            nags: false,
            send_timeout: ConnectionLimits::default().send_timeout,
        }
    }

    /// How long the server waits for the client to close, up to a second
    /// more than [`LINGER`], and how the connection ended if it did.
    async fn measure(self) -> (Duration, Option<ConnectionEnd>) {
        let shutdown = ProcessShutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let guard = worker.drain().connection();
        let _run = tokio::task::spawn_local(worker.run());
        let (mut client, server) = tokio::io::duplex(16 * 1024);
        let mut limits = ConnectionLimits::default();
        limits.send_timeout = self.send_timeout;
        let serving = tokio::task::spawn_local(async move {
            let addr = "127.0.0.1:80".parse().unwrap();
            let info = ConnectionInfo::new(1, addr, addr, Scheme::Http);
            let config = ConnectionConfig::new(limits, TrustedProxies::none()).unwrap();
            let handler = Answers(self.answer);
            ryo_http::h2::serve_drained(server, &info, &config, &handler, guard).await
        });
        client.write_all(&http2_get("/")).await.unwrap();
        settle().await;
        shutdown.stop();
        // The answer fills the transport before the client reads any of it.
        settle().await;
        let (mut left, mut acknowledged) = (self.answer - self.unread, false);
        while left > 0 || !acknowledged {
            let mut head = [0; 9];
            client.read_exact(&mut head).await.unwrap();
            let len = usize::from(head[1]) << 8 | usize::from(head[2]);
            let data = head[3] == 0;
            let take = if data { len.min(left) } else { len };
            let mut payload = vec![0; take];
            client.read_exact(&mut payload).await.unwrap();
            if data {
                left -= take;
            }
            if head[3] == 6 && head[4] == 0 {
                let pong = http2_frame(6, 1, 0, &payload);
                client.write_all(&pong).await.unwrap();
                acknowledged = true;
            }
        }
        let since = Instant::now();
        let nagging = tokio::task::spawn_local(async move {
            let credit = http2_frame(8, 0, 0, &[0, 0, 0, 1]);
            if self.nags {
                while client.write_all(&credit).await.is_ok() {
                    tokio::time::sleep(LINGER / 10).await;
                }
            }
            // Held open until the server has made up its mind.
            std::future::pending::<()>().await;
        });
        let patience = LINGER + Duration::from_secs(1);
        let end = tokio::time::timeout(patience, serving).await;
        nagging.abort();
        (since.elapsed(), end.ok().map(Result::unwrap))
    }
}

#[test]
fn a_client_that_let_the_buffers_fill_has_longer_to_read_them_out() {
    local(async {
        // The driver has written everything, and the end of its stream; it
        // must not take the silence for the client's having read it.
        let (_, end) = Waits::new(60 * 1024, 8 * 1024).measure().await;
        assert_eq!(end, None, "the connection still waits");
    });
}

#[test]
fn a_client_that_keeps_a_finished_connection_open_holds_it_only_briefly() {
    local(async {
        let (waited, end) = Waits::new(1024, 0).measure().await;
        assert_eq!(end, Some(ConnectionEnd::Shutdown), "{waited:?}");
        // The wait for the client's close, not a close at once.
        assert!(waited > LINGER / 2, "{waited:?}");
    });
}

/// It has read its answer; the window it gives back is for nothing that was
/// sent.
#[test]
fn nor_does_one_that_gives_back_window_hold_it_longer() {
    local(async {
        let mut waits = Waits::new(1024, 0);
        waits.nags = true;
        let (waited, end) = waits.measure().await;
        assert_eq!(end, Some(ConnectionEnd::Shutdown), "{waited:?}");
    });
}

/// However much there may be to read, a client that takes nothing for
/// `send_timeout` is not waited for much longer; one that gives back window
/// takes something.
#[test]
fn a_client_with_much_to_read_shows_that_it_reads() {
    local(async {
        let mut silent = Waits::new(60 * 1024, 8 * 1024);
        silent.send_timeout = Duration::from_millis(400);
        let mut reads = Waits::new(60 * 1024, 8 * 1024);
        reads.send_timeout = Duration::from_millis(400);
        reads.nags = true;
        let ((waited, silent), (_, reads)) = tokio::join!(silent.measure(), reads.measure());
        assert_eq!(silent, Some(ConnectionEnd::Shutdown), "{waited:?}");
        assert_eq!(reads, None, "the connection still waits");
    });
}
