//! Connections: settings, opening, TLS, authentication, framing, and one
//! connection that carries flights. Owned by T-PG-02 (Connections, TLS and
//! the binary codecs).
//!
//! | Piece | Types |
//! |---|---|
//! | `database.url` (§25.2) | [`Settings`], [`Address`], [`Tls`] |
//! | Opening | [`Connector`], [`ConnectError`] |
//! | A connection | [`Conn`]: [`Conn::run`] for one flight, [`Conn::send`] and [`Conn::reply`] for several |
//! | Prepared statements | [`Plans`] chooses a [`Plan`] for each statement of a flight |
//! | Other messages | [`Conn::request`], [`Conn::message`], [`Message`] |
//! | Cancelling | [`BackendKey`], [`Peer`], [`Connector::dial`] |
//! | The server (§17.9(2)) | [`Conn::inspect_server`], [`ServerInfo`], [`Missing`] |
//!
//! # Safety on the way
//!
//! - **TLS.** Over TCP a connection is TLS with the certificate chain and the
//!   host name verified, unless the URL says `sslmode=disable`. There is no
//!   mode between, and nothing falls back. The name must be among the
//!   certificate's subject alternative names; a common name does not count.
//!   A certificate that is its own authority and says so (`CA:TRUE`, what
//!   `openssl req -x509` makes) is refused as a server's, even when
//!   `sslrootcert` names it.
//! - **Bytes before the handshake** end the opening (CVE-2021-23222).
//! - **Passwords.** SCRAM-SHA-256 is answered on any connection. A server that
//!   asks for a cleartext or MD5 password gets one only over verified TLS or
//!   a Unix socket: elsewhere whoever listens could use it. `AuthenticationOk`
//!   is not believed in the middle of SCRAM: the server must first prove, by
//!   its signature, that it knows the password.
//! - **No channel binding.** The client says so to the server. SCRAM alone
//!   then does not notice someone who holds a certificate that verifies for
//!   the host and passes the messages on; the verified certificate is the
//!   protection.
//! - **What a server can make the client spend** is bounded: time by the
//!   deadline of the opening, hashing by [`MAX_SCRAM_ITERATIONS`], memory by
//!   what has arrived, never by a length that was announced.
//! - No error and no [`Debug`](std::fmt::Debug) form has the password or the URL.
//!
//! # The session
//!
//! The startup message asks for `client_encoding` UTF8 and `TimeZone` UTC
//! (§17.8(6)) and nothing else that a server or pooler could not know; the
//! constant beside the code gives the rule for each. When the session is
//! open, what the server reports is checked ([`Conn::check_session`]):
//! `client_encoding`, `server_encoding`, `TimeZone`, `integer_datetimes` and
//! `standard_conforming_strings`. The format of dates, intervals and floating
//! point numbers as text is not set, because values cross in binary; a
//! statement that converts one to text gets the server's setting.
//!
//! A pooler such as PgBouncer keeps the two settings for each client and
//! refuses a startup setting it does not know (`unsupported startup
//! parameter`). So these two, and `application_name`, are the ones that pass.
//! Behind a pooler that shares server sessions between clients (transaction
//! pooling) what the server keeps for a session, a prepared statement
//! included, belongs to no one client.
//!
//! # A flight on the wire
//!
//! [`Conn::send`] appends a flight's messages to one buffer and
//! [`Conn::reply`] gives that buffer to the socket in one write, then reads
//! up to the flight's `ReadyForQuery`. The invariants:
//!
//! - **All progress is in the values**, [`Conn`] and [`Pending`], none in a
//!   future. A future of [`Conn::reply`] or [`Conn::message`] can be dropped
//!   at any point and another one goes on from there. [`Conn::run`] is the
//!   exception, on purpose: it holds the `Pending` itself, so when it is
//!   dropped nobody can read the rest, and the connection is closed.
//! - **Reading and writing go on together**, so a flight larger than the
//!   socket's buffers cannot lock up with a server that is sending.
//! - **Broken is for ever.** Once [`Conn::status`] is
//!   [`TxStatus::Broken`] the socket is closed, and every flight sent or
//!   awaited afterwards is answered at once.
//! - **Doubt** follows the rule of [`Failure`](crate::api::Failure). The
//!   bytes that the socket accepted are counted: a flight of which not one
//!   was accepted was never sent, whatever failed. Before the first write on
//!   a connection that awaits nothing, what the server has already sent is
//!   read; so a connection that the server ended while it was idle (a
//!   restart, a timeout) answers "never sent", and the flight can go to
//!   another connection. That look costs no system call when nothing is
//!   there. It sees what the runtime's I/O driver has noticed by then, so it
//!   can miss an end that has only just come; the flight is then in doubt.
//! - **A reply that does not fit the flight** (an answer out of its order, a
//!   row of the wrong width, an unknown message) closes the connection: the
//!   place in the stream is lost, and guessing could give one turn the rows
//!   of another. A result too large to hold does the same, and so does a
//!   `COPY` to or from the client, whose messages a flight has no place for.
//! - Notices, and notifications that arrive while a flight is awaited, are
//!   dropped. A connection that listens reads with [`Conn::message`].
//!
//! A flight allocates for its results: the columns of a result that was
//! described, one buffer and one table for each result's values, and the
//! list of results. Encoding does not allocate once the buffer has grown,
//! nor does the state of a flight of up to four steps.
//!
//! # How the pool uses it (T-PG-03)
//!
//! *A lease that stops at its deadline* keeps the `Pending` outside the
//! future it stops, has the statement cancelled over a second connection, and
//! goes on reading the same reply to its end:
//!
//! ```no_run
//! # use std::time::Duration;
//! # use ryo_pg::api::{Deadline, Flight, FlightReply};
//! # use ryo_pg::conn::{Conn, Connector, Unprepared};
//! # use tokio::io::{AsyncReadExt, AsyncWriteExt};
//! async fn send(
//!     connector: &Connector,
//!     conn: &mut Conn,
//!     flight: &Flight,
//!     deadline: std::time::Instant,
//!     grace: Duration,
//! ) -> FlightReply {
//!     let mut pending = conn.send(flight, &mut Unprepared);
//!     let at = tokio::time::Instant::from_std(deadline);
//!     if let Ok(reply) = tokio::time::timeout_at(at, conn.reply(&mut pending)).await {
//!         return reply;
//!     }
//!     // The connection still knows its place in the reply.
//!     let cancel = async {
//!         let Some(key) = conn.backend_key() else { return };
//!         let limit = Deadline::after(std::time::Instant::now(), grace);
//!         if let Ok(mut channel) = connector.dial(conn.peer(), limit).await {
//!             let _ = channel.write_all(&key.cancel_request()).await;
//!             let _ = channel.flush().await;
//!             // The server closes this connection once it has passed the
//!             // request on; a later flight cannot be hit by it then.
//!             let _ = channel.read(&mut [0]).await;
//!         }
//!     };
//!     let _ = tokio::time::timeout(grace, cancel).await;
//!     match tokio::time::timeout(grace, conn.reply(&mut pending)).await {
//!         // Cancelled, or finished before the request arrived.
//!         Ok(reply) => reply,
//!         // Silence: the connection is closed, and the reply says in doubt.
//!         Err(_) => {
//!             conn.close_now("the server did not answer after a cancel request");
//!             conn.reply(&mut pending).await
//!         }
//!     }
//! }
//! ```
//!
//! *The shared lane* keeps a queue of `Pending`s, and one task that does
//! whichever comes first: append another statement with [`Conn::send`], or
//! finish the front of the queue with [`Conn::reply`], which also writes what
//! was appended. Replies come in the order of the flights.
//!
//! *The cache of prepared statements* is a [`Plans`]: for a statement it has
//! not seen it gives [`Plan::prepare`] with a fresh [`StatementName`], for
//! one it has, [`Plan::prepared`] with the columns of an earlier result. After
//! the reply, [`Pending::statements_prepared`] says which of the new names
//! the server has.
//!
//! *Returning a connection*: [`Conn::check_session`] says whether a holder
//! changed what the rules rely on, as far as the server reports it.
//!
//! # How the four services use it (T-PG-04)
//!
//! - **Describe**: [`Conn::request`] with `Parse` and `Describe` of the
//!   statement, then [`Conn::message`] until [`Message::Ready`].
//! - **Errors**: [`ServerFields::to_error`] makes every
//!   [`DbError`]; [`ServerFields::get`] gives any other field, such as the
//!   position in the statement.
//! - **Cancel**: [`Conn::backend_key`], [`Conn::peer`] and
//!   [`Connector::dial`], as above. The request goes over TLS when the
//!   connection does.
//! - **Listen**: a connection of its own, [`Conn::run`] for the `LISTEN`,
//!   then [`Conn::message`], which waits as long as it takes and reports the
//!   loss of the connection.
//!
//! # Alternatives rejected
//!
//! - **A task for each connection, fed by a channel** (`tokio-postgres`): a
//!   hop between tasks for each flight, and state that a dropped caller
//!   cannot see. Here the caller that waits does the reading.
//! - **Futures that must not be dropped**, or that repair the connection when
//!   they are: the state in `Pending` makes both needless.
//! - **Write everything, then read**: it can lock up; see above.
//! - **Falling back** from TLS (`prefer`, `allow`), and **TLS without
//!   verification**: whoever sits between can choose no encryption, or
//!   present any certificate.
//! - **Direct TLS** without the `SSLRequest`: version 17 has it, the oldest
//!   supported version does not.
//! - **TLS session resumption**: PostgreSQL issues no tickets, and without it
//!   each connection verifies the certificate.
//! - **A root certificate crate**: the trust is the system's or the user's to
//!   decide, and a copy inside the program ages.
//! - **Reading `PG*` variables or a password file**: `database.url` is the one
//!   place (§25.2).
//! - **The length limit as an allocation size**: a peer could make the client
//!   reserve a gigabyte with five bytes.
//! - **A fixed list of names for `Plan`** or names as text: a number cannot
//!   carry anything into the protocol, and the pool counts anyway.
//! - **`Conn` generic over its stream**: every user would carry the
//!   parameter; the kinds of stream are three and known ([`Channel`]).

