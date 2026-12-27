//! Turns that stop at any moment, on more workers than there are
//! connections, while an administrator ends sessions. Whoever has an answer
//! has their own; what was said to be stored is, once; and no connection is
//! lost out of the books.

use ryo_pg::api::{AcquireError, Database, ErrorKind};
use ryo_pg::pool::Limits;

use super::crossing::worker;
use crate::*;

const WORKERS: u64 = 4;
const CLIENTS: u64 = 12;
const ROUNDS: u64 = 60;

/// A sequence of numbers that look random, the same in each run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// What the clients know of what they have stored.
#[derive(Default)]
struct Told {
    /// Said to be stored.
    stored: Vec<i64>,
    /// Said not to be.
    not_stored: Vec<i64>,
}

async fn client(db: WorkerDb, table: String, seed: u64) -> Told {
    let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut told = Told::default();
    for round in 0..ROUNDS {
        let id = i64::try_from(seed * 1_000 + round).unwrap();
        // Mostly long enough, and sometimes over before it begins.
        let deadline = match dice.below(4) {
            0 => in_ms(dice.below(4)),
            _ => soon(),
        };
        // And the turn is cancelled at some moment, now and then.
        let patience = match dice.below(4) {
            0 => Duration::from_micros(dice.below(3_000)),
            _ => Duration::from_secs(60),
        };
        match dice.below(3) {
            0 => {
                let read = single("SELECT $1::int8", &[id]);
                let run = db.run_shared(&read, deadline);
                if let Ok(result) = tokio::time::timeout(patience, run).await {
                    match result {
                        Ok(result) => assert_eq!(int8(result.rows()), id),
                        Err(failure) => assert!(
                            matches!(
                                failure.kind(),
                                ErrorKind::Cancelled | ErrorKind::ConnectionLost
                            ),
                            "{failure:?}"
                        ),
                    }
                }
            }
            1 => {
                let insert = single(&format!("INSERT INTO {table} VALUES ($1)"), &[id]);
                let run = db.run_shared(&insert, deadline);
                match tokio::time::timeout(patience, run).await {
                    Ok(Ok(_)) => told.stored.push(id),
                    Ok(Err(failure)) if !failure.is_in_doubt() => told.not_stored.push(id),
                    _ => {}
                }
            }
            _ => {
                let keep = dice.below(2) == 0;
                let turn = transaction(&db, &table, id, deadline, keep);
                match tokio::time::timeout(patience, turn).await {
                    Ok(Some(true)) => told.stored.push(id),
                    Ok(Some(false)) => told.not_stored.push(id),
                    _ => {}
                }
            }
        }
    }
    told
}

/// Stores `id` in a transaction of three flights. Whether it is stored, if
/// that is known.
async fn transaction(
    db: &WorkerDb,
    table: &str,
    id: i64,
    deadline: Deadline,
    keep: bool,
) -> Option<bool> {
    let mut lease = match db.lease(deadline).await {
        Ok(lease) => lease,
        Err(AcquireError::DeadlinePassed) => return Some(false),
        // The victim may be a connection that is still being opened.
        Err(AcquireError::Failed(error)) if error.kind() == ErrorKind::ConnectionLost => {
            return Some(false);
        }
        Err(other) => panic!("{other:?}"),
    };
    let (insert, params) = bigints(&format!("INSERT INTO {table} VALUES ($1)"), &[id]);
    let (read, own) = bigints("SELECT $1::int8", &[id]);
    let mut first = Flight::new();
    first.begin(READ_COMMITTED).unwrap();
    first.execute(&insert, &params).unwrap();
    let mut second = Flight::new();
    second.execute(&read, &own).unwrap();
    for flight in [first, second] {
        let reply = lease.send(&flight, deadline).await;
        if !reply.is_ok() {
            // Without its commit nothing of it is stored.
            return Some(false);
        }
        if let [result] = reply.results()
            && result.rows().row(0).is_some()
        {
            assert_eq!(int8(result.rows()), id);
        }
    }
    let reply = lease.send(&commit(), deadline).await;
    if keep {
        lease.keep_session();
    }
    match (reply.committed(), reply.commit_in_doubt()) {
        (true, _) => Some(true),
        (_, true) => None,
        _ => Some(false),
    }
}

