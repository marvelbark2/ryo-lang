//! The harness of the protocol tests: a server on a loopback socket running
//! a driver of T-HT-03 on a local executor, a raw HTTP/1.1 client, an HTTP/2
//! client over the h2 crate, and a scripted handler that records what it
//! saw.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use ryo_http::api::{
    BodyError, BodyStream, ChunkStream, ConnectionInfo, ConnectionLimits, FileRange, Handler,
    HeadError, HeaderList, HeaderName, HeaderValue, PendingUpgrade, Refusal, RefusalCause, Request,
    Response, ResponseBody, Scheme, SendOutcome, Sending, Status, StreamError, TrustedProxies,
    Upgrade, UpgradeError, UpgradeProtocol, Version,
};
use ryo_http::limits::{ConnectionConfig, ConnectionEnd};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};

/// How long a test waits for anything before failing.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// Runs a test body on a current-thread runtime and a local set, as a
/// worker of the server does (D5).
pub fn run<F: Future>(f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        tokio::time::timeout(Duration::from_secs(60), f)
            .await
            .expect("the test took longer than a minute")
    })
}

/// Waits for `f`, failing the test after [`PATIENCE`].
pub async fn within<F: Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(PATIENCE, f).await {
        Ok(v) => v,
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

/// The protocol a server speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    /// `h1::serve`.
    H1,
    /// `h2::serve`.
    H2,
    /// `h2::serve_cleartext`, which tells the two apart.
    Cleartext,
}

/// Both protocols, for tests run over each.
pub const BOTH: [Proto; 2] = [Proto::H1, Proto::H2];

/// Limits for tests: the defaults, with the changes `f` makes.
pub fn config(f: impl FnOnce(&mut ConnectionLimits)) -> ConnectionConfig {
    let mut limits = ConnectionLimits::default();
    f(&mut limits);
    ConnectionConfig::new(limits, TrustedProxies::none()).unwrap()
}

/// A server on 127.0.0.1.
pub struct Server {
    pub addr: SocketAddr,
    ends: Rc<RefCell<Vec<ConnectionEnd>>>,
    ended: Rc<Notify>,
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
        let ends = Rc::new(RefCell::new(Vec::new()));
        let ended = Rc::new(Notify::new());
        let (stop, stop_rx) = watch::channel(None);
        let config = Rc::new(config);
        let (e, n) = (ends.clone(), ended.clone());
        let accepting = tokio::task::spawn_local(async move {
            let mut id = 0;
            loop {
                let Ok((socket, peer)) = listener.accept().await else {
                    return;
                };
                socket.set_nodelay(true).unwrap();
                id += 1;
                let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                let (handler, config, ends, ended) =
                    (handler.clone(), config.clone(), e.clone(), n.clone());
                let mut rx = stop_rx.clone();
                tokio::task::spawn_local(async move {
                    let shutdown = async move {
                        loop {
                            if let Some(d) = *rx.borrow_and_update() {
                                return d;
                            }
                            if rx.changed().await.is_err() {
                                std::future::pending::<()>().await;
                            }
                        }
                    };
                    let end = match proto {
                        Proto::H1 => {
                            ryo_http::h1::serve(socket, &info, &config, &*handler, shutdown).await
                        }
                        Proto::H2 => {
                            ryo_http::h2::serve(socket, &info, &config, &*handler, shutdown).await
                        }
                        Proto::Cleartext => {
                            ryo_http::h2::serve_cleartext(
                                socket, &info, &config, &*handler, shutdown,
                            )
                            .await
                        }
                    };
                    ends.borrow_mut().push(end);
                    ended.notify_waiters();
                });
            }
        });
        Server {
            addr,
            ends,
            ended,
            stop,
            accepting,
        }
    }

    /// Begins shutdown with a grace period ending at `deadline`.
    pub fn shutdown(&self, deadline: Instant) {
        self.stop.send_replace(Some(deadline));
    }

    /// Waits until `n` connections have ended; their ends, in order.
    pub async fn ends(&self, n: usize) -> Vec<ConnectionEnd> {
        within("connections to end", async {
            loop {
                let notified = self.ended.notified();
                if self.ends.borrow().len() >= n {
                    return self.ends.borrow().clone();
                }
                notified.await;
            }
        })
        .await
    }

    /// The ends so far.
    pub fn ended(&self) -> Vec<ConnectionEnd> {
        self.ends.borrow().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

// ---------------------------------------------------------------------------
// HTTP/1.1 client

/// A response as an HTTP/1.1 client reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H1Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The body was sent in the chunked coding.
    pub chunked: bool,
}

