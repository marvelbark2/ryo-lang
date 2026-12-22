//! A model of a flight against a socket that carries exactly the bytes a
//! test says: every cut on both sides, and every point at which a wait can
//! be dropped, in the clear and over TLS.
//!
//! What is expected is worked out from what the socket knows (the bytes it
//! accepted, the bytes it gave), the transaction status before the flight,
//! and the rule of [`Failure`](crate::api::Failure); not from the client's
//! code. A real socket cannot be told to accept 17 bytes and then fail, hence
//! this one. (`tests/conn_scripted` has real ones.)

use std::cmp::Ordering;
use std::future::Future;
use std::io::{self, Read, Write};
use std::pin::{Pin, pin};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context, Poll, Waker};

use bytes::BytesMut;
use rustls::pki_types::{PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig, ServerConnection};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use super::auth::Session;
use super::channel::{Channel, Counted, Look, MAX_RECORD, Peer, Watched};
use super::flight::{Pending, Progress, Unprepared, encode};
use super::session::Reported;
use super::wire::Wire;
use super::{Conn, Message};
use crate::api::{
    Access, Begin, ErrorKind, Flight, FlightReply, Isolation, Params, Statement, StepOutcome,
    TxStatus,
};

// ── The socket ──────────────────────────────────────────────────────────────

/// What a socket and the server behind it do.
#[derive(Clone, Debug)]
struct Script {
    /// The bytes that the socket accepts in all; then writing fails.
    accepts: usize,
    /// Whether the write that would go beyond those fails at once, and does
    /// not say that it took some.
    keeps_silent: bool,
    /// Whether the client can then still wait for something to read.
    stays_open: bool,
    /// The bytes after which it is not ready to accept more. The server then
    /// says all that it has to say.
    stops: usize,
    /// The bytes that it gives in all; then the stream ends.
    gives: usize,
    /// The bytes after which it has nothing more to read, for now.
    holds: usize,
    /// The most that it holds of what the server has said.
    room: usize,
    /// What the server says, each part once it has heard so many bytes.
    says: Vec<(usize, Vec<u8>)>,
    /// Whether the server hangs up when it has said it all.
    hangs_up: bool,
    /// The most that one call carries.
    piece: usize,
    /// Whether every other call to read, and to write, finds the socket not
    /// ready, because the runtime has not noticed that it is.
    stutters: [bool; 2],
}

impl Script {
    /// A server that says this once it has heard so much, over a socket that
    /// carries everything at once.
    fn new(says: Vec<(usize, Vec<u8>)>) -> Script {
        Script {
            accepts: usize::MAX,
            keeps_silent: false,
            stays_open: false,
            stops: usize::MAX,
            gives: usize::MAX,
            holds: usize::MAX,
            room: usize::MAX,
            says,
            hangs_up: false,
            piece: usize::MAX,
            stutters: [false; 2],
        }
    }
}

struct State {
    script: Script,
    tls: Option<ServerConnection>,
    /// What the socket accepted since the script began.
    accepted: usize,
    /// What the server made of it: over TLS, the text of whole records.
    heard: usize,
    /// The next part of `script.says`.
    said: usize,
    /// What is on its way to the client, and how much of it was read.
    coming: Vec<u8>,
    given: usize,
    /// How much was read before the first byte was accepted, and before the
    /// last one was.
    given_before: Option<[usize; 2]>,
    /// Where each record ends in `coming`, and in the text.
    ends: Vec<(usize, usize)>,
    /// The calls to read, and to write.
    calls: [usize; 2],
    /// Whether the last call to read, and to write, was told to wait.
    waits: [bool; 2],
}

/// The socket. A clone is the same one.
#[derive(Clone)]
struct Socket(Arc<Mutex<State>>);

/// The text of a TLS record of the server; an answer takes several.
const RECORD: usize = 40;

impl State {
    /// Whether the socket cannot be cut any more: both directions are over.
    fn is_cut(&self) -> bool {
        let refuses = self.accepted >= self.script.accepts && !self.script.stays_open;
        refuses || self.given >= self.script.gives
    }

    /// How much of what the server has said can be read now.
    fn at_hand(&self) -> usize {
        let Script { gives, holds, .. } = self.script;
        let end = self.coming.len().min(gives).min(holds);
        end.saturating_sub(self.given).min(self.script.room)
    }

    /// Whether nothing more comes once that is read.
    fn is_over(&self) -> bool {
        let said = self.said == self.script.says.len();
        self.given >= self.coming.len().min(self.script.gives)
            && (self.is_cut() || said && self.script.hangs_up)
    }

    /// Whether something happens that a call was told to wait for.
    fn wakes(&mut self) -> bool {
        self.speak();
        let happens = [
            self.at_hand() > 0 || self.is_over(),
            self.accepted < self.script.stops,
        ];
        let wakes = [0, 1].map(|side| self.waits[side] && happens[side]);
        for side in [0, 1] {
            self.waits[side] &= !wakes[side];
        }
        wakes[0] || wakes[1]
    }

    fn stutters(&mut self, side: usize) -> bool {
        self.calls[side] += 1;
        self.script.stutters[side] && self.calls[side] % 2 == 1
    }

    fn hear(&mut self, mut bytes: &[u8]) {
        self.given_before.get_or_insert([self.given; 2])[1] = self.given;
        self.accepted += bytes.len();
        let Some(tls) = &mut self.tls else {
            self.heard += bytes.len();
            return;
        };
        while !bytes.is_empty() {
            tls.read_tls(&mut bytes).unwrap();
            tls.process_new_packets().unwrap();
        }
        let mut text = Vec::new();
        // At the end of what has come so far it says `WouldBlock`.
        let _ = tls.reader().read_to_end(&mut text);
        self.heard += text.len();
        // The server's part of the handshake.
        while tls.wants_write() {
            tls.write_tls(&mut self.coming).unwrap();
        }
    }

    /// Lets the server say what it has heard enough for.
    fn speak(&mut self) {
        while let Some((after, text)) = self.script.says.get(self.said)
            && (*after <= self.heard || self.accepted == self.script.stops)
        {
            self.said += 1;
            let mut plain = self.ends.last().map_or(0, |(_, plain)| *plain);
            for part in text.chunks(RECORD) {
                match &mut self.tls {
                    None => self.coming.extend_from_slice(part),
                    Some(tls) => {
                        tls.writer().write_all(part).unwrap();
                        while tls.wants_write() {
                            tls.write_tls(&mut self.coming).unwrap();
                        }
                    }
                }
                plain += part.len();
                self.ends.push((self.coming.len(), plain));
            }
        }
    }
}

impl Socket {
    fn new(script: Script, tls: Option<ServerConnection>) -> Socket {
        Socket(Arc::new(Mutex::new(State {
            script,
            tls,
            accepted: 0,
            heard: 0,
            said: 0,
            coming: Vec::new(),
            given: 0,
            given_before: None,
            ends: Vec::new(),
            calls: [0; 2],
            waits: [false; 2],
        })))
    }

    fn with<T>(&self, look: impl FnOnce(&mut State) -> T) -> T {
        look(&mut self.0.lock().unwrap())
    }

    fn accepted(&self) -> usize {
        self.with(|state| state.accepted)
    }

    /// Lets the client read so much of the text, and what TLS sends with it,
    /// and then nothing for now. The server has spoken already.
    fn hold_after(&self, text: usize) {
        self.with(|state| {
            let ends = state.ends.iter().find(|(_, plain)| *plain >= text);
            state.script.holds = match &state.tls {
                Some(_) => ends.unwrap().0,
                None => text,
            };
        });
    }

    /// The text that the client has read: over TLS that of whole records.
    fn read(&self) -> usize {
        self.with(|state| {
            let given = state.given;
            if state.tls.is_none() {
                return given;
            }
            let whole = state.ends.iter().rev().find(|(end, _)| *end <= given);
            whole.map_or(0, |(_, plain)| *plain)
        })
    }
}

