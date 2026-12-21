//! A minimal connection loop on `postgres-protocol` (the side of SP-2 that
//! the spike chose), and the contract implemented over it.
//!
//! Test code only: no pool, no prepared-statement cache, no TLS, and no
//! cancel request when a deadline passes mid-flight (a deadline is honoured
//! only before sending) or when a `send` future is dropped (the lease is
//! then broken, and its connection is closed when the lease is dropped).
//! T-PG-02, T-PG-03 and T-PG-04 build the real client. The
//! frontend messages are encoded by `postgres-protocol`; backend messages
//! are parsed here, because that crate's parsed bodies are read through the
//! `fallible-iterator` trait, which the workspace does not depend on.

use std::io;
use std::sync::Arc;
use std::time::Instant;

use bytes::{Buf, BufMut, Bytes, BytesMut};
use postgres_protocol::IsNull;
use postgres_protocol::authentication::md5_hash;
use postgres_protocol::authentication::sasl::{ChannelBinding, SCRAM_SHA_256, ScramSha256};
use postgres_protocol::message::frontend;
use ryo_pg::api::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::net::{self, Counted, Log, Stream};

/// A backend message, parsed as far as the tests need.
#[derive(Debug)]
pub enum Msg {
    ParseComplete,
    BindComplete,
    NoData,
    EmptyQuery,
    ParamDesc(Vec<TypeOid>),
    RowDesc(Vec<Column>),
    /// The body of a `DataRow`, count included.
    DataRow(Bytes),
    Complete(String),
    Error(DbError),
    Notification {
        channel: String,
        payload: String,
    },
    Ready(u8),
    /// Notices, parameter status and anything else the tests ignore.
    Other,
}

pub struct Wire {
    io: Counted<Stream>,
    rbuf: BytesMut,
    pub wbuf: BytesMut,
    pub log: Log,
    pub pid: i32,
    /// The status of the last `ReadyForQuery` read, or `Broken` once the
    /// connection was lost.
    pub status: TxStatus,
}

impl Wire {
    /// Connects, authenticates (trust, password, MD5 or SCRAM-SHA-256) and
    /// waits for the first `ReadyForQuery`. The log starts empty after that.
    pub async fn connect(config: &tokio_postgres::Config) -> Result<Wire, String> {
        let log = Log::default();
        let stream = net::open(config)
            .await
            .map_err(|e| format!("connect: {e}"))?;
        let mut wire = Wire {
            io: Counted::new(stream, log.clone()),
            rbuf: BytesMut::with_capacity(8192),
            wbuf: BytesMut::with_capacity(8192),
            log,
            pid: 0,
            status: TxStatus::Idle,
        };
        // A URL that names no user means the user running the tests, as for
        // `tokio-postgres` (the other side of the spike) and libpq.
        let os_user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok();
        let user = config
            .get_user()
            .or(os_user.as_deref())
            .ok_or("the database URL names no user, and USER is not set")?;
        let database = config.get_dbname().unwrap_or(user);
        let password = config.get_password();
        let params = [
            ("user", user),
            ("database", database),
            ("application_name", "ryo-sp2"),
            ("client_encoding", "UTF8"),
            ("TimeZone", "UTC"),
        ];
        frontend::startup_message(params, &mut wire.wbuf).map_err(|e| e.to_string())?;
        wire.flush().await.map_err(|e| e.to_string())?;
        let need_password =
            || password.ok_or("the server asks for a password and the URL has none");
        let mut scram: Option<ScramSha256> = None;
        loop {
            let (tag, body) = wire.read_raw().await.map_err(|e| format!("startup: {e}"))?;
            match tag {
                b'R' => {
                    let code = i32::from_be_bytes(body[..4].try_into().unwrap());
                    let rest = &body[4..];
                    match code {
                        0 => continue,
                        3 => frontend::password_message(need_password()?, &mut wire.wbuf)
                            .map_err(|e| e.to_string())?,
                        5 => {
                            let salt: [u8; 4] = rest[..4].try_into().unwrap();
                            let hash = md5_hash(user.as_bytes(), need_password()?, salt);
                            frontend::password_message(hash.as_bytes(), &mut wire.wbuf)
                                .map_err(|e| e.to_string())?;
                        }
                        10 => {
                            let offers_scram = rest
                                .split(|b| *b == 0)
                                .any(|m| m == SCRAM_SHA_256.as_bytes());
                            if !offers_scram {
                                return Err(
                                    "the server offers no SASL mechanism this test knows".into()
                                );
                            }
                            let state =
                                ScramSha256::new(need_password()?, ChannelBinding::unrequested());
                            frontend::sasl_initial_response(
                                SCRAM_SHA_256,
                                state.message(),
                                &mut wire.wbuf,
                            )
                            .map_err(|e| e.to_string())?;
                            scram = Some(state);
                        }
                        11 => {
                            let state = scram.as_mut().ok_or("SASL continue without SASL")?;
                            state.update(rest).map_err(|e| e.to_string())?;
                            frontend::sasl_response(state.message(), &mut wire.wbuf)
                                .map_err(|e| e.to_string())?;
                        }
                        12 => {
                            let state = scram.as_mut().ok_or("SASL final without SASL")?;
                            state.finish(rest).map_err(|e| e.to_string())?;
                            continue;
                        }
                        other => return Err(format!("unsupported authentication request {other}")),
                    }
                    wire.flush().await.map_err(|e| e.to_string())?;
                }
                b'K' => wire.pid = i32::from_be_bytes(body[..4].try_into().unwrap()),
                b'E' => return Err(format!("startup refused: {}", parse_error(&body))),
                b'Z' => break,
                _ => {}
            }
        }
        wire.log.clear();
        Ok(wire)
    }

