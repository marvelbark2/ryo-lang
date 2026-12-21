//! A loaded case: what `case.toml` and the case's files say, validated.
//!
//! These types are produced only by the loader ([`super::load`]); they are
//! public so that tools can inspect a suite. Every struct and enum here is
//! `#[non_exhaustive]`, so the format can grow without breaking readers,
//! except [`Kind`]: its four values are the four kinds the plan fixes (ch.
//! 6.2), and readers may match on it exhaustively.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use super::driver::{ConnKind, HttpVersion, Input};
use super::mode::{ModeSet, Need};
use super::program::Program;
use super::template::Template;
use super::time::Instant;

/// The four kinds of case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The program checks; optionally its tests, required warnings and
    /// surface.
    Accept,
    /// The program is rejected by exactly the expected rules (§1.3(1)).
    Reject,
    /// Inputs and expected outputs of functions of the program.
    Vectors,
    /// A sequence of requests and other steps against the started program.
    Script,
}

impl Kind {
    /// The kind's name in `case.toml`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Kind::Accept => "accept",
            Kind::Reject => "reject",
            Kind::Vectors => "vectors",
            Kind::Script => "script",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One conformance case.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Case {
    /// The case's directory relative to the suite's root, with `/`
    /// (`24-codecs/json/decimal-as-string`).
    pub id: String,
    /// A one-line description.
    pub title: Option<String>,
    /// The rules the case tests: ids of `spec/rules.json`, in the order
    /// written.
    pub rules: Vec<String>,
    /// The specification issues the case depends on: `SF-NN` (plan ch. 19)
    /// and `SFI-NN` (the implementation's issue ledger), as written.
    pub issues: Vec<String>,
    /// The modes the case runs in, when it executes.
    pub modes: ModeSet,
    /// What the case needs from its environment, sorted.
    pub needs: Vec<Need>,
    /// The program.
    pub program: Program,
    /// The environment of its executions.
    pub setup: SetupSpec,
    /// What is expected, by kind.
    pub body: CaseBody,
}

impl Case {
    /// The case's kind.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self.body {
            CaseBody::Accept(_) => Kind::Accept,
            CaseBody::Reject(_) => Kind::Reject,
            CaseBody::Vectors(_) => Kind::Vectors,
            CaseBody::Script(_) => Kind::Script,
        }
    }

    /// Whether the case executes the program (and so runs once per mode),
    /// rather than only checking it.
    #[must_use]
    pub fn executes(&self) -> bool {
        match &self.body {
            CaseBody::Accept(a) => a.tests.is_some(),
            CaseBody::Reject(_) => false,
            CaseBody::Vectors(_) | CaseBody::Script(_) => true,
        }
    }

    /// Whether the case has `need`.
    #[must_use]
    pub fn needs(&self, need: Need) -> bool {
        self.needs.contains(&need)
    }
}

/// The `[setup]` of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SetupSpec {
    /// Where the controlled clock starts.
    pub clock: Instant,
    /// Environment variables, sorted by name.
    pub env: Vec<(String, String)>,
}

/// What a case expects, by kind.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum CaseBody {
    /// See [`Accept`].
    Accept(Accept),
    /// See [`Reject`].
    Reject(Reject),
    /// See [`Vectors`].
    Vectors(Vectors),
    /// See [`Script`].
    Script(Script),
}

/// An accept case.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Accept {
    /// If given, rules that the check's warnings must name, sorted: each of
    /// them must be named by a warning, and other warnings may appear
    /// (§1.3(1) does not make warnings observable, and §33.4(1) lets a
    /// release add warnings; see the crate documentation).
    pub warnings: Option<Vec<String>>,
    /// If given, the exact bytes of `ryo.surface` (§29.3).
    pub surface: Option<Vec<u8>>,
    /// If given, the program's `test` declarations are run in each mode.
    pub tests: Option<TestsExpect>,
}

/// What the tests of an accept case must do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TestsExpect {
    /// There is at least one test, and every test passes.
    AllPass,
    /// Exactly these tests exist, each ending as given.
    Each(BTreeMap<String, TestExpect>),
}

/// How one test must end.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TestExpect {
    /// It passes.
    Pass,
    /// It fails, in any way.
    Fail,
    /// It fails on an expectation (§29.6(4)).
    Expectation,
    /// It fails with this error.
    Throws(String),
    /// It fails with this fault.
    Fault(String),
}

/// A reject case.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Reject {
    /// The exact set of rules named by the check's errors, sorted.
    pub rejected_by: Vec<String>,
    /// If given, rules that its warnings must name, sorted, as for
    /// [`Accept::warnings`].
    pub warnings: Option<Vec<String>>,
}

