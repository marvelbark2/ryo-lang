//! Black-box cases for the PostgreSQL client contract (task T-PG-01),
//! written from the specification and the task entry, not from the code:
//!
//! 1. a flight keeps the order of its steps and is answered as a unit (task
//!    entry: "several protocol messages sent together and answered
//!    together");
//! 2. the shared lane and a lease differ as §19.2 needs: one statement and no
//!    transaction on the lane (§19.2(4)), flights on a lease;
//! 3. parameters and rows cross as binary slices with a type code, `NULL`
//!    apart from the empty value, for every column type of §17.8(2) and the
//!    arrays of §20.1(2);
//! 4. errors are classified as the task entry lists them, only the two of
//!    §19.3(1) retry, and every other SQLSTATE is kept;
//! 5. the fake replays a recording exactly and reports any difference;
//! 6. deadlines (§11.5(5), §11.5(6)).
//!
//! No database is needed; the live case is
//! `tests/sp2/needs_database/cases.rs`. Some cases make the fake panic on
//! purpose and catch the panic: the messages they print are expected.

use std::collections::HashSet;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use ryo_pg::api::fake::{
    DeadlineRule, FakeDatabase, FakeLease, LeaseId, Recorder, Recording, lost_connection_reply,
};
use ryo_pg::api::*;

// ── helpers ─────────────────────────────────────────────────────────────────

const READ_WRITE: Begin = Begin::new(Isolation::Serializable, Access::ReadWrite);
const READ_ONLY: Begin = Begin::new(Isolation::Serializable, Access::ReadOnly);

/// Polls `future` once. The fake's futures are documented to be ready at
/// their first poll, so `Pending` is a failure.
fn ready<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("a future of the fake was not ready at its first poll"),
    }
}

/// Whether `call` panicked (how the fake reports a mismatch).
fn panics(call: impl FnOnce()) -> bool {
    catch_unwind(AssertUnwindSafe(call)).is_err()
}

fn stmt(text: &str, types: &[TypeOid]) -> Arc<Statement> {
    Arc::new(Statement::new(text, types).expect("a valid statement"))
}

fn params(values: &[(TypeOid, Option<&[u8]>)]) -> Params {
    let mut p = Params::new();
    for (ty, value) in values {
        p.push(*ty, *value);
    }
    p
}

/// A `bigint` in binary format (big-endian).
fn int8(v: i64) -> [u8; 8] {
    v.to_be_bytes()
}

/// `INSERT INTO orders (id, note) VALUES ($1, $2) RETURNING id`.
fn insert() -> Arc<Statement> {
    stmt(
        "INSERT INTO orders (id, note) VALUES ($1, $2) RETURNING id",
        &[TypeOid::INT8, TypeOid::TEXT],
    )
}

fn order(id: i64, note: Option<&[u8]>) -> Params {
    params(&[(TypeOid::INT8, Some(&int8(id))), (TypeOid::TEXT, note)])
}

/// The `RETURNING id` result of one inserted row.
fn returned(id: i64) -> StatementResult {
    let mut rows = Rows::new(Arc::from(vec![Column::new("id", TypeOid::INT8)]));
    rows.push_row([Some(&int8(id)[..])]).unwrap();
    StatementResult::new(rows, Some(1))
}

fn flight(build: impl FnOnce(&mut Flight) -> Result<(), FlightError>) -> Flight {
    let mut f = Flight::new();
    build(&mut f).expect("a well-formed flight");
    f
}

/// `BEGIN; INSERT id; COMMIT`.
fn transaction(id: i64) -> Flight {
    let insert = insert();
    flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(id, Some(b"note")))?;
        f.commit()?;
        Ok(())
    })
}

fn unique_violation() -> DbError {
    DbError::server(
        SqlState::UNIQUE_VIOLATION,
        Severity::Error,
        "duplicate key value violates unique constraint",
    )
    .with_constraint("orders_pkey")
    .with_table("orders")
}

fn server(code: &str, severity: Severity) -> DbError {
    DbError::server(
        SqlState::parse(code).expect("a SQLSTATE"),
        severity,
        "message",
    )
}

fn in_one_minute() -> Deadline {
    Deadline::after(Instant::now(), Duration::from_secs(60))
}

