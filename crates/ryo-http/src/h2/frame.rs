//! HTTP/2 frames (RFC 9113 §4 and §6): the nine-byte header, the frame
//! types, flags, error codes and settings, and the connection's output
//! queue, which frames are appended to and which is written to the socket
//! in order.
//!
//! Rejected: one contiguous write buffer that every frame is copied into
//! (as the h2 crate does). It copies every response body once more and
//! holds its capacity between writes; here frame headers and small payloads
//! share one segment, and large payloads go out as the handler's buffers in
//! one vectored write.

use std::collections::VecDeque;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::{Buf, Bytes};
use tokio::io::AsyncWrite;

/// The client connection preface (RFC 9113 §3.4).
pub(crate) const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// The length of a frame header.
pub(crate) const HEADER_LEN: usize = 9;

/// The largest frame payload the driver accepts: the protocol's default
/// `SETTINGS_MAX_FRAME_SIZE`, which the driver never raises.
pub(crate) const MAX_FRAME: u32 = 16_384;

/// The largest value of `SETTINGS_MAX_FRAME_SIZE` (RFC 9113 §6.5.2).
pub(crate) const MAX_FRAME_LIMIT: u32 = (1 << 24) - 1;

/// The initial window of a stream and of the connection (RFC 9113 §6.9.2).
pub(crate) const DEFAULT_WINDOW: u32 = 65_535;

/// The largest flow-control window (RFC 9113 §6.9.1).
pub(crate) const MAX_WINDOW: i64 = (1 << 31) - 1;

/// Frame types (RFC 9113 §6).
pub(crate) mod kind {
    pub(crate) const DATA: u8 = 0x0;
    pub(crate) const HEADERS: u8 = 0x1;
    pub(crate) const PRIORITY: u8 = 0x2;
    pub(crate) const RST_STREAM: u8 = 0x3;
    pub(crate) const SETTINGS: u8 = 0x4;
    pub(crate) const PUSH_PROMISE: u8 = 0x5;
    pub(crate) const PING: u8 = 0x6;
    pub(crate) const GOAWAY: u8 = 0x7;
    pub(crate) const WINDOW_UPDATE: u8 = 0x8;
    pub(crate) const CONTINUATION: u8 = 0x9;
}

/// Frame flags (RFC 9113 §6).
pub(crate) mod flag {
    pub(crate) const END_STREAM: u8 = 0x1;
    pub(crate) const ACK: u8 = 0x1;
    pub(crate) const END_HEADERS: u8 = 0x4;
    pub(crate) const PADDED: u8 = 0x8;
    pub(crate) const PRIORITY: u8 = 0x20;
}

/// Settings identifiers (RFC 9113 §6.5.2, RFC 8441 §3).
pub(crate) mod setting {
    pub(crate) const HEADER_TABLE_SIZE: u16 = 0x1;
    pub(crate) const ENABLE_PUSH: u16 = 0x2;
    pub(crate) const MAX_CONCURRENT_STREAMS: u16 = 0x3;
    pub(crate) const INITIAL_WINDOW_SIZE: u16 = 0x4;
    pub(crate) const MAX_FRAME_SIZE: u16 = 0x5;
    pub(crate) const MAX_HEADER_LIST_SIZE: u16 = 0x6;
    pub(crate) const ENABLE_CONNECT_PROTOCOL: u16 = 0x8;
}

/// An error code (RFC 9113 §7). Codes the driver does not know are kept as
/// they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reason(pub(crate) u32);

impl Reason {
    pub(crate) const NO_ERROR: Reason = Reason(0x0);
    pub(crate) const PROTOCOL_ERROR: Reason = Reason(0x1);
    pub(crate) const INTERNAL_ERROR: Reason = Reason(0x2);
    pub(crate) const FLOW_CONTROL_ERROR: Reason = Reason(0x3);
    pub(crate) const STREAM_CLOSED: Reason = Reason(0x5);
    pub(crate) const FRAME_SIZE_ERROR: Reason = Reason(0x6);
    pub(crate) const REFUSED_STREAM: Reason = Reason(0x7);
    pub(crate) const CANCEL: Reason = Reason(0x8);
    pub(crate) const COMPRESSION_ERROR: Reason = Reason(0x9);
    pub(crate) const ENHANCE_YOUR_CALM: Reason = Reason(0xb);
}

/// A frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) len: u32,
    pub(crate) kind: u8,
    pub(crate) flags: u8,
    /// The stream identifier, without the reserved bit (RFC 9113 §4.1).
    pub(crate) stream: u32,
}