mod auth;
mod channel;
mod connector;
mod error;
mod flight;
mod message;
mod session;
mod settings;
mod tls;
mod user;
mod wire;

use std::borrow::Borrow;
use std::fmt;
use std::future::poll_fn;
use std::io;
use std::task::{Context, Poll, ready};

use bytes::BytesMut;
use postgres_protocol::message::frontend;

pub use auth::MAX_SCRAM_ITERATIONS;
pub use channel::{Channel, Peer, Traffic};
pub use connector::Connector;
pub use error::{CertificateFault, ConnectError, SettingMismatch, Stage, TrustError, TrustSource};
pub use flight::{Pending, Plan, Plans, StatementName, Unprepared};
pub use message::{Message, ParameterTypes, RowDescription, ServerFields};
pub use session::{MIN_SERVER_VERSION, Missing, ServerInfo};
pub use settings::{
    Address, DEFAULT_CONNECT_TIMEOUT, DEFAULT_PORT, MAX_CONNECT_TIMEOUT_SECS, Settings,
    SettingsError, Tls, UrlPart,
};

use crate::api::{DbError, ErrorKind, Flight, FlightReply, TxStatus};
use auth::Session;
use flight::{Progress, Steps};
use session::Reported;
use wire::Wire;

/// What identifies a session to a cancel request.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BackendKey {
    process_id: i32,
    secret_key: i32,
}

