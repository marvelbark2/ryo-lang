//! Classified errors.
//!
//! Every failure the data runtime can see from the database is a [`DbError`]
//! with one [`ErrorKind`]. The kind is a function of the server's SQLSTATE and
//! severity ([`ErrorKind::classify`]), or is set by the client for a failure
//! the server did not report (a lost connection, a deadline that passed
//! before anything was sent). The SQLSTATE and the fields the data runtime
//! needs to name a field (constraint, table, column) are kept.

use std::fmt;

/// A SQLSTATE: five characters, each a digit or an upper-case ASCII letter.
///
/// The first two characters are the class (`"23"` is integrity constraint
/// violation). Only the codes this contract classifies, and the few the
/// implementations produce themselves, have constants.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SqlState([u8; 5]);

impl SqlState {
    /// `40001`, serialization_failure: the transaction cannot be serialised.
    pub const SERIALIZATION_FAILURE: SqlState = SqlState(*b"40001");
    /// `40P01`, deadlock_detected.
    pub const DEADLOCK_DETECTED: SqlState = SqlState(*b"40P01");
    /// `23505`, unique_violation.
    pub const UNIQUE_VIOLATION: SqlState = SqlState(*b"23505");
    /// `23503`, foreign_key_violation.
    pub const FOREIGN_KEY_VIOLATION: SqlState = SqlState(*b"23503");
    /// `23514`, check_violation.
    pub const CHECK_VIOLATION: SqlState = SqlState(*b"23514");
    /// `23502`, not_null_violation.
    pub const NOT_NULL_VIOLATION: SqlState = SqlState(*b"23502");
    /// `57014`, query_canceled: a cancel request or `statement_timeout`.
    pub const QUERY_CANCELED: SqlState = SqlState(*b"57014");
    /// `25P02`, in_failed_sql_transaction. The server sends it for a
    /// statement in a failed transaction; implementations also report a
    /// [`Commit`](crate::api::StepView::Commit) step that the server answered
    /// with `ROLLBACK` under this code (see [`FlightReply`](crate::api::FlightReply)).
    pub const IN_FAILED_SQL_TRANSACTION: SqlState = SqlState(*b"25P02");
    /// `57P01`, admin_shutdown: the session was terminated (for example by
    /// `pg_terminate_backend`).
    pub const ADMIN_SHUTDOWN: SqlState = SqlState(*b"57P01");
    /// `08P01`, protocol_violation. At severity `ERROR` (a `Bind` with too
    /// few values, say) the session goes on, so it is classified
    /// [`Other`](ErrorKind::Other); at `FATAL` it is
    /// [`ConnectionLost`](ErrorKind::ConnectionLost).
    pub const PROTOCOL_VIOLATION: SqlState = SqlState(*b"08P01");

    /// Parses a SQLSTATE; `None` unless `code` is exactly five characters,
    /// each `0`–`9` or `A`–`Z`.
    pub fn parse(code: &str) -> Option<SqlState> {
        let bytes: [u8; 5] = code.as_bytes().try_into().ok()?;
        bytes
            .iter()
            .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
            .then_some(SqlState(bytes))
    }

    /// The code as text, for example `"40001"`.
    pub fn as_str(&self) -> &str {
        // Construction admits only ASCII digits and letters.
        std::str::from_utf8(&self.0).unwrap_or("?????")
    }

    /// The class: the first two characters, for example `"23"`.
    pub fn class(&self) -> &str {
        &self.as_str()[..2]
    }
}

impl fmt::Debug for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SqlState({})", self.as_str())
    }
}

impl fmt::Display for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The severity of an error the server reported.
///
/// `ERROR` ends the statement (and fails an open transaction); `FATAL` and
/// `PANIC` end the session, so the connection is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
    /// `ERROR`.
    Error,
    /// `FATAL`: the server ends the session.
    Fatal,
    /// `PANIC`: the server ends every session.
    Panic,
}

impl Severity {
    /// Parses the non-localised severity of an error response (the `V`
    /// field): `"ERROR"`, `"FATAL"` or `"PANIC"`. Anything else is `None`
    /// (notices are not errors).
    pub fn parse(text: &str) -> Option<Severity> {
        match text {
            "ERROR" => Some(Severity::Error),
            "FATAL" => Some(Severity::Fatal),
            "PANIC" => Some(Severity::Panic),
            _ => None,
        }
    }
}

