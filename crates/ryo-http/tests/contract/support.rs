//! Helpers for the contract tests: an executor that refuses to hang, body
//! sources and response streams that count what is done to them, chunks
//! whose live copies are counted, and a recording handler.
//!
//! Nothing here depends on how `ryo_http::api` is implemented; it only plays
//! the parts the contract leaves to others (a driver's source, a handler's
//! stream, a handler).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use bytes::Bytes;
use ryo_http::api::{
    BodyError, BodySource, ChunkStream, ConnectionInfo, HeaderList, HeaderName, HeaderValue,
    Refusal, RefusalCause, Response, Scheme, StreamError,
};

/// A waker that records whether it was woken since it was last asked.
#[derive(Debug, Default)]
pub struct WakeFlag {
    woken: AtomicBool,
}

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
    }
}

/// Polls futures by hand with a waker whose wake-ups can be observed, so a
/// test can suspend a handler, fire an event, and check that the event woke
/// it.
#[derive(Debug)]
pub struct Poller {
    flag: Arc<WakeFlag>,
    waker: Waker,
}

impl Poller {
    pub fn new() -> Poller {
        let flag = Arc::new(WakeFlag::default());
        let waker = Waker::from(flag.clone());
        Poller { flag, waker }
    }

    /// Polls once. The wake flag is cleared first, so [`Poller::woken`]
    /// afterwards tells whether anything woke the task after this poll.
    pub fn poll<F: Future + ?Sized>(&self, fut: Pin<&mut F>) -> Poll<F::Output> {
        self.flag.woken.store(false, Ordering::SeqCst);
        fut.poll(&mut Context::from_waker(&self.waker))
    }

    /// Whether the waker was woken since the last poll.
    pub fn woken(&self) -> bool {
        self.flag.woken.load(Ordering::SeqCst)
    }

    /// A context over this poller's waker, for polling a `poll_*` method.
    pub fn cx(&self) -> Context<'_> {
        Context::from_waker(&self.waker)
    }
}

/// Runs a future that lives wholly in memory to completion. A future that is
/// pending without having arranged to be woken can never finish in memory:
/// that is a failure (a lost wake-up or a deadlock), reported instead of
/// hanging the test run.
pub fn run<F: Future>(fut: F) -> F::Output {
    let poller = Poller::new();
    let mut fut = std::pin::pin!(fut);
    loop {
        if let Poll::Ready(v) = poller.poll(fut.as_mut()) {
            return v;
        }
        assert!(
            poller.woken(),
            "the future is pending and nothing will wake it (a lost wake-up or a deadlock)"
        );
    }
}

/// What a test observes of a source or stream it handed over.
#[derive(Clone, Debug, Default)]
pub struct Probe {
    polls: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
}

impl Probe {
    pub fn polls(&self) -> usize {
        self.polls.get()
    }
    pub fn dropped(&self) -> bool {
        self.dropped.get()
    }
}

/// One step of a scripted request body, as a driver would deliver it.
#[derive(Debug)]
pub enum In {
    /// A chunk.
    Chunk(Bytes),
    /// A failure (the connection closed, the framing broke).
    Fail(BodyError),
    /// Nothing yet; the bytes arrive a moment later (the waker is woken).
    Later,
}

/// A body source that plays a script, counts its polls and notes its drop.
/// After the script it reports the end of the body.
#[derive(Debug)]
pub struct ScriptSource {
    steps: VecDeque<In>,
    probe: Probe,
}

impl ScriptSource {
    pub fn new(steps: Vec<In>) -> (ScriptSource, Probe) {
        let probe = Probe::default();
        (
            ScriptSource {
                steps: steps.into(),
                probe: probe.clone(),
            },
            probe,
        )
    }
}

impl BodySource for ScriptSource {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.probe.polls.set(self.probe.polls.get() + 1);
        match self.steps.pop_front() {
            None => Poll::Ready(None),
            Some(In::Chunk(b)) => Poll::Ready(Some(Ok(b))),
            Some(In::Fail(e)) => Poll::Ready(Some(Err(e))),
            Some(In::Later) => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }
}

impl Drop for ScriptSource {
    fn drop(&mut self) {
        self.probe.dropped.set(true);
    }
}

/// One step of a scripted response stream, as a handler's producer would
/// yield it.
#[derive(Debug)]
pub enum Out {
    /// A chunk.
    Chunk(Bytes),
    /// The producer failed.
    Fail(&'static str),
    /// The producer waits for its next item and has arranged nothing to wake
    /// the reader: only an event outside the stream can end the wait.
    Stall,
}

/// A response stream that plays a script, counts its polls and notes its
/// drop (the drop is how a producer learns that its stream was closed,
/// §16.1(4)).
#[derive(Debug)]
pub struct ScriptStream {
    steps: VecDeque<Out>,
    probe: Probe,
}

impl ScriptStream {
    pub fn new(steps: Vec<Out>) -> (ScriptStream, Probe) {
        let probe = Probe::default();
        (
            ScriptStream {
                steps: steps.into(),
                probe: probe.clone(),
            },
            probe,
        )
    }
}

impl ChunkStream for ScriptStream {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        self.probe.polls.set(self.probe.polls.get() + 1);
        match self.steps.front() {
            Some(Out::Stall) => Poll::Pending,
            _ => match self.steps.pop_front() {
                None => Poll::Ready(None),
                Some(Out::Chunk(b)) => Poll::Ready(Some(Ok(b))),
                Some(Out::Fail(reason)) => Poll::Ready(Some(Err(StreamError::new(reason)))),
                Some(Out::Stall) => Poll::Pending,
            },
        }
    }
}

