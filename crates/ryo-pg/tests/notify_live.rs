//! Notifications through a real server: what a sender can rely on, and a
//! listening connection that is killed.
//!
//! The tests live under `needs_database::` and are ignored unless they are
//! asked for; `tests/conn_live/main.rs` says how they find the server.

#[path = "error_live/support.rs"]
#[allow(dead_code)]
mod support;

mod needs_database {
    use std::sync::Arc;
    use std::time::Duration;

    use ryo_pg::api::{
        Access, Begin, Flight, FlightError, Isolation, MAX_IDENTIFIER_LEN, MAX_NOTIFY_PAYLOAD,
        Params, SavepointId, Statement,
    };
    use ryo_pg::conn::Conn;
    use ryo_pg::notify::{Event, Listener, Options, Status, Subscription};
    use ryo_pg::types::{Int8, Text, push};

    use crate::support::{Place, add, connector, failure, open, process, run, unique, value};

    const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

    /// Runs `test` beside a listener.
    async fn beside<T>(options: Options, test: impl AsyncFnOnce(&Listener) -> T) -> T {
        let (listener, work) = Listener::new(connector(), options);
        tokio::select! {
            value = test(&listener) => value,
            () = work => panic!("the listener ended by itself"),
            () = tokio::time::sleep(Duration::from_secs(50)) => panic!("an event did not come"),
        }
    }

    async fn subscribed(listener: &Listener, channel: &str) -> Subscription {
        let mut subscription = listener.subscribe(channel).unwrap();
        assert_eq!(subscription.next().await, Some(Event::Listening));
        subscription
    }

    /// The payload of the next event, which must be a notification of `sender`.
    async fn payload(subscription: &mut Subscription, sender: i32) -> Arc<str> {
        match subscription.next().await {
            Some(Event::Notification {
                payload,
                process_id,
            }) => {
                assert_eq!(process_id, sender);
                payload
            }
            other => panic!("{other:?}"),
        }
    }

    /// A transaction that sends `payloads`.
    fn sends(channel: &str, payloads: &[&str]) -> Flight {
        let mut flight = Flight::new();
        flight.begin(READ_COMMITTED).unwrap();
        for payload in payloads {
            flight.notify(channel, payload).unwrap();
        }
        flight.commit().unwrap();
        flight
    }

    async fn done(conn: &mut Conn, flight: &Flight) {
        let reply = conn.run(flight).await;
        assert!(reply.is_ok(), "{reply:?}");
    }

