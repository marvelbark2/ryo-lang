//! Coded bodies: every coding and every form of body comes back as it was,
//! a stream passes each chunk on as it is produced (§16.3), a failure stays
//! visible (§16.3(4)), and the work of one poll is bounded.

#[path = "compress_codings.rs"]
mod codings;
mod common;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use codings::{Decoder, decode, field, json, page, response};
use common::{Flag, ListStream, block_on, poll_once};
use proptest::prelude::*;
use ryo_http::api::{
    BodyStream, ChunkStream, Method, Response, ResponseBody, StreamError, Vectored,
};
use ryo_http::body::pipe;
use ryo_http::compress::{AcceptEncoding, Coding, compress};

const SLICE: usize = 32 * 1024;
const WHOLE: usize = 64 * 1024;

fn only(coding: Coding) -> AcceptEncoding {
    AcceptEncoding::from_fields([coding.token().as_bytes()])
}

fn coded(body: ResponseBody, coding: Coding) -> ResponseBody {
    let r = response(200, &[("content-type", "application/x-ndjson")], body);
    let r = compress(r, Method::Get, only(coding));
    assert_eq!(
        field(&r, "content-encoding").as_deref(),
        Some(coding.token())
    );
    r.into_parts().1
}

fn coded_stream(source: impl ChunkStream + 'static, coding: Coding) -> BodyStream {
    match coded(ResponseBody::Stream(BodyStream::new(source)), coding) {
        ResponseBody::Stream(s) => s,
        other => panic!("a stream stays a stream: {other:?}"),
    }
}

/// Reads a response body to its end.
fn read(body: ResponseBody) -> Result<Vec<u8>, StreamError> {
    match body {
        ResponseBody::Full(b) => Ok(b.to_vec()),
        ResponseBody::Stream(mut s) => block_on(async {
            let mut all = Vec::new();
            while let Some(chunk) = s.chunk().await {
                all.extend_from_slice(&chunk?);
            }
            Ok(all)
        }),
        other => panic!("not a coded body: {other:?}"),
    }
}

/// Cuts `bytes` at the given places.
fn cut(bytes: &[u8], mut sizes: impl Iterator<Item = usize>) -> Vectored {
    let mut rest = Bytes::copy_from_slice(bytes);
    let mut slices = Vectored::new();
    while !rest.is_empty() {
        let n = sizes.next().unwrap_or(usize::MAX).clamp(1, rest.len());
        slices.push(rest.split_to(n));
    }
    slices
}

#[test]
fn bytes_and_slices_come_back_as_they_were() {
    for coding in Coding::ALL {
        for len in [
            1024,
            5000,
            SLICE,
            WHOLE - 1,
            WHOLE,
            WHOLE + 1,
            200_000,
            1 << 20,
        ] {
            let original = json(len);
            let whole = coded(ResponseBody::Full(Bytes::from(original.clone())), coding);
            let slices = cut(&original, [1, 700, 40_000, 3].into_iter().cycle());
            let slices = coded(ResponseBody::Vectored(slices), coding);
            for body in [whole, slices] {
                // A short body has a length, so the driver sends one.
                assert_eq!(body.len().is_some(), len <= WHOLE, "{coding} {len}");
                let bytes = read(body).unwrap();
                assert!(bytes.len() < len / 2, "{coding} {len}: {}", bytes.len());
                assert!(decode(coding, &bytes).as_deref() == Some(&original[..]));
            }
        }
    }
}

#[test]
fn coding_is_deterministic() {
    for coding in Coding::ALL {
        for len in [4096, 200_000] {
            let once = || read(coded(ResponseBody::Full(Bytes::from(json(len))), coding)).unwrap();
            let first = once();
            // A state that is used again has kept nothing.
            read(coded(ResponseBody::Full(Bytes::from(json(9000))), coding)).unwrap();
            assert!(first == once(), "{coding} {len}");
        }
    }
}

/// Hands out its items, counting how often it was asked; pending when they
/// are used up, unless it has an end.
struct Items {
    items: VecDeque<Result<Bytes, StreamError>>,
    ends: bool,
    seen: Rc<Seen>,
}

