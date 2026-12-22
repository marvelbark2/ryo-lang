//! Compressed responses by negotiation (T-HT-04, §13.4): gzip, Brotli and
//! Zstandard over a finished [`Response`].
//!
//! [`compress`] takes the response, the request's method and what its
//! `Accept-Encoding` allows ([`AcceptEncoding`]), and gives back the response
//! to send:
//!
//! ```
//! use bytes::Bytes;
//! use ryo_http::api::{HeaderList, HeaderName, HeaderValue, Method, Response, Status};
//! use ryo_http::compress::{AcceptEncoding, compress};
//!
//! let mut headers = HeaderList::new();
//! headers.append(
//!     HeaderName::from_static("content-type"),
//!     HeaderValue::from_static("text/html; charset=utf-8"),
//! )?;
//! let page = Bytes::from("<p>Hello</p>".repeat(1000));
//! let response = Response::full(Status::OK, headers, page)?;
//!
//! let accept = AcceptEncoding::from_fields([&b"gzip, deflate, br"[..]]);
//! let response = compress(response, Method::Get, accept);
//! let coding = response.headers().get("content-encoding").map(|v| v.as_bytes());
//! assert_eq!(coding, Some(&b"gzip"[..]));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # When to call it
//!
//! Last, on a response that is otherwise ready: every field set (its
//! `Content-Type` and `ETag` above all), the body in place, `HEAD` answered
//! with the body `GET` would have. And **before
//! [`Response::watch_send`]**. Changing the body means building the response
//! again, and a response built again has lost the notice of the first one:
//! whoever waits for the delivery is told
//! [`SendOutcome::Abandoned`](crate::api::SendOutcome::Abandoned) although the
//! response is sent. Asking for the notice is the only way to find out that
//! one was asked for, so this function cannot check.
//!
//! # Which responses
//!
//! A response is **left alone**, every field and byte as it was, when no
//! request could have it coded:
//!
//! - its status is 204, 205 or 206, or 101 with an upgrade;
//! - its body is a file range (assets are compressed when they are built, if
//!   at all), or has a known length under [`MIN_LENGTH`];
//! - its `Content-Type` is missing, stated twice, or not one known to shrink:
//!   text, JSON, XML and their `+json`, `+xml` and `+yaml` relatives,
//!   JavaScript, WebAssembly, uncompressed fonts and bitmaps. Images, audio,
//!   video, archives and `application/octet-stream` are not;
//! - it is an event stream (`text/event-stream`);
//! - it has a `Content-Encoding` already, or a digest of its bytes
//!   (`Content-Digest`, `Repr-Digest`, `Digest`, `Content-MD5`);
//! - its `Cache-Control` holds `no-transform`.
//!
//! Every other response is **negotiated**, and shows it whatever comes out:
//! `Vary` names `Accept-Encoding`, and a strong `ETag` becomes weak. That
//! includes the answer to a client that accepts no coding, because a cache
//! must not give it to one that does, or the other way round. Then the body
//! is coded if [`AcceptEncoding::choose`] names a coding, unless the coded
//! form of a short body turns out no shorter.
//!
//! A **304** has no body to code. It gets the `Vary` and the weak `ETag` of
//! the 200 it stands for (RFC 9110 §15.4.5) when the fields it has allow it. A
//! 304 without a `Content-Type` is taken for one of a compressible type. Nor
//! does it say how long the body of its 200 is, or that it is a file, unless
//! it holds an empty range of one itself: a 304 whose 200 is left alone for
//! either reason still gets both. Its tag is then the weak form of the 200's
//! strong one, which a weak comparison takes for the same.
//!
//! # Fields
//!
//! - `Content-Encoding` names the coding; the driver derives the length.
//! - `Vary` is merged: what was there stays, and `*` stays alone.
//! - `ETag`: a strong tag promises the same bytes, and one resource now has up
//!   to four sequences of them (RFC 9110 §8.8.3). The weak form is the same tag
//!   for each of them, so **`If-None-Match` has to be compared weakly**, as
//!   RFC 9110 §13.1.2 says. A suffix for each coding was rejected: the tag the
//!   application computed would come back changed, and every comparison would
//!   have to know the suffixes.
//! - `Accept-Ranges` is removed from a coded response: a range counts the
//!   coded bytes, which exist only once.
//!
//! `HEAD` gets the fields `GET` would, `content-length` included: a short body
//! is coded to know its length.
//!
//! # How a body is coded
//!
//! | Body | Result |
//! |---|---|
//! | Bytes or slices, up to 64 KiB | Coded inside the call into one buffer of its exact size, with a `content-length` |
//! | Bytes or slices, longer | Coded 32 KiB at a time as the connection takes it, length unknown |
//! | A stream | Coded chunk by chunk as the connection takes it, length unknown |
//!
//! Each chunk of a stream is flushed through the encoder and handed on before
//! the stream is asked for the next, so a line of `application/x-ndjson`
//! reaches the client when it is produced. This costs bytes when chunks are
//! small; an application that wants them joined joins them.
//!
//! A stream that fails ends the coded body without its end mark, after
//! everything that came before: the client's decoder sees that it is
//! incomplete, as does its HTTP parser (§16.3(4)). The source is dropped when it
//! ends, fails, or with the response; for `HEAD`, inside the call.
//!
//! # Memory
//!
//! A body being coded as a stream holds its encoder and what is left of one
//! chunk: 0.7 MiB for zstd, 0.4 MiB for gzip, 1.8 MiB for Brotli, however long
//! the body is and however slowly it is read. The encoder is made when the
//! driver first asks for a chunk. A short body holds only its coded bytes.
//! Each worker keeps one zstd and one gzip state for short bodies and the
//! buffer their results are gathered in, 1.3 MiB together at the most, so that
//! coding one with either allocates only the result.
//! Brotli's state cannot be used again and is made for each body. Besides,
//! merging a `Vary` and weakening an `ETag` allocate the new value, and a body
//! coded as a stream allocates the stream, each chunk it gives out, and what
//! wakes it when the thread is first given back.
//!
//! # Time, and the levels
//!
//! Coding runs on the worker thread, which serves other connections as well.
//! One poll codes at most 32 KiB of a stream or a long body. The piece that
//! brings the work to 32 KiB ends the turn (less than 64 KiB, then, whatever
//! the chunks): the thread goes round its other tasks and its sockets once
//! before the coding goes on, whatever else polls the body meanwhile and
//! whether or not its producer made it wait. Each chunk counts for 256 bytes
//! more than it has, because it is flushed: 128 chunks of one byte are 32 KiB
//! of work too. Each body has a turn of its own. The HTTP/2 driver polls all
//! streams of a connection in one task, so a hundred of them, the default
//! limit, take a hundred turns in one round. A short body is coded without a
//! pause.
//!
//! [`compress`] itself cannot wait, so it bounds one call and not a run of
//! them: a hundred requests for pages of 64 KiB, pipelined on one connection
//! or sent as streams of one, were measured to hold the thread for 90 to
//! 170 ms with Brotli. **The web runtime has** to let only a few calls run
//! between two rounds of the worker's runtime, counted over the whole worker.
//! Waiting after each call is enough with HTTP/1.1 only: all streams of an
//! HTTP/2 connection make their call before any of them waits.
//!
//! Measured in one container of a shared machine, where a figure moves by half
//! from run to run; time, and size of the result:
//!
//! | Coding and level | JSON, 16 KiB | HTML, 64 KiB | Slowest text, 64 KiB | Longest poll, 1 MiB of JSON | and of the slowest text |
//! |---|---|---|---|---|---|
//! | zstd, 3 | 78 µs, 5,139 bytes | 129 µs, 10,492 bytes | 0.3 ms | 0.19 ms | 0.31 ms |
//! | gzip, 4 | 106 µs, 5,101 bytes | 542 µs, 10,467 bytes | 1.6 ms | 0.46 ms | 0.82 ms |
//! | Brotli, 4 | 277 µs, 5,019 bytes | 578 µs, 10,422 bytes | 1.6 ms | 0.46 ms | 0.83 ms |
//!
//! The slowest text is the worst of eleven shapes tried for each coding:
//! hexadecimal digits, four letters drawn at random, or three fixed bytes
//! before each random one. Slices cost time of their own when they are very
//! short: 64 KiB in slices of 8 bytes take 0.4 to 0.9 ms, and of one byte
//! about 3 ms.
//!
//! The order between codings a client likes equally is zstd, gzip, Brotli,
//! from these figures. zstd at level 3 is within a few percent of gzip's size
//! and faster on every body measured. Brotli at quality 4 saves another few
//! percent at best, for up to two and a half times gzip's time. At 5 it is 5
//! to 15 percent smaller, for three times gzip's time and more memory still,
//! which a worker shared by many connections cannot give each of them. A
//! client that prefers Brotli gets it.
//!
//! # Secrets
//!
//! The length of a compressed page depends on what repeats in it. If a page
//! holds a secret (a CSRF token, a one-time code) and text that a request can
//! choose (a search term echoed back), whoever can make a browser send such
//! requests and can see how long the encrypted answers are learns the secret
//! piece by piece: a guess that is right makes the page shorter (the BREACH
//! attack). TLS does not hide it.
//!
//! This module cannot tell a secret from other text, and it does not try to
//! hide lengths: random padding only makes the attack take longer. What it
//! does is keep the choice in the web runtime's hands: a response with
//! `Cache-Control: no-transform`, or one passed with [`AcceptEncoding::NONE`],
//! is never compressed, and cookies are not part of the body. **The web
//! runtime has** to give a secret a new form in each response (a token
//! masked with fresh random bytes cannot be guessed piece by piece), and to
//! send a page uncompressed when it holds a secret that cannot be masked
//! next to text from the request.
//!
//! # Other alternatives rejected
//!
//! 1. **A layer around the driver** that compresses whatever passes. The
//!    drivers would need the request's fields when they write, the application
//!    could not opt out per response, and the `ETag` and `Vary` would change
//!    after the web runtime had compared them.
//! 2. **An error (406) when nothing is acceptable.** RFC 9110 §12.5.3 allows
//!    ignoring the field, and a client that sends `identity;q=0` by mistake is
//!    better served by a page than by an error.
//! 3. **Reading the good members of a malformed field.** A broken member may
//!    be the one that excludes a coding.
//! 4. **Compressing every type but a list of exceptions.** A new image format
//!    would be compressed twice until someone notices.
//! 5. **A thread pool for the coding.** The response forms are not `Send` by
//!    contract, and a body handed to another thread and back costs a wake-up on
//!    each side, for less than a millisecond of work as a rule and one to three
//!    at the worst.
//! 6. **Joining small chunks of a stream** for a better ratio: it holds back an
//!    item that is ready.

