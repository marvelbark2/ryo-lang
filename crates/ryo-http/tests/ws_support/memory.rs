//! A transport made of memory, and frames written and read by hand (RFC 6455
//! §5.2) with nothing of the crate's codec. Also used by the fuzz targets in
//! `fuzz/ws`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};

use bytes::Bytes;
use ryo_http::api::{Events, Signals, Upgraded, UpgradedIo};
use tokio::task::coop::poll_proceed;

// ---------------------------------------------------------------------------
// Frames by hand

pub const CONT: u8 = 0x0;
pub const TEXT: u8 = 0x1;
pub const BIN: u8 = 0x2;
pub const CLOSE: u8 = 0x8;
pub const PING: u8 = 0x9;
pub const PONG: u8 = 0xa;

const MASK: [u8; 4] = [0x37, 0xfa, 0x21, 0x3d];

/// A client's frame from its parts: the first byte whole, so that reserved
/// bits can be set, and the length in the shortest form.
pub fn raw(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = head(first, payload.len() as u64);
    f.extend(payload.iter().enumerate().map(|(i, b)| b ^ MASK[i % 4]));
    f
}

/// The header alone, for a payload that may never come.
pub fn head(first: u8, len: u64) -> Vec<u8> {
    let mut f = vec![first];
    if len < 126 {
        f.push(0x80 | len as u8);
    } else if len < 0x1_0000 {
        f.push(0x80 | 126);
        f.extend((len as u16).to_be_bytes());
    } else {
        f.push(0x80 | 127);
        f.extend(len.to_be_bytes());
    }
    f.extend(MASK);
    f
}

/// A client's unfragmented frame.
pub fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    raw(0x80 | op, payload)
}

/// A frame that is not the last of its message.
pub fn unfinished(op: u8, payload: &[u8]) -> Vec<u8> {
    raw(op, payload)
}

pub fn close_frame(code: u16, reason: &str) -> Vec<u8> {
    frame(CLOSE, &close_payload(code, reason))
}

pub fn close_payload(code: u16, reason: &str) -> Vec<u8> {
    let mut p = code.to_be_bytes().to_vec();
    p.extend(reason.as_bytes());
    p
}

/// A frame of the server's, read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub op: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(op: u8, payload: impl AsRef<[u8]>) -> Frame {
        Frame {
            fin: true,
            op,
            payload: payload.as_ref().to_vec(),
        }
    }

    pub fn text(s: &str) -> Frame {
        Frame::new(TEXT, s)
    }

    pub fn close(code: u16, reason: &str) -> Frame {
        Frame::new(CLOSE, close_payload(code, reason))
    }
}

/// Reads whole frames off the front of `bytes`. A server masks nothing, sets
/// no reserved bit and uses the shortest length: anything else fails.
pub fn read_frames(bytes: &mut Vec<u8>) -> Vec<Frame> {
    let mut frames = Vec::new();
    loop {
        let Some((frame, len)) = read_frame(bytes) else {
            return frames;
        };
        bytes.drain(..len);
        frames.push(frame);
    }
}

fn read_frame(b: &[u8]) -> Option<(Frame, usize)> {
    let (&first, &second) = (b.first()?, b.get(1)?);
    assert_eq!(first & 0x70, 0, "a reserved bit is set");
    assert_eq!(second & 0x80, 0, "a server's frame is masked");
    let (len, at) = match second {
        126 => {
            let n = u16::from_be_bytes(b.get(2..4)?.try_into().unwrap());
            assert!(n > 125, "{n} fits the short form");
            (usize::from(n), 4)
        }
        127 => {
            let n = u64::from_be_bytes(b.get(2..10)?.try_into().unwrap());
            assert!(n > 0xffff, "{n} fits a shorter form");
            (n as usize, 10)
        }
        n => (usize::from(n), 2),
    };
    let payload = b.get(at..at + len)?.to_vec();
    let frame = Frame {
        fin: first & 0x80 != 0,
        op: first & 0x0f,
        payload,
    };
    Some((frame, at + len))
}

// ---------------------------------------------------------------------------
// A transport made of memory

#[derive(Default)]
struct Pipe {
    /// What the client sent and nobody read.
    input: VecDeque<Bytes>,
    ended: bool,
    broken: bool,
    /// Whether the client reads.
    blocked: bool,
    /// The bytes it takes before it stops again, if there is a bound.
    room: Option<usize>,
    /// Handed over, not taken by the client.
    queued: VecDeque<Bytes>,
    /// How many times something was handed over.
    writes: usize,
    /// Taken by the client.
    written: Vec<u8>,
    /// Ending the sending side waits for ever, as over a transport that has
    /// something of its own to say last and no room for it.
    never_ends: bool,
    /// The sending side was ended.
    finished: bool,
    dropped: bool,
    reader: Option<Waker>,
    writer: Option<Waker>,
}

/// What a driver's `send_buffer` is by default.
pub const SEND_BUFFER: usize = 64 * 1024;

struct Memory(Rc<RefCell<Pipe>>);

