//! One HTTP/2 connection: frames read and checked (RFC 9113), each new
//! stream handed to an exchange polled in the connection's own task, the
//! output written in order, and the connection-wide limits (idle, head and
//! ping timeouts, reset floods, a stalled socket, shutdown).
//!
//! Bytes are read into a buffer sized to what arrived, and the buffer is
//! dropped once every frame in it has been taken; DATA payloads of 4 KiB or
//! more are handed to their streams as slices of it, smaller ones as
//! copies, so that a small payload never holds a large buffer alive.
//!
//! Rejected: a read buffer of fixed size kept for the connection's life.
//! It is simpler, but an idle connection would hold it; and a frame larger
//! than it would need a second buffer anyway.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::{Buf, Bytes, BytesMut};
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::core::{Conn, Recv, Stream};
use super::exchange::{Shared, exchange};
use super::frame::{DEFAULT_WINDOW, HEADER_LEN, Head, MAX_FRAME, MAX_FRAME_LIMIT, MAX_WINDOW};
use super::frame::{Reason, flag, kind, setting};
use super::hpack::Decoder;
use super::request::{Builder, ReqHead};
use crate::api::{BodyError, ConnectionInfo, ConnectionLimits, Handler, RefusalCause, Signals};
use crate::limits::{ConnectionConfig, ConnectionEnd, Exchanges, LINGER, Timer};

/// The payload of the driver's keep-alive `PING`.
const PING: [u8; 8] = *b"ryo-ping";

/// The payload of the `PING` that follows a first, announcing `GOAWAY`.
const STOP: [u8; 8] = *b"ryo-stop";

/// The stream identifier of an announcing `GOAWAY`: every stream.
const EVERY_STREAM: u32 = 0x7fff_ffff;

/// How many recently closed streams are remembered, so that late frames on
/// them are answered as RFC 9113 §5.1 says.
const REMEMBERED: usize = 8;

/// The most read from the socket at a time into a new buffer.
const READ: usize = 4096;

/// DATA payloads shorter than this are copied out of the read buffer.
const SHARE: usize = 4096;

/// How a remembered stream closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gone {
    /// The driver reset it: late frames are ignored.
    WeReset,
    /// The client reset it: frames on it are a stream error.
    PeerReset,
    /// It ended both ways: frames on it are a connection error.
    Ended,
}

/// A connection error: `GOAWAY` with this code, and the end it means.
#[derive(Debug)]
struct Fatal(Reason, ConnectionEnd);

impl Fatal {
    fn protocol() -> Fatal {
        Fatal(Reason::PROTOCOL_ERROR, ConnectionEnd::ProtocolError)
    }

    fn of(reason: Reason) -> Fatal {
        Fatal(reason, ConnectionEnd::ProtocolError)
    }

    fn head_too_large() -> Fatal {
        Fatal(
            Reason::ENHANCE_YOUR_CALM,
            ConnectionEnd::Refused(RefusalCause::HeadTooLarge),
        )
    }
}

/// A field block waiting for its `CONTINUATION` frames.
#[derive(Debug)]
struct Block {
    stream: u32,
    end_stream: bool,
    self_dep: bool,
    data: Vec<u8>,
    /// The block's bytes with a frame header's worth for each
    /// `CONTINUATION`, so that empty frames count too.
    charged: usize,
    since: Instant,
}

/// The protocol state of one connection.
struct Proto<'l> {
    conn: Rc<Conn>,
    limits: &'l ConnectionLimits,
    /// Streams open or half-closed.
    streams: Vec<Rc<Stream>>,
    remembered: [(u32, Gone); REMEMBERED],
    next_remembered: usize,
    /// The highest stream the client has opened.
    last_id: u32,
    /// The highest stream handed to an exchange.
    served: u32,
    decoder: Decoder,
    block: Option<Block>,
    /// The client's first `SETTINGS` has arrived.
    settled: bool,
    /// The client has acknowledged the driver's `SETTINGS`.
    acked: bool,
    /// The final `GOAWAY` was sent: new streams are not served.
    goaway: bool,
    /// When a graceful close was announced (a first `GOAWAY` for every
    /// stream, and a `PING`), until the final `GOAWAY`.
    announced: Option<Instant>,
    /// The client sent `GOAWAY`.
    peer_goaway: bool,
    /// New streams, for the loop to hand to exchanges.
    accepted: Vec<(Rc<Stream>, ReqHead)>,
    /// When the keep-alive `PING` was sent, while unanswered.
    ping_out: Option<Instant>,
    /// The events of every live exchange.
    fan: Exchanges,
}

