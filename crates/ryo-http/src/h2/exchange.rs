//! One HTTP/2 stream: its head checked (step 1 of §12.5), handed to the
//! handler or refused, and the answer written with flow control.

use std::cell::Cell;
use std::future::poll_fn;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;
use h2::server::SendResponse;
use h2::{Reason, RecvStream, SendStream};

use super::body::{Gone, Interim, Source, Stream};
use crate::api::{
    Body, ConnectionInfo, Handler, HeadError, HeadParts, HeaderField, Headers, Refusal,
    RefusalCause, Request, RequestHead, Response, ResponseBody, SendFailure, SendNotice, Signals,
    Upgrade, UpgradeOffer, UpgradeProtocol, Upgraded, Version,
};
use crate::limits::{ConnectionConfig, Pump, Timer, check_field, date_value};

/// What every exchange of one connection shares with the connection.
pub(crate) struct Shared<'a, H> {
    pub(crate) info: &'a ConnectionInfo,
    pub(crate) config: &'a ConnectionConfig,
    pub(crate) handler: &'a H,
    /// Streams reset by the client whose handlers have not finished.
    pub(crate) resets: Cell<u32>,
}

/// The extended `CONNECT` of a stream, read from its head.
enum Connect {
    /// Not a `CONNECT`.
    No,
    /// A WebSocket bootstrap (RFC 8441) that can be offered.
    WebSocket,
}

/// Why a head is refused: the cause, and how much of it is offered.
struct Refuse {
    cause: RefusalCause,
    headers: bool,
    error: Option<HeadError>,
}

impl Refuse {
    fn malformed(headers: bool) -> Refuse {
        Refuse {
            cause: RefusalCause::Malformed,
            headers,
            error: None,
        }
    }

    fn unsupported() -> Refuse {
        Refuse {
            cause: RefusalCause::Unsupported,
            headers: true,
            error: None,
        }
    }
}

