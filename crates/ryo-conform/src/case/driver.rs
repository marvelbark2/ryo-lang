//! The execution trait: what the runner needs from an implementation.
//!
//! `ryo-driver` cannot be named here as an implementation of the runner's
//! needs without this crate defining them, so the trait lives here and an
//! adapter over `ryo-driver` implements it, also in this crate
//! ([`crate::driver`]).
//! Its types are neutral: plain data and [`ryo_base::Diagnostic`].
//!
//! The types the runner builds and a driver only reads ([`HttpRequest`],
//! [`Setup`], [`Call`], [`CheckOptions`], [`HttpVersion`], [`ConnKind`]) are
//! `#[non_exhaustive]`, so that what a later format needs (a client address
//! and scheme for trusted proxies, §25.2; HTTP/3, §1.1; a transport
//! selector) can be added without breaking a driver. The types a driver
//! builds are exhaustive, so that the adapter and test doubles can build
//! them.
//!
//! # Obligations of every implementation
//!
//! 1. **Blocking and complete.** Each method returns when the work it caused
//!    has finished: every turn it started, with its continuation turns
//!    (`after_commit` blocks, `after_response` blocks, deferred parts,
//!    stream producers), except work that waits for the script (an open
//!    connection awaiting a message) or for the controlled clock (a stored
//!    run that is not yet due). A step therefore sees everything the
//!    previous step did.
//! 2. **Controlled time.** An instance's clock starts at [`Setup::clock`] and
//!    moves only by [`Instance::advance`]. It is what `now()` reads and what
//!    the due times of stored runs and schedules are judged by, as
//!    `freeze_time` and `advance_time` control them in a test (§29.6(3)).
//!    It is also the clock of every other decision the runtime takes by
//!    time: the windows of rate limits, the lifetimes of sessions and of
//!    link tokens (§26.9, §26.10), cache ages, and work an advance makes due
//!    (such as closing the connections of a session logged out everywhere).
//!    Job workers start no run by themselves: [`Instance::run_jobs`] runs the
//!    due ones. §22.3(7) lets a run start at any time at or after its time,
//!    so this changes nothing a program can observe.
//! 3. **Reproducible.** What an instance produces is a function of the
//!    program, the [`Setup`] and the calls made on it, the same in every
//!    mode: the random source, key generation and request ids derive from
//!    [`Setup::seed`], and every other value §1.3 leaves implementation-
//!    defined (ETag text, link tokens, page positions, the last digit of
//!    mathematical functions) is computed the same way in every mode. The
//!    runner compares the runs of one case in different modes observation by
//!    observation, and the order of the observations within each step
//!    (plan ch. 5); only the header fields it never compares (`Server`,
//!    `Date`, `x-ryo-*`, framing, the WebSocket handshake's transport fields)
//!    may differ. §1.3 leaves those values unspecified or
//!    implementation-defined, which permits this. Where §1.3 leaves an
//!    interleaving unspecified within one method (several stored runs made
//!    due at once, the continuation turns of one turn, the forwarding tasks
//!    of several sockets), the implementation serialises the work in an
//!    order that depends only on the program and the calls made, the same in
//!    every mode: for example, due runs one at a time by due time and then
//!    by the order they were stored. The steps whose order is unspecified for
//!    the runner itself (the requests of [`Instance::request_all`]) are
//!    compared without their order.
//! 4. **Isolated.** An instance has its own state (its own database, when the
//!    case needs one), created from the declarations, and leaves nothing
//!    behind when dropped.
//! 5. **Honest.** An operation the implementation cannot perform returns
//!    [`DriverError::Unsupported`]; the runner reports it as such, never as a
//!    pass. The provided methods of the traits do exactly that, so an
//!    implementation grows method by method.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ryo_base::Diagnostic;

use super::mode::{Mode, ModeSet, Need};
use super::program::Program;
use super::time::Instant;

/// An implementation, as the runner sees it.
///
/// `Sync`, so that the runner may run cases on several threads; each
/// [`Instance`] stays on the thread that started it.
pub trait Driver: Sync {
    /// The modes this implementation can execute. A case run in another mode
    /// is reported as "mode unavailable".
    fn modes(&self) -> ModeSet {
        ModeSet::EMPTY
    }

    /// Whether this environment provides `need`. A case with a need that is
    /// not provided is still checked, without it, and reported as "need
    /// unavailable" if the check does not decide it.
    fn provides(&self, need: Need) -> bool {
        let _ = need;
        false
    }

