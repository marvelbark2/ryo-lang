//! Invariants of the request body: declared length, limit, no empty chunk,
//! sticky failure, no copy.

mod common;

use std::task::Poll;

use bytes::Bytes;
use common::{BLOCK, ListSource, Repeat, block_on, ok, poll_once};
use ryo_http::api::{Body, BodyError};

fn drain(body: &mut Body) -> (Vec<Bytes>, Option<BodyError>) {
    let mut chunks = Vec::new();
    loop {
        match block_on(body.chunk()) {
            None => return (chunks, None),
            Some(Ok(c)) => chunks.push(c),
            Some(Err(e)) => return (chunks, Some(e)),
        }
    }
}

#[test]
fn an_empty_body_has_declared_length_zero() {
    let mut b = Body::empty();
    assert_eq!(b.declared_length(), Some(0));
    assert!(b.is_finished());
    assert_eq!(block_on(b.chunk()), None);
    // A source declared empty is asked for its end once, and is done.
    let source = ListSource::new(vec![]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some(0), source);
    assert_eq!(b.declared_length(), Some(0));
    assert_eq!(block_on(b.chunk()), None);
    assert!(b.is_finished());
    assert_eq!(block_on(b.chunk()), None);
    assert_eq!(polls.get(), 1);
}

#[test]
fn bytes_against_a_declared_length_of_zero_are_malformed() {
    let source = ListSource::new(vec![ok(""), ok("x"), ok("never polled")]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some(0), source);
    assert_eq!(drain(&mut b), (vec![], Some(BodyError::Malformed)));
    assert_eq!(b.received(), 0);
    assert_eq!(block_on(b.chunk()), Some(Err(BodyError::Malformed)));
    assert_eq!(polls.get(), 2, "the source was dropped at the failure");
}

#[test]
fn a_whole_body_is_one_chunk_without_copy() {
    let bytes = Bytes::from(vec![7u8; 100]);
    let p = bytes.as_ptr();
    let mut b = Body::full(bytes);
    assert_eq!(b.declared_length(), Some(100));
    let (chunks, err) = drain(&mut b);
    assert_eq!(err, None);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].as_ptr(), p);
    assert_eq!(b.received(), 100);
}

#[test]
fn empty_chunks_are_skipped() {
    let mut b = Body::from_source(
        None,
        ListSource::new(vec![ok(""), ok("ab"), ok(""), ok(""), ok("c")]),
    );
    let (chunks, err) = drain(&mut b);
    assert_eq!(err, None);
    assert_eq!(
        chunks,
        [Bytes::from_static(b"ab"), Bytes::from_static(b"c")]
    );
}

#[test]
fn more_than_declared_is_malformed_and_the_chunk_is_withheld() {
    let mut b = Body::from_source(Some(3), ListSource::new(vec![ok("ab"), ok("cd")]));
    let (chunks, err) = drain(&mut b);
    assert_eq!(chunks, [Bytes::from_static(b"ab")]);
    assert_eq!(err, Some(BodyError::Malformed));
    assert_eq!(b.received(), 2);
}

#[test]
fn fewer_than_declared_is_incomplete() {
    let mut b = Body::from_source(Some(5), ListSource::new(vec![ok("ab")]));
    assert_eq!(drain(&mut b).1, Some(BodyError::Incomplete));
}

#[test]
fn a_declared_body_ends_at_the_sources_end() {
    let source = ListSource::new(vec![ok("abc")]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some(3), source);
    assert_eq!(block_on(b.chunk()), Some(Ok(Bytes::from_static(b"abc"))));
    assert!(!b.is_finished(), "the end is the source's to say");
    assert_eq!(polls.get(), 1, "the end is asked for only on the next read");
    assert_eq!(block_on(b.chunk()), None);
    assert!(b.is_finished());
    assert_eq!(block_on(b.chunk()), None);
    assert_eq!(polls.get(), 2);
}

#[test]
fn bytes_after_the_declared_length_are_malformed() {
    let source = ListSource::new(vec![ok("abc"), ok(""), ok("d"), ok("never polled")]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some(3), source);
    let (chunks, err) = drain(&mut b);
    assert_eq!(chunks, [Bytes::from_static(b"abc")]);
    assert_eq!(err, Some(BodyError::Malformed));
    assert_eq!(b.received(), 3);
    assert_eq!(polls.get(), 3, "the source was dropped at the failure");
}