/// A short label for each step kind.
fn kind(step: StepView<'_>) -> &'static str {
    match step {
        StepView::Begin(_) => "begin",
        StepView::Execute { .. } => "execute",
        StepView::Savepoint(_) => "savepoint",
        StepView::Release(_) => "release",
        StepView::RollbackTo(_) => "rollback_to",
        StepView::Notify { .. } => "notify",
        StepView::Commit => "commit",
        StepView::Rollback => "rollback",
    }
}

type Value = (TypeOid, Option<Vec<u8>>);

fn owned(view: ParamsView<'_>) -> Vec<Value> {
    view.iter()
        .map(|p| (p.ty, p.value.map(<[u8]>::to_vec)))
        .collect()
}

// ── 1. a flight keeps its order and is answered as a unit ──────────────────

#[test]
fn a_flight_reads_back_its_steps_in_the_order_they_were_added() {
    let insert = insert();
    let update = stmt(
        "UPDATE orders SET note = $1 WHERE id = $2",
        &[TypeOid::TEXT, TypeOid::INT8],
    );
    let select = stmt("SELECT id, note FROM orders ORDER BY id", &[]);
    let mut f = Flight::new();
    f.begin(READ_WRITE).unwrap();
    let s0 = f.execute(&insert, &order(1, Some(b"first"))).unwrap();
    f.savepoint(SavepointId(1)).unwrap();
    let null_note = params(&[(TypeOid::TEXT, None), (TypeOid::INT8, Some(&int8(1)))]);
    let s1 = f.execute(&update, &null_note).unwrap();
    f.rollback_to(SavepointId(1)).unwrap();
    f.release(SavepointId(1)).unwrap();
    f.notify("ryo_jobs", "order:1").unwrap();
    let s2 = f.execute(&select, &Params::new()).unwrap();
    f.commit().unwrap();

    assert_eq!(
        [s0, s1, s2],
        [StatementSlot(0), StatementSlot(1), StatementSlot(2)]
    );
    assert_eq!((f.len(), f.statement_count()), (9, 3));
    assert_eq!(f.commit_step(), Some(8));
    let kinds: Vec<&str> = f.steps().map(kind).collect();
    assert_eq!(
        kinds,
        [
            "begin",
            "execute",
            "savepoint",
            "execute",
            "rollback_to",
            "release",
            "notify",
            "execute",
            "commit"
        ]
    );

    // The SQL each step runs, in order.
    let sql: Vec<String> = f.steps().map(|s| s.sql().into_owned()).collect();
    assert!(sql[0].starts_with("BEGIN"), "{}", sql[0]);
    assert!(sql[0].contains("SERIALIZABLE") && sql[0].contains("READ WRITE"));
    assert_eq!(
        sql[1..],
        [
            insert.text(),
            "SAVEPOINT ryo_sp_1",
            update.text(),
            "ROLLBACK TO SAVEPOINT ryo_sp_1",
            "RELEASE SAVEPOINT ryo_sp_1",
            NOTIFY_SQL,
            select.text(),
            "COMMIT",
        ]
    );

    // Each statement step carries its own statement and its own parameters,
    // with their type codes and bytes, in slot order.
    let executes: Vec<(StatementSlot, Arc<Statement>, Vec<Value>)> = f
        .steps()
        .filter_map(|s| match s {
            StepView::Execute {
                statement,
                slot,
                params,
            } => Some((slot, Arc::clone(statement), owned(params))),
            _ => None,
        })
        .collect();
    assert_eq!(
        executes,
        [
            (
                StatementSlot(0),
                Arc::clone(&insert),
                vec![
                    (TypeOid::INT8, Some(int8(1).to_vec())),
                    (TypeOid::TEXT, Some(b"first".to_vec())),
                ],
            ),
            (
                StatementSlot(1),
                Arc::clone(&update),
                vec![
                    (TypeOid::TEXT, None),
                    (TypeOid::INT8, Some(int8(1).to_vec()))
                ],
            ),
            (StatementSlot(2), Arc::clone(&select), vec![]),
        ]
    );
    let Some(StepView::Notify { channel, payload }) = f.step(6) else {
        panic!("step 6 is the notification: {:?}", f.step(6))
    };
    assert_eq!((channel, payload), ("ryo_jobs", "order:1"));

    // Random access agrees with the iteration.
    for (i, step) in f.steps().enumerate() {
        assert_eq!(format!("{:?}", f.step(i).unwrap()), format!("{step:?}"));
    }
    assert!(f.step(9).is_none());
}

#[test]
fn a_flight_owns_a_copy_of_its_parameters() {
    let insert = insert();
    let mut p = order(7, Some(b"seven"));
    let mut f = Flight::new();
    f.execute(&insert, &p).unwrap();
    p.clear();
    p.push(TypeOid::INT8, Some(&int8(8)))
        .push_null(TypeOid::TEXT);
    f.execute(&insert, &p).unwrap();
    p.clear();

    let views: Vec<Vec<Value>> = f
        .steps()
        .map(|s| match s {
            StepView::Execute { params, .. } => owned(params),
            other => panic!("only statements: {other:?}"),
        })
        .collect();
    assert_eq!(
        views,
        [
            vec![
                (TypeOid::INT8, Some(int8(7).to_vec())),
                (TypeOid::TEXT, Some(b"seven".to_vec()))
            ],
            vec![
                (TypeOid::INT8, Some(int8(8).to_vec())),
                (TypeOid::TEXT, None)
            ],
        ]
    );
}

#[test]
fn flights_are_equal_only_with_the_same_steps_in_the_same_order() {
    let insert = insert();
    let (a, b) = (order(1, Some(b"a")), order(2, Some(b"b")));
    let ab = flight(|f| {
        f.execute(&insert, &a)?;
        f.execute(&insert, &b)?;
        Ok(())
    });
    let ba = flight(|f| {
        f.execute(&insert, &b)?;
        f.execute(&insert, &a)?;
        Ok(())
    });
    assert_ne!(ab, ba);

    // Built again from a statement made anew, the flight is equal: the
    // statement is identified by its content.
    let again = stmt(insert.text(), insert.param_types());
    let ab_again = flight(|f| {
        f.execute(&again, &a)?;
        f.execute(&again, &b)?;
        Ok(())
    });
    assert_eq!(ab, ab_again);

    // A flight cleared and rebuilt (the allocations kept for reuse) equals
    // one built fresh.
    let mut reused = ba.clone();
    reused.clear();
    assert!(reused.is_empty());
    reused.execute(&insert, &a).unwrap();
    reused.execute(&insert, &b).unwrap();
    assert_eq!(reused, ab);
}

#[test]
fn begin_comes_only_first_and_commit_or_rollback_only_last() {
    let insert = insert();
    let mut f = Flight::new();
    f.execute(&insert, &order(1, None)).unwrap();
    assert_eq!(f.begin(READ_WRITE).unwrap_err(), FlightError::BeginNotFirst);
    assert_eq!(f.len(), 1, "a refused step leaves the flight unchanged");

    for commit in [true, false] {
        let mut f = Flight::new();
        f.begin(READ_WRITE).unwrap();
        if commit {
            f.commit().unwrap();
        } else {
            f.rollback().unwrap();
        }
        let before = f.clone();
        assert_eq!(
            f.execute(&insert, &order(1, None)).unwrap_err(),
            FlightError::AfterEnd
        );
        assert_eq!(
            f.savepoint(SavepointId(1)).unwrap_err(),
            FlightError::AfterEnd
        );
        assert_eq!(
            f.release(SavepointId(1)).unwrap_err(),
            FlightError::AfterEnd
        );
        assert_eq!(
            f.rollback_to(SavepointId(1)).unwrap_err(),
            FlightError::AfterEnd
        );
        assert_eq!(f.notify("c", "p").unwrap_err(), FlightError::AfterEnd);
        assert_eq!(f.commit().unwrap_err(), FlightError::AfterEnd);
        assert_eq!(f.rollback().unwrap_err(), FlightError::AfterEnd);
        assert!(f.begin(READ_WRITE).is_err());
        assert_eq!(f, before, "refused steps leave the flight unchanged");
    }

    // A commit flight without BEGIN is allowed: it ends a transaction that an
    // earlier flight began (§19.4: the held effects travel with COMMIT).
    let mut f = Flight::new();
    f.notify("ryo_events", "1").unwrap();
    f.commit().unwrap();
    assert_eq!(f.commit_step(), Some(1));
}

#[test]
fn a_reply_is_the_results_before_one_failure_and_skips_after_it() {
    let insert = insert();
    let f = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, None))?;
        f.execute(&insert, &order(1, None))?;
        f.execute(&insert, &order(2, None))?;
        f.commit()?;
        Ok(())
    });

    // Every step ran: one result per statement, in slot order.
    let all = vec![returned(1), returned(2), returned(3)];
    let reply = FlightReply::completed(&f, all.clone(), TxStatus::Idle).unwrap();
    assert!(reply.is_ok());
    assert!((0..f.len()).all(|i| reply.outcome(i) == StepOutcome::Done));
    assert_eq!(reply.result(StatementSlot(2)), Some(&returned(3)));
    assert_eq!(reply.into_result().unwrap(), all);

    // The second INSERT (step 2) fails: step 0 and 1 done, 2 failed, the rest
    // skipped, and the reply is a failure, never a partial success.
    let reply = FlightReply::failed(
        &f,
        vec![returned(1)],
        Failure::new(2, unique_violation()),
        TxStatus::Failed,
    )
    .unwrap();
    assert!(!reply.is_ok());
    use StepOutcome::*;
    let outcomes: Vec<StepOutcome> = (0..f.len()).map(|i| reply.outcome(i)).collect();
    assert_eq!(outcomes, [Done, Done, Failed, Skipped, Skipped]);
    assert_eq!(reply.results(), &[returned(1)]);
    assert_eq!(reply.result(StatementSlot(0)), Some(&returned(1)));
    assert_eq!(reply.result(StatementSlot(1)), None);
    assert_eq!(reply.status(), TxStatus::Failed);
    assert!(!reply.commit_in_doubt());
    let failure = reply.into_result().unwrap_err();
    assert_eq!(failure.step(), 2);
    assert_eq!(failure.kind(), ErrorKind::UniqueViolation);
    assert!(!failure.is_in_doubt());
    assert_eq!(failure.into_error(), unique_violation());

    // A failed BEGIN: nothing ran, everything after it skipped.
    let reply = FlightReply::failed(
        &f,
        vec![],
        Failure::new(0, server("25001", Severity::Error)),
        TxStatus::InTransaction,
    )
    .unwrap();
    assert_eq!(reply.outcome(0), Failed);
    assert!((1..f.len()).all(|i| reply.outcome(i) == Skipped));
}

#[test]
fn a_reply_that_does_not_fit_its_flight_is_refused() {
    let insert = insert();
    let f = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, None))?;
        f.execute(&insert, &order(2, None))?;
        f.commit()?;
        Ok(())
    });
    let fail_at = |step, results: Vec<StatementResult>, status| {
        FlightReply::failed(&f, results, Failure::new(step, unique_violation()), status)
    };
    assert_eq!(
        FlightReply::completed(&f, vec![returned(1)], TxStatus::Idle).unwrap_err(),
        ReplyError::ResultCount {
            expected: 2,
            found: 1
        }
    );
    assert_eq!(
        fail_at(2, vec![], TxStatus::Failed).unwrap_err(),
        ReplyError::ResultCount {
            expected: 1,
            found: 0
        }
    );
    assert_eq!(
        fail_at(2, vec![returned(1), returned(2)], TxStatus::Failed).unwrap_err(),
        ReplyError::ResultCount {
            expected: 1,
            found: 2
        }
    );
    assert_eq!(
        fail_at(4, vec![returned(1), returned(2)], TxStatus::Failed).unwrap_err(),
        ReplyError::StepOutOfRange
    );
}

#[test]
fn a_commit_answered_with_rollback_is_a_failure() {
    // §19.2(3): a turn must never take a rolled-back transaction for
    // committed.
    let error = FlightReply::commit_rolled_back();
    assert_eq!(error.code(), Some(SqlState::IN_FAILED_SQL_TRANSACTION));
    assert_eq!(error.kind(), ErrorKind::Other);
    assert!(!error.kind().is_retryable());

    let f = flight(|f| f.commit().map(|_| ()));
    let reply = FlightReply::failed(&f, vec![], Failure::new(0, error), TxStatus::Idle).unwrap();
    assert!(!reply.is_ok());
    assert_eq!(reply.outcome(0), StepOutcome::Failed);
    assert!(
        !reply.commit_in_doubt(),
        "known not to have committed, so not in doubt"
    );
}

