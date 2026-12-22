//! Statements, flights and their replies.

use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::error::{DbError, ErrorKind, Severity, SqlState};
use super::value::{Params, ParamsView, StatementResult, TypeOid};

/// The most parameters one statement can have: the protocol counts them in
/// 16 bits (the live suite binds this many).
pub const MAX_PARAMS: usize = 65_535;

/// The longest protocol message the server accepts from a client, counting
/// the 4-byte length but not the type byte: PostgreSQL's
/// `PQ_LARGE_MESSAGE_LIMIT` (taken from the server's source, not exercised
/// by a test: a 1 GiB message is beyond this crate's test budget). A
/// statement's `Parse` and each of its `Bind`s must fit.
///
/// A connection holds what the server sends to the same number. The server
/// itself counts its limit without the length, so the longest message it can
/// make is 4 bytes longer, and is refused.
pub const MAX_MESSAGE_LEN: usize = 0x3FFF_FFFE;

/// The longest name the server keeps (`NAMEDATALEN - 1`), in bytes: the
/// bound on a `NOTIFY` channel and on the statement names implementations
/// choose.
pub const MAX_IDENTIFIER_LEN: usize = 63;

/// The longest `NOTIFY` payload, in bytes: the server requires fewer than
/// 8000 (checked by the live suite).
pub const MAX_NOTIFY_PAYLOAD: usize = 7_999;

/// The statement a [`StepView::Notify`] step runs, with the channel and the
/// payload bound as `text` parameters.
pub const NOTIFY_SQL: &str = "SELECT pg_notify($1, $2)";

/// Why a [`Statement`] could not be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementError {
    /// The text contains a NUL byte, which the protocol cannot carry.
    Nul {
        /// The byte offset of the first NUL.
        offset: usize,
    },
    /// More than [`MAX_PARAMS`] parameter types.
    TooManyParams {
        /// The number given.
        count: usize,
    },
    /// The `Parse` message would exceed [`MAX_MESSAGE_LEN`].
    TooLong {
        /// The length the message would have.
        len: usize,
    },
}

impl fmt::Display for StatementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StatementError::Nul { offset } => {
                write!(f, "statement text has a NUL at byte {offset}")
            }
            StatementError::TooManyParams { count } => {
                write!(f, "{count} parameters; at most {MAX_PARAMS}")
            }
            StatementError::TooLong { len } => {
                write!(
                    f,
                    "statement message of {len} bytes; at most {MAX_MESSAGE_LEN}"
                )
            }
        }
    }
}

impl std::error::Error for StatementError {}

/// The text of a statement and the types of its parameters.
///
/// A statement is identified by its content: two statements with the same
/// text and parameter types are equal, wherever they were made. That is what
/// lets an implementation prepare each distinct statement once on each
/// connection and find it again for a statement assembled anew (plan
/// ch. 4.9), without handing out handles bound to one connection. The hash
/// is computed once, when the statement is made; [`Statement::fingerprint`]
/// exposes it (it is not unique: a cache compares content as well).
///
/// A statement is shared as `Arc<Statement>`. Each flight that runs it
/// holds a clone, so a worker should keep its own `Arc` of each statement
/// (a table per worker thread, built from the image's plans): the
/// reference counts then stay on that worker's core rather than on one
/// cache line every worker writes.
#[derive(Clone)]
pub struct Statement {
    text: Box<str>,
    param_types: Box<[TypeOid]>,
    fingerprint: u64,
}

impl Statement {
    /// A statement of `text` whose parameters `$1`, `$2`, … have the given
    /// types. [`TypeOid::UNSPECIFIED`] lets the server infer a type, which
    /// only [`Database::describe`](crate::api::Database::describe) admits.
    pub fn new(
        text: impl Into<Box<str>>,
        param_types: impl Into<Box<[TypeOid]>>,
    ) -> Result<Statement, StatementError> {
        let text = text.into();
        let param_types = param_types.into();
        if let Some(offset) = text.bytes().position(|b| b == 0) {
            return Err(StatementError::Nul { offset });
        }
        if param_types.len() > MAX_PARAMS {
            return Err(StatementError::TooManyParams {
                count: param_types.len(),
            });
        }
        // Length, statement name and NUL, text and NUL, count, types.
        let len = 4 + (MAX_IDENTIFIER_LEN + 1) + text.len() + 1 + 2 + 4 * param_types.len();
        if len > MAX_MESSAGE_LEN {
            return Err(StatementError::TooLong { len });
        }
        let fingerprint = fingerprint(&text, &param_types);
        Ok(Statement {
            text,
            param_types,
            fingerprint,
        })
    }

    /// The text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The parameter types.
    pub fn param_types(&self) -> &[TypeOid] {
        &self.param_types
    }

    /// A 64-bit hash of the text and parameter types, the same in every
    /// process and on every platform.
    pub fn fingerprint(&self) -> u64 {
        self.fingerprint
    }
}

/// FNV-1a over the text, a separator and the types: dependency-free, stable
/// across processes, and computed once per statement.
fn fingerprint(text: &str, types: &[TypeOid]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET;
    let mut feed = |byte: u8| hash = (hash ^ u64::from(byte)).wrapping_mul(PRIME);
    text.bytes().for_each(&mut feed);
    feed(0);
    for ty in types {
        ty.0.to_le_bytes().into_iter().for_each(&mut feed);
    }
    hash
}

impl PartialEq for Statement {
    fn eq(&self, other: &Statement) -> bool {
        self.fingerprint == other.fingerprint
            && self.text == other.text
            && self.param_types == other.param_types
    }
}

impl Eq for Statement {}

