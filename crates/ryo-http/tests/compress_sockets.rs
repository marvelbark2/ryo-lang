//! Compressed responses over loopback sockets, with both drivers: a client
//! decodes what the handler made, `HEAD` has the head of `GET`, a stream
//! arrives item by item (§16.3), and a stalled client costs a bounded part of
//! a coded response.

#[path = "compress_codings.rs"]
mod codings;
#[path = "body_net.rs"]
mod net;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use codings::{Decoder, Noise, decode, json, response};
use net::{BOTH, Client, CutShort, Head, Proto, Upload, run, serve, settled, text};
use ryo_http::api::{
    BodyStream, ChunkStream, Handler, Refusal, Request, Response, ResponseBody, Status, StreamError,
};
use ryo_http::body::{PipeWriter, pipe};
use ryo_http::compress::{AcceptEncoding, Coding, compress};

const CHUNK: usize = 16 * 1024;
/// The chunks of `/counted` and `/piped`.
const COUNTED: usize = 256;

#[derive(Default)]
struct App {
    /// The writer behind `/items`, for the test to feed.
    items: RefCell<Option<PipeWriter>>,
    /// Bytes the producer of `/endless` got rid of.
    produced: Cell<u64>,
    told: Cell<bool>,
    /// Bytes `/counted` and `/piped` were asked for since another task ran,
    /// and the most there were.
    since: Cell<usize>,
    most: Cell<usize>,
}

impl App {
    /// The next chunk of a body that compresses well: no flow control window
    /// is ever in its way.
    fn count_chunk(&self) -> Bytes {
        self.since.set(self.since.get() + CHUNK);
        self.most.set(self.most.get().max(self.since.get()));
        Bytes::from(vec![b'x'; CHUNK])
    }
}

/// So many chunks, always ready.
struct Counted(Rc<App>, usize);

impl ChunkStream for Counted {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        let Some(left) = self.1.checked_sub(1) else {
            return Poll::Ready(None);
        };
        self.1 = left;
        Poll::Ready(Some(Ok(self.0.count_chunk())))
    }
}

struct Shared(Rc<App>);

impl Handler for Shared {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let accept = AcceptEncoding::from_headers(&request.head.headers());
        let app = self.0.clone();
        let (media, body) = match request.head.path() {
            "/short" => ("application/json", full(json(16 * 1024))),
            "/long" => ("application/json", full(json(1 << 20))),
            "/slices" => {
                let whole = Bytes::from(json(60_000));
                let slices = (0..50).map(|i| whole.slice(i * 1200..(i + 1) * 1200));
                ("text/html", ResponseBody::Vectored(slices.collect()))
            }
            "/items" => {
                let (writer, reader) = pipe(0);
                app.items.replace(Some(writer));
                let body = ResponseBody::Stream(BodyStream::new(reader));
                ("application/x-ndjson", body)
            }
            "/endless" => {
                let (mut writer, reader) = pipe(64 * 1024);
                // Not compressible, so that what is produced is what is held.
                let mut noise = Noise::default();
                tokio::task::spawn_local(async move {
                    while writer.send(noise.take(CHUNK).into()).await.is_ok() {
                        app.produced.set(app.produced.get() + CHUNK as u64);
                    }
                    app.told.set(true);
                });
                ("text/plain", ResponseBody::Stream(BodyStream::new(reader)))
            }
            "/counted" => {
                let body = BodyStream::new(Counted(app, COUNTED));
                ("text/plain", ResponseBody::Stream(body))
            }
            "/piped" => {
                let (mut writer, reader) = pipe(0);
                tokio::task::spawn_local(async move {
                    for _ in 0..COUNTED {
                        writer.send(app.count_chunk()).await.unwrap();
                    }
                    writer.finish();
                });
                ("text/plain", ResponseBody::Stream(BodyStream::new(reader)))
            }
            _ => return Some(text(Status::NOT_FOUND, "")),
        };
        let page = response(200, &[("content-type", media), ("etag", "\"v1\"")], body);
        Some(compress(page, request.head.method(), accept))
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Some(text(Status::BAD_REQUEST, "refused"))
    }
}

fn full(bytes: Vec<u8>) -> ResponseBody {
    ResponseBody::Full(Bytes::from(bytes))
}

fn start(proto: Proto) -> (Rc<App>, std::net::SocketAddr) {
    let app = Rc::new(App::default());
    let addr = serve(proto, Rc::new(Shared(app.clone())));
    (app, addr)
}

#[test]
fn a_client_decodes_what_the_handler_made() {
    for proto in BOTH {
        run(async {
            let (_, addr) = start(proto);
            for (path, original) in [
                ("/short", json(16 * 1024)),
                ("/slices", json(60_000)),
                ("/long", json(1 << 20)),
            ] {
                for coding in Coding::ALL {
                    let mut client = Client::get(proto, addr, path, Some(coding.token())).await;
                    let head = client.head().await;
                    assert_eq!(head.status, 200);
                    assert_eq!(head.get("content-encoding"), Some(coding.token()));
                    assert_eq!(head.get("vary"), Some("Accept-Encoding"));
                    assert_eq!(head.get("etag"), Some("W/\"v1\""));
                    let body = client.rest().await.unwrap();
                    let length = head.get("content-length").map(|n| n.parse().unwrap());
                    let known = (path != "/long").then_some(body.len());
                    assert_eq!(length, known, "{proto:?} {path} {coding}");
                    assert!(decode(coding, &body) == Some(original.clone()));
                }
                let mut client = Client::get(proto, addr, path, None).await;
                let head = client.head().await;
                assert_eq!(head.get("content-encoding"), None);
                assert_eq!(head.get("vary"), Some("Accept-Encoding"));
                assert!(client.rest().await.unwrap() == original);
            }
        });
    }
}

