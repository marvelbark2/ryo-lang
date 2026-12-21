//! The live case of `tests/contract.rs`: a turn's flights against a real
//! server, checked against what §19.1, §19.2 and the task entry of T-PG-01
//! require, then recorded and replayed in the fake. It runs over the
//! spike's connection loop (`tests/sp2/wire.rs`), the only implementation
//! of the contract so far; the expectations come from the specification,
//! not from that loop.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ryo_pg::api::fake::{FakeDatabase, Recorder};
use ryo_pg::api::*;

use crate::wire::{Wire, WireDatabase};
use crate::{config, read_int8, unique};

#[derive(Debug, PartialEq)]
enum Seen {
    Status(TxStatus),
    Flight(FlightReply),
    Shared(Result<StatementResult, Failure>),
}

fn soon() -> Deadline {
    Deadline::after(Instant::now(), Duration::from_secs(30))
}

fn row(id: i64, label: &[u8], data: Option<&[u8]>) -> Params {
    let mut p = Params::new();
    p.push(TypeOid::INT8, Some(&id.to_be_bytes()))
        .push(TypeOid::TEXT, Some(label))
        .push(TypeOid::BYTEA, data);
    p
}

/// A turn on table `t`, through any implementation of the contract.
async fn turn<D: Database>(db: &D, t: &str) -> Vec<Seen> {
    let insert = Arc::new(
        Statement::new(
            format!(
                "INSERT INTO {t} (id, label, data) VALUES ($1, $2, $3) RETURNING id, label, data"
            ),
            [TypeOid::INT8, TypeOid::TEXT, TypeOid::BYTEA],
        )
        .unwrap(),
    );
    let settings = Arc::new(
        Statement::new(
            "SELECT current_setting('transaction_isolation'), current_setting('transaction_read_only')",
            [TypeOid::INT8; 0],
        )
        .unwrap(),
    );
    let count =
        Arc::new(Statement::new(format!("SELECT count(*) FROM {t}"), [TypeOid::INT8; 0]).unwrap());
    let mut seen = Vec::new();

    // One flight: BEGIN, two INSERTs, a read of the transaction's settings,
    // an INSERT that breaks the primary key, then an INSERT and COMMIT that
    // the server must skip.
    let mut f = Flight::new();
    f.begin(Begin::new(Isolation::Serializable, Access::ReadWrite))
        .unwrap();
    f.execute(&insert, &row(1, b"", None)).unwrap();
    f.execute(&insert, &row(2, b"b", Some(b""))).unwrap();
    f.execute(&settings, &Params::new()).unwrap();
    f.execute(&insert, &row(1, b"dup", None)).unwrap();
    f.execute(&insert, &row(3, b"c", None)).unwrap();
    f.commit().unwrap();
    let mut undo = Flight::new();
    undo.rollback().unwrap();
    let mut lease = db.lease(soon()).await.unwrap();
    seen.push(Seen::Status(lease.status()));
    seen.push(Seen::Flight(lease.send(&f, soon()).await));
    seen.push(Seen::Status(lease.status()));
    seen.push(Seen::Flight(lease.send(&undo, Deadline::NONE).await));
    seen.push(Seen::Status(lease.status()));
    drop(lease);

    // A read-only transaction (the snapshot of a safe route, §19.2) refuses
    // a write. The lease is dropped with its transaction failed.
    let mut read_only = Flight::new();
    read_only
        .begin(Begin::new(Isolation::Serializable, Access::ReadOnly))
        .unwrap();
    read_only.execute(&settings, &Params::new()).unwrap();
    read_only.execute(&insert, &row(9, b"ro", None)).unwrap();
    let mut lease = db.lease(soon()).await.unwrap();
    seen.push(Seen::Flight(lease.send(&read_only, soon()).await));
    drop(lease);

    // The shared lane: one statement, no transaction (§19.2(4)).
    let shared = SingleStatement::new(&insert, &row(5, b"shared", None)).unwrap();
    seen.push(Seen::Shared(db.run_shared(&shared, soon()).await));

    // Counted from another connection, in the implicit transaction of a
    // flight without BEGIN.
    let mut probe = Flight::new();
    probe.execute(&count, &Params::new()).unwrap();
    let mut lease = db.lease(soon()).await.unwrap();
    seen.push(Seen::Flight(lease.send(&probe, soon()).await));
    seen.push(Seen::Status(lease.status()));
    drop(lease);
    seen
}