#[test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
fn turns_that_stop_at_any_moment() {
    let name = unique("ryo_chaos");
    let table = unique("chaos");
    let pool = named_pool(&name, 3, Limits::default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut admin = runtime.block_on(async {
        let mut admin = Admin::new().await;
        admin.run(&format!("CREATE TABLE {table} (id int8)")).await;
        admin
    });
    let (tell, told) = std::sync::mpsc::channel();
    let all_done = Arc::new(std::sync::Barrier::new(WORKERS as usize));
    let workers: Vec<_> = (0..WORKERS)
        .map(|number| {
            let (pool, table, tell) = (pool.clone(), table.clone(), tell.clone());
            let all_done = Arc::clone(&all_done);
            worker(move || async move {
                let db = pool.worker();
                // One that certainly runs when its turn goes. (Unless its
                // session is ended just then.)
                while pool.stats().cancel_requests == 0 {
                    let mut lease = db.lease(soon()).await.unwrap();
                    let long = flight(&["SELECT pg_sleep(600)::text"]);
                    let sent = lease.send(&long, Deadline::NONE);
                    let _ = tokio::time::timeout(Duration::from_millis(5), sent).await;
                    drop(lease);
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let mut clients = tokio::task::JoinSet::new();
                for index in 0..CLIENTS {
                    let seed = number * CLIENTS + index + 1;
                    clients.spawn_local(client(db.clone(), table.clone(), seed));
                }
                while let Some(told) = clients.join_next().await {
                    tell.send(told.unwrap()).unwrap();
                }
                // What was left behind is read and made ready by the worker
                // that had it; others may still need its runtime.
                until("everything is free", || {
                    let stats = pool.stats();
                    (stats.free, stats.waiting, stats.opening) == (stats.open, 0, 0)
                })
                .await;
                all_done.wait();
            })
        })
        .collect();
    drop(tell);

    let (mut stored, mut not_stored) = (Vec::new(), Vec::new());
    runtime.block_on(async {
        let victim = format!(
            "SELECT count(pg_terminate_backend(pid)) FROM (SELECT pid FROM pg_stat_activity \
             WHERE application_name = '{name}' LIMIT 1) AS one"
        );
        loop {
            match told.try_recv() {
                Ok(told) => {
                    stored.extend(told.stored);
                    not_stored.extend(told.not_stored);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    admin.number(&victim).await;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
    });
    for worker in workers {
        worker.join().unwrap();
    }
    let stats = pool.stats();
    assert_eq!((stats.overtakings, stats.waiting, stats.leased), (0, 0, 0));
    assert_eq!((stats.lanes, stats.readying, stats.opening), (0, 0, 0));
    let of = |ids: &[i64]| {
        format!(
            "'{{{}}}'",
            ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
        )
    };
    runtime.block_on(async {
        // A statement whose client is gone may still be at work.
        while admin.sessions(&name).await != 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let twice = format!("SELECT count(*) - count(DISTINCT id) FROM {table}");
        assert_eq!(admin.number(&twice).await, 0, "stored twice");
        let count = format!("SELECT count(*) FROM {table} WHERE id = ANY");
        let found = admin.number(&format!("{count} ({})", of(&stored))).await;
        assert_eq!(found, i64::try_from(stored.len()).unwrap(), "lost");
        let found = admin
            .number(&format!("{count} ({})", of(&not_stored)))
            .await;
        assert_eq!(found, 0, "stored, and said not to be");
        admin.run(&format!("DROP TABLE {table}")).await;
    });
    // It was no idle talk.
    assert!(
        stored.len() > 100 && stats.lost > 0 && stats.cancel_requests > 0,
        "{stats:?}"
    );
}
