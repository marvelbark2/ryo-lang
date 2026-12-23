//! What the shared lane adds to a statement: one worker looks up a row
//! by its primary key, with the statement prepared.
//!
//! - `run_shared`: through the lane (`WorkerDb::run_shared`);
//! - `connection_alone`: the same flight on a `Conn`, prepared;
//! - `database_alone`: what the server itself takes, measured by a plain
//!   blocking socket on which the identical request is written and its whole
//!   reply awaited.
//!
//! After these, 10,000 rounds of all three in turn, each on a connection of
//! its own and in another order from round to round: the difference of the
//! medians of the first and the last is what counts, and the bound for it is
//! 20 µs. Criterion's figures for each alone come from different moments, so
//! their difference says less.
//!
//! Besides: 16 callers at once, a connection whose socket another thread's
//! runtime holds, and the return of a lease with and without the word that
//! its session is as it was (from its drop until the next lease has the
//! connection).
//!
//! ```text
//! RYO_TEST_DATABASE_URL=postgresql://… cargo bench -p ryo-pg --bench lane
//! ```
//!
//! Without the variable it measures nothing, says so and succeeds. The
//! socket that stands for the database speaks no TLS.

use std::future::Future;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use criterion::Criterion;
use postgres_protocol::IsNull;
use postgres_protocol::authentication::sasl::{ChannelBinding, SCRAM_SHA_256, ScramSha256};
use postgres_protocol::message::{backend, frontend};
use ryo_pg::api::{
    Database, Deadline, Flight, Lease, Params, SingleStatement, Statement, StatementResult, TypeOid,
};
use ryo_pg::conn::{Address, Conn, Connector, Plan, Plans, Settings, StatementName};
use ryo_pg::pool::{Limits, Pool, WorkerDb};
use tokio::runtime::Runtime;
use tokio::task::LocalSet;

const URL: &str = "RYO_TEST_DATABASE_URL";
const ROUNDS: usize = 10_000;
const KEYS: i64 = 1_000;
/// Of the three that run in turn. Each comes behind each of the others as
/// often: whoever runs behind another finds the processor as that one has
/// left it.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn main() {
    let Ok(url) = std::env::var(URL) else {
        println!("lane: {URL} is not set, so nothing was measured");
        return;
    };
    let bench = Bench::new(&url);
    let mut criterion = Criterion::default()
        .warm_up_time(Duration::from_secs(1))
        .measurement_time(Duration::from_secs(3))
        .configure_from_args();
    bench.one_statement(&mut criterion);
    bench.leases(&mut criterion);
    criterion.final_summary();
    bench.in_turn();
    bench.drop_table();
}

/// One worker, and the table that is read.
struct Bench {
    runtime: Runtime,
    local: LocalSet,
    connector: Connector,
    url: String,
    table: String,
}

impl Bench {
    fn new(url: &str) -> Bench {
        let settings: Settings = url.parse().unwrap_or_else(|error| panic!("{URL}: {error}"));
        let mut url = url.to_owned();
        if matches!(settings.address(), Address::Tcp { .. }) && !url.contains("sslmode=") {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str("sslmode=disable");
        }
        let connector = Connector::new(url.parse().unwrap()).unwrap();
        let bench = Bench {
            runtime: runtime(),
            local: LocalSet::new(),
            connector,
            url,
            table: format!("lane_bench_{}", std::process::id()),
        };
        let table = &bench.table;
        bench.once(&format!(
            "CREATE TABLE {table} (id int8 PRIMARY KEY, v int8 NOT NULL)"
        ));
        let fill = format!("INSERT INTO {table} SELECT n, n * 2 FROM generate_series(1, {KEYS}) n");
        bench.once(&fill);
        bench.once(&format!("VACUUM ANALYZE {table}"));
        bench
    }

    fn block_on<F: Future>(&self, work: F) -> F::Output {
        self.local.block_on(&self.runtime, work)
    }

    /// Runs a statement of the bench's own.
    fn once(&self, text: &str) {
        self.block_on(async {
            let mut conn = self.connector.connect(Deadline::NONE).await.unwrap();
            let mut flight = Flight::new();
            let statement = Arc::new(Statement::new(text, []).unwrap());
            flight.execute(&statement, &Params::new()).unwrap();
            let reply = conn.run(&flight).await;
            assert!(reply.is_ok(), "{text}: {:?}", reply.failure());
            conn.close().await;
        });
    }

    fn drop_table(&self) {
        self.once(&format!("DROP TABLE {}", self.table));
    }

