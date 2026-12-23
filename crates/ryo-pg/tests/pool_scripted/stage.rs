//! The server's side of a test.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::time::Duration;

use ryo_pg::conn::{Connector, Settings};
use ryo_pg::pool::{Limits, Pool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::server::{
    REPORTED, authentication_ok, be, bound, complete, described, error, message, no_data,
    parameter, parsed, ready, row,
};
use crate::soon;

pub struct Stage {
    /// `None` while nobody listens.
    listener: Option<TcpListener>,
    port: u16,
    next: i32,
}

/// Who has come.
pub enum Arrival {
    Session(Session),
    /// A cancel request for the session with this number.
    Cancel(Cancel),
}

/// A cancel request that the server has read and not finished: it has not
/// closed the connection that carried it.
pub struct Cancel {
    pub session: i32,
    stream: TcpStream,
}

impl Cancel {
    /// Closes the connection: the request was passed on.
    pub fn finish(self) {
        drop(self.stream);
    }
}

impl Stage {
    pub async fn open() -> Stage {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        Stage {
            listener: Some(listener),
            port,
            next: 1,
        }
    }

    pub fn pool(&self, size: u32, limits: Limits) -> Pool {
        let url = format!(
            "postgresql://ada@127.0.0.1:{}/app?sslmode=disable",
            self.port
        );
        let settings: Settings = url.parse().unwrap();
        let connector = Connector::new(settings).unwrap();
        Pool::new(connector, NonZeroU32::new(size).unwrap(), limits)
    }

    /// The server goes: connections are refused from now on.
    pub fn go_down(&mut self) {
        self.listener = None;
    }

    /// The server is back.
    pub async fn come_back(&mut self) {
        let listener = TcpListener::bind(("127.0.0.1", self.port)).await;
        self.listener = Some(listener.unwrap());
    }

    /// The next connection.
    pub async fn caller(&self) -> TcpStream {
        let listener = self.listener.as_ref().expect("the server is up");
        listener.accept().await.unwrap().0
    }

    /// The next connection, after its first message was read.
    pub async fn arrival(&mut self) -> Arrival {
        let stream = soon(self.caller()).await;
        let arrival = soon(meet(stream, self.next)).await;
        let arrival = arrival.expect("a first message");
        self.next += i32::from(matches!(arrival, Arrival::Session(_)));
        arrival
    }

    /// A connection that wants a session, and is not let in yet.
    pub async fn knock(&mut self) -> Session {
        match self.arrival().await {
            Arrival::Session(session) => session,
            Arrival::Cancel(cancel) => panic!("a cancel request for {}", cancel.session),
        }
    }

    /// A new session.
    pub async fn session(&mut self) -> Session {
        let mut session = self.knock().await;
        assert!(soon(session.let_in()).await, "the client has gone");
        session
    }

    pub async fn cancel(&mut self) -> Cancel {
        match self.arrival().await {
            Arrival::Cancel(cancel) => cancel,
            Arrival::Session(session) => panic!("session {}, not a request", session.number),
        }
    }

    /// Fails if anybody has come whom the test has not read.
    pub async fn nobody_else(&mut self) {
        let Some(listener) = &self.listener else {
            return;
        };
        let more =
            std::future::poll_fn(|cx| std::task::Poll::Ready(listener.poll_accept(cx).is_ready()));
        assert!(!more.await, "somebody came whom the test did not expect");
    }
}

/// Reads the first message of a connection. If it wants a session, that is
/// the one with this number. `None` if it goes without a word.
pub async fn meet(mut stream: TcpStream, number: i32) -> Option<Arrival> {
    stream.set_nodelay(true).unwrap();
    let body = untyped(&mut stream).await?;
    if body[..4] == [4, 210, 22, 46] {
        let session = i32::from_be_bytes(body[4..8].try_into().unwrap());
        assert_eq!(
            body[8..12],
            be(secret(session)),
            "the key of session {session}"
        );
        return Some(Arrival::Cancel(Cancel { session, stream }));
    }
    assert_eq!(body[..4], [0, 3, 0, 0], "protocol 3.0");
    Some(Arrival::Session(Session {
        number,
        stream,
        prepared: HashMap::new(),
        forgotten: HashMap::new(),
        portal: String::new(),
        status: b'I',
    }))
}

fn secret(session: i32) -> i32 {
    session ^ 0x5EC_2E7
}

/// One session, answered by the test.
pub struct Session {
    pub number: i32,
    stream: TcpStream,
    /// The texts of the prepared statements, by name; the unnamed one too.
    prepared: HashMap<String, String>,
    /// Those that it has lost.
    forgotten: HashMap<String, String>,
    portal: String,
    status: u8,
}

/// What came up to a `Sync`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    messages: Vec<Said>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Said {
    Parse(String),
    /// With whether the name was known, and the value if it is one `bigint`.
    Bind(bool, Option<i64>),
    Describe,
    Execute(String),
    Close(String),
}

