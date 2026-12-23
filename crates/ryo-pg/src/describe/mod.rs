//! What a statement takes and yields, and which tables it touches, learned
//! from the server without running it (§20.3). Owned by T-PG-04 (Describe,
//! errors, cancellation and notifications).
//!
//! | To learn | Use |
//! |---|---|
//! | The parameter types and the columns of statements | [`describe`], on any connection that is free |
//! | The same, and the tables from the plan | [`Checker`], on a connection of its own |
//! | What the number of a type stands for | [`type_names`], [`Checker::type_names`] |
//!
//! # A description
//!
//! For each statement the server gets a `Parse`, a `Describe` and a `Sync`.
//! It parses and analyses the statement and neither plans nor runs it. The
//! answer is a [`Description`], or a [`Refusal`] with
//! the server's error and the place in the text. Because each statement has
//! a `Sync` of its own, a refusal has no effect on those after it.
//!
//! - **Parameters** have the type that the server gives them. A type that
//!   [`Statement::param_types`] names is kept; one left
//!   [`UNSPECIFIED`](crate::api::TypeOid::UNSPECIFIED) is inferred, and where
//!   nothing says what it is, the statement is refused (42P18). A parameter
//!   that goes into a column of a domain, or into a cast to one, has the
//!   number of the domain; compared with such a column it has that of the type
//!   below.
//! - **Columns** have a name, a type, a modifier, and the table column that
//!   they show, if they show one unchanged: for a view that is the view's own
//!   column, for an expression there is none. The type of a column is never a
//!   domain but its base type.
//! - **No columns** (`None`) means that the statement returns no rows. It is
//!   not the same as a list of none, which `SELECT FROM t` has.
//! - **Two statements in one text** are refused (42601).
//!
//! **Whether a column can be null is not here.** The server does not report
//! it. That the table's column is `NOT NULL` proves nothing about the result:
//! on the far side of an outer join it is null all the same. So there is
//! nothing that this module could offer without promising too much. (Interim:
//! §20.3 asks for no such check.)
//!
//! # Time, and what is left behind
//!
//! Nothing here has an effect in the database, so no failure is ever in
//! doubt. If the deadline has passed at the call, nothing is sent. If it
//! passes later, or the future is dropped, the connection is closed: it owes
//! answers that nobody will read. The error for the deadline is a
//! [`Cancelled`](crate::api::ErrorKind::Cancelled).
//!
//! [`describe`] is for a connection that owes nobody a reply. The pool sees
//! to that before it lends one ([`Conn::replies_awaited`] is 0); where it is
//! not so, the connection is closed, as [`Conn::run`] does, because the
//! answers at hand belong to someone else.
//!
//! Many statements go in one round trip. They are not all put into memory
//! at once: a batch ends after [`BATCH_STATEMENTS`] or [`BATCH_BYTES`] of
//! text and declared types, and the next one is sent when the answers have
//! been read. Within a batch the client writes while it reads, or the two sides
//! could end up waiting for each other.
//!
//! # Alternatives rejected
//!
//! - **`tokio-postgres`'s `prepare`**: a round trip for each statement, and
//!   more for each type that it does not know.
//! - **One `Sync` for all**: the first refusal would hide what is wrong with
//!   the statements after it, and a startup check that reports one mistake at
//!   a time wastes the time of whoever mends them.
//! - **Describing the portal instead of the statement**: a `Bind` needs a
//!   value for each parameter.
//! - **`EXPLAIN` alone**: it names no column types and no parameter types.
//! - **`CREATE VIEW … AS`, or running with `LIMIT 0`**, to learn the columns:
//!   the first has an effect, and the second runs what it asks about.
//! - **Leaving the connection usable after a deadline**, by reading what is
//!   owed later: whoever holds it would have to know. It is cheaper to open
//!   another one than to be wrong about whose answer comes next. The pool does
//!   know, and has a way of its own for the one statement it describes.
//! - **A cache**: a description is asked for once for each statement, when
//!   the program starts.

mod checker;
mod plan;
mod types;

use std::borrow::Borrow;
use std::fmt;
use std::time::Instant;

use postgres_protocol::message::frontend;

use crate::api::{DbError, Deadline, Description, Statement, TypeOid};
use crate::conn::{Conn, Message, ServerFields};

pub use checker::{Checked, Checker, PlanError};
pub use plan::{Operation, QueryPlan, Relation, Write};
pub use types::{TypeName, type_names};

