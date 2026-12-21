//! The request body: a declared length and a pull interface (plan T-HT-01).
//!
//! - A body larger than any internal buffer is pulled in bounded memory, and
//!   each chunk reaches the handler as the driver's own allocation (brief;
//!   plan T-HT-01, risk: an interface that copies each body).
//! - A declared length that disagrees with the bytes that arrive is reported
//!   (brief).
//! - `max_body` applies to the declared length up front and to the bytes
//!   as they arrive (R-12.5-3).

use std::cell::Cell;
use std::task::Poll;

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{Body, BodyError, Handler, HeaderList, Refusal, Request, Response, Status};

use crate::support::{BLOCK, In, LeaseSource, Poller, ScriptSource, run, same, within};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

/// Pulls a body to its end or its first failure, keeping the chunks.
fn drain(body: &mut Body) -> (Vec<Bytes>, Option<BodyError>) {
    let mut chunks = Vec::new();
    loop {
        match run(body.chunk()) {
            None => return (chunks, None),
            Some(Ok(c)) => chunks.push(c),
            Some(Err(e)) => return (chunks, Some(e)),
        }
    }
}

fn total(chunks: &[Bytes]) -> u64 {
    chunks.iter().map(|c| c.len() as u64).sum()
}

/// Each chunk the handler takes is the very allocation the driver handed
/// over: same address, same length, for a body that arrives in pieces and
/// for one that arrived whole with the head. Brief; plan T-HT-01.
#[test]
fn every_chunk_reaches_the_handler_as_the_drivers_allocation() {
    let a = Bytes::from(vec![1u8; 3000]);
    let b = Bytes::from(vec![2u8; 5000]);
    let (src, _) = ScriptSource::new(vec![In::Chunk(a.clone()), In::Chunk(b.clone())]);
    let mut body = Body::from_source(Some(8000), src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, None);
    assert_eq!(chunks.len(), 2);
    assert!(same(&chunks[0], &a));
    assert!(same(&chunks[1], &b));

    let whole = Bytes::from(vec![3u8; 10]);
    let mut body = Body::full(whole.clone());
    assert_eq!(body.declared_length(), Some(10));
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, None);
    assert_eq!(chunks.len(), 1);
    assert!(same(&chunks[0], &whole));
}

/// Pulls `body` chunk by chunk, dropping each before asking for the next as
/// a streaming handler does, and checks that every chunk is a slice of the
/// driver's 64 KiB block. Returns the bytes pulled and the body polls made.
fn pull_through(body: &mut Body) -> (u64, u64, Option<BodyError>) {
    let poller = Poller::new();
    let mut cx = poller.cx();
    let (mut bytes, mut polls) = (0u64, 0u64);
    loop {
        polls += 1;
        match body.poll_chunk(&mut cx) {
            Poll::Pending => panic!("an in-memory source is never pending here"),
            Poll::Ready(None) => return (bytes, polls, None),
            Poll::Ready(Some(Err(e))) => return (bytes, polls, Some(e)),
            Poll::Ready(Some(Ok(chunk))) => {
                assert!(within(&chunk, &BLOCK), "a chunk was copied");
                bytes += chunk.len() as u64;
            }
        }
    }
}

/// A body of 5 GiB, declared, larger than any buffer and than `u32::MAX`, is
/// pulled to its end while at most two chunks (128 KiB) are alive at once,
/// with every byte the driver's own memory, and the driver's source polled
/// only when the body is. Brief ("a body larger than any internal buffer can
/// be pulled in bounded memory"); plan T-HT-01 (the 1 GiB upload).
#[test]
fn a_declared_body_of_five_gibibytes_is_pulled_in_bounded_memory() {
    let size = 5 * GIB;
    let (src, gauge, source_polls) = LeaseSource::new(size);
    let mut body = Body::from_source(Some(size), src);
    body.limit(6 * GIB).expect("under the route's limit");
    let (bytes, body_polls, err) = pull_through(&mut body);
    assert_eq!(err, None);
    assert_eq!(bytes, size);
    assert_eq!(body.received(), size);
    assert!(gauge.made() >= (size / BLOCK.len() as u64) as usize);
    assert!(
        gauge.peak() <= 2,
        "{} chunks were alive at once",
        gauge.peak()
    );
    assert_eq!(gauge.live(), 0, "a chunk is still held after the end");
    assert!(source_polls.get() <= body_polls);
    assert!(body.is_finished());
}

