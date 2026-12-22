//! The socket of one HTTP/1.1 connection and its read buffer, shared by the
//! three parties that read from it: the connection (which watches for the
//! client's departure and for the next request), a request body being read,
//! and an upgraded stream.
//!
//! Everything runs on one worker thread (D5), so the sharing is an
//! `Rc<RefCell<…>>` borrowed only inside one poll, never across an await.
//! The socket keeps one read waker; when one party reads, it wakes the
//! other, so neither misses an event because the other registered last.

use std::cell::RefCell;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};

use bytes::{Buf, Bytes, BytesMut};
use smallvec::SmallVec;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::body::BodyState;

/// Capacity of the read buffer when a request begins to arrive.
pub(super) const INITIAL_BUFFER: usize = 8 * 1024;

/// Bytes read into the stack while a connection waits for its next request
/// with no buffer allocated (an idle connection holds no read buffer).
const IDLE_READ: usize = 1024;

/// The read buffer an upgraded connection keeps while nothing arrives, and
/// what it reads at once until that is too little. Most messages fit, so
/// that a small one costs no buffer of its own, and an idle connection does
/// not hold what a large one needed.
const UPGRADED_BUFFER: usize = 4 * 1024;

/// Who is reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Party {
    /// The connection: the next head, or the client's departure.
    Conn = 0,
    /// A request body, or an upgraded stream.
    Reader = 1,
}

/// The `100 Continue` interim response of one exchange (RFC 9110 §10.1.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Interim {
    /// Not asked for, already sent, or too late (the final head is being
    /// written).
    Off,
    /// Asked for; sent on the body's first poll.
    Wanted,
    /// Being written: this many bytes are out.
    Writing(usize),
    /// Sent.
    Sent,
}

const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";

pub(super) struct Wire<IO> {
    pub(super) io: IO,
    pub(super) rbuf: BytesMut,
    pub(super) eof: bool,
    pub(super) error: Option<io::ErrorKind>,
    pub(super) body: BodyState,
    /// Counts exchanges, so that a body source that outlives its exchange
    /// reads nothing of the next one.
    pub(super) generation: u64,
    pub(super) interim: Interim,
    /// Bounds of a chunked body's trailer section: bytes and lines (the
    /// head's limits, `head_bytes` and `headers`).
    pub(super) trailer_bytes: usize,
    pub(super) trailer_fields: u32,
    /// Whether the connection is upgraded: from then on its reads are sized
    /// by what arrives ([`Wire::poll_read_upgraded`]).
    upgraded: bool,
    /// Whether an upgraded connection reads as much as it is asked to, and
    /// `rbuf` may be larger than [`UPGRADED_BUFFER`].
    large: bool,
    wakers: [Option<Waker>; 2],
    /// Whether each party waits for the buffer to be consumed (it holds as
    /// much as that party reads ahead).
    blocked: [bool; 2],
    /// Wakers to wake, and wakers to drop, once the borrow has ended:
    /// waking or dropping a waker may run code that borrows this again.
    to_wake: SmallVec<[Waker; 2]>,
    to_drop: SmallVec<[Waker; 2]>,
}

pub(super) type Shared<IO> = Rc<RefCell<Wire<IO>>>;

impl<IO> Wire<IO> {
    pub(super) fn new(io: IO, prefix: &[u8]) -> Shared<IO> {
        let rbuf = if prefix.is_empty() {
            BytesMut::new()
        } else {
            let mut b = BytesMut::with_capacity(INITIAL_BUFFER.max(prefix.len()));
            b.extend_from_slice(prefix);
            b
        };
        Rc::new(RefCell::new(Wire {
            io,
            rbuf,
            eof: false,
            error: None,
            body: BodyState::None,
            generation: 0,
            interim: Interim::Off,
            trailer_bytes: 0,
            trailer_fields: 0,
            upgraded: false,
            large: false,
            wakers: [None, None],
            blocked: [false, false],
            to_wake: SmallVec::new(),
            to_drop: SmallVec::new(),
        }))
    }

    fn register(&mut self, party: Party, cx: &Context<'_>) {
        let slot = &mut self.wakers[party as usize];
        if !slot.as_ref().is_some_and(|w| w.will_wake(cx.waker()))
            && let Some(old) = slot.replace(cx.waker().clone())
        {
            self.to_drop.push(old);
        }
    }

    /// Registers `party`'s waker without reading, so that the other party's
    /// leaving wakes it.
    pub(super) fn watch(&mut self, party: Party, cx: &Context<'_>) {
        self.register(party, cx);
    }