mod accept;
mod encoder;
mod fields;
mod stream;

use std::mem;

use bytes::Bytes;

pub use accept::{AcceptEncoding, Coding};

use crate::api::{BodyStream, Method, Response, ResponseBody, Status};
use fields::Media;
use stream::{Coded, Source, Unsent};

/// The shortest body worth coding, in bytes. A shorter one saves nothing a
/// client would notice: with its head it fits one network packet either way.
pub const MIN_LENGTH: u64 = 1024;

/// The longest body coded inside the call.
const WHOLE: u64 = 64 * 1024;

const PARTIAL_CONTENT: u16 = 206;

/// Compresses `response` if its kind, its fields and `accept` allow it, and
/// sets the fields that go with the decision.
///
/// The page of [this module](self) says which responses are left alone, what
/// changes in the others, and what has to have happened before the call. In
/// short: call it last, and before [`Response::watch_send`]. It never fails;
/// a body that cannot be coded is sent as it is.
///
/// `method` is the request's: for [`Method::Head`] a stream is dropped here,
/// since nobody will read it.
pub fn compress(mut response: Response, method: Method, accept: AcceptEncoding) -> Response {
    if !is_negotiable(&response) {
        return response;
    }
    fields::mark_negotiated(response.headers_mut());
    if response.status() == Status::NOT_MODIFIED {
        return response;
    }
    let Some(coding) = accept.choose() else {
        return response;
    };
    match response.body() {
        ResponseBody::Full(bytes) if bytes.len() as u64 <= WHOLE => {
            let coded = encoder::whole(coding, [&bytes[..]].into_iter(), bytes.len());
            with_whole(response, coding, coded)
        }
        ResponseBody::Vectored(v) if v.len() <= WHOLE => {
            let parts = v.slices().iter().map(|slice| &slice[..]);
            let coded = encoder::whole(coding, parts, v.len() as usize);
            with_whole(response, coding, coded)
        }
        ResponseBody::Full(_) | ResponseBody::Vectored(_) | ResponseBody::Stream(_) => {
            replace_body(response, coding, |body| {
                let source = match body {
                    ResponseBody::Full(bytes) => Source::Slices(vec![bytes].into_iter()),
                    ResponseBody::Vectored(v) => Source::Slices(v.into_slices().into_iter()),
                    ResponseBody::Stream(stream) => Source::Stream(stream),
                    _ => Source::Ended,
                };
                ResponseBody::Stream(if method == Method::Head {
                    BodyStream::new(Unsent)
                } else {
                    BodyStream::new(Coded::new(coding, source))
                })
            })
        }
        _ => response,
    }
}

