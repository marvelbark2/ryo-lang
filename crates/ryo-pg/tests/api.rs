//! Invariants of the contract's types, without a database.

use std::collections::HashSet;
use std::sync::Arc;

use ryo_pg::api::*;

fn stmt(text: &str, types: &[TypeOid]) -> Arc<Statement> {
    Arc::new(Statement::new(text, types).unwrap())
}

fn int8(values: &[i64]) -> Params {
    let mut params = Params::new();
    for v in values {
        params.push(TypeOid::INT8, Some(&v.to_be_bytes()));
    }
    params
}

const SERIALIZABLE: Begin = Begin::new(Isolation::Serializable, Access::ReadWrite);

// ── statements ─────────────────────────────────────────────────────────────

#[test]
fn statements_are_identified_by_text_and_types() {
    let a = Statement::new("SELECT $1", [TypeOid::INT8]).unwrap();
    let b = Statement::new(String::from("SELECT $1"), vec![TypeOid::INT8]).unwrap();
    let c = Statement::new("SELECT $1", [TypeOid::TEXT]).unwrap();
    let d = Statement::new("SELECT $1 ", [TypeOid::INT8]).unwrap();
    assert_eq!(a, b);
    assert_eq!(a.fingerprint(), b.fingerprint());
    assert_ne!(a, c);
    assert_ne!(a, d);
    let set: HashSet<Statement> = [a.clone(), b, c, d].into_iter().collect();
    assert_eq!(set.len(), 3);
    assert_eq!(a.text(), "SELECT $1");
    assert_eq!(a.param_types(), [TypeOid::INT8]);
}

#[test]
fn the_fingerprint_is_stable() {
    // FNV-1a, fixed: the same in every process and on every platform.
    let s = Statement::new("SELECT 1", []).unwrap();
    assert_eq!(
        s.fingerprint(),
        Statement::new("SELECT 1", []).unwrap().fingerprint()
    );
    let empty = Statement::new("", []).unwrap();
    // FNV-1a of the single separator byte 0.
    assert_eq!(empty.fingerprint(), 0xaf63_bd4c_8601_b7df);
}

#[test]
fn a_nul_is_refused_wherever_it_is_in_the_text() {
    // A `Parse` message ends the text at its first NUL: what follows would
    // be read as the next field, so a NUL with text after it must be
    // refused, not only a NUL at the end.
    assert_eq!(
        Statement::new("SELECT 1\0; DROP", []).unwrap_err(),
        StatementError::Nul { offset: 8 }
    );
    assert_eq!(
        Statement::new("\0SELECT 1", []).unwrap_err(),
        StatementError::Nul { offset: 0 }
    );
    // The offset is in bytes, of the first NUL.
    assert_eq!(
        Statement::new("SELECT 'é'\0\0", []).unwrap_err(),
        StatementError::Nul { offset: 11 }
    );
}

// ── parameters and rows ────────────────────────────────────────────────────

#[test]
fn params_keep_null_apart_from_empty() {
    let mut p = Params::new();
    p.push(TypeOid::TEXT, Some(b""))
        .push_null(TypeOid::TEXT)
        .push_with(TypeOid::INT8, |out| {
            out.extend_from_slice(&7i64.to_be_bytes())
        });
    assert_eq!(p.len(), 3);
    assert_eq!(
        p.get(0),
        Some(Param {
            ty: TypeOid::TEXT,
            value: Some(&[][..])
        })
    );
    assert_eq!(
        p.get(1),
        Some(Param {
            ty: TypeOid::TEXT,
            value: None
        })
    );
    assert_eq!(p.get(2).unwrap().value, Some(&7i64.to_be_bytes()[..]));
    assert_eq!(p.get(3), None);
    assert_eq!(p.byte_len(), 8);
    let types: Vec<TypeOid> = p.iter().map(|param| param.ty).collect();
    assert_eq!(types, [TypeOid::TEXT, TypeOid::TEXT, TypeOid::INT8]);
    p.clear();
    assert!(p.is_empty());
    assert_eq!(p.byte_len(), 0);
}

fn columns(n: usize) -> Arc<[Column]> {
    (0..n)
        .map(|i| Column::new(format!("c{i}"), TypeOid::BYTEA))
        .collect()
}

