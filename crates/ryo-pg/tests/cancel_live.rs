//! What becomes of a statement that is cancelled.
//!
//! The tests live under `needs_database::` and are ignored unless they are
//! asked for; `tests/conn_live/main.rs` says how they find the server.

#[path = "error_live/support.rs"]
#[allow(dead_code)]
mod support;

mod needs_database {
    use std::time::{Duration, Instant};

    use ryo_pg::api::{Access, Begin, Failure, Flight, Isolation, TxStatus};
    use ryo_pg::cancel::Canceller;
    use ryo_pg::conn::{Conn, Unprepared};
    use ryo_pg::error::Cause;

    use crate::support::{Place, add, connector, flight, open, process, run, soon, until, value};

    const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

    /// Runs `flight`, and cancels it once the server sleeps in it.
    async fn cancelled(conn: &mut Conn, flight: &Flight) -> Failure {
        let canceller = Canceller::of(&connector(), conn).unwrap();
        let sleeps = format!(
            "SELECT wait_event = 'PgSleep' FROM pg_stat_activity WHERE pid = {}",
            process(conn)
        );
        let mut other = open().await;
        let request = async {
            until(&mut other, &sleeps).await;
            canceller.request(soon()).await.unwrap();
        };
        let begun = Instant::now();
        let (reply, ()) = tokio::join!(conn.run(flight), request);
        assert!(begun.elapsed() < Duration::from_secs(20));
        reply.into_result().expect_err("the flight was cancelled")
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_statement_stops_and_the_steps_after_it_are_skipped() {
        let place = Place::new("cancel").await;
        let mut conn = place.open().await;
        run(&mut conn, &["CREATE TABLE t (n bigint)"]).await;
        let work = flight(&[
            "SELECT 1",
            "SELECT pg_sleep(60)",
            "INSERT INTO t VALUES (1)",
        ]);
        let failure = cancelled(&mut conn, &work).await;
        assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
        assert_eq!(failure.error().code().unwrap().as_str(), "57014");
        assert_eq!(Cause::of(failure.error()), Cause::Cancelled);
        // The connection is as good as before.
        assert_eq!(conn.status(), TxStatus::Idle);
        assert_eq!(
            value(&mut conn, "SELECT count(*) FROM t").await.unwrap(),
            "0"
        );
        place.clear().await;
    }

    /// A trigger that waits for the commit runs in it, and can be stopped in it.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_commit_can_be_stopped_and_then_nothing_is_stored() {
        let place = Place::new("cancel_commit").await;
        let mut conn = place.open().await;
        run(
            &mut conn,
            &[
                "CREATE TABLE t (n bigint)",
                "CREATE FUNCTION waits() RETURNS trigger LANGUAGE plpgsql
                    AS $$ BEGIN PERFORM pg_sleep(60); RETURN new; END $$",
                "CREATE CONSTRAINT TRIGGER late AFTER INSERT ON t
                    DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION waits()",
            ],
        )
        .await;
        let mut work = Flight::new();
        work.begin(READ_COMMITTED).unwrap();
        add(&mut work, "INSERT INTO t VALUES (1)");
        work.commit().unwrap();
        let failure = cancelled(&mut conn, &work).await;
        assert_eq!(Some(failure.step()), work.commit_step());
        assert_eq!(Cause::of(failure.error()), Cause::Cancelled);
        assert!(!failure.is_in_doubt(), "{failure:?}");
        assert_eq!(conn.status(), TxStatus::Idle);
        assert_eq!(
            value(&mut conn, "SELECT count(*) FROM t").await.unwrap(),
            "0"
        );
        place.clear().await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_request_to_an_idle_session_does_nothing() {
        let mut conn = open().await;
        let canceller = Canceller::of(&connector(), &conn).unwrap();
        for number in 0..20 {
            canceller.request(soon()).await.unwrap();
            assert_eq!(
                value(&mut conn, &number.to_string()).await.unwrap(),
                number.to_string()
            );
        }
        // Nor does one for a session that is over.
        conn.close().await;
        canceller.request(soon()).await.unwrap();
    }

    /// Requests that arrive when the statement ends. Each sleep is a little
    /// longer after a statement that was faster and a little shorter after one
    /// that was not, so the race stays close whatever the machine is. The
    /// statement after it is sent once the request has returned, and is never
    /// hit.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_request_that_races_with_the_end_hits_this_statement_or_none() {
        const RACES: usize = 300;
        let mut conn = open().await;
        let canceller = Canceller::of(&connector(), &conn).unwrap();
        let (mut stopped, mut faster) = (0, 0);
        let mut sleep = 1_000_i64;
        for race in 0..RACES {
            let sql = format!("SELECT {race}::text FROM pg_sleep({sleep} / 1e6)");
            let mut pending = conn.send(flight(&[&sql]), &mut Unprepared);
            let (reply, request) =
                tokio::join!(conn.reply(&mut pending), canceller.request(soon()));
            request.unwrap();
            match reply.into_result() {
                Ok(results) => {
                    let row = results[0].rows().row(0).unwrap();
                    assert_eq!(row.get(0), Some(race.to_string().as_bytes()));
                    faster += 1;
                    sleep += 100;
                }
                Err(failure) => {
                    assert_eq!(
                        failure.error().code().unwrap().as_str(),
                        "57014",
                        "{failure:?}"
                    );
                    stopped += 1;
                    sleep = (sleep - 100).max(0);
                }
            }
            // Long enough for a request that is late to hit it.
            let next = format!("SELECT {race} FROM pg_sleep(0.0005)");
            assert_eq!(value(&mut conn, &next).await.unwrap(), race.to_string());
        }
        println!("{RACES} races: {stopped} stopped, {faster} faster than the request");
        assert_eq!(stopped + faster, RACES);
        assert!(
            stopped > 0 && faster > 0,
            "no race: {stopped} stopped, {faster} faster"
        );
    }
}