impl Hash for Statement {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.fingerprint);
    }
}

impl fmt::Debug for Statement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Statement")
            .field("text", &self.text)
            .field("param_types", &self.param_types)
            .finish()
    }
}

/// An isolation level (§19.7(1)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Isolation {
    /// `SERIALIZABLE`, the default of §19.1(1).
    Serializable,
    /// `REPEATABLE READ`.
    RepeatableRead,
    /// `READ COMMITTED`.
    ReadCommitted,
}

/// Whether a transaction may write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    /// `READ WRITE`.
    ReadWrite,
    /// `READ ONLY`.
    ReadOnly,
}

/// How a transaction begins: the step [`StepView::Begin`].
///
/// Which mode a turn uses is the transaction manager's decision (T-DR-01:
/// a read-write serializable transaction, or a read-only snapshot for a safe
/// route, §19.2); this type only names the modes PostgreSQL offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Begin {
    /// The isolation level.
    pub isolation: Isolation,
    /// Read-write or read-only.
    pub access: Access,
    /// `DEFERRABLE` (meaningful for a serializable read-only transaction).
    pub deferrable: bool,
}

impl Begin {
    /// A transaction of `isolation` and `access`, not deferrable.
    pub const fn new(isolation: Isolation, access: Access) -> Begin {
        Begin {
            isolation,
            access,
            deferrable: false,
        }
    }

    /// The same, deferrable.
    pub const fn deferrable(self) -> Begin {
        Begin {
            deferrable: true,
            ..self
        }
    }

    /// The statement that begins the transaction, every option written out,
    /// for example `BEGIN ISOLATION LEVEL SERIALIZABLE READ WRITE`.
    pub fn sql(&self) -> &'static str {
        use Access::*;
        use Isolation::*;
        match (self.isolation, self.access, self.deferrable) {
            (Serializable, ReadWrite, false) => "BEGIN ISOLATION LEVEL SERIALIZABLE READ WRITE",
            (Serializable, ReadWrite, true) => {
                "BEGIN ISOLATION LEVEL SERIALIZABLE READ WRITE DEFERRABLE"
            }
            (Serializable, ReadOnly, false) => "BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY",
            (Serializable, ReadOnly, true) => {
                "BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE"
            }
            (RepeatableRead, ReadWrite, false) => {
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ WRITE"
            }
            (RepeatableRead, ReadWrite, true) => {
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ WRITE DEFERRABLE"
            }
            (RepeatableRead, ReadOnly, false) => "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY",
            (RepeatableRead, ReadOnly, true) => {
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY DEFERRABLE"
            }
            (ReadCommitted, ReadWrite, false) => "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE",
            (ReadCommitted, ReadWrite, true) => {
                "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE DEFERRABLE"
            }
            (ReadCommitted, ReadOnly, false) => "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY",
            (ReadCommitted, ReadOnly, true) => {
                "BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY DEFERRABLE"
            }
        }
    }
}

/// A savepoint, by number. Its name is `ryo_sp_` and the number, so no text
/// from outside ever reaches the statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SavepointId(pub u32);

impl fmt::Display for SavepointId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ryo_sp_{}", self.0)
    }
}

/// The position of a statement among the statement steps of its flight,
/// from 0; returned by [`Flight::execute`] and used to find the statement's
/// result in the [`FlightReply`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatementSlot(pub usize);

/// Why a step could not be added to a [`Flight`]. The flight is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlightError {
    /// The number of parameters differs from the statement's.
    ParamCount {
        /// The statement's number of parameters.
        expected: usize,
        /// The number given.
        found: usize,
    },
    /// A parameter's type differs from the statement's.
    ParamType {
        /// The parameter, from 0.
        index: usize,
        /// The statement's type.
        expected: TypeOid,
        /// The type given.
        found: TypeOid,
    },
    /// The statement leaves a parameter type unspecified, so its value
    /// cannot be encoded in binary.
    UnspecifiedParamType {
        /// The parameter, from 0.
        index: usize,
    },
    /// The `Bind` message would exceed [`MAX_MESSAGE_LEN`].
    MessageTooLong {
        /// The length the message would have.
        len: usize,
    },
    /// The channel is empty, longer than [`MAX_IDENTIFIER_LEN`] bytes, or
    /// contains a NUL.
    NotifyChannel,
    /// The payload is longer than [`MAX_NOTIFY_PAYLOAD`] bytes or contains a
    /// NUL.
    NotifyPayload {
        /// The payload's length in bytes.
        len: usize,
    },
    /// A `Begin` step that would not be the first step.
    BeginNotFirst,
    /// A step after `Commit` or `Rollback`, which end a flight.
    AfterEnd,
}

impl fmt::Display for FlightError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlightError::ParamCount { expected, found } => {
                write!(f, "{found} parameters for a statement of {expected}")
            }
            FlightError::ParamType {
                index,
                expected,
                found,
            } => write!(
                f,
                "parameter {index} is {found:?}; the statement says {expected:?}"
            ),
            FlightError::UnspecifiedParamType { index } => {
                write!(
                    f,
                    "the statement leaves the type of parameter {index} unspecified"
                )
            }
            FlightError::MessageTooLong { len } => {
                write!(f, "bind message of {len} bytes; at most {MAX_MESSAGE_LEN}")
            }
            FlightError::NotifyChannel => f.write_str("invalid NOTIFY channel"),
            FlightError::NotifyPayload { len } => {
                write!(
                    f,
                    "NOTIFY payload of {len} bytes; at most {MAX_NOTIFY_PAYLOAD}, no NUL"
                )
            }
            FlightError::BeginNotFirst => f.write_str("Begin must be the first step of a flight"),
            FlightError::AfterEnd => f.write_str("Commit or Rollback must be the last step"),
        }
    }
}