    /// Checks the program as `ryo check` does (§29.1, §29.2), and returns
    /// every diagnostic and the surface file it would write.
    ///
    /// # Errors
    ///
    /// [`DriverError`] when the check could not be carried out at all.
    fn check(&self, program: &Program, options: &CheckOptions) -> Result<CheckReport, DriverError>;

    /// Runs the program's `test` declarations in `mode`, as `ryo test` does
    /// (§29.6), and returns the outcome of each.
    ///
    /// # Errors
    ///
    /// [`StartError::Startup`] if the program's startup fails (§11.2);
    /// otherwise [`StartError::Driver`].
    fn run_tests(
        &self,
        program: &Program,
        mode: Mode,
        setup: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        let _ = (program, mode, setup);
        Err(StartError::Driver(DriverError::unsupported("run_tests")))
    }

    /// Starts the program in `mode`, as `ryo run` does (§11.2), ready for
    /// calls and requests. Outbound requests (§23) are answered by
    /// `outbound`, and recorded in the journal.
    ///
    /// # Errors
    ///
    /// [`StartError::Startup`] if the program's startup fails (§11.2);
    /// otherwise [`StartError::Driver`].
    fn start<'d>(
        &'d self,
        program: &Program,
        mode: Mode,
        setup: &Setup,
        outbound: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        let _ = (program, mode, setup, outbound);
        Err(StartError::Driver(DriverError::unsupported("start")))
    }
}

/// How to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct CheckOptions {
    /// Also perform the checks against the database (§20.3, §20.4), as
    /// `ryo check --db` does, on a private database created for the check.
    pub database: bool,
}

impl CheckOptions {
    /// Options with or without the checks against the database.
    #[must_use]
    pub fn new(database: bool) -> CheckOptions {
        CheckOptions { database }
    }
}

/// What a check reports.
#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// Every diagnostic, errors and warnings. The runner reads only each
    /// one's severity and rule (§1.3(1)); messages are not observable.
    pub diagnostics: Vec<Diagnostic>,
    /// The bytes of `ryo.surface` (§29.3) the check would write, if it
    /// accepted the program.
    pub surface: Option<Vec<u8>>,
}

/// The environment of an execution.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Setup {
    /// Where the controlled clock starts.
    pub clock: Instant,
    /// Environment variables visible to the program (`env`, §25.3, and
    /// `"env:NAME"` values of `ryo.toml`, §25.2(1)). The driver adds
    /// `DATABASE_URL` when [`Setup::database`] is set.
    pub env: Vec<(String, String)>,
    /// Whether the program gets a private database of the reference engine.
    pub database: bool,
    /// The seed of the random source, key generation and request ids: the
    /// same for every run of a case, derived from the case's id.
    pub seed: u64,
}

impl Setup {
    /// A setup with no environment variable and no database.
    #[must_use]
    pub fn new(clock: Instant, seed: u64) -> Setup {
        Setup {
            clock,
            env: Vec::new(),
            database: false,
            seed,
        }
    }
}

/// The outcome of one `test` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestOutcome {
    /// The test's name, as written after `test`.
    pub name: String,
    /// How it ended.
    pub result: TestResult,
}

/// How a test ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestResult {
    /// The body finished.
    Passed,
    /// The body failed.
    Failed(TestFailure),
}

/// Why a test failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestFailure {
    /// `expect`, `expect_eq` or `expect_throws` failed (§29.6(4)).
    Expectation,
    /// An error was thrown out of the body (§9.2); its declared name.
    Threw {
        /// The error's name, such as `NotFound`.
        name: String,
    },
    /// A fault was raised (§9.3); its name.
    Faulted {
        /// The fault's name, such as `overflow`.
        name: String,
    },
    /// Any other failure the test machinery defines, such as an outbound call
    /// that was not stubbed (§29.6(3)).
    Other {
        /// A description, for the report.
        reason: String,
    },
}

/// Why an execution could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The program's startup failed (§11.2): the process would exit with a
    /// failure status and accept no work at all. This is behaviour of the
    /// program, which a script case may expect.
    Startup {
        /// What failed, for the report.
        message: String,
    },
    /// The implementation could not run the program at all.
    Driver(DriverError),
}

