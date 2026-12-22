//! Flights over a connection: how they are written, how several share it,
//! and what happens when nobody waits any more.

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ryo_pg::api::{
    Access, Begin, Column, Deadline, ErrorKind, Flight, FlightReply, Isolation, Params, Statement,
    StatementSlot, StepOutcome, TxStatus, TypeOid,
};
use ryo_pg::conn::{Connector, Message, Pending, Plan, Plans, Settings, StatementName, Unprepared};

use super::server::{
    Peer, bound, command, complete, control, described, error, message, no_data, parameter, parsed,
    ready, row, select, serve, serve_all,
};
use super::{one, open, soon, statement};

const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

fn int8(bytes: Option<&[u8]>) -> i64 {
    i64::from_be_bytes(bytes.unwrap().try_into().unwrap())
}

#[tokio::test]
async fn a_flight_is_one_write_with_everything_in_binary() {
    let server = serve(|mut peer| {
        peer.log_in();
        // BEGIN.
        assert_eq!(
            peer.expect(b'P'),
            b"\0BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE\0\0\0"
        );
        assert_eq!(peer.expect(b'B'), b"\0\0\0\x01\0\x01\0\0\0\x01\0\x01");
        assert_eq!(peer.expect(b'E'), b"\0\0\0\0\0");
        // The statement: its types, its two values, its description.
        assert_eq!(
            peer.expect(b'P'),
            b"\0SELECT $1, $2\0\0\x02\0\0\0\x14\0\0\0\x14"
        );
        let values =
            b"\0\0\0\x01\0\x01\0\x02\0\0\0\x08\0\0\0\0\0\0\0\x05\xff\xff\xff\xff\0\x01\0\x01";
        assert_eq!(peer.expect(b'B'), values);
        assert_eq!(peer.expect(b'D'), b"P\0");
        assert_eq!(peer.expect(b'E'), b"\0\0\0\0\0");
        // The notification: its channel and payload are parameters.
        assert_eq!(
            peer.expect(b'P'),
            b"\0SELECT pg_notify($1, $2)\0\0\x02\0\0\0\x19\0\0\0\x19"
        );
        let values = b"\0\0\0\x01\0\x01\0\x02\0\0\0\x06orders\0\0\0\x0217\0\x01\0\x01";
        assert_eq!(peer.expect(b'B'), values);
        assert_eq!(peer.expect(b'E'), b"\0\0\0\0\0");
        // COMMIT.
        assert_eq!(peer.expect(b'P'), b"\0COMMIT\0\0\0");
        peer.expect(b'B');
        peer.expect(b'E');
        assert_eq!(peer.expect(b'S'), b"");
        let notified = [parsed(), bound(), row(&[Some(b"")]), complete("SELECT 1")];
        peer.send(
            &[
                control("BEGIN"),
                select(&[5]),
                notified.concat(),
                control("COMMIT"),
                ready(b'I'),
            ]
            .concat(),
        );
    });
    let mut params = Params::new();
    params.push(TypeOid::INT8, Some(&5_i64.to_be_bytes()));
    params.push_null(TypeOid::INT8);
    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    flight
        .execute(&statement("SELECT $1, $2", 2), &params)
        .unwrap();
    flight.notify("orders", "17").unwrap();
    flight.commit().unwrap();

    let mut conn = open(&server).await;
    let before = conn.traffic().writes;
    let reply = conn.run(&flight).await;
    assert!(reply.is_ok() && reply.committed(), "{reply:?}");
    assert_eq!(conn.traffic().writes - before, 1);
    // One statement, one result: the row of `pg_notify` is nobody's.
    assert_eq!(reply.results().len(), 1);
    let result = reply.result(StatementSlot(0)).unwrap();
    assert_eq!((result.rows().len(), result.affected()), (1, Some(1)));
    assert_eq!(int8(result.rows().row(0).unwrap().get(0)), 5);
    server.finish();
}

#[tokio::test]
async fn the_status_is_what_the_server_says() {
    let steps = [
        (b'T', TxStatus::InTransaction),
        (b'E', TxStatus::Failed),
        (b'I', TxStatus::Idle),
    ];
    let server = serve(move |mut peer| {
        peer.log_in();
        for (byte, _) in steps {
            peer.until_sync();
            peer.send(&[command("SET"), ready(byte)].concat());
        }
    });
    let mut conn = open(&server).await;
    for (_, status) in steps {
        let reply = conn.run(&one("SET")).await;
        assert_eq!((reply.status(), conn.status()), (status, status));
        assert_eq!(reply.results()[0].rows().columns(), []);
    }
    server.finish();
}

