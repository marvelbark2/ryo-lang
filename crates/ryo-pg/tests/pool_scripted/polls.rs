//! Every future of the pool, dropped at each of its polls: the next who asks
//! is served, and nothing is left open or waited for.

use std::pin::pin;
use std::task::Poll;

use ryo_pg::api::{Database, Deadline, Failure, Lease, SingleStatement, TxStatus};
use ryo_pg::pool::Pool;

use crate::storm::{numbered, play};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// Polls a future so many times, whenever it is woken, and drops it: right
/// away, before anything it has begun can go on, or when it would be polled
/// once more. Whether it was done by then.
async fn polled<F: Future>(times: usize, right_away: bool, future: F) -> bool {
    let mut future = pin!(future);
    let mut left = times;
    std::future::poll_fn(|cx| {
        if left == 0 {
            return Poll::Ready(false);
        }
        left -= 1;
        match future.as_mut().poll(cx) {
            Poll::Ready(_) => Poll::Ready(true),
            Poll::Pending if left == 0 && right_away => Poll::Ready(false),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// A shared statement that is answered with its number.
async fn ask(db: &WorkerDb, number: i64) -> Result<(), Failure> {
    let (text, params) = numbered("LANE", number);
    let single = SingleStatement::new(&text, &params).unwrap();
    let result = db.run_shared(&single, in_ms(10_000)).await?;
    let value = result.rows().row(0).unwrap().get(0).unwrap();
    assert_eq!(value, number.to_be_bytes());
    Ok(())
}

/// Runs `work` on a pool of one connection, which is not open yet or is, and
/// drops it after its first poll, after its second and so on, until it is
/// done. Whoever asks next is served or refused, and the
/// end of the pool finds nothing left.
async fn at_every_poll(works: bool, work: impl AsyncFn(&Pool, &WorkerDb)) {
    on_worker(async {
        for (warm, right_away) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut times = 1;
            loop {
                let (pool, playing) = play(1, patient(), false);
                let db = pool.worker();
                if warm {
                    ask(&db, 1).await.unwrap();
                }
                let done = polled(times, right_away, work(&pool, &db)).await;
                assert_eq!(ask(&db, 2).await.is_ok(), works, "after {times} polls");
                assert_eq!(db.lease(in_ms(10_000)).await.is_ok(), works);
                drop(db);
                let closing = tokio::task::spawn_blocking(move || playing.finish(&pool));
                soon(closing).await.unwrap();
                if done {
                    break;
                }
                times += 1;
            }
            assert!((2..100).contains(&times), "{times} polls");
        }
    })
    .await;
}

#[tokio::test]
async fn a_check() {
    at_every_poll(true, async |pool, _| {
        assert!(pool.check(NONE).await.unwrap().missing().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_shared_statement_and_a_description() {
    at_every_poll(true, async |_, db| {
        ask(db, 3).await.unwrap();
        db.describe(&statement("DESCRIBED"), NONE).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_lease_with_a_transaction() {
    at_every_poll(true, async |_, db| {
        let mut lease = db.lease(NONE).await.unwrap();
        for last in [begin(&[]), rollback()] {
            let mut flight = last;
            if lease.status() == TxStatus::Idle {
                let (text, params) = numbered("LEASED", 4);
                flight.execute(&text, &params).unwrap();
            }
            assert!(lease.send(&flight, NONE).await.is_ok());
        }
    })
    .await;
}

#[tokio::test]
async fn the_end_of_the_pool() {
    at_every_poll(false, async |pool, _| pool.close(NONE).await).await;
}