impl std::error::Error for FlightError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Begin(Begin),
    Execute {
        statement: Arc<Statement>,
        first: usize,
        count: usize,
    },
    Savepoint(SavepointId),
    Release(SavepointId),
    RollbackTo(SavepointId),
    Notify {
        channel: Box<str>,
        payload: Box<str>,
    },
    Commit,
    Rollback,
}

/// A step of a flight, as implementations read it.
#[derive(Clone, Copy, Debug)]
pub enum StepView<'a> {
    /// Begins a transaction: [`Begin::sql`].
    Begin(Begin),
    /// Runs a statement with its parameters, binary in and binary out.
    Execute {
        /// The statement.
        statement: &'a Arc<Statement>,
        /// Its position among the flight's statements.
        slot: StatementSlot,
        /// Its parameters, whose types equal the statement's.
        params: ParamsView<'a>,
    },
    /// `SAVEPOINT ryo_sp_n`.
    Savepoint(SavepointId),
    /// `RELEASE SAVEPOINT ryo_sp_n`.
    Release(SavepointId),
    /// `ROLLBACK TO SAVEPOINT ryo_sp_n`.
    RollbackTo(SavepointId),
    /// [`NOTIFY_SQL`] with the channel and payload as `text` parameters.
    /// Delivered by the server at commit, or at once outside a transaction.
    Notify {
        /// The channel, 1 to [`MAX_IDENTIFIER_LEN`] bytes.
        channel: &'a str,
        /// The payload, at most [`MAX_NOTIFY_PAYLOAD`] bytes.
        payload: &'a str,
    },
    /// `COMMIT`. Always the last step.
    Commit,
    /// `ROLLBACK`. Always the last step.
    Rollback,
}

impl<'a> StepView<'a> {
    /// The SQL the step runs: the statement's text for
    /// [`StepView::Execute`], [`NOTIFY_SQL`] for [`StepView::Notify`], the
    /// control statement otherwise.
    pub fn sql(&self) -> Cow<'a, str> {
        match self {
            StepView::Begin(begin) => Cow::Borrowed(begin.sql()),
            StepView::Execute { statement, .. } => Cow::Borrowed(statement.text()),
            StepView::Savepoint(id) => Cow::Owned(format!("SAVEPOINT {id}")),
            StepView::Release(id) => Cow::Owned(format!("RELEASE SAVEPOINT {id}")),
            StepView::RollbackTo(id) => Cow::Owned(format!("ROLLBACK TO SAVEPOINT {id}")),
            StepView::Notify { .. } => Cow::Borrowed(NOTIFY_SQL),
            StepView::Commit => Cow::Borrowed("COMMIT"),
            StepView::Rollback => Cow::Borrowed("ROLLBACK"),
        }
    }
}

/// Several statements sent together and answered together.
///
/// A flight is the unit of a round trip. Implementations send all its steps
/// in one write, each as one statement of the extended protocol, followed by
/// a single `Sync`, and read the replies up to the one `ReadyForQuery` (the
/// spike SP-2 in the crate documentation shows this is one write and one
/// round trip). Because there is one `Sync`:
///
/// - the steps run in order, and after the first step that fails the server
///   skips the rest ([`StepOutcome::Skipped`]);
/// - a flight sent while no transaction is open and without
///   [`Flight::begin`] runs as one implicit transaction: if a step fails,
///   the steps before it are rolled back too, and the steps commit together
///   at the `Sync`, after the last step was answered (so a flight can fail
///   there: [`FlightReply::failed_at_sync`]);
/// - a flight with no steps is a `Sync` alone: it runs nothing and reports
///   the connection's transaction status.
///
/// Two structural rules govern the steps: `Begin` can only be the first
/// step, and `Commit` or `Rollback` only the last. They constrain steps, not
/// what a statement's text does: the text of a [`StepView::Execute`] step is
/// not parsed (the language does not parse SQL either, §20.1(1)), so a
/// statement that is itself transaction control (`COMMIT`, `ROLLBACK`,
/// `BEGIN`, `SAVEPOINT`) is sent as written and is not seen by the rules,
/// by [`Flight::commit_step`], [`Flight::may_commit_at_sync`],
/// [`FlightReply::committed`] or [`FlightReply::commit_in_doubt`].
/// Keeping such statements out of a turn is the caller's responsibility;
/// [`FlightReply::status`] reports the transaction status the server gave
/// after the flight, from which the caller can tell that the transaction
/// ended or began where it did not expect.
///
/// Parameters are copied into the flight's own buffer and checked against
/// the statement when they are added; [`Flight::clear`] keeps the
/// allocations for the next flight.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Flight {
    steps: Vec<Step>,
    params: Params,
    statements: usize,
}

impl Flight {
    /// An empty flight.
    pub fn new() -> Flight {
        Flight::default()
    }

    /// Adds `Begin`, which must be the first step.
    pub fn begin(&mut self, begin: Begin) -> Result<&mut Flight, FlightError> {
        if !self.steps.is_empty() {
            return Err(FlightError::BeginNotFirst);
        }
        Ok(self.push(Step::Begin(begin)))
    }

    /// Adds a statement with its parameters, which must match the
    /// statement's parameter types exactly.
    pub fn execute(
        &mut self,
        statement: &Arc<Statement>,
        params: &Params,
    ) -> Result<StatementSlot, FlightError> {
        self.check_open()?;
        check_params(statement, params)?;
        let first = self.params.len();
        self.params.extend_from(params);
        self.steps.push(Step::Execute {
            statement: Arc::clone(statement),
            first,
            count: params.len(),
        });
        self.statements += 1;
        Ok(StatementSlot(self.statements - 1))
    }