/// Serves one stream to its end.
pub(crate) async fn exchange<H: Handler>(
    shared: &Shared<'_, H>,
    request: http::Request<RecvStream>,
    mut respond: SendResponse<Bytes>,
    signals: Rc<Signals>,
) {
    let info = shared.info;
    let config = shared.config;
    let limits = config.limits();
    let (parts, recv) = request.into_parts();
    let method = parts.method.as_str();
    let target = match parts.uri.path_and_query() {
        Some(pq) => pq.as_str(),
        None => parts.uri.authority().map_or("", |a| a.as_str()),
    };
    let suppress = parts.method == http::Method::HEAD;
    let refusal = |cause: RefusalCause| {
        Refusal::new(cause, info, Some(Version::Http2), signals.events())
            .with_request(method, target)
    };

    // The fields, as the contract's view of them; pseudo-header fields are
    // not among them (the h2 crate has turned them into the URI).
    if parts.headers.len() > limits.headers as usize {
        let r = refusal(RefusalCause::TooManyHeaders);
        return refused(shared, r, suppress, respond, &signals).await;
    }
    let mut fields = Vec::with_capacity(parts.headers.len());
    for (name, value) in &parts.headers {
        match HeaderField::new(name.as_str(), value.as_bytes()) {
            Ok(f) => fields.push(f),
            Err(e) => {
                let r = refusal(RefusalCause::Malformed).with_error(HeadError::Header(e));
                return refused(shared, r, suppress, respond, &signals).await;
            }
        }
    }
    let headers = Headers::from_fields(&fields);

    let checked = (|| {
        let connect = if parts.method == http::Method::CONNECT {
            // A tunnel, or a protocol other than WebSocket, is unsupported
            // (obligation 1). RFC 8441 §5: the version must be 13.
            let protocol = parts.extensions.get::<h2::ext::Protocol>();
            match protocol.map(h2::ext::Protocol::as_str) {
                Some(p) if p.eq_ignore_ascii_case("websocket") => {}
                _ => return Err(Refuse::unsupported()),
            }
            let mut versions = headers.get_all("sec-websocket-version");
            match (versions.next(), versions.next()) {
                (Some(b"13"), None) => {}
                (Some(v), None) if !v.is_empty() && v.iter().all(u8::is_ascii_digit) => {
                    return Err(Refuse::unsupported());
                }
                _ => return Err(Refuse::malformed(true)),
            }
            Connect::WebSocket
        } else {
            Connect::No
        };
        // `:authority`, or else `Host` (RFC 9113 §8.3.1); a request with
        // neither is malformed. `Host` that contradicts `:authority` is
        // refused by the contract (SFI-13).
        let authority = match parts.uri.authority() {
            Some(a) => a.as_str(),
            None => match headers.get("host").map(std::str::from_utf8) {
                Some(Ok(h)) => h,
                _ => return Err(Refuse::malformed(true)),
            },
        };
        let path = match parts.uri.path() {
            "" => return Err(Refuse::malformed(true)),
            p => p,
        };
        let mut head_parts = HeadParts::new(
            method,
            path,
            parts.uri.query(),
            Version::Http2,
            authority,
            headers,
        );
        if matches!(connect, Connect::WebSocket) {
            head_parts = head_parts.with_upgrade(UpgradeProtocol::WebSocket);
        }
        let head = RequestHead::new(head_parts, info, config.proxies()).map_err(|e| Refuse {
            cause: RefusalCause::Malformed,
            headers: true,
            error: Some(e),
        })?;
        // The h2 crate checks DATA against `content-length`; a value it could
        // not read is malformed here too.
        let declared = match headers.get("content-length") {
            None => None,
            Some(v) => match std::str::from_utf8(v)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
            {
                Some(n) => Some(n),
                None => return Err(Refuse::malformed(true)),
            },
        };
        Ok((head, connect, declared))
    })();
    let (head, connect, declared) = match checked {
        Ok(x) => x,
        Err(refuse) => {
            let mut r = refusal(refuse.cause);
            if refuse.headers {
                r = r.with_headers(headers);
            }
            if let Some(e) = refuse.error {
                r = r.with_error(e);
            }
            return refused(shared, r, suppress, respond, &signals).await;
        }
    };

    // The body. A WebSocket bootstrap keeps the stream's receiving half for
    // the upgraded stream; its request has no body.
    let mut interim = None;
    let (body, kept) = if matches!(connect, Connect::WebSocket) {
        (Body::empty(), Some(recv))
    } else if recv.is_end_stream() {
        (Body::empty(), None)
    } else {
        // `100 Continue` goes out on the body's first poll (obligation 2).
        let expects = headers
            .get("expect")
            .is_some_and(|v| v.eq_ignore_ascii_case(b"100-continue"));
        if expects {
            interim = Some(Rc::new(Interim::default()));
        }
        let source = Source::new(recv, limits.read_timeout, interim.clone());
        (Body::from_source(declared, source), None)
    };
    let (upgrade, offer) = match connect {
        Connect::WebSocket => {
            let (u, o) = Upgrade::offer(UpgradeProtocol::WebSocket);
            (Some(u), Some(o))
        }
        Connect::No => (None, None),
    };
    let request = match Request::new(head, body, signals.events(), upgrade) {
        Ok(r) => r,
        Err(e) => {
            let r = refusal(RefusalCause::Malformed)
                .with_headers(headers)
                .with_error(e);
            return refused(shared, r, suppress, respond, &signals).await;
        }
    };

    let mut fut = pin!(shared.handler.serve(request));
    let mut reset = false;
    let answer = poll_fn(|cx| {
        if let Some(i) = &interim
            && i.poll_due(cx)
        {
            let mut res = http::Response::new(());
            *res.status_mut() = http::StatusCode::CONTINUE;
            let _ = respond.send_informational(res);
        }
        watch_reset(cx, &mut respond, &mut reset, shared, &signals);
        fut.as_mut().poll(cx)
    })
    .await;
    if let Some(i) = &interim {
        i.close();
    }
    if reset {
        shared.resets.set(shared.resets.get().saturating_sub(1));
    }
    let Some(response) = answer else {
        // Not answered (§11.5(4)): the stream is reset (obligation 5).
        respond.send_reset(Reason::CANCEL);
        return;
    };
    let ctx = Ctx {
        suppress,
        offer: offer.as_ref(),
        recv: kept,
    };
    answer_with(shared, response, respond, &signals, ctx).await;
}

/// Notices the client's reset of the stream while its handler runs: the
/// exchange's events close and the reset counts against `pending_resets`
/// until the handler finishes.
fn watch_reset<H>(
    cx: &mut Context<'_>,
    respond: &mut SendResponse<Bytes>,
    reset: &mut bool,
    shared: &Shared<'_, H>,
    signals: &Signals,
) {
    if !*reset && respond.poll_reset(cx).is_ready() {
        *reset = true;
        signals.close();
        shared.resets.set(shared.resets.get() + 1);
    }
}