impl<'l> Proto<'l> {
    fn new(conn: Rc<Conn>, limits: &'l ConnectionLimits) -> Proto<'l> {
        Proto {
            conn,
            limits,
            streams: Vec::new(),
            remembered: [(0, Gone::Ended); REMEMBERED],
            next_remembered: 0,
            last_id: 0,
            served: 0,
            decoder: Decoder::default(),
            block: None,
            settled: false,
            acked: false,
            goaway: false,
            announced: None,
            peer_goaway: false,
            accepted: Vec::new(),
            ping_out: None,
            fan: Exchanges::new(),
        }
    }

    fn find(&self, id: u32) -> Option<Rc<Stream>> {
        self.streams.iter().find(|s| s.id() == id).cloned()
    }

    fn remembered(&self, id: u32) -> Option<Gone> {
        self.remembered
            .iter()
            .find(|(i, _)| *i == id && id != 0)
            .map(|(_, g)| *g)
    }

    fn remember(&mut self, id: u32, gone: Gone) {
        self.remembered[self.next_remembered] = (id, gone);
        self.next_remembered = (self.next_remembered + 1) % REMEMBERED;
    }

    /// Whether `id` names a stream the client has not opened: an even one
    /// (the server's, and this server opens none) or one above the last.
    fn idle(&self, id: u32) -> bool {
        id.is_multiple_of(2) || id > self.last_id
    }

    /// Drops the streams that have closed, remembering how.
    fn retire(&mut self) {
        let mut i = 0;
        while i < self.streams.len() {
            if self.streams[i].is_closed() {
                let s = self.streams.swap_remove(i);
                let st = s.state();
                let gone = if st.we_reset {
                    Gone::WeReset
                } else if st.peer_reset.is_some() {
                    Gone::PeerReset
                } else {
                    Gone::Ended
                };
                let id = st.id;
                drop(st);
                self.remember(id, gone);
            } else {
                i += 1;
            }
        }
        if self.streams.is_empty() && self.streams.capacity() > 0 {
            self.streams = Vec::new();
        }
        if self.accepted.is_empty() && self.accepted.capacity() > 0 {
            self.accepted = Vec::new();
        }
    }

    /// Resets a stream that is not open (refused, malformed or closed).
    fn reset_closed(&mut self, id: u32, reason: Reason) {
        self.conn.core().out.reset(id, reason);
        self.remember(id, Gone::WeReset);
    }

    /// Resets an open stream for the client's error.
    fn reset_open(&self, s: &Stream, reason: Reason) {
        let mut core = self.conn.core();
        let mut st = s.state();
        if !st.we_reset && st.peer_reset.is_none() {
            Conn::reset_locked(&mut core, &mut st, reason);
        }
    }

    /// Begins a graceful close (RFC 9113 §6.8): a first `GOAWAY` for every
    /// stream and a `PING`. Streams the client opens before it sees them
    /// are still served; the final `GOAWAY` follows the `PING`'s answer.
    fn goaway(&mut self, now: Instant) {
        if !self.goaway && self.announced.is_none() {
            self.announced = Some(now);
            let mut core = self.conn.core();
            core.out.goaway(EVERY_STREAM, Reason::NO_ERROR);
            core.out.ping(STOP, false);
        }
    }

    /// The final `GOAWAY` (once): streams opened so far are served, later
    /// ones are not.
    fn final_goaway(&mut self) {
        if !self.goaway {
            self.goaway = true;
            let last = self.last_id;
            self.conn.core().out.goaway(last, Reason::NO_ERROR);
        }
    }

    /// Whether a graceful close waits for the final `GOAWAY`.
    fn closing_announced(&self) -> bool {
        self.announced.is_some() && !self.goaway
    }

    /// Ends the connection for an error: `GOAWAY` with `reason`, and every
    /// stream told.
    fn abort(&mut self, reason: Reason) {
        self.goaway = true;
        let last = self.served;
        self.conn.core().out.goaway(last, reason);
        self.fail_all();
    }

    /// The connection has gone or failed: every stream and every exchange
    /// is told, and the streams are forgotten (their exchanges keep them).
    fn fail_all(&mut self) {
        let mut core = self.conn.core();
        core.gone = true;
        for s in &self.streams {
            let mut st = s.state();
            st.end(Recv::Failed(BodyError::Incomplete));
            st.wake_all();
        }
        core.wake_waiting();
        drop(core);
        self.streams = Vec::new();
        self.block = None;
        self.fan.close_all();
    }

    /// The largest field block buffered for `CONTINUATION` frames.
    fn block_cap(&self) -> usize {
        (self.limits.head_bytes as usize).saturating_mul(2) + 1024
    }

    /// Takes one frame.
    fn frame(&mut self, head: Head, payload: Bytes, since: Instant) -> Result<(), Fatal> {
        // RFC 9113 §6.10: a field block is followed only by its own
        // CONTINUATION frames.
        if let Some(b) = &self.block
            && (head.kind != kind::CONTINUATION || head.stream != b.stream)
        {
            return Err(Fatal::protocol());
        }
        // RFC 9113 §3.4: the client's preface ends with a SETTINGS frame.
        if !self.settled && (head.kind != kind::SETTINGS || head.has(flag::ACK)) {
            return Err(Fatal::protocol());
        }
        match head.kind {
            kind::DATA => self.data(head, payload),
            kind::HEADERS => self.headers(head, &payload, since),
            kind::PRIORITY => self.priority(head, &payload),
            kind::RST_STREAM => self.rst_stream(head, &payload),
            kind::SETTINGS => self.settings(head, &payload),
            kind::PUSH_PROMISE => Err(Fatal::protocol()),
            kind::PING => self.ping(head, &payload),
            kind::GOAWAY => self.peer_goaway(head),
            kind::WINDOW_UPDATE => self.window_update(head, &payload),
            kind::CONTINUATION => self.continuation(head, &payload),
            // RFC 9113 §5.5: frames of unknown types are ignored.
            _ => Ok(()),
        }
    }

    fn data(&mut self, head: Head, mut payload: Bytes) -> Result<(), Fatal> {
        if head.stream == 0 || self.idle(head.stream) {
            return Err(Fatal::protocol());
        }
        let flow = payload.len();
        if head.has(flag::PADDED) {
            let Some(&pad) = payload.first() else {
                return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
            };
            if pad as usize >= flow {
                return Err(Fatal::protocol());
            }
            payload.advance(1);
            payload.truncate(flow - 1 - pad as usize);
        }
        {
            let mut core = self.conn.core();
            core.recv_window -= flow as i64;
            if core.recv_window < 0 {
                return Err(Fatal::of(Reason::FLOW_CONTROL_ERROR));
            }
        }
        let Some(s) = self.find(head.stream) else {
            self.conn.core().give_back(flow);
            return match self.remembered(head.stream) {
                Some(Gone::WeReset) | None => Ok(()),
                Some(Gone::PeerReset) => {
                    self.reset_closed(head.stream, Reason::STREAM_CLOSED);
                    Ok(())
                }
                Some(Gone::Ended) => Err(Fatal::of(Reason::STREAM_CLOSED)),
            };
        };
        let mut core = self.conn.core();
        let mut st = s.state();
        if st.peer_reset.is_some() {
            // RFC 9113 §5.1: a frame after the client's own reset.
            core.give_back(flow);
            core.out.reset(st.id, Reason::STREAM_CLOSED);
            return Ok(());
        }
        if st.we_reset {
            core.give_back(flow);
            return Ok(());
        }
        if st.recv != Recv::Open {
            // Half-closed (remote), RFC 9113 §5.1.
            core.give_back(flow);
            Conn::reset_locked(&mut core, &mut st, Reason::STREAM_CLOSED);
            return Ok(());
        }
        st.recv_window -= flow as i64;
        if st.recv_window < 0 {
            core.give_back(flow);
            Conn::reset_locked(&mut core, &mut st, Reason::FLOW_CONTROL_ERROR);
            return Ok(());
        }
        st.received += payload.len() as u64;
        if st.declared.is_some_and(|d| st.received > d) {
            // RFC 9113 §8.1.1: DATA beyond `content-length`.
            core.give_back(flow);
            Conn::reset_locked(&mut core, &mut st, Reason::PROTOCOL_ERROR);
            return Ok(());
        }
        let padding = flow - payload.len();
        if padding > 0 {
            // Padding is never taken by a handler: it is given back at once.
            core.give_back(padding);
            st.recv_window += padding as i64;
            core.out.window_update(st.id, padding as u32);
        }
        if payload.len() < SHARE {
            payload = Bytes::copy_from_slice(&payload);
        }
        st.push(payload);
        if head.has(flag::END_STREAM) {
            match st.declared {
                Some(d) if st.received != d => {
                    Conn::reset_locked(&mut core, &mut st, Reason::PROTOCOL_ERROR);
                }
                _ => st.end(Recv::Ended),
            }
        }
        Ok(())
    }

    fn headers(&mut self, head: Head, payload: &[u8], since: Instant) -> Result<(), Fatal> {
        if head.stream == 0 || head.stream.is_multiple_of(2) {
            return Err(Fatal::protocol());
        }
        let mut p = payload;
        let mut pad = 0;
        if head.has(flag::PADDED) {
            let Some((&n, rest)) = p.split_first() else {
                return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
            };
            pad = n as usize;
            p = rest;
        }
        let mut self_dep = false;
        if head.has(flag::PRIORITY) {
            if p.len() < 5 {
                return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
            }
            let dep = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff;
            self_dep = dep == head.stream;
            p = &p[5..];
        }
        if pad > p.len() {
            return Err(Fatal::protocol());
        }
        let fragment = &p[..p.len() - pad];
        let end_stream = head.has(flag::END_STREAM);
        if head.has(flag::END_HEADERS) {
            return self.block_done(head.stream, end_stream, self_dep, fragment);
        }
        if fragment.len() > self.block_cap() {
            return Err(Fatal::head_too_large());
        }
        self.block = Some(Block {
            stream: head.stream,
            end_stream,
            self_dep,
            data: fragment.to_vec(),
            charged: fragment.len(),
            since,
        });
        Ok(())
    }

    fn continuation(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        let cap = self.block_cap();
        let Some(block) = self.block.as_mut() else {
            return Err(Fatal::protocol());
        };
        block.data.extend_from_slice(payload);
        block.charged += HEADER_LEN + payload.len();
        if block.charged > cap {
            return Err(Fatal::head_too_large());
        }
        if !head.has(flag::END_HEADERS) {
            return Ok(());
        }
        let Some(b) = self.block.take() else {
            return Err(Fatal::protocol());
        };
        self.block_done(b.stream, b.end_stream, b.self_dep, &b.data)
    }

    fn decode(&mut self, block: &[u8], b: &mut Builder) -> Result<(), Fatal> {
        self.decoder
            .decode(block, &mut |n, v| b.field(n, v))
            .map_err(|_| Fatal::of(Reason::COMPRESSION_ERROR))
    }

    /// A complete field block: trailers on an open stream, a new stream, or
    /// a block that is only decoded, to keep HPACK in step.
    fn block_done(
        &mut self,
        id: u32,
        end_stream: bool,
        self_dep: bool,
        block: &[u8],
    ) -> Result<(), Fatal> {
        if let Some(s) = self.find(id) {
            let mut b = Builder::trailers(self.limits);
            self.decode(block, &mut b)?;
            let mut core = self.conn.core();
            let mut st = s.state();
            if st.peer_reset.is_some() {
                core.out.reset(st.id, Reason::STREAM_CLOSED);
                return Ok(());
            }
            if st.we_reset {
                return Ok(());
            }
            let reason = if st.recv != Recv::Open {
                Some(Reason::STREAM_CLOSED)
            } else if !end_stream || b.is_malformed() || self_dep {
                // RFC 9113 §8.1: a field block after the head is the
                // trailers, and ends the stream.
                Some(Reason::PROTOCOL_ERROR)
            } else {
                st.declared
                    .filter(|&d| d != st.received)
                    .map(|_| Reason::PROTOCOL_ERROR)
            };
            match reason {
                Some(r) => Conn::reset_locked(&mut core, &mut st, r),
                None => st.end(Recv::Ended),
            }
            return Ok(());
        }
        if id <= self.last_id {
            let mut b = Builder::trailers(self.limits);
            self.decode(block, &mut b)?;
            return match self.remembered(id) {
                Some(Gone::WeReset) => Ok(()),
                Some(Gone::PeerReset) => {
                    self.reset_closed(id, Reason::STREAM_CLOSED);
                    Ok(())
                }
                Some(Gone::Ended) => Err(Fatal::of(Reason::STREAM_CLOSED)),
                // RFC 9113 §5.1.1: a stream identifier that went down.
                None => Err(Fatal::protocol()),
            };
        }
        let mut b = Builder::request(self.limits);
        self.decode(block, &mut b)?;
        self.last_id = id;
        if self.goaway {
            // After GOAWAY: not served, so the client may retry it.
            return Ok(());
        }
        if self_dep {
            self.reset_closed(id, Reason::PROTOCOL_ERROR);
            return Ok(());
        }
        let open = self.streams.iter().filter(|s| !s.is_closed()).count();
        if open >= self.limits.streams as usize {
            self.reset_closed(id, Reason::REFUSED_STREAM);
            return Ok(());
        }
        let Some((head, declared)) = b.finish() else {
            self.reset_closed(id, Reason::PROTOCOL_ERROR);
            return Ok(());
        };
        if end_stream && declared.is_some_and(|d| d != 0) {
            self.reset_closed(id, Reason::PROTOCOL_ERROR);
            return Ok(());
        }
        let peer_window = self.conn.core().peer_window;
        let recv_window = if self.acked {
            self.limits.stream_window
        } else {
            self.limits.stream_window.max(DEFAULT_WINDOW)
        };
        let stream = Rc::new(Stream::new(id, peer_window, recv_window, end_stream));
        stream.state().declared = declared;
        self.served = id;
        self.streams.push(stream.clone());
        self.accepted.push((stream, head));
        Ok(())
    }

    fn priority(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        if head.stream == 0 {
            return Err(Fatal::protocol());
        }
        let reason = if payload.len() != 5 {
            Some(Reason::FRAME_SIZE_ERROR)
        } else {
            let dep =
                u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) & 0x7fff_ffff;
            (dep == head.stream).then_some(Reason::PROTOCOL_ERROR)
        };
        if let Some(r) = reason {
            match self.find(head.stream) {
                Some(s) => self.reset_open(&s, r),
                None => self.reset_closed(head.stream, r),
            }
        }
        Ok(())
    }

