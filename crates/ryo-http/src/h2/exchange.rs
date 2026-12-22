//! One HTTP/2 stream: its head checked (step 1 of §12.5), handed to the
//! handler or refused, and the answer written with flow control.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;
use h2::server::SendResponse;
use h2::{Reason, RecvStream, SendStream};

use super::body::{Interim, Source, Stream};
use super::live::StreamHandle;
use crate::api::{
    Body, ConnectionInfo, ConnectionLimits, Handler, HeadError, HeadParts, HeaderField, Headers,
    Refusal, RefusalCause, Request, RequestHead, Response, ResponseBody, SendFailure, SendNotice,
    Upgrade, UpgradeOffer, UpgradeProtocol, Upgraded, Version,
};
use crate::limits::{ConnectionConfig, Pump, Timer, check_field, date_value};
use crate::shutdown::{CancelledFuture, Drain};

/// What every exchange of one connection shares with the connection.
pub(crate) struct Shared<'a, H> {
    pub(crate) info: &'a ConnectionInfo,
    pub(crate) config: &'a ConnectionConfig,
    pub(crate) handler: &'a H,
    /// Streams reset by the client whose handlers have not finished.
    pub(crate) resets: Cell<u32>,
    /// Upgraded streams somebody still holds, whether they are open or the
    /// client has left them.
    pub(crate) upgraded: Cell<u32>,
    /// The worker's drain, when the connection is served on one.
    pub(crate) drain: Option<Drain>,
}

/// The end of a drain's grace period, as a response being written sees it:
/// nothing more is written then. Each exchange waits for it with a waker of
/// its own, since each is polled by its own in the connection's set. Without
/// a drain it never comes: the connection drops its exchanges instead.
struct Over(Option<CancelledFuture>);

impl Over {
    fn of<H>(shared: &Shared<'_, H>) -> Over {
        Over(shared.drain.as_ref().map(Drain::cancelled))
    }

