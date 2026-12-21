//! Connection events: close and shutdown reach the handler (brief; plan
//! T-HT-01: an event for each of the two).
//!
//! - Close: the client went away. The turn is cancelled (§11.5(1),
//!   R-11.5-1) and the request is not answered (§11.5(4), R-11.5-4); a
//!   stream being sent is closed (§16.3(5), R-16.3-5; §16.1(4)).
//! - Shutdown: running turns may continue until the grace period ends
//!   (§11.8(2), R-11.8-2); sockets and streams still open are ended
//!   (§11.8(3)).

use std::cell::{Cell, RefCell};
use std::task::Poll;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyStream, Events, Handler, HeaderList, PendingUpgrade, Refusal, Request, Response,
    ResponseBody, SendFailure, SendOutcome, Signals, Status, UpgradeProtocol,
};

use crate::support::{Out, Poller, Probe, ScriptStream, run};

/// Closing wakes every handle waiting for the close, and every handle
/// (including one made later) then reports closed, for good.
#[test]
fn closing_wakes_every_waiter_and_stays_closed() {
    let (signals, events) = Signals::new();
    let other = events.clone();
    let (a, b) = (Poller::new(), Poller::new());
    {
        let mut on_close = std::pin::pin!(events.closed());
        let mut also_on_close = std::pin::pin!(other.closed());
        assert!(a.poll(on_close.as_mut()).is_pending());
        assert!(b.poll(also_on_close.as_mut()).is_pending());
        assert!(!events.is_closed());

        signals.close();
        assert!(a.woken(), "a handler waiting for the close was not woken");
        assert!(
            b.woken(),
            "a second handle waiting for the close was not woken"
        );
        assert!(a.poll(on_close.as_mut()).is_ready());
        assert!(b.poll(also_on_close.as_mut()).is_ready());
    }
    signals.close();
    assert!(events.is_closed() && other.is_closed());
    assert!(signals.events().is_closed());
    assert_eq!(
        events.shutdown_deadline(),
        None,
        "a close is not a shutdown"
    );
}

/// A driver that drops its side of the exchange closes it, so no handler
/// waits forever on a connection that is gone.
#[test]
fn a_driver_that_goes_away_closes_the_exchange() {
    let (signals, events) = Signals::new();
    let p = Poller::new();
    let mut on_close = std::pin::pin!(events.closed());
    assert!(p.poll(on_close.as_mut()).is_pending());
    drop(signals);
    assert!(p.woken());
    assert!(events.is_closed());
    assert!(p.poll(on_close.as_mut()).is_ready());
}

/// Shutdown wakes the waiting handler with the end of the grace period, and
/// does not close the exchange: the turn runs on (§11.8(2), R-11.8-2).
#[test]
fn shutdown_brings_the_deadline_and_leaves_the_exchange_open() {
    let (signals, events) = Signals::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let p = Poller::new();
    let mut on_shutdown = std::pin::pin!(events.shutdown());
    assert!(p.poll(on_shutdown.as_mut()).is_pending());
    signals.shutdown(deadline);
    assert!(p.woken());
    assert_eq!(p.poll(on_shutdown.as_mut()), Poll::Ready(deadline));
    assert_eq!(events.shutdown_deadline(), Some(deadline));
    assert!(!events.is_closed());
    assert_eq!(signals.events().shutdown_deadline(), Some(deadline));
}

/// Running turns are bounded by the grace period (§11.8(2)): a second
/// request to stop may shorten the period, never lengthen it.
#[test]
fn the_grace_period_is_never_lengthened() {
    let (signals, events) = Signals::new();
    let now = Instant::now();
    signals.shutdown(now + Duration::from_secs(30));
    signals.shutdown(now + Duration::from_secs(10));
    assert_eq!(
        events.shutdown_deadline(),
        Some(now + Duration::from_secs(10))
    );
    signals.shutdown(now + Duration::from_secs(60));
    assert_eq!(
        events.shutdown_deadline(),
        Some(now + Duration::from_secs(10))
    );
}

/// What a handler did while it waited.
#[derive(Debug, Default)]
struct Seen {
    deadline: Cell<Option<Instant>>,
    closed_at_shutdown: Cell<Option<bool>>,
    woke_on_close: Cell<bool>,
}

/// A handler that waits for the client to go away, then gives up (a
/// cancelled turn is not answered, §11.5(4)).
#[derive(Debug, Default)]
struct WaitForClose(Seen);