impl H1Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A raw HTTP/1.1 client: writes bytes, reads responses.
pub struct H1Client {
    pub stream: TcpStream,
    buf: BytesMut,
    eof: bool,
}

impl H1Client {
    pub async fn connect(addr: SocketAddr) -> H1Client {
        let stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        H1Client {
            stream,
            buf: BytesMut::new(),
            eof: false,
        }
    }

    pub async fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
    }

    /// Sends, ignoring a failure (the server may have closed).
    pub async fn try_send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes).await
    }

    async fn fill(&mut self) -> bool {
        if self.eof {
            return false;
        }
        let mut chunk = [0u8; 16 * 1024];
        match within("bytes from the server", self.stream.read(&mut chunk)).await {
            Ok(0) | Err(_) => {
                self.eof = true;
                false
            }
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                true
            }
        }
    }

    async fn line(&mut self) -> Option<String> {
        loop {
            if let Some(i) = self.buf.windows(2).position(|w| w == b"\r\n") {
                let line = self.buf.split_to(i + 2);
                return Some(String::from_utf8_lossy(&line[..i]).into_owned());
            }
            if !self.fill().await {
                return None;
            }
        }
    }

    pub async fn exact(&mut self, n: usize) -> Option<Vec<u8>> {
        while self.buf.len() < n {
            if !self.fill().await {
                return None;
            }
        }
        Some(self.buf.split_to(n).to_vec())
    }

    /// Reads the next head (an interim response included); `None` when
    /// the connection closed first.
    pub async fn head(&mut self) -> Option<H1Response> {
        let status_line = self.line().await?;
        let mut parts = status_line.splitn(3, ' ');
        assert_eq!(
            parts.next(),
            Some("HTTP/1.1"),
            "status line {status_line:?}"
        );
        let status: u16 = parts.next().unwrap().parse().unwrap();
        let mut headers = Vec::new();
        loop {
            let line = self.line().await?;
            if line.is_empty() {
                break;
            }
            let (n, v) = line.split_once(':').expect("field line");
            headers.push((n.to_owned(), v.trim().to_owned()));
        }
        Some(H1Response {
            status,
            headers,
            body: Vec::new(),
            chunked: false,
        })
    }

    /// Reads a whole response to a request that is not `HEAD`; an interim
    /// `100` is returned as it is.
    pub async fn response(&mut self) -> Option<H1Response> {
        let mut r = self.head().await?;
        if r.status < 200 || r.status == 204 || r.status == 304 {
            return Some(r);
        }
        if r.header("transfer-encoding")
            .is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
        {
            r.chunked = true;
            loop {
                let size = self.line().await?;
                let size =
                    usize::from_str_radix(size.split(';').next().unwrap().trim(), 16).unwrap();
                if size == 0 {
                    // Trailer section: lines up to the empty one.
                    while !self.line().await?.is_empty() {}
                    break;
                }
                let data = self.exact(size + 2).await?;
                assert_eq!(&data[size..], b"\r\n");
                r.body.extend_from_slice(&data[..size]);
            }
        } else if let Some(n) = r.header("content-length") {
            let n: usize = n.parse().unwrap();
            r.body = self.exact(n).await?;
        } else {
            while self.fill().await {}
            r.body = self.buf.split().to_vec();
        }
        Some(r)
    }

    /// Whether the server closed the connection: reads until the end,
    /// discarding bytes; `false` if bytes keep coming past `limit`.
    pub async fn closed(&mut self) -> bool {
        self.buf.clear();
        while self.fill().await {
            if self.buf.len() > 1 << 20 {
                return false;
            }
        }
        true
    }

    /// The bytes received and not yet consumed.
    pub fn pending(&self) -> &[u8] {
        &self.buf
    }
}