impl Look for Socket {
    fn look(&self, _: &mut Context<'_>) -> Option<u64> {
        self.with(|state| {
            state.speak();
            let some = state.at_hand() > 0 || state.is_over();
            some.then_some(state.at_hand() as u64)
        })
    }

    fn a_failure_takes_nothing(&self) -> bool {
        self.with(|state| !state.script.keeps_silent)
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.with(|state| {
            state.waits[0] = true;
            if state.stutters(0) {
                return Poll::Pending;
            }
            state.speak();
            let len = state.at_hand().min(state.script.piece).min(buf.remaining());
            if len == 0 {
                state.waits[0] = !state.is_over();
                return match state.waits[0] {
                    true => Poll::Pending,
                    false => Poll::Ready(Ok(())),
                };
            }
            state.waits[0] = false;
            buf.put_slice(&state.coming[state.given..state.given + len]);
            state.given += len;
            Poll::Ready(Ok(()))
        })
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.with(|state| {
            state.waits[1] = true;
            if state.stutters(1) || state.accepted == state.script.stops {
                return Poll::Pending;
            }
            state.waits[1] = false;
            let Script { accepts, stops, .. } = state.script;
            let room = accepts.min(stops) - state.accepted;
            if room == 0 {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            let len = buf.len().min(state.script.piece).min(room);
            state.hear(&buf[..len]);
            if len == room && buf.len() > room && state.script.keeps_silent {
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            Poll::Ready(Ok(len))
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Polls once; `None` when it is not ready.
fn once<T>(poll: impl FnOnce(&mut Context<'_>) -> Poll<T>) -> Option<T> {
    match poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => Some(value),
        Poll::Pending => None,
    }
}

/// Polls until it is ready, each time the runtime would wake the task; `None`
/// when it would not.
fn settle<T>(socket: &Socket, mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>) -> Option<T> {
    loop {
        if let Some(value) = once(&mut poll) {
            return Some(value);
        }
        if !socket.with(State::wakes) {
            return None;
        }
    }
}

/// A server's settings, those of a client that trusts it, and whom it trusts.
static TLS: LazyLock<(Arc<ServerConfig>, Arc<ClientConfig>, RootCertStore)> = LazyLock::new(|| {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let mut authority = CertificateParams::default();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority_key = KeyPair::generate().unwrap();
    let mut roots = RootCertStore::empty();
    let certificate = authority.self_signed(&authority_key).unwrap();
    roots.add(certificate.der().clone()).unwrap();
    let key = KeyPair::generate().unwrap();
    let issuer = Issuer::from_params(&authority, &authority_key);
    let certificate = CertificateParams::new(["model".to_owned()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut server = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.der().clone()], key)
        .unwrap();
    // PostgreSQL sends none.
    server.send_tls13_tickets = 0;
    let client = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots.clone())
        .with_no_client_auth();
    (Arc::new(server), Arc::new(client), roots)
});

/// An open connection over a socket that does what `script` says from now
/// on, and whose last `ReadyForQuery` said `status`.
fn open(script: Script, tls: bool, status: TxStatus) -> (Conn, Socket) {
    let (channel, socket) = if tls {
        encrypted(&TLS.1)
    } else {
        let socket = Socket::new(Script::new(vec![]), None);
        (Channel::model(Counted::new(socket.clone())), socket)
    };
    socket.with(|state| state.script = script);
    let session = Session {
        key: None,
        reported: Reported::default(),
    };
    let mut conn = Conn::new(Wire::new(channel), Peer::Socket("model".into()), session);
    conn.status = status;
    (conn, socket)
}

/// A channel after its handshake, and the socket under it, which counts from
/// there.
fn encrypted(client: &Arc<ClientConfig>) -> (Channel, Socket) {
    let connection = ServerConnection::new(Arc::clone(&TLS.0)).unwrap();
    let socket = Socket::new(Script::new(vec![]), Some(connection));
    let name = ServerName::try_from("model").unwrap();
    let connector = TlsConnector::from(Arc::clone(client));
    let mut handshake = pin!(connector.connect(name, Counted::new(socket.clone()).begin_tls()));
    let stream = settle(&socket, |cx| handshake.as_mut().poll(cx));
    let channel = Channel::model(Watched::new(stream.unwrap().unwrap()));
    socket.with(|state| {
        assert_eq!(state.given, state.coming.len());
        state.coming.clear();
        (state.accepted, state.heard, state.given) = (0, 0, 0);
        state.given_before = None;
        state.calls = [0; 2];
    });
    (channel, socket)
}

// ── What the server says ────────────────────────────────────────────────────

fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(body.len() + 4).unwrap();
    [&[tag][..], &len.to_be_bytes(), body].concat()
}

fn ready(status: u8) -> Vec<u8> {
    message(b'Z', &[status])
}

fn error(severity: &str, code: &str) -> Vec<u8> {
    let fields = format!("S{severity}\0V{severity}\0C{code}\0Mwords\0\0");
    message(b'E', fields.as_bytes())
}

/// The answer to a step: of a control statement, of a statement without
/// rows, or of one with a row of this `bigint`.
enum Answer {
    Control,
    Command,
    Row(i64),
}

fn answer(tag: &str, kind: Answer) -> Vec<u8> {
    let mut out = [message(b'1', &[]), message(b'2', &[])].concat();
    match kind {
        Answer::Control => {}
        Answer::Command => out.extend(message(b'n', &[])),
        Answer::Row(value) => {
            // One column `n`, of no table, `bigint`, in binary.
            let column = [
                &[0, 1][..],
                b"n\0",
                &[0; 6],
                &20_u32.to_be_bytes(),
                &8_u16.to_be_bytes(),
                &(-1_i32).to_be_bytes(),
                &[0, 1],
            ];
            out.extend(message(b'T', &column.concat()));
            let row = [&[0, 1][..], &8_u32.to_be_bytes(), &value.to_be_bytes()];
            out.extend(message(b'D', &row.concat()));
        }
    }
    out.extend(message(b'C', format!("{tag}\0").as_bytes()));
    out
}

// ── The flights ─────────────────────────────────────────────────────────────

struct Case {
    name: &'static str,
    flight: Flight,
    before: TxStatus,
    /// The answer to each step, up to the one that is refused.
    answers: Vec<Vec<u8>>,
    /// The last answer is an `ERROR`.
    refused: bool,
    after: u8,
}

fn flight(begin: bool, statements: &[&str], commit: bool) -> Flight {
    let mut flight = Flight::new();
    if begin {
        let begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);
        flight.begin(begin).unwrap();
    }
    for sql in statements {
        let statement = Arc::new(Statement::new(*sql, []).unwrap());
        flight.execute(&statement, &Params::new()).unwrap();
    }
    if commit {
        flight.commit().unwrap();
    }
    flight
}

fn cases() -> Vec<Case> {
    use Answer::{Command, Control, Row};
    use TxStatus::{Idle, InTransaction};
    let begin = || answer("BEGIN", Control);
    let commit = || answer("COMMIT", Control);
    let update = || answer("UPDATE 1", Command);
    let select = || answer("SELECT 1", Row(7));
    let error = || [message(b'1', &[]), error("ERROR", "23505")].concat();
    let case = |name, flight, before, answers, after| Case {
        name,
        flight,
        before,
        answers,
        refused: false,
        after,
    };
    let refused = |name, flight, answers, after| Case {
        refused: true,
        ..case(name, flight, Idle, answers, after)
    };
    let two = ["UPDATE", "SELECT"];
    vec![
        case(
            "a statement",
            flight(false, &["UPDATE"], false),
            Idle,
            vec![update()],
            b'I',
        ),
        case(
            "a statement in a transaction",
            flight(false, &["UPDATE"], false),
            InTransaction,
            vec![update()],
            b'T',
        ),
        case(
            "two statements",
            flight(false, &two, false),
            Idle,
            vec![update(), select()],
            b'I',
        ),
        case(
            "two statements in a transaction",
            flight(false, &two, false),
            InTransaction,
            vec![update(), select()],
            b'T',
        ),
        case(
            "a whole transaction",
            flight(true, &two, true),
            Idle,
            vec![begin(), update(), select(), commit()],
            b'I',
        ),
        case(
            "the start of a transaction",
            flight(true, &["UPDATE"], false),
            Idle,
            vec![begin(), update()],
            b'T',
        ),
        case(
            "the end of a transaction",
            flight(false, &["UPDATE"], true),
            InTransaction,
            vec![update(), commit()],
            b'I',
        ),
        case(
            "a commit",
            flight(false, &[], true),
            InTransaction,
            vec![commit()],
            b'I',
        ),
        case("no step", flight(false, &[], false), Idle, vec![], b'I'),
        refused(
            "a refused statement",
            flight(false, &two, false),
            vec![error()],
            b'I',
        ),
        refused(
            "a refused statement in a transaction",
            flight(true, &two, true),
            vec![begin(), update(), error()],
            b'E',
        ),
    ]
}

impl Case {
    fn reply(&self) -> Vec<u8> {
        [self.answers.concat(), ready(self.after)].concat()
    }

    /// The same as a server may say it at the earliest: the answers with the
    /// flight's first byte, that it is ready with its last.
    fn says(&self) -> Vec<(usize, Vec<u8>)> {
        let answers = (1, self.answers.concat());
        vec![answers, (encoded(&self.flight), ready(self.after))]
    }

    /// Whether it is a transaction of its own, which commits at its `Sync`.
    fn is_implicit(&self) -> bool {
        self.before == TxStatus::Idle && self.flight.may_commit_at_sync()
    }

    /// Compares a reply with the model, when the socket accepted `accepted`
    /// bytes of the flight and the client read `read` bytes of the answer.
    fn check(&self, reply: &FlightReply, accepted: usize, read: usize, what: &str) {
        let what = format!("{}, {what}: {reply:?}", self.name);
        let sent = accepted > 0;
        let complete = sent && read == self.reply().len();
        let mut end = 0;
        let arrived = self.answers.iter().filter(|answer| {
            end += answer.len();
            end <= read
        });
        let arrived = arrived.count();
        let refused = sent && self.refused && arrived == self.answers.len();
        let done = arrived - usize::from(refused);
        let len = self.flight.len();

        // The step that failed, and whether it is in doubt.
        let expected = match () {
            () if !sent => Some((0, false)),
            () if refused => Some((done, false)),
            () if complete => None,
            () => Some((done, done < len || self.is_implicit())),
        };
        let failure = reply.failure();
        let found = failure.map(|failure| (failure.step(), failure.is_in_doubt()));
        assert_eq!(found, expected, "{what}");
        if let Some(failure) = failure {
            let lost = failure.kind() == ErrorKind::ConnectionLost;
            assert_eq!(lost, !refused, "{what}");
        }
        let status = match complete {
            true => TxStatus::from_ready_for_query(self.after).unwrap(),
            false => TxStatus::Broken,
        };
        assert_eq!(reply.status(), status, "{what}");
        for step in 0..len {
            let outcome = match expected {
                Some((failed, _)) if step < failed => StepOutcome::Done,
                Some((failed, false)) if step == failed => StepOutcome::Failed,
                Some((_, false)) => StepOutcome::Skipped,
                Some((_, true)) => StepOutcome::InDoubt,
                None => StepOutcome::Done,
            };
            assert_eq!(reply.outcome(step), outcome, "step {step} of {what}");
        }
    }
}

/// The bytes of a flight in the clear.
fn encoded(flight: &Flight) -> usize {
    let mut out = BytesMut::new();
    encode(flight, &mut Unprepared, &mut out).unwrap();
    out.len()
}

fn value(reply: &FlightReply) -> Option<i64> {
    let row = reply.results().first()?.rows().row(0)?;
    Some(i64::from_be_bytes(row.get(0)?.try_into().unwrap()))
}

/// Runs a case over a socket that is cut there.
fn run_cut(case: &Case, tls: bool, script: Script) -> (usize, usize) {
    let what = format!("tls: {tls}, {script:?}");
    let (mut conn, socket) = open(script, tls, case.before);
    let reply = {
        let mut run = pin!(conn.run(&case.flight));
        settle(&socket, |cx| run.as_mut().poll(cx))
    };
    let reply = reply.unwrap_or_else(|| panic!("{}, {what}: no end", case.name));
    case.check(&reply, socket.accepted(), socket.read(), &what);
    assert_eq!(conn.is_broken(), reply.status() == TxStatus::Broken);
    socket.with(|state| {
        // Nothing that had come is passed over.
        let come = state.coming.len().min(state.script.gives);
        assert_eq!(state.given, come, "{}, {what}", case.name);
        (state.accepted, state.given)
    })
}

/// Every number of bytes that a socket can accept, and every number it can
/// give, for every flight.
#[test]
fn every_cut_leaves_in_doubt_what_the_model_says() {
    cut_everywhere(false);
}

#[test]
fn every_cut_over_tls_leaves_in_doubt_what_the_model_says() {
    cut_everywhere(true);
}

fn cut_everywhere(tls: bool) {
    for case in cases() {
        let whole = Script::new(case.says());
        let (out, back) = run_cut(&case, tls, whole.clone());
        let cut = |accepts, gives, cut: usize| Script {
            accepts,
            gives,
            piece: if cut.is_multiple_of(2) {
                usize::MAX
            } else {
                13
            },
            stutters: [cut % 3 == 1, cut % 6 == 1],
            ..whole.clone()
        };
        for accepts in 0..out {
            run_cut(&case, tls, cut(accepts, usize::MAX, accepts));
        }
        for gives in 0..back {
            run_cut(&case, tls, cut(usize::MAX, gives, gives));
        }
        // Both at once.
        for at in (0..out.max(back)).step_by(3) {
            run_cut(&case, tls, cut(at * 7 % out, at * 5 % back, at));
        }
    }
}

/// Two flights that leave together, and every number of bytes the socket can
/// accept of them. The second was never sent if no byte of it was accepted,
/// whatever became of the first.
#[test]
fn each_of_two_flights_has_its_own_verdict_at_every_cut() {
    for tls in [false, true] {
        let [first, second] = ["FIRST", "SECOND"].map(|sql| flight(false, &[sql], false));
        let (first_len, second_len) = (encoded(&first), encoded(&second));
        for accepts in 0..=first_len + second_len {
            let script = Script {
                accepts,
                ..Script::new(vec![])
            };
            let (mut conn, socket) = open(script, tls, TxStatus::Idle);
            let mut one = conn.send(&first, &mut Unprepared);
            let mut two = conn.send(&second, &mut Unprepared);
            let mut in_doubt = |pending: &mut Pending<&Flight>| {
                let reply = settle(&socket, |cx| conn.poll_reply(cx, pending)).unwrap();
                let failure = reply.failure().unwrap();
                assert_eq!(failure.step(), 0);
                failure.is_in_doubt()
            };
            assert_eq!(in_doubt(&mut one), accepts > 0, "{accepts}, tls: {tls}");
            let two = in_doubt(&mut two);
            // Over TLS the count may be of bytes that are not the text's.
            assert!(two || !tls || accepts <= first_len);
            if !tls {
                assert_eq!(two, accepts > first_len, "{accepts} accepted");
            }
        }
    }
}

/// The same two over a socket whose failing write does not say what it took.
/// Whatever that was, a flight of which the server has a byte is in doubt;
/// and one that is sent later has not left.
#[test]
fn a_write_that_fails_in_silence_leaves_in_doubt_what_it_was_offered() {
    for (tls, piece) in [
        (false, usize::MAX),
        (false, 13),
        (true, usize::MAX),
        (true, 13),
    ] {
        let [first, second] = ["FIRST", "SECOND"].map(|sql| flight(false, &[sql], false));
        let (first_len, second_len) = (encoded(&first), encoded(&second));
        for accepts in 0..first_len + second_len {
            let script = Script {
                accepts,
                keeps_silent: true,
                // Else the end of the stream is seen before anything is written.
                stays_open: true,
                piece,
                ..Script::new(vec![])
            };
            let what = format!("{accepts} accepted, {piece} at once, tls: {tls}");
            let (mut conn, socket) = open(script, tls, TxStatus::Idle);
            let mut pending = [&first, &second].map(|flight| conn.send(flight, &mut Unprepared));
            for (pending, before) in pending.iter_mut().zip([0, first_len]) {
                let reply = settle(&socket, |cx| conn.poll_reply(cx, pending)).unwrap();
                let failure = reply.failure().unwrap();
                assert_eq!(failure.step(), 0, "{what}");
                // The write that failed was offered all that was left of both.
                let offered = !tls || before == 0;
                let doubt = failure.is_in_doubt();
                assert!(doubt || (accepts <= before && !offered), "{what}, {before}");
            }
            assert_eq!(socket.accepted(), accepts, "{what}");
            let mut later = conn.send(&first, &mut Unprepared);
            let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut later)).unwrap();
            assert!(!reply.failure().unwrap().is_in_doubt(), "{what}");
        }
    }
}

/// The value that only the flight after a case is answered with.
const NEXT: i64 = 99;

/// The flight after a case.
fn next() -> Flight {
    flight(false, &["NEXT"], false)
}

/// A server that answers a case and then the flight of [`next`], a few bytes
/// at a time.
fn both(case: &Case, piece: usize) -> Script {
    let first = encoded(&case.flight);
    let answer = [answer("SELECT 1", Answer::Row(NEXT)), ready(b'I')].concat();
    Script {
        piece,
        stutters: [true; 2],
        ..Script::new(vec![
            (first, case.reply()),
            (first + encoded(&next()), answer),
        ])
    }
}

/// The cases, over both kinds of stream and in pieces of several sizes.
fn each_way(mut test: impl FnMut(&Case, bool, usize)) {
    for case in cases() {
        for (tls, piece) in [(false, 5), (false, 1_000), (true, 9), (true, 1_000)] {
            test(&case, tls, piece);
        }
    }
}

/// The wait is dropped after every number of polls. Read on, the reply is
/// the reply, and the next flight has its own.
#[test]
fn a_wait_dropped_at_every_poll_is_taken_up_again() {
    each_way(|case, tls, piece| {
        for polls in 0.. {
            let what = format!("tls: {tls}, {piece} at a time, dropped after {polls} polls");
            let (mut conn, socket) = open(both(case, piece), tls, case.before);
            let mut pending = conn.send(&case.flight, &mut Unprepared);
            let early = {
                let mut waiting = pin!(conn.reply(&mut pending));
                (0..polls).find_map(|_| once(|cx| waiting.as_mut().poll(cx)))
            };
            let finished = early.is_some();
            let reply = early.unwrap_or_else(|| {
                assert!(!conn.is_broken(), "{}, {what}", case.name);
                settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).expect(&what)
            });
            case.check(&reply, socket.accepted(), socket.read(), &what);
            let reply = {
                let next = next();
                let mut run = pin!(conn.run(&next));
                settle(&socket, |cx| run.as_mut().poll(cx)).expect(&what)
            };
            assert_eq!(value(&reply), Some(NEXT), "{}, {what}", case.name);
            if finished {
                break;
            }
        }
    });
}

