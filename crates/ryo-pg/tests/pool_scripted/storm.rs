//! Many turns on many workers against a server that plays along by itself,
//! and badly: it ends sessions at any moment, forgets what was prepared,
//! turns connections away and takes its time. Turns stop anywhere, and
//! workers end with everything they have under way.
//!
//! Every statement has a number of its own and the server notes which it has
//! kept. So whatever a turn was told can be held against what happened: done
//! is kept once, not done is kept never, and in doubt is either.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering::SeqCst};

use ryo_pg::api::{ErrorKind, Lease, TxStatus, TypeOid};
use ryo_pg::pool::Pool;
use tokio::sync::Notify;
use tokio::task::{JoinSet, LocalSet};

use crate::server::{bound, complete, described, error, parsed, ready, row};
use crate::stage::{Arrival, End, Session, Stage, meet, nothing_described};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// Numbers without a pattern, from a seed. (The threads' order is another
/// one each time anyway.)
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Dice {
        // Spread by the golden ratio, and never 0.
        Dice((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        // Marsaglia's xorshift64.
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    /// Once in `times`; never without a seed.
    pub fn once_in(&mut self, times: u64) -> bool {
        self.below(times) == 0 && self.0 != 0
    }

    fn ms(&mut self, limit: u64) -> Duration {
        Duration::from_micros(self.below(limit * 1_000))
    }
}

struct Backend {
    /// The port of its client.
    client: Option<u16>,
    /// What it did last.
    doing: Mutex<String>,
    /// Whether it runs something that no request to cancel may reach, since
    /// none is ever sent for it: a shared statement, a description, a check,
    /// or what makes the session ready for the next holder.
    apart: AtomicBool,
    cancelled: Notify,
}

impl Backend {
    fn does(&self, what: String) {
        *self.doing.lock().unwrap() = what;
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let doing = self.doing.lock().unwrap();
        write!(f, "client's port {:?}, {doing}", self.client)
    }
}

/// So many sessions that are over are named when a storm hangs.
const REMEMBERED: usize = 8;

/// What everybody knows.
#[derive(Default)]
struct World {
    /// Whether the server is a bad one.
    bad: bool,
    /// How often the statement of each number was committed.
    kept: Mutex<HashMap<i64, u32>>,
    /// What each turn was told of its statement.
    told: Mutex<Vec<(i64, Told)>>,
    backends: Mutex<HashMap<i32, Arc<Backend>>>,
    /// The last sessions that are over, and how they ended.
    over: Mutex<VecDeque<String>>,
    /// Counts the times that every prepared statement was forgotten.
    forgotten: AtomicU64,
    sessions: AtomicI32,
    numbers: AtomicI64,
    seeds: AtomicU64,
    /// What must never happen, and did.
    wrong: Mutex<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Told {
    Done,
    NotDone,
}

impl World {
    fn dice(&self) -> Dice {
        Dice::new(self.seeds.fetch_add(1, SeqCst))
    }

    fn keep(&self, numbers: &mut Vec<i64>) {
        let mut kept = self.kept.lock().unwrap();
        for number in numbers.drain(..) {
            *kept.entry(number).or_default() += 1;
        }
    }

    /// `work`, which must not hang. If it does, this says who waits for what.
    async fn soon<F: Future>(&self, pool: &Pool, work: F) -> F::Output {
        match tokio::time::timeout(PATIENCE, work).await {
            Ok(done) => done,
            Err(_) => panic!("this should have happened long ago\n{}", self.report(pool)),
        }
    }

    /// The queue of the pool, what it opens and has open, and each session as
    /// the server sees it. A connection that the pool has open and whose
    /// session is over is one whose end the client was not told.
    fn report(&self, pool: &Pool) -> String {
        let mut lines = vec![format!("{pool:?}"), format!("{:?}", pool.stats())];
        for (number, backend) in &*self.backends.lock().unwrap() {
            lines.push(format!("session {number} is there: {backend}"));
        }
        for session in &*self.over.lock().unwrap() {
            lines.push(session.clone());
        }
        lines.join("\n")
    }

    fn note(&self, wrong: String) {
        self.wrong.lock().unwrap().push(wrong);
    }

    fn tell(&self, number: i64, told: Told) {
        self.told.lock().unwrap().push((number, told));
    }

    // ── The server ──────────────────────────────────────────────────────────

    async fn receive(self: Arc<Self>, stream: tokio::net::TcpStream) {
        let number = self.sessions.fetch_add(1, SeqCst) + 1;
        let mut dice = self.dice();
        let client = stream.peer_addr().map(|address| address.port()).ok();
        match meet(stream, number).await {
            None => {}
            Some(Arrival::Cancel(request)) => {
                tokio::time::sleep(dice.ms(3)).await;
                let backend = self.backends.lock().unwrap().get(&request.session).cloned();
                if let Some(backend) = backend {
                    if backend.apart.load(SeqCst) {
                        self.note("a request to cancel hit what it was not for".to_owned());
                    }
                    backend.cancelled.notify_waiters();
                }
                request.finish();
            }
            Some(Arrival::Session(session)) => {
                let backend = Arc::new(Backend {
                    client,
                    doing: Mutex::new("not let in yet".to_owned()),
                    apart: AtomicBool::new(false),
                    cancelled: Notify::new(),
                });
                let known = Arc::clone(&backend);
                self.backends.lock().unwrap().insert(number, known);
                self.serve(session, &backend, &mut dice).await;
                self.backends.lock().unwrap().remove(&number);
                let mut over = self.over.lock().unwrap();
                over.truncate(REMEMBERED - 1);
                over.push_front(format!("session {number} is over: {backend}"));
            }
        }
    }

    async fn serve(&self, mut session: Session, backend: &Backend, dice: &mut Dice) {
        let login = if self.bad {
            tokio::time::sleep(dice.ms(3)).await;
            dice.below(12)
        } else {
            dice.0 = 0;
            2
        };
        match login {
            0 => {
                session.fatal("53300").await;
                return;
            }
            1 => return,
            _ if !session.let_in().await => return,
            _ => {}
        }
        backend.does("let in".to_owned());
        let mut forgotten = self.forgotten.load(SeqCst);
        // Of the open transaction.
        let mut open = Vec::new();
        // Whether the last flight met a plan that was forgotten: then the
        // `ROLLBACK` behind it can be part of a `send`, with its deadline.
        let mut refused = false;
        while let Some(heard) = session.heard().await {
            let texts = heard.texts();
            if dice.once_in(60) {
                backend.does(format!("ended before an answer to {texts:?}"));
                return;
            }
            backend.does(format!("answers {texts:?}"));
            if dice.once_in(150) {
                self.forgotten.fetch_add(1, SeqCst);
            }
            let now = self.forgotten.load(SeqCst);
            if std::mem::replace(&mut forgotten, now) != now {
                session.forget();
            }
            let numbers = heard.numbers();
            let of_lease = texts.iter().any(|text| text.starts_with("LEASED"));
            let describes = texts.is_empty() && heard.is_whole();
            let only_closes = texts.is_empty() && !describes;
            let in_a_send = of_lease
                || only_closes
                || texts == ["COMMIT"]
                || (texts == ["ROLLBACK"] && refused);
            backend.apart.store(!in_a_send, SeqCst);
            if !only_closes {
                refused = heard.has_unknown();
            }
            // Known before anybody can stop it.
            let mut cancelled = std::pin::pin!(backend.cancelled.notified());
            cancelled.as_mut().enable();
            let takes = if dice.once_in(if of_lease { 2 } else { 4 }) {
                dice.ms(if of_lease { 25 } else { 10 })
            } else {
                Duration::ZERO
            };
            let was_cancelled = tokio::select! {
                () = cancelled => true,
                () = tokio::time::sleep(takes), if !takes.is_zero() => false,
                () = std::future::ready(()), if takes.is_zero() => false,
            };
            backend.apart.store(false, SeqCst);

            let mut answer = Vec::new();
            if dice.once_in(10) {
                answer.extend(error(b'N', "NOTICE", "00000", "by the way"));
            }
            if describes {
                answer.extend(nothing_described());
            } else if let [question] = texts[..]
                && numbers.is_empty()
                && !is_control(question)
            {
                // Those of a check: the version, then ICU's.
                let value = if question.contains("server_version_num") {
                    "170004"
                } else {
                    "153.120"
                };
                let value = row(&[Some(value.as_bytes())]);
                let columns = described(&[("v", 25)]);
                let done = complete("SELECT 1");
                answer.extend([parsed(), bound(), columns, value, done, ready(b'I')].concat());
            } else {
                let fails = was_cancelled || heard.has_unknown();
                let end = |number: &i64| match was_cancelled {
                    true => End::Error("57014"),
                    false => End::Row(*number),
                };
                let ends: Vec<End> = numbers.iter().map(end).collect();
                answer.extend(session.reply(&heard, &ends));
                if fails || texts.contains(&"ROLLBACK") {
                    open.clear();
                } else {
                    open.extend(numbers);
                    // Those of a lease are always in a transaction.
                    if !of_lease || texts.contains(&"COMMIT") {
                        self.keep(&mut open);
                    }
                }
            }
            if dice.once_in(60) {
                // Done, and only a part of the answer leaves.
                let cut = dice.below(answer.len() as u64 + 1) as usize;
                session.try_say(&answer[..cut]).await;
                let all = answer.len();
                backend.does(format!(
                    "ended after {cut} of {all} bytes in answer to {texts:?}"
                ));
                return;
            }
            let half = answer.len() / 2;
            if dice.once_in(6) {
                session.try_say(&answer[..half]).await;
                tokio::time::sleep(dice.ms(2)).await;
                session.try_say(&answer[half..]).await;
            } else {
                session.try_say(&answer).await;
            }
            backend.does(format!("has answered {texts:?}"));
        }
    }

    // ── The turns ───────────────────────────────────────────────────────────

    fn next(&self) -> i64 {
        self.numbers.fetch_add(1, SeqCst) + 1
    }

    async fn turn(self: Arc<Self>, pool: Pool, db: WorkerDb) {
        let mut dice = self.dice();
        for _ in 0..40 {
            let limit = match dice.below(4) {
                0 => in_ms(dice.below(15)),
                _ => NONE,
            };
            // How long the turn itself lasts, if it is not left in peace.
            let stops = match dice.below(5) {
                0 => dice.ms(6),
                _ => PATIENCE,
            };
            match dice.below(12) {
                0..=6 => {
                    let _ = tokio::time::timeout(stops, self.read(&db, limit)).await;
                }
                7..=9 => {
                    // Its flights have deadlines of their own.
                    let limit = if dice.once_in(2) { limit } else { in_ms(60) };
                    let _ = tokio::time::timeout(stops, self.write(&db, limit, &mut dice)).await;
                }
                10 => {
                    let text = statement("DESCRIBED");
                    let described = db.describe(&text, limit);
                    if let Ok(Err(failure)) = tokio::time::timeout(stops, described).await {
                        assert!(!failure.is_in_doubt(), "{failure:?}");
                    }
                }
                _ => {
                    let _ = tokio::time::timeout(stops, pool.check(limit)).await;
                }
            }
            if dice.once_in(20) {
                // It computes.
                std::thread::sleep(Duration::from_millis(1));
            }
            if dice.once_in(150) {
                let _lease = db.lease(in_ms(20)).await;
                std::panic::resume_unwind(Box::new("a turn that fails"));
            }
            let stats = pool.stats();
            assert!(stats.open + stats.opening <= stats.bound, "{stats:?}");
        }
    }

    async fn read(&self, db: &WorkerDb, limit: Deadline) {
        let number = self.next();
        let (text, params) = numbered("LANE", number);
        let single = SingleStatement::new(&text, &params).unwrap();
        match db.run_shared(&single, limit).await {
            Ok(result) => {
                self.check_answer(&result, number);
                self.tell(number, Told::Done);
            }
            Err(failure) => {
                let kinds = [ErrorKind::Cancelled, ErrorKind::ConnectionLost];
                // Or what was prepared for it was forgotten twice in a row.
                let code = failure.error().code();
                assert!(
                    kinds.contains(&failure.kind()) || code.unwrap().as_str() == "26000",
                    "{failure:?}"
                );
                if !failure.is_in_doubt() {
                    self.tell(number, Told::NotDone);
                }
            }
        }
    }

    fn check_answer(&self, result: &StatementResult, number: i64) {
        let value = result.rows().row(0).and_then(|row| row.get(0)).unwrap();
        if value != number.to_be_bytes() {
            self.note(format!("{number} was answered {value:?}"));
        }
    }

    /// One transaction, in one flight or in three.
    async fn write(&self, db: &WorkerDb, limit: Deadline, dice: &mut Dice) {
        let Ok(mut lease) = db.lease(limit).await else {
            return;
        };
        let numbers = [self.next(), self.next()];
        let mut flight = begin(&[]);
        for number in numbers {
            let (text, params) = numbered("LEASED", number);
            flight.execute(&text, &params).unwrap();
        }
        let in_one = dice.once_in(3);
        if in_one {
            flight.commit().unwrap();
        }
        // Nobody stops waiting for a commit, so this is told whatever else
        // happens to the turn.
        let uncommitted = NotCommitted(self, numbers, !in_one);
        let limit = in_ms(5 + dice.below(40));
        let reply = lease.send(&flight, limit).await;
        // Another turn's request to cancel would show in this.
        let stopped = reply.failure().and_then(|failure| failure.error().code());
        if stopped.is_some_and(|code| code.as_str() == "57014") && !limit.has_passed(Instant::now())
        {
            self.note(format!("{numbers:?} were cancelled before their time"));
        }
        for (result, number) in reply.results().iter().zip(numbers) {
            self.check_answer(result, number);
        }
        let reply = if in_one || !reply.is_ok() {
            reply
        } else {
            if dice.once_in(4) {
                return;
            }
            let mut commit = Flight::new();
            commit.commit().unwrap();
            uncommitted.may_commit();
            lease.send(&commit, NONE).await
        };
        if reply.committed() {
            for number in numbers {
                self.tell(number, Told::Done);
            }
        } else if !reply.commit_in_doubt() {
            for number in numbers {
                self.tell(number, Told::NotDone);
            }
        }
        if lease.status() == TxStatus::Idle && dice.once_in(2) {
            lease.keep_session();
        }
    }
}

/// Says that a transaction was not committed, unless it may have been.
struct NotCommitted<'a>(&'a World, [i64; 2], bool);

impl NotCommitted<'_> {
    fn may_commit(mut self) {
        self.2 = false;
    }
}

impl Drop for NotCommitted<'_> {
    fn drop(&mut self) {
        if self.2 {
            for number in self.1 {
                self.0.tell(number, Told::NotDone);
            }
        }
    }
}

