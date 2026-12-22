//! One HTTP/2 connection: the h2 crate's connection, polled in one task
//! together with the exchanges of its streams, and the connection-wide
//! limits (idle, head and ping timeouts, reset floods, shutdown) applied
//! around it.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::io;
use std::pin::{Pin, pin};
use std::task::Poll;
use std::time::Instant;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use h2::{Ping, Reason};
use tokio::io::{AsyncRead, AsyncWrite};

use super::exchange::{Shared, exchange, header_list_ceiling};
use super::live::Live;
use super::track::{Track, Tracked};
use crate::api::{ConnectionInfo, Handler};
use crate::limits::{ConnectionConfig, ConnectionEnd, LINGER, Timer};
use crate::shutdown::Lifecycle;

/// The h2 crate's side of a connection.
type Connection<IO> = h2::server::Connection<Tracked<IO>, Bytes>;

/// Why the h2 crate ended the connection. `busy` when exchanges were in
/// progress, so that a client that left mid-exchange is told apart from one
/// that closed an idle connection.
fn end_of(e: &h2::Error, busy: bool) -> ConnectionEnd {
    let gone = if busy {
        ConnectionEnd::PeerGone
    } else {
        ConnectionEnd::Closed
    };
    if let Some(e) = e.get_io() {
        return match e.kind() {
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => gone,
            // A preface that is not HTTP/2's.
            io::ErrorKind::InvalidData => ConnectionEnd::ProtocolError,
            kind => ConnectionEnd::Io(kind),
        };
    }
    if e.is_remote() {
        // The client's GOAWAY.
        return gone;
    }
    match e.reason() {
        // The h2 crate's own guards (reset streams before they were
        // accepted, streams the client made fail, a CONTINUATION flood, a
        // field block far past the ceiling), told apart by who sent the
        // GOAWAY: the driver's own count of reset streams is `ResetFlood`,
        // set before the connection reports its end.
        Some(Reason::ENHANCE_YOUR_CALM) if e.is_library() => ConnectionEnd::Abuse,
        Some(Reason::ENHANCE_YOUR_CALM) => ConnectionEnd::ResetFlood,
        Some(Reason::NO_ERROR) => gone,
        _ => ConnectionEnd::ProtocolError,
    }
}

/// Whether response bytes that can still be sent have not reached the socket
/// yet: they wait in the h2 crate for the client's window or for the socket
/// (a stream counts there until its last frame is taken for writing), or in a
/// buffer below it.
///
/// Nothing can be sent once the write side is shut, which the h2 crate also
/// does when it ends the connection for an error. It may count streams even
/// then: one whose reset it had yet to send is counted until the connection
/// is dropped.
fn owed<IO>(conn: Option<&Connection<IO>>, track: &Track) -> bool
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    !track.shut.get()
        && (conn.is_some_and(h2::server::Connection::has_streams) || track.unflushed.get())
}