#[tokio::test]
async fn an_error_ends_its_flight_and_not_the_connection() {
    let fields = "SFEHLER\0VERROR\0C23505\0Mduplicate key\0DKey (email)=(a@b) already exists.\0\
         Hchoose another\0suser_data\0taccounts\0cemail\0naccounts_email_key\0Fnbtinsert.c\0L666\0\0";
    let refused = message(b'E', fields.as_bytes());
    let server = serve(move |mut peer| {
        peer.log_in();
        peer.until_sync();
        let answer = [
            select(&[1]),
            parsed(),
            bound(),
            no_data(),
            refused,
            ready(b'I'),
        ];
        peer.send(&answer.concat());
        peer.until_sync();
        peer.send(&[select(&[2]), ready(b'I')].concat());
    });
    let mut flight = Flight::new();
    for sql in ["SELECT 1", "INSERT", "DELETE"] {
        flight.execute(&statement(sql, 0), &Params::new()).unwrap();
    }
    let mut conn = open(&server).await;
    let reply = conn.run(&flight).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
    assert_eq!(reply.outcome(2), StepOutcome::Skipped);
    assert_eq!((reply.results().len(), reply.status()), (1, TxStatus::Idle));
    let error = failure.error();
    assert_eq!(error.code().unwrap().as_str(), "23505");
    assert!(error.kind().is_constraint_violation(), "{:?}", error.kind());
    assert_eq!(error.message(), "duplicate key");
    assert_eq!(error.detail(), Some("Key (email)=(a@b) already exists."));
    assert_eq!(error.hint(), Some("choose another"));
    assert_eq!(error.schema(), Some("user_data"));
    assert_eq!(error.table(), Some("accounts"));
    assert_eq!(error.column(), Some("email"));
    assert_eq!(error.constraint(), Some("accounts_email_key"));
    assert!(conn.run(&one("SELECT 2")).await.is_ok());
    server.finish();
}

/// An implicit transaction can fail where it commits: at its `Sync`.
#[tokio::test]
async fn an_error_at_the_sync_is_after_every_step() {
    let deferred = error(b'E', "ERROR", "23503", "a deferred constraint");
    let server = serve(move |mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.send(&[command("INSERT 0 1"), deferred, ready(b'I')].concat());
    });
    let mut conn = open(&server).await;
    let reply = conn.run(&one("INSERT")).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
    assert_eq!(
        (reply.outcome(0), reply.results().len()),
        (StepOutcome::Done, 1)
    );
    assert_eq!(conn.status(), TxStatus::Idle);
    server.finish();
}

#[tokio::test]
async fn a_commit_answered_with_rollback_did_not_commit() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.send(&[control("ROLLBACK"), ready(b'I')].concat());
    });
    let mut flight = Flight::new();
    flight.commit().unwrap();
    let mut conn = open(&server).await;
    let reply = conn.run(&flight).await;
    assert!(!reply.committed() && !reply.commit_in_doubt());
    assert_eq!(
        *reply.failure().unwrap().error(),
        FlightReply::commit_rolled_back()
    );
    assert_eq!(conn.status(), TxStatus::Idle);
    server.finish();
}

#[tokio::test]
async fn an_empty_statement_and_an_empty_flight_are_answered() {
    let server = serve(|mut peer| {
        peer.log_in();
        assert_eq!(peer.until_sync(), "PBDES");
        peer.send(
            &[
                parsed(),
                bound(),
                no_data(),
                message(b'I', &[]),
                ready(b'I'),
            ]
            .concat(),
        );
        assert_eq!(peer.until_sync(), "S");
        peer.send(&ready(b'I'));
    });
    let mut conn = open(&server).await;
    let reply = conn.run(&one("")).await;
    assert!(reply.is_ok());
    assert_eq!(reply.results()[0].affected(), None);
    assert!(conn.run(&Flight::new()).await.is_ok());
    server.finish();
}

