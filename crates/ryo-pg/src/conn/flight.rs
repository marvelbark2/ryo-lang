//! A flight on the wire: its frontend messages, and the state in which its
//! reply is read.

use std::borrow::Borrow;
use std::fmt;
use std::io;
use std::sync::Arc;

use bytes::{BufMut, BytesMut};
use postgres_protocol::IsNull;
use postgres_protocol::message::frontend;
use smallvec::SmallVec;

use super::message::{Message, RowDescription};
use super::wire::{Mark, WireError};
use crate::api::{
    Column, DbError, ErrorKind, Failure, Flight, FlightReply, NOTIFY_SQL, Param, ReplyError, Rows,
    Statement, StatementResult, StepView, TxStatus, TypeOid,
};

/// The name of a prepared statement on one connection: `ryo_s_` and the
/// number, so no text from outside ever reaches the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StatementName(pub u32);

impl fmt::Display for StatementName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ryo_s_{}", self.0)
    }
}

/// How one statement of a flight is sent.
#[derive(Clone, Debug)]
pub struct Plan {
    name: Option<StatementName>,
    parse: bool,
    columns: Option<Arc<[Column]>>,
}

impl Plan {
    /// Parsed for this one run, as the unnamed statement.
    pub fn once() -> Plan {
        Plan {
            name: None,
            parse: true,
            columns: None,
        }
    }

    /// Parsed under `name`, which the server keeps until the end of the
    /// session (also when the flight fails after it:
    /// [`Pending::statements_prepared`] says how far that went).
    pub fn prepare(name: StatementName) -> Plan {
        Plan {
            name: Some(name),
            parse: true,
            columns: None,
        }
    }

    /// Already prepared under `name` on this connection. With `columns`, the
    /// ones its results have ([`Rows::columns_arc`] of an earlier result; no
    /// columns for a statement that returns no rows), the server is not
    /// asked to describe them again.
    pub fn prepared(name: StatementName, columns: Option<Arc<[Column]>>) -> Plan {
        Plan {
            name: Some(name),
            parse: false,
            columns,
        }
    }
}

/// Chooses how each statement of a flight is sent: what a cache of prepared
/// statements gives [`Conn::send`](super::Conn::send). It is asked once for
/// each statement step, in order.
pub trait Plans {
    /// The plan for `statement`.
    fn plan(&mut self, statement: &Arc<Statement>) -> Plan;
}

/// [`Plans`] without a cache: every statement is parsed for the one run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Unprepared;

impl Plans for Unprepared {
    fn plan(&mut self, _: &Arc<Statement>) -> Plan {
        Plan::once()
    }
}

/// What a step does with what the server answers to its `Execute`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A statement: its rows are its result.
    Statement,
    /// The row of `pg_notify` is dropped.
    Notify,
    Commit,
    /// Any other control step.
    Control,
}

/// What the server will answer to a step.
#[derive(Clone, Debug)]
pub(super) struct Expected {
    kind: Kind,
    parse: bool,
    describe: bool,
    columns: Option<Arc<[Column]>>,
}

/// What the server will answer to each step.
pub(super) type Steps = SmallVec<[Expected; 4]>;

/// The answers to a step, in the order they come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Awaited {
    Parse,
    Bind,
    Description,
    /// Rows, or the end of the command.
    Execution,
}

impl Expected {
    fn first(&self) -> Awaited {
        if self.parse {
            Awaited::Parse
        } else {
            Awaited::Bind
        }
    }
}

/// A flight that was sent, and how much of its reply has been read.
///
/// [`Conn::reply`](super::Conn::reply) reads the rest. The progress is here
/// and in the connection, not in the future that awaits it: that future can
/// be dropped, something else done, and the reading taken up again where it
/// stopped. A `Pending` that is dropped itself leaves its reply to
/// [`Conn::message`](super::Conn::message). If that does not read it, the
/// next flight's reply on that connection ends the connection.
///
/// `F` is however the caller holds the flight: `&Flight`, `Rc<Flight>`,
/// `Arc<Flight>`, or a type of its own that borrows as one.
pub struct Pending<F> {
    pub(super) flight: F,
    /// The number of the reply on its connection, from 0.
    pub(super) number: u64,
    /// Where its bytes begin.
    pub(super) mark: Mark,
    /// Whether it runs as an implicit transaction, once its turn has come.
    pub(super) implicit: Option<bool>,
    expected: Steps,
    step: usize,
    awaited: Awaited,
    rows: Option<Rows>,
    results: Vec<StatementResult>,
    prepared: usize,
    failure: Option<Failure>,
}

