//! Responses: every body form can be expressed and is delivered as given
//! (brief: "each response body form (bytes, file range, pull stream,
//! upgrade) can be expressed"; plan T-HT-01: "a response writer that takes a
//! head and then bytes, a file range or a pull stream"; plan ch. 4.8: "a
//! response whose body is bytes, a stream of chunks, or an upgraded
//! connection"), and its delivery is reported (§12.5(13)–(14)).

use std::cell::RefCell;
use std::fs::File;
use std::path::PathBuf;
use std::task::Poll;

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyStream, FileRange, Handler, HeaderError, HeaderList, HeaderName, HeaderValue,
    PendingUpgrade, Refusal, Request, Response, ResponseBody, ResponseError, SendFailure,
    SendOutcome, Sending, Status, Upgrade, UpgradeError, UpgradeProtocol, Vectored,
};

use crate::support::{Out, Poller, ScriptStream, name, run, same, value};

/// A file under the build's scratch directory, removed when dropped.
struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn new(tag: &str, contents: &[u8]) -> TempFile {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("ryo-http-contract-{}-{tag}", std::process::id()));
        std::fs::write(&path, contents).expect("write the test file");
        TempFile { path }
    }

    fn open(&self) -> File {
        File::open(&self.path).expect("open the test file")
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Every body form gives a valid 200 response, and its length is known in
/// advance exactly when the form fixes it (so a driver can write
/// `content-length`): bytes, slices, a file range and a stream with a stated
/// length do; a stream of unknown length does not. An upgrade is expressed
/// by accepting an offer, and carries 101. Brief; plan T-HT-01; plan ch. 4.8.
#[test]
fn every_body_form_can_be_expressed() {
    let file = TempFile::new("forms", &pattern(1000));
    let (s1, _) = ScriptStream::new(vec![]);
    let (s2, _) = ScriptStream::new(vec![]);
    let forms: Vec<(ResponseBody, Option<u64>)> = vec![
        (ResponseBody::Empty, Some(0)),
        (ResponseBody::Full(Bytes::from_static(b"hello")), Some(5)),
        (
            ResponseBody::Vectored(
                [
                    Bytes::from_static(b"<p>"),
                    Bytes::from_static(b"hi"),
                    Bytes::from_static(b"</p>"),
                ]
                .into_iter()
                .collect(),
            ),
            Some(9),
        ),
        (
            ResponseBody::File(FileRange::new(file.open(), 100, 300).unwrap()),
            Some(300),
        ),
        (
            ResponseBody::File(FileRange::whole(file.open()).unwrap()),
            Some(1000),
        ),
        (ResponseBody::Stream(BodyStream::new(s1)), None),
        (
            ResponseBody::Stream(BodyStream::with_length(s2, 12)),
            Some(12),
        ),
    ];
    for (body, len) in forms {
        assert_eq!(body.len(), len, "{body:?}");
        let r = Response::new(Status::OK, HeaderList::new(), body).expect("a valid 200");
        assert_eq!(r.status(), Status::OK);
        assert_eq!(r.body().len(), len);
    }

    let (accepted, _pending) = Upgrade::offer(UpgradeProtocol::WebSocket)
        .0
        .accept(HeaderList::new());
    assert_eq!(accepted.status(), Status::SWITCHING_PROTOCOLS);
    assert!(matches!(accepted.body(), ResponseBody::Upgrade(_)));
}

/// A status and a body that contradict each other cannot make a response:
/// an interim status (1xx) is not a handler's answer (§13.2: a status lies
/// between 200 and 599); 204 and 304 carry no body (RFC 9110 §15.3.5,
/// §15.4.5); 101 goes with an accepted upgrade only, and an accepted upgrade
/// with 101 only (§16.4(2): the handshake is completed by the upgrade).
#[test]
fn status_and_body_must_agree() {
    for code in [100, 102, 103, 199] {
        let s = Status::new(code).unwrap();
        assert!(
            Response::new(s, HeaderList::new(), ResponseBody::Empty).is_err(),
            "{code} accepted as a final status"
        );
    }
    assert_eq!(
        Response::new(
            Status::SWITCHING_PROTOCOLS,
            HeaderList::new(),
            ResponseBody::Empty
        )
        .err(),
        Some(ResponseError::Upgrade)
    );
    assert!(
        Response::full(
            Status::SWITCHING_PROTOCOLS,
            HeaderList::new(),
            Bytes::from_static(b"x")
        )
        .is_err()
    );
    for s in [Status::NO_CONTENT, Status::NOT_MODIFIED] {
        assert_eq!(
            Response::full(s, HeaderList::new(), Bytes::from_static(b"x")).err(),
            Some(ResponseError::BodyForbidden)
        );
        let (stream, _) = ScriptStream::new(vec![]);
        assert!(
            Response::new(
                s,
                HeaderList::new(),
                ResponseBody::Stream(BodyStream::new(stream))
            )
            .is_err(),
            "{s} with a stream of unknown length"
        );
        assert!(Response::new(s, HeaderList::new(), ResponseBody::Empty).is_ok());
        assert!(Response::full(s, HeaderList::new(), Bytes::new()).is_ok());
    }
    // An accepted upgrade cannot be passed off under another status.
    let (accepted, _p) = Upgrade::offer(UpgradeProtocol::WebSocket)
        .0
        .accept(HeaderList::new());
    let (_, body, _) = accepted.into_parts();
    assert_eq!(
        Response::new(Status::OK, HeaderList::new(), body).err(),
        Some(ResponseError::Upgrade)
    );
    for code in [200, 201, 301, 400, 404, 500, 599] {
        let s = Status::new(code).unwrap();
        assert!(Response::full(s, HeaderList::new(), Bytes::from_static(b"x")).is_ok());
    }
    assert!(Status::new(99).is_none());
    assert!(Status::new(600).is_none());
}

/// The fields that frame a message are the transport's to write from the
/// body, so a response's header list refuses them however they are spelled,
/// and no handler can make a response whose framing disagrees with its body
/// (response splitting, request smuggling). Sources: `content-length` and
/// `transfer-encoding` (§13.2: names the runtime owns; RFC 9110 §8.6, RFC
/// 9112 §6.1); `connection`, `keep-alive`, `upgrade` and `te`
/// (connection-specific fields, RFC 9113 §8.2.2); `trailer` (the
/// documentation of `HeaderError::TransportOwned` only). `set-cookie`, which
/// the web runtime writes itself (§13.3), passes.
#[test]
fn a_response_cannot_carry_the_fields_that_frame_it() {
    for spelled in [
        "content-length",
        "Content-Length",
        "CONTENT-LENGTH",
        "transfer-encoding",
        "Transfer-Encoding",
        "connection",
        "Connection",
        "keep-alive",
        "upgrade",
        "te",
        "trailer",
    ] {
        let n = HeaderName::new(spelled).unwrap();
        let mut list = HeaderList::new();
        assert_eq!(
            list.append(n.clone(), value("1")),
            Err(HeaderError::TransportOwned),
            "{spelled} appended"
        );
        assert_eq!(
            list.set(n, value("1")),
            Err(HeaderError::TransportOwned),
            "{spelled} set"
        );
        assert!(list.is_empty());
    }
    let mut list = HeaderList::new();
    assert!(
        list.append(name("set-cookie"), value("a=1; HttpOnly"))
            .is_ok()
    );
    assert!(list.append(name("set-cookie"), value("b=2")).is_ok());
    assert_eq!(list.get_all("set-cookie").count(), 2);
}

/// §13.4: the application's own field of a name wins over the runtime's
/// field of that name. Names are matched in any case (RFC 9110 §5.1), so a
/// handler's `Cache-Control` replaces the runtime's `cache-control`: one
/// field remains, with the handler's value.
#[test]
fn a_header_set_again_replaces_every_field_of_that_name() {
    let mut list = HeaderList::new();
    list.append(name("x-content-type-options"), value("nosniff"))
        .unwrap();
    list.append(name("cache-control"), value("no-store"))
        .unwrap();
    list.append(name("cache-control"), value("private"))
        .unwrap();
    list.set(
        HeaderName::new("Cache-Control").unwrap(),
        value("max-age=60"),
    )
    .unwrap();
    let values: Vec<&[u8]> = list
        .get_all("cache-control")
        .map(HeaderValue::as_bytes)
        .collect();
    assert_eq!(values, vec![&b"max-age=60"[..]]);
    assert_eq!(list.len(), 2);
    assert_eq!(
        list.get("x-content-type-options")
            .map(HeaderValue::as_bytes),
        Some(&b"nosniff"[..])
    );
}

/// No header name or value that reaches the transport can split a header or
/// a message: names are tokens, and values hold no CR, LF, NUL, other C0
/// control or DEL (§13.2 makes control characters in a program's header a
/// fault; the transport is the floor beneath that check).
#[test]
fn a_response_header_cannot_inject_another() {
    for n in ["", "x token", "x:y", "x\r\ny", "caf\u{e9}"] {
        assert_eq!(HeaderName::new(n).err(), Some(HeaderError::Name), "{n:?}");
    }
    let mut controls: Vec<u8> = (0x00..=0x1f).filter(|&b| b != b'\t').collect();
    controls.push(0x7f);
    for b in controls {
        let v = vec![b'a', b, b'b'];
        assert!(HeaderValue::new(v).is_err(), "octet 0x{b:02x} accepted");
    }
    assert!(HeaderValue::new(&b"ok\r\nset-cookie: admin=1"[..]).is_err());
    assert!(HeaderValue::new(&b"text/html; charset=utf-8"[..]).is_ok());
}

/// A response header value keeps the buffer it was made from (the encoder
/// writes the request id once; plan T-HT-01, walk-through 2).
#[test]
fn a_response_header_value_keeps_its_allocation() {
    let id = Bytes::from(b"01jf3m9k2e".to_vec());
    let v = HeaderValue::new(id.clone()).unwrap();
    assert!(same(v.as_bytes(), &id));
    assert!(same(&v.to_bytes(), &id));
}

/// A handler that returns the response it is given (once) and keeps what it
/// needs to observe the delivery.
struct Give {
    response: RefCell<Option<Response>>,
    sending: RefCell<Option<Sending>>,
}

impl Give {
    fn new(mut response: Response) -> Give {
        let sending = response.watch_send();
        assert!(sending.is_some());
        assert!(
            response.watch_send().is_none(),
            "a second report was offered"
        );
        Give {
            response: RefCell::new(Some(response)),
            sending: RefCell::new(sending),
        }
    }

    /// What the driver reported, as the handler's future sees it.
    fn outcome(&self) -> SendOutcome {
        let sending = self.sending.borrow_mut().take().expect("asked once");
        let poller = Poller::new();
        let mut fut = std::pin::pin!(sending);
        match poller.poll(fut.as_mut()) {
            Poll::Ready(o) => o,
            Poll::Pending => panic!("the delivery was not reported once the exchange ended"),
        }
    }
}

impl Handler for Give {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        self.response.borrow_mut().take()
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

fn get() -> MemoryRequest {
    MemoryRequest::get("/").header("host", "a.example")
}

/// A 10-byte JSON body reaches the driver as the encoder's own allocation,
/// and the delivery is reported to the handler as complete with 10 bytes, so
/// that `after_response` can run (§12.5(13)–(14); plan T-HT-01,
/// walk-through 2).
#[test]
fn bytes_reach_the_driver_as_the_handlers_allocation() {
    let json = Bytes::from(b"{\"id\":123}".to_vec());
    let mut headers = HeaderList::new();
    headers
        .append(name("content-type"), value("application/json"))
        .unwrap();
    let give = Give::new(Response::full(Status::OK, headers, json.clone()).unwrap());
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(r.body.len(), 1);
    assert!(same(&r.body[0], &json), "the body was copied");
    assert_eq!(
        r.headers.get("content-type").map(HeaderValue::as_bytes),
        Some(&b"application/json"[..])
    );
    assert_eq!(give.outcome(), SendOutcome::Complete { body_bytes: 10 });
}

/// Slices are written in order, each the handler's own memory (planned
/// markup: constant parts shared with the program image, holes encoded).
#[test]
fn slices_are_written_in_order_without_a_copy() {
    let parts = [
        Bytes::from_static(b"<ul><li>"),
        Bytes::from(b"Ada".to_vec()),
        Bytes::from_static(b"</li></ul>"),
    ];
    let mut v = Vectored::new();
    for p in &parts {
        v.push(p.clone());
    }
    let give =
        Give::new(Response::new(Status::OK, HeaderList::new(), ResponseBody::Vectored(v)).unwrap());
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.body_bytes(), b"<ul><li>Ada</li></ul>");
    assert_eq!(r.body.len(), 3);
    for (written, part) in r.body.iter().zip(&parts) {
        assert!(same(written, part), "a slice was copied");
    }
    assert_eq!(give.outcome(), SendOutcome::Complete { body_bytes: 21 });
}

/// A file range writes exactly the bytes from its offset for its length.
#[test]
fn a_file_range_writes_exactly_that_range() {
    let contents = pattern(10_000);
    let file = TempFile::new("range", &contents);
    let range = FileRange::new(file.open(), 4_000, 2_500).unwrap();
    assert_eq!((range.offset(), range.len()), (4_000, 2_500));
    let give =
        Give::new(Response::new(Status::OK, HeaderList::new(), ResponseBody::File(range)).unwrap());
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.body_bytes(), &contents[4_000..6_500]);
    assert_eq!(give.outcome(), SendOutcome::Complete { body_bytes: 2_500 });
}