/// The most statements that are sent before their answers are read.
pub const BATCH_STATEMENTS: usize = 1_000;

/// The most bytes of text and of declared parameter types that are sent before
/// the answers are read, unless one statement alone has more.
pub const BATCH_BYTES: usize = 256 * 1024;

/// Describes statements without running them. The answers have the order of
/// `statements`.
///
/// `conn` must owe nobody a reply ([`Conn::replies_awaited`] is 0) and be in no
/// transaction: in one, the first refusal fails it, and every statement after
/// that one is refused with it (25P02). The connection stays as it was, unless
/// the call fails or its future is dropped, after which it is closed. Only a
/// deadline that had passed at the call leaves it open.
///
/// The error is a [`ConnectionLost`](crate::api::ErrorKind::ConnectionLost), or
/// a [`Cancelled`](crate::api::ErrorKind::Cancelled) if `deadline` passed.
/// What the server has against a statement is no error of the call but a
/// [`Refusal`] in its place. The [module](self) has the rest.
pub async fn describe<S: Borrow<Statement>>(
    conn: &mut Conn,
    statements: &[S],
    deadline: Deadline,
) -> Result<Vec<Result<Description, Refusal>>, DbError> {
    exchange(conn, deadline, async |conn| {
        let mut answers = Vec::with_capacity(statements.len());
        for batch in batches(statements) {
            for statement in batch {
                ask(conn, "", statement.borrow())?;
            }
            for _ in batch {
                answers.push(answer(conn).await?);
            }
        }
        Ok(answers)
    })
    .await
}

/// Describes one statement, without a guard: if the future is dropped, the
/// connection stays open and owes what is left of the answer, which whoever
/// has it reads with [`Conn::message`]. The pool does, and so keeps the
/// connection.
pub(crate) async fn describe_one(
    conn: &mut Conn,
    statement: &Statement,
) -> Result<Result<Description, Refusal>, DbError> {
    ask(conn, "", statement)?;
    answer(conn).await
}

/// Why the server refuses a statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    error: DbError,
    position: Option<usize>,
}

impl Refusal {
    fn of(fields: ServerFields<'_>) -> Refusal {
        let position = fields.get(b'P').and_then(|position| position.parse().ok());
        Refusal {
            error: fields.to_error(),
            position: position.filter(|position| *position > 0),
        }
    }

    /// The server's error.
    pub fn error(&self) -> &DbError {
        &self.error
    }

    /// The server's error, by value.
    pub fn into_error(self) -> DbError {
        self.error
    }