impl<F: Borrow<Flight>> Pending<F> {
    /// The state before the first answer. `expected` has one entry for each
    /// step, or none for a flight that was not sent.
    pub(super) fn new(flight: F, number: u64, mark: Mark, expected: Steps) -> Pending<F> {
        let results = Vec::with_capacity(flight.borrow().statement_count());
        Pending {
            flight,
            number,
            mark,
            implicit: None,
            step: 0,
            awaited: expected.first().map_or(Awaited::Parse, Expected::first),
            expected,
            rows: None,
            results,
            prepared: 0,
            failure: None,
        }
    }

    /// The flight.
    pub fn flight(&self) -> &Flight {
        self.flight.borrow()
    }

    /// The flight, by value, to use its allocations again.
    pub fn into_flight(self) -> F {
        self.flight
    }

    /// The number of statement steps, from the first, that the server has
    /// parsed so far. A statement sent with [`Plan::prepare`] at a slot below
    /// this number is prepared on the connection, even if running it failed
    /// or a later step did. For a statement sent with [`Plan::prepared`] it
    /// says that the server found the name.
    pub fn statements_prepared(&self) -> usize {
        self.prepared
    }

    /// Takes in one message.
    pub(super) fn take(&mut self, message: Message<'_>) -> Progress {
        match message {
            Message::Notice(_) | Message::Notification { .. } | Message::ParameterStatus { .. } => {
                Progress::More
            }
            Message::Error(fields) => {
                let error = fields.to_error();
                if error.kind() == ErrorKind::ConnectionLost {
                    return Progress::Lost(error);
                }
                let flight = self.flight.borrow();
                if self.step == flight.len() && !flight.is_empty() && !flight.may_commit_at_sync() {
                    // Nothing of the flight was left to fail, so a reply has
                    // no place for it; and what it says of the session is
                    // not known.
                    return Progress::Lost(DbError::connection_lost(format!(
                        "an error after every step was answered: {error}"
                    )));
                }
                self.rows = None;
                if self.failure.is_none() {
                    self.failure = Some(Failure::new(self.step, error));
                }
                Progress::More
            }
            Message::Ready(status) => {
                if self.failure.is_none() && self.step < self.expected.len() {
                    return self.out_of_place("ReadyForQuery before every step was answered");
                }
                Progress::Done(status)
            }
            message => match (self.failure.take(), message) {
                // The server ran more after the failure, so nothing that the
                // failure says of the steps from there on can be relied on.
                (Some(failure), _) => self.out_of_place(&format!(
                    "an answer to a step after the one that failed: {}",
                    failure.error()
                )),
                (None, Message::Copy) => Progress::Lost(DbError::connection_lost(
                    "the statement is a COPY to or from the client, which a flight cannot carry; the connection was closed",
                )),
                (None, message) => self.answer(message),
            },
        }
    }

    /// An answer to the current step.
    fn answer(&mut self, message: Message<'_>) -> Progress {
        let Some(expected) = self.expected.get(self.step) else {
            return self.out_of_place("an answer after every step was answered");
        };
        let kind = expected.kind;
        match (self.awaited, message) {
            (Awaited::Parse, Message::ParseComplete) => self.awaited = Awaited::Bind,
            (Awaited::Bind, Message::BindComplete) => {
                self.awaited = if expected.describe {
                    Awaited::Description
                } else {
                    self.rows = expected.columns.clone().map(Rows::new);
                    Awaited::Execution
                };
            }
            (Awaited::Description, Message::RowDescription(description)) => {
                self.rows = Some(Rows::new(shared_columns(description)));
                self.awaited = Awaited::Execution;
            }
            (Awaited::Description, Message::NoData) => self.awaited = Awaited::Execution,
            (Awaited::Execution, Message::DataRow(_)) if kind == Kind::Notify => {}
            (Awaited::Execution, Message::DataRow(body)) => {
                let Some(rows) = self.rows.as_mut() else {
                    return self.out_of_place("a row of a statement that returns none");
                };
                if let Err(error) = rows.push_data_row(body) {
                    // The reply cannot be held or understood; the rest of it
                    // is not read.
                    return Progress::Lost(DbError::connection_lost(format!(
                        "the result could not be read: {error}; the connection was closed"
                    )));
                }
            }
            (Awaited::Execution, Message::CommandComplete(tag)) => {
                match kind {
                    Kind::Statement => {
                        let rows = self.rows.take().unwrap_or_else(Rows::empty);
                        let affected = StatementResult::affected_from_tag(tag);
                        self.results.push(StatementResult::new(rows, affected));
                    }
                    Kind::Commit if tag == "ROLLBACK" => {
                        let error = FlightReply::commit_rolled_back();
                        self.failure = Some(Failure::new(self.step, error));
                        return Progress::More;
                    }
                    Kind::Commit if tag != "COMMIT" => {
                        return self.out_of_place("a COMMIT answered with another command's tag");
                    }
                    Kind::Commit | Kind::Notify | Kind::Control => self.rows = None,
                }
                self.next_step();
            }
            (Awaited::Execution, Message::EmptyQuery) => {
                if kind != Kind::Statement {
                    return self.out_of_place("a control statement answered as an empty one");
                }
                self.rows = None;
                self.results.push(StatementResult::new(Rows::empty(), None));
                self.next_step();
            }
            _ => return self.out_of_place("an answer out of its order"),
        }
        if kind == Kind::Statement
            && matches!(message, Message::ParseComplete | Message::BindComplete)
        {
            // The statement exists: its `Parse` was answered, or the `Bind`
            // found it by name.
            self.prepared = self.results.len() + 1;
        }
        Progress::More
    }

