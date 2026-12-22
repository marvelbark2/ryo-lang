//! Writing an HTTP/1.1 response: the head, with the framing the driver
//! derives (RFC 9112 §6), and the body, raw or in the chunked coding.
//!
//! Every field name and value is checked again as it is written
//! ([`check_field`]): no octet that could end a line or a field reaches the
//! wire, whatever built the head. A head that fails the check is not written
//! at all.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use smallvec::SmallVec;
use tokio::io::AsyncWrite;

use crate::api::{HeaderList, Status};
use crate::limits::{FieldError, check_field, with_date};

/// A response body of at most this many bytes that is all there is copied
/// after its head, so that both leave as one buffer.
const COALESCE: usize = 4 * 1024;

/// The most slices offered to one write: what Linux, macOS and the BSDs take
/// in one call (`IOV_MAX`).
const MOST_SLICES: usize = 1024;

/// The most bytes offered to one write. macOS refuses a vectored write of
/// 2 GiB or more as a whole instead of taking a part of it.
const MOST_BYTES: usize = 1 << 30;

/// Slices offered to one write without allocating the list of them.
const INLINE_SLICES: usize = 64;

/// The bytes of a chunk-size line at most: 16 digits and CRLF.
const CHUNK_LINE: usize = 18;

/// How the body of a response is delimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    /// No body follows the head (1xx, 204, 304, or the answer to `HEAD`
    /// whose length is unknown).
    None,
    /// `content-length`.
    Length(u64),
    /// `transfer-encoding: chunked`.
    Chunked,
    /// Delimited by closing the connection (an HTTP/1.0 client, a body of
    /// unknown length).
    Close,
}

/// What the head says besides the application's fields.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plan {
    pub(crate) status: Status,
    pub(crate) framing: Framing,
    /// `connection: close`.
    pub(crate) close: bool,
    /// `connection: keep-alive`, for an HTTP/1.0 client that asked for it.
    pub(crate) keep_alive: bool,
}

/// The reason phrase of a status (RFC 9110 §15); empty for one this list
/// does not name, which RFC 9112 §4 allows.
fn reason(code: u16) -> &'static [u8] {
    match code {
        100 => b"Continue",
        101 => b"Switching Protocols",
        200 => b"OK",
        201 => b"Created",
        202 => b"Accepted",
        203 => b"Non-Authoritative Information",
        204 => b"No Content",
        205 => b"Reset Content",
        206 => b"Partial Content",
        300 => b"Multiple Choices",
        301 => b"Moved Permanently",
        302 => b"Found",
        303 => b"See Other",
        304 => b"Not Modified",
        307 => b"Temporary Redirect",
        308 => b"Permanent Redirect",
        400 => b"Bad Request",
        401 => b"Unauthorized",
        403 => b"Forbidden",
        404 => b"Not Found",
        405 => b"Method Not Allowed",
        406 => b"Not Acceptable",
        408 => b"Request Timeout",
        409 => b"Conflict",
        410 => b"Gone",
        411 => b"Length Required",
        412 => b"Precondition Failed",
        413 => b"Content Too Large",
        414 => b"URI Too Long",
        415 => b"Unsupported Media Type",
        416 => b"Range Not Satisfiable",
        417 => b"Expectation Failed",
        421 => b"Misdirected Request",
        422 => b"Unprocessable Content",
        426 => b"Upgrade Required",
        428 => b"Precondition Required",
        429 => b"Too Many Requests",
        431 => b"Request Header Fields Too Large",
        500 => b"Internal Server Error",
        501 => b"Not Implemented",
        502 => b"Bad Gateway",
        503 => b"Service Unavailable",
        504 => b"Gateway Timeout",
        505 => b"HTTP Version Not Supported",
        _ => b"",
    }
}

fn status_line(buf: &mut Vec<u8>, status: Status) {
    let code = status.code();
    buf.extend_from_slice(b"HTTP/1.1 ");
    buf.extend_from_slice(&[
        b'0' + (code / 100) as u8,
        b'0' + (code / 10 % 10) as u8,
        b'0' + (code % 10) as u8,
        b' ',
    ]);
    buf.extend_from_slice(reason(code));
    buf.extend_from_slice(b"\r\n");
}