fn text(value: Option<&[u8]>) -> &str {
    std::str::from_utf8(value.expect("not NULL")).expect("UTF-8")
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn case_a_turn_against_the_server_keeps_the_contract_and_replays_in_the_fake() {
    let t = unique("case_turn");
    let mut admin = Wire::connect(&config()).await.unwrap();
    admin
        .simple(&format!(
            "CREATE TABLE {t} (id bigint PRIMARY KEY, label text NOT NULL, data bytea)"
        ))
        .await
        .unwrap();

    let recorder = Recorder::new(WireDatabase::new(config()));
    let live = turn(&recorder, &t).await;
    use StepOutcome::*;

    // A lease starts with no transaction.
    assert_eq!(live[0], Seen::Status(TxStatus::Idle));

    // The flight is answered as a unit: three results, the failure at step
    // 4 (the duplicate key), the INSERT and COMMIT after it skipped, and the
    // transaction left failed, not committed.
    let Seen::Flight(reply) = &live[1] else {
        panic!("{:?}", live[1])
    };
    let failure = reply.failure().expect("the duplicate key fails");
    assert_eq!(failure.step(), 4, "{reply:?}");
    assert_eq!(failure.kind(), ErrorKind::UniqueViolation);
    assert_eq!(failure.error().code(), Some(SqlState::UNIQUE_VIOLATION));
    assert_eq!(
        failure.error().constraint(),
        Some(format!("{t}_pkey").as_str())
    );
    assert_eq!(failure.error().table(), Some(t.as_str()));
    assert!(!failure.is_in_doubt());
    let outcomes: Vec<StepOutcome> = (0..7).map(|i| reply.outcome(i)).collect();
    assert_eq!(outcomes, [Done, Done, Done, Done, Failed, Skipped, Skipped]);
    assert_eq!(reply.results().len(), 3);
    assert_eq!(reply.status(), TxStatus::Failed);
    assert_eq!(live[2], Seen::Status(TxStatus::Failed));

    // Rows cross in binary with the server's type codes; NULL and the empty
    // value stay apart, for text and for bytea.
    let first = reply.result(StatementSlot(0)).unwrap();
    assert_eq!(first.affected(), Some(1));
    let names: Vec<&str> = first.rows().columns().iter().map(Column::name).collect();
    assert_eq!(names, ["id", "label", "data"]);
    let types: Vec<TypeOid> = first.rows().columns().iter().map(Column::ty).collect();
    assert_eq!(types, [TypeOid::INT8, TypeOid::TEXT, TypeOid::BYTEA]);
    let r = first.rows().row(0).unwrap();
    assert_eq!(read_int8(r.get(0)), 1);
    assert_eq!(r.get(1), Some(&b""[..]), "an empty text is not NULL");
    assert_eq!(r.get(2), None);
    let r = reply
        .result(StatementSlot(1))
        .unwrap()
        .rows()
        .row(0)
        .unwrap();
    assert_eq!(r.get(1), Some(&b"b"[..]));
    assert_eq!(r.get(2), Some(&b""[..]), "an empty bytea is not NULL");
    // BEGIN, sent in the same flight, opened a serializable read-write
    // transaction (§19.1(1)).
    let r = reply
        .result(StatementSlot(2))
        .unwrap()
        .rows()
        .row(0)
        .unwrap();
    assert_eq!((text(r.get(0)), text(r.get(1))), ("serializable", "off"));

    // ROLLBACK ends it.
    let Seen::Flight(undone) = &live[3] else {
        panic!("{:?}", live[3])
    };
    assert!(undone.is_ok(), "{undone:?}");
    assert_eq!(live[4], Seen::Status(TxStatus::Idle));

    // The read-only snapshot: serializable, read only, and a write in it is
    // an error of no class of its own, its SQLSTATE kept (25006).
    let Seen::Flight(ro) = &live[5] else {
        panic!("{:?}", live[5])
    };
    let r = ro.result(StatementSlot(0)).unwrap().rows().row(0).unwrap();
    assert_eq!((text(r.get(0)), text(r.get(1))), ("serializable", "on"));
    let failure = ro
        .failure()
        .expect("a write in a read-only transaction fails");
    assert_eq!(failure.step(), 2);
    assert_eq!(failure.kind(), ErrorKind::Other);
    assert_eq!(failure.error().code(), SqlState::parse("25006"));
    assert_eq!(ro.status(), TxStatus::Failed);

    // The shared lane's statement ran and committed at once: another
    // connection counts its row, and only it, since the failed transaction
    // wrote nothing (§19.1(2), §19.2(4)).
    let Seen::Shared(Ok(shared)) = &live[6] else {
        panic!("{:?}", live[6])
    };
    assert_eq!(shared.affected(), Some(1));
    assert_eq!(read_int8(shared.rows().row(0).unwrap().get(0)), 5);
    let Seen::Flight(probe) = &live[7] else {
        panic!("{:?}", live[7])
    };
    let counted = probe.result(StatementSlot(0)).expect("the count ran");
    assert_eq!(read_int8(counted.rows().row(0).unwrap().get(0)), 1);
    assert_eq!(live[8], Seen::Status(TxStatus::Idle));

    // The recording of the run replays in the fake, reply for reply.
    let recording = recorder.recording();
    let fake = FakeDatabase::new(recording);
    let replayed = turn(&fake, &t).await;
    fake.verify();
    assert_eq!(replayed, live);

    admin.simple(&format!("DROP TABLE {t}")).await.unwrap();
}
