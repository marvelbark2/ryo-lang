//! Invariants of responses: status against body, stream lengths, delivery
//! reports, upgrades.

mod common;

use std::io::Write as _;
use std::pin::pin;

use bytes::Bytes;
use common::{ListStream, block_on, poll_once};
use ryo_http::api::{
    BodyStream, FileRange, HeaderList, HeaderName, HeaderValue, Response, ResponseBody,
    ResponseError, SendFailure, SendOutcome, Status, StreamError, Upgrade, UpgradeError,
    UpgradeProtocol, Vectored,
};

fn bytes(s: &'static str) -> Bytes {
    Bytes::from_static(s.as_bytes())
}

#[test]
fn status_and_body_agree() {
    let body = || ResponseBody::Full(bytes("x"));
    assert!(Response::new(Status::OK, HeaderList::new(), body()).is_ok());
    assert_eq!(
        Response::new(Status::NO_CONTENT, HeaderList::new(), body()).unwrap_err(),
        ResponseError::BodyForbidden
    );
    assert_eq!(
        Response::new(Status::NOT_MODIFIED, HeaderList::new(), body()).unwrap_err(),
        ResponseError::BodyForbidden
    );
    // 205 Reset Content carries no content either (RFC 9110 §15.3.6).
    assert_eq!(Status::RESET_CONTENT.code(), 205);
    assert_eq!(
        Response::new(Status::RESET_CONTENT, HeaderList::new(), body()).unwrap_err(),
        ResponseError::BodyForbidden
    );
    assert!(
        Response::new(
            Status::RESET_CONTENT,
            HeaderList::new(),
            ResponseBody::Empty
        )
        .is_ok()
    );
    assert!(Response::new(Status::NO_CONTENT, HeaderList::new(), ResponseBody::Empty).is_ok());
    assert_eq!(
        Response::new(
            Status::new(103).unwrap(),
            HeaderList::new(),
            ResponseBody::Empty
        )
        .unwrap_err(),
        ResponseError::Informational
    );
    assert_eq!(
        Response::new(
            Status::SWITCHING_PROTOCOLS,
            HeaderList::new(),
            ResponseBody::Empty
        )
        .unwrap_err(),
        ResponseError::Upgrade
    );
    // An empty vector of slices counts as no body.
    assert!(
        Response::new(
            Status::NO_CONTENT,
            HeaderList::new(),
            ResponseBody::Vectored(Vectored::new())
        )
        .is_ok()
    );
}

#[test]
fn an_upgrade_body_needs_101() {
    let (accepted, _pending) = Upgrade::offer(UpgradeProtocol::WebSocket)
        .0
        .accept(HeaderList::new());
    assert_eq!(accepted.status(), Status::SWITCHING_PROTOCOLS);
    let (_, body, _) = accepted.into_parts();
    assert_eq!(
        Response::new(Status::OK, HeaderList::new(), body).unwrap_err(),
        ResponseError::Upgrade
    );
}

#[test]
fn a_full_response_keeps_its_allocation() {
    let b = Bytes::from(String::from("{\"id\":123}"));
    let p = b.as_ptr();
    let r = Response::full(Status::OK, HeaderList::new(), b).unwrap();
    assert_eq!(r.body().len(), Some(10));
    let (_, body, _) = r.into_parts();
    let ResponseBody::Full(out) = body else {
        panic!("full")
    };
    assert_eq!(out.as_ptr(), p);
    // An empty body is no body.
    let r = Response::full(Status::NO_CONTENT, HeaderList::new(), Bytes::new()).unwrap();
    assert!(matches!(r.body(), ResponseBody::Empty));
}

#[test]
fn vectored_slices_skip_empty_ones_and_sum() {
    let v: Vectored = [bytes("<p>"), Bytes::new(), bytes("hi"), bytes("</p>")]
        .into_iter()
        .collect();
    assert_eq!(v.slices().len(), 3);
    assert_eq!(v.len(), 9);
    assert_eq!(ResponseBody::Vectored(v).len(), Some(9));
}

