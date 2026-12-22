//! The pipe between a producer and a streamed response: order, the bound, the
//! rendezvous (§16.2(3)), and how each side learns that the other has gone
//! (§16.1(4), §16.3(4), §16.3(5)).

mod common;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::pin::{Pin, pin};
use std::rc::Rc;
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

thread_local! {
    static WRITER: RefCell<Option<PipeWriter>> = const { RefCell::new(None) };
    static CLOSED_WHEN_WOKEN: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Looks for the reader when it is woken, as an executor that runs a task
/// inside its wake-up does.
struct LooksForReader;

impl Wake for LooksForReader {
    fn wake(self: Arc<Self>) {
        CLOSED_WHEN_WOKEN.set(WRITER.with_borrow(|w| w.as_ref().map(PipeWriter::is_closed)));
    }
}

#[test]
fn a_producer_woken_by_the_reader_leaving_finds_it_gone() {
    let (mut writer, reader) = pipe(1);
    assert!(send(&mut writer, text("x")).is_ready());
    let waker = Waker::from(Arc::new(LooksForReader));
    let waiting = pin!(writer.send(text("y"))).poll(&mut Context::from_waker(&waker));
    assert!(waiting.is_pending());
    WRITER.set(Some(writer));
    drop(reader);
    assert_eq!(CLOSED_WHEN_WOKEN.get(), Some(true));
}

#[test]
fn a_side_that_moved_to_another_task_is_woken_there() {
    // The reader waits, first in one task and then in another.
    let (mut writer, mut reader) = pipe(1);
    let (old, old_waker) = Flag::new();
    let (new, new_waker) = Flag::new();
    for waker in [&old_waker, &new_waker] {
        let poll = reader.poll_chunk(&mut Context::from_waker(waker));
        assert!(poll.is_pending());
    }
    assert!(send(&mut writer, text("one")).is_ready());
    assert!(new.take() && !old.take(), "the reader's last task");

    // The producer does the same with one send, and with a second one.
    let mut sending = Box::pin(writer.send(text("two")));
    for waker in [&old_waker, &new_waker] {
        let poll = sending.as_mut().poll(&mut Context::from_waker(waker));
        assert!(poll.is_pending());
    }
    assert!(read(&mut reader).is_ready());
    assert!(new.take() && !old.take(), "the producer's last task");
    drop(sending);
}

/// How a producer of [`run_schedule`] ends.
#[derive(Clone, Copy, Debug)]
enum Ending {
    Finishes,
    Fails,
    Vanishes,
}

/// Runs a producer and a reader as two tasks that run only when they are
/// woken, in the order `turns` gives, against a queue that is the model.
///
/// Each item is its length and the number of times the producer waits for it
/// before it gives that send up. The reader leaves after `reads` chunks, and
/// goes on in a new task whenever its turn is a multiple of five.
fn run_schedule(
    bound: usize,
    items: Vec<(usize, Option<u8>)>,
    ending: Ending,
    reads: Option<usize>,
    turns: &[u8],
) {
    let (mut writer, reader) = pipe(bound);
    let inside = Rc::new(RefCell::new(VecDeque::new()));
    let sent = inside.clone();
    let mut producer: Option<Pin<Box<dyn Future<Output = ()>>>> = Some(Box::pin(async move {
        for (i, (len, patience)) in items.into_iter().enumerate() {
            let item = Bytes::from(vec![i as u8; len]);
            let mut waited = 0;
            let mut sending = pin!(writer.send(item.clone()));
            let outcome = poll_fn(|cx| match sending.as_mut().poll(cx) {
                Poll::Ready(result) => Poll::Ready(Some(result)),
                Poll::Pending if patience.is_some_and(|p| waited >= p) => Poll::Ready(None),
                Poll::Pending => {
                    waited += 1;
                    Poll::Pending
                }
            })
            .await;
            match outcome {
                Some(Ok(())) if len > 0 => sent.borrow_mut().push_back(item),
                Some(Ok(())) | None => {}
                Some(Err(ReaderGone(back))) => {
                    assert_eq!(back, item);
                    return;
                }
            }
        }
        match ending {
            Ending::Finishes => writer.finish(),
            Ending::Fails => writer.fail(StreamError::new("no")),
            Ending::Vanishes => drop(writer),
        }
    }));
    let mut reader = Some(reader);
    let (producer_woken, producer_waker) = Flag::new();
    let (mut reader_woken, mut reader_waker) = Flag::new();
    let (mut producer_runs, mut reader_runs) = (true, true);
    let (mut got, mut asked) = (0, false);
    let mut turns = turns.iter().cycle();
    loop {
        producer_runs |= producer_woken.take();
        reader_runs |= reader_woken.take();
        let (p, r) = (
            producer_runs && producer.is_some(),
            reader_runs && reader.is_some(),
        );
        let turn = *turns.next().expect("a schedule");
        if p && (!r || turn.is_multiple_of(2)) {
            producer_runs = false;
            let before = inside.borrow().len();
            let task = producer.as_mut().expect("the producer runs");
            if task
                .as_mut()
                .poll(&mut Context::from_waker(&producer_waker))
                .is_ready()
            {
                producer = None;
            }
            let inside = inside.borrow();
            if bound == 0 && inside.len() > before {
                assert!(asked && inside.len() == before + 1, "one item for one wait");
            }
            let held: usize = inside.iter().map(|c| c.len() + COST).sum();
            assert!(held <= bound || inside.len() <= 1, "{held} held");
        } else if r {
            reader_runs = false;
            if reads == Some(got) {
                reader = None;
                continue;
            }
            if turn.is_multiple_of(5) {
                (reader_woken, reader_waker) = Flag::new();
            }
            let source = reader.as_mut().expect("the reader runs");
            match source.poll_chunk(&mut Context::from_waker(&reader_waker)) {
                Poll::Pending => {
                    asked = true;
                    assert!(inside.borrow().is_empty());
                }
                Poll::Ready(Some(Ok(chunk))) => {
                    asked = false;
                    assert_eq!(Some(chunk), inside.borrow_mut().pop_front());
                    got += 1;
                    reader_runs = true;
                }
                Poll::Ready(end) => {
                    assert!(inside.borrow().is_empty(), "the end comes last");
                    assert_eq!(end.is_none(), matches!(ending, Ending::Finishes));
                    reader = None;
                }
            }
        } else {
            break;
        }
    }
    assert!(producer.is_none(), "the producer was never woken");
    assert!(reader.is_none(), "the reader was never woken");
}

fn a_bound() -> impl Strategy<Value = usize> {
    prop_oneof![
        Just(0),
        Just(1),
        Just(COST),
        Just(COST + 1),
        2usize..1000,
        Just(usize::MAX),
    ]
}

fn an_item() -> impl Strategy<Value = (usize, Option<u8>)> {
    let len = prop_oneof![Just(0usize), Just(1), 2usize..300];
    (len, proptest::option::weighted(0.25, 0u8..3))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    /// Two tasks that run only when they are woken come to an end in every
    /// order: no wake-up is lost, and no byte is lost, repeated or moved.
    #[test]
    fn no_wake_up_is_lost_in_any_order(
        bound in a_bound(),
        items in proptest::collection::vec(an_item(), 0..12),
        ending in prop_oneof![
            2 => Just(Ending::Finishes),
            1 => Just(Ending::Fails),
            1 => Just(Ending::Vanishes),
        ],
        reads in proptest::option::weighted(0.25, 0usize..8),
        turns in proptest::collection::vec(any::<u8>(), 1..64),
    ) {
        run_schedule(bound, items, ending, reads, &turns);
    }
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
        let mut inside = VecDeque::new();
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
