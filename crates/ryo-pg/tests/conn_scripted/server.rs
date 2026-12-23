//! A PostgreSQL server that says exactly what a test tells it to.
//!
//! It is one thread with blocking sockets, so a script reads from top to
//! bottom: what the server reads, what it answers, where it stops. A script
//! that fails an assertion fails the test ([`Server::finish`]).

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

/// No wait of a script is longer than this, so a test cannot hang.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub struct Server {
    pub port: u16,
    thread: JoinHandle<()>,
}

/// Serves one TCP connection with `script`.
pub fn serve(script: impl FnOnce(Peer<TcpStream>) + Send + 'static) -> Server {
    serve_all(|listener| script(accept(listener)))
}

/// Runs `script` with a listener of its own.
pub fn serve_all(script: impl FnOnce(&TcpListener) + Send + 'static) -> Server {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let thread = std::thread::spawn(move || script(&listener));
    Server { port, thread }
}

pub fn accept(listener: &TcpListener) -> Peer<TcpStream> {
    listener.set_nonblocking(true).unwrap();
    let (stream, _) = within_patience(|| listener.accept());
    listener.set_nonblocking(false).unwrap();
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    stream.set_write_timeout(Some(PATIENCE)).unwrap();
    stream.set_nodelay(true).unwrap();
    Peer { stream }
}

/// What a listener that does not block gives, once somebody connects.
fn within_patience<T>(mut accept: impl FnMut() -> std::io::Result<T>) -> T {
    let start = Instant::now();
    loop {
        match accept() {
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                assert!(start.elapsed() < PATIENCE, "nobody connected");
                std::thread::sleep(Duration::from_millis(1));
            }
            accepted => return accepted.unwrap(),
        }
    }
}

/// Serves one connection to a Unix socket in `directory`, as port 5432.
#[cfg(unix)]
pub fn serve_socket(
    directory: &Path,
    script: impl FnOnce(Peer<std::os::unix::net::UnixStream>) + Send + 'static,
) -> Server {
    let listener = std::os::unix::net::UnixListener::bind(directory.join(".s.PGSQL.5432")).unwrap();
    let thread = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let (stream, _) = within_patience(|| listener.accept());
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(PATIENCE)).unwrap();
        script(Peer { stream });
    });
    Server { port: 5432, thread }
}

impl Server {
    /// A URL of this server without encryption, for a user with a password.
    pub fn url(&self) -> String {
        self.url_with("sslmode=disable")
    }

    pub fn url_with(&self, parameters: &str) -> String {
        format!(
            "postgresql://ada:{PASSWORD}@127.0.0.1:{}/app?{parameters}",
            self.port
        )
    }

    /// Ends a script that stops at its next connection. A client that has been
    /// dropped may still wait to be accepted: the script then stops at that
    /// one, and this connection is refused.
    pub fn finish_at_next(self) {
        drop(TcpStream::connect(("127.0.0.1", self.port)));
        self.finish();
    }

    /// Waits for the script to end, and fails if it failed.
    pub fn finish(self) {
        if let Err(panic) = self.thread.join() {
            std::panic::resume_unwind(panic);
        }
    }
}

/// The password in the URLs of [`Server::url`].
pub const PASSWORD: &str = "correct-horse";

/// The client, as the server sees it.
pub struct Peer<S> {
    pub stream: S,
}