/// `GET path` with a `Host`, over HTTP/1.1.
pub fn get(path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nhost: example.com\r\n\r\n")
}

// ---------------------------------------------------------------------------
// HTTP/2 client

/// A response as an HTTP/2 client reads it; `reset` when the stream was
/// reset instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H2Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl H2Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// An HTTP/2 client connection over the h2 crate (cleartext, prior
/// knowledge).
pub struct H2Client {
    pub send: h2::client::SendRequest<Bytes>,
    pub conn: tokio::task::JoinHandle<Result<(), h2::Error>>,
}

impl H2Client {
    pub async fn connect(addr: SocketAddr) -> H2Client {
        H2Client::connect_with(addr, h2::client::Builder::new()).await
    }

    pub async fn connect_with(addr: SocketAddr, builder: h2::client::Builder) -> H2Client {
        let stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        let (send, conn) = within("the HTTP/2 handshake", builder.handshake(stream))
            .await
            .unwrap();
        let conn = tokio::task::spawn_local(conn);
        H2Client { send, conn }
    }

    /// Sends a request with `body` (none when empty and `end`); returns the
    /// response, or the reason of a reset.
    pub async fn request(
        &mut self,
        req: http::Request<()>,
        body: &[u8],
    ) -> Result<H2Response, h2::Error> {
        let mut send = within("send capacity", self.send.clone().ready()).await?;
        let (response, mut stream) = send.send_request(req, body.is_empty())?;
        if !body.is_empty() {
            stream.send_data(Bytes::copy_from_slice(body), true)?;
        }
        h2_read(response).await
    }

    /// `GET path` with `:authority` example.com.
    pub async fn get(&mut self, path: &str) -> Result<H2Response, h2::Error> {
        self.request(h2_request("GET", path), b"").await
    }

    /// Whether the connection has ended (the server sent `GOAWAY` and
    /// closed, or the socket closed).
    pub async fn ended(self) -> Result<(), h2::Error> {
        drop(self.send);
        within("the HTTP/2 connection to end", self.conn)
            .await
            .unwrap()
    }
}

/// A request with `:authority` example.com.
pub fn h2_request(method: &str, path: &str) -> http::Request<()> {
    http::Request::builder()
        .method(method)
        .uri(format!("http://example.com{path}"))
        .body(())
        .unwrap()
}

/// Reads a response and its body, giving back flow-control capacity.
pub async fn h2_read(response: h2::client::ResponseFuture) -> Result<H2Response, h2::Error> {
    let response = within("an HTTP/2 response", response).await?;
    let (parts, mut body) = response.into_parts();
    let mut out = Vec::new();
    while let Some(chunk) = within("an HTTP/2 body", body.data()).await {
        let chunk = chunk?;
        body.flow_control().release_capacity(chunk.len()).unwrap();
        out.extend_from_slice(&chunk);
    }
    let headers = parts
        .headers
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    Ok(H2Response {
        status: parts.status.as_u16(),
        headers,
        body: out,
    })
}

// ---------------------------------------------------------------------------
// A raw HTTP/2 peer, for what the h2 crate's client will not send

/// Frame types.
pub const DATA: u8 = 0x0;
pub const HEADERS: u8 = 0x1;
pub const RST_STREAM: u8 = 0x3;
pub const SETTINGS: u8 = 0x4;
pub const PING: u8 = 0x6;
pub const GOAWAY: u8 = 0x7;
pub const CONTINUATION: u8 = 0x9;
/// Flags.
pub const END_STREAM: u8 = 0x1;
pub const ACK: u8 = 0x1;
pub const END_HEADERS: u8 = 0x4;

