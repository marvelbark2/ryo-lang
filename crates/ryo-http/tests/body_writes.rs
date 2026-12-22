//! The writes of the HTTP/1.1 driver for a response whose body is all there:
//! the head and as much of the body as one write takes, together. The other end
//! of most connections here is a script that says how much each write takes
//! and where the connection breaks or stalls; what the driver offered and
//! what it reported (step 13 of §12.5) are compared with that.

mod serving;

use std::cell::{Cell, RefCell};
use std::io::{self, IoSlice};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::{
    BodyStream, ChunkStream, ConnectionInfo, ConnectionLimits, Handler, HeaderList, HeaderName,
    HeaderValue, Refusal, Request, Response, ResponseBody, Scheme, SendFailure, SendOutcome,
    Sending, Status, StreamError, TrustedProxies, Vectored,
};
use ryo_http::limits::{ConnectionConfig, ConnectionEnd};
use ryo_http::shutdown::{ProcessShutdown, ShutdownConfig};
use ryo_http::tls::{TlsAcceptor, TlsConfig};
use serving::{TestPki, client_config, local, tls_over};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

// The other end

/// What happens once the connection has taken a number of bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// Every later write or flush fails.
    Breaks,
    /// Every later write succeeds without taking a byte.
    TakesNothing,
    /// Every later write or flush waits for ever.
    Stalls,
}

/// How the scripted end behaves.
#[derive(Clone, Copy, Debug)]
struct Script {
    /// The most bytes one write takes.
    takes: usize,
    /// Whether it takes several slices at once.
    vectored: bool,
    /// Bytes it takes in all, and what happens then.
    until: Option<(usize, Then)>,
    /// A pause before each write.
    pause: Option<Duration>,
    /// The client shuts its sending side once the first write has arrived.
    half_closes: bool,
}

const ALL: Script = Script {
    takes: usize::MAX,
    vectored: true,
    until: None,
    pause: None,
    half_closes: false,
};

/// One write call that took something.
#[derive(Clone, Copy, Debug)]
struct Call {
    slices: usize,
    offered: usize,
    took: usize,
}

/// The writes a connection was asked for.
#[derive(Default)]
struct Log {
    calls: RefCell<Vec<Call>>,
    /// Where each slice of the first call began, and how long it was.
    first: RefCell<Vec<(usize, usize)>>,
    bytes: RefCell<Vec<u8>>,
}

impl Log {
    fn record(&self, slices: &[IoSlice<'_>], took: usize) {
        if self.count() == 0 {
            let place = |s: &IoSlice<'_>| (s.as_ptr().addr(), s.len());
            self.first.replace(slices.iter().map(place).collect());
        }
        let mut bytes = self.bytes.borrow_mut();
        let mut left = took;
        for slice in slices {
            let part = &slice[..slice.len().min(left)];
            bytes.extend_from_slice(part);
            left -= part.len();
            if left == 0 {
                break;
            }
        }
        self.calls.borrow_mut().push(Call {
            slices: slices.len(),
            offered: slices.iter().map(|s| s.len()).sum(),
            took,
        });
    }

    fn count(&self) -> usize {
        self.calls.borrow().len()
    }

    fn clear(&self) {
        self.calls.borrow_mut().clear();
        self.bytes.borrow_mut().clear();
    }
}

/// A connection of the scripted end.
struct Scripted {
    request: Vec<u8>,
    script: Script,
    pausing: Option<Pin<Box<tokio::time::Sleep>>>,
    taken: usize,
    log: Rc<Log>,
}

impl Scripted {
    fn new(request: &str, script: Script) -> (Scripted, Rc<Log>) {
        let log = Rc::new(Log::default());
        let scripted = Scripted {
            request: request.as_bytes().to_vec(),
            script,
            pausing: None,
            taken: 0,
            log: log.clone(),
        };
        (scripted, log)
    }

    /// What happens now, if the connection has taken all that it will.
    fn ended(&self) -> Option<Then> {
        let (until, then) = self.script.until?;
        (self.taken == until).then_some(then)
    }

    fn accept(&mut self, cx: &mut Context<'_>, slices: &[IoSlice<'_>]) -> Poll<io::Result<usize>> {
        match self.ended() {
            Some(Then::Breaks) => {
                return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
            }
            Some(Then::TakesNothing) => return Poll::Ready(Ok(0)),
            Some(Then::Stalls) => return Poll::Pending,
            None => {}
        }
        let left = self.script.until.map(|(until, _)| until - self.taken);
        let room = self.script.takes.min(left.unwrap_or(usize::MAX));
        if let Some(pause) = self.script.pause {
            let sleep = || Box::pin(tokio::time::sleep(pause));
            ready!(self.pausing.get_or_insert_with(sleep).as_mut().poll(cx));
            self.pausing = None;
        }
        let offered: usize = slices.iter().map(|s| s.len()).sum();
        let took = offered.min(room);
        self.taken += took;
        self.log.record(slices, took);
        Poll::Ready(Ok(took))
    }
}