    fn rst_stream(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        if head.stream == 0 || self.idle(head.stream) {
            return Err(Fatal::protocol());
        }
        let Ok(code) = <[u8; 4]>::try_from(payload) else {
            return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
        };
        if let Some(s) = self.find(head.stream) {
            self.conn.peer_reset(&s, Reason(u32::from_be_bytes(code)));
        }
        Ok(())
    }

    fn settings(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        if head.stream != 0 {
            return Err(Fatal::protocol());
        }
        if head.has(flag::ACK) {
            if !payload.is_empty() {
                return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
            }
            if !self.acked {
                // A stream window below the default applies from here: the
                // client may have sent against the default before (RFC 9113
                // §6.9.2), and the windows may go below zero.
                self.acked = true;
                let cut = DEFAULT_WINDOW.saturating_sub(self.limits.stream_window);
                for s in &self.streams {
                    s.state().recv_window -= i64::from(cut);
                }
            }
            return Ok(());
        }
        if !payload.len().is_multiple_of(6) {
            return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
        }
        let mut core = self.conn.core();
        let (settings, _) = payload.as_chunks::<6>();
        for s in settings {
            let id = u16::from_be_bytes([s[0], s[1]]);
            let value = u32::from_be_bytes([s[2], s[3], s[4], s[5]]);
            match id {
                setting::HEADER_TABLE_SIZE => core.encoder.table_size_changed(),
                setting::ENABLE_PUSH | setting::ENABLE_CONNECT_PROTOCOL if value > 1 => {
                    return Err(Fatal::protocol());
                }
                setting::INITIAL_WINDOW_SIZE => {
                    if i64::from(value) > MAX_WINDOW {
                        return Err(Fatal::of(Reason::FLOW_CONTROL_ERROR));
                    }
                    let delta = i64::from(value) - i64::from(core.peer_window);
                    core.peer_window = value;
                    for s in &self.streams {
                        let mut st = s.state();
                        st.send_window += delta;
                        if st.send_window > MAX_WINDOW {
                            return Err(Fatal::of(Reason::FLOW_CONTROL_ERROR));
                        }
                        if delta > 0 {
                            st.wake_send();
                        }
                    }
                }
                setting::MAX_FRAME_SIZE => {
                    if !(MAX_FRAME..=MAX_FRAME_LIMIT).contains(&value) {
                        return Err(Fatal::protocol());
                    }
                    core.peer_frame = value;
                }
                _ => {}
            }
        }
        core.out.head(0, kind::SETTINGS, flag::ACK, 0);
        self.settled = true;
        Ok(())
    }