/// A failure of the implementation, not of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverError {
    /// The implementation does not offer this operation.
    Unsupported {
        /// The operation, such as `request_all`.
        operation: String,
    },
    /// The operation failed: a crash, a time-out of the harness, a broken
    /// pipe.
    Failed {
        /// What happened, for the report.
        message: String,
    },
}

impl DriverError {
    /// [`DriverError::Unsupported`] for `operation`.
    #[must_use]
    pub fn unsupported(operation: &str) -> DriverError {
        DriverError::Unsupported {
            operation: operation.to_owned(),
        }
    }

    /// [`DriverError::Failed`] with `message`.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> DriverError {
        DriverError::Failed {
            message: message.into(),
        }
    }
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DriverError::Unsupported { operation } => {
                write!(f, "the driver does not support `{operation}`")
            }
            DriverError::Failed { message } => write!(f, "the driver failed: {message}"),
        }
    }
}

impl std::error::Error for DriverError {}

/// A started program.
///
/// Every method follows the obligations of the [module documentation](self).
/// Each provided method returns [`DriverError::Unsupported`]. Dropping the
/// instance stops the program and discards its state.
pub trait Instance {
    /// Calls a function of the program as a turn of its own: no request, no
    /// context held, as code with no caller (§21.6). The turn has a
    /// read-write transaction when the function's effects can all be replayed
    /// (§19.4), and none otherwise. With [`Call::commit`] the transaction
    /// commits if the call returns; without it, it is always rolled back.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn call(&mut self, call: &Call) -> Result<CallOutcome, DriverError> {
        let _ = call;
        Err(DriverError::unsupported("call"))
    }

    /// Sends one request and waits for the whole response (§12.5).
    ///
    /// The driver supplies `Host` (from the first `app.origin`) and the
    /// framing headers unless the request gives them, and adds nothing else.
    /// The response's body is given after removal of any content coding.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn request(&mut self, request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        let _ = request;
        Err(DriverError::unsupported("request"))
    }

    /// Sends every request at once, each on its own connection, and returns
    /// their responses in the order of `requests`. Their interleaving is the
    /// implementation's (§1.3: unspecified).
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        let _ = requests;
        Err(DriverError::unsupported("request_all"))
    }

    /// Sends a request whose response stays open: a WebSocket handshake
    /// (§16.4) or a request for a stream (§16.3). What arrives later (body
    /// chunks, messages, the close) is recorded in the journal.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn open(&mut self, request: &HttpRequest, kind: ConnKind) -> Result<Opened, DriverError> {
        let _ = (request, kind);
        Err(DriverError::unsupported("open"))
    }

    /// Sends a message on an open socket.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn send(&mut self, conn: ConnId, message: &WsMessage) -> Result<(), DriverError> {
        let _ = (conn, message);
        Err(DriverError::unsupported("send"))
    }

    /// Closes an open connection from the client's side: a socket with
    /// `code` and `reason`; a stream by going away (§16.3(5)), ignoring both.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn close(&mut self, conn: ConnId, code: u16, reason: &str) -> Result<(), DriverError> {
        let _ = (conn, code, reason);
        Err(DriverError::unsupported("close"))
    }

    /// Moves the controlled clock forward by `by`. For every instant of a
    /// schedule (§22.5) passed, one run is stored, due at that instant.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn advance(&mut self, by: Duration) -> Result<(), DriverError> {
        let _ = by;
        Err(DriverError::unsupported("advance"))
    }

    /// Runs the stored runs that the controlled clock has made due (jobs,
    /// handlers of events, queued mail), including runs they store in turn,
    /// until nothing due is left. Each attempt is a turn with its own
    /// transaction (§22.3); a failed attempt is recorded and its next attempt
    /// is due after its backoff; a run whose last attempt failed is parked.
    /// The runs are serialised in the same order in every mode (obligation 3
    /// of the [module documentation](self)), since what they record is
    /// compared in order.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn run_jobs(&mut self) -> Result<(), DriverError> {
        Err(DriverError::unsupported("run_jobs"))
    }

    /// Makes the database refuse the next `count` commits of transactions
    /// with a serialization failure, so that §19.3 runs the turn again.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn refuse_commits(&mut self, count: u32) -> Result<(), DriverError> {
        let _ = count;
        Err(DriverError::unsupported("refuse_commits"))
    }

    /// The rows of the application table stored as `name` (§17.8(1)).
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn table(&mut self, name: &str) -> Result<Vec<Row>, DriverError> {
        let _ = name;
        Err(DriverError::unsupported("table"))
    }

    /// Takes the occurrences recorded since the previous call, in the order
    /// they happened.
    ///
    /// # Errors
    ///
    /// [`DriverError`] for a failure of the implementation.
    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Err(DriverError::unsupported("journal"))
    }
}