impl AsyncRead for Scripted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.request.is_empty() {
            let gone = self.script.half_closes && self.taken > 0;
            return if gone {
                Poll::Ready(Ok(()))
            } else {
                Poll::Pending
            };
        }
        let n = self.request.len().min(buf.remaining());
        buf.put_slice(&self.request[..n]);
        self.request.drain(..n);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Scripted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.accept(cx, &[IoSlice::new(buf)])
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        assert!(self.script.vectored, "one buffer at a time");
        self.accept(cx, slices)
    }

    fn is_write_vectored(&self) -> bool {
        self.script.vectored
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.ended() {
            Some(Then::Breaks) => Poll::Ready(Err(io::ErrorKind::ConnectionReset.into())),
            Some(Then::Stalls) => Poll::Pending,
            // It holds nothing back that could be lost.
            Some(Then::TakesNothing) | None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

// The server

/// Answers each path with what `make` makes of it, and asks for the report.
struct Give<F> {
    make: F,
    sending: RefCell<Vec<Sending>>,
    /// Answers only once its exchange has been cancelled.
    late: bool,
}

impl<F: Fn(&str) -> Response> Give<F> {
    fn new(make: F) -> Give<F> {
        Give {
            make,
            sending: RefCell::default(),
            late: false,
        }
    }

    /// The report for the only response so far.
    async fn report(&self) -> SendOutcome {
        let sending = self.sending.borrow_mut().pop().expect("a response");
        assert!(self.sending.borrow().is_empty());
        sending.await
    }
}

impl<F: Fn(&str) -> Response> Handler for Give<F> {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        if self.late {
            request.events.closed().await;
        }
        let mut response = (self.make)(request.head.path());
        self.sending.borrow_mut().extend(response.watch_send());
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        panic!("a request of these tests was refused")
    }
}

fn info() -> ConnectionInfo {
    let addr = ([127, 0, 0, 1], 80).into();
    ConnectionInfo::new(1, addr, addr, Scheme::Http)
}

/// How long a test waits for what is due at once before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

const GET: &str = "GET / HTTP/1.1\r\nhost: example.com\r\n\r\n";

/// Serves `request` over a connection that is never in the way: one poll
/// takes it to its wait for the next request.
fn at_once(request: &str, script: Script, handler: &impl Handler) -> Rc<Log> {
    let (io, log) = Scripted::new(request, script);
    local(async {
        let (info, config) = (info(), ConnectionConfig::default());
        let never = std::future::pending();
        let serving = pin!(ryo_http::h1::serve(io, &info, &config, handler, never));
        let polled = serving.poll(&mut Context::from_waker(Waker::noop()));
        assert!(polled.is_pending(), "the connection persists");
    });
    log
}

/// Serves [`GET`] until the connection ends: how it ended, and the report.
fn to_the_end<F: Fn(&str) -> Response>(
    script: Script,
    limits: ConnectionLimits,
    make: F,
) -> (ConnectionEnd, SendOutcome, Rc<Log>) {
    let (io, log) = Scripted::new(GET, script);
    let handler = Give::new(make);
    let (end, report) = local(async {
        let config = ConnectionConfig::new(limits, TrustedProxies::none()).unwrap();
        let (info, never) = (info(), std::future::pending());
        let serving = ryo_http::h1::serve(io, &info, &config, &handler, never);
        let end = tokio::time::timeout(PATIENCE, serving).await;
        let end = end.expect("the connection was to end");
        (end, handler.report().await)
    });
    (end, report, log)
}

// Responses

/// Bytes that show where they belong.
fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|at| (at / 3 % 251) as u8).collect()
}

/// A 200 with a `date` of its own, so that the head is the same each time.
fn page(body: ResponseBody) -> Response {
    let mut headers = HeaderList::new();
    for (name, value) in [
        ("content-type", "application/json"),
        ("date", "Sun, 06 Nov 1994 08:49:37 GMT"),
    ] {
        headers
            .append(
                HeaderName::from_static(name),
                HeaderValue::from_static(value),
            )
            .unwrap();
    }
    Response::new(Status::OK, headers, body).unwrap()
}

fn full(bytes: Vec<u8>) -> ResponseBody {
    ResponseBody::Full(Bytes::from(bytes))
}

/// `bytes` in slices of `size`.
fn slices(bytes: Vec<u8>, size: usize) -> Vectored {
    let mut rest = Bytes::from(bytes);
    std::iter::from_fn(|| (!rest.is_empty()).then(|| rest.split_to(size.min(rest.len())))).collect()
}

fn vectored(bytes: Vec<u8>, size: usize) -> ResponseBody {
    ResponseBody::Vectored(slices(bytes, size))
}

/// The head of [`page`] over a body of `len` bytes.
fn head(len: usize) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
         date: Sun, 06 Nov 1994 08:49:37 GMT\r\ncontent-length: {len}\r\n\r\n"
    )
    .into_bytes()
}

/// The head of [`page`] over a stream.
fn head_of_a_stream() -> String {
    let head = String::from_utf8(head(0)).unwrap();
    head.replace("content-length: 0", "transfer-encoding: chunked")
}

/// The whole of [`page`] over `body` on the wire.
fn wire(body: &[u8]) -> Vec<u8> {
    [&head(body.len())[..], body].concat()
}