/// A range that does not lie within the file cannot be made, so a response
/// never promises bytes the file does not have.
#[test]
fn a_file_range_must_lie_within_the_file() {
    let file = TempFile::new("bounds", &pattern(100));
    assert!(FileRange::new(file.open(), 0, 100).is_ok());
    assert!(FileRange::new(file.open(), 100, 0).is_ok());
    assert!(FileRange::new(file.open(), 0, 101).is_err());
    assert!(FileRange::new(file.open(), 101, 0).is_err());
    assert!(FileRange::new(file.open(), 50, 51).is_err());
    assert!(FileRange::new(file.open(), u64::MAX, 2).is_err());
}

/// A pull stream is written chunk by chunk, each chunk the producer's own
/// memory, in order (§16.3: each item goes out once it exists).
#[test]
fn a_stream_is_written_as_produced_without_a_copy() {
    let chunks = [
        Bytes::from(b"data: 1\n\n".to_vec()),
        Bytes::from(b"data: 2\n\n".to_vec()),
        Bytes::from(b"event: end\ndata:\n\n".to_vec()),
    ];
    let (stream, probe) = ScriptStream::new(chunks.iter().cloned().map(Out::Chunk).collect());
    let give = Give::new(
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::new(stream)),
        )
        .unwrap(),
    );
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.body.len(), 3);
    for (written, chunk) in r.body.iter().zip(&chunks) {
        assert!(same(written, chunk), "a chunk was copied");
    }
    assert!(probe.dropped());
    let n = chunks.iter().map(|c| c.len() as u64).sum();
    assert_eq!(give.outcome(), SendOutcome::Complete { body_bytes: n });
}

