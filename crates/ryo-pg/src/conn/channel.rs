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
use tokio::runtime::is_rt_shutdown_err;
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
    /// Bytes the socket accepted. What a write took that then failed is
    /// missing where the system does not tell (everywhere but on Linux).
    pub bytes_out: u64,
    /// Successful read calls on the socket.
    pub reads: u64,
    /// Bytes the socket gave.
    pub bytes_in: u64,
}

/// What the system says of a socket, beyond what its reads and writes do.
pub(super) trait Look {
    /// What there is to read: `None` if nothing, else the number of bytes.
    /// That is 0 at the end of the stream and after an error, which a read
    /// then finds. Nothing is taken, and nothing waited for.
    ///
    /// The answer is the word of the system. A read that finds nothing says
    /// only that the runtime has noticed nothing since its last turn; when it
    /// does, it calls the waker of that read.
    fn look(&self, cx: &mut Context<'_>) -> Option<u64>;

    /// Whether a write that fails has left nothing with the socket.
    ///
    /// Linux says how much a write took if it took anything, and keeps the
    /// error for the next call. macOS, and the BSDs whose code it has, answer
    /// with the error alone, though a part may be with the server. Of other
    /// systems nothing is assumed.
    fn a_failure_takes_nothing(&self) -> bool {
        cfg!(any(target_os = "linux", target_os = "android"))
    }
}

#[cfg(unix)]
impl<S: std::os::fd::AsFd> Look for S {
    fn look(&self, _: &mut Context<'_>) -> Option<u64> {
        use rustix::io::{Errno, ioctl_fionread};
        use rustix::net::{RecvFlags, recv};
        let flags = RecvFlags::PEEK | RecvFlags::DONTWAIT;
        match recv(self, &mut [0; 1], flags) {
            Err(Errno::WOULDBLOCK | Errno::INTR) => None,
            _ => Some(ioctl_fionread(self).unwrap_or(0)),
        }
    }
}

/// Elsewhere it is what the runtime has noticed, without the number.
#[cfg(not(unix))]
impl Look for TcpStream {
    fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        match self.poll_peek(cx, &mut ReadBuf::new(&mut [0; 1])) {
            Poll::Pending => None,
            Poll::Ready(_) => Some(0),
        }
    }
}

/// A socket that counts what it carries.
#[derive(Debug)]
pub(super) struct Counted<S> {
    inner: S,
    traffic: Traffic,
    /// The bytes offered to writes that failed, of which the socket may have
    /// taken some without a word ([`Look::a_failure_takes_nothing`]).
    unsure: u64,
    /// Once the stream is one of TLS.
    records: Option<Records>,
}

/// The place in a stream of TLS records.
#[derive(Debug, Default)]
struct Records {
    /// How much of a record's header has come.
    header: usize,
    /// What the header has said so far of the length of the rest, less what
    /// has come of it.
    rest: usize,
}

impl Records {
    const HEADER: usize = 5;

    fn follow(&mut self, mut bytes: &[u8]) {
        while let Some((&byte, after)) = bytes.split_first() {
            if self.header < Records::HEADER {
                self.header += 1;
                // Its last two bytes are the length.
                if self.header > Records::HEADER - 2 {
                    self.rest = self.rest << 8 | usize::from(byte);
                }
                bytes = after;
            } else {
                let come = self.rest.min(bytes.len());
                self.rest -= come;
                bytes = &bytes[come..];
            }
            if self.header == Records::HEADER && self.rest == 0 {
                self.header = 0;
            }
        }
    }

    /// Whether a record has begun and not ended.
    fn inside(&self) -> bool {
        self.header > 0
    }
}

impl<S> Counted<S> {
    pub(super) fn new(inner: S) -> Counted<S> {
        Counted {
            inner,
            traffic: Traffic::default(),
            unsure: 0,
            records: None,
        }
    }

