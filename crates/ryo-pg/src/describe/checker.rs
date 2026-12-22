//! Descriptions with the tables of the plan, on a session set up for it.

use std::borrow::Borrow;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use super::{QueryPlan, Refusal, TypeName, answer, ask, batches, exchange, give_up, type_names};
use crate::api::{
    Access, Begin, DbError, Deadline, Description, ErrorKind, Failure, Flight, FlightReply,
    Isolation, Params, Statement, TxStatus, TypeOid,
};
use crate::conn::{Conn, ConnectError, Connector, StatementName, Unprepared};

/// The session makes one plan for all values, and none that leaves out the
/// partitions which the values (here `NULL`) exclude.
const SETTINGS: [&str; 2] = [
    "SET plan_cache_mode = force_generic_plan",
    "SET enable_partition_pruning = off",
];

/// Not serializable, whatever the database's default is: nothing is read here
/// that a transaction could conflict over.
const READ_ONLY: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadOnly);

/// Describes statements and says which tables each reads and writes (§20.3).
///
/// It has a connection of its own, opened by [`Checker::open`] and never one
/// of the pool, since it changes settings of the session. It names what it
/// prepares and drops it again after each batch, so it can be kept and used
/// many times.
///
/// # How a plan is had without a run
///
/// In a first round each statement is prepared under a name and described.
/// In a second one, those that were not refused are explained: `EXPLAIN
/// EXECUTE` with `NULL` for each parameter, in a session that plans for all
/// values alike. That makes the plan and does not run it.
///
/// The planner does run something: it calls functions that are declared
/// `IMMUTABLE` and have constant arguments, and the declaration can be false.
/// So each `EXPLAIN` stands in a transaction that may only read and is rolled
/// back. The first keeps such a function from writing. The second takes back
/// what a transaction may do although it only reads: send a notification,
/// change a setting. (What outlives a rollback, such as an advisory lock of
/// the session, ends with the checker's connection.) The rollback has a
/// `Sync` of its own: after an error the server skips what is left up to the
/// next one.
///
/// # Reading only
///
/// [`Checked::only_reads`] is true if the statement returns rows, has a
/// plan, and no part of it writes a table or is a command. Each of the three
/// is needed:
///
/// - a command that wraps a query (`CREATE TABLE … AS`, `SELECT … INTO`,
///   `DECLARE … CURSOR`) is explained as that query, in which nothing is
///   written. What gives it away is that it returns no rows;
/// - a command such as `SHOW` returns rows and has no plan;
/// - a `WITH` that writes returns rows and has a plan, with the write in a
///   part of it.
///
/// # What no plan shows
///
/// Whoever decides by the tables of a plan must know what is missing from it.
/// (Interim: §20.3(4) takes the tables from the plan and says nothing of
/// these; specification issue SFI-50.)
///
/// - Tables that a **function** uses, unless the planner replaced the call by
///   the function's body (it does for simple ones in SQL). A `SELECT` that
///   calls a function which writes counts as reading only.
/// - Tables that **triggers** use, and those that a foreign key's `CASCADE` or
///   `SET NULL` changes.
/// - Tables that the planner **left out**, since the result does not depend on
///   them: an outer join of which nothing is read, a condition that is always
///   false. With other data or another version of the server they may be there.
/// - Foreign tables that are joined on **another server**, which the plan has
///   as one node without a name.
///
/// A **view** shows as the tables below it, a materialized view as itself. Of a
/// **partitioned** table a plan that reads shows the partitions and not the
/// table that the statement names. The names are given as they stand; finding
/// the declaration to each is the caller's.
///
/// # When there is no plan
///
/// A statement can be described and yet fail to be explained: a parameter of a
/// domain that is `NOT NULL` refuses the `NULL` (23502), a falsely `IMMUTABLE`
/// function tries to write (0A000), the user may not read a table (42501).
/// [`Checked::plan`] then has the error in place of the plan. Nothing is known
/// of the tables, so such a statement does not count as reading only.
///
/// # Alternatives rejected
///
/// - **`EXPLAIN (GENERIC_PLAN)`**: version 15 does not have it, and it leaves
///   no way to declare the types of the parameters.
/// - **A connection of the pool**, with the settings put back afterwards: a
///   mistake there would change the plans of the application.
/// - **`EXPLAIN` outside a transaction** in a session that is set to read only:
///   a function called by the planner has sent a notification from there.
/// - **The tables from the statement's text, or from `pg_depend` of a view made
///   of it**: the first needs a parser of the server's grammar (§20.1(1)), the
///   second writes, and knows no `INSERT`.
/// - **`Target Tables` in place of the table named**: a policy is declared on a
///   table, and a write to a partition through it is a write to both.
/// - **One transaction around all**: the first error would end it.
#[derive(Debug)]
pub struct Checker {
    conn: Conn,
    /// The number of the next name. None is used twice, so nothing that went
    /// wrong with one statement can reach another.
    next: u32,
}