    fn ping(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        if head.stream != 0 {
            return Err(Fatal::protocol());
        }
        let Ok(data) = <[u8; 8]>::try_from(payload) else {
            return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
        };
        if head.has(flag::ACK) {
            if data == PING {
                self.ping_out = None;
            } else if data == STOP {
                self.final_goaway();
            }
        } else {
            self.conn.core().out.ping(data, true);
        }
        Ok(())
    }

    fn peer_goaway(&mut self, head: Head) -> Result<(), Fatal> {
        if head.stream != 0 {
            return Err(Fatal::protocol());
        }
        if head.len < 8 {
            return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
        }
        self.peer_goaway = true;
        Ok(())
    }

    fn window_update(&mut self, head: Head, payload: &[u8]) -> Result<(), Fatal> {
        let Ok(inc) = <[u8; 4]>::try_from(payload) else {
            return Err(Fatal::of(Reason::FRAME_SIZE_ERROR));
        };
        let inc = u32::from_be_bytes(inc) & 0x7fff_ffff;
        if head.stream == 0 {
            if inc == 0 {
                return Err(Fatal::protocol());
            }
            let mut core = self.conn.core();
            core.send_window += i64::from(inc);
            if core.send_window > MAX_WINDOW {
                return Err(Fatal::of(Reason::FLOW_CONTROL_ERROR));
            }
            core.wake_waiting();
            return Ok(());
        }
        if self.idle(head.stream) {
            return Err(Fatal::protocol());
        }
        let s = self.find(head.stream);
        if inc == 0 {
            match s {
                Some(s) => self.reset_open(&s, Reason::PROTOCOL_ERROR),
                None => self.reset_closed(head.stream, Reason::PROTOCOL_ERROR),
            }
            return Ok(());
        }
        if let Some(s) = s {
            let over = {
                let mut st = s.state();
                st.send_window += i64::from(inc);
                st.wake_send();
                st.send_window > MAX_WINDOW
            };
            if over {
                self.reset_open(&s, Reason::FLOW_CONTROL_ERROR);
            }
        }
        Ok(())
    }
}