    fn poll(&mut self, cx: &mut Context<'_>) -> bool {
        match &mut self.0 {
            Some(cancelled) => Pin::new(cancelled).poll(cx).is_ready(),
            None => false,
        }
    }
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

/// The size of a decoded head as `head_bytes` measures it: the bytes the
/// same request would take as an HTTP/1.1 head in origin form, which is what
/// the HTTP/1.1 driver counts. That is the request line (`method SP target
/// SP HTTP/1.1 CRLF`), `:authority` as a `host` line and `:protocol` as an
/// `upgrade` line, each field as a field line (`name: value CRLF`), and the
/// empty line. The crumbs of a `cookie` split over several fields (RFC 9113
/// §8.2.3) are the one line HTTP/1.1 carries, their values joined with `; `
/// (D-39). `:scheme`, which an origin-form request does not carry, is not
/// counted (the http crate holds it to 64 bytes). A request that sends both
/// `:authority` and `host` has both counted. Linear in the head, with no
/// allocation.
pub(crate) fn head_size(parts: &http::request::Parts, method: &str, target: &str) -> u64 {
    let line = |name: usize, value: usize| (name + 2 + value + 2) as u64;
    let mut n = (method.len() + 1 + target.len() + 1 + "HTTP/1.1".len() + 2) as u64;
    if let Some(a) = parts.uri.authority() {
        n += line("host".len(), a.as_str().len());
    }
    if let Some(p) = parts.extensions.get::<h2::ext::Protocol>() {
        n += line("upgrade".len(), p.as_str().len());
    }
    let mut crumbs = 0usize;
    for (name, value) in &parts.headers {
        if name == http::header::COOKIE {
            // The first crumb is the line; each later one joins it with `; `.
            n += if crumbs == 0 {
                line("cookie".len(), value.len())
            } else {
                ("; ".len() + value.len()) as u64
            };
            crumbs += 1;
        } else {
            n += line(name.as_str().len(), value.len());
        }
    }
    n + 2
}

/// How many fields of a decoded head count against `headers`: those the same
/// request carries over HTTP/1.1 (D-39). That is each field, with the crumbs
/// of a split `cookie` (RFC 9113 §8.2.3) as the one field they make, and
/// `:authority` as the `Host` line it stands for, unless the request sends
/// `host` as well (the two must agree, so they are one). The other
/// pseudo-header fields are HTTP/1.1's request line, not fields.
pub(crate) fn field_count(parts: &http::request::Parts) -> usize {
    let headers = &parts.headers;
    let crumbs = headers.get_all(http::header::COOKIE).iter().count();
    let host = parts.uri.authority().is_some() && !headers.contains_key(http::header::HOST);
    headers.len() - crumbs.saturating_sub(1) + usize::from(host)
}

/// The value of a `cookie` split into crumbs, joined with `; ` into the one
/// value HTTP/1.1 carries (RFC 9113 §8.2.3); `None` when there is at most
/// one, which needs no joining and no allocation. The space that an empty
/// last crumb leaves at the end is dropped, as HTTP/1.1 drops white space
/// around a value; the crumbs themselves are checked by the caller.
fn joined_cookie(headers: &http::HeaderMap) -> Option<Vec<u8>> {
    let crumbs = headers.get_all(http::header::COOKIE);
    let mut iter = crumbs.iter();
    let first = iter.next()?;
    let second = iter.next()?;
    let len = crumbs.iter().map(|c| c.len() + "; ".len()).sum();
    let mut joined = Vec::with_capacity(len);
    joined.extend_from_slice(first.as_bytes());
    for crumb in std::iter::once(second).chain(iter) {
        joined.extend_from_slice(b"; ");
        joined.extend_from_slice(crumb.as_bytes());
    }
    if joined.last() == Some(&b' ') {
        joined.pop();
    }
    Some(joined)
}

/// The limit given to the h2 crate as `SETTINGS_MAX_HEADER_LIST_SIZE`: a
/// hard ceiling above `head_bytes`, which the driver checks itself
/// ([`head_size`]), so that a head over `head_bytes` reaches
/// [`Handler::refuse`] (decision 9 of the crate root). Past the ceiling the
/// h2 crate answers 431 itself, without a stream reaching the driver.
///
/// It is twice `head_bytes`, plus 32 octets for each of twice `headers`
/// fields and for eight more, saturating at `u32::MAX` (39,424 bytes by
/// default). The h2 crate counts each field, pseudo-header fields and
/// cookie crumbs included, as its name, its value and 32 octets (RFC 9113
/// §6.5.2), and finds a list too large once it reaches the limit. Against
/// [`head_size`] that is:
///
/// - at most 28 octets more for a field, and for the first crumb of a
///   cookie (32 against the four of `: ` and CRLF);
/// - at most 36 more for each later crumb (its name again and 32, against
///   the `; ` that joins it);
/// - at most 229 more for the five pseudo-header fields together
///   (`:method` 38, `:path` 26, `:authority` 34, `:scheme` 103, `:protocol`
///   30, less the empty line's two).
///
/// A head within `head_bytes` and `headers` ([`field_count`]) with `k`
/// crumbs has, when `k` > 0, at most `headers` - 1 other fields. With `k` at
/// most `headers`, the crate counts at most `head_bytes` + 28 × `headers` +
/// 36 × (`headers` - 1) + 229, that is `head_bytes` + 64 × `headers` + 193;
/// without a cookie, at most `head_bytes` + 28 × `headers` + 229. Both are
/// below the ceiling, so every such head is the driver's to serve or refuse
/// (D-39). A field block over about twice `head_bytes`, one with several
/// times more fields than `headers`, or a cookie in more crumbs than
/// `headers`, may meet the h2 crate's own answer. The ceiling also bounds
/// what the h2 crate decodes and holds for one stream, and sets its
/// allowance of `CONTINUATION` frames.
///
/// The proof assumes `headers` well below what the h2 crate's header map can
/// hold (24,576 distinct names). A map that is full makes the crate find the
/// list too large whatever its bytes, and answer 431 itself.
pub(crate) fn header_list_ceiling(limits: &ConnectionLimits) -> u32 {
    let fields = 2 * u64::from(limits.headers) + 8;
    let ceiling = 2 * u64::from(limits.head_bytes) + 32 * fields;
    u32::try_from(ceiling).unwrap_or(u32::MAX)
}

/// Serves one stream to its end.
pub(crate) async fn exchange<H: Handler>(
    shared: &Shared<'_, H>,
    request: http::Request<RecvStream>,
    mut respond: SendResponse<Bytes>,
    events: StreamHandle,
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
        Refusal::new(cause, info, Some(Version::Http2), events.events())
            .with_request(method, target)
    };

