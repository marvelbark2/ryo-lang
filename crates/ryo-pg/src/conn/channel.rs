//! The byte stream to the server: TCP, TLS over TCP, or a Unix socket.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio_rustls::client::TlsStream;

/// The address a connection was made to: one address of the host, or the
/// socket file. A cancel request must go to this one, not to the host name,
/// which may name several servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Peer {
    /// An IP address and port.
    Tcp(SocketAddr),
    /// A socket file.
    Socket(PathBuf),
}

impl fmt::Display for Peer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Peer::Tcp(address) => address.fmt(f),
            Peer::Socket(path) => path.display().fmt(f),
        }
    }
}

/// What a connection's socket has carried, in calls that moved bytes and in
/// bytes. Over TLS the bytes are those of the encrypted stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traffic {
    /// Successful write calls on the socket.
    pub writes: u64,
    /// Bytes the socket accepted.
    pub bytes_out: u64,
    /// Successful read calls on the socket.
    pub reads: u64,
    /// Bytes the socket gave.
    pub bytes_in: u64,
}

/// A socket that counts what it carries.
#[derive(Debug)]
pub(super) struct Counted<S> {
    inner: S,
    traffic: Traffic,
}

impl<S> Counted<S> {
    pub(super) fn new(inner: S) -> Counted<S> {
        Counted {
            inner,
            traffic: Traffic::default(),
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        ready!(Pin::new(&mut this.inner).poll_read(cx, buf))?;
        let read = buf.filled().len() - before;
        if read > 0 {
            this.traffic.reads += 1;
            this.traffic.bytes_in += read as u64;
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = ready!(Pin::new(&mut this.inner).poll_write(cx, buf))?;
        this.traffic.count_write(written);
        Poll::Ready(Ok(written))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = ready!(Pin::new(&mut this.inner).poll_write_vectored(cx, bufs))?;
        this.traffic.count_write(written);
        Poll::Ready(Ok(written))
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

impl Traffic {
    fn count_write(&mut self, written: usize) {
        if written > 0 {
            self.writes += 1;
            self.bytes_out += written as u64;
        }
    }
}

/// An open stream to the server, before or without the PostgreSQL protocol.
///
/// [`Conn`](super::Conn) speaks the protocol over one. By itself it carries a
/// cancel request ([`Connector::dial`](super::Connector::dial)).
pub struct Channel {
    link: Link,
}

enum Link {
    Tcp(Counted<TcpStream>),
    Tls(Box<TlsStream<Counted<TcpStream>>>),
    #[cfg(unix)]
    Unix(Counted<UnixStream>),
}

impl Channel {
    pub(super) fn tcp(stream: Counted<TcpStream>) -> Channel {
        Channel {
            link: Link::Tcp(stream),
        }
    }

    pub(super) fn tls(stream: TlsStream<Counted<TcpStream>>) -> Channel {
        Channel {
            link: Link::Tls(Box::new(stream)),
        }
    }

    #[cfg(unix)]
    pub(super) fn unix(stream: UnixStream) -> Channel {
        Channel {
            link: Link::Unix(Counted::new(stream)),
        }
    }

    /// Whether nobody but the server can read what is sent: verified TLS, or
    /// a Unix socket.
    pub fn is_protected(&self) -> bool {
        !matches!(self.link, Link::Tcp(_))
    }

    /// Whether the stream is encrypted.
    pub fn is_tls(&self) -> bool {
        matches!(self.link, Link::Tls(_))
    }

    /// What the socket has carried so far.
    pub fn traffic(&self) -> Traffic {
        match &self.link {
            Link::Tcp(s) => s.traffic,
            Link::Tls(s) => s.get_ref().0.traffic,
            #[cfg(unix)]
            Link::Unix(s) => s.traffic,
        }
    }
}

impl fmt::Debug for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match &self.link {
            Link::Tcp(_) => "tcp",
            Link::Tls(_) => "tls",
            #[cfg(unix)]
            Link::Unix(_) => "unix",
        };
        f.debug_struct("Channel")
            .field("kind", &kind)
            .field("traffic", &self.traffic())
            .finish()
    }
}

macro_rules! each_link {
    ($self:ident, $stream:ident => $call:expr) => {
        match &mut $self.get_mut().link {
            Link::Tcp($stream) => $call,
            Link::Tls($stream) => $call,
            #[cfg(unix)]
            Link::Unix($stream) => $call,
        }
    };
}

impl AsyncRead for Channel {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        each_link!(self, s => Pin::new(s).poll_read(cx, buf))
    }
}

impl AsyncWrite for Channel {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        each_link!(self, s => Pin::new(s).poll_write(cx, buf))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        each_link!(self, s => Pin::new(s).poll_flush(cx))
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        each_link!(self, s => Pin::new(s).poll_shutdown(cx))
    }
}