    /// Wakes the party other than `party`, once.
    pub(super) fn wake_other(&mut self, party: Party) {
        let other = match party {
            Party::Conn => Party::Reader,
            Party::Reader => Party::Conn,
        };
        if let Some(w) = self.wakers[other as usize].take() {
            self.to_wake.push(w);
        }
    }

    /// Forgets the waker of `party` (a reader that went away), and wakes the
    /// other so that it reads again.
    pub(super) fn leave(&mut self, party: Party) {
        if let Some(w) = self.wakers[party as usize].take() {
            self.to_drop.push(w);
        }
        self.wake_other(party);
    }

    /// Takes the first `n` buffered bytes as a chunk, without a copy.
    pub(super) fn take(&mut self, n: usize) -> Bytes {
        let chunk = self.rbuf.split_to(n).freeze();
        self.consumed();
        chunk
    }

    /// Discards the first `n` buffered bytes.
    pub(super) fn discard(&mut self, n: usize) {
        self.rbuf.advance(n);
        self.consumed();
    }

    /// Discards every buffered byte, keeping the buffer's room for the next
    /// read.
    pub(super) fn discard_all(&mut self) {
        self.rbuf.clear();
        self.consumed();
    }

    /// Wakes a party that waits for room in the buffer.
    fn consumed(&mut self) {
        for party in [Party::Conn, Party::Reader] {
            if std::mem::take(&mut self.blocked[party as usize])
                && let Some(w) = self.wakers[party as usize].take()
            {
                self.to_wake.push(w);
            }
        }
    }

    /// Drops the read buffer when it is empty, so that a connection waiting
    /// for its next request holds none.
    pub(super) fn release_if_empty(&mut self) {
        if self.rbuf.is_empty() && self.rbuf.capacity() > 0 {
            self.rbuf = BytesMut::new();
        }
    }

    /// The connection is upgraded: what is read from now on is its stream's.
    pub(super) fn upgrade(&mut self) {
        self.upgraded = true;
        // What the client sent after its handshake lies in the buffer of the
        // head, however large that is.
        self.large = true;
        self.shrink();
    }

    /// Lets the read buffer of an upgraded connection go when it is empty
    /// and large. (Its capacity does not tell: a buffer whose room is all
    /// used up still holds its memory.)
    fn shrink(&mut self) {
        if self.large && self.rbuf.is_empty() {
            self.rbuf = BytesMut::new();
            self.large = false;
        }
    }
}

impl<IO: AsyncRead + Unpin> Wire<IO> {
    /// Reads more into the buffer for `party`: `Ok(n)` bytes added, `Ok(0)`
    /// at the end of the client's data. Reads nothing while the buffer holds
    /// `cap` bytes or more (the reader is woken when it is consumed). Reads
    /// at most `want` bytes.
    pub(super) fn poll_fill(
        &mut self,
        party: Party,
        cx: &mut Context<'_>,
        want: usize,
        cap: usize,
    ) -> Poll<io::Result<usize>> {
        if let Some(kind) = self.error {
            return Poll::Ready(Err(kind.into()));
        }
        if self.eof {
            return Poll::Ready(Ok(0));
        }
        self.register(party, cx);
        if self.rbuf.len() >= cap {
            self.blocked[party as usize] = true;
            return Poll::Pending;
        }
        let r = if self.upgraded {
            self.poll_read_upgraded(cx, want.max(1))
        } else if self.rbuf.capacity() == 0 {
            self.poll_read_idle(cx, INITIAL_BUFFER)
        } else {
            poll_read_buf(&mut self.io, cx, &mut self.rbuf, want.max(1))
        };
        match ready!(r) {
            Ok(0) => {
                self.eof = true;
                self.wake_other(party);
                Poll::Ready(Ok(0))
            }
            Ok(n) => {
                self.wake_other(party);
                Poll::Ready(Ok(n))
            }
            Err(e) => {
                self.error = Some(e.kind());
                self.wake_other(party);
                Poll::Ready(Err(e))
            }
        }
    }