/// Chunks that are all ready.
struct Ready(std::vec::IntoIter<Bytes>);

impl ChunkStream for Ready {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        Poll::Ready(self.0.next().map(Ok))
    }
}

fn stream(chunks: Vectored) -> ResponseBody {
    ResponseBody::Stream(BodyStream::new(Ready(chunks.into_slices().into_iter())))
}

// One write

#[test]
fn a_head_and_its_body_leave_in_one_write() {
    for len in [0, 1, 4096, 4097, 16 * 1024, 1 << 20] {
        let handler = Give::new(|_: &str| page(full(pattern(len))));
        let log = at_once(GET, ALL, &handler);
        assert!(*log.bytes.borrow() == wire(&pattern(len)), "{len} bytes");
        assert_eq!(log.count(), 1, "{len} bytes");
        // One of at most 4 KiB is copied behind its head.
        let slices = if len <= 4096 { 1 } else { 2 };
        assert_eq!(log.calls.borrow()[0].slices, slices, "{len} bytes");
        let report = SendOutcome::Complete {
            body_bytes: len as u64,
        };
        assert_eq!(local(handler.report()), report);
    }
}

#[test]
fn the_slices_of_a_body_leave_with_its_head() {
    // Small ones that make up a short body, and a page's worth.
    for (len, size) in [(2000, 40), (15_000, 300), (15_000, 15_000), (4097, 4096)] {
        let handler = Give::new(|_: &str| page(vectored(pattern(len), size)));
        let log = at_once(GET, ALL, &handler);
        assert!(
            *log.bytes.borrow() == wire(&pattern(len)),
            "{len} by {size}"
        );
        assert_eq!(log.count(), 1, "{len} by {size}");
        let behind = if len <= 4096 { 0 } else { len.div_ceil(size) };
        assert_eq!(log.calls.borrow()[0].slices, 1 + behind, "{len} by {size}");
        let report = SendOutcome::Complete {
            body_bytes: len as u64,
        };
        assert_eq!(local(handler.report()), report);
    }
}

#[test]
fn a_long_body_is_written_from_its_own_buffers() {
    let whole = Bytes::from(pattern(20_000));
    let parts = slices(pattern(20_000), 500);
    let at = |b: &Bytes| (b.as_ptr().addr(), b.len());
    let of_whole = vec![at(&whole)];
    let of_parts: Vec<_> = parts.slices().iter().map(at).collect();
    for (body, expected) in [
        (
            &(|| ResponseBody::Full(whole.clone())) as &dyn Fn() -> _,
            of_whole,
        ),
        (&|| ResponseBody::Vectored(parts.clone()), of_parts),
    ] {
        let log = at_once(GET, ALL, &Give::new(|_: &str| page(body())));
        assert_eq!(log.count(), 1);
        assert_eq!(log.first.borrow()[1..], expected);
    }
}

#[test]
fn a_write_offers_as_many_slices_as_the_system_takes() {
    const MOST: usize = 1024;
    let body = pattern(30_000);
    let log = at_once(
        GET,
        ALL,
        &Give::new(|_: &str| page(vectored(body.clone(), 10))),
    );
    assert!(*log.bytes.borrow() == wire(&body));
    // The head, then 3000 slices.
    let offered: Vec<_> = log.calls.borrow().iter().map(|c| c.slices).collect();
    assert_eq!(offered, [MOST, MOST, 3001 - 2 * MOST]);
}

/// 3 GB in slices of one buffer. As many as fit in one write are more than
/// 2 GiB, and macOS refuses a vectored write of that much.
fn three_gb() -> Vectored {
    let slice = Bytes::from(vec![b'x'; THREE_GB / 1000]);
    (0..1000).map(|_| slice.clone()).collect()
}

const THREE_GB: usize = 1000 * (3 << 20);

#[test]
fn a_write_never_offers_more_bytes_than_a_system_accepts() {
    let script = Script {
        takes: 1000,
        until: Some((1000, Then::Breaks)),
        ..ALL
    };
    let whole = Bytes::from(vec![0; (1 << 30) + 1]);
    for body in [
        &(|| ResponseBody::Vectored(three_gb())) as &dyn Fn() -> ResponseBody,
        &|| ResponseBody::Full(whole.clone()),
    ] {
        let (_, _, log) = to_the_end(script, ConnectionLimits::default(), |_| page(body()));
        let offered = log.calls.borrow()[0].offered;
        assert_eq!(offered, 1 << 30);
    }
}

#[test]
fn a_body_of_more_than_2_gib_reaches_a_socket() {
    local(async {
        let (server, mut client) = loopback().await;
        let handler = Give::new(|_: &str| page(ResponseBody::Vectored(three_gb())));
        let (info, config) = (info(), ConnectionConfig::default());
        let never = std::future::pending();
        let serving = ryo_http::h1::serve(server, &info, &config, &handler, never);
        let reading = async {
            client.write_all(GET.as_bytes()).await.unwrap();
            let mut some = vec![0; 4 << 20];
            client.read_exact(&mut some).await.unwrap();
            let head = head(THREE_GB);
            assert!(some.starts_with(&head));
            assert!(some[head.len()..].iter().all(|b| *b == b'x'));
            drop(client);
        };
        let (end, ()) = tokio::join!(serving, reading);
        assert_eq!(end, ConnectionEnd::PeerGone);
    });
}

