//! Descriptions from a server that follows a script: the order on the wire,
//! losses and deadlines. (`describe_live` has what a real server says.)

#[path = "conn_scripted/server.rs"]
#[allow(dead_code)]
mod server;

use std::collections::HashMap;
use std::future::Future;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::task::Poll;
use std::time::{Duration, Instant};

use ryo_pg::api::{DbError, Deadline, ErrorKind, Statement, TxStatus, TypeOid};
use ryo_pg::conn::{Conn, Connector, Settings};
use ryo_pg::describe::{
    BATCH_STATEMENTS, Checked, Checker, PlanError, Refusal, describe, type_names,
};

use server::{
    Peer, Server, accept, bound, complete, control, described, error, message, no_data, parsed,
    ready, row, serve, serve_all,
};

fn soon() -> Deadline {
    within(Duration::from_secs(20))
}

fn within(time: Duration) -> Deadline {
    Deadline::after(Instant::now(), time)
}

fn connector(server: &Server) -> Connector {
    Connector::new(server.url().parse::<Settings>().unwrap()).unwrap()
}

async fn open(server: &Server) -> Conn {
    connector(server).connect(soon()).await.unwrap()
}

fn statement(sql: &str) -> Statement {
    Statement::new(sql, []).unwrap()
}

/// The types of the parameters, as the server gives them.
fn params(types: &[u32]) -> Vec<u8> {
    let mut body = u16::try_from(types.len()).unwrap().to_be_bytes().to_vec();
    types.iter().for_each(|ty| body.extend(ty.to_be_bytes()));
    message(b't', &body)
}

/// A refusal of the server with a position.
fn refusal(code: &str, position: &str) -> Vec<u8> {
    let fields = format!("SERROR\0VERROR\0C{code}\0Mno\0P{position}\0\0");
    message(b'E', fields.as_bytes())
}

/// The messages up to the next `Sync`: `(type, body)`.
fn part<S: Read + Write>(peer: &mut Peer<S>) -> Vec<(char, String)> {
    let mut messages = Vec::new();
    loop {
        let (tag, body) = peer.message().expect("a message, not the end");
        if tag == b'S' {
            return messages;
        }
        messages.push((char::from(tag), String::from_utf8_lossy(&body).into_owned()));
    }
}

/// The text of the one statement in a flight.
fn text<S: Read + Write>(peer: &mut Peer<S>) -> String {
    let messages = part(peer);
    let tags: String = messages.iter().map(|(tag, _)| tag).collect();
    assert_eq!(tags, "PBDE");
    messages[0].1.split('\0').nth(1).unwrap().to_owned()
}