/// A statement with a number. There are a few texts only, so that plans are
/// used again.
pub fn numbered(word: &str, number: i64) -> (Arc<Statement>, Params) {
    let text = format!("{word} {}", number % 7);
    let mut params = Params::new();
    params.push(TypeOid::INT8, Some(&number.to_be_bytes()));
    let statement = Statement::new(text, [TypeOid::INT8]).unwrap();
    (Arc::new(statement), params)
}

fn is_control(text: &str) -> bool {
    ["BEGIN", "COMMIT", "ROLLBACK", "DISCARD"]
        .iter()
        .any(|word| text.starts_with(word))
}

fn runtime() -> tokio::runtime::Runtime {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all().build().unwrap()
}

/// One worker after another on one thread, each with its turns. Every other
/// one ends in the middle of them.
fn workers(world: &Arc<World>, pool: &Pool, lives: usize) {
    let mut dice = world.dice();
    for life in 0..lives {
        let runtime = runtime();
        let local = LocalSet::new();
        local.block_on(&runtime, async {
            let db = pool.worker();
            let mut turns = JoinSet::new();
            for _ in 0..8 {
                turns.spawn_local(Arc::clone(world).turn(pool.clone(), db.clone()));
            }
            let all = async {
                while let Some(turn) = turns.join_next().await {
                    if let Err(panicked) = turn {
                        let words = panicked.into_panic();
                        let word = words.downcast_ref::<&str>().copied();
                        assert_eq!(word, Some("a turn that fails"), "a turn has failed");
                    }
                }
            };
            if life % 2 == 0 {
                world.soon(pool, all).await;
            } else {
                let _ = tokio::time::timeout(dice.ms(60), all).await;
                std::mem::forget(turns);
            }
        });
        if dice.once_in(2) {
            drop(runtime);
            drop(local);
        }
    }
}