#[test]
fn a_bad_row_leaves_the_rows_unchanged() {
    let mut rows = Rows::new(columns(2));
    rows.push_row([Some(&b"ok"[..]), None]).unwrap();
    let before = rows.clone();
    assert_eq!(
        rows.push_row([Some(&b"one"[..])]),
        Err(RowsError::ColumnCount {
            expected: 2,
            found: 1
        })
    );
    assert_eq!(
        rows.push_row([None, None, Some(&b"three"[..])]),
        Err(RowsError::ColumnCount {
            expected: 2,
            found: 3
        })
    );
    let malformed: [&[u8]; 6] = [
        &[],                                // no count
        &[0, 2, 0, 0, 0, 5, b'a'],          // value runs past the end
        &[0, 2, 0xff, 0xff, 0xff, 0xfe],    // length -2
        &[0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 9], // a byte after the last value
        &[0, 2, 0, 0, 0, 1, b'a', 0, 0],    // second length cut short
        &[0, 2, 0, 0, 0, 1, b'a'],          // second value missing
    ];
    for body in malformed {
        assert_eq!(
            rows.push_data_row(body),
            Err(RowsError::Malformed),
            "{body:?}"
        );
    }
    assert_eq!(
        rows.push_data_row(&[0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        Err(RowsError::ColumnCount {
            expected: 2,
            found: 3
        })
    );
    assert_eq!(rows, before);
}

#[test]
fn rows_without_columns_still_count() {
    let mut rows = Rows::new(columns(0));
    rows.push_row([]).unwrap();
    rows.push_data_row(&[0, 0]).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.row(1).unwrap().is_empty());
    assert!(Rows::empty().is_empty() && Rows::empty().columns().is_empty());
}

#[test]
fn columns_say_where_values_come_from() {
    let computed = Column::new("n", TypeOid::INT8);
    assert_eq!(
        (
            computed.table_oid(),
            computed.column_number(),
            computed.type_modifier()
        ),
        (None, None, -1)
    );
    let stored = Column::new("price", TypeOid::NUMERIC)
        .with_origin(16_384, 3)
        .with_type_modifier(39 << 16 | 18);
    assert_eq!(
        (stored.table_oid(), stored.column_number()),
        (Some(16_384), Some(3))
    );
    assert_eq!(stored.type_modifier(), 39 << 16 | 18);
}

#[test]
fn command_tags_give_counts() {
    let cases = [
        ("INSERT 0 5", Some(5)),
        ("UPDATE 3", Some(3)),
        ("DELETE 0", Some(0)),
        ("MERGE 2", Some(2)),
        ("SELECT 7", Some(7)),
        ("COPY 9", Some(9)),
        ("FETCH 1", Some(1)),
        ("MOVE 4", Some(4)),
        ("BEGIN", None),
        ("COMMIT", None),
        ("CREATE TABLE", None),
        ("INSERT 5", None),
        ("INSERT 0", None),
        ("INSERT 0 5 6", None),
        ("UPDATE x", None),
        ("UPDATE", None),
        ("UPDATE 3 4", None),
        ("", None),
    ];
    for (tag, count) in cases {
        assert_eq!(StatementResult::affected_from_tag(tag), count, "{tag}");
    }
}

// ── flights ────────────────────────────────────────────────────────────────

#[test]
fn a_flight_checks_parameters_against_the_statement() {
    let s = stmt("SELECT $1, $2", &[TypeOid::INT8, TypeOid::TEXT]);
    let mut f = Flight::new();
    assert_eq!(
        f.execute(&s, &int8(&[1])),
        Err(FlightError::ParamCount {
            expected: 2,
            found: 1
        })
    );
    assert_eq!(
        f.execute(&s, &int8(&[1, 2])),
        Err(FlightError::ParamType {
            index: 1,
            expected: TypeOid::TEXT,
            found: TypeOid::INT8
        })
    );
    let unspecified = stmt("SELECT $1", &[TypeOid::UNSPECIFIED]);
    let mut null = Params::new();
    null.push_null(TypeOid::UNSPECIFIED);
    assert_eq!(
        f.execute(&unspecified, &null),
        Err(FlightError::UnspecifiedParamType { index: 0 })
    );
    assert!(f.is_empty(), "a refused step leaves the flight unchanged");

    let mut good = int8(&[1]);
    good.push(TypeOid::TEXT, Some(b"x"));
    assert_eq!(f.execute(&s, &good), Ok(StatementSlot(0)));
    assert_eq!(f.execute(&s, &good), Ok(StatementSlot(1)));
    assert_eq!(f.statement_count(), 2);
}

#[test]
fn notify_limits_are_enforced_when_the_step_is_added() {
    let mut f = Flight::new();
    assert!(
        f.notify(
            &"c".repeat(MAX_IDENTIFIER_LEN),
            &"p".repeat(MAX_NOTIFY_PAYLOAD)
        )
        .is_ok()
    );
    assert_eq!(f.notify("", "p").unwrap_err(), FlightError::NotifyChannel);
    assert_eq!(
        f.notify(&"c".repeat(MAX_IDENTIFIER_LEN + 1), "p")
            .unwrap_err(),
        FlightError::NotifyChannel
    );
    assert_eq!(
        f.notify("c\0d", "p").unwrap_err(),
        FlightError::NotifyChannel
    );
    assert_eq!(
        f.notify("c", &"p".repeat(MAX_NOTIFY_PAYLOAD + 1))
            .unwrap_err(),
        FlightError::NotifyPayload {
            len: MAX_NOTIFY_PAYLOAD + 1
        }
    );
    assert_eq!(
        f.notify("c", "a\0b").unwrap_err(),
        FlightError::NotifyPayload { len: 3 }
    );
    assert_eq!(f.len(), 1);
    assert_eq!(MAX_NOTIFY_PAYLOAD, 7999);
}

#[test]
fn steps_read_back_in_order_with_their_sql() {
    let insert = stmt("INSERT INTO t (v) VALUES ($1)", &[TypeOid::INT8]);
    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    let first = f.execute(&insert, &int8(&[1])).unwrap();
    f.savepoint(SavepointId(4)).unwrap();
    let second = f.execute(&insert, &int8(&[2])).unwrap();
    f.release(SavepointId(4)).unwrap();
    f.rollback_to(SavepointId(4)).unwrap();
    f.notify("jobs", "42").unwrap();
    f.commit().unwrap();
    assert_eq!((first, second), (StatementSlot(0), StatementSlot(1)));
    let sql: Vec<String> = f.steps().map(|step| step.sql().into_owned()).collect();
    assert_eq!(
        sql,
        [
            "BEGIN ISOLATION LEVEL SERIALIZABLE READ WRITE",
            "INSERT INTO t (v) VALUES ($1)",
            "SAVEPOINT ryo_sp_4",
            "INSERT INTO t (v) VALUES ($1)",
            "RELEASE SAVEPOINT ryo_sp_4",
            "ROLLBACK TO SAVEPOINT ryo_sp_4",
            NOTIFY_SQL,
            "COMMIT",
        ]
    );
    match f.step(3) {
        Some(StepView::Execute {
            statement,
            slot,
            params,
        }) => {
            assert_eq!(statement, &insert);
            assert_eq!(slot, StatementSlot(1));
            assert_eq!(params.len(), 1);
            assert_eq!(params.get(0).unwrap().value, Some(&2i64.to_be_bytes()[..]));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        f.step(6),
        Some(StepView::Notify {
            channel: "jobs",
            payload: "42"
        })
    ));
    assert!(f.step(8).is_none());
    assert_eq!(f.commit_step(), Some(7));
    f.clear();
    assert!(f.is_empty() && f.statement_count() == 0 && f.commit_step().is_none());
}

#[test]
fn every_begin_mode_has_its_own_statement() {
    let mut seen = HashSet::new();
    for isolation in [
        Isolation::Serializable,
        Isolation::RepeatableRead,
        Isolation::ReadCommitted,
    ] {
        for access in [Access::ReadWrite, Access::ReadOnly] {
            for begin in [
                Begin::new(isolation, access),
                Begin::new(isolation, access).deferrable(),
            ] {
                let sql = begin.sql();
                assert!(sql.starts_with("BEGIN ISOLATION LEVEL "), "{sql}");
                assert_eq!(sql.ends_with(" DEFERRABLE"), begin.deferrable, "{sql}");
                assert!(seen.insert(sql));
            }
        }
    }
    assert_eq!(seen.len(), 12);
    assert_eq!(
        Begin::new(Isolation::RepeatableRead, Access::ReadOnly).sql(),
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
    );
}

#[test]
fn equal_flights_compare_equal() {
    let s = stmt("SELECT $1", &[TypeOid::INT8]);
    let build = |v: i64| {
        let mut f = Flight::new();
        f.begin(SERIALIZABLE).unwrap();
        f.execute(&s, &int8(&[v])).unwrap();
        f
    };
    assert_eq!(build(1), build(1));
    assert_ne!(build(1), build(2));
    // A cleared and rebuilt flight equals a fresh one.
    let mut reused = build(9);
    reused.clear();
    reused.begin(SERIALIZABLE).unwrap();
    reused.execute(&s, &int8(&[1])).unwrap();
    assert_eq!(reused, build(1));
}

// ── replies ────────────────────────────────────────────────────────────────

fn three_step_commit() -> Flight {
    let s = stmt("INSERT INTO t VALUES ($1)", &[TypeOid::INT8]);
    let mut f = Flight::new();
    f.execute(&s, &int8(&[1])).unwrap();
    f.execute(&s, &int8(&[2])).unwrap();
    f.commit().unwrap();
    f
}

fn done() -> StatementResult {
    StatementResult::new(Rows::empty(), Some(1))
}

fn unique() -> DbError {
    DbError::server(SqlState::UNIQUE_VIOLATION, Severity::Error, "duplicate")
        .with_constraint("t_v_key")
}

#[test]
fn a_completed_reply_has_a_result_for_each_statement() {
    let f = three_step_commit();
    let reply = FlightReply::completed(&f, vec![done(), done()], TxStatus::Idle).unwrap();
    assert!(reply.is_ok());
    assert_eq!(reply.result(StatementSlot(1)), Some(&done()));
    assert!((0..3).all(|i| reply.outcome(i) == StepOutcome::Done));
    assert_eq!(
        FlightReply::completed(&f, vec![done()], TxStatus::Idle).unwrap_err(),
        ReplyError::ResultCount {
            expected: 2,
            found: 1
        }
    );
    assert_eq!(
        FlightReply::completed(&f, vec![done(), done()], TxStatus::Broken).unwrap_err(),
        ReplyError::BrokenMismatch
    );
    assert_eq!(reply.into_result().unwrap().len(), 2);
}

#[test]
fn a_failed_reply_has_the_results_before_the_failure() {
    let f = three_step_commit();
    let reply =
        FlightReply::failed(&f, vec![done()], Failure::new(1, unique()), TxStatus::Idle).unwrap();
    use StepOutcome::*;
    assert_eq!(
        [reply.outcome(0), reply.outcome(1), reply.outcome(2)],
        [Done, Failed, Skipped]
    );
    assert!(!reply.commit_in_doubt());
    assert_eq!(
        reply.failure().unwrap().error().constraint(),
        Some("t_v_key")
    );
    assert_eq!(
        FlightReply::failed(&f, vec![], Failure::new(1, unique()), TxStatus::Idle).unwrap_err(),
        ReplyError::ResultCount {
            expected: 1,
            found: 0
        }
    );
    assert_eq!(
        FlightReply::failed(&f, vec![], Failure::new(3, unique()), TxStatus::Idle).unwrap_err(),
        ReplyError::StepOutOfRange
    );
    // The server's error, then the connection lost before the
    // ReadyForQuery: the error is kept, not in doubt, and the status is
    // Broken.
    let then_lost = FlightReply::failed(
        &f,
        vec![done()],
        Failure::new(1, unique()),
        TxStatus::Broken,
    )
    .unwrap();
    assert_eq!(
        [
            then_lost.outcome(0),
            then_lost.outcome(1),
            then_lost.outcome(2)
        ],
        [Done, Failed, Skipped]
    );
    assert_eq!(
        then_lost.failure().unwrap().kind(),
        ErrorKind::UniqueViolation
    );
    assert!(!then_lost.commit_in_doubt() && !then_lost.committed());
    assert_eq!(
        FlightReply::failed(
            &f,
            vec![done()],
            Failure::in_doubt(1, unique()),
            TxStatus::Idle
        )
        .unwrap_err(),
        ReplyError::DoubtfulKind
    );
    // A cancellation on a lease is the server's answer, never a doubt.
    let cancelled = DbError::server(
        SqlState::QUERY_CANCELED,
        Severity::Error,
        "canceling statement",
    );
    for status in [TxStatus::Idle, TxStatus::InTransaction, TxStatus::Failed] {
        assert_eq!(
            FlightReply::failed(
                &f,
                vec![done()],
                Failure::in_doubt(1, cancelled.clone()),
                status
            )
            .unwrap_err(),
            ReplyError::DoubtfulKind
        );
    }
    let cancel = FlightReply::failed(
        &f,
        vec![done()],
        Failure::new(1, cancelled),
        TxStatus::Failed,
    )
    .unwrap();
    assert_eq!(cancel.outcome(1), StepOutcome::Failed);
    assert!(!cancel.commit_in_doubt());
    assert_eq!(
        reply.into_result().unwrap_err().kind(),
        ErrorKind::UniqueViolation
    );
}

#[test]
fn a_lost_connection_puts_the_commit_in_doubt() {
    let f = three_step_commit();
    let lost = DbError::connection_lost("reset by peer");
    let reply = FlightReply::failed(
        &f,
        vec![done()],
        Failure::in_doubt(1, lost.clone()),
        TxStatus::Broken,
    )
    .unwrap();
    use StepOutcome::*;
    assert_eq!(
        [reply.outcome(0), reply.outcome(1), reply.outcome(2)],
        [Done, InDoubt, InDoubt]
    );
    assert!(reply.commit_in_doubt());
    // A lost connection needs Broken.
    assert_eq!(
        FlightReply::failed(
            &f,
            vec![done()],
            Failure::in_doubt(1, lost.clone()),
            TxStatus::Failed
        )
        .unwrap_err(),
        ReplyError::BrokenMismatch
    );
    // Lost before anything was sent: nothing in doubt, and only `not_sent`
    // says so.
    let reply = FlightReply::not_sent(&f, lost.clone(), TxStatus::Broken).unwrap();
    assert_eq!(reply.outcome(2), Skipped);
    assert!(!reply.commit_in_doubt());
    assert_eq!(
        FlightReply::failed(&f, vec![], Failure::new(0, lost), TxStatus::Broken).unwrap_err(),
        ReplyError::LostWithoutDoubt
    );
}

fn lost() -> DbError {
    DbError::connection_lost("end of stream")
}

#[test]
fn a_flight_with_no_steps_can_fail_before_it_is_sent() {
    let empty = Flight::new();
    assert!(!empty.may_commit_at_sync());
    // Sent: a Sync alone, which reports the status.
    let reply = FlightReply::completed(&empty, vec![], TxStatus::InTransaction).unwrap();
    assert!(reply.is_ok() && !reply.committed() && !reply.commit_in_doubt());
    // Not sent: the deadline had passed, or the lease was broken.
    let cancelled = DbError::cancelled("deadline passed before sending");
    let reply = FlightReply::not_sent(&empty, cancelled, TxStatus::Idle).unwrap();
    assert_eq!(reply.failure().unwrap().step(), 0);
    let reply = FlightReply::not_sent(&empty, lost(), TxStatus::Broken).unwrap();
    assert!(!reply.failure().unwrap().is_in_doubt());
    assert_eq!(
        FlightReply::failed(
            &empty,
            vec![],
            Failure::in_doubt(1, lost()),
            TxStatus::Broken
        )
        .unwrap_err(),
        ReplyError::StepOutOfRange
    );
    // Sent, then lost before the ReadyForQuery: nothing could commit.
    let reply =
        FlightReply::failed_at_sync(&empty, vec![], lost(), false, TxStatus::Broken).unwrap();
    assert_eq!(reply.failure().unwrap().step(), 0);
    assert_eq!(
        FlightReply::failed_at_sync(&empty, vec![], lost(), true, TxStatus::Broken).unwrap_err(),
        ReplyError::NoImplicitCommit
    );
}

#[test]
fn a_flight_never_sent_is_answered_by_not_sent() {
    use StepOutcome::*;
    let f = three_step_commit();
    // The deadline had passed: Cancelled, the status unchanged.
    let cancelled = DbError::cancelled("deadline passed before sending");
    let reply = FlightReply::not_sent(&f, cancelled.clone(), TxStatus::InTransaction).unwrap();
    let failure = reply.failure().unwrap();
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (0, ErrorKind::Cancelled, false)
    );
    assert!(reply.results().is_empty());
    assert_eq!(
        [reply.outcome(0), reply.outcome(1), reply.outcome(2)],
        [Failed, Skipped, Skipped]
    );
    assert!(!reply.committed() && !reply.commit_in_doubt() && !reply.is_ok());
    assert_eq!(reply.status(), TxStatus::InTransaction);
    // A broken lease, no connection, a FATAL read before writing: lost,
    // Broken, never in doubt.
    let fatal = DbError::server(SqlState::ADMIN_SHUTDOWN, Severity::Fatal, "terminating");
    for error in [lost(), fatal] {
        let reply = FlightReply::not_sent(&f, error, TxStatus::Broken).unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.step(), failure.kind(), failure.is_in_doubt()),
            (0, ErrorKind::ConnectionLost, false)
        );
        assert!(!reply.commit_in_doubt());
    }
    // Refused: a lost connection without Broken.
    for status in [TxStatus::Idle, TxStatus::InTransaction, TxStatus::Failed] {
        assert_eq!(
            FlightReply::not_sent(&f, lost(), status).unwrap_err(),
            ReplyError::BrokenMismatch
        );
    }
    // Refused: any error but a lost connection or a cancellation is the
    // server answering a step, so the flight was sent.
    let other = DbError::server(SqlState::parse("42601").unwrap(), Severity::Error, "syntax");
    for error in [unique(), other] {
        for status in [TxStatus::Idle, TxStatus::Broken] {
            assert_eq!(
                FlightReply::not_sent(&f, error.clone(), status).unwrap_err(),
                ReplyError::NotSentKind
            );
        }
    }
    // So is the server's own 57014: a cancellation, but an answer to a step.
    let canceled = DbError::server(SqlState::QUERY_CANCELED, Severity::Error, "canceling");
    assert_eq!(
        FlightReply::not_sent(&f, canceled, TxStatus::Idle).unwrap_err(),
        ReplyError::NotSentKind
    );
}