#[tokio::test]
async fn each_statement_has_a_sync_and_a_refusal_leaves_the_others() {
    let server = serve(|mut peer| {
        peer.log_in();
        let int8 = String::from_utf8_lossy(&[0, 1, 0, 0, 0, 20]).into_owned();
        for (sql, types) in [
            ("one", int8.as_str()),
            ("two", "\0\0"),
            ("three", "\0\0"),
            ("four", "\0\0"),
        ] {
            // No name, and no value for the parameter.
            let parse = ('P', format!("\0{sql}\0{types}"));
            assert_eq!(part(&mut peer), [parse, ('D', "S\0".into())]);
        }
        peer.send(
            &[
                parsed(),
                params(&[20, 25]),
                described(&[("n", 23)]),
                ready(b'I'),
            ]
            .concat(),
        );
        peer.send(&[refusal("42601", "7"), ready(b'I')].concat());
        // An error after the text was parsed, and one with no place.
        peer.send(&[parsed(), refusal("XX000", "0"), ready(b'I')].concat());
        // What nobody asked for can come at any place.
        peer.send(&[error(b'N', "NOTICE", "00000", "by the way"), parsed()].concat());
        peer.send(&[params(&[]), no_data(), ready(b'I')].concat());
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let statements = [
        Statement::new("one", [TypeOid::INT8]).unwrap(),
        statement("two"),
        statement("three"),
        statement("four"),
    ];
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    let [Ok(one), Err(two), Err(three), Ok(four)] = &answers[..] else {
        panic!("{answers:?}");
    };
    assert_eq!(one.params(), [TypeOid::INT8, TypeOid(25)]);
    let columns = one.columns().unwrap();
    assert_eq!((columns.len(), columns[0].name()), (1, "n"));
    assert_eq!(
        (columns[0].table_oid(), columns[0].column_number()),
        (None, None)
    );
    let code = |refusal: &Refusal| refusal.error().code().unwrap().as_str().to_owned();
    assert_eq!((code(two).as_str(), two.position()), ("42601", Some(7)));
    assert_eq!((code(three).as_str(), three.position()), ("XX000", None));
    assert!(four.params().is_empty() && four.columns().is_none());
    assert_eq!((conn.status(), conn.replies_awaited()), (TxStatus::Idle, 0));
    assert_eq!(
        describe(&mut conn, &[] as &[Statement], soon()).await,
        Ok(vec![])
    );
    drop(conn);
    server.finish();
}

/// The next batch leaves when the answers to the one before were read.
#[tokio::test]
async fn many_statements_go_in_batches() {
    let count = 2 * BATCH_STATEMENTS + 1;
    let server = serve(move |mut peer| {
        peer.log_in();
        let mut left = count;
        while left > 0 {
            let batch = left.min(BATCH_STATEMENTS);
            for _ in 0..batch {
                assert_eq!(part(&mut peer).len(), 2);
            }
            if left > batch {
                // Nothing more comes unasked.
                peer.stream.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                assert!(peer.stream.peek(&mut [0]).is_err());
                peer.stream.set_nonblocking(false).unwrap();
            }
            let answer = [parsed(), params(&[]), no_data(), ready(b'I')].concat();
            peer.send(&answer.repeat(batch));
            left -= batch;
        }
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let statements = vec![statement("x"); count];
    let answers = describe(&mut conn, &statements, soon()).await.unwrap();
    assert_eq!(answers.len(), count);
    assert!(answers.iter().all(Result::is_ok));
    drop(conn);
    server.finish();
}

/// Logs in, reads `parts` and does no more than `then` until the client has
/// closed the connection.
fn stops_after(parts: usize, then: Vec<u8>) -> Server {
    serve(move |mut peer| {
        peer.log_in();
        for _ in 0..parts {
            peer.until_sync();
        }
        peer.send(&then);
        peer.expect_end();
    })
}

fn is_closed(conn: &Conn) {
    assert!(conn.is_broken(), "{:?}", conn.status());
}

#[tokio::test]
async fn a_deadline_that_has_passed_sends_nothing() {
    let server = stops_after(0, vec![]);
    let mut conn = open(&server).await;
    let passed = Deadline::at(Instant::now());
    let error = describe(&mut conn, &[statement("x")], passed)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    let error = type_names(&mut conn, &[TypeOid::INT8], passed)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    // Nothing is owed, so the connection is as good as before.
    assert_eq!((conn.status(), conn.replies_awaited()), (TxStatus::Idle, 0));
    drop(conn);
    server.finish();
}

#[tokio::test]
async fn a_deadline_that_passes_and_a_dropped_future_close_the_connection() {
    let answer = [parsed(), params(&[]), no_data(), ready(b'I')].concat();
    let statements = [statement("x"), statement("y")];
    for dropped in [false, true] {
        let server = stops_after(2, answer.clone());
        let mut conn = open(&server).await;
        let time = Duration::from_millis(100);
        if dropped {
            let work = describe(&mut conn, &statements, soon());
            assert!(tokio::time::timeout(time, work).await.is_err());
        } else {
            let error = describe(&mut conn, &statements, within(time))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Cancelled);
        }
        is_closed(&conn);
        // The socket is closed at once, not with the value.
        server.finish();
    }
}

/// A future that was never polled has sent nothing.
#[tokio::test]
async fn a_future_that_never_ran_leaves_the_connection_alone() {
    let server = stops_after(0, vec![]);
    let mut conn = open(&server).await;
    drop(describe(&mut conn, &[statement("x")], soon()));
    assert_eq!((conn.status(), conn.replies_awaited()), (TxStatus::Idle, 0));
    drop(conn);
    server.finish();
}

#[tokio::test]
async fn a_loss_is_an_error_of_the_whole() {
    let one = [parsed(), params(&[]), no_data(), ready(b'I')].concat();
    let killed = error(b'E', "FATAL", "57P01", "terminating connection");
    for (what, then) in [
        ("closed", [&one[..], &parsed()].concat()),
        ("ended", [&one[..], &killed].concat()),
    ] {
        let server = serve(move |mut peer: Peer<TcpStream>| {
            peer.log_in();
            peer.until_sync();
            peer.until_sync();
            peer.send(&then);
        });
        is_lost(&server, what).await;
        server.finish();
    }
}

/// An answer that is not in its order is a loss as well, and the good one
/// after it is not read: nobody knows whose it is.
#[tokio::test]
async fn an_answer_out_of_its_order_is_a_loss() {
    let one = [parsed(), params(&[]), no_data(), ready(b'I')].concat();
    let no = || refusal("42601", "1");
    let columns = || described(&[("n", 20)]);
    for (what, answer) in [
        ("nothing", vec![]),
        ("no parameters", vec![parsed(), no_data()]),
        ("no columns", vec![parsed(), params(&[])]),
        ("not parsed", vec![params(&[]), no_data()]),
        ("two errors", vec![no(), no()]),
        ("more after an error", vec![no(), parsed()]),
        ("parsed twice", vec![parsed(), parsed()]),
        (
            "columns twice",
            vec![parsed(), params(&[]), columns(), no_data()],
        ),
        (
            "a row",
            vec![parsed(), params(&[]), columns(), row(&[None])],
        ),
    ] {
        let then = [answer.concat(), ready(b'I'), one.clone()].concat();
        let server = stops_after(2, then);
        let error = is_lost(&server, what).await;
        assert!(
            error.message().contains("protocol violation"),
            "{what}: {error}"
        );
        server.finish();
    }
}

/// Describes two statements, which must cost the connection; the error.
async fn is_lost(server: &Server, what: &str) -> DbError {
    let mut conn = open(server).await;
    let statements = [statement("x"), statement("y")];
    let lost = describe(&mut conn, &statements, soon()).await.unwrap_err();
    assert_eq!(lost.kind(), ErrorKind::ConnectionLost, "{what}: {lost:?}");
    is_closed(&conn);
    // And every call after it.
    let error = describe(&mut conn, &statements, soon()).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionLost, "{what}: {error:?}");
    lost
}

/// The answers at hand belong to someone else.
#[tokio::test]
async fn a_connection_that_owes_a_reply_is_closed() {
    let server = serve(|mut peer| {
        peer.log_in();
        // The socket may be closed before the request has left.
        while peer.message().is_some() {}
    });
    let mut conn = open(&server).await;
    conn.request(|_| Ok(())).unwrap();
    let error = describe(&mut conn, &[statement("x")], soon())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ConnectionLost);
    is_closed(&conn);
    server.finish();
}

// ── The checker ─────────────────────────────────────────────────────────────

fn set_up<S: Read + Write>(peer: &mut Peer<S>) {
    peer.log_in();
    let messages = part(peer);
    let texts: Vec<&str> = messages
        .iter()
        .filter(|(tag, _)| *tag == 'P')
        .map(|(_, body)| body.split('\0').nth(1).unwrap())
        .collect();
    let expected = [
        "SET plan_cache_mode = force_generic_plan",
        "SET enable_partition_pruning = off",
    ];
    assert_eq!(texts, expected);
    peer.send(&[control_of("SET"), control_of("SET"), ready(b'I')].concat());
}

/// The answer to a statement that a flight describes and that has no rows.
fn control_of(tag: &str) -> Vec<u8> {
    server::command(tag)
}

fn plan(json: &str) -> Vec<u8> {
    [
        parsed(),
        bound(),
        described(&[("QUERY PLAN", 114)]),
        row(&[Some(json.as_bytes())]),
        complete("EXPLAIN"),
    ]
    .concat()
}

/// Two rounds, every part with its `Sync`: the names, the transaction around
/// each `EXPLAIN`, a rollback that runs after an error too, and nothing that
/// runs the statement.
#[tokio::test]
async fn the_checker_explains_what_was_not_refused_and_rolls_back() {
    let scan = r#"[{"Plan":{"Node Type":"Seq Scan","Relation Name":"t","Schema":"public"}}]"#;
    let server = serve(move |mut peer| {
        set_up(&mut peer);
        for (name, sql) in [
            ("ryo_s_0", "good"),
            ("ryo_s_1", "bad"),
            ("ryo_s_2", "worse"),
        ] {
            let parse = ('P', format!("{name}\0{sql}\0\0\0"));
            assert_eq!(part(&mut peer), [parse, ('D', format!("S{name}\0"))]);
        }
        let good = [
            parsed(),
            params(&[20, 20]),
            described(&[("n", 20)]),
            ready(b'I'),
        ]
        .concat();
        let worse = [parsed(), params(&[]), described(&[("n", 20)]), ready(b'I')].concat();
        peer.send(&[good, refusal("42P01", "3"), ready(b'I'), worse].concat());

        for explain in [
            "EXPLAIN (VERBOSE, COSTS OFF, FORMAT JSON) EXECUTE ryo_s_0(NULL, NULL)",
            "EXPLAIN (VERBOSE, COSTS OFF, FORMAT JSON) EXECUTE ryo_s_2",
        ] {
            let messages = part(&mut peer);
            let texts: Vec<&str> = messages
                .iter()
                .filter(|(tag, _)| *tag == 'P')
                .map(|(_, body)| body.split('\0').nth(1).unwrap())
                .collect();
            assert_eq!(
                texts,
                ["BEGIN ISOLATION LEVEL READ COMMITTED READ ONLY", explain]
            );
            let rollback = part(&mut peer);
            assert_eq!(rollback[0], ('P', "\0ROLLBACK\0\0\0".into()));
        }
        assert_eq!(text(&mut peer), "DEALLOCATE ALL");
        peer.send(&[control("BEGIN"), plan(scan), ready(b'T')].concat());
        peer.send(&[control("ROLLBACK"), ready(b'I')].concat());
        let refused = error(
            b'E',
            "ERROR",
            "0A000",
            "INSERT is not allowed in a non-volatile function",
        );
        peer.send(&[control("BEGIN"), parsed(), bound(), refused, ready(b'E')].concat());
        peer.send(&[control("ROLLBACK"), ready(b'I')].concat());
        peer.send(&[control_of("DEALLOCATE ALL"), ready(b'I')].concat());

        // The next names are new ones. What is refused is not explained, and
        // then there is nothing to drop.
        assert_eq!(part(&mut peer)[1], ('D', "Sryo_s_3\0".into()));
        peer.send(&[refusal("42601", "1"), ready(b'I')].concat());
        peer.expect(b'X');
        peer.expect_end();
    });
    let mut checker = Checker::open(&connector(&server), soon()).await.unwrap();
    let statements = ["good", "bad", "worse"].map(statement);
    let answers = checker.check(&statements, soon()).await.unwrap();
    let [Ok(good), Err(bad), Ok(worse)] = &answers[..] else {
        panic!("{answers:?}");
    };
    assert_eq!(good.description().params().len(), 2);
    assert_eq!(good.plan().unwrap().reads()[0].to_string(), "public.t");
    assert!(good.only_reads());
    assert_eq!(bad.position(), Some(3));
    let Err(PlanError::Refused(refused)) = worse.plan() else {
        panic!("{worse:?}");
    };
    assert_eq!(refused.code().unwrap().as_str(), "0A000");
    // Its columns are known, its tables are not.
    assert!(worse.description().columns().is_some() && !worse.only_reads());

    let answers = checker.check(&[statement("again")], soon()).await.unwrap();
    assert!(matches!(answers[..], [Err(_)]), "{answers:?}");
    checker.close().await;
    server.finish();
}

/// What follows the setup for one good statement is `reply`, then the client
/// must give the connection up.
async fn checked(reply: Vec<u8>) -> Result<Vec<Result<Checked, Refusal>>, DbError> {
    let server = serve(move |mut peer| {
        set_up(&mut peer);
        peer.until_sync();
        peer.send(&[parsed(), params(&[]), described(&[("n", 20)]), ready(b'I')].concat());
        // The explanation, the rollback and the `DEALLOCATE`.
        for _ in 0..3 {
            peer.until_sync();
        }
        peer.send(&reply);
        while peer.message().is_some() {}
    });
    let mut checker = Checker::open(&connector(&server), soon()).await.unwrap();
    let outcome = checker.check(&[statement("x")], soon()).await;
    if outcome.is_err() {
        // No later answer can be taken for the right one.
        let error = checker.check(&[statement("x")], soon()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionLost);
    }
    drop(checker);
    server.finish();
    outcome
}

#[tokio::test]
async fn a_plan_that_cannot_be_read_is_an_error_of_its_statement() {
    let rest = [
        control("ROLLBACK"),
        ready(b'I'),
        control_of("DEALLOCATE ALL"),
        ready(b'I'),
    ]
    .concat();
    let deep = format!(
        r#"[{{"Plan":{}{{}}{}}}]"#,
        r#"{"Node Type":"Limit","Plans":["#.repeat(500),
        "]}".repeat(500)
    );
    for json in ["", "{}", deep.as_str()] {
        let explained = [control("BEGIN"), plan(json), ready(b'T')].concat();
        let answers = checked([explained, rest.clone()].concat()).await.unwrap();
        let answer = answers[0].as_ref().unwrap();
        assert!(
            matches!(answer.plan(), Err(PlanError::Unreadable(_))),
            "{answer:?}"
        );
        assert!(!answer.only_reads());
    }
}

/// An explanation is one value, and neither a part of what came nor nothing is
/// taken for it.
#[tokio::test]
async fn a_plan_in_another_form_is_an_error_of_its_statement() {
    let value = || Some(&b"[]"[..]);
    for (columns, rows) in [
        (1, vec![]),
        (1, vec![row(&[None])]),
        (1, vec![row(&[value()]), row(&[value()])]),
        (2, vec![row(&[value(), value()])]),
    ] {
        let columns = vec![("QUERY PLAN", 114); columns];
        let explained = [
            control("BEGIN"),
            [parsed(), bound(), described(&columns)].concat(),
            rows.concat(),
            [complete("EXPLAIN"), ready(b'T')].concat(),
            [control("ROLLBACK"), ready(b'I')].concat(),
            [control_of("DEALLOCATE ALL"), ready(b'I')].concat(),
        ];
        let answers = checked(explained.concat()).await.unwrap();
        let answer = answers[0].as_ref().unwrap();
        assert!(
            matches!(answer.plan(), Err(PlanError::Unreadable(_))),
            "{answer:?}"
        );
    }
}

/// What follows would run in a transaction, or in a session that is not what it
/// is taken for.
#[tokio::test]
async fn a_session_out_of_order_is_given_up() {
    let explained = [control("BEGIN"), plan("[]"), ready(b'T')].concat();
    let refused = || error(b'E', "ERROR", "XX000", "no");
    for rest in [
        [control("ROLLBACK"), ready(b'T')].concat(),
        [refused(), ready(b'E')].concat(),
        [control("ROLLBACK"), ready(b'I'), refused(), ready(b'I')].concat(),
    ] {
        let error = checked([explained.clone(), rest].concat())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::ConnectionLost, "{error:?}");
    }
}