/// Answers a refusal through the handler, on this stream only: the
/// connection survives.
async fn refused<H: Handler>(
    shared: &Shared<'_, H>,
    refusal: Refusal<'_>,
    suppress: bool,
    mut respond: SendResponse<Bytes>,
    signals: &Rc<Signals>,
) {
    let mut fut = pin!(shared.handler.refuse(refusal));
    let mut reset = false;
    let answer = poll_fn(|cx| {
        watch_reset(cx, &mut respond, &mut reset, shared, signals);
        fut.as_mut().poll(cx)
    })
    .await;
    if reset {
        shared.resets.set(shared.resets.get().saturating_sub(1));
    }
    match answer {
        Some(response) => {
            let ctx = Ctx {
                suppress,
                offer: None,
                recv: None,
            };
            answer_with(shared, response, respond, signals, ctx).await;
        }
        None => respond.send_reset(Reason::CANCEL),
    }
}

/// What the exchange knows when it writes the response.
struct Ctx<'o> {
    /// The method was `HEAD`.
    suppress: bool,
    offer: Option<&'o UpgradeOffer>,
    /// The receiving half kept for an upgrade.
    recv: Option<RecvStream>,
}

/// Why writing stopped.
enum Fail {
    PeerGone,
    Timeout,
}

/// Writes a response by obligations 3, 4, 7 and 8 of the crate root.
async fn answer_with<H>(
    shared: &Shared<'_, H>,
    response: Response,
    mut respond: SendResponse<Bytes>,
    signals: &Rc<Signals>,
    ctx: Ctx<'_>,
) {
    let limits = shared.config.limits();
    let (head, body, notice) = response.into_parts();
    let (body, accepted) = match body {
        ResponseBody::Upgrade(a) => {
            if !ctx.offer.is_some_and(|o| o.answers(&a)) {
                // Answers no offer of this exchange: nothing is written, and
                // the stream is reset (obligation 8).
                drop(a);
                notice.fail(false, 0, SendFailure::Rejected);
                respond.send_reset(Reason::INTERNAL_ERROR);
                return;
            }
            (ResponseBody::Empty, Some(a))
        }
        other => (other, None),
    };
    let status = head.status();
    let code = status.code();
    let no_body = matches!(code, 204 | 205 | 304);
    let mut res = http::Response::new(());
    // The upgrade's 101 is HTTP/1.1's; an extended CONNECT is accepted with
    // 200 (RFC 8441 §5).
    let wire_code = if accepted.is_some() { 200 } else { code };
    match http::StatusCode::from_u16(wire_code) {
        Ok(s) => *res.status_mut() = s,
        Err(_) => {
            notice.fail(false, 0, SendFailure::Rejected);
            respond.send_reset(Reason::INTERNAL_ERROR);
            return;
        }
    }
    let length = if accepted.is_some() { None } else { body.len() };
    if fields(&mut res, head.headers(), length, no_body).is_err() {
        // A field that fails the output check: nothing is written.
        notice.fail(false, 0, SendFailure::Rejected);
        respond.send_reset(Reason::INTERNAL_ERROR);
        return;
    }
    drop(head);
    if let Some(a) = accepted {
        let Some(recv) = ctx.recv else {
            notice.fail(false, 0, SendFailure::Rejected);
            respond.send_reset(Reason::INTERNAL_ERROR);
            return;
        };
        let send = match respond.send_response(res, false) {
            Ok(s) => s,
            Err(_) => {
                notice.fail(false, 0, SendFailure::PeerGone);
                return;
            }
        };
        let gone = Rc::new(Gone::default());
        let stream = Stream::new(
            recv,
            send,
            limits.send_buffer as usize,
            signals.clone(),
            gone.clone(),
        );
        a.complete(Upgraded::new(stream));
        notice.complete(0);
        // The stream counts as in progress until the upgraded stream ends,
        // and its events reach it until then (obligation 8).
        poll_fn(|cx| gone.poll(cx)).await;
        return;
    }
    drop(ctx.recv);
    let empty = matches!(body, ResponseBody::Empty) || body.len() == Some(0);
    let eos = ctx.suppress || no_body || empty;
    let mut send = match respond.send_response(res, eos) {
        Ok(s) => s,
        Err(_) => {
            notice.fail(false, 0, SendFailure::PeerGone);
            return;
        }
    };
    if eos {
        // `HEAD`: the head alone; the body is dropped unread (obligation 4).
        drop(body);
        notice.complete(0);
        return;
    }
    let mut pump = Pump::new(body, limits.send_buffer as usize);
    let mut timer = Timer::new();
    let mut sent = 0u64;
    loop {
        let next = poll_fn(|cx| {
            if send.poll_reset(cx).is_ready() {
                return Poll::Ready(Err(Fail::PeerGone));
            }
            pump.poll_next(cx).map(Ok)
        })
        .await;
        match next {
            Err(f) => return failed(&mut send, notice, sent, f, signals),
            Ok(Some(Ok(chunk))) => {
                let n = chunk.len() as u64;
                if let Err(f) = write(&mut send, chunk, &mut timer, limits.send_timeout).await {
                    return failed(&mut send, notice, sent, f, signals);
                }
                sent += n;
            }
            Ok(Some(Err(_))) => {
                // Ended abruptly: the stream is reset (obligation 7).
                send.send_reset(Reason::INTERNAL_ERROR);
                notice.fail(true, sent, SendFailure::Body);
                return;
            }
            Ok(None) => break,
        }
    }
    match send.send_data(Bytes::new(), true) {
        Ok(()) => notice.complete(sent),
        Err(_) => failed(&mut send, notice, sent, Fail::PeerGone, signals),
    }
}

