//! The fake database: replay, mismatch detection, recording, and the
//! retry loop a transaction manager will run against it.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use ryo_pg::api::fake::{
    DeadlineRule, Exchange, FakeDatabase, FakeLease, LeaseId, Recorder, Recording,
    lost_connection_reply,
};
use ryo_pg::api::*;

/// Runs a future of the fake, which is ready at its first poll.
fn now<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("the fake's futures are ready at once"),
    }
}

const SERIALIZABLE: Begin = Begin::new(Isolation::Serializable, Access::ReadWrite);

fn insert() -> Arc<Statement> {
    Arc::new(Statement::new("INSERT INTO t (v) VALUES ($1)", [TypeOid::INT8]).unwrap())
}

fn int8(v: i64) -> Params {
    let mut params = Params::new();
    params.push(TypeOid::INT8, Some(&v.to_be_bytes()));
    params
}

/// BEGIN; INSERT v; COMMIT.
fn transaction(v: i64) -> Flight {
    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    f.execute(&insert(), &int8(v)).unwrap();
    f.commit().unwrap();
    f
}

fn inserted() -> StatementResult {
    StatementResult::new(Rows::empty(), Some(1))
}

fn committed(f: &Flight) -> FlightReply {
    FlightReply::completed(f, vec![inserted()], TxStatus::Idle).unwrap()
}

fn serialization_failure_at_commit(f: &Flight) -> FlightReply {
    let error = DbError::server(
        SqlState::SERIALIZATION_FAILURE,
        Severity::Error,
        "could not serialize access",
    );
    FlightReply::failed(f, vec![inserted()], Failure::new(2, error), TxStatus::Idle).unwrap()
}

fn one_transaction(reply: FlightReply) -> Recording {
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Any);
    script.flight(lease, transaction(1), DeadlineRule::Unbounded, reply);
    script.release(lease);
    script
}

#[test]
fn a_recording_replays_in_order() {
    let db = FakeDatabase::new(one_transaction(committed(&transaction(1))));
    assert_eq!(db.remaining(), 3);
    let mut lease = now(db.lease(Deadline::NONE)).unwrap();
    assert_eq!(lease.status(), TxStatus::Idle);
    let reply = now(lease.send(&transaction(1), Deadline::NONE));
    assert_eq!(reply, committed(&transaction(1)));
    assert_eq!(lease.status(), TxStatus::Idle);
    assert!(db.check().is_err(), "the release is still to come");
    drop(lease);
    assert_eq!(db.remaining(), 0);
    db.verify();
}

#[test]
fn a_different_flight_is_a_mismatch_even_if_the_panic_is_caught() {
    let db = FakeDatabase::new(one_transaction(committed(&transaction(1))));
    let mut lease = now(db.lease(Deadline::NONE)).unwrap();
    let caught = catch_unwind(AssertUnwindSafe(|| {
        now(lease.send(&transaction(2), Deadline::NONE))
    }));
    let message = *caught.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("exchange #1 does not match"), "{message}");
    assert!(
        message.contains("expected:") && message.contains("got:"),
        "{message}"
    );
    drop(lease);
    let check = db.check().unwrap_err();
    assert_eq!(check, message, "the first mismatch is kept");
    assert!(catch_unwind(|| db.verify()).is_err());
}

#[test]
fn leftovers_and_calls_past_the_end_fail() {
    let db = FakeDatabase::new(one_transaction(committed(&transaction(1))));
    let lease = now(db.lease(Deadline::NONE)).unwrap();
    std::mem::forget(lease); // neither a flight nor the release
    let check = db.check().unwrap_err();
    assert!(check.contains("2 exchange(s) not played"), "{check}");

    let empty = FakeDatabase::new(Recording::new());
    empty.verify();
    let caught = catch_unwind(AssertUnwindSafe(|| {
        now(empty.lease(Deadline::NONE)).map(drop)
    }));
    assert!(caught.is_err());
    assert!(empty.check().unwrap_err().contains("no exchange left"));
}