    fn read_text(&self) -> String {
        format!("SELECT v FROM {} WHERE id = $1", self.table)
    }

    fn read(&self) -> SingleStatement {
        let statement = Arc::new(Statement::new(self.read_text(), [TypeOid::INT8]).unwrap());
        let mut params = Params::new();
        params.push(TypeOid::INT8, Some(&KEY.to_be_bytes()));
        SingleStatement::new(&statement, &params).unwrap()
    }

    fn pool(&self, connections: u32) -> Pool {
        let connections = NonZeroU32::new(connections).unwrap();
        Pool::new(self.connector.clone(), connections, Limits::default())
    }

    /// Measures `count` runs of `run`, after the first has prepared what
    /// there is to prepare.
    fn timed<F: Future>(&self, count: u64, mut run: impl FnMut() -> F) -> Duration {
        self.block_on(async {
            let began = Instant::now();
            for _ in 0..count {
                run().await;
            }
            began.elapsed()
        })
    }

    fn one_statement(&self, criterion: &mut Criterion) {
        let mut group = criterion.benchmark_group("lane");
        let read = self.read();

        let pool = self.pool(2);
        let db = self.block_on(async { pool.worker() });
        self.block_on(shared(&db, &read));
        group.bench_function("run_shared", |bencher| {
            bencher.iter_custom(|count| self.timed(count, || shared(&db, &read)));
        });
        group.bench_function("run_shared_16_callers", |bencher| {
            // The time of one statement, sixteen at once.
            bencher.iter_custom(|count| self.sixteen(&db, &read, count));
        });
        drop(db);
        self.block_on(pool.close(Deadline::NONE));

        let mut alone = self.block_on(Alone::new(&self.connector, &read));
        group.bench_function("connection_alone", |bencher| {
            bencher.iter_custom(|count| {
                self.block_on(async {
                    let began = Instant::now();
                    for _ in 0..count {
                        alone.run().await;
                    }
                    began.elapsed()
                })
            });
        });

        let mut raw = Raw::new(self);
        group.bench_function("database_alone", |bencher| bencher.iter(|| raw.run()));
        self.block_on(alone.assert_same_bytes(&mut raw));

        // Opened by a worker that does nothing else, on another thread.
        let pool = self.pool(1);
        let (opened, wait_opened) = channel();
        let (over, wait_over) = tokio::sync::oneshot::channel::<()>();
        let opener = std::thread::spawn({
            let (pool, read) = (pool.clone(), read.clone());
            move || {
                LocalSet::new().block_on(&runtime(), async {
                    let db = pool.worker();
                    shared(&db, &read).await;
                    while pool.stats().free == 0 {
                        tokio::task::yield_now().await;
                    }
                    opened.send(()).unwrap();
                    let _ = wait_over.await;
                });
            }
        });
        wait_opened.recv().unwrap();
        let db = self.block_on(async { pool.worker() });
        group.bench_function("run_shared_opened_by_another_worker", |bencher| {
            bencher.iter_custom(|count| self.timed(count, || shared(&db, &read)));
        });
        assert_eq!(pool.stats().opened, 1);
        drop(db);
        over.send(()).unwrap();
        self.block_on(pool.close(Deadline::NONE));
        opener.join().unwrap();
        group.finish();
    }

    fn sixteen(&self, db: &WorkerDb, read: &SingleStatement, count: u64) -> Duration {
        self.block_on(async {
            let mut callers = tokio::task::JoinSet::new();
            let began = Instant::now();
            for caller in 0..16 {
                let (db, read) = (db.clone(), read.clone());
                let rounds = count / 16 + u64::from(caller < count % 16);
                callers.spawn_local(async move {
                    for _ in 0..rounds {
                        shared(&db, &read).await;
                    }
                });
            }
            callers.join_all().await;
            began.elapsed()
        })
    }

    /// From the drop of a lease until the next one has the only connection.
    fn leases(&self, criterion: &mut Criterion) {
        let mut group = criterion.benchmark_group("lease_returned");
        let pool = self.pool(1);
        let db = self.block_on(async { pool.worker() });
        let mut flight = Flight::new();
        let (statement, mut params) = (self.read().statement().clone(), Params::new());
        params.push(TypeOid::INT8, Some(&KEY.to_be_bytes()));
        flight.execute(&statement, &params).unwrap();
        for (name, keep) in [("keep_session", true), ("discarded", false)] {
            group.bench_function(name, |bencher| {
                bencher.iter_custom(|count| {
                    self.block_on(async {
                        let mut took = Duration::ZERO;
                        let mut lease = db.lease(Deadline::NONE).await.unwrap();
                        for _ in 0..count {
                            let reply = lease.send(&flight, Deadline::NONE).await;
                            assert!(reply.is_ok());
                            let began = Instant::now();
                            if keep {
                                lease.keep_session();
                            }
                            drop(lease);
                            lease = db.lease(Deadline::NONE).await.unwrap();
                            took += began.elapsed();
                        }
                        took
                    })
                });
            });
        }
        group.finish();
        drop(db);
        self.block_on(pool.close(Deadline::NONE));
    }