#[test]
fn head_has_the_head_of_get() {
    // `date` is the driver's clock, and `transfer-encoding` belongs to a body
    // that HEAD does not have (RFC 9112 §6.1).
    let comparable = |head: Head| {
        let mut fields = head.fields;
        fields.retain(|(n, _)| n != "date" && n != "transfer-encoding");
        (head.status, fields)
    };
    for proto in BOTH {
        run(async {
            let (_, addr) = start(proto);
            for path in ["/short", "/slices", "/long", "/items"] {
                for accept in [Some("gzip"), Some("br"), Some("zstd"), None] {
                    let mut heads = Vec::new();
                    for method in ["GET", "HEAD"] {
                        let mut client =
                            Client::send(proto, addr, method, path, accept, Upload::None).await;
                        heads.push(comparable(client.head().await));
                    }
                    assert_eq!(heads[0], heads[1], "{proto:?} {path} {accept:?}");
                }
            }
        });
    }
}

#[test]
fn the_items_of_a_stream_arrive_one_by_one() {
    for proto in BOTH {
        for coding in Coding::ALL {
            run(async {
                let (app, addr) = start(proto);
                let mut client = Client::get(proto, addr, "/items", Some(coding.token())).await;
                let head = client.head().await;
                assert_eq!(head.get("content-type"), Some("application/x-ndjson"));
                assert_eq!(head.get("content-encoding"), Some(coding.token()));
                let mut writer = app.items.take().unwrap();
                let mut decoder = Decoder::new(Some(coding));
                let mut expected = Vec::new();
                for n in 0..20 {
                    let item = Bytes::from(format!("{{\"n\":{n}}}\n"));
                    expected.extend_from_slice(&item);
                    writer.send(item).await.unwrap();
                    // The next item is not produced until this one is read.
                    while decoder.decoded().len() < expected.len() {
                        decoder.feed(&client.chunk().await.unwrap().unwrap());
                    }
                    assert_eq!(decoder.decoded(), expected);
                }
                writer.finish();
                while let Some(chunk) = client.chunk().await {
                    decoder.feed(&chunk.unwrap());
                }
                assert_eq!(decoder.decoded(), expected);
            });
        }
    }
}

#[test]
fn a_producer_that_fails_ends_the_response_abruptly() {
    for proto in BOTH {
        run(async {
            let (app, addr) = start(proto);
            let mut client = Client::get(proto, addr, "/items", Some("gzip")).await;
            client.head().await;
            let mut writer = app.items.take().unwrap();
            writer.send(Bytes::from_static(b"{}\n")).await.unwrap();
            let first = client.chunk().await.unwrap().unwrap();
            drop(writer);
            assert_eq!(client.chunk().await, Some(Err(CutShort)), "{proto:?}");
            let mut decoder = Decoder::new(Some(Coding::Gzip));
            decoder.feed(&first);
            assert_eq!(decoder.decoded(), b"{}\n");
        });
    }
}

#[test]
fn other_tasks_of_the_worker_run_while_a_long_response_is_coded() {
    for proto in BOTH {
        for path in ["/counted", "/piped"] {
            for coding in Coding::ALL {
                run(async {
                    let (app, addr) = start(proto);
                    let other = app.clone();
                    tokio::task::spawn_local(async move {
                        loop {
                            tokio::task::yield_now().await;
                            other.since.set(0);
                        }
                    });
                    let mut client = Client::get(proto, addr, path, Some(coding.token())).await;
                    assert_eq!(client.head().await.status, 200);
                    let body = client.rest().await.unwrap();
                    let original = vec![b'x'; COUNTED * CHUNK];
                    assert!(decode(coding, &body) == Some(original));
                    // A turn is two chunks. Another task may run just before
                    // one and just after the next; a producer is one ahead.
                    let most = app.most.get();
                    assert!(most <= 6 * CHUNK, "{proto:?} {path} {coding}: {most} bytes");
                });
            }
        }
    }
}

#[test]
fn a_client_that_stops_reading_holds_a_bounded_part_of_a_coded_response() {
    for proto in BOTH {
        for coding in Coding::ALL {
            run(async {
                let (app, addr) = start(proto);
                let mut client = Client::get(proto, addr, "/endless", Some(coding.token())).await;
                let head = client.head().await;
                assert_eq!(head.get("content-encoding"), Some(coding.token()));
                let mut decoder = Decoder::new(Some(coding));
                while decoder.decoded().len() < 1 << 20 {
                    decoder.feed(&client.chunk().await.unwrap().unwrap());
                }
                let read = decoder.decoded().len() as u64;
                let held = settled(&app.produced).await - read;
                println!("{proto:?} {coding}: {held} bytes held");
                assert!(held <= 512 * 1024, "{proto:?} {coding}: {held} bytes held");

                drop(client);
                let mut waited = 0;
                while !app.told.get() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    waited += 1;
                    assert!(waited < 2000, "{proto:?}: the producer was not told");
                }
            });
        }
    }
}