    /// Writes the whole write buffer.
    pub async fn flush(&mut self) -> io::Result<()> {
        let bytes = self.wbuf.split();
        self.io.write_all(&bytes).await?;
        self.io.flush().await
    }

    async fn read_raw(&mut self) -> io::Result<(u8, Bytes)> {
        loop {
            if self.rbuf.len() >= 5 {
                let len = u32::from_be_bytes(self.rbuf[1..5].try_into().unwrap()) as usize;
                if len < 4 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "bad message length",
                    ));
                }
                if self.rbuf.len() > len {
                    let mut frame = self.rbuf.split_to(1 + len);
                    let tag = frame[0];
                    frame.advance(5);
                    return Ok((tag, frame.freeze()));
                }
            }
            if self.io.read_buf(&mut self.rbuf).await? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the server closed the connection",
                ));
            }
        }
    }

    /// The next backend message.
    pub async fn recv(&mut self) -> io::Result<Msg> {
        let (tag, body) = self.read_raw().await?;
        Ok(match tag {
            b'1' => Msg::ParseComplete,
            b'2' => Msg::BindComplete,
            b'n' => Msg::NoData,
            b'I' => Msg::EmptyQuery,
            b't' => {
                let count = u16::from_be_bytes(body[..2].try_into().unwrap()) as usize;
                Msg::ParamDesc(
                    (0..count)
                        .map(|i| {
                            TypeOid(u32::from_be_bytes(
                                body[2 + 4 * i..6 + 4 * i].try_into().unwrap(),
                            ))
                        })
                        .collect(),
                )
            }
            b'T' => Msg::RowDesc(parse_row_description(&body)),
            b'D' => Msg::DataRow(body),
            b'C' => Msg::Complete(cstr(&body).0.to_owned()),
            b'E' => Msg::Error(parse_error(&body)),
            b'A' => {
                let (channel, rest) = cstr(&body[4..]);
                let (payload, _) = cstr(rest);
                Msg::Notification {
                    channel: channel.to_owned(),
                    payload: payload.to_owned(),
                }
            }
            b'Z' => {
                if let Some(status) = TxStatus::from_ready_for_query(body[0]) {
                    self.status = status;
                }
                Msg::Ready(body[0])
            }
            _ => Msg::Other,
        })
    }

    /// Every message up to and including the next `ReadyForQuery`.
    pub async fn until_ready(&mut self) -> io::Result<Vec<Msg>> {
        let mut out = Vec::new();
        loop {
            let msg = self.recv().await?;
            let ready = matches!(msg, Msg::Ready(_));
            out.push(msg);
            if ready {
                return Ok(out);
            }
        }
    }

    /// Runs `sql` (one or more statements, no parameters) with the simple
    /// query protocol, for test setup.
    pub async fn simple(&mut self, sql: &str) -> Result<Vec<Msg>, DbError> {
        frontend::query(sql, &mut self.wbuf).unwrap();
        self.flush()
            .await
            .map_err(|e| DbError::connection_lost(e.to_string()))?;
        let messages = self
            .until_ready()
            .await
            .map_err(|e| DbError::connection_lost(e.to_string()))?;
        match messages.iter().find_map(|m| match m {
            Msg::Error(e) => Some(e.clone()),
            _ => None,
        }) {
            Some(error) => Err(error),
            None => Ok(messages),
        }
    }

    /// Sends a flight as the contract says: every step as one statement of
    /// the extended protocol, one `Sync`, one write; then reads the reply.
    pub async fn flight(&mut self, flight: &Flight) -> FlightReply {
        let implicit = self.runs_implicitly(flight);
        encode_flight(&mut self.wbuf, flight);
        if let Err(e) = self.flush().await {
            // This loop does not track how much of the flight reached the
            // socket before the write failed, so it cannot claim that none
            // did (`FlightReply::not_sent`): the loss is at step 0, in doubt.
            let error = DbError::connection_lost(e.to_string());
            return self.lost(flight, Vec::new(), None, 0, error, implicit);
        }
        self.read_reply(flight).await
    }

    /// Whether `flight`, sent now, runs as an implicit transaction that
    /// commits at its `Sync`. For a flight pipelined behind others, call it
    /// when the reply before it has been read.
    fn runs_implicitly(&self, flight: &Flight) -> bool {
        self.status == TxStatus::Idle && flight.may_commit_at_sync()
    }

    /// The reply when the connection is lost after `results`, at `step`
    /// (`flight.len()` once every step was answered), by the rule of
    /// `Failure`: an error the server reported first is kept, not in doubt;
    /// otherwise the unanswered steps are in doubt, and after every step
    /// only an implicit transaction's commit is.
    fn lost(
        &mut self,
        flight: &Flight,
        results: Vec<StatementResult>,
        earlier: Option<Failure>,
        step: usize,
        error: DbError,
        implicit: bool,
    ) -> FlightReply {
        self.status = TxStatus::Broken;
        let failure = match earlier {
            Some(failure) => failure,
            None if step < flight.len() || implicit => Failure::in_doubt(step, error),
            None => Failure::new(step, error),
        };
        reply(flight, results, Some(failure), TxStatus::Broken)
    }

    /// Reads the reply to `flight` up to its `ReadyForQuery`.
    pub async fn read_reply(&mut self, flight: &Flight) -> FlightReply {
        let implicit = self.runs_implicitly(flight);
        #[derive(PartialEq)]
        enum Kind {
            Execute,
            Commit,
            Other,
        }
        let kinds: Vec<Kind> = flight
            .steps()
            .map(|step| match step {
                StepView::Execute { .. } => Kind::Execute,
                StepView::Commit => Kind::Commit,
                _ => Kind::Other,
            })
            .collect();
        let mut results = Vec::new();
        let mut failure: Option<Failure> = None;
        let mut step = 0;
        let mut rows: Option<Rows> = None;
        loop {
            let msg = match self.recv().await {
                Ok(msg) => msg,
                Err(e) => {
                    let error = DbError::connection_lost(e.to_string());
                    return self.lost(flight, results, failure, step, error, implicit);
                }
            };
            match msg {
                Msg::ParseComplete | Msg::BindComplete | Msg::ParamDesc(_) | Msg::Other => {}
                Msg::Notification { .. } => {}
                Msg::NoData => rows = Some(Rows::empty()),
                Msg::RowDesc(columns) => rows = Some(Rows::new(columns.into())),
                Msg::DataRow(body) => {
                    if let Some(rows) = rows.as_mut() {
                        rows.push_data_row(&body).expect("a well-formed DataRow");
                    }
                }
                Msg::Complete(_) | Msg::EmptyQuery if failure.is_some() => {}
                Msg::Complete(tag) => {
                    match kinds[step] {
                        Kind::Execute => results.push(StatementResult::new(
                            rows.take().unwrap_or_else(Rows::empty),
                            StatementResult::affected_from_tag(&tag),
                        )),
                        Kind::Commit if tag == "ROLLBACK" => {
                            failure = Some(Failure::new(step, FlightReply::commit_rolled_back()));
                            continue;
                        }
                        _ => rows = None,
                    }
                    step += 1;
                }
                Msg::EmptyQuery => {
                    if kinds[step] == Kind::Execute {
                        results.push(StatementResult::new(Rows::empty(), None));
                    }
                    step += 1;
                }
                Msg::Error(error) => {
                    // A FATAL or PANIC (or an error response the loop
                    // cannot read): the session is over.
                    if error.kind() == ErrorKind::ConnectionLost {
                        return self.lost(flight, results, failure, step, error, implicit);
                    }
                    // An error at step `flight.len()` is the implicit
                    // transaction failing to commit at the `Sync`.
                    rows = None;
                    failure.get_or_insert(Failure::new(step, error));
                }
                Msg::Ready(byte) => {
                    let Some(status) = TxStatus::from_ready_for_query(byte) else {
                        let error = DbError::connection_lost(format!(
                            "protocol violation: ReadyForQuery status {byte:#04x}"
                        ));
                        return self.lost(flight, results, failure, step, error, implicit);
                    };
                    return reply(flight, results, failure, status);
                }
            }
        }
    }
}

