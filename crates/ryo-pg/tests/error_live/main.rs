//! Every [`Cause`] from a real server, through a flight.
//!
//! The tests live under `needs_database::` and are ignored unless they are
//! asked for; `tests/conn_live/main.rs` says how they find the server.

mod support;

mod needs_database {
    use std::sync::Arc;

    use ryo_pg::api::{
        Access, Begin, DbError, ErrorKind, Failure, Flight, FlightReply, Isolation, Statement,
        TxStatus,
    };
    use ryo_pg::conn::{Conn, Plan, Plans, StatementName};
    use ryo_pg::error::Cause;

    use crate::support::{Place, add, failure, flight, open, process, run, until, value, version};

    const fn begin(isolation: Isolation) -> Begin {
        Begin::new(isolation, Access::ReadWrite)
    }

    /// The error of a statement that must fail by itself, with this code.
    async fn refused(conn: &mut Conn, sql: &str, code: &str) -> DbError {
        let failure = failure(conn, &flight(&[sql])).await;
        assert!(!failure.is_in_doubt(), "{sql}: {failure:?}");
        let error = failure.into_error();
        let found = error.code().map(|code| code.as_str().to_owned());
        assert_eq!(found.as_deref(), Some(code), "{sql}: {error:?}");
        assert_eq!(conn.status(), TxStatus::Idle, "{sql}");
        error
    }

    async fn causes(conn: &mut Conn, cause: Cause<'_>, code: &str, statements: &[&str]) {
        for sql in statements {
            let error = refused(conn, sql, code).await;
            assert_eq!(Cause::of(&error), cause, "{sql}");
        }
    }

    // ── Retried ─────────────────────────────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_row_that_another_has_changed_is_a_serialization_failure() {
        let place = Place::new("err_ser").await;
        let (mut one, mut other) = (place.open().await, place.open().await);
        run(
            &mut one,
            &["CREATE TABLE t (n bigint)", "INSERT INTO t VALUES (1)"],
        )
        .await;
        let mut reads = Flight::new();
        reads.begin(begin(Isolation::RepeatableRead)).unwrap();
        add(&mut reads, "SELECT n FROM t");
        assert!(one.run(&reads).await.is_ok());
        run(&mut other, &["UPDATE t SET n = 2"]).await;