/// The client connection preface.
pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// One frame.
pub fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = payload.len() as u32;
    let mut f = vec![(len >> 16) as u8, (len >> 8) as u8, len as u8, kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// An HPACK string without Huffman coding (RFC 7541 §5.1, §5.2).
fn hpack_string(out: &mut Vec<u8>, s: &[u8]) {
    let mut n = s.len();
    if n < 127 {
        out.push(n as u8);
    } else {
        out.push(127);
        n -= 127;
        while n >= 128 {
            out.push((n % 128) as u8 | 0x80);
            n /= 128;
        }
        out.push(n as u8);
    }
    out.extend_from_slice(s);
}

/// A field block of literal fields without indexing (RFC 7541 §6.2.2),
/// without Huffman coding.
pub fn literal(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (n, v) in fields {
        out.push(0x00);
        hpack_string(&mut out, n.as_bytes());
        hpack_string(&mut out, v.as_bytes());
    }
    out
}

/// How a raw stream ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawAnswer {
    /// A response whose `:status` was encoded as this static-table index
    /// (8 is 200, 12 is 400, 13 is 404).
    Status(u8),
    /// `RST_STREAM` with this code.
    Reset(u32),
    /// `GOAWAY` with this code (other than `NO_ERROR`).
    GoAway(u32),
    /// The connection closed.
    Closed,
}

/// A raw HTTP/2 client over TCP.
pub struct RawH2 {
    pub stream: TcpStream,
    buf: BytesMut,
}

impl RawH2 {
    pub async fn connect(addr: SocketAddr) -> RawH2 {
        let stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        RawH2 {
            stream,
            buf: BytesMut::new(),
        }
    }

    /// The preface and an empty `SETTINGS`.
    pub async fn handshake(&mut self) {
        let mut out = PREFACE.to_vec();
        out.extend(frame(SETTINGS, 0, 0, &[]));
        self.send(&out).await;
    }

    /// [`RawH2::handshake`], then reads up to the server's `SETTINGS` and
    /// acknowledges it, so that nothing is sent later on the reader's own
    /// account (a frame between HEADERS and CONTINUATION is an error).
    pub async fn handshake_acked(&mut self) {
        self.handshake().await;
        loop {
            match self.next_frame().await {
                Some((SETTINGS, flags, _, _)) if flags & ACK == 0 => return,
                Some(_) => {}
                None => panic!("closed during the handshake"),
            }
        }
    }

