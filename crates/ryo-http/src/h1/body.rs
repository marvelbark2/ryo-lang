//! The request body of HTTP/1.1: a count of bytes (`Content-Length`) or the
//! chunked coding (RFC 9112 §6 and §7.1), decoded in the connection's read
//! buffer and handed out as slices of it.
//!
//! The decoder is shared by two readers: the handler's [`Source`], which
//! reads only when polled, and the connection, which discards what the
//! handler left unread after the response (at most `unread_drain` bytes).
//! A chunk-size line, the chunk data's line end and the trailer section are
//! checked as they pass; trailer fields are discarded, as the contract has
//! no place for them.

use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};

use super::io::{Party, Shared, Wire, with_wire};
use super::parse::is_tchar;
use crate::api::{BodyError, BodySource};
use crate::limits::{BODY_READ, CHUNK_LINE_MAX, Timer};

/// Where the decoder is in the body of the current exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyState {
    /// The request has no body (or no exchange is in progress).
    None,
    /// `Content-Length`: this many bytes remain.
    Length(u64),
    /// The chunked coding.
    Chunked(Chunked),
    /// The body was read to its end.
    Done,
    /// The body's framing is broken, the client went away, or it stopped
    /// sending: the connection cannot be reused.
    Failed,
}

/// Where the chunked decoder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chunked {
    /// Before a chunk-size line.
    Size,
    /// In a chunk's data: this many bytes remain.
    Data(u64),
    /// After a chunk's data, before its CRLF.
    DataEnd,
    /// In the trailer section: bytes and lines seen so far.
    Trailers { bytes: usize, lines: u32 },
}

impl BodyState {
    /// Whether bytes of this body may still be on the connection.
    pub(crate) fn is_pending(self) -> bool {
        matches!(self, BodyState::Length(_) | BodyState::Chunked(_))
    }
}

/// The value of a chunk-size line (without its CRLF): `1*HEXDIG`, then
/// optional chunk extensions, which are checked against their grammar and
/// ignored (RFC 9112 §7.1.1). The grammar is held exactly, so that this
/// server never reads a chunk boundary where a stricter peer would not:
/// white space only before a `;` or around `=`, never at the end; a name
/// that is a token; a value that is a token or a terminated quoted string.
pub(crate) fn chunk_size(line: &[u8]) -> Option<u64> {
    let digits = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if digits == 0 {
        return None;
    }
    let mut size: u64 = 0;
    for &b in &line[..digits] {
        let d = (b as char).to_digit(16)?;
        size = size.checked_mul(16)?.checked_add(u64::from(d))?;
    }
    chunk_ext_ok(&line[digits..]).then_some(size)
}

/// `*( BWS ";" BWS chunk-ext-name [ BWS "=" BWS chunk-ext-val ] )`, where a
/// name is a token and a value a token or a quoted string (RFC 9112
/// §7.1.1, RFC 9110 §5.6.2 and §5.6.4).
fn chunk_ext_ok(mut rest: &[u8]) -> bool {
    let bws = |s: &[u8]| -> usize { s.iter().take_while(|&&b| b == b' ' || b == b'\t').count() };
    let token = |s: &[u8]| -> usize { s.iter().take_while(|&&b| is_tchar(b)).count() };
    while !rest.is_empty() {
        let s = &rest[bws(rest)..];
        let Some(s) = s.strip_prefix(b";") else {
            return false;
        };
        let s = &s[bws(s)..];
        let name = token(s);
        if name == 0 {
            return false;
        }
        rest = &s[name..];
        let after = &rest[bws(rest)..];
        if let Some(v) = after.strip_prefix(b"=") {
            let v = &v[bws(v)..];
            let value = if v.first() == Some(&b'"') {
                quoted_len(v)
            } else {
                token(v)
            };
            if value == 0 {
                return false;
            }
            rest = &v[value..];
        }
    }
    true
}

/// The length of the quoted string at the start of `s` (RFC 9110 §5.6.4),
/// closing quote included; 0 when it is malformed or not terminated.
fn quoted_len(s: &[u8]) -> usize {
    let qdtext = |b: u8| matches!(b, b'\t' | b' ' | 0x21 | 0x23..=0x5b | 0x5d..=0x7e | 0x80..);
    let pairable = |b: u8| matches!(b, b'\t' | b' ' | 0x21..=0x7e | 0x80..);
    let mut i = 1;
    while let Some(&b) = s.get(i) {
        match b {
            b'"' => return i + 1,
            b'\\' if s.get(i + 1).is_some_and(|&n| pairable(n)) => i += 2,
            b if qdtext(b) => i += 1,
            _ => return 0,
        }
    }
    0
}

/// A trailer field line (without its CRLF): a name, a colon, a value, no
/// line folding.
fn trailer_line_ok(line: &[u8]) -> bool {
    let Some(colon) = memchr::memchr(b':', line) else {
        return false;
    };
    colon > 0
        && !matches!(line[0], b' ' | b'\t')
        && !matches!(line[colon - 1], b' ' | b'\t')
        && line[colon + 1..]
            .iter()
            .all(|&b| b == b'\t' || (0x20..0x7f).contains(&b) || b >= 0x80)
}