    /// Adds `SAVEPOINT`.
    pub fn savepoint(&mut self, id: SavepointId) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        Ok(self.push(Step::Savepoint(id)))
    }

    /// Adds `RELEASE SAVEPOINT`.
    pub fn release(&mut self, id: SavepointId) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        Ok(self.push(Step::Release(id)))
    }

    /// Adds `ROLLBACK TO SAVEPOINT`.
    pub fn rollback_to(&mut self, id: SavepointId) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        Ok(self.push(Step::RollbackTo(id)))
    }

    /// Adds a notification on `channel` (see [`StepView::Notify`]).
    pub fn notify(&mut self, channel: &str, payload: &str) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        if channel.is_empty() || channel.len() > MAX_IDENTIFIER_LEN || channel.contains('\0') {
            return Err(FlightError::NotifyChannel);
        }
        if payload.len() > MAX_NOTIFY_PAYLOAD || payload.contains('\0') {
            return Err(FlightError::NotifyPayload { len: payload.len() });
        }
        Ok(self.push(Step::Notify {
            channel: channel.into(),
            payload: payload.into(),
        }))
    }

    /// Adds `COMMIT`, which ends the flight.
    pub fn commit(&mut self) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        Ok(self.push(Step::Commit))
    }

    /// Adds `ROLLBACK`, which ends the flight.
    pub fn rollback(&mut self) -> Result<&mut Flight, FlightError> {
        self.check_open()?;
        Ok(self.push(Step::Rollback))
    }

    /// The number of steps.
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Whether there are no steps.
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// The number of statement steps.
    pub fn statement_count(&self) -> usize {
        self.statements
    }

    /// The `index`th step, if there is one.
    pub fn step(&self, index: usize) -> Option<StepView<'_>> {
        let slot = self.steps[..index.min(self.steps.len())]
            .iter()
            .filter(|step| matches!(step, Step::Execute { .. }))
            .count();
        self.steps.get(index).map(|step| self.view(step, slot))
    }

    /// The steps in order.
    pub fn steps(&self) -> impl Iterator<Item = StepView<'_>> + '_ {
        let mut slot = 0;
        self.steps.iter().map(move |step| {
            let view = self.view(step, slot);
            if matches!(step, Step::Execute { .. }) {
                slot += 1;
            }
            view
        })
    }

    /// The index of the `Commit` step, if the flight has one.
    pub fn commit_step(&self) -> Option<usize> {
        match self.steps.last() {
            Some(Step::Commit) => Some(self.steps.len() - 1),
            _ => None,
        }
    }

    /// Whether the flight can run as an implicit transaction, committing at
    /// its `Sync`: it has a step, and no `Begin`, `Commit` or `Rollback`
    /// step. Whether it does depends on the connection: only when it is
    /// sent with no transaction open.
    pub fn may_commit_at_sync(&self) -> bool {
        !matches!(self.steps.first(), None | Some(Step::Begin(_)))
            && !matches!(self.steps.last(), Some(Step::Commit | Step::Rollback))
    }

    /// Removes every step, keeping the allocations.
    pub fn clear(&mut self) {
        self.steps.clear();
        self.params.clear();
        self.statements = 0;
    }

    fn push(&mut self, step: Step) -> &mut Flight {
        self.steps.push(step);
        self
    }

    fn check_open(&self) -> Result<(), FlightError> {
        match self.steps.last() {
            Some(Step::Commit | Step::Rollback) => Err(FlightError::AfterEnd),
            _ => Ok(()),
        }
    }

    fn view<'a>(&'a self, step: &'a Step, slot: usize) -> StepView<'a> {
        match step {
            Step::Begin(begin) => StepView::Begin(*begin),
            Step::Execute {
                statement,
                first,
                count,
            } => StepView::Execute {
                statement,
                slot: StatementSlot(slot),
                params: self.params.view(*first..*first + *count),
            },
            Step::Savepoint(id) => StepView::Savepoint(*id),
            Step::Release(id) => StepView::Release(*id),
            Step::RollbackTo(id) => StepView::RollbackTo(*id),
            Step::Notify { channel, payload } => StepView::Notify { channel, payload },
            Step::Commit => StepView::Commit,
            Step::Rollback => StepView::Rollback,
        }
    }
}

fn check_params(statement: &Statement, params: &Params) -> Result<(), FlightError> {
    let types = statement.param_types();
    if let Some(index) = types.iter().position(|ty| *ty == TypeOid::UNSPECIFIED) {
        return Err(FlightError::UnspecifiedParamType { index });
    }
    if types.len() != params.len() {
        return Err(FlightError::ParamCount {
            expected: types.len(),
            found: params.len(),
        });
    }
    // Length, portal and statement names with NULs, one format code, the
    // values (each with its length), one result format code.
    let mut len = 4 + 1 + (MAX_IDENTIFIER_LEN + 1) + 2 + 2 + 2 + 2 + 2;
    for (index, (param, expected)) in params.iter().zip(types).enumerate() {
        if param.ty != *expected {
            return Err(FlightError::ParamType {
                index,
                expected: *expected,
                found: param.ty,
            });
        }
        len += 4 + param.value.map_or(0, <[u8]>::len);
    }
    if len > MAX_MESSAGE_LEN {
        return Err(FlightError::MessageTooLong { len });
    }
    Ok(())
}

impl fmt::Debug for Flight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.steps()).finish()
    }
}