/// Answers that are well formed and do not belong to the flight.
#[tokio::test]
async fn an_answer_that_does_not_fit_the_flight_ends_the_connection() {
    let columns = || described(&[("n", 20)]);
    let bind = || [parsed(), bound()].concat();
    let copy = |tag| message(tag, &[0, 0, 0]);
    let scripts: Vec<(&str, Vec<u8>)> = vec![
        ("no answer", ready(b'I')),
        ("half an answer", [parsed(), ready(b'I')].concat()),
        ("a bind before its parse", bound()),
        ("a parse twice", [parsed(), parsed()].concat()),
        (
            "rows without a description",
            [bind(), row(&[None])].concat(),
        ),
        (
            "a row after NoData",
            [bind(), no_data(), row(&[None])].concat(),
        ),
        ("two descriptions", [bind(), columns(), columns()].concat()),
        (
            "the end without a description",
            [bind(), complete("SELECT 0")].concat(),
        ),
        ("an answer too many", [select(&[1]), parsed()].concat()),
        (
            "an answer after an error",
            [error(b'E', "ERROR", "42601", "no"), parsed()].concat(),
        ),
        (
            "a suspended portal",
            [bind(), columns(), message(b's', &[])].concat(),
        ),
        ("a closed statement", message(b'3', &[])),
        ("parameter types", message(b't', &[0, 0])),
        (
            "COPY to the client",
            [bind(), no_data(), copy(b'H')].concat(),
        ),
        (
            "COPY from the client",
            [bind(), no_data(), copy(b'G')].concat(),
        ),
        ("COPY both ways", [bind(), no_data(), copy(b'W')].concat()),
        ("a second login", super::server::authentication_ok()),
        ("a second key", message(b'K', &[0; 8])),
    ];
    for (what, script) in scripts {
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&script);
            peer.expect_end();
        });
        let mut conn = open(&server).await;
        let reply = conn.run(&one("SELECT")).await;
        let failure = reply
            .failure()
            .unwrap_or_else(|| panic!("{what}: {reply:?}"));
        assert_eq!(reply.status(), TxStatus::Broken, "{what}");
        assert!(conn.is_broken(), "{what}");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
        assert!(failure.is_in_doubt(), "{what}");
        assert_eq!(
            failure.error().message().contains("COPY"),
            what.contains("COPY")
        );
        server.finish();
    }
}

/// A server that answers more steps after a failure has run them, against the
/// protocol. The failure then says nothing of the steps from there on: a turn
/// that ran again on the strength of a 40001 could do its work twice.
#[tokio::test]
async fn an_answer_after_a_failure_takes_the_failure_back() {
    use StepOutcome::{Done, InDoubt};
    let refused = |code| error(b'E', "ERROR", code, "refused");
    let mut turn = Flight::new();
    turn.begin(READ_COMMITTED).unwrap();
    turn.execute(&statement("UPDATE", 0), &Params::new())
        .unwrap();
    turn.commit().unwrap();
    let mut commit = Flight::new();
    commit.commit().unwrap();
    let turned = [
        control("BEGIN"),
        refused("40001"),
        command("UPDATE 1"),
        control("COMMIT"),
    ];
    // One in the middle of a transaction, one at a `COMMIT` answered with
    // `ROLLBACK`, one at the `Sync` that commits.
    for (flight, answers, outcomes) in [
        (turn, turned.concat(), vec![Done, InDoubt, InDoubt]),
        (
            commit,
            [control("ROLLBACK"), complete("COMMIT")].concat(),
            vec![InDoubt],
        ),
        (
            one("INSERT"),
            [command("INSERT 0 1"), refused("23503"), parsed()].concat(),
            vec![Done],
        ),
    ] {
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&[answers, ready(b'I')].concat());
            peer.expect_end();
        });
        let mut conn = open(&server).await;
        let reply = conn.run(&flight).await;
        let found: Vec<_> = (0..flight.len()).map(|step| reply.outcome(step)).collect();
        assert_eq!(found, outcomes, "{reply:?}");
        let failure = reply.failure().unwrap();
        assert!(failure.is_in_doubt(), "{reply:?}");
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        // Nothing that a caller could take for the server's verdict.
        assert_eq!(failure.error().code(), None);
        let commits = flight.commit_step().is_some();
        assert_eq!(
            (reply.committed(), reply.commit_in_doubt()),
            (false, commits)
        );
        assert!(conn.is_broken());
        server.finish();
    }
}

/// A server that says it is done before it has answered the `COMMIT`: the
/// session is idle and every statement has its result, and yet nothing says
/// that the transaction was committed.
#[tokio::test]
async fn a_commit_that_was_not_answered_is_in_doubt() {
    let commit_alone = || {
        let mut flight = Flight::new();
        flight.commit().unwrap();
        flight
    };
    let whole = || {
        let mut flight = Flight::new();
        flight.begin(READ_COMMITTED).unwrap();
        flight
            .execute(&statement("UPDATE", 0), &Params::new())
            .unwrap();
        flight.commit().unwrap();
        flight
    };
    for (flight, answered) in [
        (commit_alone(), vec![]),
        (whole(), vec![control("BEGIN"), command("UPDATE 1")]),
    ] {
        let steps = answered.len();
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&[answered.concat(), ready(b'I')].concat());
            peer.expect_end();
        });
        let mut conn = open(&server).await;
        let reply = conn.run(&flight).await;
        assert!(!reply.committed() && reply.commit_in_doubt(), "{reply:?}");
        assert_eq!(reply.failure().unwrap().step(), steps);
        assert!(conn.is_broken());
        server.finish();
    }
}