impl Drop for ScriptStream {
    fn drop(&mut self) {
        self.probe.dropped.set(true);
    }
}

/// 64 KiB with a fixed address: a stand-in for a driver's read buffer, so a
/// test can tell whether a chunk is this memory or a copy of it.
pub static BLOCK: [u8; 65_536] = [0x5a; 65_536];

/// Counts the chunks alive at once.
#[derive(Debug, Default)]
pub struct Gauge {
    live: AtomicUsize,
    peak: AtomicUsize,
    made: AtomicUsize,
}

impl Gauge {
    pub fn live(&self) -> usize {
        self.live.load(Ordering::SeqCst)
    }
    pub fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
    pub fn made(&self) -> usize {
        self.made.load(Ordering::SeqCst)
    }
}

/// The owner of one chunk: a slice of [`BLOCK`] whose life is counted by a
/// [`Gauge`]. While any `Bytes` made from it (or a clone of one) lives, the
/// lease lives.
#[derive(Debug)]
struct Lease {
    len: usize,
    gauge: Arc<Gauge>,
}

impl Lease {
    fn bytes(len: usize, gauge: &Arc<Gauge>) -> Bytes {
        let live = gauge.live.fetch_add(1, Ordering::SeqCst) + 1;
        gauge.peak.fetch_max(live, Ordering::SeqCst);
        gauge.made.fetch_add(1, Ordering::SeqCst);
        Bytes::from_owner(Lease {
            len,
            gauge: gauge.clone(),
        })
    }
}

impl AsRef<[u8]> for Lease {
    fn as_ref(&self) -> &[u8] {
        &BLOCK[..self.len]
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.gauge.live.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A body source that delivers `total` bytes as counted slices of
/// [`BLOCK`], each at most 64 KiB, and counts its polls.
#[derive(Debug)]
pub struct LeaseSource {
    remaining: u64,
    gauge: Arc<Gauge>,
    polls: Rc<Cell<u64>>,
}

impl LeaseSource {
    pub fn new(total: u64) -> (LeaseSource, Arc<Gauge>, Rc<Cell<u64>>) {
        let gauge = Arc::new(Gauge::default());
        let polls = Rc::new(Cell::new(0));
        (
            LeaseSource {
                remaining: total,
                gauge: gauge.clone(),
                polls: polls.clone(),
            },
            gauge,
            polls,
        )
    }
}

impl BodySource for LeaseSource {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.polls.set(self.polls.get() + 1);
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let n = self.remaining.min(BLOCK.len() as u64) as usize;
        self.remaining -= n as u64;
        Poll::Ready(Some(Ok(Lease::bytes(n, &self.gauge))))
    }
}

/// Whether `inner` lies wholly inside `outer` (the same memory, not a copy).
pub fn within(inner: &[u8], outer: &[u8]) -> bool {
    let (i, o) = (inner.as_ptr() as usize, outer.as_ptr() as usize);
    i >= o && i + inner.len() <= o + outer.len()
}

/// Whether two slices are the very same memory.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.as_ptr() == b.as_ptr() && a.len() == b.len()
}

pub fn ip(s: &str) -> IpAddr {
    s.parse().expect("test address")
}

pub fn sock(s: &str) -> SocketAddr {
    s.parse().expect("test socket address")
}

/// A connection from `peer` to the application.
pub fn conn(peer: &str, scheme: Scheme) -> ConnectionInfo {
    ConnectionInfo::new(
        7,
        SocketAddr::new(ip(peer), 51_000),
        sock("192.0.2.200:8080"),
        scheme,
    )
}

pub fn name(s: &'static str) -> HeaderName {
    HeaderName::from_static(s)
}

pub fn value(s: &'static str) -> HeaderValue {
    HeaderValue::from_static(s)
}

/// A 400 for a step-1 refusal, as the web runtime would render it.
pub fn bad_request() -> Response {
    Response::full(
        ryo_http::api::Status::BAD_REQUEST,
        HeaderList::new(),
        Bytes::from_static(b"bad request"),
    )
    .expect("a 400 with a body is a valid response")
}

/// What a handler saw: how often `serve` and `refuse` were called, and the
/// causes of the refusals.
#[derive(Debug, Default)]
pub struct Calls {
    pub served: Cell<usize>,
    pub refused: RefCell<Vec<RefusalCause>>,
}

impl Calls {
    pub fn serve(&self) {
        self.served.set(self.served.get() + 1);
    }
    pub fn refuse(&self, refusal: &Refusal<'_>) {
        self.refused.borrow_mut().push(refusal.cause);
    }
}