impl Handler for WaitForClose {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        request.events.closed().await;
        self.0.woke_on_close.set(true);
        None
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// The client goes away while the handler is suspended: the close reaches
/// it (its task is woken and the close is seen), and the request is not
/// answered (§11.5(1), §11.5(4)).
#[test]
fn a_disconnect_reaches_a_suspended_handler() {
    let t = MemoryTransport::new();
    let h = WaitForClose::default();
    let p = Poller::new();
    let mut exchange =
        std::pin::pin!(t.exchange(&h, MemoryRequest::get("/slow").header("host", "a")));
    assert!(p.poll(exchange.as_mut()).is_pending());
    t.disconnect();
    assert!(p.woken(), "the disconnect did not wake the handler");
    let Poll::Ready(r) = p.poll(exchange.as_mut()) else {
        panic!("the handler did not see the close");
    };
    assert!(h.0.woke_on_close.get());
    assert!(!r.answered);
    assert_eq!(r.status, None);
}

/// A handler that waits for shutdown, notes what it saw, and still answers.
#[derive(Debug, Default)]
struct WaitForShutdown(Seen);

impl Handler for WaitForShutdown {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let deadline = request.events.shutdown().await;
        self.0.deadline.set(Some(deadline));
        self.0
            .closed_at_shutdown
            .set(Some(request.events.is_closed()));
        Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"done")).ok()
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// Shutdown begins while the handler is suspended: it is woken with the end
/// of the grace period, the exchange stays open, and its response is still
/// written in full (§11.8(2): accepted work continues until the deadline).
#[test]
fn shutdown_reaches_a_suspended_handler_which_still_answers() {
    let t = MemoryTransport::new();
    let h = WaitForShutdown::default();
    let deadline = Instant::now() + Duration::from_secs(30);
    let p = Poller::new();
    let mut exchange =
        std::pin::pin!(t.exchange(&h, MemoryRequest::get("/work").header("host", "a")));
    assert!(p.poll(exchange.as_mut()).is_pending());
    t.shutdown(deadline);
    assert!(p.woken(), "shutdown did not wake the handler");
    let Poll::Ready(r) = p.poll(exchange.as_mut()) else {
        panic!("the handler did not see the shutdown");
    };
    assert_eq!(h.0.deadline.get(), Some(deadline));
    assert_eq!(h.0.closed_at_shutdown.get(), Some(false));
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(r.body_bytes(), b"done");
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 4 });
}

/// An exchange that begins after shutdown has begun learns the deadline at
/// once (a request already on its way when the process was asked to stop
/// runs within the same grace period, §11.8(2)).
#[test]
fn an_exchange_begun_during_shutdown_learns_the_deadline() {
    let t = MemoryTransport::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    t.shutdown(deadline);
    let h = WaitForShutdown::default();
    let r = run(t.exchange(&h, MemoryRequest::get("/work").header("host", "a")));
    assert_eq!(h.0.deadline.get(), Some(deadline));
    assert_eq!(r.status, Some(Status::OK));
}

/// A handler that answers with a stream which produces one chunk and then
/// waits for its next item (an event stream between events).
struct Feed(RefCell<Option<ScriptStream>>);

impl Handler for Feed {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        let stream = self.0.borrow_mut().take()?;
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::new(stream)),
        )
        .ok()
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

fn feed() -> (Feed, Probe) {
    let (stream, probe) = ScriptStream::new(vec![
        Out::Chunk(Bytes::from_static(b"data: 1\n\n")),
        Out::Stall,
    ]);
    (Feed(RefCell::new(Some(stream))), probe)
}

/// A client that leaves closes the stream (§16.3(5), R-16.3-5; §16.1(4): its
/// producer is then cancelled). The client leaves
/// while the producer is waiting for its next item: the stream is dropped
/// without waiting for that item, and the delivery is reported as failed
/// after the head because the peer went away.
#[test]
fn a_disconnect_closes_a_stream_being_sent() {
    let t = MemoryTransport::new();
    let (h, probe) = feed();
    let p = Poller::new();
    let mut exchange =
        std::pin::pin!(t.exchange(&h, MemoryRequest::get("/feed").header("host", "a")));
    assert!(
        p.poll(exchange.as_mut()).is_pending(),
        "the stream is waiting"
    );
    assert!(probe.polls() >= 2, "the first chunk was not taken");
    assert!(!probe.dropped());

    t.disconnect();
    let mut done = None;
    for _ in 0..3 {
        if let Poll::Ready(r) = p.poll(exchange.as_mut()) {
            done = Some(r);
            break;
        }
    }
    let r = done.expect(
        "the client went away but the response stream was not closed: \
         the driver is still waiting on the producer's next item",
    );
    assert!(probe.dropped(), "the stream's producer was not cancelled");
    assert_eq!(
        r.outcome,
        SendOutcome::Failed {
            head_sent: true,
            body_bytes: 9,
            cause: SendFailure::PeerGone
        }
    );
}

/// A handler that accepts a socket upgrade and keeps the exchange's events
/// and the future of the connection.
#[derive(Default)]
struct Socket {
    events: RefCell<Option<Events>>,
    pending: RefCell<Option<PendingUpgrade>>,
}

impl Handler for Socket {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        *self.events.borrow_mut() = Some(request.events.clone());
        let (response, pending) = request.upgrade?.accept(HeaderList::new());
        *self.pending.borrow_mut() = Some(pending);
        Some(response)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// An upgraded connection outlives its handler's `serve`: shutdown still
/// reaches it, so that open sockets can be closed with 1001 (§11.8(3),
/// R-11.8-3), and the client's going away closes it (§16.5).
#[test]
fn events_reach_an_upgraded_connection() {
    let t = MemoryTransport::new();
    let h = Socket::default();
    let r = run(t.exchange(
        &h,
        MemoryRequest::get("/ws")
            .header("host", "a")
            .upgrade(UpgradeProtocol::WebSocket),
    ));
    let client = r.upgraded.expect("upgraded");
    let _io = run(h.pending.borrow_mut().take().unwrap()).expect("completed");
    let events = h.events.borrow_mut().take().unwrap();
    assert!(!events.is_closed(), "the socket was closed after the 101");

    let deadline = Instant::now() + Duration::from_secs(30);
    t.shutdown(deadline);
    assert_eq!(events.shutdown_deadline(), Some(deadline));
    assert!(!events.is_closed());

    drop(client);
    assert!(
        events.is_closed(),
        "the client left but the socket was not closed"
    );
}
