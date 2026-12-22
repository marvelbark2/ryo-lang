//! Client sockets that do not read as fast as they could: at a steady slow
//! pace ([`Slow`]), or not before the test says so ([`Valve`]).

use std::cell::{Cell, RefCell};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::{Interval, MissedTickBehavior, interval};

/// How often a [`Slow`] socket may read again.
const TICK: Duration = Duration::from_millis(10);

/// A socket that takes in a fixed number of bytes a second. With a small
/// receive buffer, what a server sends backs up into the server.
pub struct Slow {
    tcp: TcpStream,
    tick: Interval,
    per_tick: usize,
    /// Bytes that may still be read in this tick.
    left: usize,
}

impl Slow {
    /// Connects to `addr`, to read `rate` bytes a second, with a receive
    /// buffer of `buffer` bytes or of the system's choice.
    pub async fn connect(addr: SocketAddr, rate: usize, buffer: Option<u32>) -> io::Result<Slow> {
        let socket = TcpSocket::new_v4()?;
        if let Some(buffer) = buffer {
            // Before connecting: the window is agreed on then.
            socket.set_recv_buffer_size(buffer)?;
        }
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Ok(Slow {
            tcp: socket.connect(addr).await?,
            tick,
            per_tick: rate / 100,
            left: 0,
        })
    }
}

impl AsyncRead for Slow {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.left == 0 {
            ready!(this.tick.poll_tick(cx));
            this.left = this.per_tick;
        }
        let mut part = buf.take(this.left);
        ready!(Pin::new(&mut this.tcp).poll_read(cx, &mut part))?;
        let n = part.filled().len();
        this.left -= n;
        // `part` read into the unfilled bytes of `buf` that it borrowed.
        let filled = part.filled().to_vec();
        buf.put_slice(&filled);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Slow {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().tcp).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tcp).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tcp).poll_shutdown(cx)
    }
}

/// One HTTP/2 frame.
pub fn http2_frame(kind: u8, flags: u8, stream: u8, payload: &[u8]) -> Vec<u8> {
    let len = (payload.len() as u32).to_be_bytes();
    let mut frame = vec![len[1], len[2], len[3], kind, flags, 0, 0, 0, stream];
    frame.extend(payload);
    frame
}

/// What an HTTP/2 client sends to open a connection and ask for `path`, for
/// tests that play the client frame by frame. The windows are 1 MiB wide,
/// so that no `WINDOW_UPDATE` is due.
pub fn http2_get(path: &str) -> Vec<u8> {
    let mut opening = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    // SETTINGS_INITIAL_WINDOW_SIZE, then WINDOW_UPDATE for the connection.
    opening.extend(http2_frame(4, 0, 0, &[0, 4, 0, 0x10, 0, 0]));
    opening.extend(http2_frame(8, 0, 0, &[0, 0x10, 0, 0]));
    opening.extend(http2_request(1, path));
    opening
}

/// A `GET` of `path` on `stream` of a connection already open.
pub fn http2_request(stream: u8, path: &str) -> Vec<u8> {
    // HEADERS that end the stream, `:method: GET` by its index.
    http2_frame(1, 0x5, stream, &http2_head(0x82, path))
}

/// A `POST` to `path` on `stream` of a connection already open, with the
/// first `len` bytes of a body that is to go on.
pub fn http2_post(stream: u8, path: &str, len: usize) -> Vec<u8> {
    // `:method: POST` by its index.
    let mut request = http2_frame(1, 0x4, stream, &http2_head(0x83, path));
    for chunk in vec![b'x'; len].chunks(16 * 1024) {
        request.extend(http2_frame(0, 0, stream, chunk));
    }
    request
}

/// A request's field block: `method`, already encoded, and `:scheme: http`
/// by index, `:path` and `:authority` as literals with an indexed name.
fn http2_head(method: u8, path: &str) -> Vec<u8> {
    let mut block = vec![method, 0x86];
    for (name, value) in [(0x04, path), (0x01, "app.test")] {
        block.extend([name, value.len() as u8]);
        block.extend(value.as_bytes());
    }
    block
}

/// One frame of an HTTP/2 server's, on one of the first 128 streams.
pub struct Frame<'a> {
    pub kind: u8,
    pub stream: u8,
    pub payload: &'a [u8],
}

/// What an HTTP/2 server sent, frame by frame.
pub fn http2_frames(mut read: &[u8]) -> Vec<Frame<'_>> {
    let mut frames = Vec::new();
    while let Some((head, rest)) = read.split_at_checked(9) {
        let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
        let (payload, rest) = rest.split_at(len);
        frames.push(Frame {
            kind: head[3],
            stream: head[8],
            payload,
        });
        read = rest;
    }
    assert!(read.is_empty(), "the last frame is cut short");
    frames
}

/// The bodies in what an HTTP/2 server sent: the payloads of its DATA
/// frames, one after the other.
pub fn http2_bodies(read: &[u8]) -> String {
    let data = http2_frames(read).into_iter().filter(|f| f.kind == 0);
    let bodies = data.flat_map(|f| f.payload).copied().collect();
    String::from_utf8(bodies).expect("a text body")
}

/// Reads the next frame of an HTTP/2 server's: its kind and its payload.
pub async fn http2_next(read: &mut (impl AsyncRead + Unpin)) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 9];
    read.read_exact(&mut head).await?;
    let len = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
    let mut payload = vec![0; len];
    read.read_exact(&mut payload).await?;
    Ok((head[3], payload))
}

/// Holds back what arrives on a [`Valved`] socket until it is opened.
pub struct Valve(Rc<ValveState>);

#[derive(Default)]
struct ValveState {
    open: Cell<bool>,
    waiting: RefCell<Option<Waker>>,
}

/// A socket behind a [`Valve`]. Writes pass.
pub struct Valved {
    tcp: TcpStream,
    valve: Rc<ValveState>,
}

impl Valve {
    /// `tcp` behind a valve that is shut.
    pub fn new(tcp: TcpStream) -> (Valve, Valved) {
        let valve = Rc::new(ValveState::default());
        (Valve(valve.clone()), Valved { tcp, valve })
    }

    /// Lets everything through from now on.
    pub fn open(&self) {
        self.0.open.set(true);
        if let Some(reader) = self.0.waiting.take() {
            reader.wake();
        }
    }
}

impl AsyncRead for Valved {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.valve.open.get() {
            this.valve.waiting.replace(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        Pin::new(&mut this.tcp).poll_read(cx, buf)
    }
}

impl AsyncWrite for Valved {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().tcp).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tcp).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tcp).poll_shutdown(cx)
    }
}