        let failure = failure(&mut one, &flight(&["SELECT 1", "UPDATE t SET n = 3"])).await;
        assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
        assert_eq!(Cause::of(failure.error()), Cause::Serialization);
        assert!(failure.kind().is_retryable());
        assert_eq!(one.status(), TxStatus::Failed);
        drop(one);
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn two_that_read_what_the_other_writes_fail_at_the_commit() {
        let place = Place::new("err_commit").await;
        let (mut one, mut other) = (place.open().await, place.open().await);
        run(&mut one, &["CREATE TABLE t (n bigint)"]).await;
        for conn in [&mut one, &mut other] {
            let mut work = Flight::new();
            work.begin(begin(Isolation::Serializable)).unwrap();
            add(&mut work, "SELECT count(*) FROM t");
            add(&mut work, "INSERT INTO t VALUES (1)");
            let reply = conn.run(&work).await;
            assert!(reply.is_ok(), "{reply:?}");
        }
        let mut commit = Flight::new();
        commit.commit().unwrap();
        assert!(one.run(&commit).await.committed());
        let failure = failure(&mut other, &commit).await;
        assert_eq!(Cause::of(failure.error()), Cause::Serialization);
        assert!(failure.kind().is_retryable());
        // The commit did not happen, and that is known.
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
        assert_eq!(
            value(&mut one, "SELECT count(*) FROM t").await.unwrap(),
            "1"
        );
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn one_of_two_that_wait_for_each_other_is_a_deadlock() {
        let place = Place::new("err_dead").await;
        let (mut one, mut other) = (place.open().await, place.open().await);
        let create = "CREATE TABLE t (id bigint, n bigint)";
        run(&mut one, &[create, "INSERT INTO t VALUES (1, 0), (2, 0)"]).await;
        let first = "UPDATE t SET n = 1 WHERE id = 1";
        let second = "UPDATE t SET n = 1 WHERE id = 2";
        for (conn, sql) in [(&mut one, first), (&mut other, second)] {
            let mut work = Flight::new();
            work.begin(begin(Isolation::ReadCommitted)).unwrap();
            add(&mut work, sql);
            assert!(conn.run(&work).await.is_ok());
        }
        // Whoever is chosen, the other one can go on.
        let end = |sql| {
            let mut work = flight(&[sql]);
            work.commit().unwrap();
            work
        };
        let (crossing, crossed) = (end(second), end(first));
        let (one, other) = tokio::join!(one.run(&crossing), other.run(&crossed));
        let (failed, done): (Vec<_>, Vec<_>) = [one, other]
            .into_iter()
            .partition(|reply| reply.failure().is_some());
        assert_eq!((failed.len(), done.len()), (1, 1));
        let failure = failed[0].failure().unwrap();
        assert_eq!(Cause::of(failure.error()), Cause::Deadlock);
        assert!(failure.kind().is_retryable() && done[0].committed());
        place.clear().await;
    }

    // ── Constraints ─────────────────────────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn the_same_key_again_names_the_constraint() {
        let place = Place::new("err_unique").await;
        let mut conn = place.open().await;
        run(
            &mut conn,
            &[
                "CREATE TABLE t (id bigint PRIMARY KEY, email text, a int, b int,
                    CONSTRAINT t_email_key UNIQUE (email), CONSTRAINT t_a_b_key UNIQUE (a, b))",
                "CREATE UNIQUE INDEX t_lower ON t (lower(email))",
                "INSERT INTO t VALUES (1, 'a', 1, 1)",
            ],
        )
        .await;
        for (sql, constraint) in [
            ("INSERT INTO t VALUES (1, 'b', 2, 2)", "t_pkey"),
            ("INSERT INTO t VALUES (2, 'a', 2, 2)", "t_email_key"),
            ("INSERT INTO t VALUES (2, 'b', 1, 1)", "t_a_b_key"),
            // An index that belongs to no constraint.
            ("INSERT INTO t VALUES (2, 'A', 2, 2)", "t_lower"),
        ] {
            let error = refused(&mut conn, sql, "23505").await;
            let expected = Cause::Unique {
                schema: Some(&place.schema),
                table: Some("t"),
                constraint: Some(constraint),
            };
            assert_eq!(Cause::of(&error), expected);
            // The values of the row are in the detail, and in none of the names.
            assert!(error.detail().unwrap().contains(")=("), "{error:?}");
        }
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_foreign_key_names_the_table_that_has_it_in_both_directions() {
        let place = Place::new("err_fk").await;
        let mut conn = place.open().await;
        run(
            &mut conn,
            &[
                "CREATE TABLE author (id bigint PRIMARY KEY,
                    mentor bigint CONSTRAINT author_mentor REFERENCES author)",
                "CREATE TABLE post (author bigint CONSTRAINT post_author REFERENCES author)",
                "CREATE TABLE note (author bigint CONSTRAINT note_author
                    REFERENCES author ON DELETE RESTRICT)",
                "INSERT INTO author VALUES (1, NULL), (2, 1), (3, NULL), (4, NULL)",
                "INSERT INTO post VALUES (3)",
                "INSERT INTO note VALUES (4)",
            ],
        )
        .await;
        // `RESTRICT` has a code of its own from version 18 on.
        let restricted = match version(&mut conn).await {
            ..18 => "23503",
            _ => "23001",
        };
        for (sql, code, table, constraint) in [
            (
                "INSERT INTO post VALUES (9)",
                "23503",
                "post",
                "post_author",
            ),
            (
                "DELETE FROM author WHERE id = 3",
                "23503",
                "post",
                "post_author",
            ),
            // A table that refers to itself.
            (
                "INSERT INTO author VALUES (5, 9)",
                "23503",
                "author",
                "author_mentor",
            ),
            (
                "DELETE FROM author WHERE id = 1",
                "23503",
                "author",
                "author_mentor",
            ),
            (
                "DELETE FROM author WHERE id = 4",
                restricted,
                "note",
                "note_author",
            ),
        ] {
            let error = refused(&mut conn, sql, code).await;
            let expected = Cause::ForeignKey {
                schema: Some(&place.schema),
                table: Some(table),
                constraint: Some(constraint),
            };
            assert_eq!(Cause::of(&error), expected, "{sql}");
        }
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn checks_and_nulls_name_the_table_or_the_domain() {
        let place = Place::new("err_check").await;
        let mut conn = place.open().await;
        run(
            &mut conn,
            &[
                "CREATE DOMAIN positive AS bigint CONSTRAINT above_zero CHECK (VALUE > 0)",
                "CREATE DOMAIN present AS bigint NOT NULL",
                "CREATE TABLE t (n bigint NOT NULL CONSTRAINT t_small CHECK (n < 10),
                    p positive, q present DEFAULT 1)",
            ],
        )
        .await;
        let schema = Some(place.schema.as_str());
        let error = refused(&mut conn, "INSERT INTO t VALUES (10, 1)", "23514").await;
        let of_table = Cause::Check {
            schema,
            table: Some("t"),
            data_type: None,
            constraint: Some("t_small"),
        };
        assert_eq!(Cause::of(&error), of_table);
        for sql in [
            "INSERT INTO t VALUES (1, 0)",
            "SELECT (-1)::bigint::positive",
        ] {
            let error = refused(&mut conn, sql, "23514").await;
            let of_domain = Cause::Check {
                schema,
                table: None,
                data_type: Some("positive"),
                constraint: Some("above_zero"),
            };
            assert_eq!(Cause::of(&error), of_domain, "{sql}");
        }
        let error = refused(&mut conn, "INSERT INTO t VALUES (NULL, 1)", "23502").await;
        let of_table = Cause::NotNull {
            schema,
            table: Some("t"),
            column: Some("n"),
            data_type: None,
        };
        assert_eq!(Cause::of(&error), of_table);
        for sql in [
            "INSERT INTO t VALUES (1, 1, NULL)",
            "SELECT NULL::bigint::present",
        ] {
            let error = refused(&mut conn, sql, "23502").await;
            let of_domain = Cause::NotNull {
                schema,
                table: None,
                column: None,
                data_type: Some("present"),
            };
            assert_eq!(Cause::of(&error), of_domain, "{sql}");
        }
        place.clear().await;
    }

    /// `RAISE` uses the codes of the server's own errors and names nothing. The
    /// only way to 23001 before version 18.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_code_raised_by_hand_comes_without_names() {
        let mut conn = open().await;
        let (schema, table, column) = (None, None, None);
        let (data_type, constraint) = (None, None);
        let foreign_key = Cause::ForeignKey {
            schema,
            table,
            constraint,
        };
        let unique = Cause::Unique {
            schema,
            table,
            constraint,
        };
        let check = Cause::Check {
            schema,
            table,
            data_type,
            constraint,
        };
        let not_null = Cause::NotNull {
            schema,
            table,
            column,
            data_type,
        };
        for (code, cause) in [
            ("23001", foreign_key),
            ("23503", foreign_key),
            ("23505", unique),
            ("23514", check),
            ("23502", not_null),
            ("40001", Cause::Serialization),
            ("40P01", Cause::Deadlock),
            ("25006", Cause::ReadOnly),
        ] {
            let sql = format!("DO $$ BEGIN RAISE 'no' USING ERRCODE = '{code}'; END $$");
            causes(&mut conn, cause, code, &[&sql]).await;
        }
        let sql = "DO $$ BEGIN RAISE 'no' USING ERRCODE = '23001', CONSTRAINT = 'k'; END $$";
        let error = refused(&mut conn, sql, "23001").await;
        let expected = Cause::ForeignKey {
            schema,
            table,
            constraint: Some("k"),
        };
        assert_eq!(
            (Cause::of(&error), error.kind()),
            (expected, ErrorKind::Other)
        );
    }

    // ── Faults ──────────────────────────────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn arithmetic_out_of_range_and_division_by_zero() {
        let mut conn = open().await;
        let numbers = [
            "SELECT 9223372036854775807::bigint + 1",
            "SELECT (-9223372036854775808)::bigint / -1",
            "SELECT 32767::smallint + 1::smallint",
            "SELECT 1e308::float8 * 10",
            "SELECT 1e200::float8::real",
            "SELECT 12345::numeric(3)",
            // Text that names a number beyond the type.
            "SELECT '9223372036854775808'::bigint",
        ];
        causes(&mut conn, Cause::OutOfRange, "22003", &numbers).await;
        let times = [
            "SELECT timestamptz '294276-12-31 23:59:59+00' + interval '1 day'",
            "SELECT date '5874897-12-31' + 1",
            "SELECT '2026-13-01'::date",
        ];
        causes(&mut conn, Cause::OutOfRange, "22008", &times).await;
        let divisions = [
            "SELECT 1 / 0",
            "SELECT 1 % 0",
            "SELECT 1::float8 / 0::float8",
            "SELECT 1.5 / 0",
            "SELECT 1.5 % 0",
        ];
        causes(&mut conn, Cause::DivisionByZero, "22012", &divisions).await;
    }

    // ── The transaction and the session ─────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_write_in_a_transaction_that_only_reads() {
        let place = Place::new("err_ro").await;
        let mut conn = place.open().await;
        run(&mut conn, &["CREATE TABLE t (n bigint)"]).await;
        let mut work = Flight::new();
        work.begin(Begin::new(Isolation::ReadCommitted, Access::ReadOnly))
            .unwrap();
        add(&mut work, "INSERT INTO t VALUES (1)");
        work.commit().unwrap();
        let failure = failure(&mut conn, &work).await;
        assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
        assert_eq!(Cause::of(failure.error()), Cause::ReadOnly);
        drop(conn);
        place.clear().await;
    }

    /// Nothing says who asked: the server by its setting, or another session.
    /// (`cancel_live` has the request of this client.)
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_statement_that_was_stopped() {
        let mut conn = open().await;
        run(&mut conn, &["SET statement_timeout = 50"]).await;
        causes(
            &mut conn,
            Cause::Cancelled,
            "57014",
            &["SELECT pg_sleep(60)"],
        )
        .await;
        run(&mut conn, &["RESET statement_timeout"]).await;

        let failure = while_it_sleeps(&mut conn, "pg_cancel_backend").await;
        assert_eq!(failure.error().code().unwrap().as_str(), "57014");
        assert_eq!(Cause::of(failure.error()), Cause::Cancelled);
        assert_eq!(value(&mut conn, "7").await.unwrap(), "7");
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_session_that_was_ended() {
        let mut conn = open().await;
        let failure = while_it_sleeps(&mut conn, "pg_terminate_backend").await;
        assert_eq!(failure.error().code().unwrap().as_str(), "57P01");
        assert_eq!(Cause::of(failure.error()), Cause::ConnectionLost);
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        // And from then on without a code of the server's.
        let failure = crate::support::failure(&mut conn, &flight(&["SELECT 1"])).await;
        assert_eq!(Cause::of(failure.error()), Cause::ConnectionLost);
    }

    /// What becomes of a statement when another session calls `function` with
    /// the process of `conn`.
    async fn while_it_sleeps(conn: &mut Conn, function: &str) -> Failure {
        let mut admin = open().await;
        let process = process(conn);
        let sleep = flight(&["SELECT pg_sleep(60)"]);
        let stop = async {
            let sleeps = format!(
                "SELECT wait_event = 'PgSleep' FROM pg_stat_activity WHERE pid = {process}"
            );
            until(&mut admin, &sleeps).await;
            let done = value(&mut admin, &format!("{function}({process})")).await;
            assert_eq!(done.unwrap(), "true");
        };
        let (failure, ()) = tokio::join!(failure(conn, &sleep), stop);
        failure
    }

    // ── The rest ────────────────────────────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn what_has_no_cause_of_its_own() {
        let place = Place::new("err_other").await;
        let mut conn = place.open().await;
        run(
            &mut conn,
            &[
                "CREATE TABLE t (r int4range, EXCLUDE USING gist (r WITH &&))",
                "INSERT INTO t VALUES ('[1,5)')",
            ],
        )
        .await;
        for (code, sql) in [
            ("23P01", "INSERT INTO t VALUES ('[4,6)')"),
            ("21000", "SELECT (SELECT n FROM generate_series(1, 2) AS n)"),
            ("22P02", "SELECT 'x'::bigint"),
            ("22007", "SELECT 'x'::date"),
            ("42P01", "SELECT 1 FROM nowhere"),
            ("P0001", "DO $$ BEGIN RAISE 'no'; END $$"),
        ] {
            causes(&mut conn, Cause::Other, code, &[sql]).await;
        }
        // The message quotes the text that does not convert, so it is no more
        // for a log than the detail is.
        run(
            &mut conn,
            &["CREATE TABLE texts AS SELECT 'secret' AS text"],
        )
        .await;
        let error = refused(&mut conn, "SELECT text::bigint FROM texts", "22P02").await;
        assert_eq!(error.detail(), None);
        assert!(error.message().contains("secret"), "{error}");

        let mut other = place.open().await;
        let mut lock = Flight::new();
        lock.begin(begin(Isolation::ReadCommitted)).unwrap();
        add(&mut lock, "LOCK TABLE t");
        assert!(other.run(&lock).await.is_ok());
        run(&mut conn, &["SET lock_timeout = 50"]).await;
        causes(
            &mut conn,
            Cause::Other,
            "55P03",
            &["SELECT count(*) FROM t"],
        )
        .await;
        drop(other);
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_transaction_with_a_failed_step_does_nothing_more() {
        let mut conn = open().await;
        let mut work = Flight::new();
        work.begin(begin(Isolation::ReadCommitted)).unwrap();
        add(&mut work, "SELECT 1 / 0");
        let first = failure(&mut conn, &work).await;
        assert_eq!(Cause::of(first.error()), Cause::DivisionByZero);
        let after = failure(&mut conn, &flight(&["SELECT 1"])).await;
        assert_eq!(after.error().code().unwrap().as_str(), "25P02");
        assert_eq!(Cause::of(after.error()), Cause::Other);
        // The server takes the commit and answers with a rollback.
        let mut commit = Flight::new();
        commit.commit().unwrap();
        let failure = failure(&mut conn, &commit).await;
        assert_eq!(*failure.error(), FlightReply::commit_rolled_back());
        assert_eq!(Cause::of(failure.error()), Cause::Other);
        assert_eq!(conn.status(), TxStatus::Idle);
    }

    /// The two errors that say that a prepared statement is of no more use.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_prepared_statement_that_is_stale_or_gone() {
        struct Fixed(Plan);
        impl Plans for Fixed {
            fn plan(&mut self, _: &Arc<Statement>) -> Plan {
                self.0.clone()
            }
        }
        async fn with(conn: &mut Conn, plan: Plan, sql: &str) -> FlightReply {
            let mut pending = conn.send(flight(&[sql]), &mut Fixed(plan));
            conn.reply(&mut pending).await
        }
        let place = Place::new("err_stale").await;
        let mut conn = place.open().await;
        run(&mut conn, &["CREATE TABLE t (n bigint)"]).await;
        let (name, sql) = (StatementName(0), "SELECT * FROM t");
        let reply = with(&mut conn, Plan::prepare(name), sql).await;
        assert!(reply.is_ok(), "{reply:?}");
        run(&mut conn, &["ALTER TABLE t ADD COLUMN m text"]).await;
        for (change, code) in [(None, "0A000"), (Some("DEALLOCATE ALL"), "26000")] {
            if let Some(change) = change {
                run(&mut conn, &[change]).await;
            }
            let reply = with(&mut conn, Plan::prepared(name, None), sql).await;
            let error = reply.failure().unwrap().error();
            assert_eq!(error.code().unwrap().as_str(), code, "{error:?}");
            assert_eq!(Cause::of(error), Cause::Other);
        }
        place.clear().await;
    }
}