#[tokio::test]
async fn a_ready_that_nothing_asked_for_ends_the_connection() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.send(&[select(&[1]), ready(b'I'), ready(b'I')].concat());
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    assert!(conn.run(&one("SELECT")).await.is_ok());
    let error = conn.message().await.unwrap_err();
    assert!(error.message().contains("nothing asked for"), "{error}");
    assert!(conn.is_broken());
    server.finish();
}

/// Both sides have more to say than the sockets hold. A client that wrote
/// everything first would wait for ever for a server that does the same.
#[tokio::test]
async fn a_large_flight_and_a_large_reply_cross() {
    large_both_ways(false).await;
}

#[tokio::test]
async fn a_large_flight_goes_before_a_large_reply_comes() {
    large_both_ways(true).await;
}

/// 25 MiB each way, with a server that answers the first statement before it
/// reads the second, or one that reads all of it first.
async fn large_both_ways(reads_first: bool) {
    const ROWS: usize = 400;
    const LARGE: usize = 64 << 10;
    let server = serve(move |mut peer| {
        peer.log_in();
        peer.expect(b'P');
        peer.expect(b'B');
        peer.expect(b'D');
        peer.expect(b'E');
        if reads_first {
            assert_eq!(peer.until_sync(), "PBDES");
        }
        peer.send(&[parsed(), bound(), described(&[("b", 17)])].concat());
        let value = vec![7; LARGE];
        for _ in 0..ROWS {
            peer.send(&row(&[Some(&value)]));
        }
        peer.send(&complete("SELECT 400"));
        if !reads_first {
            assert_eq!(peer.until_sync(), "PBDES");
        }
        peer.send(&[command("INSERT 0 1"), ready(b'I')].concat());
    });
    let mut flight = one("SELECT");
    let mut params = Params::new();
    params.push(TypeOid::BYTEA, Some(&vec![9; ROWS * LARGE]));
    let insert = Arc::new(Statement::new("INSERT", [TypeOid::BYTEA]).unwrap());
    flight.execute(&insert, &params).unwrap();
    let mut conn = open(&server).await;
    let reply = tokio::time::timeout(Duration::from_secs(60), conn.run(&flight)).await;
    let reply = reply.expect("the two sides wait for each other");
    assert!(reply.is_ok(), "{:?}", reply.failure());
    assert_eq!(reply.results()[0].rows().byte_len(), ROWS * LARGE);
    assert_eq!(reply.results()[1].affected(), Some(1));
    server.finish();
}

// ── Several flights ─────────────────────────────────────────────────────────

#[tokio::test]
async fn flights_sent_together_leave_in_one_write_and_are_answered_in_order() {
    let server = serve(|mut peer| {
        peer.log_in();
        for _ in 0..3 {
            assert_eq!(peer.until_sync(), "PBDES");
        }
        let failed = [parsed(), error(b'E', "ERROR", "42P01", "no such table")].concat();
        let answers = [select(&[1]), failed, select(&[3])];
        for answer in answers {
            peer.send(&[answer, ready(b'I')].concat());
        }
    });
    let mut conn = open(&server).await;
    let before = conn.traffic().writes;
    let mut pending: Vec<Pending<Flight>> = (1..=3)
        .map(|n| conn.send(one(&format!("SELECT {n}")), &mut Unprepared))
        .collect();
    assert_eq!(conn.replies_awaited(), 3);
    let first = conn.reply(&mut pending[0]).await;
    assert_eq!(int8(first.results()[0].rows().row(0).unwrap().get(0)), 1);
    let second = conn.reply(&mut pending[1]).await;
    assert_eq!(
        second.failure().unwrap().error().code().unwrap().as_str(),
        "42P01"
    );
    let third = conn.reply(&mut pending[2]).await;
    assert_eq!(int8(third.results()[0].rows().row(0).unwrap().get(0)), 3);
    assert_eq!(
        (conn.traffic().writes - before, conn.replies_awaited()),
        (1, 0)
    );
    // The flight comes back, for its allocations.
    let flight = pending.remove(0).into_flight();
    assert_eq!(flight.len(), 1);
    server.finish();
}

