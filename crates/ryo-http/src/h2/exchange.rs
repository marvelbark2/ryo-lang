//! One HTTP/2 stream: its head checked (step 1 of §12.5), handed to the
//! handler or refused, and the answer written with flow control.

use std::cell::Cell;
use std::future::poll_fn;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;

use super::body::{Gone, Interim, Source, Tunnel};
use super::core::{Closed, Conn, Stream};
use super::frame::Reason;
use super::hpack::Encoder;
use super::request::ReqHead;
use crate::api::{
    Body, ConnectionInfo, Handler, HeadError, HeadParts, HeaderList, Headers, Refusal,
    RefusalCause, Request, RequestHead, Response, ResponseBody, SendFailure, SendNotice, Signals,
    Upgrade, UpgradeOffer, UpgradeProtocol, Upgraded, Version,
};
use crate::limits::{ConnectionConfig, Pump, Timer, check_field, with_date};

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
    fn malformed() -> Refuse {
        Refuse {
            cause: RefusalCause::Malformed,
            headers: true,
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

/// Ends the stream's part in the exchange however the exchange ends.
struct Finish<'s> {
    conn: &'s Conn,
    stream: &'s Stream,
}

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.conn.finish(self.stream);
    }
}

/// Serves one stream to its end.
pub(crate) async fn exchange<H: Handler>(
    shared: &Shared<'_, H>,
    conn: Rc<Conn>,
    stream: Rc<Stream>,
    head: ReqHead,
    signals: Rc<Signals>,
) {
    let _finish = Finish {
        conn: &conn,
        stream: &stream,
    };
    if stream.state().peer_reset.is_some() {
        // Reset by the client before its exchange began: not served.
        return;
    }
    let info = shared.info;
    let config = shared.config;
    let limits = config.limits();
    let method = head.text(head.method).unwrap_or_default();
    let target = head
        .text(head.path)
        .or_else(|| head.text(head.authority))
        .unwrap_or_default();
    let suppress = method == "HEAD";
    let ex = Ex {
        shared,
        conn: &conn,
        stream: &stream,
        signals: &signals,
    };
    let refusal = |cause: RefusalCause| {
        let r = Refusal::new(cause, info, Some(Version::Http2), signals.events());
        if method.is_empty() {
            r
        } else {
            r.with_request(method, target)
        }
    };

    // Past a limit, what was kept of the head is incomplete: the request is
    // refused with its request line only.
    if head.oversized || head.too_many {
        let cause = if head.oversized {
            RefusalCause::HeadTooLarge
        } else {
            RefusalCause::TooManyHeaders
        };
        return ex.refused(refusal(cause), suppress).await;
    }
    let headers = match Headers::from_packed(&head.buf, &head.fields) {
        Ok(h) => h,
        Err(e) => {
            let r = refusal(RefusalCause::Malformed).with_error(HeadError::Header(e));
            return ex.refused(r, suppress).await;
        }
    };

    let checked = (|| {
        if head.method.is_some() && head.text(head.method).is_none() {
            return Err(Refuse::malformed());
        }
        let connect = if method == "CONNECT" {
            // A tunnel, or a protocol other than WebSocket, is unsupported
            // (obligation 1). RFC 8441 §5: the version must be 13.
            match head.text(head.protocol) {
                Some(p) if p.eq_ignore_ascii_case("websocket") => {}
                _ => return Err(Refuse::unsupported()),
            }
            let mut versions = headers.get_all("sec-websocket-version");
            match (versions.next(), versions.next()) {
                (Some(b"13"), None) => {}
                (Some(v), None) if !v.is_empty() && v.iter().all(u8::is_ascii_digit) => {
                    return Err(Refuse::unsupported());
                }
                _ => return Err(Refuse::malformed()),
            }
            Connect::WebSocket
        } else {
            Connect::No
        };
        // `:authority`, or else `Host` (RFC 9113 §8.3.1); a request with
        // neither is malformed. `Host` that contradicts `:authority` is
        // refused by the contract (SFI-13).
        let authority = match head.authority {
            Some(_) => head.text(head.authority).ok_or_else(Refuse::malformed)?,
            None => match headers.get("host").map(std::str::from_utf8) {
                Some(Ok(h)) => h,
                _ => return Err(Refuse::malformed()),
            },
        };
        let full = head.text(head.path).ok_or_else(Refuse::malformed)?;
        let (path, query) = match full.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (full, None),
        };
        let mut head_parts =
            HeadParts::new(method, path, query, Version::Http2, authority, headers);
        if matches!(connect, Connect::WebSocket) {
            head_parts = head_parts.with_upgrade(UpgradeProtocol::WebSocket);
        }
        let request_head =
            RequestHead::new(head_parts, info, config.proxies()).map_err(|e| Refuse {
                cause: RefusalCause::Malformed,
                headers: true,
                error: Some(e),
            })?;
        // A `content-length` that is not one number.
        if head.bad_length {
            return Err(Refuse::malformed());
        }
        Ok((request_head, connect))
    })();
    let (request_head, connect) = match checked {
        Ok(x) => x,
        Err(refuse) => {
            let mut r = refusal(refuse.cause);
            if refuse.headers {
                r = r.with_headers(headers);
            }
            if let Some(e) = refuse.error {
                r = r.with_error(e);
            }
            return ex.refused(r, suppress).await;
        }
    };

    // The body. A WebSocket bootstrap keeps the stream's receiving half for
    // the upgraded stream; its request has no body.
    let (ended, declared) = {
        let s = stream.state();
        (s.is_drained() && s.received == 0, s.declared)
    };
    let mut interim = None;
    let body = if matches!(connect, Connect::WebSocket) || ended {
        Body::empty()
    } else {
        // `100 Continue` goes out on the body's first poll (obligation 2).
        let expects = headers
            .get("expect")
            .is_some_and(|v| v.eq_ignore_ascii_case(b"100-continue"));
        if expects {
            interim = Some(Rc::new(Interim::default()));
        }
        let source = Source::new(
            conn.clone(),
            stream.clone(),
            limits.read_timeout,
            interim.clone(),
        );
        Body::from_source(declared, source)
    };
    let (upgrade, offer) = match connect {
        Connect::WebSocket => {
            let (u, o) = Upgrade::offer(UpgradeProtocol::WebSocket);
            (Some(u), Some(o))
        }
        Connect::No => (None, None),
    };
    let request = match Request::new(request_head, body, signals.events(), upgrade) {
        Ok(r) => r,
        Err(e) => {
            let r = refusal(RefusalCause::Malformed)
                .with_headers(headers)
                .with_error(e);
            return ex.refused(r, suppress).await;
        }
    };

    let mut fut = pin!(shared.handler.serve(request));
    let mut w = Watch::default();
    let answer = poll_fn(|cx| {
        if let Some(i) = &interim
            && i.poll_due(cx)
        {
            let _ = conn.send_head(&stream, 100, false, |_, _| Ok::<(), ()>(()));
        }
        ex.watch(cx, &mut w);
        fut.as_mut().poll(cx)
    })
    .await;
    if let Some(i) = &interim {
        i.close();
    }
    ex.unwatch(w);
    let Some(response) = answer else {
        // Not answered (§11.5(4)): the stream is reset (obligation 5).
        conn.send_reset(&stream, Reason::CANCEL);
        return;
    };
    ex.answer(response, suppress, offer.as_ref()).await;
}