impl<S: Read + Write> Peer<S> {
    pub fn send(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).unwrap();
        self.stream.flush().unwrap();
    }

    fn bytes(&mut self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        self.stream.read_exact(&mut bytes).unwrap();
        bytes
    }

    /// The body of a message without a type byte: the startup message, and
    /// the requests for TLS and for a cancel.
    pub fn untyped(&mut self) -> Vec<u8> {
        let len = u32::from_be_bytes(self.bytes(4).try_into().unwrap());
        self.bytes(len as usize - 4)
    }

    /// Reads the startup message; its parameters.
    pub fn startup(&mut self) -> BTreeMap<String, String> {
        let body = self.untyped();
        assert_eq!(body[..4], [0, 3, 0, 0], "protocol 3.0");
        let mut words = body[4..].split(|byte| *byte == 0);
        let mut parameters = BTreeMap::new();
        loop {
            let name = words.next().unwrap();
            if name.is_empty() {
                break;
            }
            let value = words.next().unwrap();
            let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
            assert_eq!(parameters.insert(text(name), text(value)), None);
        }
        parameters
    }

    /// The next message of the client; `None` at the end of the stream.
    pub fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut tag = [0];
        match self.stream.read(&mut tag) {
            Ok(0) => return None,
            Ok(_) => {}
            // The client closed its socket while bytes for it were under way.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => return None,
            Err(error) => panic!("the server waited for a message: {error}"),
        }
        Some((tag[0], self.untyped()))
    }

    pub fn expect(&mut self, tag: u8) -> Vec<u8> {
        let (found, body) = self.message().expect("a message, not the end");
        assert_eq!(char::from(found), char::from(tag));
        body
    }

    /// Reads up to and including the next `Sync`; the types of what was read.
    pub fn until_sync(&mut self) -> String {
        let mut tags = String::new();
        loop {
            let (tag, _) = self.message().expect("a Sync, not the end");
            tags.push(char::from(tag));
            if tag == b'S' {
                return tags;
            }
        }
    }

    /// Fails unless the client closes the connection without another byte.
    pub fn expect_end(&mut self) {
        assert_eq!(self.message(), None);
    }

    /// Lets the client in without a password.
    pub fn log_in(&mut self) {
        self.startup();
        self.send(&greeting());
    }

    /// Asks for SCRAM-SHA-256; the client's first message, without its
    /// header, and the nonce in it.
    pub fn scram_first(&mut self) -> (String, String) {
        self.send(&request(10, b"SCRAM-SHA-256\0\0"));
        let first = self.expect(b'p');
        let first = first.strip_prefix(b"SCRAM-SHA-256\0").unwrap();
        let (len, first) = first.split_first_chunk::<4>().unwrap();
        assert_eq!(u32::from_be_bytes(*len) as usize, first.len());
        let first = std::str::from_utf8(first).unwrap();
        // The client cannot bind the channel, and says so.
        let first = first.strip_prefix("n,,").unwrap();
        let nonce = first.split_once("r=").unwrap().1;
        (first.to_owned(), nonce.to_owned())
    }

    /// Runs the server's side of SCRAM-SHA-256 for [`PASSWORD`] up to its last
    /// message, which `last` makes from the right signature.
    pub fn scram(&mut self, iterations: &str, last: impl FnOnce(&[u8]) -> Vec<u8>) {
        self.scram_of(PASSWORD.as_bytes(), iterations, last);
    }

    /// [`Peer::scram`] for a password that is prepared already.
    pub fn scram_of(
        &mut self,
        password: &[u8],
        iterations: &str,
        last: impl FnOnce(&[u8]) -> Vec<u8>,
    ) {
        let (first, nonce) = self.scram_first();
        let salt = b"a salt of 16 byt";
        let challenge = format!("r={nonce}server,s={},i={iterations}", BASE64.encode(salt));
        self.send(&request(11, challenge.as_bytes()));

        let answer = self.expect(b'p');
        let answer = String::from_utf8(answer).unwrap();
        let (without_proof, proof) = answer.rsplit_once(",p=").unwrap();
        assert_eq!(without_proof, format!("c=biws,r={nonce}server"));

        let salted = salted_password(password, salt, iterations.parse().unwrap());
        let exchange = format!("{first},{challenge},{without_proof}");
        let (proven, signature) = proofs(&salted, &exchange);
        assert_eq!(BASE64.decode(proof).unwrap(), proven, "the client's proof");
        let last = last(&signature);
        self.send(&request(12, &last));
    }
}

/// The server's last SCRAM message with this signature.
pub fn verifier(signature: &[u8]) -> Vec<u8> {
    format!("v={}", BASE64.encode(signature)).into_bytes()
}

fn hmac(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// PBKDF2 with HMAC-SHA-256, one block (RFC 5802, `Hi`).
fn salted_password(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    let keyed = Hmac::<Sha256>::new_from_slice(password).unwrap();
    let hash = |data: &[u8]| -> [u8; 32] {
        let mut mac = keyed.clone();
        mac.update(data);
        mac.finalize().into_bytes().into()
    };
    let mut block = hash(&[salt, &be(1)[..]].concat());
    let mut result = block;
    for _ in 1..iterations {
        block = hash(&block);
        result.iter_mut().zip(block).for_each(|(r, b)| *r ^= b);
    }
    result
}

/// The client's proof and the server's signature of an exchange (RFC 5802).
fn proofs(salted: &[u8], exchange: &str) -> ([u8; 32], [u8; 32]) {
    let mut proof = hmac(salted, b"Client Key");
    let stored_key: [u8; 32] = Sha256::digest(proof).into();
    let signature = hmac(&stored_key, exchange.as_bytes());
    proof.iter_mut().zip(signature).for_each(|(p, s)| *p ^= s);
    let server_key = hmac(salted, b"Server Key");
    (proof, hmac(&server_key, exchange.as_bytes()))
}

/// The server of these tests computes what RFC 7677 (section 3) gives.
#[test]
fn the_scripted_scram_is_that_of_the_standard() {
    let nonce = "rOprNGfwEbeRWgbNEkqO";
    let both = format!("{nonce}%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0");
    let salt = "W22ZaJ0SNY7soEsUEjb6gQ==";
    let exchange = format!("n=user,r={nonce},r={both},s={salt},i=4096,c=biws,r={both}");
    let salted = salted_password(b"pencil", &BASE64.decode(salt).unwrap(), 4096);
    let (proof, signature) = proofs(&salted, &exchange);
    let expected = "dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=";
    assert_eq!(BASE64.encode(proof), expected);
    let expected = "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=";
    assert_eq!(BASE64.encode(signature), expected);
}

// ── What a server says ──────────────────────────────────────────────────────

pub fn be(value: i32) -> [u8; 4] {
    value.to_be_bytes()
}

pub fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let len = i32::try_from(body.len() + 4).unwrap();
    [&[tag][..], &be(len), body].concat()
}