#[test]
fn only_a_lost_connection_leaves_steps_in_doubt() {
    let f = transaction(1);
    use StepOutcome::*;

    // Lost after the flight was written, while step 1 was awaited: steps 1
    // and 2 may or may not have run, so the commit is in doubt.
    let reply = lost_connection_reply(&f, vec![], 1).unwrap();
    assert_eq!(reply.status(), TxStatus::Broken);
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::ConnectionLost);
    assert!(reply.failure().unwrap().is_in_doubt());
    let outcomes: Vec<StepOutcome> = (0..3).map(|i| reply.outcome(i)).collect();
    assert_eq!(outcomes, [Done, InDoubt, InDoubt]);
    assert!(reply.commit_in_doubt());
    assert!(!reply.failure().unwrap().kind().is_retryable());

    // The same through the general constructor.
    let lost = Failure::in_doubt(2, DbError::connection_lost("end of stream"));
    let reply = FlightReply::failed(&f, vec![returned(1)], lost, TxStatus::Broken).unwrap();
    assert!(reply.commit_in_doubt());
    assert_eq!(reply.outcome(1), Done);

    // A flight with no COMMIT has no commit in doubt.
    let no_commit = flight(|f| f.begin(READ_WRITE).map(|_| ()));
    let reply = lost_connection_reply(&no_commit, vec![], 0).unwrap();
    assert!(!reply.commit_in_doubt());

    // A session ended by the server at step 1 (FATAL) is a lost connection
    // at a step the server had not answered: steps 1 and 2 are in doubt
    // (the rule of `Failure`: the message does not say how far the step
    // got). The same failure claimed not in doubt is refused.
    let fatal = Failure::in_doubt(1, server("57P01", Severity::Fatal));
    let reply = FlightReply::failed(&f, vec![], fatal, TxStatus::Broken).unwrap();
    assert_eq!(reply.outcome(1), InDoubt);
    assert_eq!(reply.outcome(2), InDoubt);
    assert!(reply.commit_in_doubt());
    let fatal = Failure::new(1, server("57P01", Severity::Fatal));
    assert_eq!(
        FlightReply::failed(&f, vec![], fatal, TxStatus::Broken).unwrap_err(),
        ReplyError::LostWithoutDoubt
    );

    // A lost connection needs Broken, and Broken needs a failure.
    let lost = Failure::in_doubt(1, DbError::connection_lost("reset"));
    assert_eq!(
        FlightReply::failed(&f, vec![], lost, TxStatus::InTransaction).unwrap_err(),
        ReplyError::BrokenMismatch
    );
    assert_eq!(
        FlightReply::completed(&f, vec![returned(1)], TxStatus::Broken).unwrap_err(),
        ReplyError::BrokenMismatch
    );
    // The server's error at step 1, then the connection lost before the
    // flight's ReadyForQuery: the server's error is what the reply reports,
    // not in doubt (step 1 failed, step 2 was skipped), with status Broken.
    let reply = FlightReply::failed(
        &f,
        vec![],
        Failure::new(1, unique_violation()),
        TxStatus::Broken,
    )
    .unwrap();
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::UniqueViolation);
    assert_eq!((reply.outcome(1), reply.outcome(2)), (Failed, Skipped));
    assert!(!reply.commit_in_doubt() && !reply.committed());

    // On a lease, a deadline ends with the server's answer or a closed
    // connection: a cancelled step is never in doubt there.
    let cancelled = Failure::in_doubt(1, DbError::cancelled("deadline"));
    assert_eq!(
        FlightReply::failed(&f, vec![], cancelled, TxStatus::Failed).unwrap_err(),
        ReplyError::DoubtfulKind
    );
    let unique = Failure::in_doubt(1, unique_violation());
    assert_eq!(
        FlightReply::failed(&f, vec![], unique, TxStatus::Failed).unwrap_err(),
        ReplyError::DoubtfulKind
    );

    // A deadline that passed before sending: nothing ran, nothing in doubt.
    let early = DbError::cancelled("deadline passed before sending");
    let reply = FlightReply::not_sent(&f, early, TxStatus::Idle).unwrap();
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::Cancelled);
    assert!(!reply.failure().unwrap().is_in_doubt());
    assert_eq!(reply.outcome(0), Failed);
    assert_eq!(reply.outcome(2), Skipped);
}

// ── 2. the shared lane and a lease ─────────────────────────────────────────

#[test]
fn the_shared_lane_takes_one_statement_and_nothing_else() {
    let insert = insert();
    let p = order(1, Some(b""));
    let single = SingleStatement::new(&insert, &p).unwrap();
    assert_eq!(single.statement(), &insert);
    let f = single.as_flight();
    assert_eq!((f.len(), f.statement_count()), (1, 1));
    assert_eq!(f.commit_step(), None);
    let Some(StepView::Execute {
        statement,
        slot,
        params: view,
    }) = f.step(0)
    else {
        panic!("the one step is the statement: {f:?}")
    };
    assert_eq!((statement, slot), (&insert, StatementSlot(0)));
    assert_eq!(
        owned(view),
        [
            (TypeOid::INT8, Some(int8(1).to_vec())),
            (TypeOid::TEXT, Some(vec![]))
        ]
    );

    // Its parameters are checked as a flight's are.
    assert_eq!(
        SingleStatement::new(&insert, &Params::new()).unwrap_err(),
        FlightError::ParamCount {
            expected: 2,
            found: 0
        }
    );
    let wrong = params(&[
        (TypeOid::INT4, Some(&1i32.to_be_bytes())),
        (TypeOid::TEXT, None),
    ]);
    assert_eq!(
        SingleStatement::new(&insert, &wrong).unwrap_err(),
        FlightError::ParamType {
            index: 0,
            expected: TypeOid::INT8,
            found: TypeOid::INT4
        }
    );
    let inferred = stmt("SELECT $1", &[TypeOid::UNSPECIFIED]);
    assert_eq!(
        SingleStatement::new(&inferred, &params(&[(TypeOid::UNSPECIFIED, None)])).unwrap_err(),
        FlightError::UnspecifiedParamType { index: 0 }
    );
}

#[test]
fn a_shared_statement_and_a_leased_flight_are_different_exchanges() {
    let insert = insert();
    let single = SingleStatement::new(&insert, &order(1, None)).unwrap();
    let one_step = single.as_flight().clone();

    // Recorded on the shared lane, replayed through a lease: a mismatch.
    let mut script = Recording::new();
    script
        .shared(single.clone(), DeadlineRule::Any, Ok(returned(1)))
        .unwrap();
    let db = FakeDatabase::new(script);
    assert!(panics(|| drop(ready(db.lease(Deadline::NONE)))));
    assert!(db.check().is_err());

    // Recorded as a flight on a lease, replayed on the shared lane: a
    // mismatch, although the flight has the same one step.
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Any);
    let reply = FlightReply::completed(&one_step, vec![returned(1)], TxStatus::Idle).unwrap();
    script.flight(lease, one_step.clone(), DeadlineRule::Any, reply);
    script.release(lease);
    let db = FakeDatabase::new(script);
    assert!(panics(|| drop(ready(
        db.run_shared(&single, Deadline::NONE)
    ))));
    assert!(db.check().is_err());

    // The shared lane may stop waiting and report a cancelled statement in
    // doubt (it may still run and commit); the fake replays that exactly.
    let mut script = Recording::new();
    let gave_up = Failure::in_doubt(0, DbError::cancelled("deadline passed while waiting"));
    script
        .shared(single.clone(), DeadlineRule::Bounded, Err(gave_up.clone()))
        .unwrap();
    let db = FakeDatabase::new(script);
    let outcome = ready(db.run_shared(&single, in_one_minute()));
    assert_eq!(outcome, Err(gave_up));
    db.verify();
}