    /// Where in the statement's text the server puts the mistake: the number
    /// of a character (not of a byte), from 1. Not every error has a place.
    pub fn position(&self) -> Option<usize> {
        self.position
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.error)?;
        match self.position {
            Some(position) => write!(f, " at character {position}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for Refusal {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Runs `work`, which asks and reads all the answers, by `deadline`. When it
/// does not come to its end, the connection is closed.
async fn exchange<T>(
    conn: &mut Conn,
    deadline: Deadline,
    work: impl AsyncFnOnce(&mut Conn) -> Result<T, DbError>,
) -> Result<T, DbError> {
    struct Unfinished<'a>(&'a mut Conn);
    impl Drop for Unfinished<'_> {
        fn drop(&mut self) {
            self.0
                .close_now("a description was given up while its answers were awaited");
        }
    }
    if deadline.has_passed(Instant::now()) {
        return Err(DbError::cancelled(
            "the deadline had passed before a statement was described",
        ));
    }
    if conn.replies_awaited() > 0 {
        conn.close_now("a description was asked for while a reply was awaited");
    }
    let guard = Unfinished(conn);
    let work = work(&mut *guard.0);
    let outcome = match deadline.instant() {
        Some(end) => tokio::time::timeout_at(end.into(), work).await,
        None => Ok(work.await),
    };
    match outcome {
        Ok(outcome) => {
            // Every answer was read, or the connection is closed already.
            std::mem::forget(guard);
            outcome
        }
        Err(_) => Err(DbError::cancelled(
            "the deadline passed while statements were described; the connection was closed",
        )),
    }
}

/// The statements in the groups that are sent together, in order.
fn batches<S: Borrow<Statement>>(statements: &[S]) -> impl Iterator<Item = &[S]> {
    let mut rest = statements;
    std::iter::from_fn(move || {
        let mut bytes = 0;
        let fits = |statement: &S| {
            let statement = statement.borrow();
            // A short text can declare as many types as the protocol counts.
            bytes += statement.text().len() + size_of_val(statement.param_types());
            bytes <= BATCH_BYTES
        };
        let count = rest.iter().take(BATCH_STATEMENTS).take_while({
            let mut fits = fits;
            move |statement| fits(statement)
        });
        let count = count.count().max(1).min(rest.len());
        let (batch, after) = rest.split_at(count);
        rest = after;
        (!batch.is_empty()).then_some(batch)
    })
}

/// Appends the messages that describe `statement` under `name`.
fn ask(conn: &mut Conn, name: &str, statement: &Statement) -> Result<(), DbError> {
    let types = statement.param_types().iter().map(|ty| ty.0);
    let asked = conn.request(|out| {
        frontend::parse(name, statement.text(), types, out)?;
        frontend::describe(b'S', name, out)
    });
    // `Statement` has checked all that the encoder checks, so this is a
    // mistake in one of them. What was asked before stays unanswered.
    asked.map_err(|error| give_up(conn, &format!("a statement could not be encoded: {error}")))
}

/// Reads the answer to one [`ask`].
async fn answer(conn: &mut Conn) -> Result<Result<Description, Refusal>, DbError> {
    let mut read = Read::Nothing;
    loop {
        let message = conn.message().await?;
        let ready = matches!(message, Message::Ready(_));
        read = match (ready, read) {
            (true, Read::Whole(description)) => return Ok(Ok(description)),
            (true, Read::Refused(refusal)) => return Ok(Err(refusal)),
            (_, read) => match read.take(message) {
                Some(read) => read,
                None => {
                    let what = "protocol violation: an answer to a description out of its order";
                    return Err(give_up(conn, what));
                }
            },
        };
    }
}

/// How much of the answer to one [`ask`] was read.
enum Read {
    Nothing,
    Parsed,
    Params(Box<[TypeOid]>),
    Whole(Description),
    Refused(Refusal),
}

impl Read {
    /// Takes in one message; `None` if it is out of its place.
    fn take(self, message: Message<'_>) -> Option<Read> {
        Some(match (self, message) {
            (
                read,
                Message::Notice(_) | Message::Notification { .. } | Message::ParameterStatus { .. },
            ) => read,
            // The server skips to the `Sync` after an error.
            (Read::Refused(_), _) => return None,
            (_, Message::Error(fields)) => Read::Refused(Refusal::of(fields)),
            (Read::Nothing, Message::ParseComplete) => Read::Parsed,
            (Read::Parsed, Message::ParameterDescription(types)) => {
                Read::Params(types.iter().collect())
            }
            (Read::Params(params), Message::RowDescription(columns)) => {
                Read::Whole(Description::new(params, Some(columns.columns().into())))
            }
            (Read::Params(params), Message::NoData) => Read::Whole(Description::new(params, None)),
            _ => return None,
        })
    }
}

/// Closes the connection for `reason`; the error that says so.
fn give_up(conn: &mut Conn, reason: &str) -> DbError {
    conn.close_now(reason);
    let lost = conn.lost().cloned();
    lost.unwrap_or_else(|| DbError::connection_lost(reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_is_bounded_and_nothing_is_left_out() {
        let of = |len: usize| Statement::new("x".repeat(len), []).unwrap();
        let sizes = |statements: &[Statement]| -> Vec<usize> {
            batches(statements).map(<[Statement]>::len).collect()
        };
        assert!(sizes(&[]).is_empty());
        assert_eq!(sizes(&[of(0)]), [1]);
        let many = vec![of(1); 2 * BATCH_STATEMENTS + 3];
        assert_eq!(sizes(&many), [BATCH_STATEMENTS, BATCH_STATEMENTS, 3]);
        // The bytes count together; what is too long by itself goes alone.
        let half = BATCH_BYTES / 2;
        let long = [half, half, 1, BATCH_BYTES + 1, BATCH_BYTES + 1, half].map(of);
        assert_eq!(sizes(&long), [2, 1, 1, 1, 1]);
        // So do the types that are declared.
        let types = |count: usize| {
            let types = vec![TypeOid::INT8; count];
            Statement::new("x", types).unwrap()
        };
        let most = BATCH_BYTES / 4 - 1;
        assert_eq!(sizes(&vec![types(most); 3]), [1, 1, 1]);
        assert_eq!(sizes(&vec![types(most / 2); 3]), [2, 1]);
    }
}