#[tokio::test]
async fn a_checker_that_cannot_be_opened_says_why() {
    // Not by the deadline: before it, and while the server is silent.
    let (go, wait) = mpsc::channel::<()>();
    let server = serve(move |mut peer| {
        peer.untyped();
        let _ = wait.recv();
    });
    let connector = connector(&server);
    for deadline in [
        Deadline::at(Instant::now()),
        within(Duration::from_millis(100)),
    ] {
        let error = Checker::open(&connector, deadline).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Cancelled, "{error:?}");
    }
    go.send(()).unwrap();
    server.finish();

    let server = serve(|mut peer| {
        peer.startup();
        peer.send(&error(
            b'E',
            "FATAL",
            "3D000",
            "database \"app\" does not exist",
        ));
    });
    let error = Checker::open(&self::connector(&server), soon())
        .await
        .unwrap_err();
    assert_eq!(error.code().unwrap().as_str(), "3D000");
    server.finish();
}

// ── Many statements ─────────────────────────────────────────────────────────

/// Answers whatever it is asked as PostgreSQL does, until the client is gone.
/// A statement `good N` has `N % 3` parameters, a column `cN` and a plan that
/// reads `tN`; `bad N` is refused at the character `N + 1`. Each answer is
/// sent `padding` bytes longer than it need be, and in one piece or in many.
fn answers<S: Read + Write>(peer: &mut Peer<S>, padding: usize, pieces: bool) {
    fn number(sql: &str) -> usize {
        sql.split_once(' ').unwrap().1.parse().unwrap()
    }
    let (mut named, mut unnamed) = (HashMap::new(), String::new());
    let mut out: Vec<Vec<u8>> = Vec::new();
    let (mut skipped, mut open) = (false, false);
    let long = " ".repeat(padding);
    while let Some((tag, body)) = peer.message() {
        let body = String::from_utf8(body).unwrap();
        let mut words = body.split('\0');
        let first = words.next().unwrap();
        match tag {
            b'S' => {
                out.push(ready(if open { b'T' } else { b'I' }));
                skipped = false;
                if pieces {
                    let gone = |answer: Vec<u8>| peer.stream.write_all(&answer).is_err();
                    if out.drain(..).any(gone) {
                        return;
                    }
                } else {
                    peer.send(&std::mem::take(&mut out).concat());
                }
            }
            _ if skipped => {}
            b'P' => {
                let sql = words.next().unwrap().to_owned();
                if sql.starts_with("bad") {
                    out.push(refusal("42601", &(number(&sql) + 1).to_string()));
                    skipped = true;
                    continue;
                }
                out.push(parsed());
                match first {
                    "" => unnamed = sql,
                    name => {
                        let before = named.insert(name.to_owned(), sql);
                        assert_eq!(before, None, "{name} is taken");
                    }
                }
            }
            b'D' if first.starts_with('S') => {
                let sql = named.get(&first[1..]).unwrap_or(&unnamed);
                let number = number(sql);
                out.push(params(&vec![20; number % 3]));
                out.push(described(&[(&format!("c{number}{long}"), 20)]));
            }
            b'D' if unnamed.starts_with("EXPLAIN") => {
                out.push(described(&[("QUERY PLAN", 114)]));
            }
            b'D' => out.push(no_data()),
            b'B' => out.push(bound()),
            b'E' => {
                let command = unnamed.split(' ').next().unwrap();
                match command {
                    "BEGIN" => open = true,
                    "ROLLBACK" => open = false,
                    "DEALLOCATE" => named.clear(),
                    "EXPLAIN" => {
                        let (_, name) = unnamed.rsplit_once("EXECUTE ").unwrap();
                        let (name, nulls) = name.split_once('(').unwrap_or((name, ""));
                        let number = number(&named[name]);
                        assert!(open);
                        assert_eq!(nulls.matches("NULL").count(), number % 3);
                        let plan = format!(
                            r#"[{{"Plan":{{"Node Type":"Seq Scan","Relation Name":"t{number}","Schema":"s"}}}}]{long}"#
                        );
                        out.push(row(&[Some(plan.as_bytes())]));
                    }
                    _ => {}
                }
                out.push(complete(command));
            }
            b'X' => return,
            other => panic!("a message of type {:?}", char::from(other)),
        }
    }
}