impl Head {
    /// Reads a frame header from its nine bytes.
    pub(crate) fn parse(b: &[u8]) -> Head {
        Head {
            len: u32::from_be_bytes([0, b[0], b[1], b[2]]),
            kind: b[3],
            flags: b[4],
            stream: u32::from_be_bytes([b[5], b[6], b[7], b[8]]) & 0x7fff_ffff,
        }
    }

    /// Whether `flag` is set.
    pub(crate) fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// Segments shorter than this are copied into the output queue's tail
/// rather than queued as segments of their own.
const COPY_BELOW: usize = 1024;

/// The most segments handed to one vectored write.
const MAX_SLICES: usize = 32;

/// The connection's output: frames in the order they were queued. Frame
/// headers and small payloads are copied into one growing segment; large
/// payloads are queued as the handler's own buffers, so a body is not
/// copied. Empty, it holds no buffer ([`Out::release`]).
#[derive(Debug, Default)]
pub(crate) struct Out {
    /// Sealed segments, before `tail`.
    sealed: VecDeque<Bytes>,
    /// The segment being built, and how much of it has been written.
    tail: Vec<u8>,
    tail_pos: usize,
    /// Bytes queued and not yet written.
    len: usize,
}

impl Out {
    /// Bytes queued and not yet written.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Whether everything queued has been written.
    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Queues a frame header.
    pub(crate) fn head(&mut self, len: usize, kind: u8, flags: u8, stream: u32) {
        let len = len as u32;
        let l = len.to_be_bytes();
        let s = stream.to_be_bytes();
        self.copy(&[l[1], l[2], l[3], kind, flags, s[0], s[1], s[2], s[3]]);
    }

    /// Queues `bytes`, copied.
    pub(crate) fn copy(&mut self, bytes: &[u8]) {
        self.tail.extend_from_slice(bytes);
        self.len += bytes.len();
    }

    /// Queues `chunk`: copied when small, as its own segment otherwise.
    pub(crate) fn chunk(&mut self, chunk: Bytes) {
        if chunk.len() < COPY_BELOW {
            self.copy(&chunk);
            return;
        }
        self.seal();
        self.len += chunk.len();
        self.sealed.push_back(chunk);
    }

    /// Moves the tail's unwritten bytes into a sealed segment.
    fn seal(&mut self) {
        if self.tail.len() > self.tail_pos {
            let mut tail = std::mem::take(&mut self.tail);
            if self.tail_pos > 0 {
                tail.drain(..self.tail_pos);
            }
            self.sealed.push_back(Bytes::from(tail));
        } else {
            self.tail.clear();
        }
        self.tail_pos = 0;
    }

    /// Writes what is queued until it is all written or the socket is full.
    /// `Ready(Ok(n))` with the bytes written once the queue is empty;
    /// `Pending` (with `*written` advanced) when the socket takes no more.
    pub(crate) fn poll_write<IO: AsyncWrite + Unpin>(
        &mut self,
        io: &mut IO,
        cx: &mut Context<'_>,
        written: &mut usize,
    ) -> Poll<io::Result<()>> {
        while self.len > 0 {
            let mut slices = [IoSlice::new(&[]); MAX_SLICES];
            let mut n = 0;
            for s in self.sealed.iter().take(MAX_SLICES - 1) {
                slices[n] = IoSlice::new(s);
                n += 1;
            }
            // The tail comes after every sealed segment: only when they
            // all fit in this write.
            if n == self.sealed.len() && self.tail.len() > self.tail_pos {
                slices[n] = IoSlice::new(&self.tail[self.tail_pos..]);
                n += 1;
            }
            let wrote = match Pin::new(&mut *io).poll_write_vectored(cx, &slices[..n]) {
                Poll::Ready(Ok(0)) => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(w)) => w,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            };
            *written += wrote;
            self.advance(wrote);
        }
        Poll::Ready(Ok(()))
    }

    fn advance(&mut self, mut n: usize) {
        self.len -= n;
        while n > 0 {
            match self.sealed.front_mut() {
                Some(front) => {
                    let k = n.min(front.len());
                    front.advance(k);
                    n -= k;
                    if front.is_empty() {
                        self.sealed.pop_front();
                    }
                }
                None => {
                    self.tail_pos += n;
                    n = 0;
                }
            }
        }
        if self.tail_pos == self.tail.len() {
            self.tail.clear();
            self.tail_pos = 0;
        }
    }

    /// Gives back the queue's buffers when it is empty, so that an idle
    /// connection holds none.
    pub(crate) fn release(&mut self) {
        if self.len == 0 {
            self.tail = Vec::new();
            self.tail_pos = 0;
            self.sealed = VecDeque::new();
        }
    }