// On a socket and over TLS

/// Both ends of a new connection on loopback.
async fn loopback() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted, connected) = tokio::join!(listener.accept(), TcpStream::connect(addr));
    (accepted.unwrap().0, connected.unwrap())
}

/// A stream whose writes are recorded.
struct Watched<IO> {
    io: IO,
    log: Rc<Log>,
}

impl<IO: AsyncRead + Unpin> AsyncRead for Watched<IO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for Watched<IO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let took = ready!(Pin::new(&mut self.io).poll_write(cx, buf))?;
        self.log.record(&[IoSlice::new(buf)], took);
        Poll::Ready(Ok(took))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let took = ready!(Pin::new(&mut self.io).poll_write_vectored(cx, slices))?;
        self.log.record(slices, took);
        Poll::Ready(Ok(took))
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Sends [`GET`] on `client` to a server on `server` that answers with
/// [`page`] over `response`, and reads that: `body` behind its head.
async fn exchange<S, C>(server: S, mut client: C, response: impl Fn() -> ResponseBody, body: &[u8])
where
    S: AsyncRead + AsyncWrite + Unpin + 'static,
    C: AsyncRead + AsyncWrite + Unpin,
{
    let handler = Give::new(|_: &str| page(response()));
    let (info, config) = (info(), ConnectionConfig::default());
    let never = std::future::pending();
    let serving = ryo_http::h1::serve(server, &info, &config, &handler, never);
    let reading = async {
        client.write_all(GET.as_bytes()).await.unwrap();
        client.flush().await.unwrap();
        let expected = wire(body);
        let mut read = vec![0; expected.len()];
        client.read_exact(&mut read).await.unwrap();
        assert!(read == expected);
        drop(client);
    };
    tokio::join!(serving, reading);
    let body_bytes = body.len() as u64;
    assert_eq!(handler.report().await, SendOutcome::Complete { body_bytes });
}

#[test]
fn a_socket_takes_a_response_in_one_system_call() {
    let body = pattern(16 * 1024);
    for make in [
        &(|| full(body.clone())) as &dyn Fn() -> ResponseBody,
        &|| vectored(body.clone(), 300),
    ] {
        local(async {
            let (io, client) = loopback().await;
            let log = Rc::new(Log::default());
            let server = Watched {
                io,
                log: log.clone(),
            };
            exchange(server, client, make, &body).await;
            // One write of a tokio socket that takes something is one call
            // of the system's.
            assert_eq!(log.count(), 1);
            assert_eq!(log.calls.borrow()[0].took, wire(&body).len());
        });
    }
}

/// The TLS records in `bytes`.
fn records(mut bytes: &[u8]) -> usize {
    let mut n = 0;
    while let [_, _, _, a, b, rest @ ..] = bytes {
        bytes = &rest[usize::from(u16::from_be_bytes([*a, *b]))..];
        n += 1;
    }
    assert!(bytes.is_empty());
    n
}

#[test]
fn over_tls_a_response_fills_its_records_and_its_writes() {
    let mut pki = TestPki::new();
    let acceptor = TlsAcceptor::new(&TlsConfig::new(pki.issue("a", &["localhost"]))).unwrap();
    let client = client_config(pki.ca_der(), &[b"http/1.1"]);
    for (len, size) in [
        (900, 900),
        (900, 30),
        (16 * 1024, 16 * 1024),
        (15_000, 300),
        (1 << 20, 1 << 20),
        (1 << 20, 4096),
        (1 << 20, 100),
    ] {
        local(async {
            let body = pattern(len);
            let (io, other) = tokio::io::duplex(8 << 20);
            let log = Rc::new(Log::default());
            let server = Watched {
                io,
                log: log.clone(),
            };
            let (server, client) = tokio::join!(
                acceptor.accept(server),
                tls_over(client.clone(), other, "localhost")
            );
            // What the handshake wrote.
            log.clear();
            let make = || match size {
                _ if size == len => full(pattern(len)),
                _ => vectored(pattern(len), size),
            };
            exchange(server.unwrap().stream, client.unwrap(), make, &body).await;
            // rustls takes 64 KiB at a time, and a record holds 16 KiB: no
            // more writes or records than for the same bytes in one buffer.
            let wire = wire(&body).len();
            let least = (wire.div_ceil(64 * 1024), wire.div_ceil(16 * 1024));
            let written = (log.count(), records(&log.bytes.borrow()));
            assert_eq!(written, least, "{len} bytes by {size}");
        });
    }
}

// Partial writes

/// A stream that takes at most `takes` bytes in a write, and makes each write
/// wait once before it takes any.
struct Narrow<IO> {
    io: IO,
    takes: usize,
    waited: bool,
}