/// Refusals at the beginning, at the end, everywhere, nowhere and in between.
#[tokio::test]
async fn a_thousand_answers_stay_with_their_statements() {
    // More than a socket holds in all.
    const PADDING: usize = 8 * 1024;
    let server = serve_all(|listener| {
        for _ in 0..2 {
            let mut peer = accept(listener);
            peer.log_in();
            answers(&mut peer, PADDING, false);
        }
    });
    let mut conn = open(&server).await;
    let patterns: [fn(usize) -> bool; 5] = [
        |number| number == 0 || number == BATCH_STATEMENTS - 1,
        |number| number % 3 == 1 || number % 7 == 2,
        |number| number != 500,
        |_| true,
        |_| false,
    ];
    let mut plain = Vec::new();
    for refused in patterns {
        let statements: Vec<Statement> = (0..BATCH_STATEMENTS)
            .map(|number| match refused(number) {
                true => statement(&format!("bad {number}")),
                false => statement(&format!("good {number}")),
            })
            .collect();
        let answers = describe(&mut conn, &statements, soon()).await.unwrap();
        assert_eq!(answers.len(), statements.len());
        for (number, answer) in answers.iter().enumerate() {
            match answer {
                Ok(description) => {
                    assert!(!refused(number));
                    assert_eq!(description.params().len(), number % 3);
                    let name = description.columns().unwrap()[0].name();
                    assert_eq!(name.trim_end(), format!("c{number}"));
                }
                Err(refusal) => {
                    assert!(refused(number));
                    assert_eq!(refusal.position(), Some(number + 1));
                }
            }
        }
        plain.push((statements, answers));
    }
    drop(conn);
    let mut checker = Checker::open(&connector(&server), soon()).await.unwrap();
    for (statements, plain) in plain {
        let answers = checker.check(&statements, soon()).await.unwrap();
        assert_eq!(answers.len(), plain.len());
        for (number, (answer, plain)) in answers.iter().zip(plain).enumerate() {
            // The same as without a plan.
            let description = answer.as_ref().map(Checked::description);
            assert_eq!(description, plain.as_ref());
            if let Ok(answer) = answer {
                let reads = answer.plan().unwrap().reads();
                assert_eq!(reads.len(), 1);
                assert_eq!(reads[0].to_string(), format!("s.t{number}"));
            }
        }
    }
    checker.close().await;
    server.finish();
}