/// Shutdown as the connection sees it.
struct Stop<'a> {
    shutdown: Pin<Box<dyn Future<Output = Instant> + 'a>>,
    stopping: Option<Instant>,
    grace: Timer,
}

impl Stop<'_> {
    /// Notes the beginning of shutdown; `Some` the first time.
    fn poll(&mut self, cx: &mut Context<'_>) -> Option<Instant> {
        if self.stopping.is_some() {
            return None;
        }
        match self.shutdown.as_mut().poll(cx) {
            Poll::Ready(deadline) => {
                self.stopping = Some(deadline);
                self.grace.arm(deadline);
                Some(deadline)
            }
            Poll::Pending => None,
        }
    }
}

/// Reads what the socket has. An empty buffer is replaced by one sized to
/// what arrived (read through the stack); a buffer holding part of a frame
/// grows by `want` bytes.
fn poll_read<IO: AsyncRead + Unpin>(
    io: &mut IO,
    buf: &mut BytesMut,
    want: usize,
    cx: &mut Context<'_>,
) -> Poll<io::Result<usize>> {
    if buf.is_empty() {
        let mut stack = [0u8; READ];
        let mut rb = ReadBuf::new(&mut stack);
        return match Pin::new(io).poll_read(cx, &mut rb) {
            Poll::Ready(Ok(())) => {
                let n = rb.filled().len();
                *buf = BytesMut::from(rb.filled());
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Pending => Poll::Pending,
        };
    }
    let start = buf.len();
    buf.resize(start + want, 0);
    let mut rb = ReadBuf::new(&mut buf[start..]);
    let r = Pin::new(io).poll_read(cx, &mut rb);
    let n = rb.filled().len();
    match r {
        Poll::Ready(Ok(())) => {
            buf.truncate(start + n);
            Poll::Ready(Ok(n))
        }
        Poll::Ready(Err(e)) => {
            buf.truncate(start);
            Poll::Ready(Err(e))
        }
        Poll::Pending => {
            buf.truncate(start);
            Poll::Pending
        }
    }
}

/// Where the connection is in closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closing {
    /// Not yet.
    No,
    /// The write side is being shut.
    Shutting,
    /// The write side is shut; what still arrives is discarded until this
    /// deadline or `unread_drain` bytes.
    Draining(Instant),
}