/// Reads and writes take from the task's budget as those of tokio's sockets
/// do: with it used up, a transport full of bytes looks silent, and one with
/// room looks full.
impl UpgradedIo for Memory {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        let budget = ready!(poll_proceed(cx));
        let mut p = self.0.borrow_mut();
        if let Some(chunk) = p.input.pop_front() {
            budget.made_progress();
            return Poll::Ready(Some(Ok(chunk)));
        }
        if p.broken {
            return Poll::Ready(Some(Err(io::ErrorKind::ConnectionReset.into())));
        }
        if p.ended {
            return Poll::Ready(None);
        }
        p.reader = Some(cx.waker().clone());
        Poll::Pending
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut p = self.0.borrow_mut();
        if p.broken {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if p.queued.iter().map(Bytes::len).sum::<usize>() < SEND_BUFFER {
            return Poll::Ready(Ok(()));
        }
        p.writer = Some(cx.waker().clone());
        Poll::Pending
    }

    fn send(&mut self, chunk: Bytes) -> io::Result<()> {
        let mut p = self.0.borrow_mut();
        assert!(!p.finished, "written after the end");
        p.queued.push_back(chunk);
        p.writes += 1;
        Ok(())
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut p = self.0.borrow_mut();
        if p.broken {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if p.blocked && !p.queued.is_empty() {
            p.writer = Some(cx.waker().clone());
            return Poll::Pending;
        }
        while !p.queued.is_empty() {
            if p.room == Some(0) {
                p.writer = Some(cx.waker().clone());
                return Poll::Pending;
            }
            ready!(poll_proceed(cx)).made_progress();
            let mut chunk = p.queued.pop_front().unwrap();
            let n = p.room.map_or(chunk.len(), |room| room.min(chunk.len()));
            p.written.extend_from_slice(&chunk.split_to(n));
            if let Some(room) = &mut p.room {
                *room -= n;
            }
            if !chunk.is_empty() {
                p.queued.push_front(chunk);
            }
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        std::task::ready!(self.poll_flush(cx))?;
        let mut p = self.0.borrow_mut();
        if p.never_ends {
            return Poll::Pending;
        }
        p.finished = true;
        Poll::Ready(Ok(()))
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        self.0.borrow_mut().dropped = true;
    }
}

/// The client's end of a transport made of memory, and the driver's end of
/// the exchange's events.
pub struct Client {
    pipe: Rc<RefCell<Pipe>>,
    pub signals: Signals,
}

impl Client {
    pub fn new() -> (Client, Upgraded, Events) {
        let pipe = Rc::new(RefCell::new(Pipe::default()));
        let (signals, events) = Signals::new();
        let io = Upgraded::new(Memory(pipe.clone()));
        (Client { pipe, signals }, io, events)
    }

    /// Sends bytes, as one chunk.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        self.pipe
            .borrow_mut()
            .input
            .push_back(Bytes::from(bytes.into()));
        self.wake_reader();
    }

    /// Ends its side of the stream. The driver's events are left alone.
    pub fn end(&self) {
        self.pipe.borrow_mut().ended = true;
        self.wake_reader();
    }

    /// The connection fails, both ways, once what was sent is read.
    pub fn fail(&self) {
        self.pipe.borrow_mut().broken = true;
        self.wake_reader();
        self.wake_writer();
    }

    fn wake_reader(&self) {
        let waker = self.pipe.borrow_mut().reader.take();
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn wake_writer(&self) {
        let waker = self.pipe.borrow_mut().writer.take();
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Stops reading what the server sends, or starts again.
    pub fn read(&self, reads: bool) {
        self.pipe.borrow_mut().blocked = !reads;
        if reads {
            self.wake_writer();
        }
    }

    /// The kernel takes `bytes` more from the server, and then no more until
    /// it is said again.
    pub fn make_room(&self, bytes: usize) {
        *self.pipe.borrow_mut().room.get_or_insert(0) += bytes;
        self.wake_writer();
    }

    /// The server's side of the stream takes for ever to end.
    pub fn never_ends(&self) {
        self.pipe.borrow_mut().never_ends = true;
    }

    /// The bytes received since the last call, not as frames.
    pub fn bytes(&self) -> Vec<u8> {
        std::mem::take(&mut self.pipe.borrow_mut().written)
    }

    /// The whole frames received since the last call.
    pub fn frames(&self) -> Vec<Frame> {
        read_frames(&mut self.pipe.borrow_mut().written)
    }

    /// How many times the transport was handed something.
    pub fn writes(&self) -> usize {
        self.pipe.borrow().writes
    }

    /// Bytes sent that nobody has read.
    pub fn unread(&self) -> usize {
        self.pipe.borrow().input.iter().map(Bytes::len).sum()
    }

    /// Whether the server ended its side.
    pub fn finished(&self) -> bool {
        self.pipe.borrow().finished
    }

    /// Whether the server let go of the transport.
    pub fn dropped(&self) -> bool {
        self.pipe.borrow().dropped
    }
}
