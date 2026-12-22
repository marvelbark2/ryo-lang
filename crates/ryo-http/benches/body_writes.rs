//! Prints how many system calls it takes the HTTP/1.1 driver to write a
//! response, and fails if one that is all there takes more than one: the
//! plan's bench line for T-HT-04, of a JSON body of 16 KiB. Run with
//! `cargo bench -p ryo-http --bench body_writes`.
//!
//! The connection is a TCP socket on loopback that counts the writes it is
//! asked for: one that takes something is one system call.

use std::cell::RefCell;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, HeaderName, HeaderValue, Method, Refusal, Request,
    Response, ResponseBody, Scheme, Status, Vectored,
};
use ryo_http::compress::{AcceptEncoding, compress};
use ryo_http::limits::ConnectionConfig;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};

/// Requests of each response, one after another on one connection.
const REQUESTS: usize = 1000;

/// The bytes each write call took.
type Calls = Rc<RefCell<Vec<usize>>>;

struct Counting {
    socket: TcpStream,
    calls: Calls,
}

impl AsyncRead for Counting {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}

impl AsyncWrite for Counting {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let took = ready!(Pin::new(&mut self.socket).poll_write(cx, buf))?;
        self.calls.borrow_mut().push(took);
        Poll::Ready(Ok(took))
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        slices: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let took = ready!(Pin::new(&mut self.socket).poll_write_vectored(cx, slices))?;
        self.calls.borrow_mut().push(took);
        Poll::Ready(Ok(took))
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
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

/// The bytes of each write call for [`REQUESTS`] responses, and of one
/// response.
async fn write_calls(make: impl Fn() -> Response) -> (Vec<usize>, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = TcpStream::connect(addr).await.unwrap();
    let (socket, peer) = listener.accept().await.unwrap();
    let calls = Calls::default();
    let server = Counting {
        socket,
        calls: calls.clone(),
    };
    let info = ConnectionInfo::new(1, peer, addr, Scheme::Http);
    let config = ConnectionConfig::default();
    let handler = Give(make);
    let never = std::future::pending();
    let serving = ryo_http::h1::serve(server, &info, &config, &handler, never);
    let asking = async {
        let mut length = 0;
        for _ in 0..REQUESTS {
            let request = b"GET / HTTP/1.1\r\nhost: example.com\r\n\r\n";
            client.write_all(request).await.unwrap();
            length = response(&mut client).await;
        }
        drop(client);
        length
    };
    let (_, length) = tokio::join!(serving, asking);
    (calls.take(), length)
}

/// Reads one response, and returns its bytes.
async fn response(client: &mut TcpStream) -> usize {
    let mut read = Vec::with_capacity(32 * 1024);
    let end = loop {
        assert!(client.read_buf(&mut read).await.unwrap() > 0);
        if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = std::str::from_utf8(&read[..end]).unwrap();
    let (_, length) = head.split_once("content-length: ").unwrap();
    let length: usize = length.lines().next().unwrap().parse().unwrap();
    while read.len() < end + length {
        assert!(client.read_buf(&mut read).await.unwrap() > 0);
    }
    read.len()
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
        compress(r, Method::Get, accept)
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let report = |what: &str, make: &dyn Fn() -> Response| {
        let (calls, length) = rt.block_on(write_calls(make));
        println!(
            "{what}, {length} bytes with its head: {} system calls for {REQUESTS} responses",
            calls.len()
        );
        assert_eq!(calls, [length; REQUESTS], "one call for each");
    };
    type Make = fn() -> Response;
    let rows: [(&str, Make); 2] = [
        ("16 KiB of JSON, contiguous", json),
        ("15 KiB of HTML in 50 slices", slices),
    ];
    for (what, make) in rows {
        report(what, &make);
        report(&format!("{what}, compressed"), &|| coded(make()));
    }
}
