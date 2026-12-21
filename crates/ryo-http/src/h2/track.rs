//! The byte stream under an HTTP/2 connection, watched as it is read: when a
//! field block began and whether it has ended (for `head_timeout`), and when
//! the last frame arrived (for keep-alive pings). Only the nine-byte frame
//! headers are looked at; nothing is decoded twice.
//!
//! Also the replay of bytes read before the connection was handed to the h2
//! crate (the preface, read to tell HTTP/2 from HTTP/1.1).

use std::cell::Cell;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::Instant;

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The client connection preface (RFC 9113 §3.4).
pub(crate) const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

const HEADERS: u8 = 0x1;
const CONTINUATION: u8 = 0x9;
const END_HEADERS: u8 = 0x4;

/// What the connection loop reads of the watch.
#[derive(Debug)]
pub(crate) struct Track {
    /// When the field block being received began, while one is open.
    pub(crate) block_since: Cell<Option<Instant>>,
    /// When bytes last arrived.
    pub(crate) last_read: Cell<Instant>,
}

/// Where the frame watcher is in the byte stream.
#[derive(Debug)]
struct Frames {
    /// Preface bytes still to pass.
    preface: usize,
    header: [u8; 9],
    header_len: usize,
    /// When the current frame header's first byte arrived.
    header_at: Instant,
    /// Payload bytes of the current frame still to pass.
    payload: u32,
    /// The current frame ends a field block.
    ends_block: bool,
}

impl Frames {
    fn new() -> Frames {
        Frames {
            preface: PREFACE.len(),
            header: [0; 9],
            header_len: 0,
            header_at: Instant::now(),
            payload: 0,
            ends_block: false,
        }
    }

    /// Passes `bytes`, read at `now`, noting field blocks in `track`.
    fn see(&mut self, mut bytes: &[u8], now: Instant, track: &Track) {
        while !bytes.is_empty() {
            if self.preface > 0 {
                let n = self.preface.min(bytes.len());
                self.preface -= n;
                bytes = &bytes[n..];
                continue;
            }
            if self.payload > 0 {
                let n = (self.payload as usize).min(bytes.len());
                self.payload -= n as u32;
                bytes = &bytes[n..];
                if self.payload == 0 && self.ends_block {
                    track.block_since.set(None);
                    self.ends_block = false;
                }
                continue;
            }
            let n = (9 - self.header_len).min(bytes.len());
            self.header[self.header_len..self.header_len + n].copy_from_slice(&bytes[..n]);
            if self.header_len == 0 {
                // A field block's time runs from its frame's first byte.
                self.header_at = now;
            }
            self.header_len += n;
            bytes = &bytes[n..];
            if self.header_len < 9 {
                continue;
            }
            self.header_len = 0;
            let len = u32::from_be_bytes([0, self.header[0], self.header[1], self.header[2]]);
            let kind = self.header[3];
            let flags = self.header[4];
            if kind == HEADERS || kind == CONTINUATION {
                if track.block_since.get().is_none() {
                    track.block_since.set(Some(self.header_at));
                }
                self.ends_block = flags & END_HEADERS != 0;
                if self.ends_block && len == 0 {
                    track.block_since.set(None);
                    self.ends_block = false;
                }
            } else {
                self.ends_block = false;
            }
            self.payload = len;
        }
    }
}

/// A byte stream that replays `prefix` first, then reads `io`, and watches
/// frames as they pass.
#[derive(Debug)]
pub(crate) struct Tracked<IO> {
    io: IO,
    /// The bytes already read from `io` (empty, or the whole preface), and
    /// how many of them have been replayed.
    prefix: &'static [u8],
    replayed: usize,
    frames: Frames,
    track: Rc<Track>,
}

impl<IO> Tracked<IO> {
    pub(crate) fn new(io: IO, prefix: &'static [u8]) -> (Tracked<IO>, Rc<Track>) {
        let track = Rc::new(Track {
            block_since: Cell::new(None),
            last_read: Cell::new(Instant::now()),
        });
        let tracked = Tracked {
            io,
            prefix,
            replayed: 0,
            frames: Frames::new(),
            track: track.clone(),
        };
        (tracked, track)
    }
}

impl<IO: AsyncRead + Unpin> AsyncRead for Tracked<IO> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        if this.replayed < this.prefix.len() {
            let n = (this.prefix.len() - this.replayed).min(buf.remaining());
            buf.put_slice(&this.prefix[this.replayed..this.replayed + n]);
            this.replayed += n;
        } else {
            ready!(Pin::new(&mut this.io).poll_read(cx, buf))?;
        }
        let new = &buf.filled()[before..];
        if !new.is_empty() {
            let now = Instant::now();
            this.track.last_read.set(now);
            this.frames.see(new, now, &this.track);
        }
        Poll::Ready(Ok(()))
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for Tracked<IO> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
        let len = payload.len() as u32;
        let mut f = vec![
            (len >> 16) as u8,
            (len >> 8) as u8,
            len as u8,
            kind,
            flags,
            0,
            0,
            0,
            1,
        ];
        f.extend_from_slice(payload);
        f
    }

    fn track() -> Track {
        Track {
            block_since: Cell::new(None),
            last_read: Cell::new(Instant::now()),
        }
    }

    #[test]
    fn a_field_block_is_open_from_its_first_frame_to_end_headers() {
        let t = track();
        let mut frames = Frames::new();
        let now = Instant::now();
        frames.see(PREFACE, now, &t);
        frames.see(&frame(0x4, 0, &[0; 6]), now, &t);
        assert_eq!(t.block_since.get(), None, "SETTINGS opens nothing");
        let headers = frame(HEADERS, 0, &[1, 2, 3]);
        frames.see(&headers[..5], now, &t);
        frames.see(&headers[5..], now, &t);
        assert_eq!(t.block_since.get(), Some(now));
        // A CONTINUATION with END_HEADERS closes the block once its payload
        // has passed, byte by byte.
        let cont = frame(CONTINUATION, END_HEADERS, &[4, 5]);
        for b in &cont[..cont.len() - 1] {
            frames.see(std::slice::from_ref(b), now, &t);
        }
        assert_eq!(t.block_since.get(), Some(now));
        frames.see(&cont[cont.len() - 1..], now, &t);
        assert_eq!(t.block_since.get(), None);
    }

    #[test]
    fn a_headers_frame_with_end_headers_is_open_until_its_last_byte() {
        let t = track();
        let mut frames = Frames::new();
        let now = Instant::now();
        frames.see(PREFACE, now, &t);
        let headers = frame(HEADERS, END_HEADERS | 0x1, &[9; 10]);
        frames.see(&headers[..12], now, &t);
        assert_eq!(t.block_since.get(), Some(now), "trickled payload");
        frames.see(&headers[12..], now, &t);
        assert_eq!(t.block_since.get(), None);
        let data = frame(0x0, 0x1, &[0; 3]);
        frames.see(&data, now, &t);
        assert_eq!(t.block_since.get(), None);
    }
}
