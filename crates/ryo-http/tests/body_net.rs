//! Helpers of the socket tests of bodies and compression: a server on
//! loopback for either driver, and a client that reads a response piece by
//! piece. No tests of its own.

#![allow(dead_code)]

use std::cell::Cell;
use std::future::Future;
use std::net::SocketAddr;
use std::rc::Rc;
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use ryo_http::api::{ConnectionInfo, Handler, HeaderList, Response, Scheme, Status};
use ryo_http::limits::ConnectionConfig;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::task::{LocalSet, spawn_local};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    H1,
    H2,
}

pub const BOTH: [Proto; 2] = [Proto::H1, Proto::H2];

/// The size asked for each kernel buffer of the test's connections. Small, so
/// that the server holds what its client leaves unread.
pub const KERNEL_BUFFER: u32 = 16 * 1024;

/// Runs `f` as a worker does: one thread, one local set. Fails after
/// `patience`.
pub fn run_for<F: Future>(patience: Duration, f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    LocalSet::new().block_on(&rt, async move {
        tokio::time::timeout(patience, f)
            .await
            .expect("the test took too long")
    })
}

pub fn run<F: Future>(f: F) -> F::Output {
    run_for(Duration::from_secs(60), f)
}

/// Serves `handler` on a loopback socket until the runtime ends.
pub fn serve<H: Handler + 'static>(proto: Proto, handler: Rc<H>) -> SocketAddr {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_send_buffer_size(KERNEL_BUFFER).unwrap();
    socket.bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
    let listener = socket.listen(16).unwrap();
    let addr = listener.local_addr().unwrap();
    spawn_local(async move {
        let config = Rc::new(ConnectionConfig::default());
        let mut id = 0;
        loop {
            let (socket, peer) = listener.accept().await.unwrap();
            socket.set_nodelay(true).unwrap();
            id += 1;
            let (handler, config) = (handler.clone(), config.clone());
            spawn_local(async move {
                let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                let never = std::future::pending();
                match proto {
                    Proto::H1 => {
                        ryo_http::h1::serve(socket, &info, &config, &*handler, never).await
                    }
                    Proto::H2 => {
                        ryo_http::h2::serve(socket, &info, &config, &*handler, never).await
                    }
                };
            });
        }
    });
    addr
}

pub fn text(status: Status, body: impl Into<Bytes>) -> Response {
    Response::full(status, HeaderList::new(), body.into()).unwrap()
}

/// A response head as a client read it.
#[derive(Debug)]
pub struct Head {
    pub status: u16,
    pub fields: Vec<(String, String)>,
}

impl Head {
    pub fn get(&self, name: &str) -> Option<&str> {
        let mut all = self.fields.iter().filter(|(n, _)| n == name);
        let value = all.next().map(|(_, v)| v.as_str());
        assert!(all.next().is_none(), "{name} is there more than once");
        value
    }
}

/// What is sent of a request's body.
#[derive(Clone, Copy, Debug)]
pub enum Upload<'a> {
    /// The request has no body.
    None,
    /// The whole body, with its length declared.
    Whole(&'a [u8]),
    /// `content-length: length`, and these bytes only; then nothing.
    Declared { length: u64, sent: &'a [u8] },
    /// No length, these pieces, and then nothing: the end never comes.
    Endless(&'a [&'a [u8]]),
}

/// The response ended before its body did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutShort;

/// A client's end of a connection: a socket, or TLS over one.
pub trait Io: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug {}

impl<T: AsyncRead + AsyncWrite + Unpin + std::fmt::Debug> Io for T {}

/// One request on a connection of its own, and its response read piece by
/// piece.
#[derive(Debug)]
pub enum Client {
    H1 {
        stream: Box<dyn Io>,
        buf: BytesMut,
        body: H1Body,
    },
    H2 {
        _requests: h2::client::SendRequest<Bytes>,
        /// Held open while the request's end is still owed.
        _upload: Option<h2::SendStream<Bytes>>,
        response: Option<h2::client::ResponseFuture>,
        body: Option<h2::RecvStream>,
    },
}