impl BackendKey {
    /// The server process of the session (`pg_backend_pid()`).
    pub fn process_id(&self) -> i32 {
        self.process_id
    }

    /// The cancel request for the session: the whole of what is sent on a
    /// connection of its own ([`Connector::dial`]), which the server then
    /// closes without an answer. It stops whatever the session is running
    /// when it arrives.
    pub fn cancel_request(&self) -> Vec<u8> {
        let mut request = BytesMut::new();
        frontend::cancel_request(self.process_id, self.secret_key, &mut request);
        request.to_vec()
    }
}

/// Shows the process, not the secret: with it anyone who reaches the server
/// can cancel the session's statements.
impl fmt::Debug for BackendKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackendKey")
            .field("process_id", &self.process_id)
            .finish_non_exhaustive()
    }
}

/// An open connection: one session of the server.
///
/// Made by [`Connector::connect`]. The module documentation gives the
/// invariants. Dropping it closes the socket; the server then rolls back an
/// open transaction. [`Conn::close`] says goodbye first.
pub struct Conn {
    wire: Wire,
    peer: Peer,
    tls: bool,
    key: Option<BackendKey>,
    reported: Reported,
    status: TxStatus,
    /// Why the status is `Broken`.
    lost: Option<DbError>,
    /// `Sync`s appended.
    asked: u64,
    /// `ReadyForQuery`s read: also the number of the reply that comes next.
    answered: u64,
}