impl Checker {
    /// Opens the connection and sets it up. Fails as
    /// [`describe`](super::describe) does, and with the server's error if it
    /// refuses the connection.
    pub async fn open(connector: &Connector, deadline: Deadline) -> Result<Checker, DbError> {
        let connected = connector.connect(deadline).await;
        let mut conn = connected.map_err(|error| match error {
            ConnectError::TimedOut { .. } if deadline.has_passed(Instant::now()) => {
                DbError::cancelled(error.to_string())
            }
            error => error.into_db_error(),
        })?;
        exchange(&mut conn, deadline, async |conn| {
            let mut flight = Flight::new();
            for setting in SETTINGS {
                add(conn, &mut flight, setting)?;
            }
            let mut pending = conn.send(flight, &mut Unprepared);
            let results = conn.reply(&mut pending).await.into_result();
            results.map(drop).map_err(Failure::into_error)
        })
        .await?;
        Ok(Checker { conn, next: 0 })
    }

    /// Describes and explains statements; runs none. The answers have the
    /// order of `statements`.
    ///
    /// Fails as a whole as [`describe`](super::describe) does, with the same
    /// rules for the deadline and a dropped future. Afterwards every call
    /// fails, and a new checker is needed.
    pub async fn check<S: Borrow<Statement>>(
        &mut self,
        statements: &[S],
        deadline: Deadline,
    ) -> Result<Vec<Result<Checked, Refusal>>, DbError> {
        let next = &mut self.next;
        exchange(&mut self.conn, deadline, async |conn| {
            let mut answers = Vec::with_capacity(statements.len());
            for batch in batches(statements) {
                check_batch(conn, next, batch, &mut answers).await?;
            }
            Ok(answers)
        })
        .await
    }

    /// [`type_names`] over the checker's connection.
    pub async fn type_names(
        &mut self,
        types: &[TypeOid],
        deadline: Deadline,
    ) -> Result<Vec<Option<TypeName>>, DbError> {
        type_names(&mut self.conn, types, deadline).await
    }

    /// Ends the session in good order. Dropping the checker closes the
    /// connection as well, without a word.
    pub async fn close(self) {
        self.conn.close().await;
    }
}

/// A statement that the server accepts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    description: Description,
    plan: Result<QueryPlan, PlanError>,
}

impl Checked {
    /// Its parameters and columns.
    pub fn description(&self) -> &Description {
        &self.description
    }

    /// Its tables, or why they are not known.
    pub fn plan(&self) -> Result<&QueryPlan, &PlanError> {
        self.plan.as_ref()
    }

    /// Whether it is known to do nothing but read (§20.3(3)): it returns rows,
    /// has a plan, writes no table and is no command. False as well if there is
    /// no plan to tell. [What no plan shows](Checker#what-no-plan-shows), a
    /// function that writes among it, is not seen here. A statement that only
    /// reads may still lock rows ([`QueryPlan::locks_rows`]).
    pub fn only_reads(&self) -> bool {
        let plan = self.plan.as_ref();
        self.description.columns().is_some() && plan.is_ok_and(QueryPlan::only_reads)
    }
}

/// Why the tables of a statement are not known.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlanError {
    /// The server described the statement and did not explain it.
    Refused(DbError),
    /// The plan was not understood, or is nested too deep to be read (from
    /// about sixty levels on). What is wrong.
    Unreadable(Box<str>),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::Refused(error) => write!(f, "the statement has no plan: {error}"),
            PlanError::Unreadable(what) => write!(f, "the plan could not be read: {what}"),
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            PlanError::Refused(error) => Some(error),
            PlanError::Unreadable(_) => None,
        }
    }
}

