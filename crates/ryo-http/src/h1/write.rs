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

use bytes::Bytes;
use tokio::io::AsyncWrite;

use crate::api::{HeaderList, Status};
use crate::limits::{FieldError, check_field, with_date};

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
fn chunk_line(len: usize) -> ([u8; 18], usize) {
    let mut line = [0u8; 18];
    let digits = (usize::BITS - len.leading_zeros()).div_ceil(4).max(1) as usize;
    for (i, slot) in line[..digits].iter_mut().enumerate() {
        let nibble = (len >> (4 * (digits - 1 - i))) & 0xf;
        *slot = b"0123456789abcdef"[nibble];
    }
    line[digits] = b'\r';
    line[digits + 1] = b'\n';
    (line, digits + 2)
}

/// Bytes being written: up to three parts, written in order with vectored
/// writes and resumed after a partial one.
#[derive(Debug, Default)]
pub(crate) struct Out {
    /// A short prefix kept inline (a chunk-size line).
    pre: [u8; 18],
    pre_len: usize,
    /// The head, or a chunk.
    mid: Bytes,
    /// A constant suffix (a chunk's CRLF, or the last chunk).
    post: &'static [u8],
    /// Bytes of the three parts already written.
    done: usize,
}

impl Out {
    /// Nothing to write.
    pub(crate) fn new() -> Out {
        Out::default()
    }

    /// Whether everything has been written.
    pub(crate) fn is_empty(&self) -> bool {
        self.done == self.pre_len + self.mid.len() + self.post.len()
    }

    /// Writes `bytes` next.
    pub(crate) fn bytes(&mut self, bytes: Bytes) {
        debug_assert!(self.is_empty());
        *self = Out {
            mid: bytes,
            ..Out::default()
        };
    }

    /// Writes `chunk` in the chunked coding next.
    pub(crate) fn chunk(&mut self, chunk: Bytes) {
        debug_assert!(self.is_empty());
        let (pre, pre_len) = chunk_line(chunk.len());
        *self = Out {
            pre,
            pre_len,
            mid: chunk,
            post: b"\r\n",
            done: 0,
        };
    }

    /// Writes the last chunk and the empty trailer section next.
    pub(crate) fn last_chunk(&mut self) {
        debug_assert!(self.is_empty());
        *self = Out {
            post: b"0\r\n\r\n",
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
        let pre = &self.pre[..self.pre_len];
        let parts: [&[u8]; 3] = [pre, &self.mid, self.post];
        let mut skip = self.done;
        let mut slices = [IoSlice::new(&[]); 3];
        let mut n = 0;
        for part in parts {
            if skip >= part.len() {
                skip -= part.len();
                continue;
            }
            slices[n] = IoSlice::new(&part[skip..]);
            skip = 0;
            n += 1;
        }
        let written = if io.is_write_vectored() {
            ready!(Pin::new(&mut *io).poll_write_vectored(cx, &slices[..n]))?
        } else {
            ready!(Pin::new(&mut *io).poll_write(cx, &slices[0]))?
        };
        if written == 0 {
            return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
        }
        self.done += written;
        if self.is_empty() {
            // Release the chunk now, not when the next one is queued.
            self.mid = Bytes::new();
            self.pre_len = 0;
            self.post = b"";
            self.done = 0;
        }
        Poll::Ready(Ok(written))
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