    // ── What a sender can rely on ───────────────────────────────────────────

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_notification_goes_out_with_the_commit_and_never_without() {
        let mut conn = open().await;
        let (sender, channel) = (process(&conn), unique("note_commit"));
        beside(Options::default(), async |listener| {
            let mut heard = subscribed(listener, &channel).await;
            // Rolled back, whole.
            let mut flight = Flight::new();
            flight.begin(READ_COMMITTED).unwrap();
            flight.notify(&channel, "rolled back").unwrap();
            flight.rollback().unwrap();
            done(&mut conn, &flight).await;
            // Failed after it.
            let mut flight = Flight::new();
            flight.begin(READ_COMMITTED).unwrap();
            flight.notify(&channel, "failed").unwrap();
            add(&mut flight, "SELECT 1 / 0");
            flight.commit().unwrap();
            failure(&mut conn, &flight).await;
            let mut flight = Flight::new();
            flight.rollback().unwrap();
            done(&mut conn, &flight).await;
            // Rolled back to a savepoint, and kept with one.
            let mut flight = Flight::new();
            flight.begin(READ_COMMITTED).unwrap();
            flight.notify(&channel, "1").unwrap();
            flight.savepoint(SavepointId(0)).unwrap();
            flight
                .notify(&channel, "rolled back to the savepoint")
                .unwrap();
            flight.rollback_to(SavepointId(0)).unwrap();
            flight.savepoint(SavepointId(1)).unwrap();
            flight.notify(&channel, "2").unwrap();
            flight.release(SavepointId(1)).unwrap();
            flight.commit().unwrap();
            done(&mut conn, &flight).await;
            // Not before the commit: another one is faster.
            let mut open_one = Flight::new();
            open_one.begin(READ_COMMITTED).unwrap();
            open_one.notify(&channel, "4").unwrap();
            done(&mut conn, &open_one).await;
            let mut other = open().await;
            done(&mut other, &sends(&channel, &["3"])).await;
            for (expected, sender) in [("1", sender), ("2", sender), ("3", process(&other))] {
                assert_eq!(&*payload(&mut heard, sender).await, expected);
            }
            let mut flight = Flight::new();
            flight.commit().unwrap();
            done(&mut conn, &flight).await;
            assert_eq!(&*payload(&mut heard, sender).await, "4");
            // Outside a transaction, with the flight.
            let mut flight = Flight::new();
            flight.notify(&channel, "5").unwrap();
            done(&mut conn, &flight).await;
            assert_eq!(&*payload(&mut heard, sender).await, "5");
        })
        .await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn the_same_twice_in_one_transaction_comes_once() {
        let mut conn = open().await;
        let (sender, channel) = (process(&conn), unique("note_twice"));
        beside(Options::default(), async |listener| {
            let mut heard = subscribed(listener, &channel).await;
            let mut other = subscribed(listener, &format!("{channel}_b")).await;
            let mut flight = sends(&channel, &["a", "b", "a", "a 2"]);
            done(&mut conn, &flight).await;
            done(&mut conn, &sends(&channel, &["a"])).await;
            done(&mut conn, &sends(&channel, &["a"])).await;
            for expected in ["a", "b", "a 2", "a", "a"] {
                assert_eq!(&*payload(&mut heard, sender).await, expected);
            }
            // Two channels are two things.
            flight.clear();
            flight.begin(READ_COMMITTED).unwrap();
            flight.notify(&channel, "x").unwrap();
            flight.notify(&format!("{channel}_b"), "x").unwrap();
            flight.commit().unwrap();
            done(&mut conn, &flight).await;
            for heard in [&mut heard, &mut other] {
                assert_eq!(&*payload(heard, sender).await, "x");
            }
        })
        .await;
    }

    /// Three sessions send at the same time, two listeners hear the same.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn every_listener_hears_the_commits_in_one_order() {
        const EACH: usize = 100;
        let channel = unique("note_order");
        let hears = async |listener: &Listener, ready: &tokio::sync::Barrier| {
            let mut heard = subscribed(listener, &channel).await;
            ready.wait().await;
            let mut events = Vec::new();
            while events.len() < 3 * 2 * EACH {
                events.push(heard.next().await.unwrap());
            }
            events
        };
        let sends_all = async |ready: &tokio::sync::Barrier| {
            let mut conn = open().await;
            ready.wait().await;
            for number in 0..EACH {
                let (one, two) = (format!("{number} a"), format!("{number} b"));
                done(&mut conn, &sends(&channel, &[&one, &two])).await;
            }
            process(&conn)
        };
        let ready = tokio::sync::Barrier::new(5);
        let (one, other, a, b, c) = tokio::join!(
            beside(Options::default(), async |listener| hears(listener, &ready)
                .await),
            beside(Options::default(), async |listener| hears(listener, &ready)
                .await),
            sends_all(&ready),
            sends_all(&ready),
            sends_all(&ready),
        );
        assert_eq!(one, other);
        // Of one sender in the order it sent them, and what one transaction
        // sent stands together.
        for pair in one.chunks(2) {
            let [
                Event::Notification {
                    payload: first,
                    process_id,
                },
                Event::Notification {
                    payload: second,
                    process_id: same,
                },
            ] = pair
            else {
                panic!("{pair:?}");
            };
            assert_eq!(process_id, same);
            assert_eq!(first.strip_suffix(" a"), second.strip_suffix(" b"));
        }
        for sender in [a, b, c] {
            let of_sender: Vec<&str> = one
                .iter()
                .filter_map(|event| match event {
                    Event::Notification {
                        payload,
                        process_id,
                    } if *process_id == sender => payload.strip_suffix(" a"),
                    _ => None,
                })
                .collect();
            let expected: Vec<String> = (0..EACH).map(|number| number.to_string()).collect();
            assert_eq!(of_sender, expected);
        }
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_payload_has_at_most_7999_bytes() {
        let mut conn = open().await;
        let (sender, channel) = (process(&conn), unique("note_long"));
        beside(Options::default(), async |listener| {
            let mut heard = subscribed(listener, &channel).await;
            // Bytes, not characters: `é` has two.
            let longest = "é".repeat(3_999) + "x";
            assert_eq!((longest.len(), MAX_NOTIFY_PAYLOAD), (7_999, 7_999));
            done(&mut conn, &sends(&channel, &["", &longest])).await;
            assert_eq!(&*payload(&mut heard, sender).await, "");
            assert_eq!(&*payload(&mut heard, sender).await, longest);

            let longer = longest + "x";
            let refused = Flight::new()
                .notify(&channel, &longer)
                .map(drop)
                .unwrap_err();
            assert_eq!(refused, FlightError::NotifyPayload { len: 8_000 });
            // The server draws the line at the same place.
            let mut params = Params::new();
            push::<Text>(&mut params, Some(&channel)).unwrap();
            push::<Text>(&mut params, Some(&longer)).unwrap();
            let types: Vec<_> = params.iter().map(|param| param.ty).collect();
            let statement = Statement::new("SELECT pg_notify($1, $2)", types).unwrap();
            let mut flight = Flight::new();
            flight.execute(&Arc::new(statement), &params).unwrap();
            let failure = failure(&mut conn, &flight).await;
            assert_eq!(failure.error().code().unwrap().as_str(), "22023");
        })
        .await;
    }

    /// The name that is sent to is the name that is listened on.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_name_is_the_same_on_both_sides() {
        let mut conn = open().await;
        let (sender, suffix) = (process(&conn), unique(""));
        let long = format!(
            "{:x<width$}{suffix}",
            "",
            width = MAX_IDENTIFIER_LEN - suffix.len()
        );
        let names = [
            format!("Upper{suffix}"),
            format!("upper{suffix}"),
            format!("a \"quoted\" ; -- one{suffix}"),
            format!("é$1'\\{suffix}"),
            long,
        ];
        beside(Options::default(), async |listener| {
            let mut all = Vec::new();
            for name in &names {
                all.push(subscribed(listener, name).await);
            }
            for name in &names {
                done(&mut conn, &sends(name, &[name])).await;
            }
            for (name, heard) in names.iter().zip(&mut all) {
                assert_eq!(*payload(heard, sender).await, **name);
            }
        })
        .await;
    }