#[test]
fn which_flights_can_commit_at_their_sync() {
    let s = stmt("SELECT 1", &[]);
    let none = Params::new();
    let build = |steps: &dyn Fn(&mut Flight)| {
        let mut f = Flight::new();
        steps(&mut f);
        f.may_commit_at_sync()
    };
    assert!(build(&|f| {
        f.execute(&s, &none).unwrap();
    }));
    assert!(build(&|f| {
        f.savepoint(SavepointId(1)).unwrap();
        f.notify("ch", "x").unwrap();
    }));
    assert!(!build(&|f| {
        f.begin(SERIALIZABLE).unwrap();
        f.execute(&s, &none).unwrap();
    }));
    assert!(!build(&|f| {
        f.execute(&s, &none).unwrap();
        f.commit().unwrap();
    }));
    assert!(!build(&|f| {
        f.execute(&s, &none).unwrap();
        f.rollback().unwrap();
    }));
}

#[test]
fn a_failure_after_every_step_is_at_the_sync() {
    use StepOutcome::*;
    // COMMIT answered COMMIT, then the connection lost before the
    // ReadyForQuery: committed, nothing in doubt, the lease broken.
    let f = three_step_commit();
    let reply =
        FlightReply::failed_at_sync(&f, vec![done(), done()], lost(), false, TxStatus::Broken)
            .unwrap();
    assert_eq!(
        [reply.outcome(0), reply.outcome(1), reply.outcome(2)],
        [Done, Done, Done]
    );
    assert!(reply.committed() && !reply.commit_in_doubt());
    assert!(!reply.is_ok());
    assert_eq!(reply.failure().unwrap().step(), f.len());
    assert_eq!(reply.results().len(), 2);
    assert_eq!(reply.status(), TxStatus::Broken);
    assert_eq!(
        reply.clone().into_result().unwrap_err().kind(),
        ErrorKind::ConnectionLost
    );
    // A flight with a COMMIT commits nothing at its Sync.
    assert_eq!(
        FlightReply::failed_at_sync(&f, vec![done(), done()], lost(), true, TxStatus::Broken)
            .unwrap_err(),
        ReplyError::NoImplicitCommit
    );
    assert_eq!(
        FlightReply::failed_at_sync(&f, vec![done(), done()], unique(), false, TxStatus::Idle)
            .unwrap_err(),
        ReplyError::NoImplicitCommit
    );
    assert_eq!(
        FlightReply::failed_at_sync(&f, vec![done()], lost(), false, TxStatus::Broken).unwrap_err(),
        ReplyError::ResultCount {
            expected: 2,
            found: 1
        }
    );
    assert_eq!(
        FlightReply::failed_at_sync(&f, vec![done(), done()], lost(), false, TxStatus::Idle)
            .unwrap_err(),
        ReplyError::BrokenMismatch
    );

    // An implicit transaction commits at its Sync: lost there, in doubt.
    let s = stmt("INSERT INTO t VALUES ($1)", &[TypeOid::INT8]);
    let mut implicit = Flight::new();
    implicit.execute(&s, &int8(&[1])).unwrap();
    implicit.execute(&s, &int8(&[2])).unwrap();
    assert!(implicit.may_commit_at_sync());
    let reply = FlightReply::failed_at_sync(
        &implicit,
        vec![done(), done()],
        lost(),
        true,
        TxStatus::Broken,
    )
    .unwrap();
    assert!(reply.failure().unwrap().is_in_doubt());
    assert_eq!((reply.outcome(0), reply.outcome(1)), (Done, Done));
    assert!(
        !reply.committed() && !reply.commit_in_doubt(),
        "no Commit step"
    );
    // Or the server refuses the commit there (a deferred constraint).
    let reply = FlightReply::failed_at_sync(
        &implicit,
        vec![done(), done()],
        unique(),
        false,
        TxStatus::Idle,
    )
    .unwrap();
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::UniqueViolation);
    assert_eq!(reply.failure().unwrap().step(), 2);
    assert_eq!(
        FlightReply::failed_at_sync(
            &implicit,
            vec![done(), done()],
            unique(),
            true,
            TxStatus::Idle
        )
        .unwrap_err(),
        ReplyError::DoubtfulKind
    );

    // Inside an explicit transaction nothing happens at the Sync.
    let mut open = Flight::new();
    open.begin(SERIALIZABLE).unwrap();
    open.execute(&s, &int8(&[1])).unwrap();
    let reply =
        FlightReply::failed_at_sync(&open, vec![done()], lost(), false, TxStatus::Broken).unwrap();
    assert!(!reply.failure().unwrap().is_in_doubt());
}