    /// To be called before the handshake.
    pub(super) fn begin_tls(mut self) -> Counted<S> {
        self.records = Some(Records::default());
        self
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
        if let Some(records) = &mut this.records {
            records.follow(&buf.filled()[before..]);
        }
        if read > 0 {
            this.traffic.reads += 1;
            this.traffic.bytes_in += read as u64;
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: Look> Counted<S> {
    /// To be called with the outcome of every write, and what it was offered.
    fn count_write(&mut self, outcome: &Poll<io::Result<usize>>, offered: usize) {
        match outcome {
            Poll::Ready(Ok(written)) => self.traffic.count_write(*written),
            // The runtime that held the socket has ended. It says so in place
            // of the write, so the socket was offered nothing.
            Poll::Ready(Err(error)) if is_rt_shutdown_err(error) => {}
            Poll::Ready(Err(_)) if !self.inner.a_failure_takes_nothing() => {
                self.unsure += offered as u64;
            }
            _ => {}
        }
    }
}

impl<S> Counted<S> {
    /// See [`Channel::reach`].
    fn reach(&self) -> u64 {
        self.traffic.bytes_out + self.unsure
    }
}

impl<S: AsyncWrite + Look + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let outcome = Pin::new(&mut this.inner).poll_write(cx, buf);
        this.count_write(&outcome, buf.len());
        outcome
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let outcome = Pin::new(&mut this.inner).poll_write_vectored(cx, bufs);
        this.count_write(&outcome, bufs.iter().map(|buf| buf.len()).sum());
        outcome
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

/// The most text that one TLS record carries.
pub(super) const MAX_RECORD: usize = 16_384;

/// An encrypted stream that knows how much of its text has left.
///
/// The server can read none of a record before it has all of it, and `rustls`
/// holds what the socket has not taken. So it is given one record at a time:
/// when it holds nothing, all of the text has left, and otherwise that of the
/// last record is taken to be here still. What TLS sends of its own, such as
/// new keys, goes before the record it is given next. Only an alert can wait
/// behind a record that has left whole; an answer to that record is not
/// believed then, and the connection is closed.
#[derive(Debug)]
pub(super) struct Watched<S> {
    stream: TlsStream<Counted<S>>,
    /// The text given to `rustls`.
    given: u64,
    /// The text of the records that have left whole.
    left: u64,
}

impl<S> Watched<S> {
    /// The handshake is over, and all of it has left.
    pub(super) fn new(stream: TlsStream<Counted<S>>) -> Watched<S> {
        Watched {
            stream,
            given: 0,
            left: 0,
        }
    }

    fn traffic(&self) -> Traffic {
        self.stream.get_ref().0.traffic
    }

    fn reach(&self) -> u64 {
        self.stream.get_ref().0.reach()
    }

    fn holds_nothing(&self) -> bool {
        !self.stream.get_ref().1.wants_write()
    }

    /// To be called after every write.
    fn note_left(&mut self) {
        if self.holds_nothing() {
            self.left = self.given;
        }
    }
}

impl<S: Look> Watched<S> {
    fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        let (socket, tls) = self.stream.get_ref();
        // It holds text that it has taken out of the socket, or a part of a
        // record, which is no text before all of it has come. No answer can be
        // read before that either, so a flight loses nothing by waiting.
        let part = socket.records.as_ref().is_some_and(Records::inside);
        let holds = part || !tls.wants_read();
        socket.inner.look(cx).or(holds.then_some(0))
    }
}

impl<S: AsyncRead + AsyncWrite + Look + Unpin> AsyncRead for Watched<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buf)
    }
}

impl<S: AsyncRead + AsyncWrite + Look + Unpin> AsyncWrite for Watched<S> {
    /// Takes the text of one record, once the one before it has left.
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if !this.holds_nothing() {
            ready!(Pin::new(&mut *this).poll_flush(cx))?;
        }
        let text = &buf[..buf.len().min(MAX_RECORD)];
        let outcome = Pin::new(&mut this.stream).poll_write(cx, text);
        // When the socket fails, `rustls` holds a record that never leaves.
        if let Poll::Ready(Ok(taken)) = &outcome {
            this.given += *taken as u64;
        }
        this.note_left();
        outcome
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let outcome = Pin::new(&mut this.stream).poll_flush(cx);
        this.note_left();
        outcome
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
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
    Tls(Box<Watched<TcpStream>>),
    #[cfg(unix)]
    Unix(Counted<UnixStream>),
    #[cfg(test)]
    Model(Box<dyn ModelStream>),
}

