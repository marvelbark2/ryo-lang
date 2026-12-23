//! What an error of the database means to the data runtime: [`Cause`].
//! Owned by T-PG-04 (Describe, errors, cancellation and notifications).
//!
//! Three questions are asked of an error, and each has its own type:
//!
//! | Question | Answer |
//! |---|---|
//! | Which step failed, and may it have run all the same? | [`Failure`](crate::api::Failure) |
//! | Is the connection still good; does the transaction run again (§19.3)? | [`ErrorKind`] |
//! | What does the program get to see: a `Conflict`, an `Invalid`, a fault? | [`Cause`] |
//!
//! [`Cause`] goes further than [`ErrorKind`] and always agrees with it: the
//! code is looked at only where the kind is [`ErrorKind::Other`]. So a session
//! that ended with a `FATAL` is [`Cause::ConnectionLost`] whatever code came
//! with it.
//!
//! | Kind | Causes |
//! |---|---|
//! | [`SerializationFailure`](ErrorKind::SerializationFailure) | [`Serialization`](Cause::Serialization) |
//! | [`Deadlock`](ErrorKind::Deadlock) | [`Deadlock`](Cause::Deadlock) |
//! | [`UniqueViolation`](ErrorKind::UniqueViolation) | [`Unique`](Cause::Unique) |
//! | [`ForeignKeyViolation`](ErrorKind::ForeignKeyViolation) | [`ForeignKey`](Cause::ForeignKey) |
//! | [`CheckViolation`](ErrorKind::CheckViolation) | [`Check`](Cause::Check) |
//! | [`NotNullViolation`](ErrorKind::NotNullViolation) | [`NotNull`](Cause::NotNull) |
//! | [`Cancelled`](ErrorKind::Cancelled) | [`Cancelled`](Cause::Cancelled) |
//! | [`ConnectionLost`](ErrorKind::ConnectionLost) | [`ConnectionLost`](Cause::ConnectionLost) |
//! | [`Other`](ErrorKind::Other) | [`ForeignKey`](Cause::ForeignKey) (23001), [`OutOfRange`](Cause::OutOfRange), [`DivisionByZero`](Cause::DivisionByZero), [`ReadOnly`](Cause::ReadOnly), [`Other`](Cause::Other) |
//!
//! Whether to run the work again stays a question for
//! [`ErrorKind::is_retryable`], and whether the connection is gone one for
//! the kind [`ErrorKind::ConnectionLost`]. Neither is answered here a second
//! time, so there is one place to get it wrong.
//!
//! # What a caller must know
//!
//! - **Names may be missing.** The server names the constraint, the table
//!   and so on for the errors it makes itself. A function can raise any code
//!   by hand (`RAISE … USING ERRCODE`) and name nothing, so every name is an
//!   `Option`.
//! - **A name is the database's.** Which field of which declaration it
//!   stands for is the caller's to find (§17.6(2), §17.8(3)).
//! - **A foreign key does not say who broke it.** The server names the
//!   referring table, both when a row there refers to nothing and when the
//!   row at the other end is deleted; and a table can refer to itself. Only
//!   the text of the message tells the two apart, and that is in the
//!   server's language. The caller knows what it sent: an insert (§17.6(2)) or
//!   a deletion (§17.7).
//! - **[`DbError::detail`] quotes the row's values**, as in
//!   `Key (code)=(x) already exists.` It must reach neither a log nor a
//!   client. The names given here hold none. Nor is the message
//!   ([`DbError::message`], which `Display` shows) free of values: a text that
//!   does not convert is quoted in it, as in
//!   `invalid input syntax for type bigint: "x"`, and a function raises what it
//!   likes.
//! - **A cancelled statement does not say who asked**: a request of this
//!   client, an administrator's `pg_cancel_backend`, or the server's
//!   `statement_timeout` all give the same code.
//! - **An error of conversion can be [`OutOfRange`](Cause::OutOfRange)**:
//!   text that names a number or a time beyond the type's range gives the
//!   code that arithmetic gives (22003, 22008), while text that names none at
//!   all gives 22P02 or 22007, which are [`Other`](Cause::Other).
//!
//! # Codes that stay [`Other`](Cause::Other)
//!
//! Whoever needs one of these asks [`DbError::code`]. Those that a caller is
//! likely to meet: 23P01, an exclusion constraint; 21000, a subquery with more
//! than one row; 22P02 and 22007, a text that is no value of the type; 25P02, a
//! statement after one that failed, and a `COMMIT` that the server answered
//! with a rollback
//! ([`FlightReply::commit_rolled_back`](crate::api::FlightReply::commit_rolled_back));
//! 42P01, an unknown table; 55P03, `lock_timeout`; P0001, a plain `RAISE`; and
//! two that say that a prepared statement is of no more use, 0A000 (the type of
//! its result changed) and 26000 (the session does not have it).
//!
//! # Alternatives rejected
//!
//! - **More kinds in [`ErrorKind`]**: the pool matches it and needs none of
//!   them; and that contract is closed.
//! - **A table of codes that ignores the kind**: 57P01 as an error of a
//!   statement and as the end of the session are two things. The severity
//!   decides, and `ErrorKind` has looked at it.
//! - **`#[non_exhaustive]`**: the data runtime has to say for each cause what
//!   the program sees. A new one should not compile until it has.
//! - **Owned names**: the error is at hand for as long as its cause is
//!   looked at, and a unique violation on a busy path (`once`, idempotent
//!   requests) then costs no copy.
//! - **The direction of a foreign key, read from the message**: see above.
//! - **The code of an `Other` in the variant**: the error has it.