/// Appends one field line after checking it.
fn field(buf: &mut Vec<u8>, name: &[u8], value: &[u8]) -> Result<(), FieldError> {
    check_field(name, value)?;
    buf.extend_from_slice(name);
    buf.extend_from_slice(b": ");
    buf.extend_from_slice(value);
    buf.extend_from_slice(b"\r\n");
    Ok(())
}

fn decimal(n: u64) -> ([u8; 20], usize) {
    let mut digits = [0u8; 20];
    let mut i = digits.len();
    let mut n = n;
    loop {
        i -= 1;
        digits[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    let len = digits.len() - i;
    digits.copy_within(i.., 0);
    (digits, len)
}

/// Serialises a response head into `buf`: the status line, `extra` fields
/// (the protocol's own, written first), the application's fields, `date`
/// when the application gave none, the framing and the connection's fate.
/// On failure `buf` is left as it was.
pub(crate) fn head(
    buf: &mut Vec<u8>,
    plan: &Plan,
    extra: &[(&[u8], &[u8])],
    headers: &HeaderList,
) -> Result<(), FieldError> {
    let start = buf.len();
    let r = head_inner(buf, plan, extra, headers);
    if r.is_err() {
        buf.truncate(start);
    }
    r
}

fn head_inner(
    buf: &mut Vec<u8>,
    plan: &Plan,
    extra: &[(&[u8], &[u8])],
    headers: &HeaderList,
) -> Result<(), FieldError> {
    status_line(buf, plan.status);
    for (name, value) in extra {
        field(buf, name, value)?;
    }
    for (name, value) in headers.iter() {
        field(buf, name.as_bytes(), value.as_bytes())?;
    }
    if headers.get("date").is_none() {
        with_date(|date| field(buf, b"date", date))?;
    }
    match plan.framing {
        Framing::Length(n) => {
            let (digits, len) = decimal(n);
            field(buf, b"content-length", &digits[..len])?;
        }
        Framing::Chunked => field(buf, b"transfer-encoding", b"chunked")?,
        Framing::None | Framing::Close => {}
    }
    if plan.close {
        field(buf, b"connection", b"close")?;
    } else if plan.keep_alive {
        field(buf, b"connection", b"keep-alive")?;
    }
    buf.extend_from_slice(b"\r\n");
    Ok(())
}

/// A chunk-size line for `len` bytes: hexadecimal digits and CRLF.
fn chunk_line(len: usize) -> ([u8; CHUNK_LINE], usize) {
    let mut line = [0u8; CHUNK_LINE];
    let digits = (usize::BITS - len.leading_zeros()).div_ceil(4).max(1) as usize;
    for (i, slot) in line[..digits].iter_mut().enumerate() {
        let nibble = (len >> (4 * (digits - 1 - i))) & 0xf;
        *slot = b"0123456789abcdef"[nibble];
    }
    line[digits] = b'\r';
    line[digits + 1] = b'\n';
    (line, digits + 2)
}

/// Bytes being written: a front part, slices of a body, and a constant end,
/// one after another. Each write is offered as much of them as one call of
/// the system takes, and what it accepted is passed over, a slice being
/// released as soon as it is out.
#[derive(Debug, Default)]
pub(crate) struct Out {
    /// A response head, with a short body copied after it, or a chunk-size
    /// line, which fits inline.
    front: SmallVec<[u8; CHUNK_LINE]>,
    /// Bytes of `front` written.
    front_at: usize,
    /// What is left of the body's slice being written.
    slice: Bytes,
    /// The body's slices after it.
    more: std::vec::IntoIter<Bytes>,
    /// What is left of a constant end: a chunk's CRLF, or the last chunk.
    end: &'static [u8],
    /// Bytes in front of the body's first.
    before: u64,
    /// Bytes of the body.
    body: u64,
    /// Bytes in all.
    total: u64,
    /// Bytes written.
    written: u64,
}

impl Out {
    /// Nothing to write.
    pub(crate) fn new() -> Out {
        Out::default()
    }

    /// Whether everything has been written.
    pub(crate) fn is_empty(&self) -> bool {
        self.written == self.total
    }

    /// Whether the head, or whatever else goes in front of the body, has
    /// been written whole.
    pub(crate) fn head_sent(&self) -> bool {
        self.written >= self.before
    }

    /// How many bytes of the body have been written.
    pub(crate) fn body_sent(&self) -> u64 {
        self.written.saturating_sub(self.before).min(self.body)
    }

    /// Writes a response's `head` next and, behind it, the slices of its
    /// body: `first`, then `more`.
    pub(crate) fn response(&mut self, mut head: Vec<u8>, first: Bytes, more: Vec<Bytes>) {
        debug_assert!(self.is_empty());
        let before = head.len() as u64;
        let slices = || std::iter::once(&first).chain(&more);
        let body: u64 = slices().map(|s| s.len() as u64).sum();
        let mut out = Out {
            before,
            body,
            total: before + body,
            ..Out::default()
        };
        if body <= COALESCE as u64 {
            head.reserve_exact(body as usize);
            slices().for_each(|s| head.extend_from_slice(s));
        } else {
            out.slice = first;
            out.more = more.into_iter();
        }
        out.front = SmallVec::from_vec(head);
        *self = out;
    }

    /// Writes `bytes` next.
    pub(crate) fn bytes(&mut self, bytes: Bytes) {
        debug_assert!(self.is_empty());
        let body = bytes.len() as u64;
        *self = Out {
            slice: bytes,
            body,
            total: body,
            ..Out::default()
        };
    }

    /// Writes `chunk` in the chunked coding next.
    pub(crate) fn chunk(&mut self, chunk: Bytes) {
        debug_assert!(self.is_empty());
        const END: &[u8] = b"\r\n";
        let (line, len) = chunk_line(chunk.len());
        let (before, body) = (len as u64, chunk.len() as u64);
        *self = Out {
            front: SmallVec::from_buf_and_len(line, len),
            slice: chunk,
            end: END,
            before,
            body,
            total: before + body + END.len() as u64,
            ..Out::default()
        };
    }

    /// Writes the last chunk and the empty trailer section next.
    pub(crate) fn last_chunk(&mut self) {
        debug_assert!(self.is_empty());
        const LAST: &[u8] = b"0\r\n\r\n";
        *self = Out {
            end: LAST,
            total: LAST.len() as u64,
            ..Out::default()
        };
    }

    /// Writes what is left; `Ready(Ok(n))` after each write of `n > 0`
    /// bytes, so that the caller sees progress, and `Ready(Ok(0))` once
    /// everything is written.
    pub(crate) fn poll_write<IO: AsyncWrite + Unpin>(
        &mut self,
        io: &mut IO,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<usize>> {
        if self.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let io = Pin::new(io);
        let written = if io.is_write_vectored() {
            ready!(io.poll_write_vectored(cx, &self.left(MOST_SLICES)))?
        } else {
            ready!(io.poll_write(cx, &self.left(1)[0]))?
        };
        if written == 0 {
            return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
        }
        self.advance(written);
        Poll::Ready(Ok(written))
    }

    /// The next bytes to write, in at most `most` slices, none empty.
    fn left(&self, most: usize) -> SmallVec<[IoSlice<'_>; INLINE_SLICES]> {
        let more = self.more.as_slice();
        let mut slices = SmallVec::with_capacity(most.min(more.len() + 3));
        let mut room = MOST_BYTES;
        let parts = [&self.front[self.front_at..], &self.slice[..]]
            .into_iter()
            .chain(more.iter().map(|slice| &slice[..]))
            .chain([self.end]);
        for part in parts {
            if slices.len() == most || room == 0 {
                break;
            }
            let part = &part[..part.len().min(room)];
            if !part.is_empty() {
                room -= part.len();
                slices.push(IoSlice::new(part));
            }
        }
        slices
    }

    /// Passes over `n` bytes that have been written.
    fn advance(&mut self, mut n: usize) {
        self.written += n as u64;
        let of_front = n.min(self.front.len() - self.front_at);
        self.front_at += of_front;
        n -= of_front;
        if self.front_at == self.front.len() {
            // The client may take the body for a long time yet.
            self.front = SmallVec::new();
            self.front_at = 0;
        }
        while n >= self.slice.len() {
            n -= self.slice.len();
            match self.more.next() {
                Some(next) => self.slice = next,
                None => {
                    self.slice = Bytes::new();
                    break;
                }
            }
        }
        if self.slice.is_empty() {
            self.end = &self.end[n..];
        } else {
            self.slice.advance(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HeaderName, HeaderValue};

    fn plan(status: u16, framing: Framing, close: bool) -> Plan {
        Plan {
            status: Status::new(status).unwrap(),
            framing,
            close,
            keep_alive: false,
        }
    }

    fn text(buf: &[u8]) -> String {
        String::from_utf8(buf.to_vec()).unwrap()
    }

    #[test]
    fn heads_carry_the_derived_framing() {
        let mut headers = HeaderList::new();
        headers
            .append(
                HeaderName::from_static("content-type"),
                HeaderValue::from_static("text/plain"),
            )
            .unwrap();
        let mut buf = Vec::new();
        head(
            &mut buf,
            &plan(200, Framing::Length(10), false),
            &[],
            &headers,
        )
        .unwrap();
        let t = text(&buf);
        assert!(t.starts_with("HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ndate: "));
        assert!(t.ends_with("GMT\r\ncontent-length: 10\r\n\r\n"), "{t}");

        let mut buf = Vec::new();
        head(
            &mut buf,
            &plan(431, Framing::Chunked, true),
            &[],
            &HeaderList::new(),
        )
        .unwrap();
        let t = text(&buf);
        assert!(t.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"));
        assert!(t.ends_with("transfer-encoding: chunked\r\nconnection: close\r\n\r\n"));

        let mut buf = Vec::new();
        head(
            &mut buf,
            &plan(299, Framing::None, false),
            &[],
            &HeaderList::new(),
        )
        .unwrap();
        assert!(text(&buf).starts_with("HTTP/1.1 299 \r\n"));
    }

    #[test]
    fn a_date_given_by_the_application_is_kept() {
        let mut headers = HeaderList::new();
        headers
            .append(
                HeaderName::from_static("date"),
                HeaderValue::from_static("Sun, 06 Nov 1994 08:49:37 GMT"),
            )
            .unwrap();
        let mut buf = Vec::new();
        head(&mut buf, &plan(204, Framing::None, false), &[], &headers).unwrap();
        assert_eq!(
            text(&buf),
            "HTTP/1.1 204 No Content\r\ndate: Sun, 06 Nov 1994 08:49:37 GMT\r\n\r\n"
        );
    }

    #[test]
    fn a_field_that_fails_the_output_check_writes_nothing() {
        let mut buf = b"kept".to_vec();
        let bad: &[(&[u8], &[u8])] = &[(b"x-a", b"line\r\nbreak")];
        assert_eq!(
            head(
                &mut buf,
                &plan(200, Framing::None, false),
                bad,
                &HeaderList::new()
            ),
            Err(FieldError::Value)
        );
        assert_eq!(buf, b"kept");
        let bad: &[(&[u8], &[u8])] = &[(b"X-Upper", b"v")];
        assert_eq!(
            head(
                &mut buf,
                &plan(200, Framing::None, false),
                bad,
                &HeaderList::new()
            ),
            Err(FieldError::Name)
        );
        assert_eq!(buf, b"kept");
    }

    #[test]
    fn numbers_on_the_wire() {
        for (n, s) in [
            (0u64, "0"),
            (7, "7"),
            (10, "10"),
            (u64::MAX, "18446744073709551615"),
        ] {
            let (d, len) = decimal(n);
            assert_eq!(&d[..len], s.as_bytes());
        }
        for (n, s) in [
            (0usize, "0\r\n"),
            (1, "1\r\n"),
            (15, "f\r\n"),
            (16, "10\r\n"),
            (65536, "10000\r\n"),
        ] {
            let (l, len) = chunk_line(n);
            assert_eq!(&l[..len], s.as_bytes());
        }
    }
}