/// A flight appended while another is awaited leaves at once, not after the
/// reply: that is what makes a shared connection fast.
#[tokio::test]
async fn a_flight_appended_later_does_not_wait_for_the_reply_before_it() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        // Nothing is answered until the second one is here.
        peer.until_sync();
        peer.send(&[select(&[1]), ready(b'I'), select(&[2]), ready(b'I')].concat());
    });
    let mut conn = open(&server).await;
    let mut first = conn.send(one("SELECT 1"), &mut Unprepared);
    let waited = tokio::time::timeout(Duration::from_millis(30), conn.reply(&mut first)).await;
    assert!(waited.is_err());
    let mut second = conn.send(one("SELECT 2"), &mut Unprepared);
    assert!(conn.reply(&mut first).await.is_ok());
    assert!(conn.reply(&mut second).await.is_ok());
    server.finish();
}

#[tokio::test]
async fn a_reply_out_of_its_order_ends_the_connection() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let mut first = conn.send(one("SELECT 1"), &mut Unprepared);
    let mut second = conn.send(one("SELECT 2"), &mut Unprepared);
    // Nothing was written yet, so neither ran.
    let reply = conn.reply(&mut second).await;
    assert!(!reply.failure().unwrap().is_in_doubt());
    assert!(
        !conn
            .reply(&mut first)
            .await
            .failure()
            .unwrap()
            .is_in_doubt()
    );
    assert!(conn.is_broken());
    server.finish();

    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.send(&[select(&[1]), ready(b'I')].concat());
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let mut first = conn.send(one("SELECT 1"), &mut Unprepared);
    assert!(conn.reply(&mut first).await.is_ok());
    assert_eq!(conn.reply(&mut first).await.status(), TxStatus::Broken);
    assert!(conn.is_broken());
    server.finish();
}

// ── Prepared statements ─────────────────────────────────────────────────────

/// Gives out the plans of a list.
struct Listed(std::vec::IntoIter<Plan>);

impl Plans for Listed {
    fn plan(&mut self, _: &Arc<Statement>) -> Plan {
        self.0.next().unwrap()
    }
}

fn listed(plans: impl IntoIterator<Item = Plan>) -> Listed {
    Listed(plans.into_iter().collect::<Vec<_>>().into_iter())
}

#[tokio::test]
async fn a_prepared_statement_is_parsed_and_described_once() {
    let server = serve(|mut peer| {
        peer.log_in();
        assert_eq!(peer.expect(b'P'), b"ryo_s_7\0SELECT n\0\0\0");
        assert_eq!(peer.expect(b'B')[..9], *b"\0ryo_s_7\0");
        assert_eq!(peer.until_sync(), "DES");
        peer.send(&[select(&[1]), ready(b'I')].concat());
        // Without its columns it is described again, without them not.
        assert_eq!(peer.expect(b'B')[..9], *b"\0ryo_s_7\0");
        assert_eq!(peer.until_sync(), "DES");
        peer.send(&[&select(&[2])[parsed().len()..], &ready(b'I')].concat());
        assert_eq!(peer.expect(b'B')[..9], *b"\0ryo_s_7\0");
        assert_eq!(peer.until_sync(), "ES");
        let value = 3_i64.to_be_bytes();
        peer.send(
            &[
                bound(),
                row(&[Some(&value)]),
                complete("SELECT 1"),
                ready(b'I'),
            ]
            .concat(),
        );
    });
    let mut conn = open(&server).await;
    let name = StatementName(7);
    let flight = one("SELECT n");
    let mut pending = conn.send(&flight, &mut listed([Plan::prepare(name)]));
    assert_eq!(pending.statements_prepared(), 0);
    let first = conn.reply(&mut pending).await;
    assert_eq!(pending.statements_prepared(), 1);
    let columns = Arc::clone(first.results()[0].rows().columns_arc());
    assert_eq!(*columns, [Column::new("n", TypeOid::INT8)]);

    let mut pending = conn.send(&flight, &mut listed([Plan::prepared(name, None)]));
    assert!(conn.reply(&mut pending).await.is_ok());
    let known = Plan::prepared(name, Some(Arc::clone(&columns)));
    let mut pending = conn.send(&flight, &mut listed([known]));
    let third = conn.reply(&mut pending).await;
    let rows = third.results()[0].rows();
    assert!(Arc::ptr_eq(rows.columns_arc(), &columns));
    assert_eq!(int8(rows.row(0).unwrap().get(0)), 3);
    server.finish();
}