/// A stream that fails part way ends the response abruptly, which tells the
/// client the body is cut short, and the status cannot change any more
/// (§16.3(4), R-16.3-4; §13.6(5), R-13.6-5): the delivery is reported to the
/// handler as failed after the head, never as complete.
#[test]
fn a_failing_stream_ends_the_response_abruptly() {
    let (stream, _) = ScriptStream::new(vec![
        Out::Chunk(Bytes::from_static(b"part one, ")),
        Out::Fail("the producer failed"),
        Out::Chunk(Bytes::from_static(b"never sent")),
    ]);
    let give = Give::new(
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::new(stream)),
        )
        .unwrap(),
    );
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(r.body_bytes(), b"part one, ");
    let expected = SendOutcome::Failed {
        head_sent: true,
        body_bytes: 10,
        cause: SendFailure::Body,
    };
    assert_eq!(r.outcome, expected);
    assert_eq!(give.outcome(), expected);
}

/// A stream with a stated length that ends early, or produces more, cannot
/// pass as a complete response of that length: it ends abruptly after the
/// head (§16.3(4); RFC 9110 §8.6), and never more bytes than stated are
/// written.
#[test]
fn a_stream_that_breaks_its_stated_length_ends_abruptly() {
    let (short, _) = ScriptStream::new(vec![Out::Chunk(Bytes::from_static(b"12345"))]);
    let give = Give::new(
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::with_length(short, 10)),
        )
        .unwrap(),
    );
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert!(
        matches!(
            r.outcome,
            SendOutcome::Failed {
                head_sent: true,
                cause: SendFailure::Body,
                ..
            }
        ),
        "{:?}",
        r.outcome
    );
    assert!(matches!(give.outcome(), SendOutcome::Failed { .. }));

    let (long, _) = ScriptStream::new(vec![
        Out::Chunk(Bytes::from_static(b"123456")),
        Out::Chunk(Bytes::from_static(b"789012")),
    ]);
    let give = Give::new(
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::with_length(long, 10)),
        )
        .unwrap(),
    );
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert!(
        r.body_bytes().len() <= 10,
        "more than the stated length was written"
    );
    assert!(
        matches!(
            r.outcome,
            SendOutcome::Failed {
                head_sent: true,
                cause: SendFailure::Body,
                ..
            }
        ),
        "{:?}",
        r.outcome
    );
    assert!(matches!(give.outcome(), SendOutcome::Failed { .. }));

    let (exact, _) = ScriptStream::new(vec![
        Out::Chunk(Bytes::from_static(b"12345")),
        Out::Chunk(Bytes::from_static(b"67890")),
    ]);
    let give = Give::new(
        Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::with_length(exact, 10)),
        )
        .unwrap(),
    );
    let r = run(MemoryTransport::new().exchange(&give, get()));
    assert_eq!(r.body_bytes(), b"1234567890");
    assert_eq!(give.outcome(), SendOutcome::Complete { body_bytes: 10 });
}