    fn next_step(&mut self) {
        self.step += 1;
        self.awaited = self
            .expected
            .get(self.step)
            .map_or(Awaited::Parse, Expected::first);
    }

    /// The error read so far was not in answer to this flight, so it says
    /// nothing of the step it was taken for.
    pub(super) fn forget_failure(&mut self) {
        self.failure = None;
    }

    fn out_of_place(&self, what: &str) -> Progress {
        Progress::Lost(DbError::connection_lost(format!(
            "protocol violation: {what}"
        )))
    }

    /// The reply, once `ReadyForQuery` was read.
    pub(super) fn done(&mut self, status: TxStatus) -> FlightReply {
        let flight = self.flight.borrow();
        let results = std::mem::take(&mut self.results);
        reply(flight, results, self.failure.take(), status).unwrap_or_else(|error| {
            lost_in_full(flight, DbError::connection_lost(error.to_string()))
        })
    }

    /// The reply when the connection is lost: the rule of
    /// [`Failure`](crate::api::Failure).
    ///
    /// `reached` says whether any byte of the flight may have reached the
    /// socket. An error that the server reported first is kept, unless what
    /// followed took it back. Without one the steps not answered are in
    /// doubt; and once every step was answered, only the commit of an
    /// implicit transaction is.
    pub(super) fn lost(&mut self, error: DbError, reached: bool) -> FlightReply {
        let flight = self.flight.borrow();
        let results = std::mem::take(&mut self.results);
        let built = if !reached {
            FlightReply::not_sent(flight, error.clone(), TxStatus::Broken)
        } else {
            let in_doubt = self.step < flight.len() || self.implicit.unwrap_or(false);
            let failure = self.failure.take().unwrap_or_else(|| match in_doubt {
                true => Failure::in_doubt(self.step, error.clone()),
                false => Failure::new(self.step, error.clone()),
            });
            reply(flight, results, Some(failure), TxStatus::Broken)
        };
        built.unwrap_or_else(|_| lost_in_full(flight, error))
    }
}

impl<F: Borrow<Flight>> fmt::Debug for Pending<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pending")
            .field("number", &self.number)
            .field("steps", &self.expected.len())
            .field("answered", &self.step)
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

/// What one message did to a reply.
pub(super) enum Progress {
    /// More messages belong to it.
    More,
    /// It is complete.
    Done(TxStatus),
    /// Nothing after this message can be read.
    Lost(DbError),
}

fn shared_columns(description: RowDescription<'_>) -> Arc<[Column]> {
    Arc::from(description.columns())
}

/// Builds the reply from what was read. A failure at step `flight.len()` is
/// one at the `Sync`; a flight of no steps fails at its step 0 unless the
/// connection was lost there.
fn reply(
    flight: &Flight,
    results: Vec<StatementResult>,
    failure: Option<Failure>,
    status: TxStatus,
) -> Result<FlightReply, ReplyError> {
    match failure {
        None => FlightReply::completed(flight, results, status),
        Some(failure) if failure.step() == flight.len() => {
            let in_doubt = failure.is_in_doubt();
            if flight.is_empty() && failure.kind() != ErrorKind::ConnectionLost {
                return FlightReply::failed(flight, results, failure, status);
            }
            FlightReply::failed_at_sync(flight, results, failure.into_error(), in_doubt, status)
        }
        Some(failure) => FlightReply::failed(flight, results, failure, status),
    }
}