    pub async fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).await.unwrap();
    }

    /// The next frame, acknowledging `SETTINGS` and `PING` on the way;
    /// `None` when the connection closed.
    pub async fn next_frame(&mut self) -> Option<(u8, u8, u32, Vec<u8>)> {
        loop {
            if self.buf.len() >= 9 {
                let len = u32::from_be_bytes([0, self.buf[0], self.buf[1], self.buf[2]]) as usize;
                if self.buf.len() >= 9 + len {
                    let head = self.buf.split_to(9);
                    let payload = self.buf.split_to(len).to_vec();
                    let (kind, flags) = (head[3], head[4]);
                    let stream =
                        u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
                    if kind == SETTINGS && flags & ACK == 0 {
                        let _ = self.stream.write_all(&frame(SETTINGS, ACK, 0, &[])).await;
                    }
                    if kind == PING && flags & ACK == 0 {
                        let _ = self.stream.write_all(&frame(PING, ACK, 0, &payload)).await;
                    }
                    return Some((kind, flags, stream, payload));
                }
            }
            let mut chunk = [0u8; 16 * 1024];
            match within("frames from the server", self.stream.read(&mut chunk)).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    /// Reads frames until stream `id` is answered or reset, or the
    /// connection ends.
    pub async fn answer(&mut self, id: u32) -> RawAnswer {
        loop {
            let Some((kind, _, stream, payload)) = self.next_frame().await else {
                return RawAnswer::Closed;
            };
            match kind {
                HEADERS if stream == id => {
                    // Skip dynamic table size updates (001xxxxx).
                    let first = payload.iter().find(|&&b| b & 0xe0 != 0x20).copied();
                    return RawAnswer::Status(first.map_or(0, |b| b & 0x7f));
                }
                RST_STREAM if stream == id => {
                    return RawAnswer::Reset(u32::from_be_bytes(payload[..4].try_into().unwrap()));
                }
                GOAWAY => {
                    let code = u32::from_be_bytes(payload[4..8].try_into().unwrap());
                    // A graceful GOAWAY leaves the streams it covers to
                    // finish.
                    if code != 0 {
                        return RawAnswer::GoAway(code);
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether the server closed the connection (after any frames).
    pub async fn closed(&mut self) -> bool {
        while self.next_frame().await.is_some() {}
        true
    }

    /// Reads frames until stream `id` ends; `None` when the connection ended
    /// first. Unlike [`RawH2::answer`], it tells the h2 crate's own answer
    /// (a head alone) from a handler's (a head, then DATA).
    pub async fn reply(&mut self, id: u32) -> Option<RawReply> {
        let mut body = Vec::new();
        loop {
            let (kind, flags, stream, payload) = self.next_frame().await?;
            if stream != id {
                continue;
            }
            let end = flags & END_STREAM != 0;
            match kind {
                HEADERS if end => {
                    let head_only = body.is_empty();
                    return Some(RawReply {
                        head_only,
                        body,
                        reset: None,
                    });
                }
                DATA => {
                    body.extend_from_slice(&payload);
                    if end {
                        return Some(RawReply {
                            head_only: false,
                            body,
                            reset: None,
                        });
                    }
                }
                RST_STREAM => {
                    let code = u32::from_be_bytes(payload[..4].try_into().unwrap());
                    return Some(RawReply {
                        head_only: false,
                        body,
                        reset: Some(code),
                    });
                }
                _ => {}
            }
        }
    }
}

/// How a raw stream ended, as [`RawH2::reply`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawReply {
    /// The stream ended with its HEADERS frame: a head and no body.
    pub head_only: bool,
    /// The DATA received.
    pub body: Vec<u8>,
    /// The code of the `RST_STREAM` that ended the stream, if one did.
    pub reset: Option<u32>,
}

// ---------------------------------------------------------------------------
// The scripted handler

/// What a refusal offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub cause: RefusalCause,
    pub version: Option<Version>,
    pub method: Option<String>,
    pub target: Option<String>,
    pub headers: Option<usize>,
    pub error: Option<HeadError>,
}

/// What a served request looked like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub authority: String,
    pub version: Version,
    pub upgrade: Option<UpgradeProtocol>,
    pub declared: Option<u64>,
}

/// The status the tests' handler gives each refusal cause (the interim
/// reading of SFI-10).
pub fn refusal_status(cause: RefusalCause) -> u16 {
    match cause {
        RefusalCause::Malformed => 400,
        RefusalCause::HeadTooLarge | RefusalCause::TooManyHeaders => 431,
        RefusalCause::HeadTimeout => 408,
        RefusalCause::Unsupported => 501,
        _ => 400,
    }
}

const TEXT: HeaderName = HeaderName::from_static("content-type");
const PLAIN: HeaderValue = HeaderValue::from_static("text/plain");

fn text(status: u16, body: &'static str) -> Option<Response> {
    let mut headers = HeaderList::new();
    headers.append(TEXT, PLAIN).unwrap();
    Some(
        Response::full(
            Status::new(status).unwrap(),
            headers,
            Bytes::from_static(body.as_bytes()),
        )
        .unwrap(),
    )
}

fn query<'q>(q: Option<&'q str>, key: &str) -> Option<&'q str> {
    q?.split('&')
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
}

/// The handler of the protocol tests. Paths:
///
/// - `/hello`: 200 `hello, world` (the handler of `tests/memory.rs`).
/// - `/echo`: reads the body under `max_body` and answers it; 413, 400 or
///   408 when reading fails.
/// - `/limit`: sets `max_body` and answers 413 at once if the declared
///   length exceeds it, else 200 without reading.
/// - `/ignore`: answers without reading the body.
/// - `/big?n=`: a body of `n` bytes in one buffer.
/// - `/stream?n=&size=`: `n` chunks of `size` bytes, length unknown.
/// - `/sized-stream?n=&size=`: the same with the length stated.
/// - `/stall`: one chunk, then nothing; the stream records its drop.
/// - `/fail`: one chunk, then a failure.
/// - `/file?n=`: a file range of `n` bytes.
/// - `/status?c=`: an empty response with that status.
/// - `/wait`: waits until the exchange is closed, then answers 200 (never
///   written).
/// - `/shutdown`: waits for shutdown, then answers `bye`.
/// - `/none`: not answered.
/// - `/sleep?ms=`: answers after `ms` milliseconds, closed or not.
/// - `/ws`: accepts the offered upgrade and echoes the stream.
/// - `/foreign`: answers with the acceptance of an offer made in the handler.
/// - `/watch`: answers 200 `watched` and records the delivery outcome.
/// - `/cookies`: answers the `cookie` fields the handler sees: how many,
///   then their values, `1 a=1; b=2` for one field.
#[derive(Default)]
pub struct App {
    pub served: RefCell<Vec<Served>>,
    pub refused: RefCell<Vec<Seen>>,
    /// Exchanges that saw their events closed.
    pub closed: Cell<usize>,
    /// Shutdown deadlines seen.
    pub shutdowns: RefCell<Vec<Instant>>,
    pub max_body: Cell<Option<u64>>,
    /// Refusals wait for a close or shutdown before answering.
    pub suspend_refusals: Cell<bool>,
    /// Refusals are answered with an upgrade acceptance.
    pub refuse_with_upgrade: Cell<bool>,
    pub stall_dropped: Rc<Cell<bool>>,
    pub outcomes: Rc<RefCell<Vec<SendOutcome>>>,
    pub upgrades: Rc<RefCell<Vec<Result<(), UpgradeError>>>>,
    pub body_errors: RefCell<Vec<BodyError>>,
}

impl App {
    pub fn new() -> Rc<App> {
        Rc::new(App::default())
    }

    pub fn served(&self) -> Vec<Served> {
        self.served.borrow().clone()
    }

    pub fn refused(&self) -> Vec<Seen> {
        self.refused.borrow().clone()
    }
}

/// Chunks of a fixed size.
struct Chunks {
    left: usize,
    size: usize,
}

impl ChunkStream for Chunks {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        self.left -= 1;
        Poll::Ready(Some(Ok(Bytes::from(vec![b'x'; self.size]))))
    }
}

