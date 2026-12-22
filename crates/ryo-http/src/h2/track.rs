//! The byte stream under an HTTP/2 connection, watched as it is read: when a
//! field block began and whether it has ended (for `head_timeout`), when the
//! last frame arrived (for keep-alive pings), and when the client last took
//! part of a response (for the close after a shutdown). Only the nine-byte
//! frame headers are looked at; nothing is decoded twice.
//!
//! What is written is watched for the same close: whether all of it has
//! reached the socket, and how long the client may take to read it
//! ([`Track::read_by`]). The end of the connection can be made to wait for
//! the client ([`Track::linger`]).
//!
//! And one turn of the connection loop reads only so much ([`Track::turn`]):
//! a client that sends without a pause does not keep the loop to itself.
//!
//! Also the replay of bytes read before the connection was handed to the h2
//! crate (the preface, read to tell HTTP/2 from HTTP/1.1).

use std::cell::Cell;
use std::future::Future;
use std::io;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The client connection preface (RFC 9113 §3.4).
pub(crate) const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

const HEADERS: u8 = 0x1;
const PING: u8 = 0x6;
const WINDOW_UPDATE: u8 = 0x8;
const CONTINUATION: u8 = 0x9;
const ACK: u8 = 0x1;
const END_HEADERS: u8 = 0x4;

/// What a `PING` carries, and its acknowledgement repeats.
type Payload = [u8; 8];

/// After how many bytes one turn of the connection loop stops reading. A
/// task's operations on sockets and timers all wait once it has done 128 of
/// them in one turn (tokio's cooperative budget): the h2 crate would spend
/// them all on a client that never stops sending, and leave none to the
/// exchanges, to the loop's timers and to what is to be written.
const AT_ONCE: usize = 64 * 1024;

/// What a read counts for at least, however little it brings.
const A_READ: usize = 2 * 1024;

/// The slowest reader that a closing connection waits for, in bytes a
/// second. Once the kernel has taken the last byte, nothing but time tells a
/// client that is still reading from one that has stopped.
const SLOWEST: u64 = 2 * 1024;

/// How long the slowest reader takes over `bytes`.
fn reading(bytes: usize) -> Duration {
    Duration::from_micros(bytes as u64 * 1_000_000 / SLOWEST)
}

/// What the connection loop reads of the watch.
#[derive(Debug)]
pub(crate) struct Track {
    /// When the field block being received began, while one is open.
    pub(crate) block_since: Cell<Option<Instant>>,
    /// When bytes last arrived.
    pub(crate) last_read: Cell<Instant>,
    /// When a response last moved on: the socket took bytes, or the client
    /// gave back window for bytes it has read, or it acknowledged a `PING`
    /// (any, while it had one to acknowledge).
    pub(crate) progress: Cell<Instant>,
    /// Bytes were offered to the socket since the last flush that completed,
    /// so some may still wait above it: in the h2 crate's frame buffer, or
    /// in the TLS stream's.
    pub(crate) unflushed: Cell<bool>,
    /// When a client that reads [`SLOWEST`] bytes a second has read all that
    /// was written; past once it had the time for it.
    all_by: Cell<Instant>,
    /// When it has come to the last `PING` written.
    ping_by: Cell<Instant>,
    /// What it carried, until the client has acknowledged it.
    asked: Cell<Option<Payload>>,
    /// Bytes written since the last `PING`.
    behind: Cell<usize>,
    /// What is left of [`AT_ONCE`] in this turn of the connection loop, or
    /// before the first, when the h2 crate reads the preface and no more.
    left: Cell<usize>,
    /// The write side of the socket is shut.
    pub(crate) shut: Cell<bool>,
    /// Once the write side is shut, the connection is not over until the
    /// client has closed its side too.
    ///
    /// The kernel may still hold much of the last responses when everything
    /// has been written. A socket closed then is reset by the next frame
    /// its client sends (a `WINDOW_UPDATE` for what it has just read), and
    /// what the kernel held is lost. Reading on prevents that (RFC 9112
    /// §9.6 describes the same for HTTP/1.1).
    pub(crate) linger: Cell<bool>,
}

