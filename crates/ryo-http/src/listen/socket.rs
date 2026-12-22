//! Opening listening sockets, through rustix's safe system-call wrappers.

use std::io;
use std::net::{SocketAddr, TcpListener};
use std::os::fd::OwnedFd;

use rustix::net::{AddressFamily, SocketType, sockopt};

/// Opens a TCP socket for `addr`, close-on-exec.
fn tcp_socket(addr: SocketAddr) -> io::Result<OwnedFd> {
    let family = if addr.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    #[cfg(not(target_vendor = "apple"))]
    let fd = rustix::net::socket_with(
        family,
        SocketType::STREAM,
        rustix::net::SocketFlags::CLOEXEC,
        None,
    )?;
    // Apple's `socket` takes no flags: set close-on-exec right after.
    #[cfg(target_vendor = "apple")]
    let fd = {
        let fd = rustix::net::socket(family, SocketType::STREAM, None)?;
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        fd
    };
    Ok(fd)
}

/// Checks that `addr` is free, by binding it without `SO_REUSEPORT` and
/// letting it go: a socket bound with that option shares the address with
/// any other of the same user that has it, and would report nothing.
/// Returns the address bound, whose port the system chose if `addr` asked
/// for port 0. It never listens, so no connection can reach it.
pub(crate) fn probe(addr: SocketAddr) -> io::Result<SocketAddr> {
    let fd = tcp_socket(addr)?;
    sockopt::set_socket_reuseaddr(&fd, true)?;
    rustix::net::bind(&fd, &addr)?;
    TcpListener::from(fd).local_addr()
}

/// Binds a listening socket on `addr` with `SO_REUSEADDR` (a restart does
/// not wait for the old connections' `TIME_WAIT`), and `SO_REUSEPORT` when
/// `reuse_port` (other sockets of this user may bind the same address, so
/// that each worker has its own). Non-blocking, ready for a tokio listener.
pub(crate) fn bind(addr: SocketAddr, backlog: u32, reuse_port: bool) -> io::Result<TcpListener> {
    let fd = tcp_socket(addr)?;
    sockopt::set_socket_reuseaddr(&fd, true)?;
    if reuse_port {
        sockopt::set_socket_reuseport(&fd, true)?;
    }
    rustix::net::bind(&fd, &addr)?;
    // The kernel caps the backlog at its own limit (`somaxconn` on Linux).
    let backlog = i32::try_from(backlog).unwrap_or(i32::MAX);
    rustix::net::listen(&fd, backlog)?;
    let listener = TcpListener::from(fd);
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Whether `SO_REUSEPORT` is set on `listener` (for tests and diagnostics).
pub(crate) fn reuses_port(listener: &TcpListener) -> io::Result<bool> {
    Ok(sockopt::socket_reuseport(listener)?)
}
