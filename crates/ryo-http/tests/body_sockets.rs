//! Bodies over loopback sockets, with both drivers: `max_body` refuses a body
//! without reading it to its end (§12.5(3), §12.8), a kept body is read by
//! every run (§19.3(3)), and a stalled client costs a bounded part of its
//! response (§16.2(3)).

#[path = "body_net.rs"]
mod net;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use net::{BOTH, Client, Proto, Upload, run, serve, settled, text};
use ryo_http::api::{
    BodyError, BodyStream, Handler, HeaderList, Refusal, Request, Response, ResponseBody, Status,
};
use ryo_http::body::{Incoming, pipe};
use tokio::io::AsyncWriteExt;

const MAX_BODY: u64 = 1000;
const CHUNK: usize = 16 * 1024;
/// The bound of the pipe behind `/large`.
const PIPE: usize = 64 * 1024;

#[derive(Default)]
struct App {
    /// Body bytes the handler was given.
    received: Cell<u64>,
    /// Response bytes the producer of `/large` got rid of.
    produced: Cell<u64>,
    /// The producer of `/large` was told that its reader is gone.
    told: Cell<bool>,
}

/// Byte `at` of the large response.
fn pattern(at: u64) -> u8 {
    (at / 7 % 251) as u8
}

fn piece(from: u64) -> Bytes {
    (from..from + CHUNK as u64).map(pattern).collect()
}

fn refused(e: BodyError) -> Response {
    let status = match e {
        BodyError::TooLarge { .. } => Status::PAYLOAD_TOO_LARGE,
        _ => Status::BAD_REQUEST,
    };
    text(status, e.to_string())
}

impl App {
    async fn collected(&self, incoming: Incoming) -> Result<Response, BodyError> {
        let kept = incoming.collect().await?;
        self.received.set(kept.len() as u64);
        // Five runs of the turn, each decoding the body from its start.
        for _ in 0..5 {
            let mut body = kept.to_body();
            let first = body.chunk().await.transpose()?.unwrap_or_default();
            assert_eq!(first, kept.bytes());
        }
        Ok(text(Status::OK, kept.into_bytes()))
    }

    async fn streamed(&self, incoming: Incoming) -> Result<Response, BodyError> {
        let mut stream = incoming.stream();
        while let Some(chunk) = stream.chunk().await {
            let chunk = chunk?;
            self.received.set(self.received.get() + chunk.len() as u64);
        }
        Ok(text(Status::OK, stream.received().to_string()))
    }
}

struct Shared(Rc<App>);

impl Handler for Shared {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let app = &self.0;
        let path = request.head.path();
        if let Some(total) = path.strip_prefix("/large/") {
            let total: u64 = total.parse().unwrap();
            let (mut writer, reader) = pipe(PIPE);
            let app = app.clone();
            tokio::task::spawn_local(async move {
                let mut at = 0;
                while at < total {
                    if writer.send(piece(at)).await.is_err() {
                        app.told.set(true);
                        return;
                    }
                    at += CHUNK as u64;
                    app.produced.set(at);
                }
                writer.finish();
            });
            let body = ResponseBody::Stream(BodyStream::new(reader));
            return Response::new(Status::OK, HeaderList::new(), body).ok();
        }
        let incoming = match Incoming::admit(request.body, MAX_BODY) {
            Ok(incoming) => incoming,
            Err(e) => return Some(refused(e)),
        };
        let result = match path {
            "/collect" => app.collected(incoming).await,
            "/stream" => app.streamed(incoming).await,
            _ => return Some(text(Status::NOT_FOUND, "")),
        };
        Some(result.unwrap_or_else(refused))
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Some(text(Status::BAD_REQUEST, "refused"))
    }
}

fn start(proto: Proto) -> (Rc<App>, std::net::SocketAddr) {
    let app = Rc::new(App::default());
    let addr = serve(proto, Rc::new(Shared(app.clone())));
    (app, addr)
}

#[test]
fn a_declared_length_one_byte_over_is_refused_before_the_body() {
    for proto in BOTH {
        for path in ["/collect", "/stream"] {
            run(async {
                let (app, addr) = start(proto);
                // Not one byte of the body is sent: an answer that waited for
                // any of it would never come.
                let upload = Upload::Declared {
                    length: MAX_BODY + 1,
                    sent: b"",
                };
                let mut client = Client::send(proto, addr, "POST", path, None, upload).await;
                assert_eq!(client.head().await.status, 413, "{proto:?} {path}");
                assert_eq!(app.received.get(), 0);
            });
        }
    }
}

