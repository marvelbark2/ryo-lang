//! The pipe between a producer and a streamed response: order, the bound, the
//! rendezvous (§16.2(3)), and how each side learns that the other has gone
//! (§16.1(4), §16.3(4), §16.3(5)).

mod common;

use std::cell::RefCell;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use bytes::Bytes;
use common::{Flag, block_on, poll_once};
use proptest::prelude::*;
use ryo_http::api::{BodyStream, ChunkStream, StreamError};
use ryo_http::body::{PipeReader, PipeWriter, ReaderGone, pipe};

const COST: usize = 64;

fn chunk(len: usize) -> Bytes {
    Bytes::from(vec![b'x'; len])
}

fn send(writer: &mut PipeWriter, chunk: Bytes) -> Poll<Result<(), ReaderGone>> {
    poll_once(pin!(writer.send(chunk)))
}

fn read(reader: &mut PipeReader) -> Poll<Option<Result<Bytes, StreamError>>> {
    reader.poll_chunk(&mut Context::from_waker(Waker::noop()))
}

fn text(s: &'static str) -> Bytes {
    Bytes::from_static(s.as_bytes())
}

#[test]
fn chunks_pass_in_order_and_uncopied() {
    let (mut writer, mut reader) = pipe(1000);
    let (a, b) = (chunk(10), chunk(20));
    let at = [a.as_ptr(), b.as_ptr()];
    assert_eq!(send(&mut writer, a), Poll::Ready(Ok(())));
    assert_eq!(send(&mut writer, b), Poll::Ready(Ok(())));
    writer.finish();
    for at in at {
        let Poll::Ready(Some(Ok(chunk))) = read(&mut reader) else {
            panic!("a chunk is ready")
        };
        assert_eq!(chunk.as_ptr(), at);
    }
    assert_eq!(read(&mut reader), Poll::Ready(None));
    assert_eq!(read(&mut reader), Poll::Ready(None));
}