/// The same without a declared length (chunked in HTTP/1.1, HTTP/2 without
/// `content-length`). Brief; plan T-HT-01.
#[test]
fn an_undeclared_body_of_five_gibibytes_is_pulled_in_bounded_memory() {
    let size = 5 * GIB;
    let (src, gauge, source_polls) = LeaseSource::new(size);
    let mut body = Body::from_source(None, src);
    assert_eq!(body.declared_length(), None);
    let (bytes, body_polls, err) = pull_through(&mut body);
    assert_eq!(err, None);
    assert_eq!(bytes, size);
    assert!(
        gauge.peak() <= 2,
        "{} chunks were alive at once",
        gauge.peak()
    );
    assert_eq!(gauge.live(), 0);
    assert!(source_polls.get() <= body_polls);
}

/// A handler served by the in-memory transport reads a 1 GiB upload under a
/// 2 GiB `max_body` in bounded memory, each chunk the driver's allocation.
/// Plan T-HT-01 (walk-through of a 1 GiB upload); brief.
#[test]
fn a_one_gibibyte_upload_through_the_transport_is_bounded() {
    struct Sink {
        bytes: Cell<u64>,
        copied: Cell<bool>,
    }
    impl Handler for Sink {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            let mut body = request.body;
            body.limit(2 * GIB).ok()?;
            while let Some(chunk) = body.chunk().await {
                let chunk = chunk.ok()?;
                if !within(&chunk, &BLOCK) {
                    self.copied.set(true);
                }
                self.bytes.set(self.bytes.get() + chunk.len() as u64);
            }
            Response::full(Status::NO_CONTENT, HeaderList::new(), Bytes::new()).ok()
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let (src, gauge, _) = LeaseSource::new(GIB);
    let sink = Sink {
        bytes: Cell::new(0),
        copied: Cell::new(false),
    };
    let t = MemoryTransport::new();
    let r = run(t.exchange(
        &sink,
        MemoryRequest::post("/files")
            .header("host", "a.example")
            .body_source(Some(GIB), src),
    ));
    assert_eq!(r.status, Some(Status::NO_CONTENT));
    assert_eq!(sink.bytes.get(), GIB);
    assert!(!sink.copied.get(), "a chunk was copied on its way in");
    assert!(
        gauge.peak() <= 2,
        "{} chunks were alive at once",
        gauge.peak()
    );
    assert_eq!(gauge.live(), 0);
}

/// Pull, not push: building the body and setting its limit read nothing; a
/// source is polled once per chunk the handler asks for; a source with
/// nothing yet makes the body pending, and the chunk arrives on the next
/// poll. Plan T-HT-01 ("a body reader with a declared length and a pull
/// interface").
#[test]
fn the_driver_is_asked_for_bytes_only_when_the_handler_pulls() {
    let (src, probe) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"abc")),
        In::Later,
        In::Chunk(Bytes::from_static(b"def")),
    ]);
    let mut body = Body::from_source(Some(6), src);
    assert_eq!(probe.polls(), 0);
    body.limit(MIB).unwrap();
    assert_eq!(probe.polls(), 0, "setting the limit read the body");

    let poller = Poller::new();
    {
        let mut fut = std::pin::pin!(body.chunk());
        match poller.poll(fut.as_mut()) {
            Poll::Ready(Some(Ok(c))) => assert_eq!(&c[..], b"abc"),
            other => panic!("expected the first chunk, got {other:?}"),
        }
    }
    assert_eq!(probe.polls(), 1);
    {
        let mut fut = std::pin::pin!(body.chunk());
        assert!(poller.poll(fut.as_mut()).is_pending());
        assert!(
            poller.woken(),
            "the source's wake-up did not reach the reader"
        );
        match poller.poll(fut.as_mut()) {
            Poll::Ready(Some(Ok(c))) => assert_eq!(&c[..], b"def"),
            other => panic!("expected the second chunk, got {other:?}"),
        }
    }
    assert_eq!(probe.polls(), 3);
}