/// Whether some request could have this response coded.
fn is_negotiable(response: &Response) -> bool {
    let status = response.status();
    let not_modified = status == Status::NOT_MODIFIED;
    let body = match response.body() {
        ResponseBody::File(_) | ResponseBody::Upgrade(_) => false,
        // A 304 stands for a 200 whose body is not known here, whatever form
        // its own empty body has.
        _ if not_modified => true,
        ResponseBody::Empty => false,
        ResponseBody::Full(_) | ResponseBody::Vectored(_) | ResponseBody::Stream(_) => {
            response.body().len().is_none_or(|len| len >= MIN_LENGTH)
        }
    };
    let media = match fields::media(response.headers()) {
        Media::Compressible => true,
        Media::Unstated => not_modified,
        Media::Other => false,
    };
    body && media && status.code() != PARTIAL_CONTENT && fields::allow_coding(response.headers())
}

fn with_whole(response: Response, coding: Coding, coded: Option<Bytes>) -> Response {
    match coded {
        Some(coded) => replace_body(response, coding, |_| ResponseBody::Full(coded)),
        None => response,
    }
}

/// Rebuilds `response` around another body, which is how the notice of
/// `watch_send` is lost: the contract has no way to change a body in place.
fn replace_body(
    mut response: Response,
    coding: Coding,
    body: impl FnOnce(ResponseBody) -> ResponseBody,
) -> Response {
    let mut headers = mem::take(response.headers_mut());
    fields::mark_coded(&mut headers, coding);
    let (head, old, _notice) = response.into_parts();
    Response::new(head.status(), headers, body(old))
        .expect("the status carried a body before and carries one now")
}