/// The wait is dropped after every number of polls and nobody reads on: the
/// next flight gets no answer of another, and both say what is true.
#[test]
fn a_reply_that_nobody_reads_goes_to_no_other_flight() {
    each_way(|case, tls, piece| {
        for polls in 0.. {
            let what = format!(
                "{}, tls: {tls}, {piece} at a time, dropped after {polls} polls",
                case.name
            );
            let (mut conn, socket) = open(both(case, piece), tls, case.before);
            let mut pending = conn.send(&case.flight, &mut Unprepared);
            if (0..polls).any(|_| once(|cx| conn.poll_reply(cx, &mut pending)).is_some()) {
                break;
            }
            let before = socket.accepted();
            let reply = {
                let next = next();
                let mut run = pin!(conn.run(&next));
                once(|cx| run.as_mut().poll(cx)).expect(&what)
            };
            assert_eq!(socket.accepted(), before, "{what}");
            assert!(conn.is_broken(), "{what}");
            let failure = reply.failure().expect(&what);
            assert_eq!(
                (failure.step(), failure.is_in_doubt()),
                (0, false),
                "{what}"
            );
            // What the first one says of itself.
            let reply = once(|cx| conn.poll_reply(cx, &mut pending)).expect(&what);
            let failure = reply.failure().expect(&what);
            let refused = failure.kind() != ErrorKind::ConnectionLost;
            assert!(case.refused || !refused, "{what}");
            let open = failure.step() < case.flight.len() || case.is_implicit();
            let in_doubt = before > 0 && !refused && open;
            assert_eq!(failure.is_in_doubt(), in_doubt, "{what}: {failure:?}");
        }
    });
}