/// The reply to a flight that was sent, from what the loop read: the
/// constructor for a failure at a step, at the `Sync` (step `flight.len()`,
/// which for a flight with no steps is step 0), or none. A flight that was
/// not sent is answered by `FlightReply::not_sent` instead.
///
/// The loop calls the constructors only with arguments that keep the rules
/// of `Failure`, so a refusal here is a bug in the loop, reported as one.
fn reply(
    flight: &Flight,
    results: Vec<StatementResult>,
    failure: Option<Failure>,
    status: TxStatus,
) -> FlightReply {
    let built = match failure {
        None => FlightReply::completed(flight, results, status),
        Some(failure) if failure.step() == flight.len() => {
            let in_doubt = failure.is_in_doubt();
            FlightReply::failed_at_sync(flight, results, failure.into_error(), in_doubt, status)
        }
        Some(failure) => FlightReply::failed(flight, results, failure, status),
    };
    built.unwrap_or_else(|e| panic!("the spike's loop built an inconsistent reply: {e}"))
}

/// Encodes `flight`: `Parse`, `Bind` (binary in and out), `Describe` for a
/// statement, `Execute`, for each step; then one `Sync`.
pub fn encode_flight(buf: &mut BytesMut, flight: &Flight) {
    for step in flight.steps() {
        match step {
            StepView::Execute {
                statement, params, ..
            } => {
                frontend::parse(
                    "",
                    statement.text(),
                    statement.param_types().iter().map(|t| t.0),
                    buf,
                )
                .unwrap();
                bind(buf, params.iter());
                frontend::describe(b'P', "", buf).unwrap();
            }
            StepView::Notify { channel, payload } => {
                frontend::parse("", NOTIFY_SQL, [TypeOid::TEXT.0, TypeOid::TEXT.0], buf).unwrap();
                bind(
                    buf,
                    [
                        Param {
                            ty: TypeOid::TEXT,
                            value: Some(channel.as_bytes()),
                        },
                        Param {
                            ty: TypeOid::TEXT,
                            value: Some(payload.as_bytes()),
                        },
                    ],
                );
            }
            control => {
                frontend::parse("", &control.sql(), [], buf).unwrap();
                bind(buf, []);
            }
        }
        frontend::execute("", 0, buf).unwrap();
    }
    frontend::sync(buf);
}