#[test]
fn a_lease_reports_the_status_of_its_last_flight() {
    let insert = insert();
    let open = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, None))?;
        Ok(())
    });
    let dup = flight(|f| f.execute(&insert, &order(1, None)).map(|_| ()));
    let undo = flight(|f| f.rollback().map(|_| ()));
    let again = transaction(2);

    let mut script = Recording::new();
    let l0 = script.grant_lease(DeadlineRule::Any);
    let replies = [
        FlightReply::completed(&open, vec![returned(1)], TxStatus::InTransaction).unwrap(),
        FlightReply::failed(
            &dup,
            vec![],
            Failure::new(0, unique_violation()),
            TxStatus::Failed,
        )
        .unwrap(),
        FlightReply::completed(&undo, vec![], TxStatus::Idle).unwrap(),
        lost_connection_reply(&again, vec![returned(2)], 2).unwrap(),
    ];
    for (f, reply) in [&open, &dup, &undo, &again].into_iter().zip(&replies) {
        script.flight(l0, f.clone(), DeadlineRule::Any, reply.clone());
    }
    script.release(l0);

    let db = FakeDatabase::new(script);
    let mut lease: FakeLease = ready(db.lease(Deadline::NONE)).unwrap();
    assert_eq!(
        lease.status(),
        TxStatus::Idle,
        "a lease starts with no transaction"
    );
    let mut seen = Vec::new();
    for f in [&open, &dup, &undo, &again] {
        let reply = ready(lease.send(f, Deadline::NONE));
        assert_eq!(lease.status(), reply.status());
        seen.push(lease.status());
    }
    assert_eq!(
        seen,
        [
            TxStatus::InTransaction,
            TxStatus::Failed,
            TxStatus::Idle,
            TxStatus::Broken
        ]
    );
    drop(lease);
    db.verify();
}

// ── 3. values: binary slices with a type code ──────────────────────────────

#[test]
fn null_and_empty_values_stay_distinct_from_params_to_the_step() {
    let s = stmt(
        "INSERT INTO files (name, label, data, size) VALUES ($1, $2, $3, $4)",
        &[TypeOid::TEXT, TypeOid::TEXT, TypeOid::BYTEA, TypeOid::INT8],
    );
    let mut p = Params::new();
    p.push(TypeOid::TEXT, Some(b""))
        .push_null(TypeOid::TEXT)
        .push(TypeOid::BYTEA, Some(&[0x00, 0xff]))
        .push_with(TypeOid::INT8, |out| out.extend_from_slice(&int8(-1)));
    assert_eq!(p.len(), 4);
    assert_eq!(p.byte_len(), 2 + 8);
    assert_eq!(
        p.get(0),
        Some(Param {
            ty: TypeOid::TEXT,
            value: Some(&[])
        })
    );
    assert_eq!(
        p.get(1),
        Some(Param {
            ty: TypeOid::TEXT,
            value: None
        })
    );
    assert_ne!(p.get(0), p.get(1));
    assert!(p.get(4).is_none());

    let f = flight(|f| f.execute(&s, &p).map(|_| ()));
    let Some(StepView::Execute { params: view, .. }) = f.step(0) else {
        panic!("{f:?}")
    };
    assert_eq!(
        owned(view),
        [
            (TypeOid::TEXT, Some(vec![])),
            (TypeOid::TEXT, None),
            (TypeOid::BYTEA, Some(vec![0x00, 0xff])),
            (TypeOid::INT8, Some(int8(-1).to_vec())),
        ]
    );

    // An empty value and NULL make different flights, so the fake tells
    // them apart.
    let mut other = Params::new();
    other
        .push_null(TypeOid::TEXT)
        .push_null(TypeOid::TEXT)
        .push(TypeOid::BYTEA, Some(&[0x00, 0xff]))
        .push(TypeOid::INT8, Some(&int8(-1)));
    assert_ne!(f, flight(|f| f.execute(&s, &other).map(|_| ())));
}

#[test]
fn a_parameter_must_carry_the_statements_type_code() {
    let s = stmt(
        "SELECT * FROM orders WHERE id = $1 AND note = $2",
        &[TypeOid::INT8, TypeOid::TEXT],
    );
    let mut f = Flight::new();
    let int4 = params(&[
        (TypeOid::INT4, Some(&7i32.to_be_bytes())),
        (TypeOid::TEXT, None),
    ]);
    assert_eq!(
        f.execute(&s, &int4).unwrap_err(),
        FlightError::ParamType {
            index: 0,
            expected: TypeOid::INT8,
            found: TypeOid::INT4
        }
    );
    let varchar = params(&[(TypeOid::INT8, Some(&int8(7))), (TypeOid::VARCHAR, None)]);
    assert_eq!(
        f.execute(&s, &varchar).unwrap_err(),
        FlightError::ParamType {
            index: 1,
            expected: TypeOid::TEXT,
            found: TypeOid::VARCHAR
        }
    );
    let one = params(&[(TypeOid::INT8, Some(&int8(7)))]);
    assert_eq!(
        f.execute(&s, &one).unwrap_err(),
        FlightError::ParamCount {
            expected: 2,
            found: 1
        }
    );
    assert!(
        f.is_empty() && f.statement_count() == 0,
        "nothing was added"
    );

    // A type left to the server (for a description) cannot be executed: the
    // value could not be sent in binary.
    let inferred = stmt("SELECT $1::int8", &[TypeOid::UNSPECIFIED]);
    assert_eq!(
        f.execute(&inferred, &params(&[(TypeOid::INT8, Some(&int8(1)))]))
            .unwrap_err(),
        FlightError::UnspecifiedParamType { index: 0 }
    );
}

/// The body of a `DataRow` message: a 16-bit count, then each value as a
/// 32-bit length (`-1` for `NULL`) and its bytes, big-endian.
fn data_row(values: &[Option<&[u8]>]) -> Vec<u8> {
    let mut body = (values.len() as u16).to_be_bytes().to_vec();
    for value in values {
        match value {
            None => body.extend_from_slice(&(-1i32).to_be_bytes()),
            Some(bytes) => {
                body.extend_from_slice(&(bytes.len() as i32).to_be_bytes());
                body.extend_from_slice(bytes);
            }
        }
    }
    body
}

#[test]
fn rows_read_data_row_bodies_as_the_wire_carries_them() {
    let columns: Arc<[Column]> = Arc::from(vec![
        Column::new("id", TypeOid::INT8),
        Column::new("label", TypeOid::TEXT),
        Column::new("data", TypeOid::BYTEA),
    ]);
    let mut rows = Rows::new(Arc::clone(&columns));
    rows.push_data_row(&data_row(&[Some(&int8(1)), Some(b""), None]))
        .unwrap();
    rows.push_row([Some(&int8(2)[..]), None, Some(&[][..])])
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.columns(), &columns[..]);
    assert_eq!(rows.byte_len(), 16);

    let first = rows.row(0).unwrap();
    assert_eq!(first.len(), 3);
    assert_eq!(first.get(0), Some(&int8(1)[..]));
    assert_eq!(first.get(1), Some(&[][..]), "an empty text is not NULL");
    assert_eq!(first.get(2), None);
    assert_eq!((first.is_null(1), first.is_null(2)), (false, true));
    assert_eq!(
        [first.ty(0), first.ty(1), first.ty(2)],
        [TypeOid::INT8, TypeOid::TEXT, TypeOid::BYTEA]
    );
    let second: Vec<Option<&[u8]>> = rows.row(1).unwrap().iter().collect();
    assert_eq!(second, [Some(&int8(2)[..]), None, Some(&[][..])]);
    assert!(rows.row(2).is_none());
    assert_eq!(rows.iter().len(), 2);

    // Malformed bodies are refused and leave the rows as they were.
    let before = rows.clone();
    let mut truncated = data_row(&[Some(&int8(3)), Some(b"x"), None]);
    truncated.remove(9); // one byte of the bigint
    let mut trailing = data_row(&[Some(&int8(3)), Some(b"x"), None]);
    trailing.push(0);
    let mut minus_two = data_row(&[Some(&int8(3)), Some(b"x"), None]);
    let at = minus_two.len() - 4;
    minus_two[at..].copy_from_slice(&(-2i32).to_be_bytes());
    for (body, expected) in [
        (truncated, RowsError::Malformed),
        (trailing, RowsError::Malformed),
        (minus_two, RowsError::Malformed),
        (vec![0], RowsError::Malformed),
        (
            data_row(&[Some(&int8(3)), None]),
            RowsError::ColumnCount {
                expected: 3,
                found: 2,
            },
        ),
    ] {
        assert_eq!(rows.push_data_row(&body), Err(expected), "{body:?}");
        assert_eq!(rows, before);
    }
    assert_eq!(
        rows.push_row([None, None]),
        Err(RowsError::ColumnCount {
            expected: 3,
            found: 2
        })
    );
    assert_eq!(
        rows.push_row([None, None, None, None]),
        Err(RowsError::ColumnCount {
            expected: 3,
            found: 4
        })
    );
    assert_eq!(rows, before);
}