#[test]
fn a_stream_with_a_length_must_produce_exactly_that() {
    let mut s =
        BodyStream::with_length(ListStream::new(vec![Ok(bytes("abc")), Ok(bytes("de"))]), 4);
    assert_eq!(block_on(s.chunk()), Some(Ok(bytes("abc"))));
    assert!(matches!(block_on(s.chunk()), Some(Err(_))));
    assert_eq!(block_on(s.chunk()), None);
    let mut s = BodyStream::with_length(ListStream::new(vec![Ok(bytes("ab"))]), 4);
    assert_eq!(block_on(s.chunk()), Some(Ok(bytes("ab"))));
    assert!(matches!(block_on(s.chunk()), Some(Err(_))));
    let mut s = BodyStream::with_length(
        ListStream::new(vec![Ok(Bytes::new()), Ok(bytes("abcd"))]),
        4,
    );
    assert_eq!(block_on(s.chunk()), Some(Ok(bytes("abcd"))));
    assert_eq!(block_on(s.chunk()), None);
    assert_eq!(s.sent(), 4);
}

#[test]
fn a_stream_failure_ends_it() {
    let mut s = BodyStream::new(ListStream::new(vec![
        Ok(bytes("a")),
        Err(StreamError::new("producer failed")),
        Ok(bytes("b")),
    ]));
    assert_eq!(block_on(s.chunk()), Some(Ok(bytes("a"))));
    assert_eq!(
        block_on(s.chunk()).unwrap().unwrap_err().reason(),
        "producer failed"
    );
    assert_eq!(block_on(s.chunk()), None);
}

#[test]
fn delivery_is_reported_once() {
    let mut r = Response::full(Status::OK, HeaderList::new(), bytes("x")).unwrap();
    let sending = r.watch_send().expect("first watch");
    assert!(r.watch_send().is_none(), "a second watch is refused");
    let (_, _, notice) = r.into_parts();
    assert!(notice.is_watched());
    let mut sending = pin!(sending);
    assert!(poll_once(sending.as_mut()).is_pending());
    notice.complete(1);
    assert_eq!(block_on(sending), SendOutcome::Complete { body_bytes: 1 });

    let mut r = Response::full(Status::OK, HeaderList::new(), bytes("x")).unwrap();
    let sending = r.watch_send().unwrap();
    let (_, _, notice) = r.into_parts();
    notice.fail(true, 0, SendFailure::PeerGone);
    assert_eq!(
        block_on(sending),
        SendOutcome::Failed {
            head_sent: true,
            body_bytes: 0,
            cause: SendFailure::PeerGone
        }
    );
}

#[test]
fn a_dropped_notice_reports_abandoned() {
    let mut r = Response::full(Status::OK, HeaderList::new(), bytes("x")).unwrap();
    let sending = r.watch_send().unwrap();
    drop(r);
    assert_eq!(block_on(sending), SendOutcome::Abandoned);
    let r = Response::full(Status::OK, HeaderList::new(), bytes("x")).unwrap();
    let (_, _, notice) = r.into_parts();
    assert!(!notice.is_watched());
    notice.complete(1);
}

#[test]
fn an_accepted_upgrade_resolves_when_the_driver_completes_it() {
    let mut headers = HeaderList::new();
    headers
        .append(
            HeaderName::from_static("x-ryo-request-id"),
            HeaderValue::from_static("r1"),
        )
        .unwrap();
    let (response, pending) = Upgrade::offer(UpgradeProtocol::WebSocket).0.accept(headers);
    assert_eq!(response.headers().len(), 1);
    let (_, body, _) = response.into_parts();
    let ResponseBody::Upgrade(accepted) = body else {
        panic!("upgrade body")
    };
    assert_eq!(accepted.protocol(), UpgradeProtocol::WebSocket);
    drop(accepted);
    assert_eq!(block_on(pending).unwrap_err(), UpgradeError::NotCompleted);
}

#[test]
fn file_ranges_lie_within_the_file() {
    let dir = std::env::temp_dir().join(format!("ryo-http-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("range.bin");
    std::fs::File::create(&path)
        .unwrap()
        .write_all(b"0123456789")
        .unwrap();
    let open = || std::fs::File::open(&path).unwrap();
    let r = FileRange::new(open(), 2, 8).unwrap();
    assert_eq!((r.offset(), r.len()), (2, 8));
    assert!(FileRange::new(open(), 2, 9).is_err());
    assert!(FileRange::new(open(), u64::MAX, 2).is_err());
    assert_eq!(FileRange::whole(open()).unwrap().len(), 10);
    assert_eq!(ResponseBody::File(r).len(), Some(8));
    std::fs::remove_dir_all(&dir).unwrap();
}