    /// What the lane adds, by the medians of rounds in turn.
    fn in_turn(&self) {
        let read = self.read();
        let pool = self.pool(1);
        let mut raw = Raw::new(self);
        let (mut lane, mut database, mut connection) = (Vec::new(), Vec::new(), Vec::new());
        self.block_on(async {
            let db = pool.worker();
            let mut alone = Alone::new(&self.connector, &read).await;
            for round in 0..ROUNDS + 1_000 {
                for which in ORDERS[round % ORDERS.len()] {
                    let began = Instant::now();
                    let times = match which {
                        0 => {
                            shared(&db, &read).await;
                            &mut lane
                        }
                        1 => {
                            raw.run();
                            &mut database
                        }
                        _ => {
                            alone.run().await;
                            &mut connection
                        }
                    };
                    let took = began.elapsed();
                    // The first ones warm up.
                    if round >= 1_000 {
                        times.push(took);
                    }
                }
            }
            drop(db);
            pool.close(Deadline::NONE).await;
        });
        let [lane, database, connection] = [lane, database, connection].map(|mut times| {
            times.sort_unstable();
            times[times.len() / 2].as_nanos() as f64 / 1_000.0
        });
        println!("lane: medians of {ROUNDS} rounds in turn");
        println!("  run_shared        {lane:8.2} µs");
        println!("  connection alone  {connection:8.2} µs");
        println!("  database alone    {database:8.2} µs");
        println!(
            "  the lane adds     {:8.2} µs (bound: 20 µs)",
            lane - database
        );
    }
}

fn runtime() -> Runtime {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all().build().unwrap()
}

const KEY: i64 = 421;

fn check(result: &StatementResult) {
    let row = result.rows().row(0).unwrap();
    assert_eq!(row.get(0), Some(&(KEY * 2).to_be_bytes()[..]));
}

async fn shared(db: &WorkerDb, read: &SingleStatement) {
    check(&db.run_shared(read, Deadline::NONE).await.unwrap());
}

/// The statement on a connection, without a pool.
struct Alone {
    conn: Conn,
    flight: Flight,
    plan: Prepared,
}

struct Prepared(Option<Plan>);

impl Plans for Prepared {
    fn plan(&mut self, _: &Arc<Statement>) -> Plan {
        let first = || Plan::prepare(StatementName(0));
        self.0.clone().unwrap_or_else(first)
    }
}

impl Alone {
    async fn new(connector: &Connector, read: &SingleStatement) -> Alone {
        let conn = connector.connect(Deadline::NONE).await.unwrap();
        let mut alone = Alone {
            conn,
            flight: read.as_flight().clone(),
            plan: Prepared(None),
        };
        let mut pending = alone.conn.send(&alone.flight, &mut alone.plan);
        let reply = alone.conn.reply(&mut pending).await;
        let columns = reply.results()[0].rows().columns_arc().clone();
        alone.plan = Prepared(Some(Plan::prepared(StatementName(0), Some(columns))));
        alone
    }

    async fn run(&mut self) {
        let mut pending = self.conn.send(&self.flight, &mut self.plan);
        let reply = self.conn.reply(&mut pending).await;
        check(&reply.results()[0]);
    }

    /// That the socket says and hears the same.
    async fn assert_same_bytes(&mut self, raw: &mut Raw) {
        let before = self.conn.traffic();
        self.run().await;
        let after = self.conn.traffic();
        raw.run();
        assert_eq!(after.bytes_out - before.bytes_out, raw.request.len() as u64);
        assert_eq!(after.bytes_in - before.bytes_in, raw.answer.len() as u64);
    }
}

trait Socket: Read + Write {}
impl<S: Read + Write> Socket for S {}

/// A blocking socket with the statement prepared.
struct Raw {
    socket: Box<dyn Socket>,
    request: Vec<u8>,
    answer: Vec<u8>,
}