    // `head_bytes` first, as HTTP/1.1 checks it, by HTTP/1.1's measure. The
    // whole block was decoded, so the request line is offered (a refused
    // `HEAD` then gets no body); the fields, which are what is too large,
    // are not.
    if head_size(&parts, method, target) > u64::from(limits.head_bytes) {
        let r = refusal(RefusalCause::HeadTooLarge);
        return refused(shared, r, suppress, respond, &events).await;
    }

    // The fields, as the contract's view of them, counted as HTTP/1.1 would
    // carry them: the crumbs of a split `cookie` as one, and `:authority`
    // (which the h2 crate has turned into the URI) as its `Host` line.
    if field_count(&parts) > limits.headers as usize {
        let r = refusal(RefusalCause::TooManyHeaders);
        return refused(shared, r, suppress, respond, &events).await;
    }
    // A cookie in crumbs reaches the handler as the one field HTTP/1.1
    // carries, in the place of its first crumb. Joined after both checks, so
    // that a refused head allocates nothing for it. Each crumb is still
    // checked as the field it was.
    let cookie = joined_cookie(&parts.headers);
    let mut crumb = cookie.as_deref();
    let mut fields = Vec::with_capacity(parts.headers.len());
    for (name, value) in &parts.headers {
        let mut field = HeaderField::new(name.as_str(), value.as_bytes());
        if field.is_ok() && cookie.is_some() && name == http::header::COOKIE {
            match crumb.take() {
                Some(joined) => field = HeaderField::new(name.as_str(), joined),
                None => continue,
            }
        }
        match field {
            Ok(f) => fields.push(f),
            Err(e) => {
                let r = refusal(RefusalCause::Malformed).with_error(HeadError::Header(e));
                return refused(shared, r, suppress, respond, &events).await;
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
            return refused(shared, r, suppress, respond, &events).await;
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
    let request = match Request::new(head, body, events.events(), upgrade) {
        Ok(r) => r,
        Err(e) => {
            let r = refusal(RefusalCause::Malformed)
                .with_headers(headers)
                .with_error(e);
            return refused(shared, r, suppress, respond, &events).await;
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
        watch_reset(cx, &mut respond, &mut reset, shared, &events);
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
    answer_with(shared, response, respond, &events, ctx).await;
}

/// Notices the client's reset of the stream while its handler runs: the
/// exchange's events close and the reset counts against `pending_resets`
/// until the handler finishes.
fn watch_reset<H>(
    cx: &mut Context<'_>,
    respond: &mut SendResponse<Bytes>,
    reset: &mut bool,
    shared: &Shared<'_, H>,
    events: &StreamHandle,
) {
    if !*reset && respond.poll_reset(cx).is_ready() {
        *reset = true;
        events.close();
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
    events: &StreamHandle,
) {
    let mut fut = pin!(shared.handler.refuse(refusal));
    let mut reset = false;
    let answer = poll_fn(|cx| {
        watch_reset(cx, &mut respond, &mut reset, shared, events);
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
            answer_with(shared, response, respond, events, ctx).await;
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
    /// The grace period is over.
    Grace,
}

/// Writes a response by obligations 3, 4, 7 and 8 of the crate root.
async fn answer_with<H>(
    shared: &Shared<'_, H>,
    response: Response,
    mut respond: SendResponse<Bytes>,
    events: &StreamHandle,
    ctx: Ctx<'_>,
) {
    let limits = shared.config.limits();
    let (head, body, notice) = response.into_parts();
    let mut over = Over::of(shared);
    if poll_fn(|cx| Poll::Ready(over.poll(cx))).await {
        // Cancelled while the handler ran: not answered (§11.5(4)).
        notice.fail(false, 0, SendFailure::Shutdown);
        respond.send_reset(Reason::CANCEL);
        return;
    }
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
        let (stream, mut watch) =
            Stream::new(recv, send, limits.send_buffer as usize, events.clone());
        a.complete(Upgraded::new(stream));
        notice.complete(0);
        // The stream counts as in progress until the upgraded stream ends,
        // and its events reach it until then (obligation 8), a reset by the
        // client among them, whether or not anything is read or written.
        shared.upgraded.set(shared.upgraded.get() + 1);
        poll_fn(|cx| watch.poll(cx, events)).await;
        shared.upgraded.set(shared.upgraded.get() - 1);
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
            if over.poll(cx) {
                return Poll::Ready(Err(Fail::Grace));
            }
            if send.poll_reset(cx).is_ready() {
                return Poll::Ready(Err(Fail::PeerGone));
            }
            pump.poll_next(cx).map(Ok)
        })
        .await;
        match next {
            Err(f) => return failed(&mut send, notice, sent, f, events),
            Ok(Some(Ok(chunk))) => {
                let n = chunk.len() as u64;
                let wrote = write(&mut send, chunk, &mut timer, limits.send_timeout, &mut over);
                if let Err(f) = wrote.await {
                    return failed(&mut send, notice, sent, f, events);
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
        Err(_) => failed(&mut send, notice, sent, Fail::PeerGone, events),
    }
}

fn failed(
    send: &mut SendStream<Bytes>,
    notice: SendNotice,
    sent: u64,
    f: Fail,
    events: &StreamHandle,
) {
    match f {
        Fail::PeerGone => {
            events.close();
            notice.fail(true, sent, SendFailure::PeerGone);
        }
        Fail::Timeout => {
            send.send_reset(Reason::CANCEL);
            notice.fail(true, sent, SendFailure::Timeout);
        }
        Fail::Grace => {
            send.send_reset(Reason::CANCEL);
            notice.fail(true, sent, SendFailure::Shutdown);
        }
    }
}

/// Hands `chunk` to the stream as flow control grants capacity, failing
/// after `send_timeout` without any, or once the grace period is over.
async fn write(
    send: &mut SendStream<Bytes>,
    mut chunk: Bytes,
    timer: &mut Timer,
    send_timeout: std::time::Duration,
    over: &mut Over,
) -> Result<(), Fail> {
    while !chunk.is_empty() {
        send.reserve_capacity(chunk.len());
        let granted = poll_fn(|cx| {
            loop {
                if over.poll(cx) {
                    return Poll::Ready(Err(Fail::Grace));
                }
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
            .field("upgraded", &self.upgraded.get())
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

    fn parts(uri: &str, fields: &[(&str, &str)], protocol: Option<&str>) -> http::request::Parts {
        let mut b = http::Request::builder().method("GET").uri(uri);
        for (n, v) in fields {
            b = b.header(*n, *v);
        }
        let mut req = b.body(()).unwrap();
        if let Some(p) = protocol {
            req.extensions_mut().insert(h2::ext::Protocol::from(p));
        }
        req.into_parts().0
    }

    /// The h2 crate's count of a decoded block (RFC 9113 §6.5.2): each
    /// field, pseudo-header fields included, as name, value and 32 octets.
    fn crate_size(p: &http::request::Parts) -> u64 {
        let f = |name: &str, value: usize| (name.len() + value + 32) as u64;
        let mut n = f(":method", p.method.as_str().len());
        n += p.uri.scheme_str().map_or(0, |s| f(":scheme", s.len()));
        n += p
            .uri
            .path_and_query()
            .map_or(0, |pq| f(":path", pq.as_str().len()));
        n += p
            .uri
            .authority()
            .map_or(0, |a| f(":authority", a.as_str().len()));
        n += p
            .extensions
            .get::<h2::ext::Protocol>()
            .map_or(0, |pr| f(":protocol", pr.as_str().len()));
        n + p
            .headers
            .iter()
            .map(|(k, v)| f(k.as_str(), v.len()))
            .sum::<u64>()
    }

    #[test]
    fn head_size_is_the_size_of_the_same_http1_head() {
        let p = parts("http://example.com/hello?x=1", &[("x-pad", "abc")], None);
        let h1 = "GET /hello?x=1 HTTP/1.1\r\nhost: example.com\r\nx-pad: abc\r\n\r\n";
        assert_eq!(head_size(&p, "GET", "/hello?x=1"), h1.len() as u64);
        // `:protocol` counts as the `upgrade` line HTTP/1.1 would carry.
        let p = parts("http://example.com/ws", &[], Some("websocket"));
        let h1 = "GET /ws HTTP/1.1\r\nhost: example.com\r\nupgrade: websocket\r\n\r\n";
        assert_eq!(head_size(&p, "GET", "/ws"), h1.len() as u64);
    }

    #[test]
    fn the_crumbs_of_a_cookie_are_the_one_line_http1_carries() {
        let crumbs = [("cookie", "a=1"), ("cookie", "b=2"), ("cookie", "c=3")];
        let p = parts(
            "http://example.com/",
            &[&crumbs[..], &[("x", "y")]].concat(),
            None,
        );
        let h1 = "GET / HTTP/1.1\r\nhost: example.com\r\ncookie: a=1; b=2; c=3\r\nx: y\r\n\r\n";
        assert_eq!(head_size(&p, "GET", "/"), h1.len() as u64);
        assert_eq!(field_count(&p), 3, "host, cookie and x");
        assert_eq!(joined_cookie(&p.headers).unwrap(), b"a=1; b=2; c=3");
        // An empty last crumb leaves no white space at the end.
        let p = parts(
            "http://example.com/",
            &[("cookie", "a=1"), ("cookie", "")],
            None,
        );
        assert_eq!(joined_cookie(&p.headers).unwrap(), b"a=1;");
        // A cookie sent whole, and none, are counted as they are and need no
        // joining.
        let one = parts("http://example.com/", &[("cookie", "a=1; b=2")], None);
        assert_eq!(field_count(&one), 2);
        assert_eq!(joined_cookie(&one.headers), None);
        let none = parts("http://example.com/", &[("x", "y")], None);
        assert_eq!(field_count(&none), 2);
        assert_eq!(joined_cookie(&none.headers), None);
    }

    #[test]
    fn authority_counts_as_the_host_line_it_stands_for() {
        let authority = parts("http://example.com/", &[("x", "y")], None);
        assert_eq!(field_count(&authority), 2);
        // `host` in its place, or beside it, is that same field.
        let host = parts("/", &[("host", "example.com"), ("x", "y")], None);
        assert_eq!(field_count(&host), 2);
        let both = parts(
            "http://example.com/",
            &[("host", "example.com"), ("x", "y")],
            None,
        );
        assert_eq!(field_count(&both), 2);
    }

    #[test]
    fn the_ceiling_is_39_424_bytes_by_default_and_saturates() {
        assert_eq!(header_list_ceiling(&ConnectionLimits::default()), 39_424);
        let huge = ConnectionLimits {
            head_bytes: u32::MAX,
            ..ConnectionLimits::default()
        };
        assert_eq!(header_list_ceiling(&huge), u32::MAX);
    }

    #[test]
    fn every_head_within_head_bytes_and_headers_is_below_the_ceiling() {
        // The tightest limits that still admit each head: `head_bytes` its
        // own size and `headers` its own field count, crumbs joined. The h2
        // crate finds a list too large at its limit, so the crate's count
        // must stay below it. Many empty fields, a cookie in as many crumbs
        // as `headers`, and a 64-byte scheme are the worst case.
        let scheme64 = format!("{}://example.com/", "s".repeat(64));
        let empty: Vec<(String, &str)> = (0..300).map(|i| (format!("f{i}"), "")).collect();
        let empty: Vec<(&str, &str)> = empty.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let long = "v".repeat(8000);
        // `n` - 1 one-letter empty fields and `n` empty crumbs: `n` fields to
        // the driver, 2 `n` - 1 to the h2 crate.
        let crumbled = |n: usize| {
            let mut f = vec![("f", ""); n - 1];
            f.extend(vec![("cookie", ""); n]);
            f
        };
        let shapes = [
            parts("http://a/", &[], None),
            parts(&scheme64, &empty, Some("websocket")),
            parts(&scheme64, &empty[..1], None),
            parts(
                "https://example.com/p",
                &[("cookie", &long), ("x", &long)],
                None,
            ),
            parts(&scheme64, &crumbled(1), Some("websocket")),
            parts(&scheme64, &crumbled(2), Some("websocket")),
            parts(&scheme64, &crumbled(300), Some("websocket")),
        ];
        for p in &shapes {
            let target = p.uri.path_and_query().unwrap().as_str();
            let limits = ConnectionLimits {
                head_bytes: head_size(p, "GET", target) as u32,
                headers: field_count(p) as u32,
                ..ConnectionLimits::default()
            };
            let crumbs = p.headers.get_all("cookie").iter().count();
            assert!(crumbs <= limits.headers as usize, "{crumbs} crumbs");
            assert!(
                crate_size(p) < u64::from(header_list_ceiling(&limits)),
                "{} fields: crate {} against ceiling {}",
                p.headers.len(),
                crate_size(p),
                header_list_ceiling(&limits)
            );
        }
    }

    #[test]
    fn no_length_for_a_status_without_a_body() {
        let list = HeaderList::new();
        let mut res = http::Response::new(());
        fields(&mut res, &list, Some(0), true).unwrap();
        assert!(res.headers().get("content-length").is_none());
    }
}