/// Polls `work` so many times, if it does not end before; what it gave.
async fn polled<T>(work: impl Future<Output = T>, mut polls: usize) -> Option<T> {
    let mut work = pin!(work);
    std::future::poll_fn(|cx| {
        if polls == 0 {
            return Poll::Ready(None);
        }
        polls -= 1;
        match work.as_mut().poll(cx) {
            Poll::Ready(value) => Poll::Ready(Some(value)),
            Poll::Pending if polls == 0 => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Whoever is dropped before it has all its answers leaves a closed
/// connection, or one that was not used.
#[tokio::test]
async fn a_description_can_be_dropped_at_every_poll() {
    let over = Arc::new(AtomicBool::new(false));
    let last = Arc::clone(&over);
    let server = serve_all(move |listener| {
        loop {
            let mut peer = accept(listener);
            if last.load(Ordering::SeqCst) {
                return;
            }
            peer.log_in();
            // A socket that was not closed would hold this up.
            answers(&mut peer, 0, true);
        }
    });
    let statements = ["good 0", "bad 1", "good 2", "good 3"].map(statement);
    let mut described = 0;
    for polls in 0.. {
        let mut conn = open(&server).await;
        let work = describe(&mut conn, &statements, soon());
        if let Some(answers) = polled(work, polls).await {
            assert_eq!(answers.unwrap().len(), statements.len());
            assert_eq!((conn.status(), conn.replies_awaited()), (TxStatus::Idle, 0));
            break;
        }
        assert_eq!(conn.is_broken(), polls > 0, "after {polls} polls");
        described = polls;
    }
    let mut checked = 0;
    for polls in 0.. {
        let mut checker = Checker::open(&connector(&server), soon()).await.unwrap();
        let first = polled(checker.check(&statements, soon()), polls).await;
        let second = checker.check(&statements, soon()).await;
        if let Some(answers) = first {
            assert_eq!(answers, second);
            assert_eq!(answers.unwrap().len(), statements.len());
            break;
        }
        assert_eq!(second.is_err(), polls > 0, "after {polls} polls");
        checked = polls;
    }
    assert!(described > 0 && checked > 0, "{described}, {checked}");
    over.store(true, Ordering::SeqCst);
    drop(TcpStream::connect(("127.0.0.1", server.port)).unwrap());
    server.finish();
}