/// A flight of exactly one statement and nothing else: what the shared lane
/// accepts ([`Database::run_shared`](crate::api::Database::run_shared)).
///
/// The type keeps a second statement and the flight's control steps
/// (`Begin`, savepoints, `Notify`, `Commit`, `Rollback`) off the shared
/// lane. It does not inspect the statement's text (see [`Flight`]): a
/// statement whose text is `BEGIN`, or that changes session state (`SET`,
/// `set_config`, an advisory lock, a temporary table), is accepted here.
/// What the lane does with a statement that leaves a transaction open is
/// part of [`Database::run_shared`](crate::api::Database::run_shared)'s
/// contract; session state is not visible to the client.
#[derive(Clone, PartialEq, Eq)]
pub struct SingleStatement {
    statement: Arc<Statement>,
    flight: Flight,
}

impl SingleStatement {
    /// The statement with its parameters, checked as [`Flight::execute`]
    /// checks them.
    pub fn new(
        statement: &Arc<Statement>,
        params: &Params,
    ) -> Result<SingleStatement, FlightError> {
        let mut flight = Flight::new();
        flight.execute(statement, params)?;
        Ok(SingleStatement {
            statement: Arc::clone(statement),
            flight,
        })
    }

    /// The statement.
    pub fn statement(&self) -> &Arc<Statement> {
        &self.statement
    }

    /// The one-step flight, for an implementation's encoder.
    pub fn as_flight(&self) -> &Flight {
        &self.flight
    }
}

impl fmt::Debug for SingleStatement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SingleStatement")
            .field(&self.flight)
            .finish()
    }
}

/// The state of a connection's transaction, as the server's
/// `ReadyForQuery` reports it, or [`TxStatus::Broken`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TxStatus {
    /// No transaction is open (`I`).
    Idle,
    /// A transaction is open (`T`).
    InTransaction,
    /// A transaction is open and has failed (`E`): until `ROLLBACK` or
    /// `ROLLBACK TO SAVEPOINT`, every statement fails.
    Failed,
    /// The connection is gone ([`ErrorKind::ConnectionLost`]); any
    /// transaction on it is over.
    Broken,
}

impl TxStatus {
    /// The status a `ReadyForQuery` byte reports: `I`, `T` or `E`.
    pub fn from_ready_for_query(byte: u8) -> Option<TxStatus> {
        match byte {
            b'I' => Some(TxStatus::Idle),
            b'T' => Some(TxStatus::InTransaction),
            b'E' => Some(TxStatus::Failed),
            _ => None,
        }
    }
}

/// The first failure of a flight: the step it happened at and the error.
///
/// `in_doubt` says whether the steps from `step` on may have run, and, for
/// a failure at the flight's `Sync` ([`FlightReply::failed_at_sync`]),
/// whether the implicit transaction may have committed there. One rule
/// decides it, and every implementation follows it:
///
/// - **Not in doubt** when the server reported the failure as an error of
///   severity `ERROR` (any kind but
///   [`ConnectionLost`](ErrorKind::ConnectionLost)), a `COMMIT` answered
///   `ROLLBACK` included: that step did not take effect and the server ran
///   none after it. If the connection is then lost before the flight's
///   `ReadyForQuery`, the failure stays the server's error, not in doubt,
///   with status [`TxStatus::Broken`]. All this rests on a server that keeps
///   to the protocol, as PostgreSQL does, and skips to the `Sync`. One that
///   answers a later step after all has run more than its error admits: that
///   is a lost connection, in doubt from the step of the error on.
/// - **Not in doubt** when the flight was never sent: the deadline had
///   passed, the lease was already broken, there was no connection, a
///   `FATAL` that the server sent before the flight was read before any of
///   it was written, or a write failed and the implementation knows that
///   not one byte of the flight reached the socket. Such a failure is at
///   step 0 and is built by [`FlightReply::not_sent`].
/// - **In doubt** when the connection is lost at a step the server had not
///   answered: end of stream, an I/O error, a malformed message, or a
///   `FATAL` or `PANIC` from the server. A write that fails is such a loss,
///   at step 0, unless the implementation knows that no byte of the flight
///   reached the socket (the case above): a write can fail after part of
///   the flight went out, and that part may run. The steps from the failing
///   one were written and may have run, even when a `FATAL` or `PANIC` says
///   the session ended there: the message does not say how far the step
///   got, for example whether a `COMMIT` it answers had already reached the
///   server's log. This is the reading that promises less, and it reports
///   more doubt than there is: the live suite sends a step that terminates
///   its own backend inside a transaction, before the `COMMIT`, and the
///   reply is in doubt although the server rolled the transaction back.
/// - After **every step was answered**, a lost connection is in doubt only
///   for a flight that ran as an implicit transaction (sent with no
///   transaction open, and with no `Begin`, `Commit` or `Rollback` step),
///   because such a flight commits at its `Sync`. Otherwise nothing is left
///   to happen at the `Sync`, and the failure is not in doubt.
/// - On the shared lane, two more cases are in doubt
///   ([`Database::run_shared`](crate::api::Database::run_shared)): the lane
///   stopped waiting for a statement it had sent, or it closed a connection
///   that a statement left in a transaction.
///
/// # Statements that commit while they run
///
/// An error undoes what the server has not committed yet. With no
/// transaction open, some statements commit by themselves on their way: a
/// procedure or a `DO` block with a `COMMIT` in it, `CREATE INDEX
/// CONCURRENTLY`. If such a statement fails later on, or a step after it
/// does, the failure is not in doubt, and still what was committed stays:
/// rows, an invalid index, the work of the steps before it in the flight.
/// The client does not read the text of a statement and cannot tell. Who
/// sends one must not take "not in doubt" for "nothing happened", nor send
/// it again on the strength of that.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    step: usize,
    error: DbError,
    in_doubt: bool,
}