#[test]
fn every_storage_type_of_17_8_has_its_postgresql_type_code() {
    // §17.8(2): the column type of each Ryo type, with the OID PostgreSQL's
    // catalogue gives it; §20.1(2): a hole of a list type is sent as an
    // array, so each also has its array type.
    let table = [
        ("boolean", TypeOid::BOOL, 16, TypeOid::BOOL_ARRAY, 1000),
        ("bigint", TypeOid::INT8, 20, TypeOid::INT8_ARRAY, 1016),
        (
            "numeric",
            TypeOid::NUMERIC,
            1700,
            TypeOid::NUMERIC_ARRAY,
            1231,
        ),
        (
            "double precision",
            TypeOid::FLOAT8,
            701,
            TypeOid::FLOAT8_ARRAY,
            1022,
        ),
        ("text", TypeOid::TEXT, 25, TypeOid::TEXT_ARRAY, 1009),
        ("bytea", TypeOid::BYTEA, 17, TypeOid::BYTEA_ARRAY, 1001),
        (
            "timestamptz",
            TypeOid::TIMESTAMPTZ,
            1184,
            TypeOid::TIMESTAMPTZ_ARRAY,
            1185,
        ),
        ("date", TypeOid::DATE, 1082, TypeOid::DATE_ARRAY, 1182),
        ("uuid", TypeOid::UUID, 2950, TypeOid::UUID_ARRAY, 2951),
        ("jsonb", TypeOid::JSONB, 3802, TypeOid::JSONB_ARRAY, 3807),
    ];
    for (name, ty, oid, array, array_oid) in table {
        assert_eq!(ty, TypeOid(oid), "{name}");
        assert_eq!(array, TypeOid(array_oid), "{name}[]");
    }
    assert_eq!(TypeOid::UNSPECIFIED, TypeOid(0));
}

#[test]
fn command_tags_give_the_number_of_rows() {
    // `s.run()` yields the number of rows the statement changed (§20.2).
    for (tag, count) in [
        ("INSERT 0 3", Some(3)),
        ("UPDATE 0", Some(0)),
        ("DELETE 12", Some(12)),
        ("MERGE 2", Some(2)),
        ("SELECT 5", Some(5)),
        ("COPY 9", Some(9)),
        ("FETCH 1", Some(1)),
        ("MOVE 4", Some(4)),
        ("BEGIN", None),
        ("COMMIT", None),
        ("ROLLBACK", None),
        ("CREATE TABLE", None),
        ("SAVEPOINT", None),
        ("", None),
    ] {
        assert_eq!(StatementResult::affected_from_tag(tag), count, "{tag:?}");
    }
}

// ── 4. classified errors ───────────────────────────────────────────────────

/// The classes the task entry names, with their SQLSTATEs.
const CLASSIFIED: [(&str, ErrorKind); 7] = [
    ("40001", ErrorKind::SerializationFailure),
    ("40P01", ErrorKind::Deadlock),
    ("23505", ErrorKind::UniqueViolation),
    ("23503", ErrorKind::ForeignKeyViolation),
    ("23514", ErrorKind::CheckViolation),
    ("23502", ErrorKind::NotNullViolation),
    ("57014", ErrorKind::Cancelled),
];

const ALL_KINDS: [ErrorKind; 9] = [
    ErrorKind::SerializationFailure,
    ErrorKind::Deadlock,
    ErrorKind::UniqueViolation,
    ErrorKind::ForeignKeyViolation,
    ErrorKind::CheckViolation,
    ErrorKind::NotNullViolation,
    ErrorKind::Cancelled,
    ErrorKind::ConnectionLost,
    ErrorKind::Other,
];

/// No wildcard: if a kind is added or removed, this stops compiling, which
/// is what the transaction manager's exhaustive match relies on.
fn label(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::SerializationFailure => "cannot serialise",
        ErrorKind::Deadlock => "deadlock",
        ErrorKind::UniqueViolation => "unique",
        ErrorKind::ForeignKeyViolation => "foreign key",
        ErrorKind::CheckViolation => "check",
        ErrorKind::NotNullViolation => "not null",
        ErrorKind::Cancelled => "cancelled",
        ErrorKind::ConnectionLost => "connection lost",
        ErrorKind::Other => "other",
    }
}

#[test]
fn the_classified_sqlstates_have_their_own_kinds_and_keep_their_code() {
    for (code, expected) in CLASSIFIED {
        let state = SqlState::parse(code).unwrap();
        assert_eq!(
            ErrorKind::classify(state, Severity::Error),
            expected,
            "{code}"
        );
        let error = DbError::server(state, Severity::Error, "it failed");
        assert_eq!(error.kind(), expected, "{code}");
        assert_eq!(
            error.code().map(|c| c.as_str().to_owned()),
            Some(code.to_owned())
        );
        assert_eq!(error.severity(), Some(Severity::Error));
        assert_eq!(error.message(), "it failed");
        assert!(error.to_string().contains(code), "{error}");
    }
    let constants = [
        SqlState::SERIALIZATION_FAILURE,
        SqlState::DEADLOCK_DETECTED,
        SqlState::UNIQUE_VIOLATION,
        SqlState::FOREIGN_KEY_VIOLATION,
        SqlState::CHECK_VIOLATION,
        SqlState::NOT_NULL_VIOLATION,
        SqlState::QUERY_CANCELED,
    ];
    for ((code, _), constant) in CLASSIFIED.iter().zip(constants) {
        assert_eq!(constant.as_str(), *code);
    }
}

#[test]
fn every_other_sqlstate_is_other_with_its_code_kept() {
    // Near misses in the classified classes, and ordinary errors.
    for code in [
        "23000", "23001", "23P01", "40000", "40002", "40003", "42601", "42P01", "42501", "22012",
        "22023", "22P02", "25006", "25P02", "55P03", "57000", "0A000", "53100", "XX000", "P0001",
    ] {
        let error = server(code, Severity::Error);
        assert_eq!(error.kind(), ErrorKind::Other, "{code}");
        assert_eq!(error.code(), SqlState::parse(code), "{code}");
        assert_eq!(error.code().unwrap().as_str(), code);
        assert!(!error.kind().is_retryable(), "{code}");
        assert!(!error.kind().is_constraint_violation(), "{code}");
    }
}

#[test]
fn a_lost_connection_is_classified_as_connection_lost() {
    // Task entry: "connection lost". PostgreSQL's connection exception
    // class 08 at severity ERROR does not end the session (the server sends
    // 08P01 for a Bind with too few values and goes on; a function can raise any
    // class-08 code), so it is Other with the code kept: a healthy
    // connection is never reported lost.
    for code in [
        "08000", "08001", "08003", "08004", "08006", "08007", "08P01",
    ] {
        let error = server(code, Severity::Error);
        assert_eq!(error.kind(), ErrorKind::Other, "{code}");
        assert_eq!(error.code().unwrap().as_str(), code, "the code is kept");
        assert!(!error.kind().is_retryable(), "{code}");
    }
    // A failure the client observed itself carries no SQLSTATE.
    let eof = DbError::connection_lost("unexpected end of stream");
    assert_eq!(
        (eof.kind(), eof.code(), eof.severity()),
        (ErrorKind::ConnectionLost, None, None)
    );
    assert_eq!(eof.message(), "unexpected end of stream");

    // From the contract's own documentation only (no clause of the
    // specification says it): a FATAL or PANIC ends the session, whatever
    // its code.
    for (code, severity) in [
        ("57P01", Severity::Fatal),
        ("08P01", Severity::Fatal),
        ("28P01", Severity::Fatal),
        ("3D000", Severity::Fatal),
        ("XX000", Severity::Panic),
    ] {
        let error = server(code, severity);
        assert_eq!(
            error.kind(),
            ErrorKind::ConnectionLost,
            "{code} {severity:?}"
        );
        assert_eq!(error.code().unwrap().as_str(), code);
        assert_eq!(error.severity(), Some(severity));
    }
}