/// [`Conn::run`] is dropped after every number of polls: the connection is
/// closed, and the next flight is never sent.
#[test]
fn a_run_dropped_at_every_poll_closes_the_connection() {
    each_way(|case, tls, piece| {
        for polls in 1.. {
            let (mut conn, socket) = open(both(case, piece), tls, case.before);
            let finished = {
                let mut run = pin!(conn.run(&case.flight));
                (0..polls).any(|_| once(|cx| run.as_mut().poll(cx)).is_some())
            };
            assert_eq!(conn.is_broken(), !finished, "{} after {polls}", case.name);
            if finished {
                break;
            }
            let before = socket.accepted();
            let next = next();
            let mut run = pin!(conn.run(&next));
            let reply = once(|cx| run.as_mut().poll(cx)).unwrap();
            let failure = reply.failure().unwrap();
            assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
            assert_eq!(socket.accepted(), before);
        }
    });
}

/// What a server can say while nothing is asked of it, and whether the
/// session can go on after it.
fn unasked() -> Vec<(&'static str, Vec<u8>, bool)> {
    let notice = message(b'N', b"SNOTICE\0VNOTICE\0C00000\0Mwords\0\0");
    let heard = message(b'A', &[&[0, 0, 0, 1][..], b"channel\0payload\0"].concat());
    let setting = message(b'S', b"TimeZone\0UTC\0");
    let harmless = [notice, heard, setting].concat();
    let refused = error("ERROR", "58P01");
    let over = [refused.clone(), ready(b'I')].concat();
    let select = answer("SELECT 1", Answer::Row(5));
    vec![
        ("nothing", vec![], true),
        (
            "a notice, a notification and a setting",
            harmless.clone(),
            true,
        ),
        ("an error", refused, false),
        ("an error, and that it is ready", over.clone(), false),
        ("all of these", [harmless, over].concat(), false),
        ("that it is ready", ready(b'I'), false),
        ("an answer", select.clone(), false),
        ("a whole reply", [select, ready(b'I')].concat(), false),
        ("the end of the session", error("FATAL", "57P01"), false),
    ]
}

/// What a server says before it has a byte of a flight is no answer to it.
/// Taken for one, the flight would be reported as refused, or as done, and
/// run afterwards; and the flight after it would get its answers.
#[test]
fn what_nobody_asked_for_answers_no_flight() {
    for (said, unasked, fine) in unasked() {
        for case in cases() {
            for tls in [false, true] {
                let what = format!("{said}, then {}, tls: {tls}", case.name);
                let length = encoded(&case.flight);
                let says = vec![(0, unasked.clone()), (length, case.reply())];
                let (mut conn, socket) = open(Script::new(says), tls, case.before);
                let reply = {
                    let mut run = pin!(conn.run(&case.flight));
                    settle(&socket, |cx| run.as_mut().poll(cx)).expect(&what)
                };
                if fine {
                    let read = socket.read() - unasked.len();
                    case.check(&reply, socket.accepted(), read, &what);
                    continue;
                }
                case.check(&reply, 0, 0, &what);
                assert_eq!(socket.accepted(), 0, "{what}");
                assert!(conn.is_broken(), "{what}");
            }
        }
    }
}