/// A response the driver drops without writing is reported to the waiting
/// handler (as abandoned), never left pending: `after_response` (§12.5(14))
/// must not wait forever. A failure the driver reports reaches the handler
/// as it was reported.
#[test]
fn a_delivery_is_always_reported() {
    let poller = Poller::new();
    let outcome = |sending: Sending| {
        let mut fut = std::pin::pin!(sending);
        match poller.poll(fut.as_mut()) {
            Poll::Ready(o) => o,
            Poll::Pending => panic!("the handler is left waiting"),
        }
    };

    let mut r = Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"x")).unwrap();
    let sending = r.watch_send().unwrap();
    drop(r);
    assert_eq!(outcome(sending), SendOutcome::Abandoned);

    let mut r = Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"x")).unwrap();
    let sending = r.watch_send().unwrap();
    let (_head, _body, notice) = r.into_parts();
    assert!(notice.is_watched());
    drop(notice);
    assert_eq!(outcome(sending), SendOutcome::Abandoned);

    let mut r = Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"xyz")).unwrap();
    let sending = r.watch_send().unwrap();
    let (_head, _body, notice) = r.into_parts();
    notice.fail(true, 2, SendFailure::PeerGone);
    assert_eq!(
        outcome(sending),
        SendOutcome::Failed {
            head_sent: true,
            body_bytes: 2,
            cause: SendFailure::PeerGone
        }
    );

    let mut r = Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"xyz")).unwrap();
    let sending = r.watch_send().unwrap();
    let (_head, _body, notice) = r.into_parts();
    notice.complete(3);
    assert_eq!(outcome(sending), SendOutcome::Complete { body_bytes: 3 });
}