#[derive(Default)]
struct Seen {
    polls: Cell<usize>,
    dropped: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Items {
    fn new(
        items: impl IntoIterator<Item = Result<Bytes, StreamError>>,
        ends: bool,
    ) -> (Items, Rc<Seen>) {
        let seen = Rc::new(Seen::default());
        let items = Items {
            items: items.into_iter().collect(),
            ends,
            seen: seen.clone(),
        };
        (items, seen)
    }
}

impl ChunkStream for Items {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        self.seen.polls.set(self.seen.polls.get() + 1);
        match self.items.pop_front() {
            Some(item) => Poll::Ready(Some(item)),
            None if self.ends => Poll::Ready(None),
            None => {
                self.seen.waker.replace(Some(cx.waker().clone()));
                Poll::Pending
            }
        }
    }
}

impl Drop for Items {
    fn drop(&mut self) {
        self.seen.dropped.set(true);
    }
}

fn line(n: usize) -> Bytes {
    Bytes::from(format!("{{\"n\":{n},\"text\":\"line {n}\"}}\n"))
}

#[test]
fn each_item_can_be_read_before_the_next_is_asked_for() {
    for coding in Coding::ALL {
        let (items, seen) = Items::new((0..100).map(|n| Ok(line(n))), true);
        let mut stream = coded_stream(items, coding);
        let mut decoder = Decoder::new(Some(coding));
        let mut expected = Vec::new();
        for n in 0..100 {
            let chunk = block_on(stream.chunk()).unwrap().unwrap();
            assert_eq!(seen.polls.get(), n + 1, "{coding}: asked for one item");
            decoder.feed(&chunk);
            expected.extend_from_slice(&line(n));
            assert!(decoder.decoded() == expected, "{coding}: item {n}");
        }
    }
}

#[test]
fn a_stream_that_waits_passes_the_wait_on() {
    for coding in Coding::ALL {
        let (mut writer, reader) = pipe(0);
        let mut stream = coded_stream(reader, coding);
        let (flag, waker) = Flag::new();
        let mut cx = Context::from_waker(&waker);
        assert!(stream.poll_chunk(&mut cx).is_pending());
        assert!(!flag.take(), "nothing to do until the producer sends");
        assert!(poll_once(pin!(writer.send(line(1)))).is_ready());
        assert!(flag.take());
        assert!(matches!(
            stream.poll_chunk(&mut cx),
            Poll::Ready(Some(Ok(_)))
        ));
    }
}

#[test]
fn a_streams_end_is_the_codings_end() {
    for coding in Coding::ALL {
        let (items, seen) = Items::new((0..10).map(|n| Ok(line(n))), true);
        let mut stream = coded_stream(items, coding);
        let bytes = block_on(async {
            let mut all = Vec::new();
            while let Some(chunk) = stream.chunk().await {
                all.extend_from_slice(&chunk.unwrap());
            }
            all
        });
        let expected: Vec<u8> = (0..10).flat_map(line).collect();
        assert!(decode(coding, &bytes) == Some(expected));
        assert!(seen.dropped.get());
        assert_eq!(block_on(stream.chunk()), None);
    }
}

#[test]
fn a_stream_without_items_is_an_empty_coded_body() {
    for coding in Coding::ALL {
        let bytes = read(coded(
            ResponseBody::Stream(BodyStream::new(ListStream::new(vec![]))),
            coding,
        ))
        .unwrap();
        assert_eq!(decode(coding, &bytes), Some(Vec::new()), "{coding}");
    }
}

#[test]
fn a_failure_comes_after_what_was_produced_and_leaves_the_body_incomplete() {
    for coding in Coding::ALL {
        let (items, seen) = Items::new(
            [
                Ok(line(1)),
                Ok(line(2)),
                Err(StreamError::new("lost the database")),
            ],
            false,
        );
        let mut stream = coded_stream(items, coding);
        let mut bytes = Vec::new();
        for _ in 0..2 {
            bytes.extend_from_slice(&block_on(stream.chunk()).unwrap().unwrap());
        }
        let error = block_on(stream.chunk()).unwrap().unwrap_err();
        assert_eq!(error.reason(), "lost the database");
        assert!(seen.dropped.get(), "the source goes with the failure");
        assert_eq!(block_on(stream.chunk()), None);

        let mut decoder = Decoder::new(Some(coding));
        decoder.feed(&bytes);
        assert_eq!(decoder.decoded(), [line(1), line(2)].concat());
        assert_eq!(decode(coding, &bytes), None, "{coding}: no end mark");
    }
}

