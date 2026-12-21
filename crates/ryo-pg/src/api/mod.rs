//! The PostgreSQL client interface (task T-PG-01; plan ch. 7.2): what the
//! data runtime asks of a database connection. A frozen contract; changing
//! it is a task of its own.
//!
//! | Piece | Types |
//! |---|---|
//! | Two ways to a connection | [`Database::run_shared`] (one statement, no transaction) and [`Database::lease`] → [`Lease`] |
//! | Flights | [`Flight`] of [`StepView`]s, answered by a [`FlightReply`]; [`SingleStatement`] for the shared lane |
//! | Statements | [`Statement`]: text and parameter type codes, identified by content |
//! | Values | [`Params`] in, [`Rows`] out: binary slices with a [`TypeOid`] each |
//! | Errors | [`DbError`] with an [`ErrorKind`]; [`Failure`] places it in a flight; [`AcquireError`] for leases |
//! | Time | [`Deadline`] on every call |
//! | Tests | [`fake`]: [`FakeDatabase`](fake::FakeDatabase) replays a [`Recording`](fake::Recording); [`Recorder`](fake::Recorder) makes one |
//!
//! The crate documentation gives the design, the evidence of spike SP-2
//! behind it, and the alternatives rejected.

mod db;
mod error;
pub mod fake;
mod flight;
mod value;

pub use db::{Database, Deadline, Lease};
pub use error::{AcquireError, DbError, ErrorKind, Severity, SqlState};
pub use flight::{
    Access, Begin, Failure, Flight, FlightError, FlightReply, Isolation, MAX_IDENTIFIER_LEN,
    MAX_MESSAGE_LEN, MAX_NOTIFY_PAYLOAD, MAX_PARAMS, NOTIFY_SQL, ReplyError, SavepointId,
    SingleStatement, Statement, StatementError, StatementSlot, StepOutcome, StepView, TxStatus,
};
pub use value::{
    Column, Description, Param, Params, ParamsView, Row, Rows, RowsError, StatementResult, TypeOid,
};