#[test]
fn only_serialization_failure_and_deadlock_raise_the_retry_signal() {
    // §19.3(1).
    let retryable: Vec<ErrorKind> = ALL_KINDS.into_iter().filter(|k| k.is_retryable()).collect();
    assert_eq!(
        retryable,
        [ErrorKind::SerializationFailure, ErrorKind::Deadlock]
    );
    let constraints: Vec<ErrorKind> = ALL_KINDS
        .into_iter()
        .filter(|k| k.is_constraint_violation())
        .collect();
    assert_eq!(
        constraints,
        [
            ErrorKind::UniqueViolation,
            ErrorKind::ForeignKeyViolation,
            ErrorKind::CheckViolation,
            ErrorKind::NotNullViolation
        ]
    );
    // The set is closed and each kind is distinct.
    let labels: HashSet<&str> = ALL_KINDS.into_iter().map(label).collect();
    assert_eq!(labels.len(), ALL_KINDS.len());
}

#[test]
fn a_cancelled_statement_is_cancelled_whoever_stopped_it() {
    // §11.5(3), §11.5(6): the server's 57014 and the client giving up.
    assert_eq!(
        server("57014", Severity::Error).kind(),
        ErrorKind::Cancelled
    );
    let early = DbError::cancelled("the deadline passed before sending");
    assert_eq!(
        (early.kind(), early.code(), early.severity()),
        (ErrorKind::Cancelled, None, None)
    );
    assert!(!early.kind().is_retryable());
}

#[test]
fn errors_keep_the_fields_that_name_the_constraint_table_and_column() {
    // §17.8(3) names constraints; the data runtime maps them back to fields.
    let error = server("23505", Severity::Error)
        .with_schema("public")
        .with_table("orders")
        .with_constraint("orders_ref_key")
        .with_detail("Key (ref)=(A-1) already exists.")
        .with_hint("none");
    assert_eq!(error.schema(), Some("public"));
    assert_eq!(error.table(), Some("orders"));
    assert_eq!(error.constraint(), Some("orders_ref_key"));
    assert_eq!(error.detail(), Some("Key (ref)=(A-1) already exists."));
    assert_eq!(error.hint(), Some("none"));
    assert_eq!(error.column(), None);
    assert_eq!(error.kind(), ErrorKind::UniqueViolation);
    assert_eq!(error.clone(), error);

    let not_null = server("23502", Severity::Error)
        .with_table("orders")
        .with_column("note");
    assert_eq!(not_null.column(), Some("note"));
    assert_eq!(not_null.constraint(), None);

    let check = server("23514", Severity::Error).with_constraint("orders_require_1");
    assert_eq!(check.constraint(), Some("orders_require_1"));
    assert_eq!(check.kind(), ErrorKind::CheckViolation);
}

#[test]
fn a_sqlstate_is_five_digits_or_capital_letters() {
    let state = SqlState::parse("40P01").unwrap();
    assert_eq!((state.as_str(), state.class()), ("40P01", "40"));
    assert_eq!(state.to_string(), "40P01");
    for bad in ["40p01", "4000", "400010", "40-01", "", "4000 ", "４0001"] {
        assert_eq!(SqlState::parse(bad), None, "{bad:?}");
    }
    assert_eq!(Severity::parse("ERROR"), Some(Severity::Error));
    assert_eq!(Severity::parse("FATAL"), Some(Severity::Fatal));
    assert_eq!(Severity::parse("PANIC"), Some(Severity::Panic));
    for not_an_error in ["WARNING", "NOTICE", "LOG", "error", ""] {
        assert_eq!(Severity::parse(not_an_error), None, "{not_an_error:?}");
    }
}

// ── 5. the fake replays exactly ────────────────────────────────────────────

#[test]
fn a_recording_replays_each_exchange_in_order_with_the_recorded_reply() {
    let insert = insert();
    let first = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, Some(b"a")))?;
        Ok(())
    });
    let commit = flight(|f| {
        f.execute(&insert, &order(2, None))?;
        f.notify("ryo_events", "order:2")?;
        f.commit()?;
        Ok(())
    });
    let first_reply =
        FlightReply::completed(&first, vec![returned(1)], TxStatus::InTransaction).unwrap();
    let commit_reply = FlightReply::completed(&commit, vec![returned(2)], TxStatus::Idle).unwrap();
    let select =
        SingleStatement::new(&stmt("SELECT count(*) FROM orders", &[]), &Params::new()).unwrap();
    let mut counted = Rows::new(Arc::from(vec![Column::new("count", TypeOid::INT8)]));
    counted.push_row([Some(&int8(2)[..])]).unwrap();
    let count_reply = Ok(StatementResult::new(counted, Some(1)));
    let to_describe = Statement::new(
        "SELECT id FROM orders WHERE note = $1",
        [TypeOid::UNSPECIFIED],
    )
    .unwrap();
    let description = Ok(Description::new(
        [TypeOid::TEXT],
        Some(Arc::from(vec![Column::new("id", TypeOid::INT8)])),
    ));

    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Bounded);
    assert_eq!(lease, LeaseId(0));
    script.flight(
        lease,
        first.clone(),
        DeadlineRule::Bounded,
        first_reply.clone(),
    );
    script.flight(
        lease,
        commit.clone(),
        DeadlineRule::Unbounded,
        commit_reply.clone(),
    );
    script.release(lease);
    script
        .shared(select.clone(), DeadlineRule::Bounded, count_reply.clone())
        .unwrap();
    script
        .describe(to_describe.clone(), DeadlineRule::Any, description.clone())
        .unwrap();
    assert_eq!(script.exchanges().len(), 6);

    let db = FakeDatabase::new(script);
    assert_eq!(db.remaining(), 6);
    let mut held = ready(db.lease(in_one_minute())).unwrap();
    assert_eq!(ready(held.send(&first, in_one_minute())), first_reply);
    assert_eq!(ready(held.send(&commit, Deadline::NONE)), commit_reply);
    assert_eq!(db.remaining(), 3);
    drop(held);
    assert_eq!(ready(db.run_shared(&select, in_one_minute())), count_reply);
    assert_eq!(
        ready(db.describe(&to_describe, Deadline::NONE)),
        description
    );
    assert_eq!(db.remaining(), 0);
    assert_eq!(db.check(), Ok(()));
    db.verify();
}

/// Plays `base` as the one flight of a lease, but sends `sent`; returns
/// whether the fake reported a mismatch (both by panicking and in `check`).
fn mismatch(base: &Flight, sent: &Flight) -> bool {
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Any);
    let reply = FlightReply::completed(
        base,
        (0..base.statement_count())
            .map(|i| returned(i as i64))
            .collect(),
        TxStatus::Idle,
    )
    .unwrap();
    script.flight(lease, base.clone(), DeadlineRule::Any, reply);
    script.release(lease);
    let db = FakeDatabase::new(script);
    let mut held = ready(db.lease(Deadline::NONE)).unwrap();
    let panicked = panics(|| drop(ready(held.send(sent, Deadline::NONE))));
    drop(held);
    let checked = db.check();
    assert_eq!(
        panicked,
        checked.is_err(),
        "a panic and check() must agree: {checked:?}"
    );
    if panicked {
        assert!(
            panics(|| db.verify()),
            "verify() fails after a swallowed mismatch"
        );
    }
    panicked
}