/// The reply that promises least: nothing is known of any step.
fn lost_in_full(flight: &Flight, error: DbError) -> FlightReply {
    let error = match error.kind() {
        ErrorKind::ConnectionLost => error,
        _ => DbError::connection_lost(error.to_string()),
    };
    let built = if flight.is_empty() {
        FlightReply::failed_at_sync(flight, Vec::new(), error, false, TxStatus::Broken)
    } else {
        let failure = Failure::in_doubt(0, error);
        FlightReply::failed(flight, Vec::new(), failure, TxStatus::Broken)
    };
    // Step 0 of a flight that has steps, no results, a lost connection in
    // doubt with status Broken: every check of the constructor holds.
    built.unwrap_or_else(|error| unreachable!("a reply that breaks no rule was refused: {error}"))
}

/// Appends the messages of `flight` to `out` and says what will be answered:
/// for each step `Parse` (unless it is prepared), `Bind` with everything
/// binary, `Describe` of the portal for a statement whose columns are not
/// known, and `Execute`; then one `Sync`.
pub(super) fn encode(
    flight: &Flight,
    plans: &mut impl Plans,
    out: &mut BytesMut,
) -> io::Result<Steps> {
    let mut expected = SmallVec::with_capacity(flight.len());
    for step in flight.steps() {
        expected.push(encode_step(step, plans, out)?);
    }
    frontend::sync(out);
    Ok(expected)
}

fn encode_step(
    step: StepView<'_>,
    plans: &mut impl Plans,
    out: &mut BytesMut,
) -> io::Result<Expected> {
    let expected = match step {
        StepView::Execute {
            statement, params, ..
        } => {
            let plan = plans.plan(statement);
            let mut name = NameBuffer::default();
            let name = name.write(plan.name);
            // An unnamed statement lasts until the next `Parse`, so it is
            // always parsed.
            let parse = plan.parse || plan.name.is_none();
            if parse {
                let types = statement.param_types().iter().map(|ty| ty.0);
                frontend::parse(name, statement.text(), types, out)?;
            }
            bind(name, params.iter(), out)?;
            let describe = plan.columns.is_none();
            if describe {
                frontend::describe(b'P', "", out)?;
            }
            Expected {
                kind: Kind::Statement,
                parse,
                describe,
                columns: plan.columns,
            }
        }
        StepView::Notify { channel, payload } => {
            frontend::parse("", NOTIFY_SQL, [TypeOid::TEXT.0, TypeOid::TEXT.0], out)?;
            let params = [channel, payload].map(|value| Param {
                ty: TypeOid::TEXT,
                value: Some(value.as_bytes()),
            });
            bind("", params, out)?;
            Expected::control(Kind::Notify)
        }
        control => {
            frontend::parse("", &control.sql(), [], out)?;
            bind("", [], out)?;
            Expected::control(match control {
                StepView::Commit => Kind::Commit,
                _ => Kind::Control,
            })
        }
    };
    frontend::execute("", 0, out)?;
    Ok(expected)
}

impl Expected {
    fn control(kind: Kind) -> Expected {
        Expected {
            kind,
            parse: true,
            describe: false,
            columns: None,
        }
    }
}

fn bind<'a>(
    statement: &str,
    params: impl IntoIterator<Item = Param<'a>>,
    out: &mut BytesMut,
) -> io::Result<()> {
    const BINARY: [i16; 1] = [1];
    frontend::bind(
        "",
        statement,
        BINARY,
        params,
        |param, out| {
            Ok(match param.value {
                Some(bytes) => {
                    out.put_slice(bytes);
                    IsNull::No
                }
                None => IsNull::Yes,
            })
        },
        BINARY,
        out,
    )
    .map_err(|error| match error {
        frontend::BindError::Conversion(error) => io::Error::other(error),
        frontend::BindError::Serialization(error) => error,
    })
}

/// Room for the longest [`StatementName`], so that naming a statement does
/// not allocate.
#[derive(Default)]
struct NameBuffer {
    bytes: [u8; 16],
}

impl NameBuffer {
    fn write(&mut self, name: Option<StatementName>) -> &str {
        use io::Write;
        let Some(name) = name else { return "" };
        let room = self.bytes.len();
        let mut rest = &mut self.bytes[..];
        // `ryo_s_` and at most ten digits: exactly the room there is.
        let written = match write!(rest, "{name}") {
            Ok(()) => room - rest.len(),
            Err(_) => 0,
        };
        std::str::from_utf8(&self.bytes[..written]).unwrap_or("")
    }
}

impl From<WireError> for DbError {
    fn from(error: WireError) -> DbError {
        DbError::connection_lost(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_statement_name_fits_its_buffer() {
        for (number, expected) in [(0, "ryo_s_0"), (u32::MAX, "ryo_s_4294967295")] {
            let mut buffer = NameBuffer::default();
            assert_eq!(buffer.write(Some(StatementName(number))), expected);
        }
        assert_eq!(NameBuffer::default().write(None), "");
    }
}