use crate::api::{DbError, ErrorKind, SqlState};

/// What went wrong, as far as the data runtime tells it apart. See the
/// [module](self) for what each name can be relied on for.
///
/// ```
/// use ryo_pg::api::{DbError, Severity, SqlState};
/// use ryo_pg::error::Cause;
///
/// let error = DbError::server(SqlState::UNIQUE_VIOLATION, Severity::Error, "duplicate key")
///     .with_table("users")
///     .with_constraint("users_email_key");
/// match Cause::of(&error) {
///     Cause::Unique { constraint, .. } => assert_eq!(constraint, Some("users_email_key")),
///     other => panic!("{other:?}"),
/// }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause<'a> {
    /// The transaction could not be put into an order with the others
    /// (40001), at a statement or at the commit. It runs again (§19.3).
    Serialization,
    /// Two transactions waited for each other, and this one was chosen to
    /// give way (40P01). It runs again (§19.3).
    Deadlock,
    /// A key that is there already (23505).
    Unique {
        /// The schema of the table.
        schema: Option<&'a str>,
        /// The table.
        table: Option<&'a str>,
        /// The constraint; for a unique index that belongs to none, the
        /// index.
        constraint: Option<&'a str>,
    },
    /// A reference without a row at its other end: a new one to nothing, or
    /// one that a deletion would leave behind (23503, and 23001 where
    /// `RESTRICT` has a code of its own: from version 18 on). See the
    /// [module](self) for why it does not say which.
    ForeignKey {
        /// The schema of the table that has the key.
        schema: Option<&'a str>,
        /// The table that has the key, whichever of the two was written.
        table: Option<&'a str>,
        /// The foreign key.
        constraint: Option<&'a str>,
    },
    /// A check that did not hold (23514): one of a table, which then has
    /// `table`, or one of a domain, which then has `data_type`.
    Check {
        /// The schema of the table or the domain.
        schema: Option<&'a str>,
        /// The table.
        table: Option<&'a str>,
        /// The domain.
        data_type: Option<&'a str>,
        /// The check.
        constraint: Option<&'a str>,
    },
    /// `NULL` where there must be a value (23502): in a table, which then has
    /// `table` and `column`, or in a domain, which then has `data_type`.
    NotNull {
        /// The schema of the table or the domain.
        schema: Option<&'a str>,
        /// The table.
        table: Option<&'a str>,
        /// The column.
        column: Option<&'a str>,
        /// The domain.
        data_type: Option<&'a str>,
    },
    /// A number (22003) or a time (22008) beyond the range of its type: the
    /// fault `overflow` of §9.3, unless the statement converted a text.
    OutOfRange,
    /// A division by zero (22012): the fault `division_by_zero` of §9.3.
    DivisionByZero,
    /// A statement that writes, in a transaction that may only read (25006).
    ReadOnly,
    /// The statement was stopped (57014), or this client gave it up.
    Cancelled,
    /// The session is over.
    ConnectionLost,
    /// Anything else; [`DbError::code`] has the code.
    Other,
}

impl<'a> Cause<'a> {
    /// The cause of `error`, with the names that it carries. Allocates
    /// nothing.
    pub fn of(error: &'a DbError) -> Cause<'a> {
        let (schema, table) = (error.schema(), error.table());
        let (data_type, constraint) = (error.data_type(), error.constraint());
        let foreign_key = Cause::ForeignKey {
            schema,
            table,
            constraint,
        };
        match error.kind() {
            ErrorKind::SerializationFailure => Cause::Serialization,
            ErrorKind::Deadlock => Cause::Deadlock,
            ErrorKind::UniqueViolation => Cause::Unique {
                schema,
                table,
                constraint,
            },
            ErrorKind::ForeignKeyViolation => foreign_key,
            ErrorKind::CheckViolation => Cause::Check {
                schema,
                table,
                data_type,
                constraint,
            },
            ErrorKind::NotNullViolation => Cause::NotNull {
                schema,
                table,
                column: error.column(),
                data_type,
            },
            ErrorKind::Cancelled => Cause::Cancelled,
            ErrorKind::ConnectionLost => Cause::ConnectionLost,
            ErrorKind::Other => match error.code().as_ref().map(SqlState::as_str) {
                // restrict_violation
                Some("23001") => foreign_key,
                // numeric_value_out_of_range, datetime_field_overflow
                Some("22003" | "22008") => Cause::OutOfRange,
                // division_by_zero
                Some("22012") => Cause::DivisionByZero,
                // read_only_sql_transaction
                Some("25006") => Cause::ReadOnly,
                _ => Cause::Other,
            },
        }
    }
}