/// Serves one HTTP/2 connection whose first bytes, `prefix` (empty, or the
/// whole preface), were already read.
pub(crate) async fn run<'a, IO, H>(
    io: IO,
    prefix: &'static [u8],
    info: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    mut life: Lifecycle<'a>,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let (tracked, track) = Tracked::new(io, prefix);
    let mut builder = h2::server::Builder::new();
    builder
        .initial_window_size(limits.stream_window)
        .initial_connection_window_size(limits.connection_window)
        .max_concurrent_streams(limits.streams)
        // A ceiling above `head_bytes`, which the driver checks itself, so
        // that a head over it reaches `Handler::refuse` (obligation 1).
        .max_header_list_size(header_list_ceiling(limits))
        .max_send_buffer_size(limits.send_buffer as usize)
        .max_pending_accept_reset_streams(limits.pending_resets as usize)
        .enable_connect_protocol();

    // The preface and the first SETTINGS are the connection's head: they
    // arrive within `head_timeout`.
    let mut handshake = pin!(builder.handshake::<_, Bytes>(tracked));
    let mut timer = Timer::new();
    timer.arm(Instant::now() + limits.head_timeout);
    let shook = poll_fn(|cx| {
        // On a drain, requests that arrived behind the preface are served.
        if life.poll_stopping(cx).is_some() && life.guard().is_none() {
            return Poll::Ready(Err(ConnectionEnd::Shutdown));
        }
        if life.poll_over(cx).is_ready() {
            return Poll::Ready(Err(ConnectionEnd::GraceExpired));
        }
        if timer.poll_expired(cx).is_ready() {
            return Poll::Ready(Err(ConnectionEnd::HeadTimeout));
        }
        handshake.as_mut().poll(cx).map_err(|e| end_of(&e, false))
    })
    .await;
    let mut conn = match shook {
        Ok(c) => Some(c),
        Err(end) => return end,
    };

    let mut ping = conn.as_mut().and_then(h2::server::Connection::ping_pong);
    let mut ping_out = false;
    let mut ping_timer = Timer::new();
    let mut idle = Timer::new();
    let mut head = Timer::new();
    let mut linger = Timer::new();
    let mut live = Live::new();
    // Since when stopping has been passed on: GOAWAY, and the exchanges told.
    let mut stopping: Option<Instant> = None;
    // The grace period is over, and the drain's exchanges unwind.
    let mut over = false;
    // It ended with no exchange left to unwind: the connection was only
    // waiting for its client.
    let mut cut = false;
    // Since when the connection has been closing with no exchange left, and
    // since when with nothing left to write for one. What is written after
    // that (an acknowledgement the client asks for) is part of no response.
    let mut closing: Option<Instant> = None;
    let mut written: Option<Instant> = None;
    // Set once the connection's end is decided: by the client, by a limit,
    // or by shutdown. The connection may still be closing.
    let mut end: Option<ConnectionEnd> = None;
    // GOAWAY with an error was sent: only the closing remains.
    let mut aborted = false;
    let shared = Shared {
        info,
        config,
        handler,
        resets: Cell::new(0),
        upgraded: Cell::new(0),
        drain: life.guard().map(|g| g.drain().clone()),
    };
    // As many as may be open, and as many again that the client has left: it
    // may leave all it has at once and open the next before those unwind.
    let most_upgraded = limits.streams.saturating_mul(2);
    let mut exchanges: FuturesUnordered<Pin<Box<dyn Future<Output = ()> + '_>>> =
        FuturesUnordered::new();

    let end = poll_fn(|cx| {
        track.turn();
        loop {
            if let Some(deadline) = life.poll_stopping(cx)
                && stopping.is_none()
            {
                stopping = Some(Instant::now());
                live.shutdown(deadline);
                if let Some(c) = conn.as_mut() {
                    c.graceful_shutdown();
                }
                end.get_or_insert(ConnectionEnd::Shutdown);
                // What these streams still write follows the PING that goes
                // with the GOAWAY, so its answer will not say that the
                // client has read it.
                let more = !exchanges.is_empty() || owed(conn.as_ref(), &track);
                track.stopping(more);
            }
            if !over && life.poll_over(cx).is_ready() {
                if !life.unwinds() {
                    // Whatever still runs is abandoned.
                    return Poll::Ready(ConnectionEnd::GraceExpired);
                }
                // The drain has closed every exchange's events: each is
                // polled below until its handler has unwound, and writes
                // nothing more (`Over` in `exchange`).
                over = true;
                cut = exchanges.is_empty();
                if !exchanges.is_empty() && matches!(end, None | Some(ConnectionEnd::Shutdown)) {
                    end = Some(ConnectionEnd::GraceExpired);
                }
            }

            // The connection: frames in and out, and new streams.
            if let Some(c) = conn.as_mut() {
                let finished = loop {
                    match c.poll_accept(cx) {
                        Poll::Ready(Some(Ok((_, mut respond))))
                            if over || stopping.is_some_and(|at| at.elapsed() > LINGER) =>
                        {
                            // No work begins now: the grace period is over,
                            // or the client has had the time to heed the
                            // GOAWAY and has not (once it acknowledges the
                            // PING, the h2 crate passes no new stream on).
                            // The code tells the client that none did, so it
                            // may send the request again elsewhere (RFC 9113
                            // §8.7).
                            respond.send_reset(Reason::REFUSED_STREAM);
                        }
                        Poll::Ready(Some(Ok((request, respond)))) => {
                            let events = live.open(&life);
                            if stopping.is_some() {
                                // Its answer is waited for like the others,
                                // from its own end, though its turn may be
                                // over in this poll.
                                track.linger.set(true);
                                (closing, written) = (None, None);
                            }
                            exchanges.push(Box::pin(exchange(&shared, request, respond, events)));
                        }
                        Poll::Ready(Some(Err(e))) => {
                            end.get_or_insert(end_of(&e, !exchanges.is_empty()));
                            break true;
                        }
                        Poll::Ready(None) => {
                            end.get_or_insert(if exchanges.is_empty() {
                                ConnectionEnd::Closed
                            } else {
                                ConnectionEnd::PeerGone
                            });
                            break true;
                        }
                        Poll::Pending => break false,
                    }
                };
                if finished {
                    // Dropping the connection fails every stream still open;
                    // their exchanges are closed and polled to their end
                    // (obligation 6).
                    conn = None;
                    ping = None;
                    live.close_all();
                }
            }

            while let Poll::Ready(Some(())) = exchanges.poll_next_unpin(cx) {}
            if exchanges.is_empty() {
                live.release();
            }

            let Some(c) = conn.as_mut() else {
                if exchanges.is_empty() {
                    return Poll::Ready(end.unwrap_or(ConnectionEnd::Closed));
                }
                return Poll::Pending;
            };
            let now = Instant::now();

            // More streams reset by the client than `pending_resets` whose
            // handlers still unwind, or too many upgraded ones that it has
            // left behind: the connection is closed.
            let flood = shared.resets.get() > limits.pending_resets
                || shared.upgraded.get() > most_upgraded;
            if !aborted && flood {
                aborted = true;
                end = Some(ConnectionEnd::ResetFlood);
                c.abrupt_shutdown(Reason::ENHANCE_YOUR_CALM);
                continue;
            }

            // A field block not received in full within `head_timeout`.
            match track.block_since.get() {
                Some(since) if !aborted => {
                    head.arm(since + limits.head_timeout);
                    if head.poll_expired(cx).is_ready() {
                        aborted = true;
                        end = Some(ConnectionEnd::HeadTimeout);
                        c.abrupt_shutdown(Reason::NO_ERROR);
                        continue;
                    }
                }
                _ => head.disarm(),
            }

            // No stream for `idle_timeout`: GOAWAY, then close.
            if exchanges.is_empty() && end.is_none() {
                if idle.deadline().is_none() {
                    idle.arm(now + limits.idle_timeout);
                }
                if idle.poll_expired(cx).is_ready() {
                    idle.disarm();
                    end = Some(ConnectionEnd::IdleTimeout);
                    c.graceful_shutdown();
                    continue;
                }
            } else {
                idle.disarm();
            }

            // A PING once nothing has arrived for `ping_interval`; its
            // acknowledgement within `ping_timeout`. Not while a stopping
            // connection only waits for its client, which is bounded below:
            // a slow one answers after everything it was sent before.
            let delivering = stopping.is_some() && exchanges.is_empty();
            if !aborted
                && !delivering
                && let Some(p) = ping.as_mut()
            {
                if ping_out {
                    match p.poll_pong(cx) {
                        Poll::Ready(_) => {
                            ping_out = false;
                            ping_timer.disarm();
                        }
                        Poll::Pending => {
                            if ping_timer.poll_expired(cx).is_ready() {
                                aborted = true;
                                end = Some(ConnectionEnd::PingTimeout);
                                c.abrupt_shutdown(Reason::NO_ERROR);
                                continue;
                            }
                        }
                    }
                }
                if !ping_out {
                    let due = track.last_read.get() + limits.ping_interval;
                    if now >= due {
                        if p.send_ping(Ping::opaque()).is_ok() {
                            ping_out = true;
                            ping_timer.arm(now + limits.ping_timeout);
                        } else {
                            // The connection is failing; `poll_accept` says
                            // how.
                            ping = None;
                        }
                        continue;
                    }
                    ping_timer.arm(due);
                    if ping_timer.poll_expired(cx).is_ready() {
                        continue;
                    }
                }
            }

            // Closing with nothing left to serve.
            if let Some(why) = end
                && exchanges.is_empty()
            {
                let since = *closing.get_or_insert(now);
                if written.is_none() && !owed(Some(c), &track) {
                    written = Some(now);
                }
                if cut {
                    // The client may not have read all of a response that
                    // was incomplete when stopping began.
                    let short = written.is_none() || track.linger.get();
                    return Poll::Ready(match why {
                        ConnectionEnd::Shutdown if short => ConnectionEnd::GraceExpired,
                        why => why,
                    });
                }
                let (until, why) = if stopping.is_some() && !over && !aborted {
                    // A turn lasts until its response is complete, and may
                    // take the whole grace period (§11.3, §11.8(2)): a client
                    // that is owed bytes keeps the connection until that
                    // period ends, unless it takes none for `send_timeout`.
                    //
                    // From the end of the last exchange, at the earliest:
                    // the socket may have been quiet while it worked, and
                    // what it answered is not written before the next turn
                    // of this loop.
                    let quiet = track.progress.get().max(since) + limits.send_timeout;
                    match written {
                        None => (quiet, ConnectionEnd::SendTimeout),
                        // All of it is in the kernel's hands, where a slow
                        // client may still have to read it. How long that
                        // can take is reckoned from what was written: the
                        // client's silence does not say that it has read
                        // it, nor does what it sends say that it has not.
                        // But one that shows no progress for `send_timeout`
                        // is given up. Then `LINGER`, to answer the h2
                        // crate's PING or to close.
                        Some(at) if track.linger.get() => {
                            (track.read_by().min(quiet).max(at) + LINGER, why)
                        }
                        // The last response was in the kernel's hands before
                        // stopping began.
                        Some(at) => (at + LINGER, why),
                    }
                } else {
                    // At most `LINGER` more for the h2 crate to say goodbye.
                    (since + LINGER, why)
                };
                linger.arm(until);
                if linger.poll_expired(cx).is_ready() {
                    return Poll::Ready(why);
                }
            } else {
                (closing, written) = (None, None);
                linger.disarm();
            }
            return Poll::Pending;
        }
    })
    .await;
    live.close_all();
    end
}