/// A server on a thread of its own that plays along.
pub struct Playing {
    world: Arc<World>,
    over: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

/// A pool of so many connections, and its server: a bad one, or one that
/// answers whatever it is asked.
pub fn play(bound: u32, limits: Limits, bad: bool) -> (Pool, Playing) {
    let world = Arc::new(World {
        bad,
        ..World::default()
    });
    let over = Arc::new(AtomicBool::new(false));
    let (made, take) = std::sync::mpsc::channel();
    let thread = std::thread::spawn({
        let (world, over) = (Arc::clone(&world), Arc::clone(&over));
        move || {
            runtime().block_on(async {
                let stage = Stage::open().await;
                made.send(stage.pool(bound, limits)).unwrap();
                let mut sessions = JoinSet::new();
                while !over.load(SeqCst) {
                    let wait = Duration::from_millis(5);
                    if let Ok(stream) = tokio::time::timeout(wait, stage.caller()).await {
                        sessions.spawn(Arc::clone(&world).receive(stream));
                    }
                }
                while let Some(session) = sessions.join_next().await {
                    session.unwrap();
                }
            });
        }
    });
    let playing = Playing {
        world,
        over,
        thread,
    };
    (take.recv().unwrap(), playing)
}

impl Playing {
    /// Ends the pool, and holds what was told against what happened.
    pub fn finish(self, pool: &Pool) {
        runtime().block_on(self.world.soon(pool, pool.close(NONE)));
        self.over.store(true, SeqCst);
        self.thread.join().unwrap();

        let stats = pool.stats();
        let now = [stats.open, stats.opening, stats.waiting];
        assert_eq!((now, stats.overtakings), ([0; 3], 0), "{stats:?}");
        let world = self.world;
        assert_eq!(world.wrong.lock().unwrap()[..], [] as [String; 0]);
        let kept = world.kept.lock().unwrap();
        for (number, times) in &*kept {
            assert_eq!(*times, 1, "{number} was done more than once");
        }
        let told = world.told.lock().unwrap();
        for (number, told) in &*told {
            let done = kept.contains_key(number);
            assert_eq!(done, *told == Told::Done, "{number} was told {told:?}");
        }
    }
}

#[test]
fn nothing_is_lost_or_done_twice_whatever_happens() {
    // More workers than connections, and more turns than that.
    for bound in [1, 2, 3] {
        let mut limits = Limits::default();
        limits.first_pause = Duration::from_millis(1);
        limits.longest_pause = Duration::from_millis(10);
        limits.statements = 10;
        let (pool, playing) = play(bound, limits, true);
        // Until it was a storm: one round mostly brings all of it, but what
        // is rare can be missing.
        for round in 1.. {
            let threads = [(); 4].map(|()| {
                let (world, pool) = (Arc::clone(&playing.world), pool.clone());
                std::thread::spawn(move || workers(&world, &pool, 4))
            });
            let ended = threads.map(std::thread::JoinHandle::join);
            assert!(ended.iter().all(Result::is_ok), "a worker has failed");
            let stats = pool.stats();
            let brought = [
                ("lost", stats.lost),
                ("failed", stats.attempts_failed),
                ("cancelled", stats.cancel_requests),
                ("sent again", stats.sent_again),
                ("abandoned", stats.shared_abandoned),
                ("expired", stats.waits_expired),
                ("found", stats.statements_found),
                ("dropped", stats.statements_dropped),
            ];
            let Some((what, _)) = brought.iter().find(|(_, count)| *count == 0) else {
                break;
            };
            assert!(round < 4, "nothing was {what}: {stats:?}");
        }
        playing.finish(&pool);
    }
}