/// The same error, read when a part of the flight has left. No server is
/// ready before it has read the flight's end, so the two do not belong to
/// it; its first statements may have run, and the rest must not follow.
#[test]
fn no_flight_is_over_before_all_of_it_has_left() {
    let unasked = [error("ERROR", "58P01"), ready(b'I')].concat();
    for case in cases() {
        for tls in [false, true] {
            let (all, _) = run_cut(&case, tls, Script::new(case.says()));
            for stops in 1..all {
                let script = Script {
                    stops,
                    ..Script::new(vec![(usize::MAX, unasked.clone())])
                };
                let (mut conn, socket) = open(script, tls, case.before);
                let mut pending = conn.send(&case.flight, &mut Unprepared);
                // With another flight behind it, or alone.
                let second = next();
                let behind = (stops % 2 == 1).then(|| conn.send(&second, &mut Unprepared));
                let what = format!(
                    "{}, stops after {stops}, tls: {tls}, alone: {}",
                    case.name,
                    behind.is_none()
                );
                let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).expect(&what);
                assert!(conn.is_broken(), "{what}");
                let failure = reply.failure().expect(&what);
                assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
                assert_eq!(failure.step(), 0, "{what}");
                let doubt = !case.flight.is_empty() || case.is_implicit();
                assert_eq!(failure.is_in_doubt(), doubt, "{what}");
                if let Some(mut behind) = behind {
                    let reply = once(|cx| conn.poll_reply(cx, &mut behind)).unwrap();
                    // Over TLS the two leave in one record.
                    assert!(tls || !reply.failure().unwrap().is_in_doubt(), "{what}");
                }
            }
        }
    }
}

/// An answer is held to the flight whose turn it is, not to one before it.
/// The client has read it by the time the socket could take that flight, and
/// so does not write it.
#[test]
fn what_follows_a_reply_answers_no_flight_that_has_not_left() {
    for case in cases() {
        let first = encoded(&case.flight);
        let script = Script {
            stops: first,
            ..Script::new(vec![
                (first, case.reply()),
                (usize::MAX, error("ERROR", "58P01")),
            ])
        };
        let (mut conn, socket) = open(script, false, case.before);
        let second = next();
        let mut one = conn.send(&case.flight, &mut Unprepared);
        let mut two = conn.send(&second, &mut Unprepared);
        let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut one)).unwrap();
        case.check(&reply, first, case.reply().len(), "the first");
        socket.with(|state| state.script.stops = usize::MAX);
        let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut two)).unwrap();
        let failure = reply.failure().expect(case.name);
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{}", case.name);
        assert!(!failure.is_in_doubt() && conn.is_broken(), "{}", case.name);
        assert_eq!(socket.accepted(), first, "{}", case.name);
    }
}

/// The same for a request that is no flight, and for nothing at all.
#[test]
fn what_nobody_asked_for_answers_no_request() {
    for (said, unasked, fine) in unasked() {
        for asks in [false, true] {
            let answer = [message(b'3', &[]), ready(b'I')].concat();
            let says = match asks {
                true => vec![(0, unasked.clone()), (1, answer)],
                false => vec![(0, unasked.clone())],
            };
            let (mut conn, socket) = open(Script::new(says), false, TxStatus::Idle);
            if asks {
                let close = |out: &mut BytesMut| {
                    postgres_protocol::message::frontend::close(b'S', "s", out)
                };
                conn.request(close).unwrap();
            }
            let mut found = Vec::new();
            let lost = loop {
                let mut message = pin!(conn.message());
                match settle(&socket, |cx| {
                    message.as_mut().poll(cx).map_ok(|m| format!("{m:?}"))
                }) {
                    None => break false,
                    Some(Err(_)) => break true,
                    Some(Ok(message)) => found.push(message),
                }
            };
            assert_eq!(lost, !fine, "{said}, asked: {asks}: {found:?}");
            assert_eq!(conn.is_broken(), lost);
            if lost {
                assert_eq!(socket.accepted(), 0, "{said}");
            } else if asks {
                assert_eq!(
                    found.last(),
                    Some(&format!("{:?}", Message::Ready(TxStatus::Idle)))
                );
            }
        }
    }
}

/// Damaged replies: whatever a server says, there is an end to it, no panic,
/// and no doubt left out. A reply that is taken as whole has a whole reply's
/// parts.
#[test]
fn no_damage_to_a_reply_hides_a_doubt() {
    // A small generator (xorshift): the same bytes on every run.
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut below = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    let mut whole = 0;
    for case in cases() {
        for round in 0..2_000 {
            let mut reply = case.reply();
            for _ in 0..1 + below(3) {
                let at = below(reply.len());
                match below(4) {
                    0 => reply[at] = below(256) as u8,
                    1 => reply[at] ^= 1 << below(8),
                    2 => drop(reply.remove(at)),
                    _ => reply.insert(at, b"123CDEINRSTZ\0\xFF"[below(14)]),
                }
            }
            let script = Script {
                hangs_up: true,
                piece: if round & 1 == 0 { usize::MAX } else { 7 },
                ..Script::new(vec![(encoded(&case.flight), reply)])
            };
            let (mut conn, socket) = open(script, false, case.before);
            let answer = {
                let mut run = pin!(conn.run(&case.flight));
                settle(&socket, |cx| run.as_mut().poll(cx))
            };
            let answer = answer.expect(case.name);
            assert_eq!(conn.is_broken(), answer.status() == TxStatus::Broken);
            let Some(failure) = answer.failure() else {
                assert_eq!(answer.results().len(), case.flight.statement_count());
                whole += 1;
                continue;
            };
            // Only the server's own word, or every step's answer, ends doubt.
            let refused = failure.kind() != ErrorKind::ConnectionLost;
            let answered = failure.step() == case.flight.len() && !case.is_implicit();
            let rolled_back = answer.status() != TxStatus::Broken;
            assert!(
                failure.is_in_doubt() || refused || answered || rolled_back,
                "{}: {answer:?}",
                case.name
            );
        }
    }
    assert!(
        whole > 100,
        "some damage goes unnoticed, in names and texts"
    );
}

/// Two flights are answered, and behind the answers lies what nobody asked
/// for. It was there before a third flight was, whether the client had read
/// it by then or not.
#[test]
fn what_had_come_before_a_flight_does_not_answer_it() {
    for (said, unasked, fine) in unasked() {
        for tls in [false, true] {
            let [one, two] = ["ONE", "TWO"].map(|sql| flight(false, &[sql], false));
            let reply = [answer("UPDATE 1", Answer::Command), ready(b'I')].concat();
            let sent = encoded(&one) + encoded(&two);
            let says = [&reply[..], &reply, &unasked].concat();
            // What the client has read when it sends the third.
            for had_read in reply.len()..=says.len() {
                let what = format!("{said}, tls: {tls}, had read {had_read}");
                let own = [answer("SELECT 1", Answer::Row(NEXT)), ready(b'I')].concat();
                let third = next();
                let script = Script {
                    holds: 0,
                    ..Script::new(vec![(sent, says.clone()), (sent + encoded(&third), own)])
                };
                let (mut conn, socket) = open(script, tls, TxStatus::Idle);
                let mut first = conn.send(&one, &mut Unprepared);
                let mut second = conn.send(&two, &mut Unprepared);
                assert!(once(|cx| conn.poll_reply(cx, &mut first)).is_none());
                socket.hold_after(had_read);
                let read_on = |conn: &mut Conn, pending: &mut Pending<&Flight>| {
                    settle(&socket, |cx| conn.poll_reply(cx, pending)).expect(&what)
                };
                assert!(read_on(&mut conn, &mut first).is_ok(), "{what}");
                let accepted = socket.accepted();
                let mut last = conn.send(&third, &mut Unprepared);
                socket.with(|state| state.script.holds = usize::MAX);
                assert!(read_on(&mut conn, &mut second).is_ok(), "{what}");
                let reply = read_on(&mut conn, &mut last);
                if fine {
                    assert_eq!(value(&reply), Some(NEXT), "{what}");
                    continue;
                }
                let failure = reply.failure().expect(&what);
                assert_eq!(
                    (failure.step(), failure.is_in_doubt()),
                    (0, false),
                    "{what}"
                );
                assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
                assert_eq!(socket.accepted(), accepted, "{what}: nothing was written");
                assert!(conn.is_broken(), "{what}");
            }
        }
    }
}