impl Track {
    fn new() -> Track {
        // However few bytes of the preface come at a time.
        const { assert!(PREFACE.len() * A_READ <= AT_ONCE) };
        let now = Instant::now();
        Track {
            block_since: Cell::new(None),
            last_read: Cell::new(now),
            progress: Cell::new(now),
            unflushed: Cell::new(false),
            all_by: Cell::new(now),
            ping_by: Cell::new(now),
            asked: Cell::new(None),
            behind: Cell::new(0),
            left: Cell::new(AT_ONCE),
            shut: Cell::new(false),
            linger: Cell::new(false),
        }
    }

    /// A turn of the connection loop begins, and may read [`AT_ONCE`].
    pub(crate) fn turn(&self) {
        self.left.set(AT_ONCE);
    }

    /// Stopping began: progress is counted from now. `more` when the client
    /// is still to be sent part of a response.
    pub(crate) fn stopping(&self, more: bool) {
        self.progress.set(Instant::now());
        self.linger.set(more);
    }

    /// When a client that reads no slower than [`SLOWEST`] has read what it
    /// was sent, as far as it answers for it: up to the last `PING` until it
    /// has acknowledged that, everything afterwards.
    ///
    /// So a client that acknowledges nothing is given no time for what
    /// follows the `PING`, and nothing it sends or makes the server write
    /// instead moves this.
    pub(crate) fn read_by(&self) -> Instant {
        if self.asked.get().is_some() {
            self.ping_by.get()
        } else {
            self.all_by.get()
        }
    }

    /// The socket took `bytes` at `now`; if a `PING` that asks for an answer
    /// ends with them, `ping` is what it carries.
    fn wrote(&self, bytes: usize, ping: Option<Payload>, now: Instant) {
        self.progress.set(now);
        self.all_by.set(self.all_by.get().max(now) + reading(bytes));
        if ping.is_some() {
            self.asked.set(ping);
            self.ping_by.set(self.all_by.get());
            self.behind.set(0);
        } else {
            self.behind.set(self.behind.get().saturating_add(bytes));
        }
    }

    /// The client acknowledged a `PING` that carried `ping`, while it had
    /// one to acknowledge. If that was the last one written, the client has
    /// read all that was written ahead of it, and only what was written
    /// behind it is left, however much the connection has carried. Any other,
    /// sent earlier or never, does not say how far the client has come to the
    /// last (the h2 crate too goes by what it carries).
    fn acknowledged(&self, ping: Payload, now: Instant) {
        let Some(last) = self.asked.get() else {
            return;
        };
        self.progress.set(now);
        if ping == last {
            self.asked.set(None);
            self.all_by.set(now + reading(self.behind.get()));
        }
    }
}

/// Where the watcher is in the frames written: it looks for `PING`s.
#[derive(Debug, Default)]
struct Pings {
    /// The current frame's header and, if it is a `PING`, what it carries.
    frame: [u8; 17],
    /// How many bytes of those have passed.
    len: usize,
    /// Payload bytes of any other frame still to pass.
    payload: usize,
}

