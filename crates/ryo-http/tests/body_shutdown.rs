//! Shutdown (§11.8) while a body is on its way, over the crate's listeners,
//! with and without TLS, in HTTP/1.1 and HTTP/2: a response that has begun
//! arrives whole and its coding ends, and one that outlasts the grace period
//! is seen to be cut.

#[path = "compress_codings.rs"]
mod codings;
#[path = "body_net.rs"]
mod net;
mod serving;

use std::cell::{Cell, RefCell};
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Duration;

use bytes::Bytes;
use codings::{Decoder, decode, noise, response};
use net::{BOTH, Client, CutShort, Io, Proto, Upload, connect, run};
use ryo_http::api::{
    BodyStream, Handler, Refusal, Request, Response, ResponseBody, SendFailure, SendOutcome,
    Sending,
};
use ryo_http::body::pipe;
use ryo_http::compress::{AcceptEncoding, Coding, compress};
use ryo_http::listen::{ListenConfig, Listeners};
use ryo_http::shutdown::{DrainReport, ProcessShutdown, ShutdownConfig};
use ryo_http::tls::{TlsAcceptor, TlsConfig};
use serving::{TestPki, client_config, tls_over};
use tokio::io::AsyncReadExt;
use tokio::task::{JoinHandle, spawn_local};

/// Far more than the connection's buffers hold.
const LARGE: usize = 1 << 20;
const ITEMS: usize = 40;

/// Line `n` of `/items`.
fn item(n: usize) -> Bytes {
    let mut line = noise(3000 + n);
    line.push(b'\n');
    line.into()
}

fn items() -> Vec<u8> {
    (0..ITEMS).flat_map(item).collect()
}

/// What each path answers with, compressed as the request allows:
///
/// - `/items` sends one item, and the rest once it has heard of shutdown.
/// - `/endless` sends one item, and then nothing.
/// - `/bytes` and `/slices` are [`LARGE`], all there from the start.
#[derive(Default)]
struct App {
    sending: RefCell<Option<Sending>>,
    /// The producer of `/endless` was told that its reader is gone.
    told: Rc<Cell<bool>>,
}

impl Handler for App {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let events = request.events.clone();
        let body = match request.head.path() {
            "/items" => {
                let (mut writer, reader) = pipe(0);
                spawn_local(async move {
                    writer.send(item(0)).await.unwrap();
                    events.shutdown().await;
                    for n in 1..ITEMS {
                        writer.send(item(n)).await.unwrap();
                    }
                    writer.finish();
                });
                ResponseBody::Stream(BodyStream::new(reader))
            }
            "/endless" => {
                let (mut writer, reader) = pipe(0);
                let told = self.told.clone();
                spawn_local(async move {
                    writer.send(item(0)).await.unwrap();
                    writer.events().closed().await;
                    told.set(true);
                });
                ResponseBody::Stream(BodyStream::new(reader))
            }
            "/bytes" => ResponseBody::Full(noise(LARGE).into()),
            "/slices" => {
                let whole = Bytes::from(noise(LARGE));
                let slice = |at: usize| whole.slice(at..(at + 500).min(LARGE));
                ResponseBody::Vectored((0..LARGE).step_by(500).map(slice).collect())
            }
            other => panic!("no such path: {other}"),
        };
        let accept = AcceptEncoding::from_headers(&request.head.headers());
        let mut page = response(200, &[("content-type", "text/plain")], body);
        self.sending.replace(page.watch_send());
        Some(compress(page, request.head.method(), accept))
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        panic!("a request of these tests was refused")
    }
}

/// A worker of the crate's own parts, on the test's thread.
struct Server {
    addr: SocketAddr,
    app: Rc<App>,
    shutdown: ProcessShutdown,
    drain: JoinHandle<DrainReport>,
}

impl Server {
    fn start(tls: Option<&TlsAcceptor>, grace: Duration) -> Server {
        let any = SocketAddr::from(([127, 0, 0, 1], 0));
        let listeners = Listeners::bind(&ListenConfig::new(any, NonZeroUsize::MIN)).unwrap();
        let addr = listeners.local_addr();
        let shutdown = ProcessShutdown::new(ShutdownConfig::with_grace(grace));
        let worker = shutdown.worker();
        let drain = worker.drain();
        let app = Rc::new(App::default());
        for listener in listeners.into_workers() {
            let (app, tls) = (app.clone(), tls.cloned());
            spawn_local(listener.accept_loop(drain.clone(), move |accepted| {
                // Small, so that what the client has not read is held here.
                let buffer = net::KERNEL_BUFFER as usize;
                let socket = &accepted.stream;
                rustix::net::sockopt::set_socket_send_buffer_size(socket, buffer).unwrap();
                let (app, tls) = (app.clone(), tls.clone());
                spawn_local(async move {
                    let ended = ryo_http::listen::serve(accepted, tls.as_ref(), &*app).await;
                    ended.expect("handshake");
                });
            }));
        }
        Server {
            addr,
            app,
            shutdown,
            drain: spawn_local(worker.run()),
        }
    }