/// One chunk, then pending forever; records its drop.
struct Stall {
    sent: bool,
    dropped: Rc<Cell<bool>>,
}

impl ChunkStream for Stall {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if self.sent {
            return Poll::Pending;
        }
        self.sent = true;
        Poll::Ready(Some(Ok(Bytes::from_static(b"first"))))
    }
}

impl Drop for Stall {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

/// One chunk, then a failure.
struct Failing(bool);

impl ChunkStream for Failing {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if self.0 {
            return Poll::Ready(Some(Err(StreamError::new("broken"))));
        }
        self.0 = true;
        Poll::Ready(Some(Ok(Bytes::from_static(b"partial"))))
    }
}

fn watch_outcome(sending: Option<Sending>, into: Rc<RefCell<Vec<SendOutcome>>>) {
    if let Some(sending) = sending {
        tokio::task::spawn_local(async move {
            let outcome = sending.await;
            into.borrow_mut().push(outcome);
        });
    }
}

fn watch_upgrade(pending: PendingUpgrade, into: Rc<RefCell<Vec<Result<(), UpgradeError>>>>) {
    tokio::task::spawn_local(async move {
        match pending.await {
            Ok(mut io) => {
                into.borrow_mut().push(Ok(()));
                // Echo until the client closes.
                while let Some(Ok(chunk)) = io.recv().await {
                    if io.send(chunk).await.is_err() {
                        break;
                    }
                }
                let _ = io.close().await;
            }
            Err(e) => into.borrow_mut().push(Err(e)),
        }
    });
}