#[test]
fn a_body_that_turns_out_one_byte_over_is_refused_before_its_end() {
    for proto in BOTH {
        for path in ["/collect", "/stream"] {
            run(async {
                let (app, addr) = start(proto);
                // One byte over, and the body never ends.
                let upload = Upload::Endless(&[&[b'x'; 600], &[b'x'; 400], b"x"]);
                let mut client = Client::send(proto, addr, "POST", path, None, upload).await;
                assert_eq!(client.head().await.status, 413, "{proto:?} {path}");
                assert!(app.received.get() <= MAX_BODY);
            });
        }
    }
}

#[test]
fn a_body_of_exactly_the_limit_passes() {
    let body = vec![b'y'; MAX_BODY as usize];
    for proto in BOTH {
        run(async {
            let (_, addr) = start(proto);
            let upload = Upload::Whole(&body);
            let mut client = Client::send(proto, addr, "POST", "/collect", None, upload).await;
            assert_eq!(client.head().await.status, 200);
            assert_eq!(client.rest().await.unwrap(), body);
            let upload = Upload::Whole(&body);
            let mut client = Client::send(proto, addr, "POST", "/stream", None, upload).await;
            assert_eq!(client.head().await.status, 200);
            assert_eq!(client.rest().await.unwrap(), b"1000");
        });
    }
}

#[test]
fn a_client_that_goes_on_sending_is_cut_off() {
    // HTTP/1.1 has no way to refuse a body but to stop reading it; the
    // client offers 64 MiB and must not get rid of them.
    run(async {
        let (app, addr) = start(Proto::H1);
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                b"POST /stream HTTP/1.1\r\nhost: example.com\r\ntransfer-encoding: chunked\r\n\r\n",
            )
            .await
            .unwrap();
        let mut chunk = b"10000\r\n".to_vec();
        chunk.extend_from_slice(&[b'x'; 65_536]);
        chunk.extend_from_slice(b"\r\n");
        let mut sent = 0;
        while sent < 1024 && stream.write_all(&chunk).await.is_ok() {
            sent += 1;
        }
        assert!(sent < 512, "{sent} chunks of 64 KiB were taken");
        assert!(app.received.get() <= MAX_BODY);
    });
}

#[test]
fn a_client_that_stops_reading_holds_a_bounded_part_of_the_response() {
    const TOTAL: u64 = 1 << 34;
    for proto in BOTH {
        run(async {
            let (app, addr) = start(proto);
            let path = format!("/large/{TOTAL}");
            let mut client = Client::get(proto, addr, &path, None).await;
            assert_eq!(client.head().await.status, 200);
            let mut read = 0;
            while read < 1 << 20 {
                let chunk = client.chunk().await.unwrap().unwrap();
                read += chunk.len() as u64;
            }
            // The client stops. The producer must come to a halt, with no
            // more under way than the pipe, the driver's send buffer and the
            // kernel's two buffers (which it may round up).
            let held = settled(&app.produced).await - read;
            println!("{proto:?}: {held} bytes held for a client that stopped reading");
            assert!(held <= 512 * 1024, "{proto:?}: {held} bytes held");
            assert!(!app.told.get());

            // The client goes, and the producer learns of it.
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

#[test]
fn a_client_that_pauses_loses_nothing() {
    const TOTAL: u64 = 8 << 20;
    for proto in BOTH {
        run(async {
            let (app, addr) = start(proto);
            let mut client = Client::get(proto, addr, &format!("/large/{TOTAL}"), None).await;
            client.head().await;
            let (mut at, mut paused) = (0, false);
            while let Some(chunk) = client.chunk().await {
                for &byte in &chunk.unwrap()[..] {
                    assert_eq!(byte, pattern(at));
                    at += 1;
                }
                if at > 1 << 20 && !paused {
                    paused = true;
                    settled(&app.produced).await;
                    assert!(app.produced.get() < TOTAL, "the producer waits");
                }
            }
            assert_eq!(at, TOTAL);
        });
    }
}
