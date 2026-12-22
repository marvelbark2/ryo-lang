//! HTTP clients for servers made of the crate's own listeners, TLS acceptor
//! and drivers: HTTP/1.1 and HTTP/2, in clear text and over TLS.

use std::io::ErrorKind;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use super::wire::{Slow, Valve};
use super::{tls_connect, tls_over};

/// How long a client waits for anything before it fails the test. The
/// slowest here takes about half of it to read what it asked for.
const PATIENCE: Duration = Duration::from_secs(60);

/// The sample `sec-websocket-key` of RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

/// A client's byte stream, clear or TLS.
pub trait Duplex: AsyncRead + AsyncWrite + Unpin {}

impl<T: AsyncRead + AsyncWrite + Unpin> Duplex for T {}

/// The protocol a client speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Http1,
    Http2,
}

/// Each protocol, in clear text (`false`) and over TLS.
pub const EVERY_KIND: [(Proto, bool); 4] = [
    (Proto::Http1, false),
    (Proto::Http1, true),
    (Proto::Http2, false),
    (Proto::Http2, true),
];

/// Where a client connects, and how.
#[derive(Clone)]
pub struct Dial {
    pub addr: SocketAddr,
    pub proto: Proto,
    /// The client side of TLS, offering `proto` by ALPN; `None` for clear
    /// text.
    pub tls: Option<Arc<rustls::ClientConfig>>,
}

/// A response read whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    /// Field names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut fields = self.headers.iter();
        fields.find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
}

/// How a request ended for its client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// A complete response.
    Answered(Answer),
    /// No byte of a response: the HTTP/1.1 connection closed, or the HTTP/2
    /// stream was reset with this code.
    Unanswered(Option<h2::Reason>),
    /// A head and part of a body, then the same.
    CutShort(Option<h2::Reason>),
}

impl Ending {
    pub fn answer(self) -> Answer {
        match self {
            Ending::Answered(answer) => answer,
            other => panic!("not answered: {other:?}"),
        }
    }
}

async fn patiently<F: Future>(what: &str, f: F) -> F::Output {
    match tokio::time::timeout(PATIENCE, f).await {
        Ok(v) => v,
        Err(_) => panic!("timed out waiting for {what}"),
    }
}

impl Dial {
    /// Connects, with the TLS handshake if there is one.
    pub async fn wire(&self) -> Box<dyn Duplex> {
        patiently("a connection", async {
            match &self.tls {
                Some(config) => {
                    let tls = tls_connect(config.clone(), self.addr, "localhost").await;
                    Box::new(tls.expect("TLS handshake")) as Box<dyn Duplex>
                }
                None => Box::new(TcpStream::connect(self.addr).await.expect("connect")),
            }
        })
        .await
    }

    /// Connects, with the protocol's own opening.
    pub async fn connect(&self) -> Client {
        self.open(self.wire().await, &h2::client::Builder::new())
            .await
    }

    /// Connects as [`Dial::connect`] does and sends `GET path`, both in the
    /// background, over TLS through a [`Valve`] that stays shut: the server
    /// has read the `ClientHello` and answered it, and the client is yet to
    /// see that. What the valve holds back is let go by opening it.
    pub async fn behind_the_handshake(&self, path: &'static str) -> (Valve, JoinHandle<Ending>) {
        let tcp = TcpStream::connect(self.addr).await.expect("connect");
        let (valve, wire) = Valve::new(tcp);
        let config = self.tls.clone().expect("a TLS server");
        let dial = self.clone();
        let request = tokio::task::spawn_local(async move {
            let Ok(tls) = tls_over(config, wire, "localhost").await else {
                return Ending::Unanswered(None);
            };
            let mut client = dial.open(Box::new(tls), &h2::client::Builder::new()).await;
            client.get(path).await
        });
        (valve, request)
    }

    /// Connects over a [`Slow`] socket that reads `rate` bytes a second into
    /// a receive buffer of `buffer` bytes, or of the system's choice. Over
    /// HTTP/2 the client has a window of `window` bytes for each stream and
    /// for the connection: a large one leaves the socket alone to hold the
    /// server back.
    pub async fn connect_slow(&self, rate: usize, window: u32, buffer: Option<u32>) -> Client {
        let slow = Slow::connect(self.addr, rate, buffer).await;
        let slow = slow.expect("connect");
        let wire = match &self.tls {
            Some(config) => {
                let tls = patiently("TLS", tls_over(config.clone(), slow, "localhost")).await;
                Box::new(tls.expect("TLS handshake")) as Box<dyn Duplex>
            }
            None => Box::new(slow),
        };
        let mut http2 = h2::client::Builder::new();
        http2
            .initial_window_size(window)
            .initial_connection_window_size(window);
        self.open(wire, &http2).await
    }