fn bind<'a>(buf: &mut BytesMut, params: impl IntoIterator<Item = Param<'a>>) {
    let outcome = frontend::bind(
        "",
        "",
        [1i16],
        params,
        |param, buf| match param.value {
            Some(bytes) => {
                buf.put_slice(bytes);
                Ok(IsNull::No)
            }
            None => Ok(IsNull::Yes),
        },
        [1i16],
        buf,
    );
    if outcome.is_err() {
        panic!("encoding a Bind failed");
    }
}

fn cstr(bytes: &[u8]) -> (&str, &[u8]) {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = std::str::from_utf8(&bytes[..end]).expect("UTF-8 from the server");
    (text, bytes.get(end + 1..).unwrap_or(&[]))
}

fn parse_row_description(body: &[u8]) -> Vec<Column> {
    let count = u16::from_be_bytes(body[..2].try_into().unwrap()) as usize;
    let mut rest = &body[2..];
    (0..count)
        .map(|_| {
            let (name, tail) = cstr(rest);
            let table = u32::from_be_bytes(tail[0..4].try_into().unwrap());
            let number = i16::from_be_bytes(tail[4..6].try_into().unwrap());
            let ty = u32::from_be_bytes(tail[6..10].try_into().unwrap());
            let modifier = i32::from_be_bytes(tail[12..16].try_into().unwrap());
            rest = &tail[18..];
            Column::new(name, TypeOid(ty))
                .with_type_modifier(modifier)
                .with_origin(table, number)
        })
        .collect()
}