/// A call of a function of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Call {
    /// The function: its name when the root module declares it, else its
    /// module path and name joined by `.` (`billing.total`).
    pub function: String,
    /// The argument of a function whose single parameter is a `str` or a
    /// `bytes`; `None` for a function without parameters.
    pub input: Option<Input>,
    /// Whether the call's transaction commits when the call returns.
    pub commit: bool,
}

impl Call {
    /// A call of `function` with `input`, whose transaction commits or not.
    #[must_use]
    pub fn new(function: &str, input: Option<Input>, commit: bool) -> Call {
        Call {
            function: function.to_owned(),
            input,
            commit,
        }
    }
}

/// The argument of a [`Call`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// A `str` argument.
    Text(String),
    /// A `bytes` argument.
    Bytes(Vec<u8>),
}

/// How a call ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    /// The function returned.
    Returned(Output),
    /// The function threw an error (§9.2).
    Threw {
        /// The error's declared name, such as `Invalid`.
        name: String,
        /// The error's JSON encoding (§24.3), which is the problem document
        /// it maps to (§13.6) minus the `instance` member.
        encoding: String,
    },
    /// A fault was raised (§9.3).
    Faulted {
        /// The fault's name, such as `overflow`.
        name: String,
    },
}

/// What a call returned, as the body a route returning that value would send
/// (§13.1), so that it is observable behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// The function returns nothing (a route would answer 204).
    Nothing,
    /// A data value (`str` included), as its JSON encoding (§24.3).
    Json(String),
    /// An `html` value, serialised (§14.8), its deferred parts included where
    /// they stand (§14.7(7)).
    Html(String),
    /// A `bytes` value, as it is (as `binary` would send it).
    Bytes(Vec<u8>),
}

/// The HTTP version of a request. HTTP/1.1 and HTTP/2 must both be offered
/// (§1.3); which one serves a request that names none is the driver's choice.
/// A driver meeting a version it does not offer returns
/// [`DriverError::Unsupported`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HttpVersion {
    /// HTTP/1.1.
    Http1,
    /// HTTP/2.
    Http2,
}

/// A request sent to the program.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpRequest {
    /// The method, such as `GET`.
    pub method: String,
    /// The request target: a path with an optional query (`/a?b=c`).
    pub target: String,
    /// Header fields, in order.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
    /// The HTTP version to use, if the case names one.
    pub version: Option<HttpVersion>,
}

impl HttpRequest {
    /// A request with no header field, an empty body and the driver's
    /// choice of version.
    #[must_use]
    pub fn new(method: &str, target: &str) -> HttpRequest {
        HttpRequest {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            version: None,
        }
    }
}

/// A response received from the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// The position of the response's start among the occurrences of the
    /// instance (see [`JournalEntry::seq`]).
    pub seq: u64,
    /// The status.
    pub status: u16,
    /// Header fields, in order, values without surrounding white space.
    pub headers: Vec<(String, String)>,
    /// The body, after removal of any content coding.
    pub body: Vec<u8>,
}

/// What kind of connection [`Instance::open`] opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnKind {
    /// A WebSocket: the driver adds the upgrade headers (§16.4).
    Socket,
    /// A response that stays open, such as an event stream (§16.3).
    Stream,
}

/// An open connection, named by the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnId(pub u32);

/// What [`Instance::open`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The connection is open: a socket after its handshake, a stream after
    /// its status and headers. A socket's status is reported as 101 over
    /// either HTTP version; the fields of its handshake that differ between
    /// the versions (`Upgrade`, `Connection`, `Sec-WebSocket-Accept`,
    /// `Sec-WebSocket-Extensions`, `Sec-WebSocket-Version`) are never
    /// compared, so a driver may report them or not.
    Connected {
        /// The connection.
        conn: ConnId,
        /// The position of the response's start.
        seq: u64,
        /// The status.
        status: u16,
        /// The response's header fields.
        headers: Vec<(String, String)>,
    },
    /// The program answered with a complete response instead, such as a
    /// refused handshake (§16.4(2)).
    Answered(HttpResponse),
}

/// A WebSocket message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    /// A text message.
    Text(String),
    /// A binary message.
    Binary(Vec<u8>),
}