/// What is left of an HTTP/1.1 response body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H1Body {
    Unknown,
    Length(usize),
    Chunked,
    Done,
}

pub async fn connect(addr: SocketAddr) -> TcpStream {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(KERNEL_BUFFER).unwrap();
    let stream = socket.connect(addr).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream
}

impl Client {
    pub async fn get(proto: Proto, addr: SocketAddr, path: &str, accept: Option<&str>) -> Client {
        Client::send(proto, addr, "GET", path, accept, Upload::None).await
    }

    pub async fn send(
        proto: Proto,
        addr: SocketAddr,
        method: &str,
        path: &str,
        accept: Option<&str>,
        upload: Upload<'_>,
    ) -> Client {
        let stream = Box::new(connect(addr).await);
        Client::send_on(stream, proto, method, path, accept, upload).await
    }

    /// Sends the request on a connection already made.
    pub async fn send_on(
        stream: Box<dyn Io>,
        proto: Proto,
        method: &str,
        path: &str,
        accept: Option<&str>,
        upload: Upload<'_>,
    ) -> Client {
        let length = match &upload {
            Upload::None | Upload::Endless(_) => None,
            Upload::Whole(b) => Some(b.len() as u64),
            Upload::Declared { length, .. } => Some(*length),
        };
        match proto {
            Proto::H1 => h1_send(stream, method, path, accept, length, upload).await,
            Proto::H2 => h2_send(stream, method, path, accept, length, upload).await,
        }
    }

    pub async fn head(&mut self) -> Head {
        match self {
            Client::H1 { stream, buf, body } => {
                let end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    assert!(stream.read_buf(buf).await.unwrap() > 0, "closed early");
                };
                let head = String::from_utf8(buf.split_to(end).to_vec()).unwrap();
                let mut lines = head.split("\r\n").filter(|l| !l.is_empty());
                let status = lines.next().unwrap().split(' ').nth(1).unwrap();
                let fields: Vec<_> = lines
                    .map(|l| l.split_once(": ").unwrap())
                    .map(|(n, v)| (n.to_owned(), v.to_owned()))
                    .collect();
                let head = Head {
                    status: status.parse().unwrap(),
                    fields,
                };
                *body = if head.get("transfer-encoding") == Some("chunked") {
                    H1Body::Chunked
                } else {
                    let length = head.get("content-length").unwrap_or("0");
                    H1Body::Length(length.parse().unwrap())
                };
                head
            }
            Client::H2 { response, body, .. } => {
                let response = response.take().expect("one head").await.unwrap();
                let (parts, stream) = response.into_parts();
                *body = Some(stream);
                Head {
                    status: parts.status.as_u16(),
                    fields: parts
                        .headers
                        .iter()
                        .map(|(n, v)| (n.to_string(), v.to_str().unwrap().to_owned()))
                        .collect(),
                }
            }
        }
    }

    /// The next bytes of the body as they arrive; `None` at its proper end.
    /// An error is a body that ended abruptly.
    pub async fn chunk(&mut self) -> Option<Result<Bytes, CutShort>> {
        match self {
            Client::H1 { stream, buf, body } => match body {
                H1Body::Unknown => panic!("read the head first"),
                H1Body::Done | H1Body::Length(0) => None,
                H1Body::Length(left) => {
                    if buf.is_empty() && stream.read_buf(buf).await.unwrap_or(0) == 0 {
                        return Some(Err(CutShort));
                    }
                    let n = buf.len().min(*left);
                    *left -= n;
                    Some(Ok(buf.split_to(n).freeze()))
                }
                H1Body::Chunked => {
                    let line = loop {
                        if let Some(i) = buf.windows(2).position(|w| w == b"\r\n") {
                            break buf.split_to(i + 2);
                        }
                        if stream.read_buf(buf).await.unwrap_or(0) == 0 {
                            return Some(Err(CutShort));
                        }
                    };
                    let line = std::str::from_utf8(&line[..line.len() - 2]).unwrap();
                    let size = usize::from_str_radix(line, 16).unwrap();
                    while buf.len() < size + 2 {
                        if stream.read_buf(buf).await.unwrap_or(0) == 0 {
                            return Some(Err(CutShort));
                        }
                    }
                    let data = buf.split_to(size).freeze();
                    buf.advance(2);
                    if size == 0 {
                        *body = H1Body::Done;
                        return None;
                    }
                    Some(Ok(data))
                }
            },
            Client::H2 { body, .. } => {
                let body = body.as_mut().expect("read the head first");
                match body.data().await? {
                    Ok(data) => {
                        body.flow_control().release_capacity(data.len()).unwrap();
                        Some(Ok(data))
                    }
                    Err(_) => Some(Err(CutShort)),
                }
            }
        }
    }

    /// The rest of the body.
    pub async fn rest(&mut self) -> Result<Vec<u8>, CutShort> {
        let mut all = Vec::new();
        while let Some(chunk) = self.chunk().await {
            all.extend_from_slice(&chunk?);
        }
        Ok(all)
    }
}