/// An authentication request.
pub fn request(code: i32, body: &[u8]) -> Vec<u8> {
    message(b'R', &[&be(code)[..], body].concat())
}

pub fn authentication_ok() -> Vec<u8> {
    request(0, &[])
}

pub fn parameter(name: &str, value: &str) -> Vec<u8> {
    message(b'S', format!("{name}\0{value}\0").as_bytes())
}

/// The process and the secret of every scripted session.
pub const KEY: (i32, i32) = (4_711, 0x5EC_2E7);

pub fn ready(status: u8) -> Vec<u8> {
    message(b'Z', &[status])
}

/// What a server reports, right for this client.
pub const REPORTED: [(&str, &str); 7] = [
    ("server_version", "17.4 (scripted)"),
    ("client_encoding", "UTF8"),
    ("server_encoding", "UTF8"),
    ("TimeZone", "UTC"),
    ("integer_datetimes", "on"),
    ("standard_conforming_strings", "on"),
    ("DateStyle", "ISO, MDY"),
];

/// What follows `AuthenticationOk`.
pub fn session() -> Vec<u8> {
    let mut out = Vec::new();
    for (name, value) in REPORTED {
        out.extend(parameter(name, value));
    }
    out.extend(message(b'K', &[be(KEY.0), be(KEY.1)].concat()));
    out.extend(ready(b'I'));
    out
}

/// A login without a password, to the first `ReadyForQuery`.
pub fn greeting() -> Vec<u8> {
    [authentication_ok(), session()].concat()
}

/// An `ErrorResponse` (or, as type `N`, a notice).
pub fn error(tag: u8, severity: &str, code: &str, text: &str) -> Vec<u8> {
    let fields = format!("S{severity}\0V{severity}\0C{code}\0M{text}\0\0");
    message(tag, fields.as_bytes())
}

pub fn parsed() -> Vec<u8> {
    message(b'1', &[])
}

pub fn bound() -> Vec<u8> {
    message(b'2', &[])
}

pub fn no_data() -> Vec<u8> {
    message(b'n', &[])
}

pub fn complete(tag: &str) -> Vec<u8> {
    message(b'C', format!("{tag}\0").as_bytes())
}

/// A `RowDescription` of columns with these names and types.
pub fn described(columns: &[(&str, u32)]) -> Vec<u8> {
    let mut body = u16::try_from(columns.len()).unwrap().to_be_bytes().to_vec();
    for (name, ty) in columns {
        body.extend(format!("{name}\0").as_bytes());
        body.extend(be(0));
        body.extend([0, 0]);
        body.extend(ty.to_be_bytes());
        body.extend([0xFF, 0xFF]);
        body.extend(be(-1));
        body.extend([0, 1]);
    }
    message(b'T', &body)
}

pub fn row(values: &[Option<&[u8]>]) -> Vec<u8> {
    let mut body = u16::try_from(values.len()).unwrap().to_be_bytes().to_vec();
    for value in values {
        match value {
            None => body.extend(be(-1)),
            Some(bytes) => {
                body.extend(be(i32::try_from(bytes.len()).unwrap()));
                body.extend_from_slice(bytes);
            }
        }
    }
    message(b'D', &body)
}

/// The answer to a control statement (`BEGIN` and the like).
pub fn control(tag: &str) -> Vec<u8> {
    [parsed(), bound(), complete(tag)].concat()
}

/// The answer to a statement that returns these `bigint`s.
pub fn select(values: &[i64]) -> Vec<u8> {
    let mut out = [parsed(), bound(), described(&[("n", 20)])].concat();
    for value in values {
        out.extend(row(&[Some(&value.to_be_bytes())]));
    }
    out.extend(complete(&format!("SELECT {}", values.len())));
    out
}

/// The answer to a statement that returns no rows.
pub fn command(tag: &str) -> Vec<u8> {
    [parsed(), bound(), no_data(), complete(tag)].concat()
}

// ── TLS ─────────────────────────────────────────────────────────────────────

pub type TlsStream = rustls::StreamOwned<rustls::ServerConnection, TcpStream>;

impl Peer<TcpStream> {
    /// Reads the request for TLS.
    pub fn tls_request(&mut self) {
        assert_eq!(self.untyped(), [4, 210, 22, 47], "an SSLRequest");
    }

    /// Agrees to TLS and goes on over it with this certificate. The
    /// handshake runs with the script's first read or write.
    pub fn over_tls(mut self, config: Arc<rustls::ServerConfig>) -> Peer<TlsStream> {
        self.tls_request();
        self.send(b"S");
        let connection = rustls::ServerConnection::new(config).unwrap();
        Peer {
            stream: rustls::StreamOwned::new(connection, self.stream),
        }
    }
}