/// An `ErrorResponse` body as a classified error.
pub fn parse_error(body: &[u8]) -> DbError {
    let mut fields = std::collections::BTreeMap::new();
    let mut rest = body;
    while let Some((&kind, tail)) = rest.split_first() {
        if kind == 0 {
            break;
        }
        let (value, tail) = cstr(tail);
        fields.insert(kind, value.to_owned());
        rest = tail;
    }
    let field = |k: u8| fields.get(&k).cloned();
    let code = field(b'C').and_then(|c| SqlState::parse(&c));
    let severity = field(b'V')
        .or_else(|| field(b'S'))
        .and_then(|s| Severity::parse(&s));
    let (Some(code), Some(severity)) = (code, severity) else {
        return DbError::connection_lost(
            "protocol violation: an error response without code or severity",
        );
    };
    let mut error = DbError::server(code, severity, field(b'M').unwrap_or_default());
    if let Some(v) = field(b'D') {
        error = error.with_detail(v);
    }
    if let Some(v) = field(b'H') {
        error = error.with_hint(v);
    }
    if let Some(v) = field(b's') {
        error = error.with_schema(v);
    }
    if let Some(v) = field(b't') {
        error = error.with_table(v);
    }
    if let Some(v) = field(b'c') {
        error = error.with_column(v);
    }
    if let Some(v) = field(b'n') {
        error = error.with_constraint(v);
    }
    error
}

/// A lease: one connection of its own.
pub struct WireLease {
    pub wire: Wire,
    status: TxStatus,
}

impl Lease for WireLease {
    async fn send(&mut self, flight: &Flight, deadline: Deadline) -> FlightReply {
        // Nothing is sent on a broken lease or after the deadline.
        let unsent = if self.status == TxStatus::Broken {
            Some(DbError::connection_lost("the lease's connection is gone"))
        } else if deadline.has_passed(Instant::now()) {
            Some(DbError::cancelled(
                "the deadline passed before the flight was sent",
            ))
        } else {
            None
        };
        if let Some(error) = unsent {
            return FlightReply::not_sent(flight, error, self.status)
                .unwrap_or_else(|e| panic!("the spike's lease built an inconsistent reply: {e}"));
        }
        // Broken until the reply has been read: if this future is dropped
        // first, the flight is abandoned and the lease serves no more.
        self.status = TxStatus::Broken;
        let reply = self.wire.flight(flight).await;
        self.status = reply.status();
        reply
    }

    fn status(&self) -> TxStatus {
        self.status
    }
}

/// The contract over real connections: a new connection for each lease,
/// and one connection for the shared lane and descriptions.
pub struct WireDatabase {
    config: tokio_postgres::Config,
    shared: tokio::sync::Mutex<Option<Wire>>,
}

impl WireDatabase {
    pub fn new(config: tokio_postgres::Config) -> WireDatabase {
        WireDatabase {
            config,
            shared: tokio::sync::Mutex::new(None),
        }
    }