#[test]
fn a_lost_connection_in_a_flight_that_was_sent_is_in_doubt() {
    let f = three_step_commit();
    // At any step, the first included: what was written may have run.
    for (step, results) in [(0, vec![]), (1, vec![done()]), (2, vec![done(), done()])] {
        assert_eq!(
            FlightReply::failed(&f, results, Failure::new(step, lost()), TxStatus::Broken)
                .unwrap_err(),
            ReplyError::LostWithoutDoubt,
            "step {step}"
        );
    }
    let fatal = DbError::server(SqlState::ADMIN_SHUTDOWN, Severity::Fatal, "terminating");
    assert_eq!(fatal.kind(), ErrorKind::ConnectionLost);
    for (step, results) in [(0, vec![]), (1, vec![done()])] {
        assert_eq!(
            FlightReply::failed(
                &f,
                results,
                Failure::new(step, fatal.clone()),
                TxStatus::Broken
            )
            .unwrap_err(),
            ReplyError::LostWithoutDoubt,
            "step {step}"
        );
    }
    // A write that failed is lost at step 0, in doubt.
    let reply =
        FlightReply::failed(&f, vec![], Failure::in_doubt(0, lost()), TxStatus::Broken).unwrap();
    assert!(reply.commit_in_doubt() && reply.outcome(0) == StepOutcome::InDoubt);
    let reply = FlightReply::failed(
        &f,
        vec![done()],
        Failure::in_doubt(1, fatal),
        TxStatus::Broken,
    )
    .unwrap();
    assert!(reply.commit_in_doubt() && !reply.committed());
}