    /// Asks for `path` on a new connection.
    async fn get(
        &self,
        proto: Proto,
        tls: Option<&TestPki>,
        path: &str,
        accept: Option<&str>,
    ) -> Client {
        let tcp = connect(self.addr).await;
        let stream: Box<dyn Io> = match tls {
            Some(pki) => {
                let alpn: &[u8] = match proto {
                    Proto::H1 => b"http/1.1",
                    Proto::H2 => b"h2",
                };
                let config = client_config(pki.ca_der(), &[alpn]);
                Box::new(tls_over(config, tcp, "localhost").await.unwrap())
            }
            None => Box::new(tcp),
        };
        Client::send_on(stream, proto, "GET", path, accept, Upload::None).await
    }

    /// Whether the driver has already told how the delivery ended.
    fn reported(&self) -> bool {
        let mut sending = self.app.sending.borrow_mut();
        let sending = pin!(sending.as_mut().expect("a response was made"));
        let mut cx = Context::from_waker(Waker::noop());
        sending.poll(&mut cx).is_ready()
    }

    async fn report(&self) -> SendOutcome {
        let sending = self.app.sending.take().expect("a response was made");
        sending.await
    }
}

fn acceptor() -> (TestPki, TlsAcceptor) {
    let mut pki = TestPki::new();
    let files = pki.issue("localhost", &["localhost"]);
    let acceptor = TlsAcceptor::new(&TlsConfig::new(files)).unwrap();
    (pki, acceptor)
}

/// Every coding, and none.
fn codings() -> impl Iterator<Item = Option<Coding>> {
    Coding::ALL.into_iter().map(Some).chain([None])
}

#[test]
fn a_response_in_flight_when_shutdown_begins_arrives_whole() {
    let (pki, acceptor) = acceptor();
    let (items, large) = (items(), noise(LARGE));
    for proto in BOTH {
        for tls in [false, true] {
            for coding in codings() {
                for (path, body) in [("/items", &items), ("/bytes", &large), ("/slices", &large)] {
                    let what = format!("{path}, {coding:?}, {proto:?}, TLS: {tls}");
                    let tls = tls.then_some((&pki, &acceptor));
                    run(in_flight(proto, tls, path, coding, body, &what));
                }
            }
        }
    }
}

async fn in_flight(
    proto: Proto,
    tls: Option<(&TestPki, &TlsAcceptor)>,
    path: &str,
    coding: Option<Coding>,
    body: &[u8],
    what: &str,
) {
    let server = Server::start(tls.map(|t| t.1), Duration::from_secs(50));
    let accept = coding.map(Coding::token);
    let mut client = server.get(proto, tls.map(|t| t.0), path, accept).await;
    let head = client.head().await;
    assert_eq!(head.get("content-encoding"), accept, "{what}");

    // Some of the body is here, and not all of it has been sent.
    let mut sent = client.chunk().await.expect("a body").unwrap().to_vec();
    assert!(!server.reported(), "{what}: sent before shutdown");
    server.shutdown.stop();

    let rest = client.rest().await;
    sent.extend(rest.unwrap_or_else(|CutShort| panic!("{what}: cut short")));
    let body_bytes = sent.len() as u64;
    let complete = SendOutcome::Complete { body_bytes };
    assert_eq!(server.report().await, complete, "{what}");
    // To its end mark, if it is coded.
    let decoded = coding.map_or(Some(sent.clone()), |coding| decode(coding, &sent));
    assert!(decoded.as_deref() == Some(body), "{what}");
    if let Client::H1 { stream, .. } = &mut client {
        assert_eq!(stream.read(&mut [0]).await.unwrap(), 0, "{what}: closed");
    }
    drop(client);
    let drained = server.drain.await.unwrap();
    assert!(drained.within_grace, "{what}");
    assert_eq!(drained.completed_in_grace, 1, "{what}");
    assert_eq!(drained.cancelled, 0, "{what}");
}

#[test]
fn a_stream_that_outlasts_the_grace_period_is_seen_to_be_cut() {
    let (pki, acceptor) = acceptor();
    for proto in BOTH {
        for tls in [None, Some((&pki, &acceptor))] {
            for coding in codings() {
                let what = format!("{coding:?}, {proto:?}, TLS: {}", tls.is_some());
                run(cut_off(proto, tls, coding, &what));
            }
        }
    }
}

async fn cut_off(
    proto: Proto,
    tls: Option<(&TestPki, &TlsAcceptor)>,
    coding: Option<Coding>,
    what: &str,
) {
    let server = Server::start(tls.map(|t| t.1), Duration::from_millis(30));
    let accept = coding.map(Coding::token);
    let mut client = server
        .get(proto, tls.map(|t| t.0), "/endless", accept)
        .await;
    client.head().await;
    let mut decoder = Decoder::new(coding);
    let mut sent = Vec::new();
    while decoder.decoded().len() < item(0).len() {
        let chunk = client.chunk().await.expect("more to come").unwrap();
        decoder.feed(&chunk);
        sent.extend(chunk);
    }
    server.shutdown.stop();
    assert_eq!(client.chunk().await, Some(Err(CutShort)), "{what}");
    assert!(decoder.decoded() == item(0), "{what}");
    if let Some(coding) = coding {
        assert!(decode(coding, &sent).is_none(), "{what}: no end mark");
    }
    let cut = SendOutcome::Failed {
        head_sent: true,
        body_bytes: sent.len() as u64,
        cause: SendFailure::Shutdown,
    };
    assert_eq!(server.report().await, cut, "{what}");
    let drained = server.drain.await.unwrap();
    assert!(!drained.within_grace, "{what}");
    assert_eq!(drained.abandoned_connections, 0, "{what}");
    assert!(server.app.told.get(), "{what}: the producer was told");
}