/// A socket takes the rest of a flight after the client has read an error,
/// when that the server is ready was read as well, or in part, or lies in the
/// socket.
#[test]
fn a_flight_is_not_over_because_its_end_leaves_in_time() {
    for case in cases() {
        for stops in 1..encoded(&case.flight) {
            end_leaves_in_time(&case.flight, case.before, false, stops);
        }
    }
    // Over TLS the server has read something once a record has left whole.
    let long = flight(false, &["FIRST", &"x".repeat(MAX_RECORD)], false);
    let (first, second) = (MAX_RECORD + 22, encoded(&long) - MAX_RECORD + 22);
    for stops in first..first + second {
        end_leaves_in_time(&long, TxStatus::Idle, true, stops);
    }
}

fn end_leaves_in_time(flight: &Flight, before: TxStatus, tls: bool, stops: usize) {
    let (idle_error, idle) = (error("ERROR", "58P01"), ready(b'I'));
    for had_read in idle_error.len()..=idle_error.len() + idle.len() {
        let what = format!("{flight:?}, tls: {tls}, stops after {stops}, had read {had_read}");
        let script = Script {
            stops,
            holds: 0,
            ..Script::new(vec![(stops, idle_error.clone()), (stops, idle.clone())])
        };
        let (mut conn, socket) = open(script, tls, before);
        let mut pending = conn.send(flight, &mut Unprepared);
        assert!(once(|cx| conn.poll_reply(cx, &mut pending)).is_none());
        socket.hold_after(had_read);
        let mut next = || {
            once(|cx| {
                conn.poll_front(cx).map(|front| {
                    front
                        .map(|message| pending.take(message))
                        .map_err(|broken| broken.too_early)
                })
            })
        };
        assert!(matches!(next(), Some(Ok(Progress::More))), "{what}");
        socket.with(|state| {
            state.script.stops = usize::MAX;
            state.script.holds = usize::MAX;
        });
        assert!(matches!(next(), Some(Err(true))), "{what}: it is over");
    }
}

/// The beginning of a message was read, then a flight leaves, or its end,
/// and then the rest of the message comes. It was on its way before.
#[test]
fn a_message_that_had_begun_before_a_flight_left_does_not_answer_it() {
    let (idle_error, idle) = (error("ERROR", "58P01"), ready(b'I'));
    let flight = next();
    for had_read in 1..idle_error.len() + idle.len() {
        // Nothing of the flight has left when the error begins; or all but
        // its last byte when the client reads that the server is ready.
        let stops = match had_read.cmp(&idle_error.len()) {
            Ordering::Less => 0,
            // An error that comes when a part has left can be its answer.
            Ordering::Equal => continue,
            Ordering::Greater => encoded(&flight) - 1,
        };
        let script = Script {
            stops,
            holds: had_read,
            ..Script::new(vec![(stops, idle_error.clone()), (stops, idle.clone())])
        };
        let (mut conn, socket) = open(script, false, TxStatus::Idle);
        let mut pending = conn.send(&flight, &mut Unprepared);
        assert!(once(|cx| conn.poll_reply(cx, &mut pending)).is_none());
        socket.with(|state| state.script.stops = usize::MAX);
        assert!(once(|cx| conn.poll_reply(cx, &mut pending)).is_none());
        assert_eq!(socket.accepted(), encoded(&flight));
        socket.with(|state| state.script.holds = usize::MAX);
        let reply = once(|cx| conn.poll_reply(cx, &mut pending)).unwrap();
        let failure = reply.failure().expect("it is no reply");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{had_read}");
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
        assert!(conn.is_broken());
    }
}

/// A flight waits for a socket that takes nothing, and so did the client's
/// last look at what the server says. Then something comes, and then the
/// socket is ready: it is read before it is written, however long ago the
/// flight was sent.
#[test]
fn what_came_before_the_socket_was_ready_is_read_before_it_is_written() {
    for (said, unasked, fine) in unasked() {
        for tls in [false, true] {
            let what = format!("{said}, tls: {tls}");
            let [first, second] = ["FIRST", "SECOND"].map(|sql| flight(false, &[sql], false));
            let reply = |value| [answer("SELECT 1", Answer::Row(value)), ready(b'I')].concat();
            let one = encoded(&first);
            let script = Script {
                holds: 0,
                ..Script::new(vec![(one, reply(1)), (one, unasked.clone())])
            };
            let (mut conn, socket) = open(script, tls, TxStatus::Idle);
            let mut first = conn.send(&first, &mut Unprepared);
            assert!(once(|cx| conn.poll_reply(cx, &mut first)).is_none());
            let accepted = socket.accepted();
            socket.with(|state| state.script.stops = accepted);
            let two = one + encoded(&second);
            let mut second = conn.send(&second, &mut Unprepared);
            assert!(once(|cx| conn.poll_reply(cx, &mut first)).is_none());
            socket.hold_after(reply(1).len());
            let done = once(|cx| conn.poll_reply(cx, &mut first)).expect(&what);
            assert_eq!(value(&done), Some(1), "{what}");
            assert!(once(|cx| conn.poll_reply(cx, &mut second)).is_none());

            socket.with(|state| {
                state.script.stops = usize::MAX;
                state.script.holds = usize::MAX;
                state.script.says.push((two, reply(2)));
            });
            let done = settle(&socket, |cx| conn.poll_reply(cx, &mut second)).expect(&what);
            if fine {
                assert_eq!(value(&done), Some(2), "{what}");
                continue;
            }
            let failure = done.failure().expect(&what);
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
            assert!(!failure.is_in_doubt() && conn.is_broken(), "{what}");
            assert_eq!(socket.accepted(), accepted, "{what}");
        }
    }
}

/// The server goes on talking, faster than it can be read. The flight leaves
/// all the same: once all was read that the socket held when it was sent, and
/// soon after. That is counted once, in however many pieces it leaves.
#[test]
fn a_server_that_never_stops_talking_does_not_hold_up_a_flight() {
    let said = message(b'A', b"\0\0\0\x01orders\x0017\0").repeat(30_000);
    let reply = [answer("UPDATE 1", Answer::Command), ready(b'I')].concat();
    let small = flight(false, &["UPDATE"], false);
    let large = flight(false, &["UPDATE", &"x".repeat(300_000)], false);
    let reply_to_large = [answer("UPDATE 1", Answer::Command), reply.clone()].concat();
    // A socket that holds one byte takes long to read: once is enough.
    for (flight, reply, piece, rooms) in [
        (&small, &reply, usize::MAX, &[1, 50_000, 200_000][..]),
        (&small, &reply, 20, &[50_000]),
        (&large, &reply_to_large, 100_000, &[50_000]),
    ] {
        for tls in [false, true] {
            for &room in rooms {
                for stutters in [[false; 2], [true, false], [false, true], [true; 2]] {
                    let what = format!("{piece}, tls: {tls}, room: {room}, {stutters:?}");
                    let script = Script {
                        room,
                        piece,
                        stutters,
                        ..Script::new(vec![(0, said.clone()), (encoded(flight), reply.clone())])
                    };
                    let (mut conn, socket) = open(script, tls, TxStatus::Idle);
                    let mut pending = conn.send(flight, &mut Unprepared);
                    let done = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap();
                    assert!(done.is_ok(), "{what}: {done:?}");
                    let [first, last] = socket.with(|state| state.given_before).unwrap();
                    assert!((room..room + 130_000).contains(&first), "{what}: {first}");
                    assert!(last < first + 400_000, "{what}: {first}, {last}");
                }
            }
        }
    }
}