/// A vectors case.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Vectors {
    /// The vectors, in the order written.
    pub vectors: Vec<Vector>,
}

/// One vector: a call and its expected outcome.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Vector {
    /// The vector's name, unique in its case.
    pub name: String,
    /// The function called.
    pub call: String,
    /// Its argument.
    pub input: Option<Input>,
    /// The expected outcome.
    pub expect: CallExpect,
}

/// The expected outcome of a call.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum CallExpect {
    /// It returns this output.
    Returns(OutputExpect),
    /// It returns nothing.
    ReturnsNothing,
    /// It throws the named error, whose encoding matches the template if one
    /// is given.
    Throws {
        /// The error's name.
        name: String,
        /// The error's JSON encoding.
        error: Option<Template>,
    },
    /// It raises the named fault.
    Faults(String),
    /// It ends exactly as a call of the named function with the same input
    /// ends: two computations of one value that §29.8(2) requires to agree,
    /// such as one in the program and one by the database.
    AgreesWith(String),
    /// It returns, whatever it returns (the default of a script's `call`).
    Succeeds,
}

/// An expected [`super::driver::Output`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum OutputExpect {
    /// A data value's JSON encoding.
    Json(Template),
    /// Serialised markup.
    Html(Template),
    /// Exactly these bytes.
    Bytes(Vec<u8>),
}

/// A script case.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Script {
    /// Whether the program's startup must fail (§11.2). Such a script has no
    /// steps.
    pub start_fails: bool,
    /// The steps, in order.
    pub steps: Vec<Step>,
}

/// One step of a script.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Step {
    /// The step's position, counted from 1.
    pub index: usize,
    /// What it does.
    pub action: Action,
}

/// What a step does.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Action {
    /// Send a request and compare its response.
    Request {
        /// The request.
        request: RequestSpec,
        /// The expected response.
        expect: Option<ResponseExpect>,
    },
    /// Send requests at once; their responses match the expectations in
    /// some order.
    Concurrent {
        /// The requests.
        requests: Vec<RequestSpec>,
        /// One expectation for each request, matched in any order.
        expect: Vec<ResponseExpect>,
    },
    /// Open a socket or a stream.
    Open {
        /// The request.
        request: RequestSpec,
        /// Socket or stream.
        kind: ConnKind,
        /// The script's name for the connection.
        conn: String,
        /// The expected head (or complete response, if refused).
        expect: Option<ResponseExpect>,
    },
    /// Send a socket message.
    Send {
        /// The connection.
        conn: String,
        /// The message.
        message: MessageTemplate,
    },
    /// Close a connection from the client's side.
    Close {
        /// The connection.
        conn: String,
        /// The close code.
        code: u16,
        /// The close reason.
        reason: String,
    },
    /// Call a function as a committed turn.
    Call {
        /// The function.
        function: String,
        /// Its argument.
        input: Option<Input>,
        /// The expected outcome.
        expect: CallExpect,
    },
    /// Move the controlled clock forward.
    Advance(Duration),
    /// Run the due stored runs.
    RunJobs,
    /// Refuse the next commits with a serialization failure.
    RefuseCommits(u32),
    /// Answer matching outbound requests from now on.
    Stub(Stub),
    /// The commits since the last such step.
    ExpectCommits(EntriesExpect<CommitExpect>),
    /// The events stored since the last such step.
    ExpectEvents(EntriesExpect<EventExpect>),
    /// The job runs stored since the last such step.
    ExpectJobs(EntriesExpect<JobExpect>),
    /// The messages published since the last such step.
    ExpectPublished(EntriesExpect<PublishedExpect>),
    /// The outbound requests sent since the last such step.
    ExpectOutbound(EntriesExpect<OutboundExpect>),
    /// The mail sent since the last such step.
    ExpectMail(EntriesExpect<MailExpect>),
    /// The messages a socket received since the last such step for it, and
    /// optionally the program's close of it.
    ExpectMessages {
        /// The connection.
        conn: String,
        /// The messages.
        messages: EntriesExpect<MessageTemplate>,
        /// If given, the program closed the socket with this code.
        closed: Option<u16>,
    },
    /// The body bytes a stream received since the last such step for it.
    ExpectBody {
        /// The connection.
        conn: String,
        /// The bytes, as one template over their concatenation.
        body: Template,
        /// Whether the response must have ended.
        ended: bool,
    },
    /// Two or more sockets received the same messages in the same order
    /// since the last expectation of their messages (§16.6(4)).
    ExpectSameMessages(Vec<String>),
    /// The rows of an application table, in any order.
    ExpectTable {
        /// The table's stored name.
        table: String,
        /// The rows.
        rows: Vec<RowExpect>,
    },
    /// Labelled occurrences happened in this order (§1.3(7)).
    ExpectOrder(Vec<String>),
}