/// A handler that accepts the offered upgrade and keeps the future of the
/// upgraded connection.
#[derive(Default)]
struct Accept {
    pending: RefCell<Option<PendingUpgrade>>,
}

impl Handler for Accept {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let offer = request.upgrade?;
        let mut headers = HeaderList::new();
        headers
            .append(name("x-ryo-request-id"), value("req-1"))
            .ok()?;
        let (response, pending) = offer.accept(headers);
        *self.pending.borrow_mut() = Some(pending);
        Some(response)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// An accepted upgrade gives the handler a two-way byte stream once the
/// acceptance is written: bytes from the client reach the handler, and the
/// handler's reach the client, each as the sender's own memory (plan ch.
/// 4.8: "an upgraded connection"; §16.4(2): the 101 is sent at acceptance).
#[test]
fn an_accepted_upgrade_carries_bytes_both_ways() {
    let accept = Accept::default();
    let t = MemoryTransport::new();
    let r = run(t.exchange(
        &accept,
        MemoryRequest::get("/chat")
            .header("host", "a.example")
            .upgrade(UpgradeProtocol::WebSocket),
    ));
    assert_eq!(r.status, Some(Status::SWITCHING_PROTOCOLS));
    assert_eq!(
        r.headers.get("x-ryo-request-id").map(HeaderValue::as_bytes),
        Some(&b"req-1"[..])
    );
    let client = r.upgraded.expect("the client's end of the connection");
    let pending = accept.pending.borrow_mut().take().expect("accepted");
    let mut io = run(pending).expect("the upgrade completed");

    let hello = Bytes::from(b"hello from the client".to_vec());
    client.send(hello.clone());
    let got = run(io.recv()).expect("a chunk").expect("no error");
    assert!(same(&got, &hello), "the client's bytes were copied");

    let reply = Bytes::from(b"hello from the handler".to_vec());
    run(io.send(reply.clone())).expect("sent");
    let back = client.try_recv().expect("the handler's chunk");
    assert!(same(&back, &reply), "the handler's bytes were copied");

    client.finish();
    assert!(run(io.recv()).is_none(), "the client's end was not seen");
    run(io.close()).expect("closed");
    assert!(client.handler_finished());
}

/// A handler offered an upgrade may answer anything else instead (§16.4(2),
/// R-16.4-2: before acceptance an error is a plain HTTP error, and a route
/// that never accepts gives 204); then no connection is upgraded.
#[test]
fn an_offered_upgrade_may_be_declined() {
    struct Decline(Status);
    impl Handler for Decline {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            assert!(request.upgrade.is_some());
            Response::full(self.0, HeaderList::new(), Bytes::new()).ok()
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    for status in [Status::NO_CONTENT, Status::new(403).unwrap()] {
        let r = run(MemoryTransport::new().exchange(
            &Decline(status),
            MemoryRequest::get("/chat")
                .header("host", "a.example")
                .upgrade(UpgradeProtocol::WebSocket),
        ));
        assert_eq!(r.status, Some(status));
        assert!(r.upgraded.is_none());
        assert!(matches!(r.outcome, SendOutcome::Complete { .. }));
    }
}

/// An acceptance the driver never writes resolves the handler's wait with
/// an error instead of leaving it pending (a socket route's opening turn
/// must not hang, §16.4(2)).
#[test]
fn an_acceptance_that_is_never_written_resolves() {
    let (response, pending) = Upgrade::offer(UpgradeProtocol::WebSocket)
        .0
        .accept(HeaderList::new());
    drop(response);
    assert_eq!(run(pending).err(), Some(UpgradeError::NotCompleted));

    let (response, pending) = Upgrade::offer(UpgradeProtocol::WebSocket)
        .0
        .accept(HeaderList::new());
    let (_head, body, _notice) = response.into_parts();
    match body {
        ResponseBody::Upgrade(accepted) => {
            assert_eq!(accepted.protocol(), UpgradeProtocol::WebSocket);
            drop(accepted);
        }
        other => panic!("not an upgrade: {other:?}"),
    }
    assert_eq!(run(pending).err(), Some(UpgradeError::NotCompleted));
}
