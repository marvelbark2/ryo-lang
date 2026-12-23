//! The pool against a server that the test itself plays: every flight is read
//! and answered, or not, where the test says so.
//!
//! Server and pool share one thread, so what a test awaits on one side has
//! happened on the other. No test measures time; it only bounds a hang
//! ([`soon`]).

mod close;
mod ends;
mod lane;
mod lease;
mod opening;
mod pipe;
mod polls;
mod recorded;
/// What a server says. Its sessions all have one key and answer nobody else
/// meanwhile, so here only its words are used.
#[path = "../conn_scripted/server.rs"]
#[allow(dead_code)]
mod server;
mod stage;
mod storm;

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ryo_pg::api::{
    Access, Begin, Database, Deadline, Failure, Flight, FlightReply, Isolation, Params,
    SingleStatement, Statement, StatementResult,
};
use ryo_pg::pool::{Limits, PoolLease, WorkerDb};
use tokio::task::JoinHandle;

const PATIENCE: Duration = Duration::from_secs(20);

/// `work`, which must not hang.
async fn soon<F: Future>(work: F) -> F::Output {
    let done = tokio::time::timeout(PATIENCE, work).await;
    done.expect("this should have happened long ago")
}

/// Runs a test on a worker.
async fn on_worker<F: Future>(work: F) -> F::Output {
    tokio::task::LocalSet::new().run_until(soon(work)).await
}

async fn until(mut reached: impl FnMut() -> bool) {
    soon(async {
        while !reached() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

fn in_ms(ms: u64) -> Deadline {
    Deadline::after(Instant::now(), Duration::from_millis(ms))
}

/// The limits, except that no front is ever slow: a scripted server answers
/// when the test comes to it.
fn patient() -> Limits {
    let mut limits = Limits::default();
    limits.slow = PATIENCE;
    limits
}

fn statement(text: &str) -> Arc<Statement> {
    Arc::new(Statement::new(text, []).unwrap())
}

fn flight(texts: &[&str]) -> Flight {
    let mut flight = Flight::new();
    for text in texts {
        flight.execute(&statement(text), &Params::new()).unwrap();
    }
    flight
}

fn begin(texts: &[&str]) -> Flight {
    let mut flight = Flight::new();
    let begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);
    flight.begin(begin).unwrap();
    for text in texts {
        flight.execute(&statement(text), &Params::new()).unwrap();
    }
    flight
}

fn commit() -> Flight {
    let mut flight = Flight::new();
    flight.commit().unwrap();
    flight
}

fn rollback() -> Flight {
    let mut flight = Flight::new();
    flight.rollback().unwrap();
    flight
}

type Shared = JoinHandle<Result<StatementResult, Failure>>;

/// Runs a shared statement in a task. What is started before the next await
/// goes in one pass.
fn shared(db: &WorkerDb, text: &str, deadline: Deadline) -> Shared {
    let single = SingleStatement::new(&statement(text), &Params::new()).unwrap();
    let db = db.clone();
    tokio::task::spawn_local(async move { db.run_shared(&single, deadline).await })
}

/// The number that a shared statement gave.
async fn number(running: Shared) -> i64 {
    let result = soon(running).await.unwrap();
    let rows = result.unwrap_or_else(|failure| panic!("{failure:?}"));
    int8(&rows)
}

async fn failure(running: Shared) -> Failure {
    soon(running).await.unwrap().unwrap_err()
}

fn int8(result: &StatementResult) -> i64 {
    let row = result.rows().row(0).expect("a row");
    i64::from_be_bytes(row.get(0).unwrap().try_into().unwrap())
}

type Sent = JoinHandle<(PoolLease, FlightReply)>;

/// Sends a flight in a task, which gives the lease back with the reply.
fn send(mut lease: PoolLease, flight: Flight, deadline: Deadline) -> Sent {
    use ryo_pg::api::Lease;
    tokio::task::spawn_local(async move {
        let reply = lease.send(&flight, deadline).await;
        (lease, reply)
    })
}

/// Waits for a lease in a task.
fn lease(
    db: &WorkerDb,
    deadline: Deadline,
) -> JoinHandle<Result<PoolLease, ryo_pg::api::AcquireError>> {
    let db = db.clone();
    tokio::task::spawn_local(async move { db.lease(deadline).await })
}

/// Lets every task run that can, and the sockets say what they have.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(5)).await;
}
