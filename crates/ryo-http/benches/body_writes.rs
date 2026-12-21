//! Prints how many write calls the HTTP/1.1 driver makes for a response, and
//! the bytes of each: one call is one system call on a socket. Run with
//! `cargo bench -p ryo-http --bench body_writes`.
//!
//! The connection is a stream in memory that takes everything offered, as a
//! socket with an empty send buffer does, and counts.

use std::cell::RefCell;
use std::io::{self, IoSlice};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, HeaderName, HeaderValue, Refusal, Request, Response,
    ResponseBody, Scheme, Status, Vectored,
};
use ryo_http::compress::{AcceptEncoding, compress};
use ryo_http::limits::ConnectionConfig;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The bytes of each write call.
type Calls = Rc<RefCell<Vec<usize>>>;

struct Counting {
    request: &'static [u8],
    calls: Calls,
}

impl AsyncRead for Counting {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.request.is_empty() {
            return Poll::Pending;
        }
        let n = self.request.len().min(buf.remaining());
        buf.put_slice(&self.request[..n]);
        self.request = &self.request[n..];
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Counting {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.calls.borrow_mut().push(buf.len());
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let n = slices.iter().map(|s| s.len()).sum();
        self.calls.borrow_mut().push(n);
        Poll::Ready(Ok(n))
    }

    fn is_write_vectored(&self) -> bool {
        true
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Give<F>(F);

impl<F: Fn() -> Response> Handler for Give<F> {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        Some((self.0)())
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

fn write_calls(make: impl Fn() -> Response) -> Vec<usize> {
    let calls = Calls::default();
    let stream = Counting {
        request: b"GET / HTTP/1.1\r\nhost: example.com\r\n\r\n",
        calls: calls.clone(),
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _inside = rt.enter();
    let addr = ([127, 0, 0, 1], 80).into();
    let info = ConnectionInfo::new(1, addr, addr, Scheme::Http);
    let config = ConnectionConfig::default();
    let handler = Give(make);
    let never = std::future::pending();
    let serving = pin!(ryo_http::h1::serve(stream, &info, &config, &handler, never));
    // Nothing here ever waits, so one poll takes the exchange to its end and
    // the connection to its wait for the next request.
    assert!(
        serving
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    calls.take()
}

fn page(media: &'static str, body: ResponseBody) -> Response {
    let mut headers = HeaderList::new();
    headers
        .append(
            HeaderName::from_static("content-type"),
            HeaderValue::from_static(media),
        )
        .unwrap();
    Response::new(Status::OK, headers, body).unwrap()
}

/// Digits that do not repeat, so that a compressed body keeps some size.
fn digits(n: usize) -> String {
    format!("{:020}", (n as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn json() -> Response {
    let mut body: String = (0..300)
        .map(|n| format!("{{\"id\":{n},\"title\":\"{}\",\"done\":false}},", digits(n)))
        .collect();
    body.truncate(16 * 1024);
    assert_eq!(body.len(), 16 * 1024);
    page("application/json", ResponseBody::Full(Bytes::from(body)))
}

fn slices() -> Response {
    // Constant parts and holes by turns.
    let body: Vectored = (0..50)
        .map(|n| match n % 2 {
            0 => Bytes::from_static(b"</td><td class=\"px-2 py-1 text-gray-600\">"),
            _ => (0..30)
                .map(|i| digits(n * 30 + i))
                .collect::<String>()
                .into(),
        })
        .collect();
    assert_eq!(body.slices().len(), 50);
    page("text/html", ResponseBody::Vectored(body))
}

fn main() {
    let coded = |r: Response| {
        let accept = AcceptEncoding::from_fields([&b"zstd"[..]]);
        compress(r, ryo_http::api::Method::Get, accept)
    };
    type Make = fn() -> Response;
    let rows: [(&str, Make); 2] = [
        ("16 KiB of JSON, contiguous", json),
        ("15 KiB of HTML in 50 slices", slices),
    ];
    for (what, make) in rows {
        let calls = write_calls(make);
        println!("{what}: {} write calls, of {calls:?} bytes", calls.len());
        let calls = write_calls(|| coded(make()));
        println!(
            "{what}, compressed: {} write calls, of {calls:?} bytes",
            calls.len()
        );
    }
}