#[test]
fn a_stream_that_breaks_its_stated_length_fails() {
    let source = ListStream::new(vec![Ok(Bytes::from(json(1500)))]);
    let body = ResponseBody::Stream(BodyStream::with_length(source, 2000));
    let body = coded(body, Coding::Gzip);
    assert_eq!(body.len(), None, "the coded length is not known");
    assert!(read(body).is_err());
}

#[test]
fn dropping_the_response_drops_the_source() {
    for coding in Coding::ALL {
        for polls in [0, 1, 3] {
            let (items, seen) = Items::new((0..100).map(|n| Ok(line(n))), true);
            let mut stream = coded_stream(items, coding);
            for _ in 0..polls {
                block_on(stream.chunk()).unwrap().unwrap();
            }
            assert!(!seen.dropped.get());
            drop(stream);
            assert!(seen.dropped.get(), "{coding} after {polls} chunks");
            assert_eq!(seen.polls.get(), polls);
        }
    }
}

#[test]
fn head_drops_the_source_inside_the_call_and_never_asks_it() {
    let (items, seen) = Items::new((0..100).map(|n| Ok(line(n))), true);
    let r = response(
        200,
        &[("content-type", "application/x-ndjson")],
        ResponseBody::Stream(BodyStream::new(items)),
    );
    let r = compress(r, Method::Head, only(Coding::Zstd));
    assert!(seen.dropped.get());
    assert_eq!(seen.polls.get(), 0);
    assert_eq!(field(&r, "content-encoding").as_deref(), Some("zstd"));
    // Read against the contract, it does not pass for an empty body.
    assert!(read(r.into_parts().1).is_err());
}

/// Polls a coded body to its end; checks that no poll gives out more than a
/// slice of the original, and that the task lets go of the thread after each.
fn check_slices(mut stream: BodyStream, coding: Coding, original: &[u8]) {
    let mut decoder = Decoder::new(Some(coding));
    let (flag, waker) = Flag::new();
    let mut cx = Context::from_waker(&waker);
    let (mut seen, mut since_pause, mut pauses) = (0, 0, 0);
    loop {
        match stream.poll_chunk(&mut cx) {
            Poll::Pending => {
                assert!(flag.take(), "a pause arranges to be polled again");
                since_pause = 0;
                pauses += 1;
            }
            Poll::Ready(None) => break,
            Poll::Ready(Some(chunk)) => {
                decoder.feed(&chunk.unwrap());
                let new = decoder.decoded().len() - seen;
                seen += new;
                since_pause += new;
                assert!(new <= SLICE, "{coding}: {new} bytes in one poll");
                assert!(since_pause < 2 * SLICE, "{coding}: no pause");
            }
        }
    }
    assert!(decoder.decoded() == original);
    let expected = original.len() / SLICE;
    assert!(pauses + 1 >= expected, "{coding}: {pauses} pauses");
}

#[test]
fn long_bodies_are_coded_a_slice_at_a_time() {
    let original = json(1 << 20);
    for coding in Coding::ALL {
        let bytes = Bytes::from(original.clone());
        // One chunk of a stream, one contiguous body, and slices.
        let (items, _) = Items::new([Ok(bytes.clone())], true);
        check_slices(coded_stream(items, coding), coding, &original);
        for body in [
            ResponseBody::Full(bytes),
            ResponseBody::Vectored(cut(&original, std::iter::repeat(777))),
        ] {
            let ResponseBody::Stream(stream) = coded(body, coding) else {
                panic!("a long body is coded as it is sent")
            };
            check_slices(stream, coding, &original);
        }
    }
}