impl Heard {
    /// The texts of the statements, control statements included.
    pub fn texts(&self) -> Vec<&str> {
        let texts = self.messages.iter().filter_map(|said| match said {
            Said::Execute(text) => Some(text.as_str()),
            _ => None,
        });
        texts.collect()
    }

    /// The names that are being prepared: not the unnamed one.
    pub fn names(&self) -> Vec<&str> {
        let names = self.messages.iter().filter_map(|said| match said {
            Said::Parse(name) if !name.is_empty() => Some(name.as_str()),
            _ => None,
        });
        names.collect()
    }

    /// Whether a statement is sent whole: parsed under no name.
    pub fn is_whole(&self) -> bool {
        self.messages.contains(&Said::Parse(String::new()))
    }

    /// Whether the columns of a result are asked for.
    pub fn is_described(&self) -> bool {
        self.messages.contains(&Said::Describe)
    }

    /// Whether a statement is run by a name that the server does not know.
    pub fn has_unknown(&self) -> bool {
        let mut binds = self.messages.iter();
        binds.any(|said| matches!(said, Said::Bind(false, _)))
    }

    /// The `bigint`s that statements are run with.
    pub fn numbers(&self) -> Vec<i64> {
        let numbers = self.messages.iter().filter_map(|said| match said {
            Said::Bind(_, number) => *number,
            _ => None,
        });
        numbers.collect()
    }

    /// The names that are being closed.
    pub fn closed(&self) -> Vec<&str> {
        let names = self.messages.iter().filter_map(|said| match said {
            Said::Close(name) => Some(name.as_str()),
            _ => None,
        });
        names.collect()
    }
}