/// R-12.5-3 (the limit applies to the declared length): a declared length
/// over the limit is refused (`PayloadTooLarge`)
/// before a single byte is read, so a client that waits for `100 Continue`
/// is never invited to send (plan T-HT-01, walk-through 1, step 2). The
/// source is not polled, and is released so the driver stops reading.
#[test]
fn a_declared_length_over_max_body_is_refused_before_any_byte_is_read() {
    let (src, probe) = ScriptSource::new(vec![In::Chunk(Bytes::from(vec![0u8; 1024]))]);
    let mut body = Body::from_source(Some(2 * MIB), src);
    assert_eq!(body.limit(MIB), Err(BodyError::TooLarge { limit: MIB }));
    assert_eq!(probe.polls(), 0, "the body was read before it was refused");
    assert!(probe.dropped(), "the driver was not told to stop reading");
    let (chunks, err) = drain(&mut body);
    assert!(chunks.is_empty());
    assert_eq!(err, Some(BodyError::TooLarge { limit: MIB }));
    assert_eq!(probe.polls(), 0);
}

/// R-12.5-3: a declared length equal to `max_body` is admitted and read to
/// its end.
#[test]
fn a_declared_length_equal_to_max_body_is_admitted() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from(vec![0u8; 512 * 1024])),
        In::Chunk(Bytes::from(vec![0u8; 512 * 1024])),
    ]);
    let mut body = Body::from_source(Some(MIB), src);
    assert_eq!(body.limit(MIB), Ok(()));
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, None);
    assert_eq!(total(&chunks), MIB);
}

/// R-12.5-3 (the limit also applies while reading). A body without a
/// declared length is cut off once it passes `max_body`: the handler never
/// receives more than the limit, and then gets `PayloadTooLarge`.
#[test]
fn an_undeclared_body_is_cut_off_at_max_body() {
    let (src, probe) = ScriptSource::new(vec![
        In::Chunk(Bytes::from(vec![0u8; 600 * 1024])),
        In::Chunk(Bytes::from(vec![0u8; 600 * 1024])),
        In::Chunk(Bytes::from(vec![0u8; 600 * 1024])),
    ]);
    let mut body = Body::from_source(None, src);
    body.limit(MIB).unwrap();
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, Some(BodyError::TooLarge { limit: MIB }));
    assert!(total(&chunks) <= MIB, "{} bytes delivered", total(&chunks));
    assert!(probe.dropped(), "the driver was not told to stop reading");
    assert!(probe.polls() <= 2, "the body was read past the limit");
}

/// R-12.5-3: a body without a declared length that is exactly `max_body`
/// long is admitted.
#[test]
fn an_undeclared_body_of_exactly_max_body_is_admitted() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from(vec![0u8; 700])),
        In::Chunk(Bytes::from(vec![0u8; 324])),
    ]);
    let mut body = Body::from_source(None, src);
    body.limit(1024).unwrap();
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, None);
    assert_eq!(total(&chunks), 1024);
}

/// R-12.5-3 for a body that arrived whole with the head: over the limit by
/// one byte is refused, at the limit is admitted.
#[test]
fn max_body_applies_to_a_body_that_arrived_with_the_head() {
    let mut over = Body::full(Bytes::from(vec![0u8; 10]));
    assert_eq!(over.limit(9), Err(BodyError::TooLarge { limit: 9 }));
    assert_eq!(
        drain(&mut over),
        (vec![], Some(BodyError::TooLarge { limit: 9 }))
    );
    let mut at = Body::full(Bytes::from(vec![0u8; 10]));
    assert_eq!(at.limit(10), Ok(()));
    let (chunks, err) = drain(&mut at);
    assert_eq!((total(&chunks), err), (10, None));
}

/// Declared length 10, and a chunk that carries the body past it: the
/// mismatch is reported (`Malformed`: more bytes than declared), and the
/// handler is never given a byte beyond the declared length. Brief.
#[test]
fn more_bytes_than_declared_within_a_chunk_are_reported() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"012345")),
        In::Chunk(Bytes::from_static(b"678901")),
    ]);
    let mut body = Body::from_source(Some(10), src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, Some(BodyError::Malformed));
    assert!(total(&chunks) <= 10);

    let (src, _) = ScriptSource::new(vec![In::Chunk(Bytes::from_static(b"01234567890"))]);
    let mut body = Body::from_source(Some(10), src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, Some(BodyError::Malformed));
    assert!(chunks.is_empty(), "an over-long chunk was handed over");
}