impl Failure {
    /// A failure at `step` that the server reported, or that happened before
    /// anything was sent: no step after it ran, and it had no effect itself
    /// (but see [the statements that commit while they
    /// run](Failure#statements-that-commit-while-they-run)). A lost
    /// connection that is not in doubt belongs only to a flight that was
    /// never sent ([`FlightReply::not_sent`]): [`FlightReply::failed`]
    /// refuses it.
    pub fn new(step: usize, error: DbError) -> Failure {
        Failure {
            step,
            error,
            in_doubt: false,
        }
    }

    /// A failure at `step` after which the steps from `step` on may or may
    /// not have run. In a [`FlightReply`] the error's kind must be
    /// [`ConnectionLost`](ErrorKind::ConnectionLost) ([`FlightReply::failed`]
    /// checks): on a lease a deadline ends with the server's answer or with
    /// the connection closed, never with steps in doubt on a connection
    /// still in use. A [`Cancelled`](ErrorKind::Cancelled) failure in doubt
    /// is what [`Database::run_shared`](crate::api::Database::run_shared)
    /// reports when it stops waiting.
    pub fn in_doubt(step: usize, error: DbError) -> Failure {
        Failure {
            step,
            error,
            in_doubt: true,
        }
    }

    /// The index of the failing step in its flight; the flight's length for
    /// a failure at its `Sync`, after every step was answered
    /// ([`FlightReply::failed_at_sync`]).
    pub fn step(&self) -> usize {
        self.step
    }

    /// The error.
    pub fn error(&self) -> &DbError {
        &self.error
    }

    /// The error, by value.
    pub fn into_error(self) -> DbError {
        self.error
    }

    /// The error's class.
    pub fn kind(&self) -> ErrorKind {
        self.error.kind()
    }

    /// Whether the steps from [`Failure::step`] on may have run (see the
    /// type's documentation for when this is true).
    pub fn is_in_doubt(&self) -> bool {
        self.in_doubt
    }
}

/// What became of one step of a flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    /// The server ran it and answered. (Whether its effect lasts is the
    /// transaction's: see [`FlightReply::committed`].)
    Done,
    /// It is the step that failed. It had no effect, unless it is one of
    /// [the statements that commit while they
    /// run](Failure#statements-that-commit-while-they-run).
    Failed,
    /// An earlier step failed and the server did not run it.
    Skipped,
    /// The connection was lost: it may or may not have run.
    InDoubt,
}

/// Why a [`FlightReply`] could not be made, or why a failure of the shared
/// lane or of a description could not be recorded
/// ([`Recording`](crate::api::fake::Recording)): the parts do not fit the
/// flight or break the rules of [`Failure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplyError {
    /// The number of results is not the number of statements that ran.
    ResultCount {
        /// The number of statements before the failure (or in the flight).
        expected: usize,
        /// The number of results given.
        found: usize,
    },
    /// The failing step is not a step of the flight. (A flight with no steps
    /// fails at step 0; a failure after every step goes through
    /// [`FlightReply::failed_at_sync`]; a failure on the shared lane or of a
    /// description is always at step 0.)
    StepOutOfRange,
    /// A lost connection without status `Broken`, or `Broken` without a
    /// failure.
    BrokenMismatch,
    /// A failure in doubt of a kind that cannot be: in a flight's reply any
    /// kind but `ConnectionLost`; on the shared lane any kind but
    /// `ConnectionLost` or `Cancelled`.
    DoubtfulKind,
    /// A lost connection that is not in doubt, in a reply to a flight that
    /// was sent ([`FlightReply::failed`]): the flight, or part of it, went
    /// out, so the steps the server had not answered may have run. A flight
    /// none of which was written is [`FlightReply::not_sent`].
    LostWithoutDoubt,
    /// A failure at the `Sync` that only an implicit transaction can have
    /// (an error the server reported there, or a lost connection in doubt),
    /// for a flight that has no step, or has a `Begin`, `Commit` or
    /// `Rollback` step, and so commits nothing at its `Sync`.
    NoImplicitCommit,
    /// A flight that was not sent failing with neither `ConnectionLost` nor
    /// `Cancelled`, or with an error the server reported at severity
    /// `ERROR`: such an error answers a step, which needs the flight to have
    /// been sent ([`FlightReply::not_sent`]).
    NotSentKind,
    /// A failure of [`Database::describe`](crate::api::Database::describe)
    /// in doubt: a description has no effect, so nothing of it is in doubt.
    DescriptionInDoubt,
}

impl fmt::Display for ReplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplyError::ResultCount { expected, found } => {
                write!(f, "{found} results where {expected} statements ran")
            }
            ReplyError::StepOutOfRange => f.write_str("the failing step is not in the flight"),
            ReplyError::BrokenMismatch => {
                f.write_str("a lost connection needs status Broken, and Broken needs a failure")
            }
            ReplyError::DoubtfulKind => f.write_str(
                "only a lost connection (or, on the shared lane, a cancelled wait) leaves a statement in doubt",
            ),
            ReplyError::LostWithoutDoubt => f.write_str(
                "a connection lost after the flight was sent leaves the unanswered steps in doubt",
            ),
            ReplyError::NoImplicitCommit => f.write_str(
                "only a flight with statements and no Begin, Commit or Rollback commits at its Sync",
            ),
            ReplyError::NotSentKind => f.write_str(
                "a flight that was not sent fails only with a lost connection or a client-side cancellation",
            ),
            ReplyError::DescriptionInDoubt => {
                f.write_str("a description has no effect, so its failure is never in doubt")
            }
        }
    }
}