/// The first CRLF-terminated line of `buf`: `Ok(Some(len))` with the
/// line's length (without CRLF), `Ok(None)` when it has not arrived yet,
/// `Err` for a bare LF or a line longer than `max`.
fn line(buf: &[u8], max: usize) -> Result<Option<usize>, BodyError> {
    match memchr::memchr(b'\n', buf) {
        Some(i) if i > 0 && buf[i - 1] == b'\r' && i - 1 <= max => Ok(Some(i - 1)),
        Some(_) => Err(BodyError::Malformed),
        None if buf.len() > max + 1 => Err(BodyError::Malformed),
        None => Ok(None),
    }
}

impl<IO: AsyncRead + Unpin> Wire<IO> {
    /// The next piece of the current body, read for `party`: a chunk (a
    /// slice of the read buffer), the end, or the failure. Reads from the
    /// socket only when the buffer holds nothing to decode.
    pub(crate) fn poll_body(
        &mut self,
        party: Party,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, BodyError>>> {
        loop {
            match self.decode() {
                Step::Chunk(n) => return Poll::Ready(Some(Ok(self.take(n)))),
                Step::End => return Poll::Ready(None),
                Step::Fail(e) => {
                    self.body = BodyState::Failed;
                    return Poll::Ready(Some(Err(e)));
                }
                Step::Again => continue,
                Step::More(want) => {
                    match self.poll_fill(party, cx, want.min(BODY_READ), BODY_READ) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Ok(0)) | Poll::Ready(Err(_)) => {
                            self.body = BodyState::Failed;
                            return Poll::Ready(Some(Err(BodyError::Incomplete)));
                        }
                        Poll::Ready(Ok(_)) => continue,
                    }
                }
            }
        }
    }

    /// One step of the decoder over what is buffered.
    fn decode(&mut self) -> Step {
        let buf = &self.rbuf[..];
        match self.body {
            BodyState::None | BodyState::Done => Step::End,
            BodyState::Failed => Step::Fail(BodyError::Incomplete),
            BodyState::Length(0) => {
                self.body = BodyState::Done;
                Step::End
            }
            BodyState::Length(remaining) => {
                if buf.is_empty() {
                    return Step::More(usize::try_from(remaining).unwrap_or(usize::MAX));
                }
                let n = usize::try_from(remaining).map_or(buf.len(), |r| r.min(buf.len()));
                self.body = BodyState::Length(remaining - n as u64);
                Step::Chunk(n)
            }
            BodyState::Chunked(Chunked::Size) => match line(buf, CHUNK_LINE_MAX) {
                Err(e) => Step::Fail(e),
                Ok(None) => Step::More(BODY_READ),
                Ok(Some(len)) => match chunk_size(&buf[..len]) {
                    None => Step::Fail(BodyError::Malformed),
                    Some(size) => {
                        self.discard(len + 2);
                        self.body = BodyState::Chunked(if size == 0 {
                            Chunked::Trailers { bytes: 0, lines: 0 }
                        } else {
                            Chunked::Data(size)
                        });
                        Step::Again
                    }
                },
            },
            BodyState::Chunked(Chunked::Data(remaining)) => {
                if buf.is_empty() {
                    return Step::More(usize::try_from(remaining).unwrap_or(usize::MAX));
                }
                let n = usize::try_from(remaining).map_or(buf.len(), |r| r.min(buf.len()));
                let left = remaining - n as u64;
                self.body = BodyState::Chunked(if left == 0 {
                    Chunked::DataEnd
                } else {
                    Chunked::Data(left)
                });
                Step::Chunk(n)
            }
            BodyState::Chunked(Chunked::DataEnd) => match buf {
                [b'\r', b'\n', ..] => {
                    self.discard(2);
                    self.body = BodyState::Chunked(Chunked::Size);
                    Step::Again
                }
                [] | [b'\r'] => Step::More(2),
                _ => Step::Fail(BodyError::Malformed),
            },
            BodyState::Chunked(Chunked::Trailers { bytes, lines }) => {
                let room = self.trailer_bytes.saturating_sub(bytes);
                match line(buf, room.min(CHUNK_LINE_MAX)) {
                    Err(e) => Step::Fail(e),
                    Ok(None) => Step::More(BODY_READ),
                    Ok(Some(0)) => {
                        self.discard(2);
                        self.body = BodyState::Done;
                        Step::End
                    }
                    Ok(Some(len)) => {
                        if lines >= self.trailer_fields || !trailer_line_ok(&buf[..len]) {
                            return Step::Fail(BodyError::Malformed);
                        }
                        self.discard(len + 2);
                        self.body = BodyState::Chunked(Chunked::Trailers {
                            bytes: bytes + len + 2,
                            lines: lines + 1,
                        });
                        Step::Again
                    }
                }
            }
        }
    }
}

/// One step of the decoder.
enum Step {
    /// The first `n` buffered bytes are body data.
    Chunk(usize),
    /// The body has ended.
    End,
    /// The body is broken.
    Fail(BodyError),
    /// Framing was consumed; decode again.
    Again,
    /// More bytes are needed (about this many).
    More(usize),
}

