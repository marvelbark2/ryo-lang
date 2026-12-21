//! The socket under both clients, and the evidence: a stream wrapper that
//! logs every successful write and read call.
//!
//! On a tokio socket each `poll_write` (or `poll_write_vectored`) that
//! returns `Ready(Ok(n))` is one `write(2)` (or `writev(2)`) system call
//! that the kernel accepted, so the log counts the writes a flight costs.

use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio_postgres::config::Host;

/// A connection to the server: a Unix socket or TCP.
pub enum Stream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

/// Opens a socket to the first host of `config`.
pub async fn open(config: &tokio_postgres::Config) -> io::Result<Stream> {
    let port = config.get_ports().first().copied().unwrap_or(5432);
    match config.get_hosts().first() {
        #[cfg(unix)]
        Some(Host::Unix(dir)) => {
            let path = dir.join(format!(".s.PGSQL.{port}"));
            Ok(Stream::Unix(UnixStream::connect(path).await?))
        }
        Some(Host::Tcp(host)) => {
            let stream = TcpStream::connect((host.as_str(), port)).await?;
            stream.set_nodelay(true)?;
            Ok(Stream::Tcp(stream))
        }
        None => Err(io::Error::other("the database URL names no host")),
    }
}

macro_rules! both {
    ($self:ident, $s:ident => $e:expr) => {
        match $self.get_mut() {
            #[cfg(unix)]
            Stream::Unix($s) => $e,
            Stream::Tcp($s) => $e,
        }
    };
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        both!(self, s => Pin::new(s).poll_read(cx, buf))
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        both!(self, s => Pin::new(s).poll_write(cx, buf))
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        both!(self, s => Pin::new(s).poll_write_vectored(cx, bufs))
    }
    fn is_write_vectored(&self) -> bool {
        match self {
            #[cfg(unix)]
            Stream::Unix(s) => s.is_write_vectored(),
            Stream::Tcp(s) => s.is_write_vectored(),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        both!(self, s => Pin::new(s).poll_flush(cx))
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        both!(self, s => Pin::new(s).poll_shutdown(cx))
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    /// The bytes one write call delivered.
    Write(Vec<u8>),
    /// The number of bytes one read call delivered.
    Read(usize),
}

/// The calls on one socket, shared with the test.
#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }

    /// The bytes written and read since the last `clear`.
    pub fn bytes(&self) -> (usize, usize) {
        self.events().iter().fold((0, 0), |(w, r), e| match e {
            Event::Write(bytes) => (w + bytes.len(), r),
            Event::Read(n) => (w, r + n),
        })
    }

    /// The number of write calls since the last `clear`.
    pub fn writes(&self) -> usize {
        self.events()
            .iter()
            .filter(|e| matches!(e, Event::Write(_)))
            .count()
    }

    /// The messages each write call carried, as their type bytes (a message
    /// is counted in the write where it starts). The log must start at a
    /// message boundary (it is cleared after the startup exchange).
    pub fn write_tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut stream = Vec::new();
        let mut next_message = 0usize;
        for event in self.events() {
            if let Event::Write(bytes) = event {
                let end = stream.len() + bytes.len();
                stream.extend_from_slice(&bytes);
                let mut tags = String::new();
                while next_message + 5 <= end {
                    let tag = stream[next_message];
                    let len = u32::from_be_bytes(
                        stream[next_message + 1..next_message + 5]
                            .try_into()
                            .unwrap(),
                    );
                    tags.push(tag as char);
                    next_message += 1 + len as usize;
                }
                out.push(tags);
            }
        }
        out
    }

    /// The bursts of writing: runs of write calls with no read between
    /// them. A client that waits for the server between two writes makes
    /// two bursts; one flight sent together is one burst.
    pub fn bursts(&self) -> usize {
        let mut bursts = 0;
        let mut writing = false;
        for event in self.events() {
            match event {
                Event::Write(_) if !writing => {
                    bursts += 1;
                    writing = true;
                }
                Event::Write(_) => {}
                Event::Read(_) => writing = false,
            }
        }
        bursts
    }
}

/// A stream that logs its calls.
pub struct Counted<S> {
    inner: S,
    log: Log,
}

impl<S> Counted<S> {
    pub fn new(inner: S, log: Log) -> Counted<S> {
        Counted { inner, log }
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
        let poll = Pin::new(&mut this.inner).poll_read(cx, buf);
        if matches!(poll, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            this.log.push(Event::Read(buf.filled().len() - before));
        }
        poll
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = poll
            && n > 0
        {
            this.log.push(Event::Write(buf[..n].to_vec()));
        }
        poll
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.inner).poll_write_vectored(cx, bufs);
        if let Poll::Ready(Ok(n)) = poll
            && n > 0
        {
            let mut bytes = Vec::with_capacity(n);
            for buf in bufs {
                let take = (n - bytes.len()).min(buf.len());
                bytes.extend_from_slice(&buf[..take]);
            }
            this.log.push(Event::Write(bytes));
        }
        poll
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