#[test]
fn a_release_out_of_order_is_recorded_without_panicking() {
    let mut script = Recording::new();
    let a = script.grant_lease(DeadlineRule::Any);
    let b = script.grant_lease(DeadlineRule::Any);
    assert_eq!((a, b), (LeaseId(0), LeaseId(1)));
    script.release(a);
    script.release(b);
    let db = FakeDatabase::new(script);
    let first = now(db.lease(Deadline::NONE)).unwrap();
    let second = now(db.lease(Deadline::NONE)).unwrap();
    drop(second); // the script releases the first lease first
    drop(first);
    assert!(
        db.check()
            .unwrap_err()
            .contains("Release { lease: LeaseId(1) }")
    );
}

#[test]
fn a_refused_lease_returns_the_recorded_error() {
    let mut script = Recording::new();
    script.refuse_lease(DeadlineRule::Bounded, AcquireError::DeadlinePassed);
    script.refuse_lease(
        DeadlineRule::Any,
        AcquireError::Failed(DbError::connection_lost("refused")),
    );
    let db = FakeDatabase::new(script);
    let soon = Deadline::after(Instant::now(), Duration::from_millis(1));
    assert_eq!(
        now(db.lease(soon)).unwrap_err(),
        AcquireError::DeadlinePassed
    );
    assert!(
        matches!(now(db.lease(Deadline::NONE)), Err(AcquireError::Failed(e)) if e.kind() == ErrorKind::ConnectionLost)
    );
    db.verify();
}

#[test]
fn a_recorder_captures_what_a_replay_needs() {
    // A recording keeps the kind of deadline each call had.
    let mut script = Recording::new();
    let id = script.grant_lease(DeadlineRule::Unbounded);
    script.flight(
        id,
        transaction(1),
        DeadlineRule::Unbounded,
        serialization_failure_at_commit(&transaction(1)),
    );
    script.release(id);
    let source = FakeDatabase::new(script.clone());
    let recorder = Recorder::new(source.clone());
    let mut lease = now(recorder.lease(Deadline::NONE)).unwrap();
    let reply = now(lease.send(&transaction(1), Deadline::NONE));
    assert_eq!(lease.status(), reply.status());
    drop(lease);
    source.verify();
    let recording = recorder.recording();
    assert_eq!(
        recording, script,
        "recording a replay gives the script back"
    );
    assert!(matches!(
        recording.exchanges()[1],
        Exchange::Flight {
            lease: LeaseId(0),
            ..
        }
    ));
}

fn select() -> SingleStatement {
    let s = Arc::new(Statement::new("SELECT v FROM t WHERE id = $1", [TypeOid::INT8]).unwrap());
    SingleStatement::new(&s, &int8(1)).unwrap()
}

fn lost() -> DbError {
    DbError::connection_lost("end of stream")
}

fn cancelled() -> DbError {
    DbError::cancelled("the deadline passed while waiting")
}

fn syntax() -> DbError {
    DbError::server(
        SqlState::parse("42601").unwrap(),
        Severity::Error,
        "syntax error",
    )
}

#[test]
fn a_shared_lane_failure_is_checked_when_it_is_recorded() {
    let mut script = Recording::new();
    // What the lane can report: step 0, in doubt only if lost or cancelled.
    for failure in [
        Failure::new(0, syntax()),
        Failure::new(0, cancelled()),
        Failure::new(0, lost()),
        Failure::in_doubt(0, cancelled()),
        Failure::in_doubt(0, lost()),
    ] {
        script
            .shared(select(), DeadlineRule::Any, Err(failure))
            .unwrap();
    }
    script
        .shared(select(), DeadlineRule::Any, Ok(inserted()))
        .unwrap();
    assert_eq!(script.exchanges().len(), 6);
    // Refused, and not recorded.
    let class_08 = DbError::server(SqlState::parse("08006").unwrap(), Severity::Error, "raised");
    for (failure, refusal) in [
        (Failure::new(1, syntax()), ReplyError::StepOutOfRange),
        (Failure::in_doubt(1, lost()), ReplyError::StepOutOfRange),
        (Failure::in_doubt(0, syntax()), ReplyError::DoubtfulKind),
        (Failure::in_doubt(0, class_08), ReplyError::DoubtfulKind),
    ] {
        assert_eq!(
            script.shared(select(), DeadlineRule::Any, Err(failure)),
            Err(refusal)
        );
    }
    assert_eq!(script.exchanges().len(), 6);
}

