//! A server on loopback sockets, over either driver, and its clients: the
//! WebSocket client is tungstenite's, over a socket or over a stream of an
//! HTTP/2 connection.

use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, ConnectionLimits, Events, Handler, HeaderList, Refusal, Request, Response,
    Scheme, Status, TrustedProxies,
};
use ryo_http::limits::ConnectionConfig;
use ryo_http::ws::{self, Config, Finished, Socket};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

pub type Local<T> = Pin<Box<dyn Future<Output = T>>>;

/// The protocol a server speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    H1,
    H2,
}

pub const BOTH: [Proto; 2] = [Proto::H1, Proto::H2];

/// How long a test waits for anything on the network.
const PATIENCE: Duration = Duration::from_secs(20);

pub async fn within<F: Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(PATIENCE, f).await {
        Ok(v) => v,
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

/// Waits until `check` holds.
pub async fn until(what: &str, check: impl Fn() -> bool) {
    within(what, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// The limits of a server, with the changes `f` makes.
pub fn limits(f: impl FnOnce(&mut ConnectionLimits)) -> ConnectionConfig {
    let mut limits = ConnectionLimits::default();
    f(&mut limits);
    ConnectionConfig::new(limits, TrustedProxies::none()).unwrap()
}

/// A server of either protocol on 127.0.0.1.
pub struct Server {
    pub addr: SocketAddr,
    pub proto: Proto,
    stop: watch::Sender<Option<Instant>>,
    accepting: tokio::task::JoinHandle<()>,
}

impl Server {
    pub async fn start<H: Handler + 'static>(
        proto: Proto,
        handler: Rc<H>,
        config: ConnectionConfig,
    ) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = watch::channel(None);
        let config = Rc::new(config);
        let accepting = tokio::task::spawn_local(async move {
            let mut id = 0;
            while let Ok((socket, peer)) = listener.accept().await {
                socket.set_nodelay(true).unwrap();
                id += 1;
                let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                let (handler, config) = (handler.clone(), config.clone());
                let mut stopped = stopped.clone();
                tokio::task::spawn_local(async move {
                    let stop = async move {
                        match stopped.wait_for(Option::is_some).await.map(|d| *d) {
                            Ok(Some(deadline)) => deadline,
                            _ => std::future::pending().await,
                        }
                    };
                    match proto {
                        Proto::H1 => {
                            ryo_http::h1::serve(socket, &info, &config, &*handler, stop).await
                        }
                        Proto::H2 => {
                            ryo_http::h2::serve(socket, &info, &config, &*handler, stop).await
                        }
                    }
                });
            }
        });
        Server {
            addr,
            proto,
            stop,
            accepting,
        }
    }

    /// Asks the server to stop, with a grace period until `deadline`.
    pub fn shutdown(&self, deadline: Instant) {
        self.stop.send_replace(Some(deadline));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

/// A site of one socket route, whose body is a function: what a `ws` route
/// is to the web runtime.
pub struct Route {
    config: Config,
    body: Box<dyn Fn(Rc<Socket>) -> Local<()>>,
    /// How each connection ended, in order.
    pub finished: RefCell<Vec<Finished>>,
    /// The exchange's events, one for each connection.
    pub exchanges: RefCell<Vec<Events>>,
}

impl Route {
    pub fn new<F: Future<Output = ()> + 'static>(
        config: Config,
        body: impl Fn(Rc<Socket>) -> F + 'static,
    ) -> Rc<Route> {
        Rc::new(Route {
            config,
            body: Box::new(move |socket| Box::pin(body(socket))),
            finished: RefCell::default(),
            exchanges: RefCell::default(),
        })
    }

    /// Sends every message back.
    pub fn echo(config: Config) -> Rc<Route> {
        Route::new(config, |socket| async move {
            while let Some(message) = socket.message().await {
                if socket.send(message).is_err() {
                    return;
                }
            }
        })
    }

    /// Waits until `n` connections are over; how the last of them ended.
    pub async fn ended(&self, n: usize) -> Finished {
        until("the connection's future", || {
            self.finished.borrow().len() >= n
        })
        .await;
        self.finished.borrow()[n - 1].clone()
    }
}

/// The handler of a route shares it with the tasks it starts.
pub struct Site(pub Rc<Route>);

impl Handler for Site {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let events = request.events.clone();
        let (response, upgraded) = request.upgrade?.accept(HeaderList::new());
        let route = self.0.clone();
        route.exchanges.borrow_mut().push(events.clone());
        tokio::task::spawn_local(async move {
            let Ok(io) = upgraded.await else { return };
            let (socket, connection) = ws::open(io, events, route.config);
            // Side by side in one task, as the web runtime may.
            let ((), finished) = tokio::join!((route.body)(Rc::new(socket)), connection);
            route.finished.borrow_mut().push(finished);
        });
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

pub async fn serve(proto: Proto, route: &Rc<Route>) -> Server {
    Server::start(proto, Rc::new(Site(route.clone())), limits(|_| {})).await
}

// ---------------------------------------------------------------------------
// Clients

pub trait Duplex: AsyncRead + AsyncWrite + Unpin {}
impl<T: AsyncRead + AsyncWrite + Unpin> Duplex for T {}

/// Opens the WebSocket at `/ws` and gives its bytes: nothing of the server's
/// has been read past the handshake.
pub async fn upgrade(server: &Server) -> Box<dyn Duplex> {
    match server.proto {
        Proto::H1 => Box::new(upgrade_h1(server.addr).await),
        Proto::H2 => Box::new(upgrade_h2(server.addr).await),
    }
}

/// The sample key of RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

pub async fn upgrade_h1(addr: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream
        .write_all(
            format!(
                "GET /ws HTTP/1.1\r\nhost: a\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
              sec-websocket-version: 13\r\nsec-websocket-key: {KEY}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        response.push(within("the handshake", stream.read_u8()).await.unwrap());
    }
    assert!(
        response.starts_with(b"HTTP/1.1 101 "),
        "{}",
        String::from_utf8_lossy(&response)
    );
    stream
}

/// Opens the WebSocket over HTTP/2 (RFC 8441), on a connection of its own.
pub async fn upgrade_h2(addr: SocketAddr) -> H2Stream {
    let socket = TcpStream::connect(addr).await.unwrap();
    socket.set_nodelay(true).unwrap();
    let (mut send, mut connection) = within("the h2 preface", h2::client::handshake(socket))
        .await
        .unwrap();
    // The server's settings say whether an extended CONNECT may be sent.
    std::future::poll_fn(|cx| {
        if !send.is_extended_connect_protocol_enabled()
            && let Poll::Ready(r) = Pin::new(&mut connection).poll(cx)
        {
            panic!("the connection ended: {r:?}");
        }
        if send.is_extended_connect_protocol_enabled() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    let connection = tokio::task::spawn_local(async move {
        let _ = connection.await;
    });
    let mut request = http::Request::builder()
        .method("CONNECT")
        .uri(format!("http://{addr}/ws"))
        .version(http::Version::HTTP_2)
        .header("sec-websocket-version", "13")
        .body(())
        .unwrap();
    request
        .extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    let (response, sending) = send.send_request(request, false).unwrap();
    let response = within("the acceptance", response).await.unwrap();
    assert_eq!(response.status(), 200);
    H2Stream {
        send: sending,
        recv: response.into_body(),
        chunk: Bytes::new(),
        connection,
        _handle: send,
    }
}

/// One stream of an HTTP/2 connection as a two-way stream of bytes. Dropped,
/// it resets the stream unless its sending side was ended.
pub struct H2Stream {
    pub send: h2::SendStream<Bytes>,
    recv: h2::RecvStream,
    chunk: Bytes,
    /// The task that carries the connection: aborted, the socket closes.
    pub connection: tokio::task::JoinHandle<()>,
    _handle: h2::client::SendRequest<Bytes>,
}

impl AsyncRead for H2Stream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        while self.chunk.is_empty() {
            match ready!(self.recv.poll_data(cx)) {
                None => return Poll::Ready(Ok(())),
                Some(Err(e)) => return Poll::Ready(Err(io::Error::other(e))),
                Some(Ok(chunk)) => {
                    let _ = self.recv.flow_control().release_capacity(chunk.len());
                    self.chunk = chunk;
                }
            }
        }
        let n = buf.remaining().min(self.chunk.len());
        buf.put_slice(&self.chunk.split_to(n));
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for H2Stream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        self.send.reserve_capacity(buf.len());
        let n = loop {
            match ready!(self.send.poll_capacity(cx)) {
                None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
                Some(Err(e)) => return Poll::Ready(Err(io::Error::other(e))),
                Some(Ok(0)) => {}
                Some(Ok(n)) => break n.min(buf.len()),
            }
        };
        self.send
            .send_data(Bytes::copy_from_slice(&buf[..n]), false)
            .map_err(io::Error::other)?;
        Poll::Ready(Ok(n))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(
            self.send
                .send_data(Bytes::new(), true)
                .map_err(io::Error::other),
        )
    }
}

/// Tungstenite's client on an upgraded stream.
pub async fn tungstenite(server: &Server) -> WebSocketStream<Box<dyn Duplex>> {
    let config = WebSocketConfig::default()
        .max_message_size(None)
        .max_frame_size(None);
    WebSocketStream::from_raw_socket(upgrade(server).await, Role::Client, Some(config)).await
}

/// How the server's bytes stand after a read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// More may come.
    Open,
    /// The server ended its side in good order.
    Ended,
    /// The connection, or the stream of it, was reset.
    Reset,
}

/// Reads whole frames of the server's until `n` have come or nothing more
/// can.
pub async fn read_n(io: &mut (impl AsyncRead + Unpin), n: usize) -> (Vec<super::Frame>, Flow) {
    let mut bytes = Vec::new();
    let mut frames = Vec::new();
    while frames.len() < n {
        let read = within("the server's frames", io.read_buf(&mut bytes)).await;
        frames.extend(super::read_frames(&mut bytes));
        match read {
            Ok(0) => return (frames, Flow::Ended),
            Ok(_) => {}
            Err(_) => return (frames, Flow::Reset),
        }
    }
    (frames, Flow::Open)
}

/// Reads the server's frames up to its Close, after which it sends nothing,
/// or as far as they go.
pub async fn read_to_close(io: &mut (impl AsyncRead + Unpin)) -> (Vec<super::Frame>, Flow) {
    let mut bytes = Vec::new();
    let mut frames = Vec::new();
    while !frames.iter().any(|f: &super::Frame| f.op == super::CLOSE) {
        let read = within("the server's Close", io.read_buf(&mut bytes)).await;
        frames.extend(super::read_frames(&mut bytes));
        match read {
            Ok(0) => return (frames, Flow::Ended),
            Ok(_) => {}
            Err(_) => return (frames, Flow::Reset),
        }
    }
    assert!(bytes.is_empty(), "something follows the Close");
    (frames, Flow::Open)
}