#[test]
fn a_flight_that_differs_in_any_one_respect_is_a_mismatch() {
    let insert = insert();
    let note = order(1, Some(b"note"));
    // BEGIN; INSERT; SAVEPOINT; NOTIFY; COMMIT, varied one part at a time.
    let build = |begin: Begin, s: &Arc<Statement>, p: &Params, sp: u32, payload: &str| {
        flight(|f| {
            f.begin(begin)?;
            f.execute(s, p)?;
            f.savepoint(SavepointId(sp))?;
            f.notify("ryo_events", payload)?;
            f.commit()?;
            Ok(())
        })
    };
    let base = build(READ_WRITE, &insert, &note, 1, "e:1");
    let again = build(READ_WRITE, &insert, &note, 1, "e:1");
    assert!(!mismatch(&base, &again), "the same flight built again");

    let respaced = stmt(
        "INSERT INTO orders (id, note) VALUES ($1, $2)  RETURNING id",
        insert.param_types(),
    );
    let mut byte = int8(1);
    byte[7] = 2;
    let other_byte = params(&[(TypeOid::INT8, Some(&byte)), (TypeOid::TEXT, Some(b"note"))]);
    let int4_insert = stmt(insert.text(), &[TypeOid::INT4, TypeOid::TEXT]);
    let int4 = params(&[
        (TypeOid::INT4, Some(&1i32.to_be_bytes())),
        (TypeOid::TEXT, Some(b"note")),
    ]);
    let reordered = flight(|f| {
        f.begin(READ_WRITE)?;
        f.savepoint(SavepointId(1))?;
        f.execute(&insert, &note)?;
        f.notify("ryo_events", "e:1")?;
        f.commit()?;
        Ok(())
    });
    let without_commit = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &note)?;
        f.savepoint(SavepointId(1))?;
        f.notify("ryo_events", "e:1")?;
        Ok(())
    });
    let mut with_rollback = without_commit.clone();
    with_rollback.rollback().unwrap();
    for (what, sent) in [
        (
            "statement text",
            build(READ_WRITE, &respaced, &note, 1, "e:1"),
        ),
        (
            "one parameter byte",
            build(READ_WRITE, &insert, &other_byte, 1, "e:1"),
        ),
        (
            "a type code",
            build(READ_WRITE, &int4_insert, &int4, 1, "e:1"),
        ),
        (
            "read-only begin",
            build(READ_ONLY, &insert, &note, 1, "e:1"),
        ),
        (
            "savepoint number",
            build(READ_WRITE, &insert, &note, 2, "e:1"),
        ),
        (
            "notification payload",
            build(READ_WRITE, &insert, &note, 1, "e:2"),
        ),
        ("step order", reordered),
        ("a step missing", without_commit),
        ("ROLLBACK for COMMIT", with_rollback),
    ] {
        assert!(mismatch(&base, &sent), "{what}");
    }

    // NULL against an empty value, both ways.
    let null = build(READ_WRITE, &insert, &order(1, None), 1, "e:1");
    let empty = build(READ_WRITE, &insert, &order(1, Some(b"")), 1, "e:1");
    assert!(mismatch(&null, &empty) && mismatch(&empty, &null));

    // A step added.
    let short = flight(|f| f.begin(READ_WRITE).map(|_| ()));
    let mut longer = short.clone();
    longer.commit().unwrap();
    assert!(mismatch(&short, &longer));
}

#[test]
fn a_flight_sent_on_another_lease_is_a_mismatch() {
    let f = transaction(1);
    let mut script = Recording::new();
    let l0 = script.grant_lease(DeadlineRule::Any);
    let l1 = script.grant_lease(DeadlineRule::Any);
    let reply = FlightReply::completed(&f, vec![returned(1)], TxStatus::Idle).unwrap();
    script.flight(l1, f.clone(), DeadlineRule::Any, reply);
    script.release(l1);
    script.release(l0);
    let db = FakeDatabase::new(script);
    let mut first = ready(db.lease(Deadline::NONE)).unwrap();
    let second = ready(db.lease(Deadline::NONE)).unwrap();
    assert!(panics(|| drop(ready(first.send(&f, Deadline::NONE)))));
    drop(second);
    drop(first);
    assert!(db.check().is_err());
}

#[test]
fn a_deadline_must_satisfy_the_recorded_rule() {
    // §11.5(5): a commit already under way is sent without a deadline;
    // §11.5(6): a statement is bounded by the turn's remaining time. A
    // recording can require either, and the fake holds a call to it.
    let f = transaction(1);
    let script_with = |rule| {
        let mut script = Recording::new();
        let lease = script.grant_lease(DeadlineRule::Any);
        let reply = FlightReply::completed(&f, vec![returned(1)], TxStatus::Idle).unwrap();
        script.flight(lease, f.clone(), rule, reply);
        script.release(lease);
        FakeDatabase::new(script)
    };
    for (rule, deadline, admitted) in [
        (DeadlineRule::Unbounded, Deadline::NONE, true),
        (DeadlineRule::Unbounded, in_one_minute(), false),
        (DeadlineRule::Bounded, in_one_minute(), true),
        (DeadlineRule::Bounded, Deadline::NONE, false),
        (DeadlineRule::Any, Deadline::NONE, true),
        (DeadlineRule::Any, in_one_minute(), true),
    ] {
        assert_eq!(rule.admits(deadline), admitted, "{rule:?} {deadline:?}");
        let db = script_with(rule);
        let mut held = ready(db.lease(Deadline::NONE)).unwrap();
        let panicked = panics(|| drop(ready(held.send(&f, deadline))));
        drop(held);
        assert_eq!(panicked, !admitted, "{rule:?} {deadline:?}");
        assert_eq!(db.check().is_ok(), admitted, "{rule:?} {deadline:?}");
    }
    assert_eq!(DeadlineRule::of(Deadline::NONE), DeadlineRule::Unbounded);
    assert_eq!(DeadlineRule::of(in_one_minute()), DeadlineRule::Bounded);
}

#[test]
fn a_shared_statement_or_description_that_differs_is_a_mismatch() {
    let insert = insert();
    let sent = SingleStatement::new(&insert, &order(1, Some(b"x"))).unwrap();
    let recorded = SingleStatement::new(&insert, &order(1, Some(b"y"))).unwrap();
    let mut script = Recording::new();
    script
        .shared(recorded, DeadlineRule::Any, Ok(returned(1)))
        .unwrap();
    let db = FakeDatabase::new(script);
    assert!(panics(|| drop(ready(db.run_shared(&sent, Deadline::NONE)))));
    assert!(db.check().is_err());

    let mut script = Recording::new();
    let as_text = Statement::new("SELECT $1", [TypeOid::TEXT]).unwrap();
    let inferred = Statement::new("SELECT $1", [TypeOid::UNSPECIFIED]).unwrap();
    script
        .describe(
            inferred,
            DeadlineRule::Any,
            Ok(Description::new([TypeOid::TEXT], None)),
        )
        .unwrap();
    let db = FakeDatabase::new(script);
    assert!(panics(|| drop(ready(
        db.describe(&as_text, Deadline::NONE)
    ))));
    assert!(db.check().is_err());
}

#[test]
fn leftover_exchanges_and_calls_past_the_end_fail_verification() {
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Any);
    script.release(lease);
    let db = FakeDatabase::new(script);
    assert_eq!(db.remaining(), 2);
    assert!(db.check().is_err(), "nothing was played");
    assert!(panics(|| db.verify()));

    let db = FakeDatabase::new(Recording::new());
    assert_eq!(db.check(), Ok(()));
    assert!(panics(|| drop(ready(db.lease(Deadline::NONE)))));
    assert!(db.check().is_err(), "a call past the end is remembered");
}

#[test]
fn a_dropped_lease_must_match_the_recorded_release() {
    let mut script = Recording::new();
    let l0 = script.grant_lease(DeadlineRule::Any);
    let l1 = script.grant_lease(DeadlineRule::Any);
    script.release(l0);
    script.release(l1);
    let db = FakeDatabase::new(script);
    let first = ready(db.lease(Deadline::NONE)).unwrap();
    let second = ready(db.lease(Deadline::NONE)).unwrap();
    // Dropped in the other order: recorded as a mismatch, without a panic
    // in `drop`.
    assert!(!panics(|| drop(second)));
    drop(first);
    assert!(db.check().is_err());
}

#[test]
fn a_refused_lease_returns_the_recorded_error() {
    for error in [
        AcquireError::DeadlinePassed,
        AcquireError::Closed,
        AcquireError::Failed(DbError::connection_lost("connection refused")),
    ] {
        let mut script = Recording::new();
        script.refuse_lease(DeadlineRule::Bounded, error.clone());
        let db = FakeDatabase::new(script);
        let outcome = ready(db.lease(in_one_minute()));
        assert_eq!(outcome.err(), Some(error));
        db.verify();
    }
}

/// A turn-like run: a transaction in two flights, a shared read, a
/// description. Returns every reply, in order.
fn run<D: Database>(db: &D) -> Vec<String> {
    let insert = insert();
    let mut seen = Vec::new();
    let mut lease = ready(db.lease(in_one_minute())).unwrap();
    let open = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, None))?;
        Ok(())
    });
    let close = flight(|f| {
        f.execute(&insert, &order(1, Some(b"dup")))?;
        f.commit()?;
        Ok(())
    });
    seen.push(format!("{:?}", ready(lease.send(&open, in_one_minute()))));
    seen.push(format!("{:?}", lease.status()));
    seen.push(format!("{:?}", ready(lease.send(&close, Deadline::NONE))));
    seen.push(format!("{:?}", lease.status()));
    drop(lease);
    let read = SingleStatement::new(&stmt("SELECT 1", &[]), &Params::new()).unwrap();
    seen.push(format!(
        "{:?}",
        ready(db.run_shared(&read, in_one_minute()))
    ));
    let s = Statement::new("SELECT $1", [TypeOid::UNSPECIFIED]).unwrap();
    seen.push(format!("{:?}", ready(db.describe(&s, in_one_minute()))));
    seen
}