/// The end of a read error.
fn read_end(e: &io::Error, busy: bool) -> ConnectionEnd {
    match e.kind() {
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::UnexpectedEof => {
            if busy {
                ConnectionEnd::PeerGone
            } else {
                ConnectionEnd::Closed
            }
        }
        kind => ConnectionEnd::Io(kind),
    }
}

/// Serves one HTTP/2 connection whose preface has been read.
pub(crate) async fn run<'a, IO, H>(
    mut io: IO,
    info: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: Pin<Box<dyn Future<Output = Instant> + 'a>>,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let conn = Rc::new(Conn::new(limits));
    {
        // The server's preface (RFC 9113 §3.4), and the connection window.
        let mut core = conn.core();
        core.out.settings(&[
            (setting::MAX_CONCURRENT_STREAMS, limits.streams),
            (setting::INITIAL_WINDOW_SIZE, limits.stream_window),
            (setting::MAX_HEADER_LIST_SIZE, limits.head_bytes),
            (setting::ENABLE_CONNECT_PROTOCOL, 1),
        ]);
        if limits.connection_window > DEFAULT_WINDOW {
            core.out
                .window_update(0, limits.connection_window - DEFAULT_WINDOW);
        }
    }
    let mut proto = Proto::new(conn.clone(), limits);
    let shared = Shared {
        info,
        config,
        handler,
        resets: Cell::new(0),
    };
    let mut exchanges: FuturesUnordered<Pin<Box<dyn Future<Output = ()> + '_>>> =
        FuturesUnordered::new();
    let mut stop = Stop {
        shutdown,
        stopping: None,
        grace: Timer::new(),
    };
    let start = Instant::now();
    let mut rbuf = BytesMut::new();
    // Bytes still missing from the frame at the front of the buffer.
    let mut need = READ;
    // When the first byte still in the buffer arrived.
    let mut partial_since: Option<Instant> = None;
    let mut last_read = start;
    let mut last_write = start;
    let mut idle_since = Some(start);
    let mut eof = false;
    let mut write_failed = false;
    // The connection failed (GOAWAY with an error, or the client gone):
    // no frame is read any more.
    let mut aborted = false;
    let mut drained = 0usize;
    let mut closing = Closing::No;
    // Set once the connection's end is decided: by the client, by a limit,
    // or by shutdown. The connection may still be closing.
    let mut end: Option<ConnectionEnd> = None;
    // Set once the socket is done with; the exchanges still running are
    // polled to their end (obligation 6).
    let mut done: Option<ConnectionEnd> = None;
    let mut timer = Timer::new();

    poll_fn(|cx| {
        conn.polling(cx, true);
        let r = loop {
            let now = Instant::now();
            let mut progress = false;

            if let Some(deadline) = stop.poll(cx) {
                proto.fan.shutdown(deadline);
                if done.is_none() {
                    proto.goaway(now);
                    end.get_or_insert(ConnectionEnd::Shutdown);
                }
                progress = true;
            }
            if stop.grace.poll_expired(cx).is_ready() {
                // Whatever still runs is abandoned.
                break Poll::Ready(ConnectionEnd::GraceExpired);
            }

            if let Some(e) = done {
                while let Poll::Ready(Some(())) = exchanges.poll_next_unpin(cx) {}
                if exchanges.is_empty() {
                    break Poll::Ready(e);
                }
                break Poll::Pending;
            }

            // Read, unless the client does not read what is written.
            let room = {
                let core = conn.core();
                core.out.len() < 2 * core.out_limit()
            };
            if !eof && room {
                match poll_read(&mut io, &mut rbuf, need.max(READ), cx) {
                    Poll::Ready(Ok(0)) => {
                        eof = true;
                        progress = true;
                    }
                    Poll::Ready(Ok(n)) => {
                        last_read = now;
                        partial_since.get_or_insert(now);
                        if let Closing::Draining(_) = closing {
                            drained += n;
                        }
                        progress = true;
                    }
                    Poll::Ready(Err(e)) => {
                        eof = true;
                        end.get_or_insert(read_end(&e, !exchanges.is_empty()));
                        progress = true;
                    }
                    Poll::Pending => {}
                }
            }

            // Frames.
            if aborted || closing != Closing::No {
                rbuf = BytesMut::new();
                partial_since = None;
            } else {
                let mut fatal = None;
                while rbuf.len() >= HEADER_LEN {
                    let head = Head::parse(&rbuf[..HEADER_LEN]);
                    if head.len > MAX_FRAME {
                        fatal = Some(Fatal::of(Reason::FRAME_SIZE_ERROR));
                        break;
                    }
                    let total = HEADER_LEN + head.len as usize;
                    if rbuf.len() < total {
                        need = total - rbuf.len();
                        break;
                    }
                    need = READ;
                    let since = partial_since.unwrap_or(now);
                    let mut f = rbuf.split_to(total);
                    f.advance(HEADER_LEN);
                    partial_since = Some(now);
                    if let Err(e) = proto.frame(head, f.freeze(), since) {
                        fatal = Some(e);
                        break;
                    }
                    progress = true;
                }
                if rbuf.is_empty() {
                    rbuf = BytesMut::new();
                    partial_since = None;
                    need = READ;
                }
                if let Some(Fatal(reason, why)) = fatal {
                    aborted = true;
                    proto.abort(reason);
                    end = Some(why);
                    progress = true;
                }
            }

            if (eof || write_failed) && !aborted {
                aborted = true;
                proto.fail_all();
                end.get_or_insert(if exchanges.is_empty() {
                    ConnectionEnd::Closed
                } else {
                    ConnectionEnd::PeerGone
                });
                progress = true;
            }

            // New streams.
            for (stream, head) in proto.accepted.drain(..) {
                let (signals, _) = Signals::new();
                let signals = Rc::new(signals);
                proto.fan.add(&signals);
                exchanges.push(Box::pin(exchange(
                    &shared,
                    conn.clone(),
                    stream,
                    head,
                    signals,
                )));
                progress = true;
            }
            while let Poll::Ready(Some(())) = exchanges.poll_next_unpin(cx) {
                progress = true;
            }
            proto.retire();

            // More streams reset by the client than `pending_resets` whose
            // handlers still unwind: the connection is closed.
            if !aborted && shared.resets.get() > limits.pending_resets {
                aborted = true;
                proto.abort(Reason::ENHANCE_YOUR_CALM);
                end = Some(ConnectionEnd::ResetFlood);
                progress = true;
            }

            // Write.
            if !write_failed {
                let mut core = conn.core();
                if core.out.is_empty() {
                    last_write = now;
                } else {
                    let mut written = 0;
                    if let Poll::Ready(Err(_)) = core.out.poll_write(&mut io, cx, &mut written) {
                        write_failed = true;
                        progress = true;
                    }
                    if written > 0 {
                        last_write = now;
                        progress = true;
                        if core.has_room() {
                            core.wake_waiting();
                        }
                    }
                }
            }

            let busy = !exchanges.is_empty() || !proto.streams.is_empty();
            if busy {
                idle_since = None;
            } else {
                idle_since.get_or_insert(now);
                let mut core = conn.core();
                if core.out.is_empty() {
                    core.out.release();
                }
            }

            // Limits with a deadline.
            let mut next: Option<Instant> = None;
            let mut due = |at: Instant| {
                if now >= at {
                    true
                } else {
                    next = Some(next.map_or(at, |n: Instant| n.min(at)));
                    false
                }
            };
            if !aborted && closing == Closing::No {
                // The client's preface within `head_timeout`; each field
                // block within it from its first byte, and so each frame
                // header.
                let head_since = if !proto.settled {
                    Some(start)
                } else if let Some(b) = &proto.block {
                    Some(b.since)
                } else if !rbuf.is_empty()
                    && (rbuf.len() < HEADER_LEN
                        || matches!(rbuf[3], kind::HEADERS | kind::CONTINUATION))
                {
                    partial_since
                } else {
                    None
                };
                if let Some(since) = head_since
                    && due(since + limits.head_timeout)
                {
                    aborted = true;
                    proto.abort(Reason::NO_ERROR);
                    end = Some(ConnectionEnd::HeadTimeout);
                    continue;
                }
                // No stream for `idle_timeout`: GOAWAY, then close.
                if end.is_none()
                    && let Some(since) = idle_since
                    && due(since + limits.idle_timeout)
                {
                    proto.goaway(now);
                    end = Some(ConnectionEnd::IdleTimeout);
                    continue;
                }
                // The final GOAWAY once the client has answered the PING
                // that followed the first, or after `ping_timeout`.
                if let Some(at) = proto.announced
                    && !proto.goaway
                    && due(at + limits.ping_timeout)
                {
                    proto.final_goaway();
                    continue;
                }
                // A PING once nothing has arrived for `ping_interval`; its
                // acknowledgement within `ping_timeout`.
                if proto.settled && end.is_none() {
                    match proto.ping_out {
                        Some(sent) => {
                            if due(sent + limits.ping_timeout) {
                                aborted = true;
                                proto.abort(Reason::NO_ERROR);
                                end = Some(ConnectionEnd::PingTimeout);
                                continue;
                            }
                        }
                        None => {
                            if due(last_read + limits.ping_interval) {
                                conn.core().out.ping(PING, false);
                                proto.ping_out = Some(now);
                                continue;
                            }
                        }
                    }
                }
            }
            // The client takes nothing of what is written for
            // `send_timeout`.
            let stalled = !write_failed && !conn.core().out.is_empty();
            if stalled && due(last_write + limits.send_timeout) {
                if !aborted {
                    aborted = true;
                    proto.fail_all();
                }
                done = Some(end.unwrap_or(ConnectionEnd::SendTimeout));
                continue;
            }

            // The client said goodbye and nothing is left to serve.
            if proto.peer_goaway && !busy && end.is_none() {
                end = Some(ConnectionEnd::Closed);
                progress = true;
            }

            // Closing, once nothing is left to serve and all is written.
            if let Some(e) = end
                && !busy
                && !(proto.closing_announced() && !aborted)
                && (write_failed || conn.core().out.is_empty())
            {
                if eof || write_failed {
                    done = Some(e);
                    continue;
                }
                match closing {
                    Closing::No | Closing::Shutting => {
                        closing = Closing::Shutting;
                        if Pin::new(&mut io).poll_shutdown(cx).is_ready() {
                            closing = Closing::Draining(now + LINGER);
                            progress = true;
                        }
                    }
                    Closing::Draining(until) => {
                        if drained >= limits.unread_drain as usize || due(until) {
                            done = Some(e);
                            continue;
                        }
                    }
                }
            }

            if progress {
                continue;
            }
            match next {
                Some(at) => {
                    timer.arm(at);
                    if timer.poll_expired(cx).is_ready() {
                        continue;
                    }
                }
                None => timer.disarm(),
            }
            break Poll::Pending;
        };
        conn.polling(cx, false);
        r
    })
    .await
}