impl Raw {
    fn new(bench: &Bench) -> Raw {
        let config: tokio_postgres::Config = bench.url.parse().unwrap();
        let socket: Box<dyn Socket> = match bench.connector.settings().address() {
            Address::Tcp { host, port } => {
                let socket = TcpStream::connect((&**host, *port)).unwrap();
                socket.set_nodelay(true).unwrap();
                Box::new(socket)
            }
            #[cfg(unix)]
            address => {
                let file = address.socket_file().unwrap();
                Box::new(std::os::unix::net::UnixStream::connect(file).unwrap())
            }
            #[cfg(not(unix))]
            address => panic!("no socket for {address:?}"),
        };
        let mut raw = Raw {
            socket,
            request: Vec::new(),
            answer: Vec::new(),
        };
        raw.log_in(bench.connector.user(), &config);

        let name = StatementName(0).to_string();
        let mut out = bytes::BytesMut::new();
        let text = bench.read_text();
        frontend::parse(&name, &text, [TypeOid::INT8.0], &mut out).unwrap();
        frontend::sync(&mut out);
        raw.socket.write_all(&out).unwrap();
        raw.answer = raw.until_ready();

        out.clear();
        let value = |(): (), out: &mut bytes::BytesMut| {
            out.extend_from_slice(&KEY.to_be_bytes());
            Ok(IsNull::No)
        };
        frontend::bind("", &name, [1], [()], value, [1], &mut out)
            .unwrap_or_else(|_| panic!("a bind of one parameter"));
        frontend::execute("", 0, &mut out).unwrap();
        frontend::sync(&mut out);
        raw.request = out.to_vec();
        raw.socket.write_all(&raw.request).unwrap();
        raw.answer = raw.until_ready();
        raw
    }

    /// One read: the length of the answer is known, and always the same.
    fn run(&mut self) {
        self.socket.write_all(&self.request).unwrap();
        let mut buffer = [0; 8 * 1024];
        let mut read = 0;
        while read < self.answer.len() {
            let more = self.socket.read(&mut buffer[read..]).unwrap();
            assert_ne!(more, 0, "the server has gone");
            read += more;
        }
        assert_eq!(buffer[..read], self.answer);
    }

    /// Without a password, or with SCRAM.
    fn log_in(&mut self, user: &str, config: &tokio_postgres::Config) {
        let database = config.get_dbname().unwrap_or(user);
        let mut out = bytes::BytesMut::new();
        let parameters = [
            ("user", user),
            ("database", database),
            ("client_encoding", "UTF8"),
        ];
        frontend::startup_message(parameters, &mut out).unwrap();
        self.socket.write_all(&out).unwrap();
        let mut scram = None;
        loop {
            let (tag, body) = self.message();
            let code = || i32::from_be_bytes(body[..4].try_into().unwrap());
            out.clear();
            match (tag, scram.as_mut()) {
                (b'Z', _) => return,
                (b'E', _) => panic!("login: {}", String::from_utf8_lossy(&body)),
                (b'R', None) if code() == 10 => {
                    let password = config.get_password().expect("a password in the URL");
                    let started = ScramSha256::new(password, ChannelBinding::unsupported());
                    let first = started.message();
                    frontend::sasl_initial_response(SCRAM_SHA_256, first, &mut out).unwrap();
                    scram = Some(started);
                }
                (b'R', Some(scram)) if code() == 11 => {
                    scram.update(&body[4..]).unwrap();
                    frontend::sasl_response(scram.message(), &mut out).unwrap();
                }
                (b'R', Some(scram)) if code() == 12 => scram.finish(&body[4..]).unwrap(),
                (b'R', _) if code() != 0 => panic!("login: authentication {} unknown", code()),
                _ => {}
            }
            self.socket.write_all(&out).unwrap();
        }
    }

    fn message(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0; 5];
        self.socket.read_exact(&mut head).unwrap();
        let len = backend::Header::parse(&head).unwrap().unwrap().len();
        let mut body = vec![0; len as usize - 4];
        self.socket.read_exact(&mut body).unwrap();
        (head[0], body)
    }

    /// The bytes up to and including the next `ReadyForQuery`.
    fn until_ready(&mut self) -> Vec<u8> {
        let mut all = Vec::new();
        loop {
            let (tag, body) = self.message();
            assert_ne!(tag, b'E', "{}", String::from_utf8_lossy(&body));
            all.push(tag);
            all.extend(u32::try_from(body.len() + 4).unwrap().to_be_bytes());
            all.extend(body);
            if tag == b'Z' {
                return all;
            }
        }
    }
}