/// One exchange's view of its connection.
struct Ex<'e, 's, H> {
    shared: &'e Shared<'s, H>,
    conn: &'e Rc<Conn>,
    stream: &'e Rc<Stream>,
    signals: &'e Rc<Signals>,
}

/// What an exchange has noticed of its stream's end while its handler runs.
#[derive(Debug, Default, Clone, Copy)]
struct Watch {
    noticed: bool,
    /// A reset by the client, counted against `pending_resets`.
    counted: bool,
}

/// Why writing stopped.
enum Fail {
    PeerGone,
    Timeout,
    Body,
}

impl<H: Handler> Ex<'_, '_, H> {
    /// Notices the end of the stream while its handler runs: the client's
    /// reset, the driver's reset for the client's error, or the
    /// connection's end. The exchange's events close, and a client's reset
    /// counts against `pending_resets` until the handler finishes.
    fn watch(&self, cx: &mut Context<'_>, w: &mut Watch) {
        if !w.noticed && self.conn.poll_gone(self.stream, cx).is_ready() {
            w.noticed = true;
            self.signals.close();
            if self.stream.state().peer_reset.is_some() {
                w.counted = true;
                self.shared.resets.set(self.shared.resets.get() + 1);
            }
        }
    }

    /// The handler has finished: a counted reset no longer counts.
    fn unwatch(&self, w: Watch) {
        if w.counted {
            self.shared
                .resets
                .set(self.shared.resets.get().saturating_sub(1));
        }
    }