impl Pings {
    /// Passes `bytes`: what the last `PING` carries that asks for an answer
    /// and ends in them, and how many of them follow it.
    fn see(&mut self, mut bytes: &[u8]) -> Option<(Payload, usize)> {
        let mut last = None;
        while let [first, rest @ ..] = bytes {
            if self.payload > 0 {
                let n = self.payload.min(bytes.len());
                self.payload -= n;
                bytes = &bytes[n..];
                continue;
            }
            self.frame[self.len] = *first;
            self.len += 1;
            bytes = rest;
            let [a, b, c, kind, flags, _, _, _, _, ping @ ..] = self.frame;
            if self.len == 17 {
                self.len = 0;
                last = Some((ping, bytes.len()));
            } else if self.len == 9 && (kind != PING || flags & ACK != 0) {
                self.len = 0;
                self.payload = u32::from_be_bytes([0, a, b, c]) as usize;
            }
        }
        last
    }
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
    /// It acknowledges a `PING`: what it carries, as far as that has passed.
    answer: Option<Payload>,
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
            answer: None,
        }
    }

    /// Passes `bytes`, read at `now`, noting in `track` what it asks for.
    fn see(&mut self, mut bytes: &[u8], now: Instant, track: &Track) {
        while !bytes.is_empty() {
            if self.preface > 0 {
                let n = self.preface.min(bytes.len());
                self.preface -= n;
                bytes = &bytes[n..];
                continue;
            }
            if self.payload > 0 {
                let left = self.payload as usize;
                let n = left.min(bytes.len());
                if let Some(answer) = &mut self.answer {
                    let at = answer.len() - left;
                    answer[at..at + n].copy_from_slice(&bytes[..n]);
                }
                self.payload -= n as u32;
                bytes = &bytes[n..];
                if self.payload == 0 {
                    if self.ends_block {
                        track.block_since.set(None);
                        self.ends_block = false;
                    }
                    if let Some(answer) = self.answer.take() {
                        track.acknowledged(answer, now);
                    }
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
                match kind {
                    WINDOW_UPDATE => track.progress.set(now),
                    // Any other length is an error to the h2 crate.
                    PING if flags & ACK != 0 && len == 8 => self.answer = Some([0; 8]),
                    _ => {}
                }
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
    pings: Pings,
    track: Rc<Track>,
}

impl<IO> Tracked<IO> {
    pub(crate) fn new(io: IO, prefix: &'static [u8]) -> (Tracked<IO>, Rc<Track>) {
        let track = Rc::new(Track::new());
        let tracked = Tracked {
            io,
            prefix,
            replayed: 0,
            frames: Frames::new(),
            pings: Pings::default(),
            track: track.clone(),
        };
        (tracked, track)
    }

    /// Notes bytes read from the client.
    fn see(&mut self, new: &[u8]) {
        if !new.is_empty() {
            let now = Instant::now();
            self.track.last_read.set(now);
            self.frames.see(new, now, &self.track);
        }
    }

    /// Notes what came of offering `bufs` to the socket.
    fn offered(&mut self, bufs: &[io::IoSlice<'_>], written: &Poll<io::Result<usize>>) {
        self.track.unflushed.set(true);
        let Poll::Ready(Ok(taken @ 1..)) = *written else {
            return;
        };
        let now = Instant::now();
        // Bytes not looked at yet, and those not reckoned yet: what goes out
        // in one write with a `PING` is ahead of it or behind it.
        let (mut left, mut rest) = (taken, taken);
        for buf in bufs {
            let part = &buf[..buf.len().min(left)];
            left -= part.len();
            if let Some((ping, after)) = self.pings.see(part) {
                let behind = after + left;
                self.track.wrote(rest - behind, Some(ping), now);
                rest = behind;
            }
        }
        self.track.wrote(rest, None, now);
    }
}

impl<IO: AsyncRead + Unpin> Tracked<IO> {
    /// Reads from the socket, unless this turn of the connection loop has
    /// read enough. The next one then goes on, once the runtime has looked at
    /// its sockets and timers and at the other tasks.
    fn read(&mut self, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let left = self.track.left.get();
        if left == 0 {
            return pin!(tokio::task::yield_now()).poll(cx).map(Ok);
        }
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, buf))?;
        let read = buf.filled().len() - before;
        self.track.left.set(left.saturating_sub(read.max(A_READ)));
        Poll::Ready(Ok(()))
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
            ready!(this.read(cx, buf))?;
        }
        this.see(&buf.filled()[before..]);
        Poll::Ready(Ok(()))
    }
}

impl<IO: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Tracked<IO> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.io).poll_write(cx, buf);
        this.offered(&[io::IoSlice::new(buf)], &written);
        written
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.io).poll_write_vectored(cx, bufs);
        this.offered(bufs, &written);
        written
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(Pin::new(&mut this.io).poll_flush(cx))?;
        this.track.unflushed.set(false);
        Poll::Ready(Ok(()))
    }

    /// Shuts the write side; then, with [`Track::linger`], discards what the
    /// client still sends until it closes its side. How long that may take
    /// is the connection loop's to decide: it drops the connection.
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.track.shut.get() {
            this.track.unflushed.set(true);
            ready!(Pin::new(&mut this.io).poll_shutdown(cx))?;
            this.track.unflushed.set(false);
            this.track.shut.set(true);
        }
        // The h2 crate reads no more frames, so no field block is late.
        this.track.block_since.set(None);
        while this.track.linger.get() {
            let mut sink = [0u8; 1024];
            let mut buf = ReadBuf::new(&mut sink);
            let read = ready!(this.read(cx, &mut buf));
            if read.is_err() || buf.filled().is_empty() {
                break;
            }
            this.see(buf.filled());
            this.track.block_since.set(None);
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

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

    #[test]
    fn a_field_block_is_open_from_its_first_frame_to_end_headers() {
        let t = Track::new();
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

    #[tokio::test]
    async fn what_a_response_still_owes_and_its_progress_are_noted() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // A transport that holds 8 bytes.
        let (mut client, server) = tokio::io::duplex(8);
        let (mut tracked, t) = Tracked::new(server, b"");
        assert!(!t.unflushed.get());
        t.stopping(true);
        let began = t.progress.get();
        tracked.write_all(&[1; 8]).await.unwrap();
        assert!(t.unflushed.get(), "written, not flushed");
        assert!(t.progress.get() > began);
        tracked.flush().await.unwrap();
        assert!(!t.unflushed.get());
        // The next byte finds the transport full: offered, not taken.
        let progress = t.progress.get();
        let full = poll_fn(|cx| Poll::Ready(Pin::new(&mut tracked).poll_write(cx, &[2]))).await;
        assert!(full.is_pending());
        assert!(t.unflushed.get());
        assert_eq!(t.progress.get(), progress);
        client.read_exact(&mut [0; 8]).await.unwrap();
        tracked.flush().await.unwrap();

        // Told to, the end waits for the client's own; what it sends until
        // then is passed over, a `WINDOW_UPDATE` as a sign of reading.
        let turns = t.clone();
        let mut end = Box::pin(poll_fn(move |cx| {
            turns.turn();
            Pin::new(&mut tracked).poll_shutdown(cx)
        }));
        assert!(
            poll_fn(|cx| Poll::Ready(end.as_mut().poll(cx)))
                .await
                .is_pending()
        );
        assert!(t.shut.get() && !t.unflushed.get());
        let progress = t.progress.get();
        let sent = async {
            client.write_all(PREFACE).await.unwrap();
            client.write_all(&frame(HEADERS, 0, &[1])).await.unwrap();
            client
                .write_all(&frame(WINDOW_UPDATE, 0, &[0; 4]))
                .await
                .unwrap();
            drop(client);
        };
        let (ended, ()) = tokio::join!(end, sent);
        ended.unwrap();
        assert!(t.progress.get() > progress);
        assert_eq!(t.block_since.get(), None, "no field block is awaited");
    }

    /// What two `PING`s carry: a keep-alive one, and the closing one.
    const EARLIER: Payload = *b"alive???";
    const CLOSING: Payload = *b"goodbye!";

    /// A `PING` or its acknowledgement.
    fn ping(flags: u8, carries: Payload) -> Vec<u8> {
        frame(PING, flags, &carries)
    }

    #[test]
    fn pings_are_found_however_the_frames_are_cut() {
        // A payload that looks like a `PING`, and an acknowledgement.
        let mut wire = frame(0x0, 0, &ping(0, *b"in DATA!"));
        wire.extend(ping(0, EARLIER));
        wire.extend(frame(0x4, ACK, &[]));
        wire.extend(ping(ACK, *b"its own?"));
        wire.extend(ping(0, CLOSING));
        for size in 1..=wire.len() {
            let mut pings = Pings::default();
            let mut found = Vec::new();
            for (at, part) in wire.chunks(size).enumerate() {
                // The last of those that end in one piece.
                if let Some((ping, after)) = pings.see(part) {
                    let end = at * size + part.len() - after;
                    assert!(wire[..end].ends_with(&ping), "in pieces of {size}");
                    found.push(ping);
                }
            }
            let both = [EARLIER, CLOSING];
            assert!(both.ends_with(&found), "in pieces of {size}: {found:?}");
            assert_eq!(found.last(), Some(&CLOSING), "in pieces of {size}");
            assert!(size > 17 || found == both, "in pieces of {size}");
        }
    }

    #[test]
    fn an_answer_is_known_by_what_it_carries_however_it_is_cut() {
        for size in 1..=17 {
            let t = Track::new();
            let start = t.read_by();
            let mut frames = Frames::new();
            frames.see(PREFACE, start, &t);
            t.wrote(17, Some(EARLIER), start);
            t.wrote(17, Some(CLOSING), start);
            t.wrote(SLOWEST as usize, None, start);
            let waited = t.read_by();
            assert_eq!(waited, start + 2 * reading(17));
            // For the `PING` before the last, twice; for none; not an answer.
            let others = [
                ping(ACK, EARLIER),
                ping(ACK, EARLIER),
                ping(ACK, *b"whatever"),
                ping(ACK, *b"goodbye?"),
                ping(0, CLOSING),
            ];
            let soon = start + Duration::from_millis(1);
            for piece in others.concat().chunks(size) {
                frames.see(piece, soon, &t);
                // What the server writes for the client's own.
                t.wrote(17, None, soon);
            }
            assert_eq!(t.read_by(), waited, "in pieces of {size}");
            for piece in ping(ACK, CLOSING).chunks(size) {
                frames.see(piece, soon, &t);
            }
            assert!(t.read_by() > soon + Duration::from_secs(1), "{size}");
        }
    }

    #[tokio::test]
    async fn only_what_the_socket_took_is_reckoned() {
        // A transport that holds a `PING` and a byte of the next frame.
        let (_client, server) = tokio::io::duplex(18);
        let (mut tracked, t) = Tracked::new(server, b"");
        let (first, second) = (ping(0, EARLIER), ping(0, CLOSING));
        let bufs = [io::IoSlice::new(&first), io::IoSlice::new(&second)];
        let write = |cx: &mut Context<'_>| Pin::new(&mut tracked).poll_write_vectored(cx, &bufs);
        let taken = poll_fn(write).await.unwrap();
        assert!(taken <= 18, "{taken}");
        assert_eq!(t.asked.get(), Some(EARLIER));
    }

    #[test]
    fn what_shares_a_write_with_a_ping_is_ahead_of_it_or_behind_it() {
        const SECOND: usize = SLOWEST as usize;
        // A second's reading, a `PING`, and four seconds' more.
        let ahead = frame(0x0, 0, &[0; SECOND - 9]);
        let behind = frame(0x0, 0, &[0; 4 * SECOND - 9]);
        let wire = [ahead, ping(0, CLOSING), behind].concat();
        let end = SECOND + 17;
        for cut in [0, 1, SECOND, SECOND + 5, end, end + 1, wire.len()] {
            let (mut tracked, t) = Tracked::new((), b"");
            let (first, second) = wire.split_at(cut);
            let bufs = [io::IoSlice::new(first), io::IoSlice::new(second)];
            let before = Instant::now();
            tracked.offered(&bufs, &Poll::Ready(Ok(wire.len())));
            let after = Instant::now();
            let up_to_it = before + reading(end)..=after + reading(end);
            assert!(up_to_it.contains(&t.read_by()), "cut at {cut}");
            t.acknowledged(CLOSING, after);
            assert_eq!(t.read_by(), after + reading(4 * SECOND), "cut at {cut}");
        }
    }

    #[test]
    fn a_client_answers_for_what_it_read_by_acknowledging_a_ping() {
        const SECOND: Duration = Duration::from_secs(1);
        let bytes = |seconds: u64| (seconds * SLOWEST) as usize;
        let t = Track::new();
        let start = t.read_by();
        // Six seconds' reading, a `PING` behind it, and five seconds' more.
        t.wrote(bytes(5), None, start);
        t.wrote(bytes(1), Some(CLOSING), start);
        t.wrote(bytes(5), None, start);
        assert_eq!(t.read_by(), start + 6 * SECOND, "up to the PING");
        // Whatever else the client sends or makes the server write.
        let mut frames = Frames::new();
        frames.see(PREFACE, start, &t);
        for sent in [ping(0, CLOSING), frame(WINDOW_UPDATE, 0, &[0, 0, 0, 1])] {
            frames.see(&sent, start + 2 * SECOND, &t);
        }
        t.wrote(bytes(1), None, start + 2 * SECOND);
        assert_eq!(t.read_by(), start + 6 * SECOND);
        // Its answer leaves what follows, whether it comes sooner than
        // reckoned or later.
        frames.see(&ping(ACK, CLOSING), start + 3 * SECOND, &t);
        assert_eq!(t.read_by(), start + (3 + 5 + 1) * SECOND);
        assert_eq!(t.progress.get(), start + 3 * SECOND, "it has read on");
        // One that nobody asked for says nothing.
        let before = t.read_by();
        frames.see(&ping(ACK, CLOSING), start + 4 * SECOND, &t);
        assert_eq!(t.read_by(), before);
        assert_eq!(t.progress.get(), start + 3 * SECOND);
        // Nor does the first of two say how far it has come to the second,
        // though it has read on.
        t.wrote(bytes(1), Some(EARLIER), before);
        t.wrote(bytes(1), Some(CLOSING), before);
        frames.see(&ping(ACK, EARLIER), before + 3 * SECOND, &t);
        assert_eq!(t.read_by(), before + 2 * SECOND);
        assert_eq!(t.progress.get(), before + 3 * SECOND);
        frames.see(&ping(ACK, CLOSING), before + 3 * SECOND, &t);
        assert_eq!(t.read_by(), before + 3 * SECOND);
    }

    #[test]
    fn a_ping_after_an_early_answer_still_has_the_rest_ahead_of_it() {
        let t = Track::new();
        let start = t.read_by();
        t.wrote(SLOWEST as usize, Some(EARLIER), start);
        t.wrote(SLOWEST as usize, Some(CLOSING), start);
        // The answer to the first says nothing of the bytes up to the second.
        t.acknowledged(EARLIER, start);
        t.wrote(0, Some(CLOSING), start);
        assert_eq!(t.read_by(), start + Duration::from_secs(2));
    }

    #[test]
    fn all_that_a_long_connection_carried_is_over_with_its_answer() {
        let t = Track::new();
        let start = t.read_by();
        t.wrote(1 << 30, None, start);
        t.wrote(17, Some(CLOSING), start);
        t.wrote(SLOWEST as usize, None, start);
        // Nobody has said that any of it was read.
        assert_eq!(t.read_by(), start + reading(1 << 30) + reading(17));
        // The answer says so of all but what is behind the `PING`.
        let soon = start + Duration::from_millis(1);
        t.acknowledged(CLOSING, soon);
        assert_eq!(t.read_by(), soon + reading(SLOWEST as usize));
    }

    #[tokio::test]
    async fn a_turn_reads_so_much_and_the_next_goes_on() {
        use tokio::io::AsyncWriteExt;
        const PATIENCE: Duration = Duration::from_secs(10);
        // What the client sent, how much of it a read takes in, and how often
        // a turn then reads.
        for (sent, at_once, often) in [
            (3 * AT_ONCE, AT_ONCE / 4, 4),
            (3 * AT_ONCE / A_READ, 1, AT_ONCE / A_READ),
        ] {
            let (mut client, server) = tokio::io::duplex(sent);
            let (mut tracked, t) = Tracked::new(server, b"");
            client.write_all(&vec![0; sent]).await.unwrap();
            let mut turns = Vec::new();
            let all = poll_fn(|cx| {
                t.turn();
                turns.push(0);
                while turns.iter().sum::<usize>() < 3 * often {
                    let mut part = vec![0; at_once];
                    let mut buf = ReadBuf::new(&mut part);
                    ready!(Pin::new(&mut tracked).poll_read(cx, &mut buf)).unwrap();
                    *turns.last_mut().unwrap() += 1;
                }
                Poll::Ready(())
            });
            // Nothing but the turn before wakes the task.
            let all = tokio::time::timeout(PATIENCE, all).await;
            all.expect("each turn asks for the next");
            assert_eq!(turns, [often; 3], "{at_once} at once");
        }
    }

    #[test]
    fn time_that_passed_was_time_to_read() {
        const SECOND: Duration = Duration::from_secs(1);
        let t = Track::new();
        let start = t.read_by();
        t.wrote(2 * SLOWEST as usize, None, start);
        // A second later, one of the two is left; ten later, none.
        t.wrote(SLOWEST as usize, None, start + SECOND);
        assert_eq!(t.read_by(), start + 3 * SECOND);
        t.wrote(SLOWEST as usize, None, start + 10 * SECOND);
        assert_eq!(t.read_by(), start + 11 * SECOND);
    }

    #[test]
    fn a_headers_frame_with_end_headers_is_open_until_its_last_byte() {
        let t = Track::new();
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