/// Which of the names given out the server has, when a flight fails half
/// way.
#[tokio::test]
async fn a_failed_flight_says_which_statements_were_prepared() {
    let error = |code| error(b'E', "ERROR", code, "no");
    let cases = [
        // The second fails to parse; to bind; when it runs.
        (vec![command("SET"), error("42601")], 1),
        (vec![command("SET"), parsed(), error("22P03")], 2),
        (
            vec![command("SET"), parsed(), bound(), no_data(), error("22012")],
            2,
        ),
        (vec![error("42601")], 0),
    ];
    for (answer, prepared) in cases {
        let answer = answer.concat();
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.until_sync();
            peer.send(&[answer, ready(b'I')].concat());
        });
        let mut flight = Flight::new();
        for sql in ["SET", "UPDATE", "DELETE"] {
            flight.execute(&statement(sql, 0), &Params::new()).unwrap();
        }
        let plans = (0..3).map(|n| Plan::prepare(StatementName(n)));
        let mut conn = open(&server).await;
        let mut pending = conn.send(&flight, &mut listed(plans));
        assert!(!conn.reply(&mut pending).await.is_ok());
        assert_eq!(pending.statements_prepared(), prepared);
        server.finish();
    }
}

// ── Nobody waits any more ───────────────────────────────────────────────────

#[tokio::test]
async fn a_dropped_run_leaves_the_connection_broken() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        // Half an answer, and the client gives up.
        peer.send(&select(&[1])[..20]);
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let flight = one("SELECT");
    let run = tokio::time::timeout(Duration::from_millis(50), conn.run(&flight)).await;
    assert!(run.is_err());
    assert_eq!(conn.status(), TxStatus::Broken);
    assert!(conn.lost().unwrap().message().contains("given up"));
    // The next flight is not sent, and gets nobody else's rows.
    let reply = conn.run(&flight).await;
    assert!(reply.results().is_empty());
    assert!(!reply.failure().unwrap().is_in_doubt());
    server.finish();
}

/// The future of a reply can be dropped anywhere, also in the middle of a
/// message.
#[tokio::test]
async fn a_dropped_reply_is_taken_up_where_it_stopped() {
    let answer = [select(&[1, 2, 3]), ready(b'I')].concat();
    let len = answer.len() as u64;
    let (next, asked) = std::sync::mpsc::channel();
    let server = serve(move |mut peer| {
        peer.log_in();
        peer.until_sync();
        for byte in answer {
            asked.recv().unwrap();
            peer.send(&[byte]);
        }
    });
    let mut conn = open(&server).await;
    let mut pending = conn.send(one("SELECT"), &mut Unprepared);
    let start = conn.traffic().bytes_in;
    let (mut dropped, mut sent) = (0, 0);
    let reply = loop {
        // Each future is polled once, and each byte read by itself.
        let polled = {
            let mut reply = std::pin::pin!(conn.reply(&mut pending));
            std::future::poll_fn(|cx| std::task::Poll::Ready(reply.as_mut().poll(cx))).await
        };
        match polled {
            std::task::Poll::Ready(reply) => break reply,
            std::task::Poll::Pending => dropped += 1,
        }
        if conn.traffic().bytes_in - start == sent {
            next.send(()).unwrap();
            sent += 1;
        }
        tokio::time::sleep(Duration::from_micros(200)).await;
    };
    assert!(sent == len && dropped >= len, "{dropped}");
    let rows = reply.into_result().unwrap().remove(0).into_rows();
    let values: Vec<i64> = rows.iter().map(|row| int8(row.get(0))).collect();
    assert_eq!(values, [1, 2, 3]);
    server.finish();
}

/// What T-PG-03 does when a deadline passes in the middle of a reply: it
/// stops waiting, has a cancel request sent over another connection, and
/// reads the same reply to its end. The connection stays in use.
#[tokio::test]
async fn a_reply_stopped_by_time_is_read_to_its_end_after_a_cancel_request() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let server = serve_all(|listener| {
        let mut session = super::server::accept(listener);
        session.log_in();
        session.until_sync();
        // Some of the rows, and then the statement goes on and on.
        let begun = select(&[1, 2]);
        session.send(&begun[..begun.len() - complete("SELECT 2").len()]);
        let mut request = super::server::accept(listener);
        request.untyped();
        drop(request);
        let cancelled = error(
            b'E',
            "ERROR",
            "57014",
            "canceling statement due to user request",
        );
        session.send(&[cancelled, ready(b'I')].concat());
        session.until_sync();
        session.send(&[select(&[3]), ready(b'I')].concat());
    });
    let connector = Connector::new(server.url().parse::<Settings>().unwrap()).unwrap();
    let mut conn = connector.connect(soon()).await.unwrap();
    let flight = one("SELECT");
    let mut pending = conn.send(&flight, &mut Unprepared);
    let deadline = Instant::now() + Duration::from_millis(50);
    let waited = tokio::time::timeout_at(deadline.into(), conn.reply(&mut pending)).await;
    assert!(waited.is_err());
    assert!(!conn.is_broken());

    let limit = Deadline::after(Instant::now(), Duration::from_secs(5));
    let mut channel = connector.dial(conn.peer(), limit).await.unwrap();
    let request = conn.backend_key().unwrap().cancel_request();
    channel.write_all(&request).await.unwrap();
    assert_eq!(channel.read(&mut [0]).await.unwrap(), 0);

    let reply = conn.reply(&mut pending).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::Cancelled);
    assert!(!failure.is_in_doubt());
    let reply = conn.run(&one("SELECT")).await;
    assert_eq!(int8(reply.results()[0].rows().row(0).unwrap().get(0)), 3);
    server.finish();
}