/// The two rounds for one batch.
async fn check_batch<S: Borrow<Statement>>(
    conn: &mut Conn,
    next: &mut u32,
    batch: &[S],
    answers: &mut Vec<Result<Checked, Refusal>>,
) -> Result<(), DbError> {
    let first = *next;
    let name = |index: u32| StatementName(first.wrapping_add(index));
    for (index, statement) in (0..).zip(batch) {
        ask(conn, &name(index).to_string(), statement.borrow())?;
        *next = next.wrapping_add(1);
    }
    let mut described = Vec::with_capacity(batch.len());
    for _ in batch {
        described.push(answer(conn).await?);
    }

    let mut explained = Vec::with_capacity(batch.len());
    for (index, described) in (0..).zip(&described) {
        let Ok(description) = described else { continue };
        let explain = explain(name(index), description.params().len());
        let mut flight = Flight::new();
        // The first step of the flight.
        let _ = flight.begin(READ_ONLY);
        add(conn, &mut flight, &explain)?;
        let explain = conn.send(flight, &mut Unprepared);
        let mut flight = Flight::new();
        // The only step of the flight.
        let _ = flight.rollback();
        explained.push((explain, conn.send(flight, &mut Unprepared)));
    }
    let mut forgotten = None;
    if !explained.is_empty() {
        let mut flight = Flight::new();
        add(conn, &mut flight, "DEALLOCATE ALL")?;
        forgotten = Some(conn.send(flight, &mut Unprepared));
    }

    let mut explained = explained.into_iter();
    for described in described {
        let description = match described {
            Ok(description) => description,
            Err(refusal) => {
                answers.push(Err(refusal));
                continue;
            }
        };
        // There is one for each description, in the same order.
        let Some((mut explain, mut rollback)) = explained.next() else {
            return Err(give_up(conn, "a statement was not explained"));
        };
        let reply = conn.reply(&mut explain).await;
        let plan = plan_of(reply)?;
        let reply = conn.reply(&mut rollback).await;
        in_order(conn, reply)?;
        answers.push(Ok(Checked { description, plan }));
    }
    if let Some(mut forgotten) = forgotten {
        let reply = conn.reply(&mut forgotten).await;
        in_order(conn, reply)?;
    }
    Ok(())
}

/// `EXPLAIN` for a prepared statement of `params` parameters.
fn explain(name: StatementName, params: usize) -> String {
    let mut sql = format!("EXPLAIN (VERBOSE, COSTS OFF, FORMAT JSON) EXECUTE {name}");
    for index in 0..params {
        sql.push_str(if index == 0 { "(NULL" } else { ", NULL" });
    }
    if params > 0 {
        sql.push(')');
    }
    sql
}

/// The plan in the reply to an `EXPLAIN`. The outer error is a lost
/// connection.
fn plan_of(reply: FlightReply) -> Result<Result<QueryPlan, PlanError>, DbError> {
    let results = match reply.into_result() {
        Ok(results) => results,
        Err(failure) if failure.kind() == ErrorKind::ConnectionLost => {
            return Err(failure.into_error());
        }
        Err(failure) => return Ok(Err(PlanError::Refused(failure.into_error()))),
    };
    let rows = results.first().map(|result| result.rows());
    let json = rows
        .filter(|rows| rows.len() == 1 && rows.columns().len() == 1)
        .and_then(|rows| rows.row(0)?.get(0));
    let plan = match json {
        Some(json) => QueryPlan::read(json),
        None => Err("it is not one value".into()),
    };
    Ok(plan.map_err(|what| PlanError::Unreadable(what.into())))
}

/// A step between the statements, without which the session is not what the
/// next one needs.
fn in_order(conn: &mut Conn, reply: FlightReply) -> Result<(), DbError> {
    let idle = reply.status() == TxStatus::Idle;
    match reply.into_result() {
        Ok(_) if idle => Ok(()),
        Ok(_) => Err(give_up(conn, "a transaction did not end with its rollback")),
        Err(failure) if failure.kind() == ErrorKind::ConnectionLost => Err(failure.into_error()),
        Err(failure) => {
            let what = format!("the session could not be put in order: {}", failure.error());
            Err(give_up(conn, &what))
        }
    }
}

/// Adds a statement without parameters.
fn add(conn: &mut Conn, flight: &mut Flight, sql: &str) -> Result<(), DbError> {
    let statement = Statement::new(sql, []).map_err(|error| error.to_string());
    let added = statement.and_then(|statement| {
        let added = flight.execute(&Arc::new(statement), &Params::new());
        added.map(drop).map_err(|error| error.to_string())
    });
    added.map_err(|error| give_up(conn, &format!("a statement could not be made: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_for_each_parameter() {
        let of = |params| explain(StatementName(7), params);
        let start = "EXPLAIN (VERBOSE, COSTS OFF, FORMAT JSON) EXECUTE ryo_s_7";
        assert_eq!(of(0), start);
        assert_eq!(of(1), format!("{start}(NULL)"));
        assert_eq!(of(3), format!("{start}(NULL, NULL, NULL)"));
    }
}