/// The classes the data runtime acts on.
///
/// The set is closed on purpose: the transaction manager matches it
/// exhaustively, so a new class is a change of this contract (plan ch. 7.2),
/// never a silent fall-through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// `40001`: serialization failure, the server could not fit the
    /// transaction into an order with the concurrent ones. Raises the retry
    /// signal (§19.3(1)).
    SerializationFailure,
    /// `40P01`: deadlock. Raises the retry signal (§19.3(1)).
    Deadlock,
    /// `23505`: a unique constraint was broken (`Conflict`, §17.6(2)).
    UniqueViolation,
    /// `23503`: a foreign key was broken (§17.6(2), §17.7).
    ForeignKeyViolation,
    /// `23514`: a check constraint was broken (an invariant or refinement,
    /// §17.2(5), §17.2(6)).
    CheckViolation,
    /// `23502`: a `not null` column received a null.
    NotNullViolation,
    /// The statement was cancelled: the server reported `57014` (a cancel
    /// request this client sent when a deadline passed, or the server's own
    /// `statement_timeout`), or the client gave up before or while sending.
    Cancelled,
    /// The connection can no longer be used: end of stream, an I/O error, a
    /// malformed message from the server, a `FATAL` or `PANIC` from the
    /// server (whatever its SQLSTATE), a lease whose flight was abandoned,
    /// a shared-lane connection closed because a statement left it in a
    /// transaction ([`Database::run_shared`](crate::api::Database::run_shared)),
    /// or a result the client cannot hold, after which it closes the
    /// connection ([`Rows`](crate::api::Rows)). A transaction open on it is
    /// over.
    ///
    /// A SQLSTATE of class `08` (connection exception) at severity `ERROR`
    /// is not this kind: the session goes on after it (the server sends
    /// `08P01` for a `Bind` with too few values, and a function can raise
    /// any class-08 code; the live suite checks both), so it is
    /// [`Other`](ErrorKind::Other) with its code kept.
    ConnectionLost,
    /// Anything else. The SQLSTATE, when the server sent one, is kept in
    /// [`DbError::code`].
    Other,
}

impl ErrorKind {
    /// Classifies an error the server reported.
    ///
    /// The rule, in order: a `FATAL` or `PANIC` is [`ConnectionLost`]
    /// whatever its code (the server ends the session after it); then the
    /// six codes with a class of their own and `57014`; everything else,
    /// class `08` at `ERROR` included, is [`Other`]. The severity, not the
    /// code, says whether the session is over.
    ///
    /// [`ConnectionLost`]: ErrorKind::ConnectionLost
    /// [`Other`]: ErrorKind::Other
    pub fn classify(code: SqlState, severity: Severity) -> ErrorKind {
        if severity != Severity::Error {
            return ErrorKind::ConnectionLost;
        }
        match code {
            SqlState::SERIALIZATION_FAILURE => ErrorKind::SerializationFailure,
            SqlState::DEADLOCK_DETECTED => ErrorKind::Deadlock,
            SqlState::UNIQUE_VIOLATION => ErrorKind::UniqueViolation,
            SqlState::FOREIGN_KEY_VIOLATION => ErrorKind::ForeignKeyViolation,
            SqlState::CHECK_VIOLATION => ErrorKind::CheckViolation,
            SqlState::NOT_NULL_VIOLATION => ErrorKind::NotNullViolation,
            SqlState::QUERY_CANCELED => ErrorKind::Cancelled,
            _ => ErrorKind::Other,
        }
    }

    /// Whether the error raises the retry signal of §19.3(1): exactly
    /// [`SerializationFailure`](ErrorKind::SerializationFailure) and
    /// [`Deadlock`](ErrorKind::Deadlock).
    pub fn is_retryable(self) -> bool {
        matches!(self, ErrorKind::SerializationFailure | ErrorKind::Deadlock)
    }

    /// Whether the error is one of the four constraint violations.
    pub fn is_constraint_violation(self) -> bool {
        matches!(
            self,
            ErrorKind::UniqueViolation
                | ErrorKind::ForeignKeyViolation
                | ErrorKind::CheckViolation
                | ErrorKind::NotNullViolation
        )
    }

    fn describe(self) -> &'static str {
        match self {
            ErrorKind::SerializationFailure => "cannot serialise",
            ErrorKind::Deadlock => "deadlock",
            ErrorKind::UniqueViolation => "unique violation",
            ErrorKind::ForeignKeyViolation => "foreign key violation",
            ErrorKind::CheckViolation => "check violation",
            ErrorKind::NotNullViolation => "not null violation",
            ErrorKind::Cancelled => "cancelled",
            ErrorKind::ConnectionLost => "connection lost",
            ErrorKind::Other => "database error",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.describe())
    }
}

/// An error from the database or the connection, with its class.
///
/// Built by [`DbError::server`] from an error response (the kind follows
/// from the code and severity), or by [`DbError::connection_lost`] and
/// [`DbError::cancelled`] for failures the client observed itself, which
/// carry no SQLSTATE.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbError {
    kind: ErrorKind,
    code: Option<SqlState>,
    severity: Option<Severity>,
    message: Box<str>,
    fields: Box<Fields>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Fields {
    detail: Option<Box<str>>,
    hint: Option<Box<str>>,
    schema: Option<Box<str>>,
    table: Option<Box<str>>,
    column: Option<Box<str>>,
    data_type: Option<Box<str>>,
    constraint: Option<Box<str>>,
}

/// Says that there is a detail, but not what it is: it quotes values of the
/// row, and what `{:?}` prints ends up in logs.
impl fmt::Debug for Fields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Withheld;
        impl fmt::Debug for Withheld {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("withheld")
            }
        }
        let Fields {
            detail,
            hint,
            schema,
            table,
            column,
            data_type,
            constraint,
        } = self;
        f.debug_struct("Fields")
            .field("detail", &detail.as_ref().map(|_| Withheld))
            .field("hint", hint)
            .field("schema", schema)
            .field("table", table)
            .field("column", column)
            .field("data_type", data_type)
            .field("constraint", constraint)
            .finish()
    }
}