#[tokio::test]
async fn closing_at_once_leaves_what_was_sent_in_doubt() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let mut pending = conn.send(one("UPDATE"), &mut Unprepared);
    let waited = tokio::time::timeout(Duration::from_millis(50), conn.reply(&mut pending)).await;
    assert!(waited.is_err());
    conn.close_now("a reason");
    // The first reason stays.
    conn.close_now("another reason");
    let reply = conn.reply(&mut pending).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.error().message(), "a reason");
    assert!(failure.is_in_doubt());
    server.finish();
}

#[tokio::test]
async fn a_connection_says_goodbye() {
    let server = serve(|mut peer| {
        peer.log_in();
        assert_eq!(peer.expect(b'X'), b"");
        peer.expect_end();
    });
    open(&server).await.close().await;
    server.finish();
}

// ── Everything that is no flight ────────────────────────────────────────────

/// A session that listens gets more notifications than its client can read,
/// until the server hears a flight.
#[tokio::test]
async fn a_flight_leaves_while_the_server_goes_on_talking() {
    let server = serve(|mut peer| {
        peer.log_in();
        let mut hears = Peer {
            stream: peer.stream.try_clone().unwrap(),
        };
        let heard = std::thread::spawn(move || hears.until_sync());
        let one = message(b'A', b"\0\0\0\x01orders\x0017\0");
        let many = one.repeat(1_000);
        while !heard.is_finished() {
            peer.stream.write_all(&many).unwrap();
        }
        assert_eq!(heard.join().unwrap(), "PBDES");
        peer.send(&[select(&[7]), ready(b'I')].concat());
        peer.expect(b'X');
    });
    let mut conn = open(&server).await;
    for _ in 0..1_000 {
        assert!(matches!(
            conn.message().await,
            Ok(Message::Notification { .. })
        ));
    }
    let flight = one("SELECT 7");
    let run = tokio::time::timeout(Duration::from_secs(10), conn.run(&flight));
    assert!(run.await.expect("the flight does not leave").is_ok());
    conn.close().await;
    server.finish();
}