/// The handler's side of an HTTP/1.1 body: reads only when polled, sends
/// `100 Continue` on its first poll when the client asked for it, and fails
/// with [`BodyError::Timeout`] after `read_timeout` without a byte.
pub(crate) struct Source<IO> {
    wire: Shared<IO>,
    generation: u64,
    timer: Timer,
    read_timeout: Duration,
}

impl<IO> Source<IO> {
    pub(crate) fn new(wire: Shared<IO>, generation: u64, read_timeout: Duration) -> Source<IO> {
        Source {
            wire,
            generation,
            timer: Timer::new(),
            read_timeout,
        }
    }
}

impl<IO: AsyncRead + AsyncWrite + Unpin> BodySource for Source<IO> {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        let generation = self.generation;
        let r = with_wire(&self.wire, |w| {
            // A body kept past its exchange reads nothing of the next one.
            if w.generation != generation {
                return Poll::Ready(Some(Err(BodyError::Incomplete)));
            }
            match w.poll_interim(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(_)) => {
                    w.body = BodyState::Failed;
                    return Poll::Ready(Some(Err(BodyError::Incomplete)));
                }
                Poll::Ready(Ok(())) => {}
            }
            w.poll_body(Party::Reader, cx)
        });
        match r {
            Poll::Ready(r) => {
                self.timer.disarm();
                Poll::Ready(r)
            }
            Poll::Pending => {
                if self.timer.deadline().is_none() {
                    self.timer.arm(Instant::now() + self.read_timeout);
                }
                if self.timer.poll_expired(cx).is_ready() {
                    self.timer.disarm();
                    with_wire(&self.wire, |w| {
                        if w.generation == generation {
                            w.body = BodyState::Failed;
                        }
                    });
                    return Poll::Ready(Some(Err(BodyError::Timeout)));
                }
                Poll::Pending
            }
        }
    }
}

impl<IO> Drop for Source<IO> {
    fn drop(&mut self) {
        let generation = self.generation;
        with_wire(&self.wire, |w| {
            if w.generation == generation {
                w.leave(Party::Reader);
            }
        });
    }
}

impl<IO> std::fmt::Debug for Source<IO> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source")
            .field("generation", &self.generation)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_sizes_and_extensions() {
        assert_eq!(chunk_size(b"0"), Some(0));
        assert_eq!(chunk_size(b"1a"), Some(26));
        assert_eq!(chunk_size(b"FF"), Some(255));
        assert_eq!(chunk_size(b"10;name=value"), Some(16));
        assert_eq!(chunk_size(b"10 ; name"), Some(16));
        assert_eq!(chunk_size(b"ffffffffffffffff"), Some(u64::MAX));
        assert_eq!(chunk_size(b"10000000000000000"), None, "overflow");
        assert_eq!(chunk_size(b""), None);
        assert_eq!(chunk_size(b";x"), None);
        assert_eq!(chunk_size(b"-1"), None);
        assert_eq!(chunk_size(b"1 2"), None);
        assert_eq!(chunk_size(b"1;\x01"), None, "control octet in an extension");
    }

    #[test]
    fn chunk_extensions_follow_their_grammar_exactly() {
        for ok in [
            &b"5;a"[..],
            b"5;a=b",
            b"5 ;a = b",
            b"5;a=\"x y\"",
            b"5;a=\"\"",
            b"5;a=\"q\\\"t\"",
            b"5;a;b=c",
            b"5;a=b ;c=\"d\"",
        ] {
            assert_eq!(chunk_size(ok), Some(5), "{:?}", String::from_utf8_lossy(ok));
        }
        for bad in [
            &b"5 "[..],
            b"5\t",
            b"5;a ",
            b"5;a=b ",
            b"5;a=\"x",
            b"5;a=\"x\\",
            b"5;a=",
            b"5;=b",
            b"5;",
            b"5;a b",
            b"5;a=b c",
            b"5;a=\"x\"y",
            b"5;a=\"\x01\"",
            b"5;a=b,c",
        ] {
            assert_eq!(chunk_size(bad), None, "{:?}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn lines_are_bounded_and_need_crlf() {
        assert_eq!(line(b"abc\r\nx", 8), Ok(Some(3)));
        assert_eq!(line(b"abc", 8), Ok(None));
        assert_eq!(line(b"abc\nx", 8), Err(BodyError::Malformed));
        assert_eq!(line(b"\n", 8), Err(BodyError::Malformed));
        assert_eq!(line(b"0123456789", 8), Err(BodyError::Malformed));
        assert_eq!(line(b"012345678\r\n", 8), Err(BodyError::Malformed));
        assert_eq!(line(b"01234567\r\n", 8), Ok(Some(8)));
    }

    #[test]
    fn trailer_lines() {
        assert!(trailer_line_ok(b"x-checksum: abc"));
        assert!(!trailer_line_ok(b"no colon"));
        assert!(!trailer_line_ok(b" folded: x"));
        assert!(!trailer_line_ok(b"name : x"));
        assert!(!trailer_line_ok(b"a: \x00"));
    }
}