/// The same with a TLS record, whose text nobody can read before its end has
/// come. Until then no answer can be read either, and the flight stays here.
#[test]
fn a_record_that_had_begun_is_read_before_a_flight_is_written() {
    let idle = [error("ERROR", "58P01"), ready(b'I')].concat();
    let (first, second) = (flight(false, &["FIRST"], false), next());
    let reply = [answer("SELECT 1", Answer::Row(1)), ready(b'I')].concat();
    let one = encoded(&first);
    let (whole, _) = {
        let (mut conn, socket) = open(Script::new(vec![(0, idle.clone())]), true, TxStatus::Idle);
        assert!(once(|cx| conn.poll_front(cx)).is_some());
        socket.with(|state| *state.ends.last().unwrap())
    };
    for cut in 1..whole {
        // With nothing before it, and behind the reply to another flight.
        for behind in [false, true] {
            let what = format!("cut at {cut}, behind a reply: {behind}");
            let script = match behind {
                false => Script::new(vec![(0, idle.clone())]),
                true => Script::new(vec![(one, reply.clone()), (one, idle.clone())]),
            };
            let (mut conn, socket) = open(script, true, TxStatus::Idle);
            let mut before = conn.send(&first, &mut Unprepared);
            if behind {
                socket.with(|state| state.script.holds = 0);
                assert!(once(|cx| conn.poll_reply(cx, &mut before)).is_none());
                socket.hold_after(reply.len());
                socket.with(|state| state.script.holds += cut);
                let done = settle(&socket, |cx| conn.poll_reply(cx, &mut before)).unwrap();
                assert_eq!(value(&done), Some(1), "{what}");
                before = conn.send(&second, &mut Unprepared);
            } else {
                socket.with(|state| state.script.holds = cut);
            }
            let accepted = socket.accepted();
            assert!(settle(&socket, |cx| conn.poll_reply(cx, &mut before)).is_none());
            socket.with(|state| state.script.holds = usize::MAX);
            let done = settle(&socket, |cx| conn.poll_reply(cx, &mut before)).expect(&what);
            let failure = done.failure().expect("the answer to nothing");
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
            assert!(!failure.is_in_doubt() && conn.is_broken(), "{what}");
            assert_eq!(socket.accepted(), accepted, "{what}");
        }
    }
}

/// TLS takes more out of a socket than the client has room for.
/// What it holds is read before a flight is written, though the socket is
/// empty.
#[test]
fn what_tls_holds_is_read_before_a_flight_is_written() {
    let flight = next();
    let idle = [error("ERROR", "58P01"), ready(b'I')].concat();
    for more in (0..10_000).step_by(17) {
        let notice = message(b'N', &[&b"M"[..], &vec![b'x'; more], b"\0\0"].concat());
        let script = Script::new(vec![(0, [&notice[..], &idle].concat())]);
        let (mut conn, socket) = open(script, true, TxStatus::Idle);
        let mut pending = conn.send(&flight, &mut Unprepared);
        let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap();
        let failure = reply.failure().expect("the answer to nothing");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{more}");
        assert_eq!((failure.is_in_doubt(), socket.accepted()), (false, 0));
    }
}

/// How much is read before a flight leaves is counted anew for each: what a
/// long reply brought is not what came before the next.
#[test]
fn an_earlier_wait_does_not_let_a_later_flight_go_first() {
    let notice = message(b'A', b"\0\0\0\x01orders\x0017\0");
    let long = notice.repeat(20_000);
    let idle = [error("ERROR", "58P01"), ready(b'I')].concat();
    let [first, second] = ["FIRST", "SECOND"].map(|sql| flight(false, &[sql], false));
    let one = encoded(&first);
    let reply = [&long[..], &answer("SELECT 1", Answer::Row(1)), &ready(b'I')].concat();
    for tls in [false, true] {
        let script = Script::new(vec![(0, notice.clone()), (one, reply.clone())]);
        let (mut conn, socket) = open(script, tls, TxStatus::Idle);
        let mut pending = conn.send(&first, &mut Unprepared);
        let done = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap();
        assert_eq!(value(&done), Some(1));
        let accepted = socket.accepted();
        socket.with(|state| state.script.says.push((one, idle.clone())));
        let mut pending = conn.send(&second, &mut Unprepared);
        let done = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap();
        let failure = done.failure().expect("the answer to nothing");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "tls: {tls}");
        assert!(!failure.is_in_doubt() && conn.is_broken(), "tls: {tls}");
        assert_eq!(socket.accepted(), accepted, "tls: {tls}");
    }
}

/// Writing fails, and nothing comes any more, not even the end of the stream.
/// That is no reason to wait for it.
#[test]
fn a_failure_to_write_is_told_though_the_stream_stays_open() {
    let flight = flight(false, &["UPDATE", "UPDATE"], false);
    for tls in [false, true] {
        for stutters in [[false; 2], [true, false], [false, true], [true; 2]] {
            let script = Script {
                accepts: 30,
                stays_open: true,
                stutters,
                ..Script::new(vec![])
            };
            let (mut conn, socket) = open(script, tls, TxStatus::Idle);
            let mut pending = conn.send(&flight, &mut Unprepared);
            let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending));
            let reply = reply.unwrap_or_else(|| panic!("tls: {tls}, {stutters:?}: no end"));
            let failure = reply.failure().unwrap();
            assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
            assert_eq!(failure.error().message(), "broken pipe");
        }
    }
}

/// The first statement is answered, and in the middle of the second the
/// socket fails. The answer counts, over TLS as in the clear, and also when
/// the runtime has not noticed that it is there.
#[test]
fn an_answer_stands_when_the_writing_fails_later() {
    let flight = flight(false, &["UPDATE", &"x".repeat(200_000)], false);
    let refused = [message(b'1', &[]), error("ERROR", "23505")].concat();
    let run = |says: &[u8], tls, accepts, stutters, calls| {
        let script = Script {
            accepts,
            stutters,
            ..Script::new(vec![(60, says.to_vec())])
        };
        let (mut conn, socket) = open(script, tls, TxStatus::InTransaction);
        socket.with(|state| state.calls = calls);
        let mut pending = conn.send(&flight, &mut Unprepared);
        settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap()
    };
    for tls in [false, true] {
        for accepts in [40_000, 100_000] {
            for case in 0..16 {
                let [reads, writes, read, wrote] = [1, 2, 4, 8].map(|bit| case & bit != 0);
                let (stutters, calls) = ([reads, writes], [read, wrote].map(usize::from));
                let what = format!("tls: {tls}, {accepts}, {stutters:?} after {calls:?}");
                let done = answer("UPDATE 1", Answer::Command);
                let reply = run(&done, tls, accepts, stutters, calls);
                assert_eq!(reply.outcome(0), StepOutcome::Done, "{what}");
                assert_eq!(reply.outcome(1), StepOutcome::InDoubt, "{what}");
                let reply = run(&refused, tls, accepts, stutters, calls);
                let failure = reply.failure().unwrap();
                assert_eq!(
                    (failure.step(), failure.is_in_doubt()),
                    (0, false),
                    "{what}"
                );
                assert_eq!(failure.error().code().unwrap().as_str(), "23505");
            }
        }
    }
}