/// What T-PG-04 needs: a description without a run, and notifications.
#[tokio::test]
async fn other_messages_are_read_one_by_one() {
    use postgres_protocol::message::frontend;
    let server = serve(|mut peer| {
        peer.log_in();
        assert_eq!(peer.until_sync(), "PDS");
        let types = message(b't', b"\0\x02\0\0\0\x14\0\0\0\x19");
        peer.send(&[parsed(), types, described(&[("n", 20)]), ready(b'I')].concat());
        let heard = message(b'A', b"\0\0\0\x2aorders\x0017\0");
        peer.send(&[parameter("TimeZone", "Europe/Paris"), heard].concat());
        peer.send(&error(b'N', "WARNING", "01000", "careful"));
        peer.send(&error(b'E', "FATAL", "57P01", "terminating connection"));
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    conn.request(|out| {
        frontend::parse("", "SELECT $1, $2", [], out)?;
        frontend::describe(b'S', "", out)
    })
    .unwrap();
    assert!(matches!(conn.message().await, Ok(Message::ParseComplete)));
    let Ok(Message::ParameterDescription(types)) = conn.message().await else {
        panic!("the parameters' types")
    };
    assert_eq!(
        types.iter().collect::<Vec<_>>(),
        [TypeOid::INT8, TypeOid::TEXT]
    );
    let Ok(Message::RowDescription(columns)) = conn.message().await else {
        panic!("the columns")
    };
    assert_eq!(columns.columns(), [Column::new("n", TypeOid::INT8)]);
    assert!(matches!(
        conn.message().await,
        Ok(Message::Ready(TxStatus::Idle))
    ));
    assert_eq!(conn.replies_awaited(), 0);

    // Unasked: a setting that changed, which is noted, and a notification.
    assert!(conn.check_session().is_ok());
    assert!(matches!(
        conn.message().await,
        Ok(Message::ParameterStatus { .. })
    ));
    let changed = conn.check_session().unwrap_err();
    assert_eq!(
        (changed.name(), changed.found()),
        ("TimeZone", Some("Europe/Paris"))
    );
    let heard = conn.message().await;
    let Ok(Message::Notification {
        process_id: 42,
        channel: "orders",
        payload: "17",
    }) = heard
    else {
        panic!("{heard:?}")
    };
    let Ok(Message::Notice(notice)) = conn.message().await else {
        panic!("a notice")
    };
    assert_eq!(notice.get(b'M').as_deref(), Some("careful"));
    // The end of the session is the end, and stays it.
    for _ in 0..2 {
        let error = conn.message().await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionLost);
        assert_eq!(error.code().unwrap().as_str(), "57P01");
    }
    assert!(conn.is_broken());
    server.finish();
}

/// How T-PG-04 begins to listen. The server hands over what came in the
/// meantime before it says that it is ready, and [`Conn::run`] drops that.
///
/// [`Conn::run`]: ryo_pg::conn::Conn::run
#[tokio::test]
async fn a_notification_among_the_answers_to_a_listen_is_heard() {
    let heard = |payload| message(b'A', format!("\0\0\0\x01orders\0{payload}\0").as_bytes());
    let server = serve(move |mut peer| {
        peer.log_in();
        assert_eq!(peer.until_sync(), "PBDES");
        peer.send(&[command("LISTEN"), heard("1"), ready(b'I'), heard("2")].concat());
        peer.until_sync();
        peer.send(&[select(&[3]), ready(b'I')].concat());
    });
    let mut conn = open(&server).await;
    // Its reply is not awaited; the messages of it are read one by one.
    drop(conn.send(one("LISTEN orders"), &mut Unprepared));
    let mut heard = Vec::new();
    while heard.len() < 3 {
        let next = tokio::time::timeout(Duration::from_secs(10), conn.message()).await;
        match next.unwrap_or_else(|_| panic!("only {heard:?} was heard")) {
            Ok(Message::Notification { payload, .. }) => heard.push(payload.to_owned()),
            Ok(Message::Ready(TxStatus::Idle)) => heard.push("ready".into()),
            Ok(Message::Error(_)) => panic!("an error"),
            Ok(_) => assert!(heard.is_empty(), "an answer after {heard:?}"),
            Err(error) => panic!("{error}"),
        }
    }
    assert_eq!(heard, ["1", "ready", "2"]);
    // Nothing is left of it that the next flight could take for its own.
    assert_eq!(conn.replies_awaited(), 0);
    let reply = conn.run(&one("SELECT 3")).await;
    assert_eq!(int8(reply.results()[0].rows().row(0).unwrap().get(0)), 3);
    server.finish();
}

#[tokio::test]
async fn a_request_that_cannot_be_encoded_sends_nothing() {
    use postgres_protocol::message::frontend;
    let server = serve(|mut peer| {
        peer.log_in();
        assert_eq!(peer.until_sync(), "PBDES");
        peer.send(&[select(&[1]), ready(b'I')].concat());
    });
    let mut conn = open(&server).await;
    let refused = conn.request(|out| {
        frontend::parse("", "SELECT 1", [], out)?;
        frontend::parse("", "with\0nul", [], out)
    });
    assert!(refused.is_err());
    assert_eq!(conn.replies_awaited(), 0);
    assert!(conn.run(&one("SELECT 1")).await.is_ok());
    server.finish();
}

/// What the server says without being asked, in the middle of a flight, is
/// no answer to it.
#[tokio::test]
async fn unasked_messages_do_not_disturb_a_flight() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        let unasked = [
            error(b'N', "NOTICE", "00000", "by the way"),
            message(b'A', b"\0\0\0\x01channel\0payload\0"),
            parameter("TimeZone", "Asia/Tokyo"),
        ]
        .concat();
        let mut answer = unasked.clone();
        for part in [parsed(), bound(), no_data(), complete("SET"), ready(b'I')] {
            answer.extend(part);
            answer.extend(&unasked);
        }
        peer.send(&answer);
        peer.until_sync();
        peer.send(&[select(&[1]), ready(b'I')].concat());
    });
    let mut conn = open(&server).await;
    assert!(conn.run(&one("SET TimeZone = 'Asia/Tokyo'")).await.is_ok());
    assert_eq!(conn.check_session().unwrap_err().name(), "TimeZone");
    // Those after the `ReadyForQuery` are read before the next flight.
    assert!(conn.run(&one("SELECT 1")).await.is_ok());
    server.finish();
}