fn failed(send: &mut SendStream<Bytes>, notice: SendNotice, sent: u64, f: Fail, signals: &Signals) {
    match f {
        Fail::PeerGone => {
            signals.close();
            notice.fail(true, sent, SendFailure::PeerGone);
        }
        Fail::Timeout => {
            send.send_reset(Reason::CANCEL);
            notice.fail(true, sent, SendFailure::Timeout);
        }
    }
}

/// Hands `chunk` to the stream as flow control grants capacity, failing
/// after `send_timeout` without any.
async fn write(
    send: &mut SendStream<Bytes>,
    mut chunk: Bytes,
    timer: &mut Timer,
    send_timeout: std::time::Duration,
) -> Result<(), Fail> {
    while !chunk.is_empty() {
        send.reserve_capacity(chunk.len());
        let granted = poll_fn(|cx| {
            loop {
                if send.poll_reset(cx).is_ready() {
                    return Poll::Ready(Err(Fail::PeerGone));
                }
                match send.poll_capacity(cx) {
                    Poll::Ready(Some(Ok(0))) => continue,
                    Poll::Ready(Some(Ok(n))) => return Poll::Ready(Ok(n)),
                    Poll::Ready(Some(Err(_)) | None) => return Poll::Ready(Err(Fail::PeerGone)),
                    Poll::Pending => {
                        if timer.deadline().is_none() {
                            timer.arm(Instant::now() + send_timeout);
                        }
                        if timer.poll_expired(cx).is_ready() {
                            return Poll::Ready(Err(Fail::Timeout));
                        }
                        return Poll::Pending;
                    }
                }
            }
        })
        .await;
        timer.disarm();
        let n = granted?;
        let part = chunk.split_to(n.min(chunk.len()));
        send.send_data(part, false).map_err(|_| Fail::PeerGone)?;
    }
    Ok(())
}

/// Copies the response's fields into `res`, checking each on the way out,
/// with `date` when the handler gave none and `content-length` when the
/// length is known. The values are shared, not copied.
fn fields(
    res: &mut http::Response<()>,
    list: &crate::api::HeaderList,
    length: Option<u64>,
    no_body: bool,
) -> Result<(), ()> {
    let map = res.headers_mut();
    map.reserve(list.len() + 2);
    for (name, value) in list.iter() {
        check_field(name.as_bytes(), value.as_bytes()).map_err(|_| ())?;
        let name = http::HeaderName::from_bytes(name.as_bytes()).map_err(|_| ())?;
        let value = http::HeaderValue::from_maybe_shared(value.to_bytes()).map_err(|_| ())?;
        map.append(name, value);
    }
    if list.get("date").is_none() {
        let date = http::HeaderValue::from_maybe_shared(date_value()).map_err(|_| ())?;
        map.insert(http::header::DATE, date);
    }
    let length = if no_body { None } else { length };
    if let Some(n) = length {
        map.insert(http::header::CONTENT_LENGTH, http::HeaderValue::from(n));
    }
    Ok(())
}

impl<H> std::fmt::Debug for Shared<'_, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("conn", &self.info.id)
            .field("resets", &self.resets.get())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HeaderList, HeaderName, HeaderValue};

    #[test]
    fn fields_add_date_and_length_and_share_values() {
        let mut list = HeaderList::new();
        list.append(
            HeaderName::new("x-test").unwrap(),
            HeaderValue::new(Bytes::from_static(b"one")).unwrap(),
        )
        .unwrap();
        let mut res = http::Response::new(());
        fields(&mut res, &list, Some(12), false).unwrap();
        let h = res.headers();
        assert_eq!(h.get("x-test").unwrap(), "one");
        assert_eq!(h.get("content-length").unwrap(), "12");
        assert!(h.get("date").is_some());
    }

    #[test]
    fn no_length_for_a_status_without_a_body() {
        let list = HeaderList::new();
        let mut res = http::Response::new(());
        fields(&mut res, &list, Some(0), true).unwrap();
        assert!(res.headers().get("content-length").is_none());
    }
}