    async fn open(&self, wire: Box<dyn Duplex>, http2: &h2::client::Builder) -> Client {
        match self.proto {
            Proto::Http1 => Client::Http1(wire),
            Proto::Http2 => {
                let (send, conn) = patiently("HTTP/2", http2.handshake(wire))
                    .await
                    .expect("HTTP/2 handshake");
                Client::Http2(send, tokio::task::spawn_local(conn))
            }
        }
    }
}

/// One client connection.
pub enum Client {
    Http1(Box<dyn Duplex>),
    Http2(
        h2::client::SendRequest<Bytes>,
        JoinHandle<Result<(), h2::Error>>,
    ),
}

/// A request sent, whose end is still to be read.
pub enum Sent<'c> {
    Http1(&'c mut Box<dyn Duplex>),
    Http2(h2::client::ResponseFuture),
}

impl Client {
    /// Sends `GET path` with `host: app.test` and `fields`.
    pub async fn send(&mut self, path: &str, fields: &[(&str, &str)]) -> Sent<'_> {
        match self {
            Client::Http1(wire) => {
                let mut head = format!("GET {path} HTTP/1.1\r\nhost: app.test\r\n");
                for (name, value) in fields {
                    head.push_str(&format!("{name}: {value}\r\n"));
                }
                head.push_str("\r\n");
                wire.write_all(head.as_bytes()).await.expect("send");
                wire.flush().await.expect("send");
                Sent::Http1(wire)
            }
            Client::Http2(send, _) => {
                let mut request = http::Request::get(format!("http://app.test{path}"));
                for (name, value) in fields {
                    request = request.header(*name, *value);
                }
                let request = request.body(()).expect("request");
                Sent::Http2(open(send, request).await.0)
            }
        }
    }

    /// Sends `GET path` and reads the response.
    pub async fn get(&mut self, path: &str) -> Ending {
        self.send(path, &[]).await.ending().await
    }

    /// Asks for a WebSocket on `/ws` and waits for the acceptance. The
    /// connection must have answered a request before, so that an HTTP/2
    /// client has read the server's settings.
    pub async fn upgrade(&mut self) -> Opened {
        match self {
            Client::Http1(wire) => {
                let head = format!(
                    "GET /ws HTTP/1.1\r\nhost: app.test\r\nconnection: upgrade\r\n\
                     upgrade: websocket\r\nsec-websocket-version: 13\r\n\
                     sec-websocket-key: {KEY}\r\n\r\n"
                );
                wire.write_all(head.as_bytes()).await.expect("send");
                let head = patiently("the acceptance", read_head(wire)).await;
                assert_eq!(head.expect("a response").0, 101);
                Opened { stream: None }
            }
            Client::Http2(send, _) => {
                let mut request = http::Request::builder()
                    .method(http::Method::CONNECT)
                    .uri("http://app.test/ws")
                    .header("sec-websocket-version", "13")
                    .body(())
                    .expect("request");
                let websocket = h2::ext::Protocol::from_static("websocket");
                request.extensions_mut().insert(websocket);
                let mut ready = patiently("capacity", send.clone().ready())
                    .await
                    .expect("ready");
                let (response, stream) = ready.send_request(request, false).expect("request");
                let response = patiently("the acceptance", response).await.expect("answer");
                assert_eq!(response.status().as_u16(), 200);
                Opened {
                    stream: Some((stream, response.into_body())),
                }
            }
        }
    }

    /// Waits until the server has closed the connection, without another
    /// byte of a response, and as its protocol says a connection ends: a
    /// client that sees less cannot tell the close from an attack.
    pub async fn closed(self) {
        match self {
            Client::Http1(mut wire) => {
                let mut rest = Vec::new();
                let read = patiently("the close", wire.read_to_end(&mut rest)).await;
                // A TLS stream closed without its goodbye reads as an error.
                read.expect("a clean end");
                assert!(rest.is_empty(), "{:?}", String::from_utf8_lossy(&rest));
            }
            Client::Http2(send, conn) => {
                let closed = patiently("the close", conn).await;
                // An idle connection is dropped once the server has said its
                // goodbye, so the client's own may find the socket gone. A
                // goodbye missed would be another error: an unexpected end.
                if let Err(e) = closed.expect("connection task") {
                    let kind = e.get_io().map(std::io::Error::kind);
                    let late = [ErrorKind::BrokenPipe, ErrorKind::ConnectionReset];
                    assert!(kind.is_some_and(|k| late.contains(&k)), "{e:?}");
                }
                drop(send);
            }
        }
    }
}

/// An upgraded connection, held open: HTTP/2 needs its stream kept.
pub struct Opened {
    #[allow(dead_code, reason = "held, never read: it keeps the stream open")]
    stream: Option<(h2::SendStream<Bytes>, h2::RecvStream)>,
}

/// Opens a stream once the connection can take one.
async fn open(
    send: &h2::client::SendRequest<Bytes>,
    request: http::Request<()>,
) -> (h2::client::ResponseFuture, h2::SendStream<Bytes>) {
    let mut ready = patiently("capacity", send.clone().ready())
        .await
        .expect("ready");
    ready.send_request(request, true).expect("request")
}