impl Conn {
    fn new(mut wire: Wire, peer: Peer, session: Session) -> Conn {
        wire.session_open();
        Conn {
            tls: wire.is_tls(),
            wire,
            peer,
            key: session.key,
            reported: session.reported,
            status: TxStatus::Idle,
            lost: None,
            asked: 0,
            answered: 0,
        }
    }

    /// The transaction status: what the last `ReadyForQuery` said, or
    /// [`TxStatus::Broken`] once the connection is closed.
    pub fn status(&self) -> TxStatus {
        self.status
    }

    /// Whether the connection is closed. It never opens again.
    pub fn is_broken(&self) -> bool {
        self.status == TxStatus::Broken
    }

    /// Why the connection is closed, if it is.
    pub fn lost(&self) -> Option<&DbError> {
        self.lost.as_ref()
    }

    /// The number of replies still to be read, one for each flight or
    /// request sent.
    pub fn replies_awaited(&self) -> u64 {
        self.asked - self.answered
    }

    /// The session's key for a cancel request. `None` only behind a pooler
    /// that gives none.
    pub fn backend_key(&self) -> Option<BackendKey> {
        self.key
    }

    /// The address the connection was made to.
    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    /// Whether the connection is encrypted (and so verified).
    pub fn is_tls(&self) -> bool {
        self.tls
    }

    /// What the socket has carried since it was opened.
    pub fn traffic(&self) -> Traffic {
        self.wire.traffic()
    }

    /// The server's version as it reports it, for example `17.4`.
    pub fn server_version(&self) -> Option<&str> {
        self.reported.get("server_version")
    }

    /// Compares what the server last reported about the session with what
    /// the rules rely on (see the module documentation). It was right when
    /// the connection was opened; a statement (`SET TimeZone`) may have
    /// changed it since. Reads only what is already known.
    pub fn check_session(&self) -> Result<(), SettingMismatch> {
        self.reported.check()
    }

    /// Asks the server for its version and its ICU library: the check of
    /// §17.9(2), for the start of the process. [`ServerInfo::missing`] names
    /// what the server lacks.
    ///
    /// The test for ICU rests on `pg_collation_actual_version`, which asks
    /// the library itself about a collation and gives null in a server built
    /// without ICU. That collations of ICU are listed proves nothing: since
    /// version 16 one is listed in every build.
    pub async fn inspect_server(&mut self) -> Result<ServerInfo, DbError> {
        session::inspect(self).await
    }

