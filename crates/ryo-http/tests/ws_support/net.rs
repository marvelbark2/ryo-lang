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
use ryo_http::limits::{ConnectionConfig, ConnectionEnd};
use ryo_http::ws::{self, Config, Finished, Socket};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::sync::watch;
use tokio::task::AbortHandle;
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
    /// How each connection ended, in order.
    pub ends: Rc<RefCell<Vec<ConnectionEnd>>>,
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
        let ends = Rc::new(RefCell::new(Vec::new()));
        let ended = ends.clone();
        let accepting = tokio::task::spawn_local(async move {
            let mut id = 0;
            while let Ok((socket, peer)) = listener.accept().await {
                socket.set_nodelay(true).unwrap();
                id += 1;
                let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                let (handler, config) = (handler.clone(), config.clone());
                let (mut stopped, ended) = (stopped.clone(), ended.clone());
                tokio::task::spawn_local(async move {
                    let stop = async move {
                        match stopped.wait_for(Option::is_some).await.map(|d| *d) {
                            Ok(Some(deadline)) => deadline,
                            _ => std::future::pending().await,
                        }
                    };
                    let end = match proto {
                        Proto::H1 => {
                            ryo_http::h1::serve(socket, &info, &config, &*handler, stop).await
                        }
                        Proto::H2 => {
                            ryo_http::h2::serve(socket, &info, &config, &*handler, stop).await
                        }
                    };
                    ended.borrow_mut().push(end);
                });
            }
        });
        Server {
            addr,
            proto,
            stop,
            accepting,
            ends,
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

/// Serves `route` on one end of a pair of Unix sockets, and gives the other.
/// The kernel holds a few KiB between them, where it holds half a megabyte
/// for a connection of its own on 127.0.0.1: what the client reads makes
/// room for the server at once.
pub fn serve_nearby(proto: Proto, route: &Rc<Route>) -> UnixStream {
    let (theirs, ours) = UnixStream::pair().unwrap();
    rustix::net::sockopt::set_socket_send_buffer_size(&ours, 4 * 1024).unwrap();
    let (site, config) = (Site(route.clone()), limits(|_| {}));
    tokio::task::spawn_local(async move {
        let nowhere = SocketAddr::from(([127, 0, 0, 1], 1));
        let info = ConnectionInfo::new(1, nowhere, nowhere, Scheme::Http);
        let never = std::future::pending();
        match proto {
            Proto::H1 => ryo_http::h1::serve(ours, &info, &config, &site, never).await,
            Proto::H2 => ryo_http::h2::serve(ours, &info, &config, &site, never).await,
        }
    });
    theirs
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

async fn connect(addr: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(addr).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

pub async fn upgrade_h1(addr: SocketAddr) -> TcpStream {
    upgrade_h1_over(connect(addr).await).await
}

/// The request that opens a WebSocket at `/ws` over HTTP/1.1.
pub fn handshake_h1() -> Vec<u8> {
    format!(
        "GET /ws HTTP/1.1\r\nhost: a\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-version: 13\r\nsec-websocket-key: {KEY}\r\n\r\n"
    )
    .into_bytes()
}

/// The same on a connection already made, one over TLS for example.
pub async fn upgrade_h1_over<IO: Duplex>(mut stream: IO) -> IO {
    stream.write_all(&handshake_h1()).await.unwrap();
    accepted_h1(&mut stream).await;
    stream
}

/// Reads the acceptance, and nothing past it.
pub async fn accepted_h1(stream: &mut (impl AsyncRead + Unpin)) {
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") {
        response.push(within("the handshake", stream.read_u8()).await.unwrap());
    }
    assert!(
        response.starts_with(b"HTTP/1.1 101 "),
        "{}",
        String::from_utf8_lossy(&response)
    );
}

/// Opens the WebSocket over HTTP/2 (RFC 8441), on a connection of its own.
pub async fn upgrade_h2(addr: SocketAddr) -> H2Stream {
    H2Client::connect(addr).await.upgrade().await
}

/// A connection of an HTTP/2 client, for as many sockets and requests as the
/// server allows on one.
pub struct H2Client {
    send: h2::client::SendRequest<Bytes>,
    connection: AbortHandle,
    /// How the connection ended.
    end: Rc<RefCell<Option<Result<(), h2::Error>>>>,
}

impl H2Client {
    pub async fn connect(addr: SocketAddr) -> H2Client {
        H2Client::over(connect(addr).await).await
    }

    /// Over a connection already made. Returns once the server's settings
    /// have come: they say whether an extended CONNECT may be sent.
    pub async fn over(io: impl Duplex + 'static) -> H2Client {
        H2Client::with_window(io, 65_535).await
    }

    /// The same, with room for `window` bytes of each stream.
    pub async fn with_window(io: impl Duplex + 'static, window: u32) -> H2Client {
        let mut builder = h2::client::Builder::new();
        builder.initial_window_size(window);
        let (send, mut connection) = within("the h2 preface", builder.handshake(io))
            .await
            .unwrap();
        let settings = std::future::poll_fn(|cx| {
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
        });
        within("the server's settings", settings).await;
        let end = Rc::new(RefCell::new(None));
        let connection = tokio::task::spawn_local({
            let end = end.clone();
            async move {
                let ended = connection.await;
                *end.borrow_mut() = Some(ended);
            }
        });
        H2Client {
            send,
            connection: connection.abort_handle(),
            end,
        }
    }

    /// Waits until the server has closed the connection: why it did.
    pub async fn closed(&self) -> Option<h2::Reason> {
        until("the connection's end", || self.end.borrow().is_some()).await;
        let end = self.end.borrow();
        end.as_ref().and_then(|end| end.as_ref().err()?.reason())
    }

    /// Opens a WebSocket at `/ws` on a stream of its own.
    pub async fn upgrade(&self) -> H2Stream {
        self.try_upgrade().await.unwrap()
    }

    /// The same on a connection that the server may have closed.
    pub async fn try_upgrade(&self) -> Result<H2Stream, h2::Error> {
        let mut request = http::Request::builder()
            .method("CONNECT")
            .uri("http://a/ws")
            .version(http::Version::HTTP_2)
            .header("sec-websocket-version", "13")
            .body(())
            .unwrap();
        request
            .extensions_mut()
            .insert(h2::ext::Protocol::from_static("websocket"));
        let mut send = self.send.clone().ready().await?;
        let (response, sending) = send.send_request(request, false)?;
        let response = within("the acceptance", response).await?;
        assert_eq!(response.status(), 200);
        Ok(H2Stream {
            send: sending,
            recv: response.into_body(),
            chunk: Bytes::new(),
            connection: self.connection.clone(),
            _handle: send,
        })
    }

    /// Asks for `/` as any page does; the status of the answer.
    pub async fn get(&self) -> u16 {
        let request = http::Request::get("http://a/").body(()).unwrap();
        let mut send = self.send.clone().ready().await.unwrap();
        let (response, _) = send.send_request(request, true).unwrap();
        within("an answer", response)
            .await
            .unwrap()
            .status()
            .as_u16()
    }
}

/// One stream of an HTTP/2 connection as a two-way stream of bytes. Dropped,
/// it resets the stream unless its sending side was ended.
pub struct H2Stream {
    pub send: h2::SendStream<Bytes>,
    recv: h2::RecvStream,
    chunk: Bytes,
    /// The task that carries the connection: aborted, the socket closes.
    pub connection: AbortHandle,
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