#[test]
fn committed_means_the_commit_step_was_answered() {
    let f = three_step_commit();
    let ok = FlightReply::completed(&f, vec![done(), done()], TxStatus::Idle).unwrap();
    assert!(ok.committed() && !ok.commit_in_doubt());
    let rolled_back = FlightReply::failed(
        &f,
        vec![done(), done()],
        Failure::new(2, FlightReply::commit_rolled_back()),
        TxStatus::Idle,
    )
    .unwrap();
    assert!(!rolled_back.committed() && !rolled_back.commit_in_doubt());
    let s = stmt("SELECT 1", &[]);
    let mut no_commit = Flight::new();
    no_commit.execute(&s, &Params::new()).unwrap();
    let reply = FlightReply::completed(&no_commit, vec![done()], TxStatus::Idle).unwrap();
    assert!(!reply.committed());
}

#[test]
fn an_empty_result_shares_its_column_list_within_a_thread_only() {
    let here = (Rows::empty(), Rows::empty());
    assert!(Arc::ptr_eq(here.0.columns_arc(), here.1.columns_arc()));
    let there = std::thread::spawn(Rows::empty).join().unwrap();
    assert_eq!(there, here.0, "equal by content");
    assert!(!Arc::ptr_eq(there.columns_arc(), here.0.columns_arc()));
}