    /// Answers a refusal through the handler, on this stream only: the
    /// connection survives.
    async fn refused(&self, refusal: Refusal<'_>, suppress: bool) {
        let mut fut = pin!(self.shared.handler.refuse(refusal));
        let mut w = Watch::default();
        let answer = poll_fn(|cx| {
            self.watch(cx, &mut w);
            fut.as_mut().poll(cx)
        })
        .await;
        self.unwatch(w);
        match answer {
            Some(response) => self.answer(response, suppress, None).await,
            None => self.conn.send_reset(self.stream, Reason::CANCEL),
        }
    }

    /// Writes a response by obligations 3, 4, 7 and 8 of the crate root.
    async fn answer(&self, response: Response, suppress: bool, offer: Option<&UpgradeOffer>) {
        let (conn, stream) = (self.conn, self.stream);
        let limits = self.shared.config.limits();
        let (head, body, notice) = response.into_parts();
        let (body, accepted) = match body {
            ResponseBody::Upgrade(a) => {
                if !offer.is_some_and(|o| o.answers(&a)) {
                    // Answers no offer of this exchange: nothing is written,
                    // and the stream is reset (obligation 8).
                    drop(a);
                    notice.fail(false, 0, SendFailure::Rejected);
                    conn.send_reset(stream, Reason::INTERNAL_ERROR);
                    return;
                }
                (ResponseBody::Empty, Some(a))
            }
            other => (other, None),
        };
        let status = head.status();
        if status.is_informational() && accepted.is_none() {
            // HTTP/2 has no final 1xx.
            notice.fail(false, 0, SendFailure::Rejected);
            conn.send_reset(stream, Reason::INTERNAL_ERROR);
            return;
        }
        // The upgrade's 101 is HTTP/1.1's; an extended CONNECT is accepted
        // with 200 (RFC 8441 §5).
        let code = if accepted.is_some() {
            200
        } else {
            status.code()
        };
        let no_body = status.forbids_body() && accepted.is_none();
        let length = if accepted.is_some() || no_body {
            None
        } else {
            body.len()
        };
        let empty = matches!(body, ResponseBody::Empty) || body.len() == Some(0);
        let eos = accepted.is_none() && (suppress || no_body || empty);
        let written = conn.send_head(stream, code, eos, |enc, out| {
            fields(enc, out, head.headers(), length)
        });
        match written {
            Ok(Ok(())) => {}
            Ok(Err(())) => {
                // A field that fails the output check: nothing is written.
                notice.fail(false, 0, SendFailure::Rejected);
                conn.send_reset(stream, Reason::INTERNAL_ERROR);
                return;
            }
            Err(Closed) => {
                self.signals.close();
                notice.fail(false, 0, SendFailure::PeerGone);
                return;
            }
        }
        drop(head);
        if let Some(a) = accepted {
            let gone = Rc::new(Gone::default());
            let tunnel = Tunnel::new(
                conn.clone(),
                stream.clone(),
                limits.send_buffer as usize,
                self.signals.clone(),
                gone.clone(),
            );
            a.complete(Upgraded::new(tunnel));
            notice.complete(0);
            // The stream counts as in progress until the upgraded stream
            // ends, and its events reach it until then (obligation 8).
            poll_fn(|cx| gone.poll(cx)).await;
            return;
        }
        if eos {
            // `HEAD`: the head alone; the body is dropped unread
            // (obligation 4).
            drop(body);
            notice.complete(0);
            return;
        }
        // A body whose length is known ends with its last DATA frame; any
        // other with an empty one.
        let exact = matches!(
            body,
            ResponseBody::Full(_) | ResponseBody::Vectored(_) | ResponseBody::File(_)
        );
        let mut pump = Pump::new(body, limits.send_buffer as usize);
        let mut timer = Timer::new();
        let mut sent = 0u64;
        loop {
            let next = poll_fn(|cx| {
                if conn.poll_gone(stream, cx).is_ready() {
                    return Poll::Ready(Err(Fail::PeerGone));
                }
                pump.poll_next(cx).map(Ok)
            })
            .await;
            let failure = match next {
                Err(f) => f,
                Ok(Some(Ok(chunk))) => {
                    let n = chunk.len() as u64;
                    if length.is_some_and(|l| sent + n > l) {
                        Fail::Body
                    } else {
                        let last = exact && length == Some(sent + n);
                        match self
                            .write(chunk, last, &mut timer, limits.send_timeout)
                            .await
                        {
                            Ok(()) if last => {
                                notice.complete(sent + n);
                                return;
                            }
                            Ok(()) => {
                                sent += n;
                                continue;
                            }
                            Err(f) => f,
                        }
                    }
                }
                Ok(Some(Err(_))) => Fail::Body,
                Ok(None) if length.is_some_and(|l| sent != l) => Fail::Body,
                Ok(None) => match conn.send_data(stream, Bytes::new(), true) {
                    Ok(()) => {
                        notice.complete(sent);
                        return;
                    }
                    Err(Closed) => Fail::PeerGone,
                },
            };
            return self.failed(notice, sent, failure);
        }
    }

