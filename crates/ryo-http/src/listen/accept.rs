//! The accept loop, generic over what it accepts from, so that its rules
//! (stop first, back-pressure, errors) are tested apart from sockets.

use std::future::{Future, poll_fn};
use std::io;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use rustix::io::Errno;

use crate::shutdown::{ConnectionGuard, Drain, LoopConnections};

/// How long the loop pauses after an error that says the process or the
/// system is out of something (descriptors, buffers, memory): accepting at
/// once would fail again and spin.
pub(crate) const BACKOFF: Duration = Duration::from_millis(50);

/// What an accept loop did, returned when it ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AcceptReport {
    /// Connections accepted and handed on.
    pub accepted: u64,
    /// Errors of one connection only (it was reset or aborted before it
    /// was accepted); the loop went on at once.
    pub connection_errors: u64,
    /// Errors of the process or the system (out of descriptors, buffers or
    /// memory, or anything not known to be one connection's); the loop
    /// paused for a moment each time, and connections waited in the
    /// kernel's queue meanwhile.
    pub resource_errors: u64,
}

/// What an accept loop accepts from.
pub(crate) trait Source {
    /// An accepted connection.
    type Conn;
    /// The next connection and its peer, as [`tokio::net::TcpListener::poll_accept`].
    fn poll_accept(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<(Self::Conn, SocketAddr)>>;
}

impl Source for tokio::net::TcpListener {
    type Conn = tokio::net::TcpStream;
    fn poll_accept(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<(Self::Conn, SocketAddr)>> {
        tokio::net::TcpListener::poll_accept(self, cx)
    }
}

/// How the loop treats an error of `accept`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorClass {
    /// One connection's: go on at once.
    Connection,
    /// The process's or the system's: pause, then go on.
    Resources,
}

/// Classifies an error of `accept`. Linux's `accept(2)` lists the errors a
/// server should treat like `EAGAIN` (a pending connection's network
/// error); the same holds for an aborted or reset connection. Everything
/// else, known or not, pauses the loop rather than end it: a listener that
/// stops accepting for good would be an outage, and one that retries at once
/// would spin.
pub(crate) fn classify(e: &io::Error) -> ErrorClass {
    use io::ErrorKind::*;
    if matches!(
        e.kind(),
        ConnectionAborted | ConnectionReset | Interrupted | WouldBlock
    ) {
        return ErrorClass::Connection;
    }
    let Some(errno) = Errno::from_io_error(e) else {
        return ErrorClass::Resources;
    };
    let per_connection = [
        Errno::PROTO,
        Errno::PERM,
        Errno::NETDOWN,
        Errno::NOPROTOOPT,
        Errno::HOSTUNREACH,
        Errno::OPNOTSUPP,
        Errno::NETUNREACH,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        Errno::HOSTDOWN,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        Errno::NONET,
    ];
    if per_connection.contains(&errno) {
        ErrorClass::Connection
    } else {
        ErrorClass::Resources
    }
}

enum Next<C> {
    Stop,
    Conn(C, SocketAddr),
    Failed(io::Error),
}

/// Accepts from `source` until the worker begins stopping (§11.8(1)), and
/// hands each connection to `on_accept` with a guard that counts it.
///
/// - Stopping is checked first on every turn: once it has begun, no further
///   connection is accepted, even one already waiting.
/// - With a `limit`, the loop does not accept while that many of the
///   connections it accepted are open: others wait in the kernel's queue
///   (back-pressure) and none is accepted only to be closed. Connections of
///   another loop on the same worker do not count.
/// - Errors are classified by [`classify`]; the loop never ends on one.
pub(crate) async fn run<S: Source>(
    source: &mut S,
    drain: &Drain,
    limit: Option<NonZeroUsize>,
    mut on_accept: impl FnMut(S::Conn, SocketAddr, ConnectionGuard),
) -> AcceptReport {
    let clock = drain.shutdown().clock().clone();
    let mut stopping = pin!(drain.stopping());
    let open = Rc::new(LoopConnections::default());
    let mut report = AcceptReport::default();
    loop {
        let next = poll_fn(|cx| {
            if stopping.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Next::Stop);
            }
            if let Some(limit) = limit
                && open.poll_below(limit.get(), cx).is_pending()
            {
                // The listener is not polled, so a waiting connection does
                // not wake the loop; a connection's end does.
                return Poll::Pending;
            }
            source.poll_accept(cx).map(|r| match r {
                Ok((conn, peer)) => Next::Conn(conn, peer),
                Err(e) => Next::Failed(e),
            })
        })
        .await;
        match next {
            Next::Stop => break,
            Next::Conn(conn, peer) => {
                report.accepted += 1;
                on_accept(conn, peer, drain.connection_of(&open));
            }
            Next::Failed(e) => match classify(&e) {
                ErrorClass::Connection => report.connection_errors += 1,
                ErrorClass::Resources => {
                    report.resource_errors += 1;
                    let mut pause = clock.sleep_until(crate::shutdown::later(clock.now(), BACKOFF));
                    let stop = poll_fn(|cx| {
                        if stopping.as_mut().poll(cx).is_ready() {
                            Poll::Ready(true)
                        } else if pause.as_mut().poll(cx).is_ready() {
                            Poll::Ready(false)
                        } else {
                            Poll::Pending
                        }
                    })
                    .await;
                    if stop {
                        break;
                    }
                }
            },
        }
    }
    open.finish();
    report
}

#[cfg(test)]
mod tests;