impl std::error::Error for ReplyError {}

/// The answer to a flight.
///
/// Steps succeed as a prefix: the results of the statements that ran, in
/// order, then at most one [`Failure`], then the transaction status after
/// the flight. A `Commit` step that the server answers with `ROLLBACK`
/// (the transaction had already failed) is reported as a failure of that
/// step, kind [`Other`](ErrorKind::Other) with SQLSTATE `25P02`, never as
/// success, so a turn never takes a rolled-back transaction for committed
/// (§19.2(3)).
///
/// The failure can also come after every step was answered, at the
/// flight's `Sync` ([`FlightReply::failed_at_sync`]): the connection was
/// lost before the `ReadyForQuery`, or the implicit transaction failed to
/// commit there (a deferred constraint, a serialization failure). Then
/// every step is [`StepOutcome::Done`] and a `Commit` step among them
/// committed ([`FlightReply::committed`]), although
/// [`FlightReply::is_ok`] is false.
///
/// A flight that was never sent is answered too, by
/// [`FlightReply::not_sent`]: a failure at step 0, not in doubt.
///
/// The reply records which step of its flight is the `Commit`, so
/// [`FlightReply::committed`] and [`FlightReply::commit_in_doubt`] need no
/// flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlightReply {
    results: Vec<StatementResult>,
    failure: Option<Failure>,
    status: TxStatus,
    commit_step: Option<usize>,
}

impl FlightReply {
    /// Every step ran: one result for each statement step. The status is
    /// not [`TxStatus::Broken`]: a connection lost before the flight's
    /// `ReadyForQuery` is a failure ([`FlightReply::failed_at_sync`]).
    pub fn completed(
        flight: &Flight,
        results: Vec<StatementResult>,
        status: TxStatus,
    ) -> Result<FlightReply, ReplyError> {
        if results.len() != flight.statement_count() {
            return Err(ReplyError::ResultCount {
                expected: flight.statement_count(),
                found: results.len(),
            });
        }
        if status == TxStatus::Broken {
            return Err(ReplyError::BrokenMismatch);
        }
        Ok(FlightReply {
            results,
            failure: None,
            status,
            commit_step: flight.commit_step(),
        })
    }

    /// The flight was sent, or part of it was, and failed at step
    /// `failure.step()`: one result for each statement step before it.
    ///
    /// Checked: the step is a step of the flight (step 0 for a flight with
    /// no steps); a lost connection has status [`TxStatus::Broken`]; only a
    /// lost connection is in doubt; and a lost connection is in doubt, at
    /// any step, step 0 included ([`ReplyError::LostWithoutDoubt`]): what
    /// was written may have run (the rules of [`Failure`]). A flight that
    /// was never sent is [`FlightReply::not_sent`]. Status `Broken` with a
    /// failure of another kind is the server's error followed by a lost
    /// connection.
    pub fn failed(
        flight: &Flight,
        results: Vec<StatementResult>,
        failure: Failure,
        status: TxStatus,
    ) -> Result<FlightReply, ReplyError> {
        let in_range = failure.step < flight.len() || (flight.is_empty() && failure.step == 0);
        if !in_range {
            return Err(ReplyError::StepOutOfRange);
        }
        let expected = flight.steps[..failure.step]
            .iter()
            .filter(|step| matches!(step, Step::Execute { .. }))
            .count();
        if results.len() != expected {
            return Err(ReplyError::ResultCount {
                expected,
                found: results.len(),
            });
        }
        check_failure(&failure.error, failure.in_doubt, status)?;
        if failure.kind() == ErrorKind::ConnectionLost && !failure.in_doubt {
            return Err(ReplyError::LostWithoutDoubt);
        }
        Ok(FlightReply {
            results,
            failure: Some(failure),
            status,
            commit_step: flight.commit_step(),
        })
    }

    /// The flight was never sent: no byte of it reached the server, so it
    /// ran nothing and nothing is in doubt. The failure is at step 0, with
    /// no results, and `status` is the connection's, which an unsent flight
    /// does not change.
    ///
    /// The error is [`Cancelled`](ErrorKind::Cancelled) when the deadline
    /// had passed before sending, or
    /// [`ConnectionLost`](ErrorKind::ConnectionLost), with status
    /// [`TxStatus::Broken`], when the lease was already broken, there was
    /// no connection, a `FATAL` that the server had sent earlier was read
    /// before anything was written, or a write failed and the
    /// implementation knows that not one byte of the flight reached the
    /// socket.
    ///
    /// Checked: the kind is one of those two, and the error is not one the
    /// server reported at severity `ERROR` (the server's `57014` included):
    /// such an error answers a step, so the flight was sent
    /// ([`ReplyError::NotSentKind`]); and a lost connection has status
    /// `Broken` ([`ReplyError::BrokenMismatch`]).
    pub fn not_sent(
        flight: &Flight,
        error: DbError,
        status: TxStatus,
    ) -> Result<FlightReply, ReplyError> {
        let answers_a_step = error.severity() == Some(Severity::Error);
        if answers_a_step
            || !matches!(
                error.kind(),
                ErrorKind::ConnectionLost | ErrorKind::Cancelled
            )
        {
            return Err(ReplyError::NotSentKind);
        }
        check_failure(&error, false, status)?;
        Ok(FlightReply {
            results: Vec::new(),
            failure: Some(Failure::new(0, error)),
            status,
            commit_step: flight.commit_step(),
        })
    }