#[test]
fn failure_is_sticky_and_drops_the_source() {
    let source = ListSource::new(vec![ok("a"), Err(BodyError::Timeout), ok("b")]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(None, source);
    assert_eq!(drain(&mut b).1, Some(BodyError::Timeout));
    for _ in 0..3 {
        assert_eq!(block_on(b.chunk()), Some(Err(BodyError::Timeout)));
    }
    assert_eq!(polls.get(), 2);
}

#[test]
fn a_declared_length_over_the_limit_is_refused_before_reading() {
    let source = Repeat::new((1 << 30) + 1);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some((1 << 30) + 1), source);
    assert_eq!(
        b.limit(1 << 30),
        Err(BodyError::TooLarge { limit: 1 << 30 })
    );
    assert_eq!(polls.get(), 0, "no chunk is read");
    assert_eq!(
        block_on(b.chunk()),
        Some(Err(BodyError::TooLarge { limit: 1 << 30 }))
    );
    assert_eq!(polls.get(), 0, "the source was dropped");
}

#[test]
fn an_undeclared_body_is_cut_at_the_chunk_that_crosses_the_limit() {
    let source = ListSource::new(vec![ok("abcd"), ok("efgh"), ok("ijkl")]);
    let polls = source.polls.clone();
    let mut b = Body::from_source(None, source);
    b.limit(6).unwrap();
    let (chunks, err) = drain(&mut b);
    assert_eq!(chunks, [Bytes::from_static(b"abcd")]);
    assert_eq!(err, Some(BodyError::TooLarge { limit: 6 }));
    assert_eq!(polls.get(), 2, "nothing is read past the crossing chunk");
}

#[test]
fn a_limit_only_goes_down() {
    let mut b = Body::from_source(None, ListSource::new(vec![ok("abcdef")]));
    b.limit(4).unwrap();
    b.limit(100).unwrap();
    assert_eq!(b.current_limit(), Some(4));
    assert_eq!(drain(&mut b).1, Some(BodyError::TooLarge { limit: 4 }));
}

#[test]
fn a_late_limit_counts_what_was_received() {
    let mut b = Body::from_source(None, ListSource::new(vec![ok("abcdef"), ok("g")]));
    assert_eq!(block_on(b.chunk()), Some(Ok(Bytes::from_static(b"abcdef"))));
    assert_eq!(b.limit(3), Err(BodyError::TooLarge { limit: 3 }));
}

#[test]
fn a_pending_source_is_pending() {
    struct Never;
    impl ryo_http::api::BodySource for Never {
        fn poll_chunk(
            &mut self,
            _: &mut std::task::Context<'_>,
        ) -> Poll<Option<Result<Bytes, BodyError>>> {
            Poll::Pending
        }
    }
    let mut b = Body::from_source(None, Never);
    let mut next = b.chunk();
    assert!(poll_once(std::pin::Pin::new(&mut next)).is_pending());
}

/// Walk-through 1 of the `api` documentation: a 1 GiB body passes through
/// `Body` as the driver's own memory, chunk by chunk, with nothing copied
/// and nothing accumulated.
#[test]
fn one_gibibyte_streams_through_without_a_copy() {
    const GIB: u64 = 1 << 30;
    let source = Repeat::new(GIB);
    let polls = source.polls.clone();
    let mut b = Body::from_source(Some(GIB), source);
    b.limit(2 * GIB).unwrap();
    let mut total = 0u64;
    let mut chunks = 0u64;
    while let Some(c) = block_on(b.chunk()) {
        let c = c.unwrap();
        assert_eq!(
            c.as_ptr(),
            BLOCK.as_ptr(),
            "the chunk is the driver's buffer"
        );
        total += c.len() as u64;
        chunks += 1;
    }
    assert_eq!(total, GIB);
    assert_eq!(chunks, GIB / BLOCK.len() as u64);
    // One poll per chunk, and one more for the source's end.
    assert_eq!(polls.get(), chunks + 1);
}