#[test]
fn a_full_pipe_makes_the_producer_wait() {
    let (mut writer, mut reader) = pipe(2 * (100 + COST));
    assert!(send(&mut writer, chunk(100)).is_ready());
    assert!(send(&mut writer, chunk(100)).is_ready());
    let (flag, waker) = Flag::new();
    let mut sending = Box::pin(writer.send(text("third")));
    let mut cx = Context::from_waker(&waker);
    assert!(sending.as_mut().poll(&mut cx).is_pending());
    assert!(!flag.take());
    assert!(read(&mut reader).is_ready());
    assert!(flag.take(), "taking a chunk wakes the producer");
    assert_eq!(sending.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
}

#[test]
fn a_send_given_up_sends_nothing() {
    let (mut writer, mut reader) = pipe(1);
    assert!(send(&mut writer, text("first")).is_ready());
    assert!(send(&mut writer, text("lost")).is_pending());
    assert_eq!(read(&mut reader), Poll::Ready(Some(Ok(text("first")))));
    assert!(read(&mut reader).is_pending());
    assert!(send(&mut writer, text("next")).is_ready());
    assert_eq!(read(&mut reader), Poll::Ready(Some(Ok(text("next")))));
}

#[test]
fn a_chunk_larger_than_the_bound_passes_alone() {
    let (mut writer, mut reader) = pipe(100);
    assert!(send(&mut writer, chunk(10_000)).is_ready());
    assert!(send(&mut writer, chunk(1)).is_pending());
    assert!(read(&mut reader).is_ready());
    assert!(send(&mut writer, chunk(1)).is_ready());
    assert!(send(&mut writer, chunk(10_000)).is_pending());
}

#[test]
fn tiny_chunks_are_charged_for_more_than_their_bytes() {
    let (mut writer, _reader) = pipe(64 * 1024);
    let mut sent = 0;
    while send(&mut writer, text("x")).is_ready() {
        sent += 1;
    }
    assert_eq!(sent, 64 * 1024 / (1 + COST));
}

#[test]
fn an_empty_chunk_is_not_sent() {
    let (mut writer, mut reader) = pipe(0);
    assert!(send(&mut writer, Bytes::new()).is_ready());
    assert!(read(&mut reader).is_pending());
}

#[test]
fn without_a_bound_a_send_waits_for_the_reader_to_ask() {
    let (mut writer, mut reader) = pipe(0);
    let (producer, wake_producer) = Flag::new();
    let (consumer, wake_consumer) = Flag::new();
    let mut cx = Context::from_waker(&wake_producer);

    let mut first = Box::pin(writer.send(text("one")));
    assert!(first.as_mut().poll(&mut cx).is_pending(), "nobody asked");
    assert!(
        reader
            .poll_chunk(&mut Context::from_waker(&wake_consumer))
            .is_pending()
    );
    assert!(producer.take(), "asking wakes the producer");
    assert_eq!(first.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
    drop(first);
    assert!(consumer.take(), "the item wakes the reader");

    let mut second = Box::pin(writer.send(text("two")));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert_eq!(read(&mut reader), Poll::Ready(Some(Ok(text("one")))));
    assert!(
        second.as_mut().poll(&mut cx).is_pending(),
        "one item was asked for, and one was given"
    );
    assert!(read(&mut reader).is_pending());
    assert_eq!(second.as_mut().poll(&mut cx), Poll::Ready(Ok(())));
}

#[test]
fn the_reader_is_woken_by_a_chunk_and_by_each_end() {
    type Act = fn(PipeWriter);
    let acts: [Act; 4] = [
        |mut w| {
            assert!(send(&mut w, text("x")).is_ready());
            std::mem::forget(w);
        },
        |w| w.finish(),
        |w| w.fail(StreamError::new("no")),
        |w| drop(w),
    ];
    for (i, act) in acts.into_iter().enumerate() {
        let (writer, mut reader) = pipe(10);
        let (flag, waker) = Flag::new();
        assert!(
            reader
                .poll_chunk(&mut Context::from_waker(&waker))
                .is_pending()
        );
        act(writer);
        assert!(flag.take(), "act {i}");
        assert!(read(&mut reader).is_ready());
    }
}

#[test]
fn a_failure_comes_after_what_was_sent() {
    let (mut writer, reader) = pipe(1000);
    let mut body = BodyStream::new(reader);
    assert!(send(&mut writer, text("item")).is_ready());
    writer.fail(StreamError::new("the statement failed"));
    assert_eq!(block_on(body.chunk()), Some(Ok(text("item"))));
    let error = block_on(body.chunk()).unwrap().unwrap_err();
    assert_eq!(error.reason(), "the statement failed");
    assert_eq!(block_on(body.chunk()), None);
}

#[test]
fn a_producer_that_vanishes_is_a_failure_and_not_an_end() {
    let (mut writer, mut reader) = pipe(1000);
    assert!(send(&mut writer, text("half")).is_ready());
    drop(writer);
    assert_eq!(read(&mut reader), Poll::Ready(Some(Ok(text("half")))));
    assert!(matches!(read(&mut reader), Poll::Ready(Some(Err(_)))));
}

struct Owned(Arc<AtomicUsize>);

impl AsRef<[u8]> for Owned {
    fn as_ref(&self) -> &[u8] {
        b"item"
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[test]
fn a_reader_that_goes_releases_the_chunks_and_stops_the_producer() {
    let alive = Arc::new(AtomicUsize::new(2));
    let (mut writer, reader) = pipe(150);
    let events = writer.events();
    for _ in 0..2 {
        let item = Bytes::from_owner(Owned(alive.clone()));
        assert!(send(&mut writer, item).is_ready());
    }
    let (flag, waker) = Flag::new();
    let mut cx = Context::from_waker(&waker);
    let (watch, watching) = Flag::new();
    assert!(
        events
            .poll_closed(&mut Context::from_waker(&watching))
            .is_pending()
    );
    let mut sending = Box::pin(writer.send(text("late")));
    assert!(sending.as_mut().poll(&mut cx).is_pending());

    drop(reader);
    assert_eq!(alive.load(Ordering::SeqCst), 0, "the chunks are released");
    assert!(flag.take(), "the send in progress is woken");
    assert!(watch.take(), "and so is whoever watches the events");
    assert_eq!(
        sending.as_mut().poll(&mut cx),
        Poll::Ready(Err(ReaderGone(text("late"))))
    );
    drop(sending);
    assert!(writer.is_closed());
    assert!(events.is_closed());
    assert!(matches!(
        send(&mut writer, text("later")),
        Poll::Ready(Err(ReaderGone(_)))
    ));
}

thread_local! {
    static READER: RefCell<Option<PipeReader>> = const { RefCell::new(None) };
}

/// Drops the reader when it is woken, as a task that ends does.
struct DropsReader;

impl Wake for DropsReader {
    fn wake(self: Arc<Self>) {
        drop(READER.take());
    }
}

#[test]
fn waking_the_reader_may_drop_it() {
    let (mut writer, mut reader) = pipe(10);
    let waker = Waker::from(Arc::new(DropsReader));
    assert!(
        reader
            .poll_chunk(&mut Context::from_waker(&waker))
            .is_pending()
    );
    READER.set(Some(reader));
    assert!(send(&mut writer, text("x")).is_ready());
    assert!(READER.with_borrow(Option::is_none));
    assert!(writer.is_closed());
}

proptest! {
    /// Whatever the order of sends and reads, nothing is lost or reordered,
    /// and the pipe never holds more than its bound or one chunk.
    #[test]
    fn a_pipe_holds_no_more_than_its_bound(
        bound in 0usize..2000,
        steps in proptest::collection::vec((any::<bool>(), 1usize..900), 0..200),
    ) {
        let (mut writer, mut reader) = pipe(bound);
        let mut inside = std::collections::VecDeque::new();
        let mut next = 0u8;
        for (sends, len) in steps {
            if sends {
                let item = Bytes::from(vec![next; len]);
                if send(&mut writer, item.clone()).is_ready() {
                    inside.push_back(item);
                    next = next.wrapping_add(1);
                }
                let held: usize = inside.iter().map(|c| c.len() + COST).sum();
                prop_assert!(held <= bound || inside.len() == 1, "{} held", held);
            } else {
                match read(&mut reader) {
                    Poll::Ready(Some(Ok(got))) => prop_assert_eq!(Some(got), inside.pop_front()),
                    Poll::Pending => prop_assert!(inside.is_empty()),
                    other => prop_assert!(false, "{:?}", other),
                }
            }
        }
        writer.finish();
        while let Some(expected) = inside.pop_front() {
            prop_assert_eq!(read(&mut reader), Poll::Ready(Some(Ok(expected))));
        }
        prop_assert_eq!(read(&mut reader), Poll::Ready(None));
    }
}