    /// Every step was answered, and the flight failed after them, at its
    /// `Sync`: one result for each statement step, and a failure at step
    /// `flight.len()`.
    ///
    /// Two things happen there. The connection is lost before the
    /// `ReadyForQuery` (kind [`ConnectionLost`](ErrorKind::ConnectionLost),
    /// status [`TxStatus::Broken`]): `in_doubt` is true exactly when the
    /// flight ran as an implicit transaction, whose commit is at the `Sync`
    /// (see [`Failure`]). Or the server reports an error committing an
    /// implicit transaction there (a deferred constraint, a serialization
    /// failure), not in doubt. Checked as [`FlightReply::failed`] checks,
    /// and an error the server reported, or a failure in doubt, needs a
    /// flight that can be an implicit transaction: at least one step, and
    /// no `Begin`, `Commit` or `Rollback` step.
    pub fn failed_at_sync(
        flight: &Flight,
        results: Vec<StatementResult>,
        error: DbError,
        in_doubt: bool,
        status: TxStatus,
    ) -> Result<FlightReply, ReplyError> {
        if results.len() != flight.statement_count() {
            return Err(ReplyError::ResultCount {
                expected: flight.statement_count(),
                found: results.len(),
            });
        }
        check_failure(&error, in_doubt, status)?;
        let lost = error.kind() == ErrorKind::ConnectionLost;
        if (in_doubt || !lost) && !flight.may_commit_at_sync() {
            return Err(ReplyError::NoImplicitCommit);
        }
        Ok(FlightReply {
            results,
            failure: Some(Failure {
                step: flight.len(),
                error,
                in_doubt,
            }),
            status,
            commit_step: flight.commit_step(),
        })
    }

    /// The error an implementation reports for a `Commit` step answered with
    /// `ROLLBACK` (see the type's documentation).
    pub fn commit_rolled_back() -> DbError {
        DbError::server(
            SqlState::IN_FAILED_SQL_TRANSACTION,
            Severity::Error,
            "COMMIT was answered with ROLLBACK: the transaction had already failed",
        )
    }

    /// Whether every step ran and nothing failed after them. False for a
    /// failure at the `Sync` although every step is then
    /// [`StepOutcome::Done`]: to know whether a transaction committed, ask
    /// [`FlightReply::committed`].
    pub fn is_ok(&self) -> bool {
        self.failure.is_none()
    }

    /// The failure, if a step failed.
    pub fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    /// The transaction status after the flight.
    pub fn status(&self) -> TxStatus {
        self.status
    }

    /// The result of the statement at `slot`, if it ran.
    pub fn result(&self, slot: StatementSlot) -> Option<&StatementResult> {
        self.results.get(slot.0)
    }

    /// The results of the statements that ran, in order.
    pub fn results(&self) -> &[StatementResult] {
        &self.results
    }

    /// The results, or the failure. A failure at the `Sync` is returned as
    /// a failure, although every step ran (see [`FlightReply::is_ok`]).
    pub fn into_result(self) -> Result<Vec<StatementResult>, Failure> {
        match self.failure {
            None => Ok(self.results),
            Some(failure) => Err(failure),
        }
    }

    /// What became of the `step`th step. A failure at the `Sync` leaves
    /// every step [`StepOutcome::Done`], never
    /// [`StepOutcome::InDoubt`]: whether that failure is in doubt (an
    /// implicit transaction's commit) is [`Failure::is_in_doubt`].
    pub fn outcome(&self, step: usize) -> StepOutcome {
        match &self.failure {
            None => StepOutcome::Done,
            Some(failure) if step < failure.step => StepOutcome::Done,
            Some(failure) if failure.in_doubt => StepOutcome::InDoubt,
            Some(failure) if step == failure.step => StepOutcome::Failed,
            Some(_) => StepOutcome::Skipped,
        }
    }

    /// Whether the flight's `Commit` step committed: the flight has a
    /// `Commit` step and the server answered it `COMMIT`. Always false for a
    /// flight with no `Commit` step, even one that committed at its `Sync`
    /// as an implicit transaction (see [`FlightReply::commit_in_doubt`]).
    ///
    /// True whatever happened after the answer: the connection may have
    /// been lost before the `ReadyForQuery` (a failure at the `Sync`, status
    /// [`TxStatus::Broken`]), and the transaction committed all the same.
    pub fn committed(&self) -> bool {
        self.commit_step
            .is_some_and(|step| self.outcome(step) == StepOutcome::Done)
    }

    /// Whether the flight's `Commit` step is in doubt: the flight has a
    /// `Commit` step whose outcome is unknown, so the transaction may or may
    /// not have committed and can be neither retried nor reported as done.
    ///
    /// A flight with no `Commit` step commits only if it ran as an implicit
    /// transaction (no transaction open, no `Begin`), at its `Sync`; the
    /// caller knows whether it sent one ([`Lease::status`] before the
    /// flight), and that commit is in doubt exactly when the failure is
    /// ([`Failure::is_in_doubt`]).
    ///
    /// [`Lease::status`]: crate::api::Lease::status
    pub fn commit_in_doubt(&self) -> bool {
        self.commit_step
            .is_some_and(|step| self.outcome(step) == StepOutcome::InDoubt)
    }
}

/// The rules every failure in a reply keeps: a lost connection has status
/// `Broken`, and only a lost connection is in doubt.
fn check_failure(error: &DbError, in_doubt: bool, status: TxStatus) -> Result<(), ReplyError> {
    let lost = error.kind() == ErrorKind::ConnectionLost;
    if lost && status != TxStatus::Broken {
        return Err(ReplyError::BrokenMismatch);
    }
    if in_doubt && !lost {
        return Err(ReplyError::DoubtfulKind);
    }
    Ok(())
}