    /// A read of an upgraded connection. It finds room for
    /// [`UPGRADED_BUFFER`] bytes, and for the `want` it was asked for after
    /// a read that filled its room; once nothing more is there and all of it
    /// was taken, the large buffer goes.
    fn poll_read_upgraded(&mut self, cx: &mut Context<'_>, want: usize) -> Poll<io::Result<usize>> {
        let want = if self.large {
            want
        } else {
            want.min(UPGRADED_BUFFER)
        };
        let (r, room) = if self.rbuf.capacity() == 0 && !self.large {
            (self.poll_read_idle(cx, UPGRADED_BUFFER), IDLE_READ)
        } else {
            if self.rbuf.is_empty() {
                // The same memory again, if the last chunk was let go of.
                self.rbuf.reserve(want);
            } else if self.rbuf.capacity() - self.rbuf.len() < want.min(1024) {
                self.rbuf.reserve(want);
                self.large = true;
            }
            let room = want.min(self.rbuf.capacity() - self.rbuf.len());
            (poll_read_buf(&mut self.io, cx, &mut self.rbuf, want), room)
        };
        match &r {
            Poll::Ready(Ok(n)) if *n == room => self.large = true,
            Poll::Pending => self.shrink(),
            _ => {}
        }
        r
    }

    /// The first read of a request on a connection that holds no buffer:
    /// into the stack, then into a buffer of `capacity` allocated now.
    fn poll_read_idle(&mut self, cx: &mut Context<'_>, capacity: usize) -> Poll<io::Result<usize>> {
        let mut stack = [0u8; IDLE_READ];
        let mut read = ReadBuf::new(&mut stack);
        ready!(Pin::new(&mut self.io).poll_read(cx, &mut read))?;
        let n = read.filled().len();
        if n > 0 {
            self.rbuf = BytesMut::with_capacity(capacity);
            self.rbuf.extend_from_slice(read.filled());
        }
        Poll::Ready(Ok(n))
    }
}

impl<IO: AsyncWrite + Unpin> Wire<IO> {
    /// Writes the `100 Continue` interim response if it is wanted and not
    /// yet out. `Ready(Ok)` once there is nothing (more) to write.
    pub(super) fn poll_interim(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            match self.interim {
                Interim::Off | Interim::Sent => return Poll::Ready(Ok(())),
                Interim::Wanted => self.interim = Interim::Writing(0),
                Interim::Writing(done) if done == CONTINUE.len() => {
                    ready!(Pin::new(&mut self.io).poll_flush(cx))?;
                    self.interim = Interim::Sent;
                }
                Interim::Writing(done) => {
                    let n = ready!(Pin::new(&mut self.io).poll_write(cx, &CONTINUE[done..]))?;
                    if n == 0 {
                        return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                    }
                    self.interim = Interim::Writing(done + n);
                }
            }
        }
    }
}

/// Runs `f` on the shared state, then wakes and drops the wakers it set
/// aside, after the borrow has ended.
pub(super) fn with_wire<IO, R>(wire: &Shared<IO>, f: impl FnOnce(&mut Wire<IO>) -> R) -> R {
    let (r, wake, dropped) = {
        let mut w = wire.borrow_mut();
        let r = f(&mut w);
        (
            r,
            std::mem::take(&mut w.to_wake),
            std::mem::take(&mut w.to_drop),
        )
    };
    for waker in wake {
        waker.wake();
    }
    drop(dropped);
    r
}

/// Reads once into the spare capacity of `buf`, reserving `want` bytes when
/// fewer than 1 KiB (or `want`) are spare.
fn poll_read_buf<IO: AsyncRead + Unpin>(
    io: &mut IO,
    cx: &mut Context<'_>,
    buf: &mut BytesMut,
    want: usize,
) -> Poll<io::Result<usize>> {
    if buf.capacity() - buf.len() < want.min(1024) {
        buf.reserve(want);
    }
    let len = buf.len();
    let spare = buf.spare_capacity_mut();
    let limit = spare.len().min(want);
    let spare = &mut spare[..limit];
    let start = spare.as_ptr().cast::<u8>();
    let mut read = ReadBuf::uninit(spare);
    ready!(Pin::new(io).poll_read(cx, &mut read))?;
    let n = read.filled().len();
    // A reader may not swap the buffer it was given for another (it can, by
    // assigning through the `&mut`): then nothing here was written.
    if n > 0 && read.filled().as_ptr() != start {
        return Poll::Ready(Err(io::Error::other("reader replaced the read buffer")));
    }
    // SAFETY: `ReadBuf` guarantees that its filled part is initialized, and
    // the check above shows that the filled part is the first `n` bytes of
    // the spare capacity of `buf` (from its length on). So the bytes from
    // `len` to `len + n` are initialized, and `len + n` is within capacity
    // because `n <= limit <= capacity - len`.
    unsafe { buf.set_len(len + n) };
    Poll::Ready(Ok(n))
}
