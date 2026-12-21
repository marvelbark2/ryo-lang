//! Helpers shared by the tests: a deterministic executor for futures that
//! live entirely in memory, and small sources and streams.

#![allow(dead_code)]

use std::cell::Cell;
use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use bytes::Bytes;
use ryo_http::api::{BodyError, BodySource, ChunkStream, StreamError};

/// A waker that records that it was woken, and how often.
#[derive(Default)]
pub struct Flag {
    woken: AtomicBool,
    count: AtomicUsize,
}

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.count.fetch_add(1, Ordering::SeqCst);
    }
}

impl Flag {
    pub fn new() -> (Arc<Flag>, Waker) {
        let flag = Arc::new(Flag::default());
        let waker = Waker::from(flag.clone());
        (flag, waker)
    }
    pub fn take(&self) -> bool {
        self.woken.swap(false, Ordering::SeqCst)
    }
    pub fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

/// Polls a future to completion. Everything under test lives in memory, so a
/// future that is pending without having arranged a wake-up can never
/// finish: that is reported as a deadlock instead of hanging.
pub fn block_on<F: Future>(fut: F) -> F::Output {
    let (flag, waker) = Flag::new();
    let mut cx = Context::from_waker(&waker);
    let mut fut = pin!(fut);
    loop {
        flag.take();
        if let Poll::Ready(v) = fut.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(
            flag.take(),
            "future is pending with nothing to wake it (deadlock)"
        );
    }
}

/// Polls once with a waker that does nothing.
pub fn poll_once<F: Future + ?Sized>(fut: Pin<&mut F>) -> Poll<F::Output> {
    fut.poll(&mut Context::from_waker(Waker::noop()))
}

/// A body source over a list of results, counting its polls.
pub struct ListSource {
    items: std::vec::IntoIter<Result<Bytes, BodyError>>,
    pub polls: Rc<Cell<usize>>,
}

impl ListSource {
    pub fn new(items: Vec<Result<Bytes, BodyError>>) -> ListSource {
        ListSource {
            items: items.into_iter(),
            polls: Rc::default(),
        }
    }
}

impl BodySource for ListSource {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.polls.set(self.polls.get() + 1);
        Poll::Ready(self.items.next())
    }
}

/// 64 KiB of zeros with a fixed address, so a test can tell whether a chunk
/// is this very memory or a copy of it.
pub static BLOCK: [u8; 65_536] = [0; 65_536];

/// A body source that yields `total` bytes as slices of [`BLOCK`], without
/// allocating: the stand-in for a driver handing out its read buffer.
pub struct Repeat {
    remaining: u64,
    pub polls: Rc<Cell<u64>>,
}

impl Repeat {
    pub fn new(total: u64) -> Repeat {
        Repeat {
            remaining: total,
            polls: Rc::default(),
        }
    }
}

impl BodySource for Repeat {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.polls.set(self.polls.get() + 1);
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let n = self.remaining.min(BLOCK.len() as u64) as usize;
        self.remaining -= n as u64;
        Poll::Ready(Some(Ok(Bytes::from_static(&BLOCK[..n]))))
    }
}

/// A response stream over a list of results.
pub struct ListStream {
    items: std::vec::IntoIter<Result<Bytes, StreamError>>,
}

impl ListStream {
    pub fn new(items: Vec<Result<Bytes, StreamError>>) -> ListStream {
        ListStream {
            items: items.into_iter(),
        }
    }
}

impl ChunkStream for ListStream {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        Poll::Ready(self.items.next())
    }
}

pub fn ok(s: &'static str) -> Result<Bytes, BodyError> {
    Ok(Bytes::from_static(s.as_bytes()))
}