    // ── The listening connection ────────────────────────────────────────────

    /// A session writes numbers into a table and sends each with its commit,
    /// while the listening connection is killed, over and over. There is one
    /// gap for each kill and no number is missing outside one. And what the
    /// table has when the gap is read joins up with what follows.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn a_killed_connection_is_one_gap_and_nothing_else_is_missing() {
        const KILLS: usize = 5;
        let place = Place::new("note_kill").await;
        let mut writer = place.open().await;
        run(&mut writer, &["CREATE TABLE numbers (n bigint)"]).await;
        let channel = place.schema.clone();
        let insert = Statement::new(
            "INSERT INTO numbers VALUES ($1)",
            [ryo_pg::api::TypeOid::INT8],
        );
        let insert = Arc::new(insert.unwrap());
        let writes = async {
            let mut number = 0_i64;
            loop {
                let mut params = Params::new();
                push::<Int8>(&mut params, Some(number)).unwrap();
                let mut flight = Flight::new();
                flight.begin(READ_COMMITTED).unwrap();
                flight.execute(&insert, &params).unwrap();
                flight.notify(&channel, &number.to_string()).unwrap();
                flight.commit().unwrap();
                done(&mut writer, &flight).await;
                number += 1;
            }
        };
        let mut options = Options::default();
        options.first_pause = Duration::from_millis(20);
        let reads = beside(options, async |listener| {
            let mut heard = subscribed(listener, &channel).await;
            let mut admin = place.open().await;
            let table = "SELECT coalesce(max(n), -1) FROM numbers";
            // The number that must come next, or one before it that the table
            // had already.
            let mut next = None;
            let (mut gaps, mut since) = (0, 0);
            while gaps < KILLS || since < 50 {
                match heard.next().await.unwrap() {
                    Event::Listening => panic!("a second beginning"),
                    Event::Gap => {
                        assert!(since >= 50, "a second gap for one loss");
                        assert_eq!(listener.status(), Status::Listening);
                        (gaps, since) = (gaps + 1, 0);
                        let seen = value(&mut admin, table).await.unwrap();
                        next = Some((0, seen.parse::<i64>().unwrap() + 1));
                    }
                    Event::Notification { payload, .. } => {
                        let number: i64 = payload.parse().unwrap();
                        if let Some((least, most)) = next {
                            assert!(
                                (least..=most).contains(&number),
                                "{number} is not in {next:?}"
                            );
                        }
                        next = Some((number + 1, number + 1));
                        since += 1;
                        if since == 50 && gaps < KILLS {
                            let kill = format!(
                                "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                                    WHERE query = 'LISTEN \"{channel}\"'"
                            );
                            assert_eq!(value(&mut admin, &kill).await.unwrap(), "1");
                        }
                    }
                }
            }
            gaps
        });
        let gaps = tokio::select! {
            () = writes => unreachable!("the writer does not end"),
            gaps = reads => gaps,
        };
        assert_eq!(gaps, KILLS);
        drop(writer);
        place.clear().await;
    }

    /// A real server answers a `Sync` that asks for a sign of life.
    #[tokio::test]
    #[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
    async fn silence_alone_is_no_loss() {
        let mut conn = open().await;
        let (sender, channel) = (process(&conn), unique("note_silence"));
        let mut options = Options::default();
        options.silence = Duration::from_millis(30);
        beside(options, async |listener| {
            let mut heard = subscribed(listener, &channel).await;
            for _ in 0..20 {
                let event = tokio::time::timeout(Duration::from_millis(20), heard.next()).await;
                assert!(event.is_err(), "{event:?}");
                assert_eq!(listener.status(), Status::Listening);
            }
            done(&mut conn, &sends(&channel, &["here"])).await;
            assert_eq!(&*payload(&mut heard, sender).await, "here");
        })
        .await;
    }
}