impl DbError {
    /// An error the server reported, classified by [`ErrorKind::classify`].
    pub fn server(code: SqlState, severity: Severity, message: impl Into<Box<str>>) -> DbError {
        DbError {
            kind: ErrorKind::classify(code, severity),
            code: Some(code),
            severity: Some(severity),
            message: message.into(),
            fields: Box::default(),
        }
    }

    /// The connection is gone (see [`ErrorKind::ConnectionLost`]); no SQLSTATE.
    pub fn connection_lost(message: impl Into<Box<str>>) -> DbError {
        DbError::client(ErrorKind::ConnectionLost, message)
    }

    /// The client gave up on the statement (see [`ErrorKind::Cancelled`]),
    /// for example because the deadline had passed before it was sent; no
    /// SQLSTATE.
    pub fn cancelled(message: impl Into<Box<str>>) -> DbError {
        DbError::client(ErrorKind::Cancelled, message)
    }

    fn client(kind: ErrorKind, message: impl Into<Box<str>>) -> DbError {
        DbError {
            kind,
            code: None,
            severity: None,
            message: message.into(),
            fields: Box::default(),
        }
    }

    /// Sets the detail (`D` field).
    pub fn with_detail(mut self, detail: impl Into<Box<str>>) -> DbError {
        self.fields.detail = Some(detail.into());
        self
    }

    /// Sets the hint (`H` field).
    pub fn with_hint(mut self, hint: impl Into<Box<str>>) -> DbError {
        self.fields.hint = Some(hint.into());
        self
    }

    /// Sets the schema name (`s` field).
    pub fn with_schema(mut self, schema: impl Into<Box<str>>) -> DbError {
        self.fields.schema = Some(schema.into());
        self
    }

    /// Sets the table name (`t` field).
    pub fn with_table(mut self, table: impl Into<Box<str>>) -> DbError {
        self.fields.table = Some(table.into());
        self
    }

    /// Sets the column name (`c` field); the server sends it for a
    /// not-null violation.
    pub fn with_column(mut self, column: impl Into<Box<str>>) -> DbError {
        self.fields.column = Some(column.into());
        self
    }

    /// Sets the data type name (`d` field); the server sends it, with the
    /// schema, for a value that a domain does not admit.
    pub fn with_data_type(mut self, data_type: impl Into<Box<str>>) -> DbError {
        self.fields.data_type = Some(data_type.into());
        self
    }

    /// Sets the constraint name (`n` field); the server sends it for unique,
    /// foreign key and check violations, named as §17.8(3) gives.
    pub fn with_constraint(mut self, constraint: impl Into<Box<str>>) -> DbError {
        self.fields.constraint = Some(constraint.into());
        self
    }

    /// The class.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The SQLSTATE; `None` for a failure the client observed itself.
    pub fn code(&self) -> Option<SqlState> {
        self.code
    }

    /// The severity; `None` for a failure the client observed itself.
    pub fn severity(&self) -> Option<Severity> {
        self.severity
    }

    /// The primary message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The detail, if any.
    pub fn detail(&self) -> Option<&str> {
        self.fields.detail.as_deref()
    }

    /// The hint, if any.
    pub fn hint(&self) -> Option<&str> {
        self.fields.hint.as_deref()
    }

    /// The schema name, if any.
    pub fn schema(&self) -> Option<&str> {
        self.fields.schema.as_deref()
    }

    /// The table name, if any.
    pub fn table(&self) -> Option<&str> {
        self.fields.table.as_deref()
    }

    /// The column name, if any.
    pub fn column(&self) -> Option<&str> {
        self.fields.column.as_deref()
    }

    /// The data type name, if any.
    pub fn data_type(&self) -> Option<&str> {
        self.fields.data_type.as_deref()
    }

    /// The constraint name, if any.
    pub fn constraint(&self) -> Option<&str> {
        self.fields.constraint.as_deref()
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)?;
        if let Some(code) = self.code {
            write!(f, " (SQLSTATE {code})")?;
        }
        Ok(())
    }
}

impl std::error::Error for DbError {}

/// Why a lease could not be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcquireError {
    /// The deadline passed while the request waited in the queue; the
    /// runtime answers `Unavailable` (plan T-PG-03).
    DeadlinePassed,
    /// No connection could be opened or made ready.
    Failed(DbError),
    /// The pool has been shut down.
    Closed,
}

impl fmt::Display for AcquireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AcquireError::DeadlinePassed => f.write_str("no connection before the deadline"),
            AcquireError::Failed(error) => write!(f, "no connection: {error}"),
            AcquireError::Closed => f.write_str("the pool is closed"),
        }
    }
}

impl std::error::Error for AcquireError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AcquireError::Failed(error) => Some(error),
            _ => None,
        }
    }
}