impl Handler for App {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let head = request.head;
        self.served.borrow_mut().push(Served {
            method: head.method_str().to_owned(),
            path: head.path().to_owned(),
            query: head.query().map(str::to_owned),
            authority: head.authority().to_owned(),
            version: head.version(),
            upgrade: head.upgrade(),
            declared: request.body.declared_length(),
        });
        let q = head.query();
        let n = |key: &str, default: usize| {
            query(q, key)
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let mut body = request.body;
        let events = request.events;
        match head.path() {
            "/hello" => text(200, "hello, world"),
            "/echo" => {
                if let Some(max) = self.max_body.get()
                    && let Err(e) = body.limit(max)
                {
                    self.body_errors.borrow_mut().push(e);
                    return text(413, "too large");
                }
                let mut all = Vec::new();
                loop {
                    match body.chunk().await {
                        None => break,
                        Some(Ok(c)) => all.extend_from_slice(&c),
                        Some(Err(e)) => {
                            self.body_errors.borrow_mut().push(e);
                            return match e {
                                BodyError::TooLarge { .. } => text(413, "too large"),
                                BodyError::Timeout => text(408, "slow body"),
                                _ => text(400, "bad body"),
                            };
                        }
                    }
                }
                Response::full(Status::OK, HeaderList::new(), Bytes::from(all)).ok()
            }
            "/limit" => {
                let max = self.max_body.get().unwrap_or(1 << 20);
                match body.limit(max) {
                    Err(e) => {
                        self.body_errors.borrow_mut().push(e);
                        text(413, "too large")
                    }
                    Ok(()) => text(200, "fits"),
                }
            }
            "/ignore" => text(200, "ignored"),
            "/big" => {
                let len = n("n", 1 << 20);
                Response::full(Status::OK, HeaderList::new(), Bytes::from(vec![b'b'; len])).ok()
            }
            "/stream" => {
                let s = BodyStream::new(Chunks {
                    left: n("n", 3),
                    size: n("size", 5),
                });
                Response::new(Status::OK, HeaderList::new(), ResponseBody::Stream(s)).ok()
            }
            "/sized-stream" => {
                let (count, size) = (n("n", 3), n("size", 5));
                let s =
                    BodyStream::with_length(Chunks { left: count, size }, (count * size) as u64);
                Response::new(Status::OK, HeaderList::new(), ResponseBody::Stream(s)).ok()
            }
            "/stall" => {
                let s = BodyStream::new(Stall {
                    sent: false,
                    dropped: self.stall_dropped.clone(),
                });
                let mut r =
                    Response::new(Status::OK, HeaderList::new(), ResponseBody::Stream(s)).ok()?;
                watch_outcome(r.watch_send(), self.outcomes.clone());
                Some(r)
            }
            "/fail" => {
                let s = BodyStream::new(Failing(false));
                let mut r =
                    Response::new(Status::OK, HeaderList::new(), ResponseBody::Stream(s)).ok()?;
                watch_outcome(r.watch_send(), self.outcomes.clone());
                Some(r)
            }
            "/file" => {
                let len = n("n", 100_000);
                let mut file = tempfile();
                std::io::Write::write_all(&mut file, &vec![b'f'; len]).unwrap();
                let range = FileRange::whole(file).unwrap();
                Response::new(Status::OK, HeaderList::new(), ResponseBody::File(range)).ok()
            }
            "/status" => {
                let code = n("c", 204) as u16;
                Response::new(
                    Status::new(code).unwrap(),
                    HeaderList::new(),
                    ResponseBody::Empty,
                )
                .ok()
            }
            "/wait" => {
                events.closed().await;
                self.closed.set(self.closed.get() + 1);
                text(200, "too late")
            }
            "/shutdown" => {
                let deadline = events.shutdown().await;
                self.shutdowns.borrow_mut().push(deadline);
                text(200, "bye")
            }
            "/none" => None,
            "/sleep" => {
                // Ignores its events: a handler that is slow to unwind.
                tokio::time::sleep(Duration::from_millis(n("ms", 1000) as u64)).await;
                text(200, "slept")
            }
            "/ws" => match request.upgrade {
                Some(upgrade) => {
                    let (response, pending) = upgrade.accept(HeaderList::new());
                    watch_upgrade(pending, self.upgrades.clone());
                    Some(response)
                }
                None => text(400, "no upgrade offered"),
            },
            "/foreign" => {
                let (upgrade, _offer) = Upgrade::offer(UpgradeProtocol::WebSocket);
                let (mut response, pending) = upgrade.accept(HeaderList::new());
                watch_upgrade(pending, self.upgrades.clone());
                watch_outcome(response.watch_send(), self.outcomes.clone());
                Some(response)
            }
            "/cookies" => {
                let cookies: Vec<_> = head
                    .headers()
                    .get_all("cookie")
                    .map(String::from_utf8_lossy)
                    .collect();
                let seen = format!("{} {}", cookies.len(), cookies.join(" | "));
                Response::full(Status::OK, HeaderList::new(), Bytes::from(seen)).ok()
            }
            "/watch" => {
                let mut r = text(200, "watched")?;
                watch_outcome(r.watch_send(), self.outcomes.clone());
                Some(r)
            }
            _ => text(404, "not found"),
        }
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.refused.borrow_mut().push(Seen {
            cause: refusal.cause,
            version: refusal.version,
            method: refusal.method.map(str::to_owned),
            target: refusal.target.map(str::to_owned),
            headers: refusal.headers.map(|h| h.len()),
            error: refusal.error,
        });
        if self.suspend_refusals.get() {
            let events = refusal.events.clone();
            std::future::poll_fn(|cx| {
                if events.poll_closed(cx).is_ready() {
                    return Poll::Ready(());
                }
                events.poll_shutdown(cx).map(|_| ())
            })
            .await;
            if events.is_closed() {
                self.closed.set(self.closed.get() + 1);
            }
            if let Some(d) = events.shutdown_deadline() {
                self.shutdowns.borrow_mut().push(d);
            }
        }
        if self.refuse_with_upgrade.get() {
            let (upgrade, _offer) = Upgrade::offer(UpgradeProtocol::WebSocket);
            let (mut response, pending) = upgrade.accept(HeaderList::new());
            watch_upgrade(pending, self.upgrades.clone());
            watch_outcome(response.watch_send(), self.outcomes.clone());
            return Some(response);
        }
        let status = refusal_status(refusal.cause);
        let mut r = text(status, "refused")?;
        watch_outcome(r.watch_send(), self.outcomes.clone());
        Some(r)
    }
}

/// An anonymous temporary file (removed at once; the handle keeps it).
fn tempfile() -> std::fs::File {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "ryo-http-protocols-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    file
}

/// A future that yields once.
pub struct YieldNow(bool);

impl Future for YieldNow {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Waits until `f` holds, failing after [`PATIENCE`].
pub async fn until(what: &str, f: impl Fn() -> bool) {
    within(what, async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}

/// Lets the server's tasks run.
pub async fn settle() {
    for _ in 0..20 {
        YieldNow(false).await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
}

/// The handler of `tests/memory.rs::a_fixed_response_is_served_alike_over_http1_and_http2`.
#[derive(Default)]
pub struct Fixed {
    pub served: Cell<usize>,
}

impl Handler for Fixed {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        self.served.set(self.served.get() + 1);
        assert_eq!(request.head.path(), "/hello");
        let mut headers = HeaderList::new();
        headers.append(TEXT, PLAIN).unwrap();
        Some(Response::full(Status::OK, headers, Bytes::from_static(b"hello, world")).unwrap())
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Some(
            Response::full(
                Status::BAD_REQUEST,
                HeaderList::new(),
                Bytes::from_static(b"bad request"),
            )
            .unwrap(),
        )
    }
}