/// Declared length 10, and the driver has further bytes for this body once
/// all 10 have arrived (in HTTP/2 and HTTP/3, DATA beyond `content-length`,
/// which RFC 9113 §8.1.1 makes a malformed request). The mismatch is
/// reported to a handler that reads the body to its end, rather than the
/// body ending normally. Brief ("declared length versus actual length
/// mismatches are reported").
#[test]
fn more_bytes_after_the_declared_length_are_reported() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"0123456789")),
        In::Chunk(Bytes::from_static(b"extra")),
    ]);
    let mut body = Body::from_source(Some(10), src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(total(&chunks), 10);
    assert!(
        err.is_some(),
        "a body declared as 10 bytes, with 15 arriving, ended normally"
    );
}

/// Declared length 0, and the driver delivers bytes for the body anyway
/// (HTTP/2 `content-length: 0` with DATA). The mismatch is reported rather
/// than the body looking empty and complete. Brief.
#[test]
fn bytes_on_a_body_declared_empty_are_reported() {
    let (src, _) = ScriptSource::new(vec![In::Chunk(Bytes::from_static(b"surprise"))]);
    let mut body = Body::from_source(Some(0), src);
    let (chunks, err) = drain(&mut body);
    assert!(chunks.is_empty(), "bytes beyond a declared length of 0");
    assert!(
        err.is_some(),
        "a body declared as 0 bytes, with 8 arriving, ended normally"
    );
}

/// Declared length 10, and the client stops after 4: the mismatch is
/// reported (`Incomplete`), not a normal end. Brief.
#[test]
fn fewer_bytes_than_declared_are_reported() {
    let (src, _) = ScriptSource::new(vec![In::Chunk(Bytes::from_static(b"0123"))]);
    let mut body = Body::from_source(Some(10), src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(total(&chunks), 4);
    assert_eq!(err, Some(BodyError::Incomplete));
}

/// A failure the driver reports (the connection closed mid-body) reaches the
/// handler after the chunks that arrived before it.
#[test]
fn a_drivers_failure_reaches_the_handler() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"0123")),
        In::Fail(BodyError::Incomplete),
    ]);
    let mut body = Body::from_source(None, src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(total(&chunks), 4);
    assert_eq!(err, Some(BodyError::Incomplete));
}

/// A body that failed keeps failing: every later read gives the same error,
/// never the end, so a reader cannot mistake a broken body for a complete
/// one (§16.1(2): a stream that ends with an error throws it), and the
/// driver is not asked again.
#[test]
fn a_failed_body_keeps_failing() {
    let (src, probe) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"01234567890")),
        In::Chunk(Bytes::from_static(b"more")),
    ]);
    let mut body = Body::from_source(Some(10), src);
    let first = run(body.chunk());
    assert_eq!(first, Some(Err(BodyError::Malformed)));
    let polls = probe.polls();
    for _ in 0..3 {
        assert_eq!(run(body.chunk()), Some(Err(BodyError::Malformed)));
    }
    assert_eq!(probe.polls(), polls, "a failed source was polled again");
    assert!(body.is_finished());
}

/// A reader is never handed an empty chunk (an empty chunk carries nothing
/// and, in a `for chunk in body` loop, would be a spurious iteration).
#[test]
fn empty_chunks_never_reach_the_handler() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::new()),
        In::Chunk(Bytes::from_static(b"ab")),
        In::Chunk(Bytes::new()),
        In::Chunk(Bytes::from_static(b"cd")),
        In::Chunk(Bytes::new()),
    ]);
    let mut body = Body::from_source(None, src);
    let (chunks, err) = drain(&mut body);
    assert_eq!(err, None);
    assert!(chunks.iter().all(|c| !c.is_empty()));
    assert_eq!(total(&chunks), 4);
}

/// A request without a body declares length 0 and ends at once; one with an
/// unstated length declares none.
#[test]
fn declared_lengths_are_reported_as_received() {
    let mut empty = Body::empty();
    assert_eq!(empty.declared_length(), Some(0));
    assert_eq!(drain(&mut empty), (vec![], None));
    let (src, _) = ScriptSource::new(vec![]);
    let chunked = Body::from_source(None, src);
    assert_eq!(chunked.declared_length(), None);
    let (src, _) = ScriptSource::new(vec![]);
    let declared = Body::from_source(Some(42), src);
    assert_eq!(declared.declared_length(), Some(42));
}