#[test]
fn a_producer_of_small_items_that_never_waits_lets_go_of_the_thread() {
    let original: Vec<u8> = (0..5000).flat_map(line).collect();
    for coding in Coding::ALL {
        let (items, _) = Items::new((0..5000).map(|n| Ok(line(n))), true);
        check_slices(coded_stream(items, coding), coding, &original);
    }
}

#[test]
fn a_producer_of_tiny_items_lets_go_of_the_thread_as_soon() {
    // Every item is flushed, which costs far more than its one byte.
    for coding in Coding::ALL {
        let (items, seen) = Items::new((0..2000).map(|_| Ok(Bytes::from_static(b"x"))), true);
        let mut stream = coded_stream(items, coding);
        let (flag, waker) = Flag::new();
        let mut cx = Context::from_waker(&waker);
        let (mut last, mut pauses) = (0, 0);
        loop {
            match stream.poll_chunk(&mut cx) {
                Poll::Pending => {
                    assert!(flag.take());
                    let items = seen.polls.get() - last;
                    assert!(items <= 130, "{coding}: {items} items without a pause");
                    last = seen.polls.get();
                    pauses += 1;
                }
                Poll::Ready(Some(chunk)) => drop(chunk.unwrap()),
                Poll::Ready(None) => break,
            }
        }
        assert!(pauses >= 15, "{coding}: {pauses} pauses");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// However a body is cut up, and whatever is in it, it comes back.
    #[test]
    fn any_cut_comes_back(
        seed in proptest::collection::vec(any::<u8>(), 1..400),
        repeat in 1usize..400,
        cuts in proptest::collection::vec(1usize..50_000, 1..20),
        coding in prop_oneof![Just(Coding::Zstd), Just(Coding::Gzip), Just(Coding::Brotli)],
    ) {
        let original = seed.repeat(repeat);
        let slices = cut(&original, cuts.iter().copied().cycle());
        let chunks: Vec<_> = slices.slices().iter().cloned().map(Ok).collect();
        let as_stream = response(
            200,
            &[("content-type", "text/plain")],
            ResponseBody::Stream(BodyStream::new(ListStream::new(chunks))),
        );
        let as_slices = response(
            200,
            &[("content-type", "text/plain")],
            ResponseBody::Vectored(slices),
        );
        for r in [as_stream, as_slices] {
            let r: Response = compress(r, Method::Get, only(coding));
            let is_coded = field(&r, "content-encoding").is_some();
            let bytes = match r.into_parts().1 {
                ResponseBody::Vectored(v) => v.into_slices().concat(),
                body => read(body).unwrap(),
            };
            let back = if is_coded { decode(coding, &bytes) } else { Some(bytes) };
            prop_assert!(back.as_deref() == Some(&original[..]));
        }
    }
}

#[test]
fn a_chunk_goes_out_whole_when_the_worker_has_no_buffer_yet() {
    for coding in Coding::ALL {
        for len in [4_097, 9_000, 20_000, 32_000] {
            // A new thread each time: the buffer a worker keeps has grown
            // with whatever it coded before, and hides an encoder that stops
            // when its output is full.
            let worker = std::thread::spawn(move || {
                let chunk = Bytes::from(codings::noise(len));
                let (items, _) = Items::new([Ok(chunk.clone())], false);
                let coded = block_on(coded_stream(items, coding).chunk());
                let mut decoder = Decoder::new(Some(coding));
                decoder.feed(&coded.unwrap().unwrap());
                assert!(decoder.decoded() == chunk, "{coding}, {len} bytes");
            });
            worker.join().unwrap();
        }
    }
}

#[test]
fn a_page_of_many_requests_is_the_same_each_time() {
    // The states a worker keeps between bodies, in every order.
    let page_len = 3000;
    let fresh: Vec<Vec<u8>> = Coding::ALL
        .into_iter()
        .map(|c| {
            read(
                compress(page(page_len), Method::Get, only(c))
                    .into_parts()
                    .1,
            )
            .unwrap()
        })
        .collect();
    for round in 0..30 {
        let i = round * 7 % 3;
        let coding = Coding::ALL[i];
        let body = compress(page(page_len), Method::Get, only(coding));
        assert!(read(body.into_parts().1).unwrap() == fresh[i]);
    }
}