/// How a statement ends.
pub enum End {
    /// With one row of one `bigint`.
    Row(i64),
    /// With one row of one text.
    Text(String),
    /// With this code.
    Error(&'static str),
    /// The same, before it ran: at the `Bind`.
    Refused(&'static str),
}

impl Session {
    /// Lets the client in and answers its first flight, which is empty: so it
    /// sees that the session is of use. Whether it was there for that.
    pub async fn let_in(&mut self) -> bool {
        let out = self.welcome();
        if !self.try_say(&out).await {
            return false;
        }
        let Some(heard) = self.heard().await else {
            return false;
        };
        assert_eq!(heard, Heard { messages: vec![] }, "an empty flight");
        self.try_say(&ready(b'I')).await
    }

    /// Lets the client in and ends the session, all in one write.
    pub async fn let_in_and_end(mut self, code: &str) {
        let mut out = self.welcome();
        out.extend(error(b'E', "FATAL", code, "the end"));
        self.try_say(&out).await;
        // A socket closed with something unread is reset, and the words that
        // went before can be lost with it.
        soon(self.heard()).await;
    }

    /// Lets the client in, and says nothing more.
    pub async fn let_in_silently(&mut self) {
        let out = self.welcome();
        self.say(&out).await;
    }

    fn welcome(&self) -> Vec<u8> {
        let mut out = authentication_ok();
        for (name, value) in REPORTED {
            out.extend(parameter(name, value));
        }
        let key = [be(self.number), be(secret(self.number))].concat();
        out.extend(message(b'K', &key));
        out.extend(ready(b'I'));
        out
    }

    /// Writes bytes as they are.
    pub async fn say(&mut self, bytes: &[u8]) {
        soon(self.stream.write_all(bytes)).await.unwrap();
    }

    /// Ends the session with a word of the server's.
    pub async fn fatal(mut self, code: &str) {
        self.say(&error(b'E', "FATAL", code, "the end")).await;
    }

    async fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut tag = [0];
        match self.stream.read(&mut tag).await {
            Ok(0) | Err(_) => None,
            Ok(_) => Some((tag[0], untyped(&mut self.stream).await?)),
        }
    }

    /// Writes bytes as they are, to a client that may have gone. Whether it
    /// had not.
    pub async fn try_say(&mut self, bytes: &[u8]) -> bool {
        self.stream.write_all(bytes).await.is_ok()
    }

    /// The session has lost everything it had prepared. (What it was is still
    /// known here: no name comes twice.)
    pub fn forget(&mut self) {
        self.forgotten.extend(self.prepared.drain());
    }

    /// Reads up to and including the next `Sync`; `None` if the client goes,
    /// with a goodbye or without.
    pub async fn heard(&mut self) -> Option<Heard> {
        let mut messages = Vec::new();
        loop {
            let (tag, body) = self.message().await?;
            let mut words = body.split(|byte| *byte == 0);
            let mut word = || String::from_utf8(words.next().unwrap().to_vec()).unwrap();
            messages.push(match tag {
                b'P' => {
                    let (name, text) = (word(), word());
                    self.prepared.insert(name.clone(), text);
                    Said::Parse(name)
                }
                b'B' => {
                    let (portal, name) = (word(), word());
                    let text = self.prepared.get(&name);
                    let was = text.or_else(|| self.forgotten.get(&name));
                    self.portal = was.cloned().unwrap_or_default();
                    // One format for all, one value of eight bytes.
                    let values = &body[portal.len() + name.len() + 2..];
                    let number = match values {
                        [0, 1, 0, 1, 0, 1, 0, 0, 0, 8, rest @ ..] => rest.first_chunk(),
                        _ => None,
                    };
                    let number = number.map(|number| i64::from_be_bytes(*number));
                    Said::Bind(text.is_some(), number)
                }
                b'D' => Said::Describe,
                b'E' => Said::Execute(self.portal.clone()),
                b'C' => {
                    let name = word();
                    assert_eq!(&name[..1], "S", "a statement is closed");
                    self.prepared.remove(&name[1..]);
                    Said::Close(name[1..].to_owned())
                }
                b'S' => return Some(Heard { messages }),
                b'X' => return None,
                other => panic!("the client sent {:?}", char::from(other)),
            });
        }
    }

    /// The next flight.
    pub async fn flight(&mut self) -> Heard {
        soon(self.heard()).await.expect("a flight, not the end")
    }

    /// The next flight, which must be of these texts.
    pub async fn expect(&mut self, texts: &[&str]) -> Heard {
        let heard = self.flight().await;
        assert_eq!(heard.texts(), texts, "to session {}", self.number);
        heard
    }

    /// Whether the client, given some time, has sent nothing that was not
    /// read.
    pub async fn is_silent(&self) -> bool {
        crate::settle().await;
        let mut byte = [0];
        let peeked = self.stream.peek(&mut byte);
        tokio::time::timeout(Duration::ZERO, peeked).await.is_err()
    }

    /// Reads until the client goes; whether it said goodbye.
    pub async fn gone(mut self) -> bool {
        match soon(self.message()).await {
            None => false,
            Some((b'X', _)) => true,
            Some((tag, _)) => panic!("the client sent {:?}", char::from(tag)),
        }
    }

    /// Answers a flight as a server would, with an end for each statement
    /// that is not a control statement.
    pub async fn answer(&mut self, heard: &Heard, ends: &[End]) {
        let bytes = self.reply(heard, ends);
        self.say(&bytes).await;
    }

    /// The bytes of that answer.
    pub fn reply(&mut self, heard: &Heard, ends: &[End]) -> Vec<u8> {
        let mut ends = ends.iter();
        let mut out = Vec::new();
        let mut messages = heard.messages.iter();
        while let Some(said) = messages.next() {
            let failed = match said {
                Said::Parse(_) => {
                    out.extend(parsed());
                    None
                }
                Said::Close(_) => {
                    out.extend(message(b'3', &[]));
                    None
                }
                Said::Describe => unreachable!("read with its `Bind`"),
                Said::Execute(_) => unreachable!("read with its `Bind`"),
                Said::Bind(known, _) => self.run(&mut messages, *known, &mut ends, &mut out),
            };
            if let Some(code) = failed {
                out.extend(error(b'E', "ERROR", code, "so the test wants it"));
                if self.status == b'T' {
                    self.status = b'E';
                }
                break;
            }
        }
        out.extend(ready(self.status));
        out
    }

    /// One statement from its `Bind` to its `Execute`; the code if it fails.
    fn run<'a>(
        &mut self,
        messages: &mut impl Iterator<Item = &'a Said>,
        known: bool,
        ends: &mut std::slice::Iter<'_, End>,
        out: &mut Vec<u8>,
    ) -> Option<&'static str> {
        let mut describe = false;
        let text = loop {
            match messages.next().expect("an `Execute`") {
                Said::Describe => describe = true,
                Said::Execute(text) => break text,
                other => panic!("{other:?} before the `Execute`"),
            }
        };
        if !known {
            return Some("26000");
        }
        let word = text.split(' ').next().unwrap();
        let status = match word {
            "BEGIN" => Some(b'T'),
            "COMMIT" | "ROLLBACK" => Some(b'I'),
            _ => None,
        };
        if let Some(status) = status {
            self.status = status;
            out.extend([bound(), complete(word)].concat());
            return None;
        }
        if text == "DISCARD ALL" {
            assert_eq!(self.status, b'I', "outside a transaction");
            self.prepared.clear();
            out.extend(bound());
            if describe {
                out.extend(no_data());
            }
            out.extend(complete(text));
            return None;
        }
        let end = ends.next().unwrap_or_else(|| panic!("no end for {text}"));
        match end {
            End::Refused(code) => Some(code),
            End::Error(code) => {
                out.extend(bound());
                Some(code)
            }
            End::Row(_) | End::Text(_) => {
                let (ty, value) = match end {
                    End::Text(text) => (25, text.as_bytes().to_vec()),
                    End::Row(value) => (20, value.to_be_bytes().to_vec()),
                    _ => unreachable!("one of the two"),
                };
                out.extend(bound());
                if describe {
                    out.extend(described(&[("n", ty)]));
                }
                out.extend(row(&[Some(&value)]));
                out.extend(complete("SELECT 1"));
                None
            }
        }
    }

    /// Reads one flight of one statement and answers it with a row.
    pub async fn serve(&mut self, text: &str, value: i64) {
        let heard = self.expect(&[text]).await;
        self.answer(&heard, &[End::Row(value)]).await;
    }

    /// Reads and answers what makes the session as new.
    pub async fn discard(&mut self) {
        let heard = self.expect(&["DISCARD ALL"]).await;
        self.answer(&heard, &[]).await;
    }
}

async fn untyped(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut len = [0; 4];
    stream.read_exact(&mut len).await.ok()?;
    let mut body = vec![0; u32::from_be_bytes(len) as usize - 4];
    stream.read_exact(&mut body).await.ok()?;
    Some(body)
}

/// The answer to a description of a statement without parameters and columns.
pub fn nothing_described() -> Vec<u8> {
    [parsed(), message(b't', &[0, 0]), no_data(), ready(b'I')].concat()
}
