//! A request body under its route's limit: admitting it (§12.5(3), §12.8),
//! keeping it whole for a decoder and for the runs of a retry (§19.3(3)), and
//! reading it as it arrives (§12.4(8), §16.1).

mod common;

use std::cell::Cell;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use common::{BLOCK, Flag, ListSource, Repeat, block_on, ok, poll_once};
use proptest::prelude::*;
use ryo_http::api::{Body, BodyError, BodySource, ChunkStream};
use ryo_http::body::{Incoming, Kept};

fn collect(body: Body, max: u64) -> Result<Kept, BodyError> {
    let incoming = Incoming::admit(body, max)?;
    block_on(incoming.collect())
}

/// A source that is dropped with a trace, and yields `chunks` of `size` bytes
/// or waits forever when they are used up.
struct Traced {
    chunks: usize,
    size: usize,
    polls: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
}

impl Traced {
    fn new(chunks: usize, size: usize) -> (Traced, Rc<Cell<usize>>, Rc<Cell<bool>>) {
        let (polls, dropped) = (Rc::default(), Rc::default());
        let source = Traced {
            chunks,
            size,
            polls: Rc::clone(&polls),
            dropped: Rc::clone(&dropped),
        };
        (source, polls, dropped)
    }
}

impl BodySource for Traced {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.polls.set(self.polls.get() + 1);
        if self.chunks == 0 {
            return Poll::Pending;
        }
        self.chunks -= 1;
        Poll::Ready(Some(Ok(Bytes::from_static(&BLOCK[..self.size]))))
    }
}