impl<IO: AsyncRead + Unpin> AsyncRead for Narrow<IO> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl<IO: AsyncWrite + Unpin> AsyncWrite for Narrow<IO> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.waited = !self.waited;
        if self.waited {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let some = &buf[..buf.len().min(self.takes)];
        Pin::new(&mut self.io).poll_write(cx, some)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

/// Reads as many bytes as `expected` has, which they must be, and fails if
/// none arrives for [`PATIENCE`].
async fn read_whole(client: &mut (impl AsyncRead + Unpin), expected: &[u8], what: &str) {
    let mut read = vec![0; expected.len()];
    let mut at = 0;
    while at < read.len() {
        let some = tokio::time::timeout(PATIENCE, client.read(&mut read[at..])).await;
        let some = some.unwrap_or_else(|_| panic!("{what}: nothing comes after {at} bytes"));
        let some = some.unwrap();
        assert!(some > 0, "{what}: closed after {at} bytes");
        at += some;
    }
    assert!(read == expected, "{what}");
}

#[test]
fn over_tls_a_response_arrives_whole_while_the_connection_stays_open() {
    // rustls keeps the records that the socket did not take. The client asks
    // for the next response only when it has this one, so neither a later
    // write nor the close brings them out: the driver has to.
    //
    // The length of a body, and the size of its slices; 0 for one buffer.
    let bodies = [
        (0, 0),
        (900, 0),
        (900, 30),
        (5000, 0),
        (16 * 1024, 0),
        (15_000, 300),
        (200_000, 0),
        (200_000, 999),
        (10, 1),
    ];
    let mut pki = TestPki::new();
    let acceptor = TlsAcceptor::new(&TlsConfig::new(pki.issue("a", &["localhost"]))).unwrap();
    let config = client_config(pki.ca_der(), &[b"http/1.1"]);
    // Less than a record, and more than the pipe holds.
    for takes in [40, 1000, 70_000] {
        local(async {
            let (io, other) = tokio::io::duplex(64 * 1024);
            let server = Narrow {
                io,
                takes,
                waited: false,
            };
            let (server, client) = tokio::join!(
                acceptor.accept(server),
                tls_over(config.clone(), other, "localhost")
            );
            let (server, mut client) = (server.unwrap().stream, client.unwrap());
            let handler = Give::new(|path: &str| {
                let (len, size) = bodies[path[1..].parse::<usize>().unwrap()];
                page(match size {
                    0 => full(pattern(len)),
                    _ => vectored(pattern(len), size),
                })
            });
            let (info, config) = (info(), ConnectionConfig::default());
            let never = std::future::pending();
            let serving = ryo_http::h1::serve(server, &info, &config, &handler, never);
            let reading = async {
                for (at, (len, size)) in bodies.into_iter().enumerate() {
                    let request = GET.replace("GET /", &format!("GET /{at}"));
                    client.write_all(request.as_bytes()).await.unwrap();
                    client.flush().await.unwrap();
                    let what = format!("{len} bytes by {size}, {takes} a write");
                    read_whole(&mut client, &wire(&pattern(len)), &what).await;
                }
                drop(client);
            };
            tokio::join!(serving, reading);
            let reports = handler.sending.take();
            assert_eq!(reports.len(), bodies.len());
            for (report, (len, _)) in reports.into_iter().zip(bodies) {
                let body_bytes = len as u64;
                assert_eq!(report.await, SendOutcome::Complete { body_bytes });
            }
        });
    }
}

#[test]
fn a_response_is_the_same_however_little_a_write_takes() {
    let bodies = |bytes: &[u8]| {
        [
            full(bytes.to_vec()),
            vectored(bytes.to_vec(), 1),
            vectored(bytes.to_vec(), 7),
            vectored(bytes.to_vec(), 700),
        ]
    };
    for len in [10, 4096, 5000] {
        let body = pattern(len);
        for kind in 0..bodies(&body).len() {
            for takes in [1, 2, 3, 7, 130, 1000, 5000] {
                for vectored in [true, false] {
                    let script = Script {
                        takes,
                        vectored,
                        ..ALL
                    };
                    let what = format!("{len} bytes, body {kind}, {script:?}");
                    let make = |_: &str| page(bodies(&body).into_iter().nth(kind).unwrap());
                    let handler = Give::new(make);
                    let log = at_once(GET, script, &handler);
                    assert!(*log.bytes.borrow() == wire(&body), "{what}");
                    let report = SendOutcome::Complete {
                        body_bytes: len as u64,
                    };
                    assert_eq!(local(handler.report()), report, "{what}");
                    // Every write but the last is offered all it takes,
                    // unless the slices are too small.
                    if vectored && kind != 1 {
                        assert_eq!(log.count(), wire(&body).len().div_ceil(takes), "{what}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_stream_is_the_same_however_little_a_write_takes() {
    let body = pattern(2000);
    let head = head_of_a_stream();
    let (a, b) = body.split_at(1000);
    let parts = [
        head.as_bytes(),
        b"3e8\r\n",
        a,
        b"\r\n3e8\r\n",
        b,
        b"\r\n0\r\n\r\n",
    ];
    let expected = parts.concat();
    // The first write of the last two ends with the data of the first chunk,
    // and between the CR and the LF behind it.
    let data_ends = head.len() + 5 + 1000;
    for takes in [1, 2, 3, 7, 130, 1000, data_ends, data_ends + 1] {
        for vectored in [true, false] {
            let script = Script {
                takes,
                vectored,
                ..ALL
            };
            let handler = Give::new(|_: &str| page(stream(slices(body.clone(), 1000))));
            let log = at_once(GET, script, &handler);
            assert!(*log.bytes.borrow() == expected, "{script:?}");
            let report = SendOutcome::Complete { body_bytes: 2000 };
            assert_eq!(local(handler.report()), report, "{script:?}");
        }
    }
}

#[test]
fn requests_sent_together_are_answered_in_order_on_one_connection() {
    let body = pattern(9000);
    let empty = |code: u16| {
        let mut response = page(ResponseBody::Empty);
        let headers = std::mem::take(response.headers_mut());
        Response::new(Status::new(code).unwrap(), headers, ResponseBody::Empty).unwrap()
    };
    let make = |path: &str| match path {
        "/full" => page(full(body.clone())),
        "/slices" => page(vectored(body.clone(), 200)),
        "/stream" => page(stream(slices(body.clone(), 5000))),
        "/204" => empty(204),
        "/304" => empty(304),
        other => panic!("{other}"),
    };
    let bare = |line: &str| {
        let head = String::from_utf8(head(0)).unwrap();
        head.replace("200 OK", line)
            .replace("content-length: 0\r\n", "")
            .into_bytes()
    };
    let chunked = {
        let (a, b) = body.split_at(5000);
        [
            head_of_a_stream().as_bytes(),
            b"1388\r\n",
            a,
            b"\r\nfa0\r\n",
            b,
            b"\r\n0\r\n\r\n",
        ]
        .concat()
    };
    let exchanges = [
        ("GET /full", wire(&body)),
        ("HEAD /full", head(9000)),
        ("GET /slices", wire(&body)),
        ("HEAD /slices", head(9000)),
        ("GET /204", bare("204 No Content")),
        ("GET /stream", chunked),
        ("GET /304", bare("304 Not Modified")),
        ("GET /slices", wire(&body)),
        ("GET /full", wire(&body)),
    ];
    let requests: String = exchanges
        .iter()
        .map(|(request, _)| format!("{request} HTTP/1.1\r\nhost: example.com\r\n\r\n"))
        .collect();
    let expected: Vec<_> = exchanges
        .iter()
        .flat_map(|(_, wire)| wire.clone())
        .collect();
    for takes in [usize::MAX, 1000, 13] {
        let script = Script { takes, ..ALL };
        let handler = Give::new(make);
        let log = at_once(&requests, script, &handler);
        assert!(*log.bytes.borrow() == expected, "{takes} bytes a write");
        let reports: Vec<_> = handler.sending.take().into_iter().map(local).collect();
        let sent = [9000, 0, 9000, 0, 0, 9000, 0, 9000, 9000];
        let sent = sent.map(|body_bytes| SendOutcome::Complete { body_bytes });
        assert_eq!(reports, sent);
    }
}

// Stopped in the middle

/// Places at which to stop a response with a head of `head` bytes, `all` in
/// all. At the last of them every byte has been taken, and the flush is what
/// fails or waits.
fn places(head: usize, all: usize) -> Vec<usize> {
    let mut places = vec![
        0,
        1,
        head - 1,
        head,
        head + 1,
        head + 700,
        head + 1500,
        all - 1,
        all,
    ];
    places.retain(|at| *at <= all);
    places
}

/// What the driver has to report when the connection took `at` bytes.
fn failed(at: usize, head: usize, cause: SendFailure) -> SendOutcome {
    SendOutcome::Failed {
        head_sent: at >= head,
        body_bytes: at.saturating_sub(head) as u64,
        cause,
    }
}

type Make = Box<dyn Fn(&str) -> Response>;

/// Each kind of body that is all there, short and long.
fn kinds() -> Vec<(usize, Make)> {
    let mut kinds: Vec<(usize, Make)> = Vec::new();
    for len in [900, 9000] {
        kinds.push((len, Box::new(move |_| page(full(pattern(len))))));
        kinds.push((len, Box::new(move |_| page(vectored(pattern(len), 300)))));
    }
    kinds
}

#[test]
fn a_connection_that_breaks_is_reported_with_what_it_took() {
    for (len, make) in kinds() {
        let head = head(len).len();
        for at in places(head, head + len) {
            // Once every byte is taken no write is left that could take none.
            let ends = match at < head + len {
                true => &[Then::Breaks, Then::TakesNothing][..],
                false => &[Then::Breaks],
            };
            for takes in [usize::MAX, 100] {
                for &then in ends {
                    let script = Script {
                        takes,
                        until: Some((at, then)),
                        ..ALL
                    };
                    let (end, report, log) = to_the_end(script, ConnectionLimits::default(), &make);
                    assert_eq!(end, ConnectionEnd::PeerGone, "{then:?} at {at}");
                    let expected = failed(at, head, SendFailure::PeerGone);
                    assert_eq!(report, expected, "{then:?} at {at}");
                    assert!(*log.bytes.borrow() == wire(&pattern(len))[..at]);
                }
            }
        }
    }
}

#[test]
fn a_chunk_cut_short_counts_for_the_bytes_of_it_that_left() {
    // Two chunks of 1000 bytes, each behind `3e8` CRLF and before CRLF.
    let make = |_: &str| page(stream(slices(pattern(2000), 1000)));
    let head = head_of_a_stream().len();
    for (after, body_bytes) in [
        (0, 0),
        (3, 0),
        (5, 0),
        (6, 1),
        (1004, 999),
        (1005, 1000),
        (1006, 1000),
        (1011, 1000),
        (1512, 1500),
        (2014, 2000),
        (2017, 2000),
    ] {
        let script = Script {
            until: Some((head + after, Then::Breaks)),
            ..ALL
        };
        let (_, report, _) = to_the_end(script, ConnectionLimits::default(), make);
        let expected = SendOutcome::Failed {
            head_sent: true,
            body_bytes,
            cause: SendFailure::PeerGone,
        };
        assert_eq!(report, expected, "{after} bytes after the head");
    }
}

/// Accepts what it is offered, and asks for the report.
#[derive(Default)]
struct Accepts(RefCell<Vec<Sending>>);

impl Handler for Accepts {
    async fn serve<'r>(&'r self, mut request: Request<'r>) -> Option<Response> {
        let offer = request.upgrade.take().expect("an offer");
        let (mut response, _) = offer.accept(HeaderList::new());
        self.0.borrow_mut().extend(response.watch_send());
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        panic!("a request of these tests was refused")
    }
}

#[test]
fn an_upgrade_cut_short_is_reported_with_what_left_of_its_head() {
    let request = "GET / HTTP/1.1\r\nhost: example.com\r\nconnection: upgrade\r\n\
                   upgrade: websocket\r\nsec-websocket-version: 13\r\n\
                   sec-websocket-key: AAAAAAAAAAAAAAAAAAAAAA==\r\n\r\n";
    let serve = |until| {
        let (io, log) = Scripted::new(request, Script { until, ..ALL });
        let handler = Accepts::default();
        let report = local(async {
            let (info, config) = (info(), ConnectionConfig::default());
            let never = std::future::pending();
            let mut serving = pin!(ryo_http::h1::serve(io, &info, &config, &handler, never));
            // An upgraded connection goes on for as long as its stream.
            let _ = serving
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()));
            let sending = handler.0.borrow_mut().pop().expect("a response");
            sending.await
        });
        (report, log.bytes.take())
    };
    let (report, head) = serve(None);
    assert!(head.starts_with(b"HTTP/1.1 101 ") && head.ends_with(b"\r\n\r\n"));
    assert_eq!(report, SendOutcome::Complete { body_bytes: 0 });
    // At the last of them the flush fails.
    for at in [0, 1, head.len() - 1, head.len()] {
        let (report, bytes) = serve(Some((at, Then::Breaks)));
        assert_eq!(
            report,
            failed(at, head.len(), SendFailure::PeerGone),
            "{at}"
        );
        assert_eq!(bytes, head[..at]);
    }
}

#[test]
fn a_client_that_takes_nothing_for_send_timeout_is_cut_off() {
    let mut limits = ConnectionLimits::default();
    limits.send_timeout = Duration::from_millis(30);
    for (len, make) in kinds() {
        let head = head(len).len();
        for at in places(head, head + len) {
            let script = Script {
                until: Some((at, Then::Stalls)),
                ..ALL
            };
            let (end, report, log) = to_the_end(script, limits.clone(), &make);
            assert_eq!(end, ConnectionEnd::SendTimeout);
            assert_eq!(report, failed(at, head, SendFailure::Timeout), "at {at}");
            assert!(*log.bytes.borrow() == wire(&pattern(len))[..at]);
        }
    }
}

#[test]
fn a_client_that_takes_a_little_at_a_time_is_not_cut_off() {
    // Longer than `send_timeout` in all, never that long without progress.
    let mut limits = ConnectionLimits::default();
    limits.send_timeout = Duration::from_secs(1);
    let script = Script {
        takes: 2000,
        pause: Some(Duration::from_millis(300)),
        ..ALL
    };
    let (io, log) = Scripted::new(
        "GET / HTTP/1.1\r\nhost: example.com\r\nconnection: close\r\n\r\n",
        script,
    );
    let handler = Give::new(|_: &str| page(vectored(pattern(9000), 300)));
    local(async {
        let started = Instant::now();
        let config = ConnectionConfig::new(limits.clone(), TrustedProxies::none()).unwrap();
        let (info, never) = (info(), std::future::pending());
        let serving = ryo_http::h1::serve(io, &info, &config, &handler, never);
        assert_eq!(serving.await, ConnectionEnd::Finished);
        assert!(started.elapsed() > limits.send_timeout);
        let report = SendOutcome::Complete { body_bytes: 9000 };
        assert_eq!(handler.report().await, report);
    });
    assert_eq!(log.count(), 5);
    assert!(log.bytes.borrow().ends_with(&pattern(9000)));
}

#[test]
fn a_response_under_way_stops_where_it_is_at_the_end_of_the_grace_period() {
    for (len, make) in kinds() {
        let head = head(len).len();
        for at in places(head, head + len) {
            let script = Script {
                until: Some((at, Then::Stalls)),
                ..ALL
            };
            let (io, log) = Scripted::new(GET, script);
            let handler = Give::new(&make);
            local(async {
                let (info, config) = (info(), ConnectionConfig::default());
                let stop = async {
                    while handler.sending.borrow().is_empty() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    Instant::now() + Duration::from_millis(20)
                };
                let end = ryo_http::h1::serve(io, &info, &config, &handler, stop).await;
                assert_eq!(end, ConnectionEnd::GraceExpired);
                let expected = failed(at, head, SendFailure::Shutdown);
                assert_eq!(handler.report().await, expected, "at {at}");
            });
            assert!(*log.bytes.borrow() == wire(&pattern(len))[..at]);
        }
    }
}

#[test]
fn a_response_that_comes_after_the_grace_period_is_not_begun() {
    for (_, make) in kinds() {
        let (io, log) = Scripted::new(GET, ALL);
        let handler = Give {
            late: true,
            ..Give::new(make)
        };
        local(async {
            let shutdown = ProcessShutdown::new(ShutdownConfig::with_grace(Duration::ZERO));
            let worker = shutdown.worker();
            let guard = worker.drain().connection();
            let run = tokio::task::spawn_local(worker.run());
            let (info, config) = (info(), ConnectionConfig::default());
            let serving = ryo_http::h1::serve_drained(io, &info, &config, &handler, guard);
            let stop = async {
                tokio::task::yield_now().await;
                shutdown.stop();
            };
            let (end, ()) = tokio::join!(serving, stop);
            assert_eq!(end, ConnectionEnd::GraceExpired);
            let nothing = failed(0, 1, SendFailure::Shutdown);
            assert_eq!(handler.report().await, nothing);
            assert_eq!(run.await.unwrap().abandoned_connections, 0);
        });
        assert_eq!(log.count(), 0);
    }
}

#[test]
fn a_response_begun_is_finished_for_a_client_that_only_stopped_sending() {
    for (len, make) in kinds() {
        for takes in [usize::MAX, 100] {
            let script = Script {
                takes,
                half_closes: true,
                ..ALL
            };
            let (_, report, log) = to_the_end(script, ConnectionLimits::default(), &make);
            assert!(*log.bytes.borrow() == wire(&pattern(len)));
            let body_bytes = len as u64;
            assert_eq!(report, SendOutcome::Complete { body_bytes });
        }
    }
}

thread_local! {
    /// How many [`Counted`] slices exist.
    static ALIVE: Cell<usize> = const { Cell::new(0) };
}

/// The bytes of one slice.
struct Counted(Vec<u8>);

impl Counted {
    fn slice(len: usize) -> Bytes {
        ALIVE.set(ALIVE.get() + 1);
        Bytes::from_owner(Counted(vec![b'x'; len]))
    }
}

impl AsRef<[u8]> for Counted {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        ALIVE.set(ALIVE.get() - 1);
    }
}

/// Answers `request` with `slices` slices of `size` bytes, over a connection
/// that stalls once it has taken `at` bytes: how many slices are held then.
fn held_when_stalled(request: &str, slices: usize, size: usize, at: usize) -> usize {
    let script = Script {
        until: Some((at, Then::Stalls)),
        ..ALL
    };
    let (io, log) = Scripted::new(request, script);
    let handler = Give::new(|_: &str| {
        let body = (0..slices).map(|_| Counted::slice(size)).collect();
        page(ResponseBody::Vectored(body))
    });
    let held = local(async {
        let (info, config) = (info(), ConnectionConfig::default());
        let never = std::future::pending();
        let serving = pin!(ryo_http::h1::serve(io, &info, &config, &handler, never));
        let polled = serving.poll(&mut Context::from_waker(Waker::noop()));
        assert!(polled.is_pending());
        ALIVE.get()
    });
    assert_eq!(log.bytes.borrow().len(), at);
    assert_eq!(ALIVE.get(), 0);
    held
}

#[test]
fn slices_are_released_as_they_are_written() {
    const SLICES: usize = 20;
    const SIZE: usize = 1000;
    let head = head(SLICES * SIZE).len();
    // The connection stalls in the head, in the middle of a slice and
    // between two.
    for (at, written) in [
        (head - 1, 0),
        (head + 1, 0),
        (head + SIZE, 1),
        (head + 7 * SIZE + 500, 7),
        (head + 19 * SIZE, 19),
    ] {
        let held = held_when_stalled(GET, SLICES, SIZE, at);
        assert_eq!(held, SLICES - written, "{at} bytes taken");
    }
}

#[test]
fn the_body_of_a_head_request_is_dropped_before_its_head_is_written() {
    let request = GET.replace("GET", "HEAD");
    for at in [1, head(20_000).len() - 1] {
        assert_eq!(held_when_stalled(&request, 20, 1000, at), 0);
    }
}