#[test]
fn transaction_status_from_ready_for_query() {
    assert_eq!(TxStatus::from_ready_for_query(b'I'), Some(TxStatus::Idle));
    assert_eq!(
        TxStatus::from_ready_for_query(b'T'),
        Some(TxStatus::InTransaction)
    );
    assert_eq!(TxStatus::from_ready_for_query(b'E'), Some(TxStatus::Failed));
    assert_eq!(TxStatus::from_ready_for_query(b'X'), None);
}

// ── errors ─────────────────────────────────────────────────────────────────

#[test]
fn sqlstates_parse_strictly() {
    assert_eq!(SqlState::parse("40P01"), Some(SqlState::DEADLOCK_DETECTED));
    assert_eq!(SqlState::parse("23505").unwrap().class(), "23");
    assert_eq!(SqlState::parse("23505").unwrap().to_string(), "23505");
    for bad in ["", "4000", "400011", "40p01", "40 01", "4000é"] {
        assert_eq!(SqlState::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn errors_are_classified_by_code_and_severity() {
    use ErrorKind::*;
    let cases = [
        ("40001", SerializationFailure),
        ("40P01", Deadlock),
        ("23505", UniqueViolation),
        ("23503", ForeignKeyViolation),
        ("23514", CheckViolation),
        ("23502", NotNullViolation),
        ("57014", Cancelled),
        // Class 08 at ERROR: the session goes on (the server's own 08P01
        // for a Bind with too few values; a function raising 08006), so not lost.
        ("08006", Other),
        ("08P01", Other),
        ("23P01", Other), // exclusion violation
        ("23001", Other), // restrict violation
        ("40002", Other),
        ("25P02", Other),
        ("42601", Other),
        ("22023", Other),
    ];
    for (code, kind) in cases {
        let code = SqlState::parse(code).unwrap();
        assert_eq!(ErrorKind::classify(code, Severity::Error), kind, "{code}");
        let error = DbError::server(code, Severity::Error, "m");
        assert_eq!(
            (error.kind(), error.code()),
            (kind, Some(code)),
            "the SQLSTATE is kept"
        );
    }
    // A FATAL or PANIC ends the session, whatever the code.
    for code in ["57P01", "40001", "23505", "XX000"] {
        let code = SqlState::parse(code).unwrap();
        assert_eq!(ErrorKind::classify(code, Severity::Fatal), ConnectionLost);
        assert_eq!(ErrorKind::classify(code, Severity::Panic), ConnectionLost);
    }
}

#[test]
fn errors_keep_the_fields_that_name_a_field() {
    let e = DbError::server(SqlState::NOT_NULL_VIOLATION, Severity::Error, "null value")
        .with_detail("d")
        .with_hint("h")
        .with_schema("public")
        .with_table("post")
        .with_column("title")
        .with_constraint("post_title_check");
    assert_eq!(
        (
            e.detail(),
            e.hint(),
            e.schema(),
            e.table(),
            e.column(),
            e.constraint()
        ),
        (
            Some("d"),
            Some("h"),
            Some("public"),
            Some("post"),
            Some("title"),
            Some("post_title_check")
        )
    );
    assert_eq!(e.severity(), Some(Severity::Error));
    assert_eq!(
        e.to_string(),
        "not null violation: null value (SQLSTATE 23502)"
    );
    let lost = DbError::connection_lost("eof");
    assert_eq!(
        (lost.kind(), lost.code(), lost.severity()),
        (ErrorKind::ConnectionLost, None, None)
    );
    assert_eq!(lost.to_string(), "connection lost: eof");
    assert_eq!(DbError::cancelled("late").kind(), ErrorKind::Cancelled);
    assert_eq!(Severity::parse("FATAL"), Some(Severity::Fatal));
    assert_eq!(Severity::parse("NOTICE"), None);
}