/// A stream that a test makes, which does to the byte what the test says.
#[cfg(test)]
pub(super) trait ModelStream: AsyncRead + AsyncWrite + Unpin + Send {
    fn traffic(&self) -> Traffic;
    fn reach(&self) -> u64;
    fn text_out(&self) -> u64;
    fn look(&self, cx: &mut Context<'_>) -> Option<u64>;
}

#[cfg(test)]
impl<S: AsyncRead + AsyncWrite + Unpin + Send + Look> ModelStream for Counted<S> {
    fn traffic(&self) -> Traffic {
        self.traffic
    }

    fn reach(&self) -> u64 {
        self.reach()
    }

    fn text_out(&self) -> u64 {
        self.traffic.bytes_out
    }

    fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        self.inner.look(cx)
    }
}

#[cfg(test)]
impl<S: AsyncRead + AsyncWrite + Unpin + Send + Look> ModelStream for Watched<S> {
    fn traffic(&self) -> Traffic {
        self.traffic()
    }

    fn reach(&self) -> u64 {
        self.reach()
    }

    fn text_out(&self) -> u64 {
        self.left
    }

    fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        self.look(cx)
    }
}

impl Channel {
    pub(super) fn tcp(stream: Counted<TcpStream>) -> Channel {
        Channel {
            link: Link::Tcp(stream),
        }
    }

    pub(super) fn tls(stream: TlsStream<Counted<TcpStream>>) -> Channel {
        Channel {
            link: Link::Tls(Box::new(Watched::new(stream))),
        }
    }

    #[cfg(unix)]
    pub(super) fn unix(stream: UnixStream) -> Channel {
        Channel {
            link: Link::Unix(Counted::new(stream)),
        }
    }

    #[cfg(test)]
    pub(super) fn model(stream: impl ModelStream + 'static) -> Channel {
        Channel {
            link: Link::Model(Box::new(stream)),
        }
    }

    /// Whether nobody but the server can read what is sent: over a Unix
    /// socket, or with TLS and the certificate checked.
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
            Link::Tls(s) => s.traffic(),
            #[cfg(unix)]
            Link::Unix(s) => s.traffic,
            #[cfg(test)]
            Link::Model(s) => s.traffic(),
        }
    }

    /// The most bytes that the socket can have taken: those it accepted, and
    /// what it was offered when a write failed, unless it is certain that it
    /// then took none.
    pub(super) fn reach(&self) -> u64 {
        match &self.link {
            Link::Tcp(s) => s.reach(),
            Link::Tls(s) => s.reach(),
            #[cfg(unix)]
            Link::Unix(s) => s.reach(),
            #[cfg(test)]
            Link::Model(s) => s.reach(),
        }
    }

    /// How many bytes of what was written to this channel the server can have
    /// read. Over TLS that is the text of whole records.
    pub(super) fn text_out(&self) -> u64 {
        match &self.link {
            Link::Tls(s) => s.left,
            #[cfg(test)]
            Link::Model(s) => s.text_out(),
            _ => self.traffic().bytes_out,
        }
    }

    /// What there is to read; see [`Look`].
    pub(super) fn look(&self, cx: &mut Context<'_>) -> Option<u64> {
        match &self.link {
            Link::Tcp(s) => s.inner.look(cx),
            Link::Tls(s) => s.look(cx),
            #[cfg(unix)]
            Link::Unix(s) => s.inner.look(cx),
            #[cfg(test)]
            Link::Model(s) => s.look(cx),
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
            #[cfg(test)]
            Link::Model(_) => "model",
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
            #[cfg(test)]
            Link::Model($stream) => $call,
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