#[test]
fn a_description_failure_is_checked_when_it_is_recorded() {
    let s = Statement::new("SELECT $1", [TypeOid::UNSPECIFIED]).unwrap();
    let mut script = Recording::new();
    // What a description can have: step 0, never in doubt.
    for error in [syntax(), lost(), cancelled()] {
        script
            .describe(s.clone(), DeadlineRule::Any, Err(Failure::new(0, error)))
            .unwrap();
    }
    assert_eq!(script.exchanges().len(), 3);
    for (failure, refusal) in [
        (Failure::new(1, syntax()), ReplyError::StepOutOfRange),
        (Failure::in_doubt(0, lost()), ReplyError::DescriptionInDoubt),
        (
            Failure::in_doubt(0, cancelled()),
            ReplyError::DescriptionInDoubt,
        ),
    ] {
        assert_eq!(
            script.describe(s.clone(), DeadlineRule::Any, Err(failure)),
            Err(refusal)
        );
    }
    assert_eq!(script.exchanges().len(), 3);
}

/// A database whose shared lane and descriptions answer failures the
/// contract rules out.
struct Rogue;

impl Database for Rogue {
    type Lease = FakeLease;

    async fn lease(&self, _: Deadline) -> Result<FakeLease, AcquireError> {
        Err(AcquireError::Closed)
    }

    async fn run_shared(
        &self,
        _: &SingleStatement,
        _: Deadline,
    ) -> Result<StatementResult, Failure> {
        Err(Failure::new(1, lost()))
    }

    async fn describe(&self, _: &Statement, _: Deadline) -> Result<Description, Failure> {
        Err(Failure::in_doubt(0, lost()))
    }
}

#[test]
fn a_recorder_panics_when_the_database_breaks_the_lane_rules() {
    let recorder = Recorder::new(Rogue);
    let caught = catch_unwind(AssertUnwindSafe(|| {
        now(recorder.run_shared(&select(), Deadline::NONE))
    }));
    let message = *caught.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("shared lane"), "{message}");
    let s = Statement::new("SELECT 1", []).unwrap();
    let caught = catch_unwind(AssertUnwindSafe(|| {
        now(recorder.describe(&s, Deadline::NONE))
    }));
    let message = *caught.unwrap_err().downcast::<String>().unwrap();
    assert!(message.contains("description"), "{message}");
    assert!(recorder.recording().exchanges().is_empty());
}

/// A transaction manager in miniature: run the turn's transaction, and
/// when it fails with a retryable error, run it again (§19.3).
fn run_with_retry(db: &FakeDatabase, attempts: usize) -> (Result<(), Failure>, usize) {
    for attempt in 1..=attempts {
        let mut lease = now(db.lease(Deadline::NONE)).unwrap();
        let reply = now(lease.send(&transaction(1), Deadline::NONE));
        drop(lease);
        match reply.into_result() {
            Ok(_) => return (Ok(()), attempt),
            Err(failure) if failure.kind().is_retryable() && attempt < attempts => continue,
            Err(failure) => return (Err(failure), attempt),
        }
    }
    unreachable!()
}

#[test]
fn a_lost_connection_at_commit_is_not_retried() {
    let f = transaction(1);
    let reply = lost_connection_reply(&f, vec![inserted()], 2).unwrap();
    assert!(reply.commit_in_doubt());
    assert_eq!(reply.status(), TxStatus::Broken);
    let db = FakeDatabase::new(one_transaction(reply));
    let (outcome, attempts) = run_with_retry(&db, 3);
    let failure = outcome.unwrap_err();
    assert_eq!(
        (failure.kind(), failure.is_in_doubt(), attempts),
        (ErrorKind::ConnectionLost, true, 1)
    );
    db.verify();
}
