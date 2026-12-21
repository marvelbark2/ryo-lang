//! The response body as a sequence of chunks pulled on demand: the one place
//! where both drivers turn each kind of [`ResponseBody`] into bytes, under
//! the `send_buffer` bound.
//!
//! A driver pulls the next chunk only when the connection can take more, so
//! a stream is polled at the client's pace (§16.2(3)) and a file is read one
//! block at a time. Contiguous bytes and slices are handed over as they are,
//! without a copy.

use std::io::SeekFrom;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Bytes, BytesMut};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};

use crate::api::{BodyStream, FileRange, ResponseBody};

/// Why a body could not be pulled to its end: the stream failed, or the file
/// could not be read (or shrank). The driver ends the response abruptly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PumpError;

enum Seek {
    Start(u64),
    Seeking,
    Done,
}

struct FilePump {
    file: tokio::fs::File,
    seek: Seek,
    remaining: u64,
    block: usize,
    buf: Option<BytesMut>,
}

impl FilePump {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, PumpError>>> {
        loop {
            match self.seek {
                Seek::Start(offset) => {
                    if Pin::new(&mut self.file)
                        .start_seek(SeekFrom::Start(offset))
                        .is_err()
                    {
                        return Poll::Ready(Some(Err(PumpError)));
                    }
                    self.seek = Seek::Seeking;
                }
                Seek::Seeking => {
                    if ready!(Pin::new(&mut self.file).poll_complete(cx)).is_err() {
                        return Poll::Ready(Some(Err(PumpError)));
                    }
                    self.seek = Seek::Done;
                }
                Seek::Done => break,
            }
        }
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let want = usize::try_from(self.remaining).map_or(self.block, |r| r.min(self.block));
        let buf = self.buf.get_or_insert_with(|| BytesMut::zeroed(want));
        let mut read = ReadBuf::new(&mut buf[..]);
        if ready!(Pin::new(&mut self.file).poll_read(cx, &mut read)).is_err() {
            return Poll::Ready(Some(Err(PumpError)));
        }
        let got = read.filled().len();
        if got == 0 {
            // The file ended before the range did: it shrank.
            return Poll::Ready(Some(Err(PumpError)));
        }
        let mut buf = self.buf.take().unwrap_or_default();
        buf.truncate(got);
        self.remaining -= got as u64;
        Poll::Ready(Some(Ok(buf.freeze())))
    }
}

enum Inner {
    Done,
    Full(Bytes),
    Slices(std::vec::IntoIter<Bytes>),
    File(Box<FilePump>),
    Stream(BodyStream),
}

/// A response body being pulled.
pub(crate) struct Pump {
    inner: Inner,
}

impl Pump {
    /// The pull side of `body`. Files are read in blocks of at most `block`
    /// bytes. An upgrade has no body to pull: drivers handle
    /// [`ResponseBody::Upgrade`] before making a pump, and one given here is
    /// dropped (its handler's wait ends as not completed).
    pub(crate) fn new(body: ResponseBody, block: usize) -> Pump {
        let inner = match body {
            ResponseBody::Full(b) if !b.is_empty() => Inner::Full(b),
            ResponseBody::Vectored(v) => Inner::Slices(v.into_slices().into_iter()),
            ResponseBody::File(range) => file(range, block.max(1)),
            ResponseBody::Stream(s) => Inner::Stream(s),
            _ => Inner::Done,
        };
        Pump { inner }
    }

    /// The next non-empty chunk, the end, or the failure. After the end or a
    /// failure, `None`.
    pub(crate) fn poll_next(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, PumpError>>> {
        let next = match &mut self.inner {
            Inner::Done => return Poll::Ready(None),
            Inner::Full(_) => match std::mem::replace(&mut self.inner, Inner::Done) {
                Inner::Full(b) => Some(Ok(b)),
                _ => None,
            },
            Inner::Slices(it) => it.next().map(Ok),
            Inner::File(f) => ready!(f.poll_next(cx)),
            Inner::Stream(s) => ready!(s.poll_chunk(cx)).map(|r| r.map_err(|_| PumpError)),
        };
        if !matches!(next, Some(Ok(_))) {
            self.inner = Inner::Done;
        }
        Poll::Ready(next)
    }
}

fn file(range: FileRange, block: usize) -> Inner {
    let (file, offset, len) = range.into_parts();
    if len == 0 {
        return Inner::Done;
    }
    Inner::File(Box::new(FilePump {
        file: tokio::fs::File::from_std(file),
        seek: Seek::Start(offset),
        remaining: len,
        block,
        buf: None,
    }))
}

impl std::fmt::Debug for Pump {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.inner {
            Inner::Done => "done",
            Inner::Full(_) => "full",
            Inner::Slices(_) => "slices",
            Inner::File(_) => "file",
            Inner::Stream(_) => "stream",
        };
        f.debug_struct("Pump").field("kind", &kind).finish()
    }
}