    async fn with_shared<R>(
        &self,
        run: impl AsyncFnOnce(&mut Wire) -> Result<R, Failure>,
    ) -> Result<R, Failure> {
        let mut guard = self.shared.lock().await;
        if guard.is_none() {
            let wire = Wire::connect(&self.config)
                .await
                .map_err(|e| Failure::new(0, DbError::connection_lost(e)))?;
            *guard = Some(wire);
        }
        let outcome = run(guard.as_mut().unwrap()).await;
        let broken = guard.as_ref().is_some_and(|w| w.status == TxStatus::Broken);
        if broken || matches!(&outcome, Err(f) if f.kind() == ErrorKind::ConnectionLost) {
            *guard = None;
        }
        outcome
    }
}

impl Database for WireDatabase {
    type Lease = WireLease;

    async fn lease(&self, deadline: Deadline) -> Result<WireLease, AcquireError> {
        // No pool: a lease is a new connection, which must be ready by the
        // deadline.
        let connect = Wire::connect(&self.config);
        let connected = match deadline.instant() {
            None => connect.await,
            Some(instant) if instant <= Instant::now() => {
                return Err(AcquireError::DeadlinePassed);
            }
            Some(instant) => {
                let at = tokio::time::Instant::from_std(instant);
                match tokio::time::timeout_at(at, connect).await {
                    Ok(connected) => connected,
                    Err(_) => return Err(AcquireError::DeadlinePassed),
                }
            }
        };
        match connected {
            Ok(wire) => Ok(WireLease {
                wire,
                status: TxStatus::Idle,
            }),
            Err(e) => Err(AcquireError::Failed(DbError::connection_lost(e))),
        }
    }

    async fn run_shared(
        &self,
        statement: &SingleStatement,
        deadline: Deadline,
    ) -> Result<StatementResult, Failure> {
        if deadline.has_passed(Instant::now()) {
            return Err(Failure::new(
                0,
                DbError::cancelled("the deadline passed before sending"),
            ));
        }
        self.with_shared(async |wire: &mut Wire| {
            let reply = wire.flight(statement.as_flight()).await;
            // The lane's status check (see `Database::run_shared`): a
            // connection left in a transaction serves nothing more. The
            // failure is `ConnectionLost`, so `with_shared` drops the
            // connection, and the server rolls the transaction back. This
            // loop does not pipeline the lane, so no other statement ran in
            // that transaction.
            if reply.status() != TxStatus::Idle && reply.status() != TxStatus::Broken {
                return Err(Failure::in_doubt(
                    0,
                    DbError::connection_lost(
                        "the statement left the shared connection in a transaction",
                    ),
                ));
            }
            // The failure's step is always 0 on the lane, a failure at the
            // `Sync` (the implicit commit) included.
            match reply.into_result() {
                Ok(mut results) => Ok(results.remove(0)),
                Err(failure) if failure.is_in_doubt() => {
                    Err(Failure::in_doubt(0, failure.into_error()))
                }
                Err(failure) => Err(Failure::new(0, failure.into_error())),
            }
        })
        .await
    }

    async fn describe(
        &self,
        statement: &Statement,
        deadline: Deadline,
    ) -> Result<Description, Failure> {
        if deadline.has_passed(Instant::now()) {
            return Err(Failure::new(
                0,
                DbError::cancelled("the deadline passed before sending"),
            ));
        }
        self.with_shared(async |wire: &mut Wire| {
            let types = statement.param_types().iter().map(|t| t.0);
            frontend::parse("", statement.text(), types, &mut wire.wbuf).unwrap();
            frontend::describe(b'S', "", &mut wire.wbuf).unwrap();
            frontend::sync(&mut wire.wbuf);
            // A description has no effect: nothing is in doubt.
            let lost = |e: io::Error| Failure::new(0, DbError::connection_lost(e.to_string()));
            wire.flush().await.map_err(lost)?;
            let mut params = Vec::new();
            let mut columns = None;
            let mut error = None;
            for msg in wire.until_ready().await.map_err(lost)? {
                match msg {
                    Msg::ParamDesc(types) => params = types,
                    Msg::RowDesc(cols) => columns = Some(Arc::from(cols)),
                    Msg::Error(e) => error = Some(e),
                    _ => {}
                }
            }
            match error {
                Some(e) => Err(Failure::new(0, e)),
                None => Ok(Description::new(params, columns)),
            }
        })
        .await
    }
}