    /// Queues a `SETTINGS` frame with these settings.
    pub(crate) fn settings(&mut self, values: &[(u16, u32)]) {
        self.head(values.len() * 6, kind::SETTINGS, 0, 0);
        for (id, value) in values {
            self.copy(&id.to_be_bytes());
            self.copy(&value.to_be_bytes());
        }
    }

    /// Queues a `WINDOW_UPDATE`.
    pub(crate) fn window_update(&mut self, stream: u32, increment: u32) {
        self.head(4, kind::WINDOW_UPDATE, 0, stream);
        self.copy(&increment.to_be_bytes());
    }

    /// Queues an `RST_STREAM`.
    pub(crate) fn reset(&mut self, stream: u32, reason: Reason) {
        self.head(4, kind::RST_STREAM, 0, stream);
        self.copy(&reason.0.to_be_bytes());
    }

    /// Queues a `GOAWAY` with no debug data.
    pub(crate) fn goaway(&mut self, last: u32, reason: Reason) {
        self.head(8, kind::GOAWAY, 0, 0);
        self.copy(&last.to_be_bytes());
        self.copy(&reason.0.to_be_bytes());
    }

    /// Queues a `PING`, or its acknowledgement.
    pub(crate) fn ping(&mut self, payload: [u8; 8], ack: bool) {
        self.head(8, kind::PING, if ack { flag::ACK } else { 0 }, 0);
        self.copy(&payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_reads_back_and_ignores_the_reserved_bit() {
        let mut out = Out::default();
        out.head(0x01_02_03, kind::HEADERS, flag::END_HEADERS, 7);
        let mut b = out.tail.clone();
        b[5] |= 0x80;
        let h = Head::parse(&b);
        assert_eq!(
            h,
            Head {
                len: 0x01_02_03,
                kind: kind::HEADERS,
                flags: flag::END_HEADERS,
                stream: 7
            }
        );
        assert!(h.has(flag::END_HEADERS));
    }

    #[test]
    fn output_keeps_its_order_and_gives_back_its_buffers() {
        let mut out = Out::default();
        out.copy(b"ab");
        out.chunk(Bytes::from(vec![b'c'; COPY_BELOW]));
        out.copy(b"de");
        assert_eq!(out.len(), COPY_BELOW + 4);
        let mut sink = Vec::new();
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut written = 0;
        let r = out.poll_write(&mut sink, &mut cx, &mut written);
        assert!(matches!(r, Poll::Ready(Ok(()))));
        assert_eq!(written, COPY_BELOW + 4);
        assert_eq!(&sink[..2], b"ab");
        assert!(sink[2..2 + COPY_BELOW].iter().all(|&b| b == b'c'));
        assert_eq!(&sink[2 + COPY_BELOW..], b"de");
        out.release();
        assert_eq!(out.tail.capacity(), 0);
        assert!(out.is_empty());
    }

    /// A socket that takes at most `step` bytes a write and is full every
    /// other call.
    struct Trickle {
        got: Vec<u8>,
        step: usize,
        full: bool,
    }

    impl AsyncWrite for Trickle {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.poll_write_vectored(cx, &[IoSlice::new(buf)])
        }

        fn poll_write_vectored(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bufs: &[IoSlice<'_>],
        ) -> Poll<io::Result<usize>> {
            self.full = !self.full;
            if self.full {
                return Poll::Pending;
            }
            let mut left = self.step;
            let mut n = 0;
            for b in bufs {
                let k = left.min(b.len());
                self.got.extend_from_slice(&b[..k]);
                left -= k;
                n += k;
                if left == 0 {
                    break;
                }
            }
            Poll::Ready(Ok(n))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[test]
    fn more_segments_than_one_write_takes_keep_their_order_through_partial_writes() {
        let mut out = Out::default();
        let mut expected = Vec::new();
        for i in 0..(3 * MAX_SLICES) {
            let header = [b'h', i as u8];
            out.copy(&header);
            expected.extend_from_slice(&header);
            let payload = vec![i as u8; COPY_BELOW + i];
            out.chunk(Bytes::from(payload.clone()));
            expected.extend_from_slice(&payload);
        }
        out.copy(b"end");
        expected.extend_from_slice(b"end");
        assert_eq!(out.len(), expected.len());
        let mut sock = Trickle {
            got: Vec::new(),
            step: 1000,
            full: false,
        };
        let mut cx = Context::from_waker(std::task::Waker::noop());
        let mut written = 0;
        while out
            .poll_write(&mut sock, &mut cx, &mut written)
            .is_pending()
        {}
        assert_eq!(written, expected.len());
        assert!(sock.got == expected, "the bytes went out in order");
        assert!(out.is_empty());
    }
}