/// A server may answer as soon as it has heard what it answers. Whatever the
/// size of the flights and the pieces they leave in, that is believed.
#[test]
fn a_reply_that_comes_as_early_as_it_can_is_believed() {
    let sizes = [1, 16_300, 40_000, 3, 70_000, 16_384, 2];
    let flights = sizes.map(|size| flight(false, &[&"x".repeat(size)], false));
    for tls in [false, true] {
        for (piece, stutters) in [
            (usize::MAX, [false; 2]),
            (usize::MAX, [true; 2]),
            (999, [true; 2]),
            (4_096, [false; 2]),
        ] {
            for ahead in [1, 2, flights.len()] {
                let what = format!("tls: {tls}, piece: {piece}, {ahead} sent ahead");
                let mut heard = 0;
                let mut says = Vec::new();
                for (index, flight) in flights.iter().enumerate() {
                    says.push((heard + 1, answer("SELECT 1", Answer::Row(index as i64))));
                    heard += encoded(flight);
                    says.push((heard, ready(b'I')));
                }
                let script = Script {
                    piece,
                    stutters,
                    ..Script::new(says)
                };
                let (mut conn, socket) = open(script, tls, TxStatus::Idle);
                let mut waiting = std::collections::VecDeque::new();
                let mut unsent = flights.iter();
                for index in 0..flights.len() {
                    while waiting.len() < ahead
                        && let Some(flight) = unsent.next()
                    {
                        waiting.push_back(conn.send(flight, &mut Unprepared));
                    }
                    let mut pending = waiting.pop_front().unwrap();
                    let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending));
                    let reply = reply.expect(&what);
                    assert_eq!(
                        value(&reply),
                        Some(index as i64),
                        "{what}: {:?}",
                        reply.failure()
                    );
                }
                assert_eq!(conn.replies_awaited(), 0);
            }
        }
    }
}

/// Whatever cipher suite was agreed on, the client knows at every byte that
/// leaves how much of the text the server can have read.
#[test]
fn the_text_in_records_is_counted_for_every_cipher_suite() {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let mut versions = [0; 2];
    for suite in &provider.cipher_suites {
        let only = rustls::crypto::CryptoProvider {
            cipher_suites: vec![*suite],
            ..provider.clone()
        };
        let client = ClientConfig::builder_with_provider(Arc::new(only))
            .with_protocol_versions(&[suite.version()])
            .unwrap()
            .with_root_certificates(TLS.2.clone())
            .with_no_client_auth();
        // The server's certificate has an ECDSA key: suites for RSA have no
        // use for it, and differ from the others in nothing that counts here.
        if format!("{suite:?}").contains("_RSA_") {
            continue;
        }
        versions[usize::from(suite.tls13().is_some())] += 1;
        let (mut channel, socket) = encrypted(&Arc::new(client));
        assert_eq!(channel.text_out(), 0, "{suite:?}");
        for (len, piece) in [
            (1, 1),
            (300, 7),
            (40_000, 1_000),
            (16_384, usize::MAX),
            (5, 3),
        ] {
            socket.with(|state| state.script.piece = piece);
            let text = vec![7; len];
            let mut rest = &text[..];
            while !rest.is_empty() {
                let accepted = once(|cx| Pin::new(&mut channel).poll_write(cx, rest));
                rest = &rest[accepted.unwrap().unwrap()..];
            }
            // Stopped at any byte, the two agree.
            assert_eq!(channel.text_out(), socket.with(|state| state.heard) as u64);
        }
        socket
            .with(|state| (state.script.piece, state.script.stops) = (usize::MAX, state.accepted));
        let written = once(|cx| Pin::new(&mut channel).poll_write(cx, &[7; 100]));
        assert_eq!(written.unwrap().unwrap(), 100);
        loop {
            assert_eq!(channel.text_out(), socket.with(|state| state.heard) as u64);
            let more = |state: &mut State| state.script.stops += 1;
            socket.with(more);
            if once(|cx| Pin::new(&mut channel).poll_flush(cx)).is_some() {
                break;
            }
        }
        assert_eq!(channel.text_out(), socket.with(|state| state.heard) as u64);
    }
    assert!(versions[0] > 0 && versions[1] > 0, "both versions of TLS");
}

/// New keys are announced in a record that carries no text of ours. It does
/// not make a flight that is still here look as if it had left.
#[test]
fn a_change_of_keys_is_no_part_of_a_flight() {
    // What a record adds to its text, and the text of the one with the keys.
    const ADDED: usize = 22;
    const KEYS: usize = 5 + ADDED;
    let unasked = [error("ERROR", "58P01"), ready(b'I')].concat();
    let empty = encoded(&flight(false, &[""], false));
    // The flight has a record of its own for its last bytes, which stay here.
    for last in 1..=8 {
        for after in [0, 10, last + ADDED - 1] {
            let sql = "x".repeat(MAX_RECORD + last - empty);
            let flight = flight(false, &[&sql], false);
            let script = Script {
                stops: KEYS + MAX_RECORD + ADDED + after,
                ..Script::new(vec![(usize::MAX, unasked.clone())])
            };
            let (mut conn, socket) = open(script, true, TxStatus::Idle);
            // The server's new keys, and its wish that the client change its
            // own, which it does with the next flight.
            socket.with(|state| {
                let tls = state.tls.as_mut().unwrap();
                tls.refresh_traffic_keys().unwrap();
                while tls.wants_write() {
                    tls.write_tls(&mut state.coming).unwrap();
                }
            });
            let mut pending = conn.send(&flight, &mut Unprepared);
            let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending)).unwrap();
            assert_eq!(socket.with(|state| state.heard), MAX_RECORD);
            assert!(conn.is_broken(), "{last}, {after}: {reply:?}");
            let failure = reply.failure().unwrap();
            assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
        }
    }
}

/// What TLS says for itself, such as new keys or a ticket for a later
/// session, is read before a flight is written. Then there is nothing more to
/// wait for.
#[test]
fn a_record_without_text_does_not_hold_up_a_flight() {
    let flight = next();
    let reply = [answer("SELECT 1", Answer::Row(7)), ready(b'I')].concat();
    for records in 1..=3 {
        for stutters in [[false; 2], [true, false], [true; 2]] {
            let script = Script {
                stutters,
                ..Script::new(vec![(encoded(&flight), reply.clone())])
            };
            let (mut conn, socket) = open(script, true, TxStatus::Idle);
            socket.with(|state| {
                let tls = state.tls.as_mut().unwrap();
                for _ in 0..records {
                    tls.refresh_traffic_keys().unwrap();
                    while tls.wants_write() {
                        tls.write_tls(&mut state.coming).unwrap();
                    }
                }
            });
            let mut pending = conn.send(&flight, &mut Unprepared);
            let reply = settle(&socket, |cx| conn.poll_reply(cx, &mut pending));
            let reply = reply.unwrap_or_else(|| panic!("{records}, {stutters:?}: no end"));
            assert_eq!(value(&reply), Some(7), "{records}, {stutters:?}");
        }
    }
}

/// The same count on a socket of the system, below the kind of stream that a
/// connection over TLS has.
#[tokio::test]
async fn the_text_is_told_from_the_bytes_of_a_tls_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket = TcpStream::connect(listener.local_addr().unwrap());
    let (accepted, socket) = tokio::join!(listener.accept(), socket);
    let name = ServerName::try_from("model").unwrap();
    let client = TlsConnector::from(Arc::clone(&TLS.1));
    let (server, client) = tokio::join!(
        TlsAcceptor::from(Arc::clone(&TLS.0)).accept(accepted.unwrap().0),
        client.connect(name, Counted::new(socket.unwrap()).begin_tls())
    );
    let mut channel = Channel::tls(client.unwrap());
    let before = channel.traffic().bytes_out;
    channel.write_all(&[7; 100]).await.unwrap();
    channel.flush().await.unwrap();
    assert_eq!(channel.text_out(), 100);
    assert!(channel.traffic().bytes_out > before + 100);
    // Nobody reads, so at some time the socket takes only a part of a record.
    let mut given = 100;
    let record = [7; MAX_RECORD];
    while let Some(taken) = once(|cx| Pin::new(&mut channel).poll_write(cx, &record)) {
        given += taken.unwrap() as u64;
    }
    assert_eq!(channel.text_out(), given - MAX_RECORD as u64);
    drop(server.unwrap());
}