    /// Sends a flight, each statement parsed for this one run, and reads its
    /// reply.
    ///
    /// If the future is dropped before it completes, the connection is
    /// closed: the flight may or may not have run. Use [`Conn::send`] and
    /// [`Conn::reply`] to stop waiting without that. A flight before this one
    /// whose reply was not read closes the connection too.
    pub async fn run(&mut self, flight: &Flight) -> FlightReply {
        struct Abandoned<'a>(&'a mut Conn);
        impl Drop for Abandoned<'_> {
            fn drop(&mut self) {
                self.0
                    .close_now("a flight was given up while its reply was awaited");
            }
        }
        let guard = Abandoned(self);
        let mut pending = guard.0.send(flight, &mut Unprepared);
        let reply = guard.0.reply(&mut pending).await;
        std::mem::forget(guard);
        reply
    }

    /// Appends a flight to what is to be written; `plans` chooses how each
    /// statement is sent. Nothing is written until a reply or a message is
    /// awaited. Flights sent one after another are
    /// answered in that order; each ends with its own `Sync` and fails or
    /// commits by itself.
    ///
    /// On a broken connection nothing is appended, and the reply is a flight
    /// that was never sent.
    pub fn send<F: Borrow<Flight>>(&mut self, flight: F, plans: &mut impl Plans) -> Pending<F> {
        if self.lost.is_none() && self.replies_awaited() == 0 {
            self.wire.look_first();
        }
        let mark = self.wire.mark();
        let number = self.asked;
        let expected = if self.lost.is_some() {
            Ok(Steps::new())
        } else {
            self.asked += 1;
            flight::encode(flight.borrow(), plans, self.wire.out())
        };
        let expected = expected.unwrap_or_else(|reason| {
            // `Flight` and `Statement` have checked all that the encoder
            // checks, so this is a mistake in one of them. What it appended
            // so far goes with the connection.
            self.close_now(&format!("a flight could not be encoded: {reason}"));
            Steps::new()
        });
        Pending::new(flight, number, mark, expected)
    }

    /// Reads the reply to a flight, writing meanwhile what is still to be
    /// written. The future can be dropped and the call repeated.
    ///
    /// Replies are read in the order of the flights: awaiting one while an
    /// earlier one has not been read, or a second time, closes the
    /// connection, because the messages at hand belong to another flight.
    pub async fn reply<F: Borrow<Flight>>(&mut self, pending: &mut Pending<F>) -> FlightReply {
        poll_fn(|cx| self.poll_reply(cx, pending)).await
    }

    /// [`Conn::reply`] as a poll, for a task that does several things at
    /// once.
    pub fn poll_reply<F: Borrow<Flight>>(
        &mut self,
        cx: &mut Context<'_>,
        pending: &mut Pending<F>,
    ) -> Poll<FlightReply> {
        if self.lost.is_none() && pending.number != self.answered {
            self.close_now("a reply was awaited out of its order");
        }
        if let Some(error) = &self.lost {
            return Poll::Ready(pending.lost(error.clone(), self.wire.reached(pending.mark)));
        }
        if pending.implicit.is_none() {
            // The status before this flight: every reply before it was read.
            let idle = self.status == TxStatus::Idle;
            pending.implicit = Some(idle && pending.flight().may_commit_at_sync());
        }
        loop {
            let message = match ready!(self.poll_front(cx)) {
                Ok(message) => message,
                Err(error) => return Poll::Ready(self.lose(pending, error)),
            };
            match pending.take(message) {
                Progress::More => {}
                Progress::Lost(error) => return Poll::Ready(self.lose(pending, error)),
                Progress::Done(status) => {
                    let reply = pending.done(status);
                    if reply.status() == TxStatus::Broken {
                        self.close_now("a reply could not be put together");
                    }
                    return Poll::Ready(reply);
                }
            }
        }
    }

    /// Appends messages of the extended protocol that `encode` writes, then a
    /// `Sync`. Their answers are read with [`Conn::message`], up to and
    /// including [`Message::Ready`]. For what is no flight, such as the
    /// description of a statement.
    ///
    /// If `encode` fails, nothing is appended. Nor is it on a broken
    /// connection, where [`Conn::message`] then gives the reason.
    pub fn request(
        &mut self,
        encode: impl FnOnce(&mut BytesMut) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.lost.is_some() {
            return Ok(());
        }
        if self.replies_awaited() == 0 {
            self.wire.look_first();
        }
        let out = self.wire.out();
        let start = out.len();
        if let Err(error) = encode(out) {
            out.truncate(start);
            return Err(error);
        }
        frontend::sync(out);
        self.asked += 1;
        Ok(())
    }

    /// The next message of the server, whatever it is; waits for one as long
    /// as it takes, also when no reply is awaited. The future can be dropped
    /// without losing a message.
    ///
    /// The error is a [`ConnectionLost`](ErrorKind::ConnectionLost), and the
    /// connection is then closed; an error the server reports that leaves the
    /// session open is a [`Message::Error`].
    pub async fn message(&mut self) -> Result<Message<'_>, DbError> {
        if let Some(error) = &self.lost {
            return Err(error.clone());
        }
        let outcome = poll_fn(|cx| self.poll_front(cx).map(|front| front.map(|_| ()))).await;
        let outcome = outcome.and_then(|()| {
            let (tag, body) = self.wire.front();
            match Message::parse(tag, body)? {
                Message::Error(fields) => {
                    let error = fields.to_error();
                    match error.kind() {
                        ErrorKind::ConnectionLost => Err(error),
                        _ => Ok(()),
                    }
                }
                _ => Ok(()),
            }
        });
        if let Err(error) = outcome {
            self.break_off(error.clone());
            return Err(error);
        }
        let (tag, body) = self.wire.front();
        Ok(Message::parse(tag, body)?)
    }

    /// The next message, with what it says about the connection noted.
    fn poll_front(&mut self, cx: &mut Context<'_>) -> Poll<Result<Message<'_>, DbError>> {
        if let Err(error) = ready!(self.wire.poll_message(cx)) {
            return Poll::Ready(Err(error.into()));
        }
        let (tag, body) = self.wire.front();
        let message = Message::parse(tag, body)?;
        match message {
            Message::ParameterStatus { name, value } => self.reported.set(name, value),
            Message::Ready(status) => {
                if self.answered == self.asked {
                    let error = "protocol violation: ReadyForQuery that nothing asked for";
                    return Poll::Ready(Err(DbError::connection_lost(error)));
                }
                self.answered += 1;
                self.status = status;
            }
            _ => {}
        }
        Poll::Ready(Ok(message))
    }

    /// The connection is lost while `pending` is read.
    fn lose<F: Borrow<Flight>>(&mut self, pending: &mut Pending<F>, error: DbError) -> FlightReply {
        let reached = self.wire.reached(pending.mark);
        self.break_off(error.clone());
        pending.lost(error, reached)
    }

    /// Closes the socket at once, without a word to the server, and makes the
    /// connection broken; flights awaited then fail with `reason`. The
    /// server notices when it next reads or writes; to stop a statement that
    /// is running, send a cancel request as well.
    pub fn close_now(&mut self, reason: &str) {
        self.break_off(DbError::connection_lost(reason));
    }

    fn break_off(&mut self, error: DbError) {
        self.wire.close();
        self.status = TxStatus::Broken;
        self.lost.get_or_insert(error);
    }

    /// Ends the session: tells the server and closes the socket. For a
    /// connection that awaits no reply; otherwise it is closed at once.
    /// Waits only for the socket to take a few bytes.
    pub async fn close(mut self) {
        if self.lost.is_none() && self.replies_awaited() == 0 {
            frontend::terminate(self.wire.out());
            poll_fn(|cx| self.wire.poll_end(cx)).await;
        }
    }
}

impl fmt::Debug for Conn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Conn")
            .field("peer", &self.peer)
            .field("tls", &self.tls)
            .field("status", &self.status)
            .field("backend_key", &self.key)
            .field("replies_awaited", &self.replies_awaited())
            .field("lost", &self.lost)
            .finish_non_exhaustive()
    }
}