    fn failed(&self, notice: SendNotice, sent: u64, f: Fail) {
        match f {
            Fail::PeerGone => {
                self.signals.close();
                notice.fail(true, sent, SendFailure::PeerGone);
            }
            Fail::Timeout => {
                self.conn.send_reset(self.stream, Reason::CANCEL);
                notice.fail(true, sent, SendFailure::Timeout);
            }
            Fail::Body => {
                // Ended abruptly, or not at the length it announced: the
                // stream is reset (obligation 7).
                self.conn.send_reset(self.stream, Reason::INTERNAL_ERROR);
                notice.fail(true, sent, SendFailure::Body);
            }
        }
    }

    /// Hands `chunk` to the stream as flow control grants capacity, failing
    /// after `send_timeout` without any. `last` ends the stream with it.
    async fn write(
        &self,
        mut chunk: Bytes,
        last: bool,
        timer: &mut Timer,
        send_timeout: std::time::Duration,
    ) -> Result<(), Fail> {
        let (conn, stream) = (self.conn, self.stream);
        while !chunk.is_empty() {
            let granted = poll_fn(|cx| match conn.poll_capacity(stream, cx, chunk.len()) {
                Poll::Ready(Ok(n)) => Poll::Ready(Ok(n)),
                Poll::Ready(Err(Closed)) => Poll::Ready(Err(Fail::PeerGone)),
                Poll::Pending => {
                    if timer.deadline().is_none() {
                        timer.arm(Instant::now() + send_timeout);
                    }
                    if timer.poll_expired(cx).is_ready() {
                        return Poll::Ready(Err(Fail::Timeout));
                    }
                    Poll::Pending
                }
            })
            .await;
            timer.disarm();
            let n = granted?;
            let part = chunk.split_to(n.min(chunk.len()));
            let end = last && chunk.is_empty();
            conn.send_data(stream, part, end)
                .map_err(|Closed| Fail::PeerGone)?;
        }
        Ok(())
    }
}

/// Encodes the response's fields after `:status`, checking each on the way
/// out, with `date` when the handler gave none and `content-length` when
/// the length is known.
fn fields(
    enc: &Encoder,
    out: &mut Vec<u8>,
    list: &HeaderList,
    length: Option<u64>,
) -> Result<(), ()> {
    for (name, value) in list.iter() {
        check_field(name.as_bytes(), value.as_bytes()).map_err(|_| ())?;
        enc.field(out, name.as_bytes(), value.as_bytes());
    }
    if list.get("date").is_none() {
        with_date(|d| enc.field(out, b"date", d));
    }
    if let Some(n) = length {
        let mut digits = [0u8; 20];
        enc.field(out, b"content-length", decimal(n, &mut digits));
    }
    Ok(())
}

/// `n` in decimal, written at the end of `buf`.
fn decimal(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &buf[i..];
        }
    }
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
    use crate::api::{HeaderName, HeaderValue};
    use crate::h2::hpack::Decoder;

    fn decoded(block: &[u8]) -> Vec<(String, String)> {
        let mut d = Decoder::default();
        let mut out = Vec::new();
        d.decode(block, &mut |n, v| {
            out.push((
                String::from_utf8_lossy(n).into_owned(),
                String::from_utf8_lossy(v).into_owned(),
            ));
        })
        .unwrap();
        out
    }

    #[test]
    fn fields_add_date_and_length() {
        let mut list = HeaderList::new();
        list.append(
            HeaderName::new("x-test").unwrap(),
            HeaderValue::new(Bytes::from_static(b"one")).unwrap(),
        )
        .unwrap();
        let mut out = Vec::new();
        fields(&Encoder::default(), &mut out, &list, Some(12)).unwrap();
        let f = decoded(&out);
        assert_eq!(f[0], ("x-test".into(), "one".into()));
        assert_eq!(f[1].0, "date");
        assert_eq!(f[2], ("content-length".into(), "12".into()));
    }

    #[test]
    fn decimal_writes_every_digit() {
        let mut b = [0u8; 20];
        assert_eq!(decimal(0, &mut b), b"0");
        assert_eq!(decimal(1_048_576, &mut b), b"1048576");
        assert_eq!(decimal(u64::MAX, &mut b), b"18446744073709551615");
    }
}