/// A request to build at run time.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RequestSpec {
    /// The method.
    pub method: String,
    /// The target.
    pub target: Template,
    /// Header fields.
    pub headers: Vec<(String, Template)>,
    /// The body.
    pub body: BodySpec,
    /// The HTTP version, if named.
    pub version: Option<HttpVersion>,
    /// The label of the response, for [`Action::ExpectOrder`].
    pub label: Option<String>,
}

/// A request body.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum BodySpec {
    /// Bytes (with variables replaced).
    Bytes(Template),
    /// A form, encoded as `application/x-www-form-urlencoded` after its
    /// variables are replaced.
    Form(Vec<(Template, Template)>),
}

/// The expected parts of a response. What is left out is not compared.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ResponseExpect {
    /// The status.
    pub status: Option<u16>,
    /// Every observable header field, as a multiset.
    pub headers: Option<Vec<(String, Template)>>,
    /// Header fields that must be among the observable ones.
    pub headers_include: Vec<(String, Template)>,
    /// Header names that must not appear.
    pub headers_absent: Vec<String>,
    /// The body.
    pub body: Option<Template>,
}

/// Expected journal entries of one kind. In every entry, a field left out
/// (`None`) is not compared: `{}` expects one entry of the kind, whatever it
/// holds.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EntriesExpect<T> {
    /// The entries.
    pub entries: Vec<Labelled<T>>,
    /// Whether they must come in the order listed: `ordered = true` on the
    /// step, the default for the messages of a socket only.
    pub ordered: bool,
}

/// An expectation with an optional label.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Labelled<T> {
    /// The label given to what it matches. Only where the entry matched is
    /// determined: in a list of one entry, or one with `ordered = true`.
    pub label: Option<String>,
    /// The expectation.
    pub expect: T,
}

/// An expected commit.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CommitExpect {
    /// The tables written, sorted and not empty, if compared.
    pub tables: Option<Vec<String>>,
}

/// An expected stored event.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EventExpect {
    /// The event's name, if compared.
    pub name: Option<String>,
    /// Its encoding, if compared.
    pub value: Option<Template>,
}

/// An expected stored job run.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct JobExpect {
    /// The job's name, if compared.
    pub name: Option<String>,
    /// Its arguments, if compared.
    pub args: Option<Template>,
    /// Its due time, if compared.
    pub at: Option<Instant>,
}

/// An expected published message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct PublishedExpect {
    /// The topic, if compared.
    pub topic: Option<String>,
    /// The key's encoding, if compared.
    pub key: Option<Template>,
    /// The message's encoding, if compared.
    pub message: Option<Template>,
}

/// An expected outbound request.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct OutboundExpect {
    /// The method, if compared.
    pub method: Option<String>,
    /// The URL, if compared.
    pub url: Option<Template>,
    /// Header fields that must be among the request's.
    pub headers_include: Vec<(String, Template)>,
    /// The body, if compared.
    pub body: Option<Template>,
}

/// An expected mail message.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct MailExpect {
    /// The recipient, if compared.
    pub to: Option<Template>,
    /// The subject, if compared.
    pub subject: Option<Template>,
    /// The body, if compared.
    pub body: Option<Template>,
}

/// A socket message to send or to expect.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MessageTemplate {
    /// A text message.
    Text(Template),
    /// A binary message, exactly.
    Binary(Vec<u8>),
}

/// An expected row: the listed columns only; `None` expects null.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RowExpect {
    /// Columns by stored name, sorted.
    pub columns: Vec<(String, Option<Template>)>,
}

/// An outbound stub.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Stub {
    /// The method matched.
    pub method: String,
    /// The URL matched.
    pub url: Template,
    /// How many requests it answers; `None` for any number.
    pub times: Option<u32>,
    /// The reply.
    pub reply: StubReply,
}

/// What a stub answers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum StubReply {
    /// A response.
    Response {
        /// The status.
        status: u16,
        /// Header fields.
        headers: Vec<(String, Template)>,
        /// The body.
        body: Template,
    },
    /// The connection fails.
    ConnectionFailed,
    /// The call times out.
    TimedOut,
}