type Fields = Vec<(String, String)>;

/// Reads an HTTP/1.1 head: the status and the fields; `None` if the
/// connection closed before a byte of it.
async fn read_head(wire: &mut Box<dyn Duplex>) -> Option<(u16, Fields)> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        match wire.read_u8().await {
            Ok(b) => head.push(b),
            Err(_) if head.is_empty() => return None,
            Err(e) => panic!("{e} after {:?}", String::from_utf8_lossy(&head)),
        }
    }
    let head = String::from_utf8(head).expect("an ASCII head");
    let mut lines = head.trim_end().split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1));
    let status = status.and_then(|s| s.parse().ok()).expect("a status line");
    let fields = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.to_owned()))
        .collect();
    Some((status, fields))
}

async fn http1_ending(wire: &mut Box<dyn Duplex>) -> Ending {
    let Some((status, headers)) = read_head(wire).await else {
        return Ending::Unanswered(None);
    };
    let answer = |body: Vec<u8>| Answer {
        status,
        headers: headers.clone(),
        body: String::from_utf8(body).expect("a text body"),
    };
    let length = headers.iter().find(|(n, _)| n == "content-length");
    if let Some((_, length)) = length {
        let mut body = vec![0u8; length.parse().expect("a length")];
        return match wire.read_exact(&mut body).await {
            Ok(_) => Ending::Answered(answer(body)),
            Err(_) => Ending::CutShort(None),
        };
    }
    // Chunked: whole only with its last chunk. The tests' chunks are read
    // for that alone, so they are not decoded.
    let mut body = Vec::new();
    let _ = wire.read_to_end(&mut body).await;
    if body.ends_with(b"0\r\n\r\n") {
        Ending::Answered(answer(body))
    } else {
        Ending::CutShort(None)
    }
}

async fn http2_ending(response: h2::client::ResponseFuture) -> Ending {
    let response = match response.await {
        Ok(response) => response,
        Err(e) => return Ending::Unanswered(e.reason()),
    };
    let (parts, mut stream) = response.into_parts();
    let mut body = Vec::new();
    while let Some(chunk) = stream.data().await {
        match chunk {
            Ok(chunk) => {
                let _ = stream.flow_control().release_capacity(chunk.len());
                body.extend_from_slice(&chunk);
            }
            Err(e) => return Ending::CutShort(e.reason()),
        }
    }
    let field = |(n, v): (&http::HeaderName, &http::HeaderValue)| {
        let value = String::from_utf8_lossy(v.as_bytes()).into_owned();
        (n.as_str().to_owned(), value)
    };
    Ending::Answered(Answer {
        status: parts.status.as_u16(),
        headers: parts.headers.iter().map(field).collect(),
        body: String::from_utf8(body).expect("a text body"),
    })
}

impl Sent<'_> {
    /// Reads how the request ended.
    pub async fn ending(self) -> Ending {
        patiently("a response", async {
            match self {
                Sent::Http1(wire) => http1_ending(wire).await,
                Sent::Http2(response) => http2_ending(response).await,
            }
        })
        .await
    }
}

/// Streams one HTTP/2 connection carries at most here (the default
/// `streams` limit).
const STREAMS: u32 = 100;

/// Sends `count` requests at once, request `n` for `path(n)`: over HTTP/1.1
/// each on a connection of its own, over HTTP/2 as many to a connection as
/// it takes. Each task ends with how its request did, holding its connection
/// until then.
pub async fn send_many(
    dial: &Dial,
    count: u32,
    path: impl Fn(u32) -> String,
) -> Vec<JoinHandle<Ending>> {
    let mut tasks = Vec::with_capacity(count as usize);
    match dial.proto {
        Proto::Http1 => {
            for n in 0..count {
                let mut client = dial.connect().await;
                drop(client.send(&path(n), &[]).await);
                let Client::Http1(mut wire) = client else {
                    unreachable!("an HTTP/1.1 client");
                };
                tasks.push(tokio::task::spawn_local(async move {
                    Sent::Http1(&mut wire).ending().await
                }));
            }
        }
        Proto::Http2 => {
            let mut client = dial.connect().await;
            for n in 0..count {
                if n > 0 && n % STREAMS == 0 {
                    client = dial.connect().await;
                }
                tasks.push(send_apart(&client, &path(n)).await);
            }
        }
    }
    tasks
}

/// Sends `GET path` on a stream of an HTTP/2 connection. The task ends with
/// how the request did, holding the connection until then.
pub async fn send_apart(client: &Client, path: &str) -> JoinHandle<Ending> {
    let Client::Http2(send, _) = client else {
        unreachable!("an HTTP/2 client");
    };
    let request = http::Request::get(format!("http://app.test{path}"));
    let (response, _) = open(send, request.body(()).expect("request")).await;
    let send = send.clone();
    tokio::task::spawn_local(async move {
        let ending = Sent::Http2(response).ending().await;
        drop(send);
        ending
    })
}