impl Drop for Traced {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

// Admitting

#[test]
fn a_declared_length_over_the_limit_is_refused_unread() {
    let (source, polls, dropped) = Traced::new(1, 10);
    let e = Incoming::admit(Body::from_source(Some(101), source), 100).unwrap_err();
    assert_eq!(e, BodyError::TooLarge { limit: 100 });
    assert_eq!(polls.get(), 0, "nothing was read");
    assert!(dropped.get(), "the driver is told at once");
}

#[test]
fn a_body_of_exactly_the_limit_is_accepted() {
    for declared in [Some(100), None] {
        let source = ListSource::new(vec![
            Ok(Bytes::from_static(&BLOCK[..60])),
            Ok(Bytes::from_static(&BLOCK[..40])),
        ]);
        let kept = collect(Body::from_source(declared, source), 100).unwrap();
        assert_eq!(kept.len(), 100, "declared {declared:?}");
    }
    assert_eq!(
        collect(Body::full(Bytes::from_static(b"abc")), 3)
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_body_one_byte_over_without_a_length_stops_at_the_limit() {
    // The source would go on forever.
    let (source, polls, dropped) = Traced::new(usize::MAX, 10);
    let e = collect(Body::from_source(None, source), 99).unwrap_err();
    assert_eq!(e, BodyError::TooLarge { limit: 99 });
    assert_eq!(
        polls.get(),
        10,
        "read up to the chunk that crossed the limit"
    );
    assert!(dropped.get());
}

#[test]
fn a_limit_of_zero_admits_only_no_body() {
    assert!(collect(Body::empty(), 0).unwrap().is_empty());
    assert_eq!(
        collect(Body::full(Bytes::from_static(b"x")), 0).unwrap_err(),
        BodyError::TooLarge { limit: 0 }
    );
}

#[test]
fn a_body_that_arrived_with_the_head_is_held_to_the_limit_too() {
    let e = Incoming::admit(Body::full(Bytes::from_static(b"four")), 3).unwrap_err();
    assert_eq!(e, BodyError::TooLarge { limit: 3 });
}

#[test]
fn an_admitted_body_dropped_unread_releases_its_source() {
    let (source, polls, dropped) = Traced::new(1, 10);
    let incoming = Incoming::admit(Body::from_source(Some(10), source), 100).unwrap();
    assert_eq!(incoming.declared_length(), Some(10));
    drop(incoming);
    assert_eq!(polls.get(), 0);
    assert!(dropped.get());
}

#[test]
fn a_body_handed_on_keeps_its_limit() {
    let (source, ..) = Traced::new(usize::MAX, 10);
    let mut body = Incoming::admit(Body::from_source(None, source), 15)
        .unwrap()
        .into_body();
    assert_eq!(body.current_limit(), Some(15));
    assert_eq!(block_on(body.chunk()).unwrap().unwrap().len(), 10);
    assert_eq!(
        block_on(body.chunk()),
        Some(Err(BodyError::TooLarge { limit: 15 }))
    );
}

// Keeping the whole body

#[test]
fn one_chunk_is_kept_without_a_copy() {
    let source = ListSource::new(vec![Ok(Bytes::from_static(&BLOCK))]);
    let kept = collect(Body::from_source(Some(65_536), source), 1 << 20).unwrap();
    assert_eq!(kept.bytes().as_ptr(), BLOCK.as_ptr());
    let kept = collect(Body::full(Bytes::from_static(&BLOCK)), 1 << 20).unwrap();
    assert_eq!(kept.bytes().as_ptr(), BLOCK.as_ptr());
}

#[test]
fn chunks_become_one_buffer_in_order() {
    let source = ListSource::new(vec![ok("one "), ok(""), ok("two "), ok("three")]);
    let kept = collect(Body::from_source(None, source), 1 << 20).unwrap();
    assert_eq!(&kept.bytes()[..], b"one two three");
    assert_eq!(kept.clone().into_bytes(), kept.bytes());
}

#[test]
fn no_body_is_kept_as_an_empty_one() {
    let kept = collect(Body::empty(), 10).unwrap();
    assert!(kept.is_empty());
    assert_eq!(kept, Kept::default());
    assert_eq!(block_on(kept.to_body().chunk()), None);
}

/// The buffer of a chunk, counted while it is alive.
struct Owned(Arc<AtomicUsize>, Vec<u8>);

impl Owned {
    fn chunk(alive: &Arc<AtomicUsize>, bytes: Vec<u8>) -> Bytes {
        alive.fetch_add(1, Ordering::SeqCst);
        Bytes::from_owner(Owned(alive.clone(), bytes))
    }
}

impl AsRef<[u8]> for Owned {
    fn as_ref(&self) -> &[u8] {
        &self.1
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Yields `left` chunks of one byte, each in a buffer of its own, and records
/// the most of those buffers that were alive at once.
struct Trickle {
    left: usize,
    alive: Arc<AtomicUsize>,
    most: Rc<Cell<usize>>,
}

impl BodySource for Trickle {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        let alive = self.alive.load(Ordering::SeqCst);
        self.most.set(self.most.get().max(alive));
        if self.left == 0 {
            return Poll::Ready(None);
        }
        self.left -= 1;
        Poll::Ready(Some(Ok(Owned::chunk(&self.alive, vec![b'x']))))
    }
}

#[test]
fn many_small_chunks_do_not_keep_their_buffers() {
    let alive = Arc::new(AtomicUsize::new(0));
    let most = Rc::new(Cell::new(0));
    let source = Trickle {
        left: 10_000,
        alive: alive.clone(),
        most: most.clone(),
    };
    let kept = collect(Body::from_source(None, source), 1 << 20).unwrap();
    assert_eq!(kept.len(), 10_000);
    assert!(most.get() <= 1, "{} chunk buffers held at once", most.get());
    assert_eq!(alive.load(Ordering::SeqCst), 0);
}

#[test]
fn every_run_of_a_retry_reads_the_same_bytes() {
    let source = ListSource::new(vec![ok("{\"title\":"), ok("\"Ryo\"}")]);
    let kept = collect(Body::from_source(None, source), 1 << 20).unwrap();
    let first = kept.bytes().as_ptr();
    for run in 1..=5 {
        // A decoder that takes the bytes.
        assert_eq!(&kept.bytes()[..], b"{\"title\":\"Ryo\"}", "run {run}");
        // A parser that takes a body.
        let mut body = kept.to_body();
        assert_eq!(body.declared_length(), Some(15));
        let chunk = block_on(body.chunk()).unwrap().unwrap();
        assert_eq!(chunk.as_ptr(), first, "run {run} shares the buffer");
        assert_eq!(block_on(body.chunk()), None);
    }
}

#[test]
fn a_failure_part_way_is_reported_and_keeps_nothing() {
    for (failure, declared) in [
        (BodyError::Incomplete, None),
        (BodyError::Timeout, None),
        (BodyError::Malformed, None),
        (BodyError::Timeout, Some(100)),
    ] {
        let alive = Arc::new(AtomicUsize::new(0));
        let source = ListSource::new(vec![
            Ok(Owned::chunk(&alive, vec![1; 10])),
            Err(failure),
            ok("never read"),
        ]);
        let incoming = Incoming::admit(Body::from_source(declared, source), 1000).unwrap();
        let mut collecting = pin!(incoming.collect());
        assert_eq!(poll_once(collecting.as_mut()), Poll::Ready(Err(failure)));
        assert_eq!(alive.load(Ordering::SeqCst), 0, "released with the failure");
        assert_eq!(poll_once(collecting), Poll::Ready(Err(failure)), "sticky");
    }
}

#[test]
fn a_body_shorter_or_longer_than_declared_is_an_error() {
    let short = Body::from_source(Some(10), ListSource::new(vec![ok("12345")]));
    assert_eq!(collect(short, 100), Err(BodyError::Incomplete));
    let long = Body::from_source(Some(4), ListSource::new(vec![ok("1234"), ok("5")]));
    assert_eq!(collect(long, 100), Err(BodyError::Malformed));
}

#[test]
fn collecting_can_be_given_up() {
    let (source, polls, dropped) = Traced::new(1, 10);
    let incoming = Incoming::admit(Body::from_source(None, source), 100).unwrap();
    let mut collecting = Box::pin(incoming.collect());
    assert!(poll_once(collecting.as_mut()).is_pending());
    assert_eq!((polls.get(), collecting.received()), (2, 10));
    assert!(!dropped.get());
    drop(collecting);
    assert!(dropped.get(), "the driver is told to stop reading");
}

#[test]
fn a_source_that_never_pauses_does_not_keep_the_thread() {
    // 1 GiB, always ready: each poll must come back long before the end.
    let source = Repeat::new(1 << 30);
    let polls = source.polls.clone();
    let incoming = Incoming::admit(Body::from_source(None, source), u64::MAX).unwrap();
    let mut collecting = pin!(incoming.collect());
    let (flag, waker) = Flag::new();
    let mut last = 0;
    for _ in 0..8 {
        let poll = collecting.as_mut().poll(&mut Context::from_waker(&waker));
        assert!(poll.is_pending());
        assert!(flag.take(), "it arranged to be polled again");
        let read = polls.get() - last;
        assert!(
            (1..=4).contains(&read),
            "{read} chunks of 64 KiB in one poll"
        );
        last = polls.get();
    }
}

#[test]
fn a_source_of_tiny_chunks_does_not_keep_the_thread_either() {
    // 256 Ki chunks of a byte are as many bytes as four chunks of 64 KiB, and
    // a hundred times the work.
    let (source, polls, _) = Traced::new(1 << 18, 1);
    let incoming = Incoming::admit(Body::from_source(None, source), u64::MAX).unwrap();
    let mut collecting = pin!(incoming.collect());
    let (flag, waker) = Flag::new();
    let (mut last, mut turns) = (0, 0);
    loop {
        let poll = collecting.as_mut().poll(&mut Context::from_waker(&waker));
        assert!(poll.is_pending(), "the source never ends");
        let read = polls.get() - last;
        assert!(read <= 1100, "{read} chunks of one byte in one poll");
        last = polls.get();
        if !flag.take() {
            break;
        }
        turns += 1;
    }
    assert_eq!(collecting.received(), 1 << 18);
    assert!(turns >= 230, "{turns} turns");
}

/// Yields a chunk of 200 KiB at every other poll, and waits at the others.
struct Pauses(bool);

impl BodySource for Pauses {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.0 = !self.0;
        if self.0 {
            Poll::Ready(Some(Ok(Bytes::from(vec![b'x'; 200 * 1024]))))
        } else {
            Poll::Pending
        }
    }
}

#[test]
fn a_source_that_pauses_uses_up_the_turn_all_the_same() {
    // A producer on the same thread, woken by each wait, has more at once.
    let incoming = Incoming::admit(Body::from_source(None, Pauses(false)), u64::MAX).unwrap();
    let mut collecting = pin!(incoming.collect());
    let (flag, waker) = Flag::new();
    let mut turns = 0;
    for _ in 0..12 {
        let poll = collecting.as_mut().poll(&mut Context::from_waker(&waker));
        assert!(poll.is_pending());
        turns += usize::from(flag.take());
    }
    assert!(turns >= 3, "{turns} turns");
}

#[test]
fn a_turn_ends_only_when_the_runtime_went_round() {
    // The HTTP/2 driver polls a stream again whenever its connection moves.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (source, polls, _) = Traced::new(1 << 10, 16 * 1024);
        let incoming = Incoming::admit(Body::from_source(None, source), u64::MAX).unwrap();
        let mut collecting = pin!(incoming.collect());
        let (_, waker) = Flag::new();
        let mut last = 0;
        for _ in 0..4 {
            for _ in 0..20 {
                let poll = collecting.as_mut().poll(&mut Context::from_waker(&waker));
                assert!(poll.is_pending());
            }
            let read = polls.get() - last;
            assert!((1..=16).contains(&read), "{read} chunks of 16 KiB");
            last = polls.get();
            tokio::task::yield_now().await;
        }
    });
}

#[test]
fn debug_output_does_not_show_the_body() {
    let kept = collect(Body::full(Bytes::from_static(b"password=hunter2")), 100).unwrap();
    assert_eq!(format!("{kept:?}"), "Kept { len: 16 }");
}

// Reading as it arrives

#[test]
fn a_stream_hands_on_the_drivers_own_chunks_when_asked() {
    let source = Repeat::new(3 * 65_536);
    let polls = source.polls.clone();
    let mut stream = Incoming::admit(Body::from_source(Some(3 * 65_536), source), 1 << 20)
        .unwrap()
        .stream();
    assert_eq!(polls.get(), 0, "nothing is read before it is asked for");
    for n in 1..=3 {
        let chunk = block_on(stream.chunk()).unwrap().unwrap();
        assert_eq!(chunk.as_ptr(), BLOCK.as_ptr(), "not a copy");
        assert_eq!((polls.get(), stream.received()), (n, n * 65_536));
    }
    assert_eq!(block_on(stream.chunk()), None);
    assert_eq!(stream.declared_length(), Some(3 * 65_536));
}

#[test]
fn a_stream_that_outgrows_the_limit_yields_what_came_before() {
    let (source, polls, dropped) = Traced::new(usize::MAX, 10);
    let mut stream = Incoming::admit(Body::from_source(None, source), 25)
        .unwrap()
        .stream();
    assert_eq!(block_on(stream.chunk()).unwrap().unwrap().len(), 10);
    assert_eq!(block_on(stream.chunk()).unwrap().unwrap().len(), 10);
    let over = Some(Err(BodyError::TooLarge { limit: 25 }));
    assert_eq!(block_on(stream.chunk()), over);
    assert!(dropped.get());
    assert_eq!(block_on(stream.chunk()), over, "and says so again");
    assert_eq!(polls.get(), 3);
}

#[test]
fn a_reader_that_stops_early_closes_the_stream() {
    let (source, _, dropped) = Traced::new(5, 10);
    let mut stream = Incoming::admit(Body::from_source(None, source), 100)
        .unwrap()
        .stream();
    block_on(stream.chunk()).unwrap().unwrap();
    drop(stream);
    assert!(dropped.get());
}

#[test]
fn a_stream_can_be_a_response() {
    let source = ListSource::new(vec![ok("a"), ok("b"), Err(BodyError::Timeout)]);
    let mut stream: Box<dyn ChunkStream> = Box::new(
        Incoming::admit(Body::from_source(None, source), 100)
            .unwrap()
            .stream(),
    );
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(
        stream.poll_chunk(&mut cx),
        Poll::Ready(Some(Ok(Bytes::from_static(b"a"))))
    );
    assert_eq!(
        stream.poll_chunk(&mut cx),
        Poll::Ready(Some(Ok(Bytes::from_static(b"b"))))
    );
    let Poll::Ready(Some(Err(e))) = stream.poll_chunk(&mut cx) else {
        panic!("the failure passes")
    };
    assert_eq!(e.reason(), BodyError::Timeout.to_string());
}

proptest! {
    /// However a body is cut up, it is kept as it was sent when it fits, and
    /// refused when it does not.
    #[test]
    fn a_body_is_whole_or_refused(
        chunks in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..300), 0..40),
        max in 0u64..6000,
        declare in any::<bool>(),
    ) {
        let whole = chunks.concat();
        let len = whole.len() as u64;
        let source = ListSource::new(chunks.into_iter().map(|c| Ok(Bytes::from(c))).collect());
        let got = collect(Body::from_source(declare.then_some(len), source), max);
        if len <= max {
            prop_assert_eq!(got.unwrap().into_bytes(), whole);
        } else {
            prop_assert_eq!(got.unwrap_err(), BodyError::TooLarge { limit: max });
        }
    }
}