/// One row of an application table: each column's stored name (§17.8(1))
/// with its value as the reference engine writes it in text form (with the
/// time zone UTC, `DateStyle` ISO, `IntervalStyle` postgres,
/// `extra_float_digits` 1 and `bytea_output` hex), or `None` for null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The columns, in the table's column order.
    pub columns: Vec<(String, Option<String>)>,
}

/// An occurrence that §1.3 makes observable, recorded by an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalEntry {
    /// Position among the occurrences of the instance: strictly increasing
    /// in the order they happened, shared with the `seq` of responses, so
    /// that order can be asserted across kinds (§1.3(7)).
    pub seq: u64,
    /// What happened.
    pub occurrence: Occurrence,
}

/// The kinds of recorded occurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Occurrence {
    /// A transaction that wrote at least one application table committed
    /// (§1.3(3)); the stored names of the tables it wrote, sorted.
    Commit {
        /// Stored table names.
        tables: Vec<String>,
    },
    /// An event was stored (§22.4).
    Event {
        /// The event type's name, prefixed by its module path unless the
        /// root module declares it (§29.3(5)).
        name: String,
        /// The event's JSON encoding (§24.3).
        value: String,
    },
    /// A run of a job declared by the application was stored, by an
    /// `enqueue` call or by its schedule (§22.1, §22.5).
    Job {
        /// The job's name, with its module path as for events.
        name: String,
        /// The arguments as a JSON object keyed by parameter name, in
        /// declaration order, each value encoded by §24.3.
        args: String,
        /// The time before which the run is not started.
        at: Instant,
    },
    /// A message was published to a topic (§16.6).
    Published {
        /// The topic's name: the top-level `let` that holds it, with its
        /// module path as for events.
        topic: String,
        /// The key's JSON encoding, or `None` for a broadcast.
        key: Option<String>,
        /// The message's JSON encoding.
        message: String,
    },
    /// An outbound request was sent (§1.3(5), §23).
    Outbound(OutboundRequest),
    /// A mail message was handed to the transport (§26.13).
    Mail(Mail),
    /// A message was sent to the client on a socket.
    Message {
        /// The connection.
        conn: ConnId,
        /// The message.
        message: WsMessage,
    },
    /// Bytes of an open stream's body arrived.
    Chunk {
        /// The connection.
        conn: ConnId,
        /// The bytes, after removal of any content coding.
        bytes: Vec<u8>,
    },
    /// The program closed a socket (§16.5).
    Closed {
        /// The connection.
        conn: ConnId,
        /// The close code.
        code: u16,
        /// The close reason.
        reason: String,
    },
    /// An open stream's response ended.
    Ended {
        /// The connection.
        conn: ConnId,
    },
}

/// An outbound request (§23.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundRequest {
    /// The method.
    pub method: String,
    /// The absolute URL.
    pub url: String,
    /// Header fields, in order.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

/// A mail message (§26.13): the parameters of `mail.send` or `mail.queue`,
/// and the sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    /// The sender, if the message has one: `mail.from` of `ryo.toml`, the
    /// default sender (§25.2), used for a message that names no sender of
    /// its own. No function of §26.13 lets a message name one, so it is
    /// `mail.from` whenever that is set (an SF candidate of T-CF-01).
    pub from: Option<String>,
    /// The recipient.
    pub to: String,
    /// Copies.
    pub cc: Vec<String>,
    /// Blind copies.
    pub bcc: Vec<String>,
    /// The address for replies, if the call gave one.
    pub reply_to: Option<String>,
    /// The subject.
    pub subject: String,
    /// The body: rendered markup (§14.7(7)) or plain text.
    pub body: String,
    /// Whether the body is markup.
    pub html: bool,
}

/// What the remote service answers to an outbound request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboundReply {
    /// A response.
    Response {
        /// The status.
        status: u16,
        /// Header fields.
        headers: Vec<(String, String)>,
        /// The body.
        body: Vec<u8>,
    },
    /// The connection fails (§23.3).
    ConnectionFailed,
    /// No response arrives within the call's timeout (§23.3); the driver
    /// treats the call as timed out without waiting.
    TimedOut,
}

/// The services an instance's outbound requests reach: the runner's stubs.
pub trait OutboundService: Send + Sync {
    /// The reply to `request`.
    fn respond(&self, request: &OutboundRequest) -> OutboundReply;
}
