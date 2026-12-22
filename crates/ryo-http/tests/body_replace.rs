//! [`Response::replace_body`]: which bodies a response takes in the place of
//! the one it has, and that whoever asked for its delivery hears of the body
//! that was sent.

mod common;

use std::cell::RefCell;
use std::task::{Context, Poll};

use bytes::Bytes;
use common::block_on;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyStream, ChunkStream, Handler, HeaderList, HeaderName, HeaderValue, Refusal, Request,
    Response, ResponseBody, ResponseError, SendOutcome, Sending, Status, StreamError, Upgrade,
    UpgradeError, UpgradeProtocol,
};

fn full(text: &'static str) -> ResponseBody {
    ResponseBody::Full(Bytes::from_static(text.as_bytes()))
}

/// The bytes of a [`full`] body.
fn text(body: &ResponseBody) -> &[u8] {
    match body {
        ResponseBody::Full(bytes) => bytes,
        other => panic!("{other:?}"),
    }
}

fn tagged(status: Status, body: ResponseBody) -> Response {
    let mut headers = HeaderList::new();
    let tag = HeaderValue::from_static("\"v1\"");
    headers
        .append(HeaderName::from_static("etag"), tag)
        .unwrap();
    Response::new(status, headers, body).unwrap()
}

#[test]
fn the_old_body_comes_back_and_the_head_stays() {
    let mut response = tagged(Status::NOT_FOUND, full("old"));
    let old = response.replace_body(full("new")).unwrap();
    assert_eq!(text(&old), b"old");
    assert_eq!(text(response.body()), b"new");
    let empty = response.replace_body(ResponseBody::Empty).unwrap();
    assert_eq!(text(&empty), b"new");
    assert_eq!(response.status(), Status::NOT_FOUND);
    assert_eq!(
        response.headers().get("etag").unwrap().as_bytes(),
        b"\"v1\""
    );
    let (_, body, notice) = response.into_parts();
    assert!(body.is_empty());
    assert!(!notice.is_watched());
}

/// Never asked for anything.
struct Unasked;

impl ChunkStream for Unasked {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        panic!("nobody reads this body")
    }
}

#[test]
fn a_body_the_status_does_not_go_with_is_refused_and_changes_nothing() {
    let accepted = || {
        let (upgrade, _) = Upgrade::offer(UpgradeProtocol::WebSocket);
        upgrade.accept(HeaderList::new())
    };
    for status in [
        Status::NO_CONTENT,
        Status::RESET_CONTENT,
        Status::NOT_MODIFIED,
    ] {
        let mut response = tagged(status, ResponseBody::Empty);
        let sending = response.watch_send().unwrap();
        for body in [full("x"), ResponseBody::Stream(BodyStream::new(Unasked))] {
            let refused = response.replace_body(body).unwrap_err();
            assert_eq!(refused, ResponseError::BodyForbidden);
        }
        assert!(response.replace_body(full("")).is_ok(), "no bytes, no body");
        let (head, body, notice) = response.into_parts();
        assert!(body.is_empty());
        assert_eq!((head.status(), head.headers().len()), (status, 1));
        notice.complete(0);
        assert_eq!(block_on(sending), SendOutcome::Complete { body_bytes: 0 });
    }

    // An accepted upgrade goes with 101 and with nothing else.
    let (acceptance, opened) = accepted();
    let mut response = tagged(Status::OK, full("page"));
    let (_, upgrade, _) = acceptance.into_parts();
    let refused = response.replace_body(upgrade).unwrap_err();
    assert_eq!(refused, ResponseError::Upgrade);
    assert_eq!(text(response.body()), b"page");
    assert_eq!(block_on(opened).unwrap_err(), UpgradeError::NotCompleted);

    let (mut acceptance, _opened) = accepted();
    for body in [ResponseBody::Empty, full("x")] {
        let refused = acceptance.replace_body(body).unwrap_err();
        assert_eq!(refused, ResponseError::Upgrade);
    }
    assert_eq!(acceptance.status(), Status::SWITCHING_PROTOCOLS);
    assert!(matches!(acceptance.body(), ResponseBody::Upgrade(_)));
}

#[test]
fn whoever_asked_for_the_delivery_hears_of_the_body_that_was_sent() {
    struct Replaces(RefCell<Option<Sending>>);

    impl Handler for Replaces {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            let mut response = tagged(Status::OK, full("a longer body"));
            self.0.replace(response.watch_send());
            response.replace_body(full("short")).unwrap();
            assert!(response.watch_send().is_none(), "asked for already");
            Some(response)
        }

        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }

    let handler = Replaces(RefCell::default());
    let request = MemoryRequest::get("/").header("host", "example.com");
    let sent = block_on(MemoryTransport::new().exchange(&handler, request));
    assert_eq!(sent.body_bytes(), b"short");
    let sending = handler.0.take().unwrap();
    assert_eq!(block_on(sending), SendOutcome::Complete { body_bytes: 5 });
}