async fn h1_send(
    mut stream: Box<dyn Io>,
    method: &str,
    path: &str,
    accept: Option<&str>,
    length: Option<u64>,
    upload: Upload<'_>,
) -> Client {
    let mut head = format!("{method} {path} HTTP/1.1\r\nhost: example.com\r\n");
    if let Some(accept) = accept {
        head += &format!("accept-encoding: {accept}\r\n");
    }
    if let Some(length) = length {
        head += &format!("content-length: {length}\r\n");
    }
    if matches!(upload, Upload::Endless(_)) {
        head += "transfer-encoding: chunked\r\n";
    }
    head += "\r\n";
    stream.write_all(head.as_bytes()).await.unwrap();
    match upload {
        Upload::None => {}
        Upload::Whole(bytes) | Upload::Declared { sent: bytes, .. } => {
            stream.write_all(bytes).await.unwrap();
        }
        Upload::Endless(pieces) => {
            for piece in pieces {
                let size = format!("{:x}\r\n", piece.len());
                stream.write_all(size.as_bytes()).await.unwrap();
                stream.write_all(piece).await.unwrap();
                stream.write_all(b"\r\n").await.unwrap();
            }
        }
    }
    Client::H1 {
        stream,
        buf: BytesMut::new(),
        body: H1Body::Unknown,
    }
}

async fn h2_send(
    stream: Box<dyn Io>,
    method: &str,
    path: &str,
    accept: Option<&str>,
    length: Option<u64>,
    upload: Upload<'_>,
) -> Client {
    let (requests, connection) = h2::client::handshake(stream).await.unwrap();
    spawn_local(connection);
    let mut request = http::Request::builder()
        .method(method)
        .uri(format!("http://example.com{path}"));
    if let Some(accept) = accept {
        request = request.header("accept-encoding", accept);
    }
    if let Some(length) = length {
        request = request.header("content-length", length);
    }
    let request = request.body(()).unwrap();
    let mut requests = requests.ready().await.unwrap();
    let ends = matches!(upload, Upload::None);
    let (response, mut stream) = requests.send_request(request, ends).unwrap();
    let stream = match upload {
        Upload::None => None,
        Upload::Whole(bytes) => {
            stream
                .send_data(Bytes::copy_from_slice(bytes), true)
                .unwrap();
            None
        }
        Upload::Declared { sent, .. } => {
            if !sent.is_empty() {
                stream
                    .send_data(Bytes::copy_from_slice(sent), false)
                    .unwrap();
            }
            Some(stream)
        }
        Upload::Endless(pieces) => {
            for piece in pieces {
                stream
                    .send_data(Bytes::copy_from_slice(piece), false)
                    .unwrap();
            }
            Some(stream)
        }
    };
    Client::H2 {
        _requests: requests,
        _upload: stream,
        response: Some(response),
        body: None,
    }
}

/// Waits until `value` has stopped changing; what it settled at.
pub async fn settled(value: &Cell<u64>) -> u64 {
    let (mut last, mut same) = (value.get(), 0);
    while same < 10 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if value.get() == last {
            same += 1;
        } else {
            (last, same) = (value.get(), 0);
        }
    }
    last
}