#[test]
fn a_recorder_captures_a_run_that_the_fake_replays_identically() {
    let insert = insert();
    let open = flight(|f| {
        f.begin(READ_WRITE)?;
        f.execute(&insert, &order(1, None))?;
        Ok(())
    });
    let close = flight(|f| {
        f.execute(&insert, &order(1, Some(b"dup")))?;
        f.commit()?;
        Ok(())
    });
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Bounded);
    script.flight(
        lease,
        open.clone(),
        DeadlineRule::Bounded,
        FlightReply::completed(&open, vec![returned(1)], TxStatus::InTransaction).unwrap(),
    );
    script.flight(
        lease,
        close.clone(),
        DeadlineRule::Unbounded,
        FlightReply::failed(
            &close,
            vec![],
            Failure::new(0, unique_violation()),
            TxStatus::Failed,
        )
        .unwrap(),
    );
    script.release(lease);
    let read = SingleStatement::new(&stmt("SELECT 1", &[]), &Params::new()).unwrap();
    script
        .shared(
            read,
            DeadlineRule::Bounded,
            Ok(StatementResult::new(Rows::empty(), Some(1))),
        )
        .unwrap();
    let s = Statement::new("SELECT $1", [TypeOid::UNSPECIFIED]).unwrap();
    script
        .describe(
            s,
            DeadlineRule::Bounded,
            Ok(Description::new([TypeOid::TEXT], None)),
        )
        .unwrap();

    // Record a run against the scripted database.
    let recorder = Recorder::new(FakeDatabase::new(script.clone()));
    let live = run(&recorder);
    recorder.inner().verify();
    let recording = recorder.recording();
    assert_eq!(
        recording, script,
        "the recording holds exactly the exchanges of the run"
    );

    // Replay it: the same replies, in the same order.
    let replay = FakeDatabase::new(recording);
    assert_eq!(run(&replay), live);
    replay.verify();
}

#[test]
fn the_fake_answers_at_once_and_from_any_thread() {
    fn shareable<T: Send + Sync + Clone + 'static>(_: &T) {}
    let f = transaction(1);
    let mut script = Recording::new();
    let lease = script.grant_lease(DeadlineRule::Any);
    let reply = FlightReply::completed(&f, vec![returned(1)], TxStatus::Idle).unwrap();
    script.flight(lease, f.clone(), DeadlineRule::Any, reply.clone());
    script.release(lease);
    let db = FakeDatabase::new(script);
    shareable(&db);
    let clone = db.clone();
    let seen = std::thread::spawn(move || {
        let mut held = ready(clone.lease(Deadline::NONE)).unwrap();
        ready(held.send(&f, Deadline::NONE))
    })
    .join()
    .unwrap();
    assert_eq!(seen, reply);
    db.verify();
}

/// The shape of the transaction manager's unit tests (T-DR-01) against the
/// fake: a turn's transaction on a fresh lease, run again on a retryable
/// failure (§19.3(1)) at most five times (§19.3(5)), never when the commit
/// is in doubt. Returns the number of runs and the last reply.
fn run_turn(db: &FakeDatabase, f: &Flight) -> (usize, FlightReply) {
    let mut runs = 0;
    loop {
        runs += 1;
        let mut lease = ready(db.lease(Deadline::NONE)).unwrap();
        let reply = ready(lease.send(f, Deadline::NONE));
        drop(lease);
        let retry =
            !reply.commit_in_doubt() && reply.failure().is_some_and(|x| x.kind().is_retryable());
        if !retry || runs == 5 {
            return (runs, reply);
        }
    }
}

#[test]
fn the_fake_scripts_what_the_retry_rule_needs() {
    let f = transaction(1);
    let at_commit = |code| {
        FlightReply::failed(
            &f,
            vec![returned(1)],
            Failure::new(2, server(code, Severity::Error)),
            TxStatus::Idle,
        )
        .unwrap()
    };
    let script = |replies: Vec<FlightReply>| {
        let mut script = Recording::new();
        for reply in replies {
            let lease = script.grant_lease(DeadlineRule::Any);
            script.flight(lease, f.clone(), DeadlineRule::Any, reply);
            script.release(lease);
        }
        FakeDatabase::new(script)
    };

    // A deadlock, then success: two runs.
    let ok = FlightReply::completed(&f, vec![returned(1)], TxStatus::Idle).unwrap();
    let db = script(vec![at_commit("40P01"), ok.clone()]);
    assert_eq!(run_turn(&db, &f), (2, ok));
    db.verify();

    // Five serialisation failures: the fifth is the last run.
    let db = script(vec![at_commit("40001"); 5]);
    let (runs, last) = run_turn(&db, &f);
    assert_eq!(runs, 5);
    assert_eq!(
        last.failure().unwrap().kind(),
        ErrorKind::SerializationFailure
    );
    db.verify();

    // A unique violation is not retried.
    let db = script(vec![at_commit("23505")]);
    assert_eq!(run_turn(&db, &f).0, 1);
    db.verify();

    // A connection lost at the commit: in doubt, not retried.
    let db = script(vec![
        lost_connection_reply(&f, vec![returned(1)], 2).unwrap(),
    ]);
    let (runs, last) = run_turn(&db, &f);
    assert_eq!(runs, 1);
    assert!(last.commit_in_doubt());
    db.verify();
}

// ── 6. deadlines ───────────────────────────────────────────────────────────

#[test]
fn deadlines_bound_calls_and_none_means_unbounded() {
    let now = Instant::now();
    let later = now + Duration::from_millis(10);

    assert!(!Deadline::NONE.is_bounded());
    assert!(!Deadline::NONE.has_passed(later + Duration::from_secs(3600)));
    assert_eq!(Deadline::NONE.remaining(now), None);
    assert_eq!(Deadline::default(), Deadline::NONE);

    let d = Deadline::at(later);
    assert!(d.is_bounded());
    assert_eq!(d.instant(), Some(later));
    assert_eq!(Deadline::after(now, Duration::from_millis(10)), d);
    assert!(!d.has_passed(now));
    assert_eq!(d.remaining(now), Some(Duration::from_millis(10)));
    // At and after the instant the time is up, and none remains.
    for t in [later, later + Duration::from_secs(1)] {
        assert!(d.has_passed(t));
        assert_eq!(d.remaining(t), Some(Duration::ZERO));
    }

    // The earlier of two deadlines; none bounds nothing.
    let sooner = Deadline::at(now + Duration::from_millis(5));
    assert_eq!(d.min(sooner), sooner);
    assert_eq!(sooner.min(d), sooner);
    assert_eq!(d.min(Deadline::NONE), d);
    assert_eq!(Deadline::NONE.min(d), d);
    assert_eq!(Deadline::NONE.min(Deadline::NONE), Deadline::NONE);
}

#[test]
fn statements_are_identified_by_their_content() {
    // Plan ch. 4.9: each distinct statement shape is prepared once per
    // connection, so a statement assembled anew must be recognised.
    let a = Statement::new("SELECT * FROM orders WHERE id = $1", [TypeOid::INT8]).unwrap();
    let b = Statement::new(
        String::from("SELECT * FROM orders WHERE id = $1"),
        vec![TypeOid::INT8],
    )
    .unwrap();
    assert_eq!(a, b);
    assert_eq!(a.fingerprint(), b.fingerprint());
    let other_type = Statement::new(a.text(), [TypeOid::INT4]).unwrap();
    assert_ne!(a, other_type);
    let other_text =
        Statement::new("SELECT * FROM orders WHERE id = $1 ", [TypeOid::INT8]).unwrap();
    assert_ne!(a, other_text);
    let set: HashSet<Statement> = [a.clone(), b, other_type, other_text].into_iter().collect();
    assert_eq!(set.len(), 3);

    // The protocol cannot carry a NUL in the text, nor more than 65,535
    // parameters.
    assert_eq!(
        Statement::new("SELECT 1\0", [TypeOid::INT8; 0]).unwrap_err(),
        StatementError::Nul { offset: 8 }
    );
    assert!(Statement::new("SELECT 1", vec![TypeOid::INT8; MAX_PARAMS]).is_ok());
    assert_eq!(
        Statement::new("SELECT 1", vec![TypeOid::INT8; MAX_PARAMS + 1]).unwrap_err(),
        StatementError::TooManyParams {
            count: MAX_PARAMS + 1
        }
    );
}
