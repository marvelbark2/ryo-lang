//! The queue against a model, over random orders of events.
//!
//! The model is written from the rules, not from the queue: a list of those
//! who wait, in their order, and a list of where each connection is. After
//! every event it works out who must have been served, by looking through the
//! whole list, and compares.

use std::time::{Duration, Instant};

use proptest::prelude::*;

use super::*;
use crate::api::DbError;

const PAUSES: Pauses = Pauses {
    first: Duration::from_millis(50),
    longest: Duration::from_millis(400),
    patience: Duration::from_millis(1_000),
};

/// Not `Clone`: that none is granted twice is the compiler's to check. That
/// none is lost is the model's.
#[derive(Debug, PartialEq, Eq)]
struct TestConn {
    id: usize,
    home: u8,
}

impl Homed for TestConn {
    type Home = u8;
    fn home(&self) -> u8 {
        self.home
    }
}

type TestQueue = Queue<TestConn, usize>;

fn error() -> DbError {
    DbError::connection_lost("refused")
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// Where the model has a connection.
#[derive(Debug)]
enum Where {
    /// With the time, in events, since when.
    Free(u64),
    /// Given to the waiter with this index, who has not taken it.
    Granted(usize),
    Held(Role, TestConn, usize),
    Readying(TestConn),
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Waits,
    Granted,
    Late,
    Refused,
    /// Has a connection, or has left.
    Done,
}

#[derive(Debug)]
struct Person {
    role: Role,
    home: u8,
    deadline: Deadline,
    number: Number,
    fate: Fate,
    /// What the queue owes them: to be woken once they have an answer.
    woken: bool,
}

/// An event; the indices pick among what there is, modulo its number.
#[derive(Clone, Debug)]
enum Event {
    Come {
        role: u8,
        home: u8,
        deadline: Option<u64>,
    },
    Take(usize),
    Leave(usize),
    Return(usize),
    Ready(usize),
    ReadyEnds {
        which: usize,
        well: bool,
    },
    Lose(usize),
    /// Dead at the first use: the holder comes back.
    Dead(usize),
    Attempt,
    Opened {
        home: u8,
    },
    Failed,
    GivenUp,
    Time(u64),
    Retire(u8),
    Close,
}

fn event() -> impl Strategy<Value = Event> {
    let which = 0..64_usize;
    let home = 0..3_u8;
    prop_oneof![
        8 => (0..8_u8, home.clone(), prop::option::weighted(0.5, 0..300_u64))
            .prop_map(|(role, home, deadline)| Event::Come { role, home, deadline }),
        8 => which.clone().prop_map(Event::Take),
        2 => which.clone().prop_map(Event::Leave),
        6 => which.clone().prop_map(Event::Return),
        3 => which.clone().prop_map(Event::Ready),
        4 => (which.clone(), prop::bool::weighted(0.8))
            .prop_map(|(which, well)| Event::ReadyEnds { which, well }),
        1 => which.clone().prop_map(Event::Lose),
        2 => which.prop_map(Event::Dead),
        6 => Just(Event::Attempt),
        6 => home.clone().prop_map(|home| Event::Opened { home }),
        2 => Just(Event::Failed),
        1 => Just(Event::GivenUp),
        4 => (1..200_u64).prop_map(Event::Time),
        1 => home.prop_map(Event::Retire),
    ]
}

struct Model {
    queue: TestQueue,
    bound: u32,
    now: Instant,
    conns: Vec<Where>,
    /// The worker that opened each.
    homes: Vec<u8>,
    clock: u64,
    people: Vec<Person>,
    /// Asked to open, not trying yet.
    openers: u32,
    /// When each attempt under way began.
    attempts: Vec<Instant>,
    /// Worked out again from the rules on opening.
    since: Option<Instant>,
    /// The workers that have ended.
    ended: [bool; 3],
    closed: bool,
    granted_leases: u64,
    late: u64,
}

impl Model {
    fn new(bound: u32) -> Model {
        Model {
            queue: Queue::new(bound, PAUSES),
            bound,
            now: Instant::now(),
            conns: Vec::new(),
            homes: Vec::new(),
            clock: 0,
            people: Vec::new(),
            openers: 0,
            attempts: Vec::new(),
            since: None,
            ended: [false; 3],
            closed: false,
            granted_leases: 0,
            late: 0,
        }
    }

    // ── What the rules say ──────────────────────────────────────────────────

    fn open(&self) -> u32 {
        let open = |place: &&Where| !matches!(place, Where::Closed);
        count(self.conns.iter().filter(open).count())
    }

    fn leases(&self) -> u32 {
        let lease = |place: &&Where| match place {
            Where::Held(role, ..) => *role == Role::Lease,
            Where::Granted(person) => self.people[*person].role == Role::Lease,
            _ => false,
        };
        count(self.conns.iter().filter(lease).count())
    }

    fn may_lease(&self) -> bool {
        match self.bound {
            1 => self.leases() == 0,
            bound => self.leases() < bound - 1,
        }
    }

    fn is_down(&self) -> bool {
        self.open() == 0
            && self
                .since
                .is_some_and(|since| self.now >= since + PAUSES.patience)
    }

    /// Whoever waits and could be served by a free connection, in order.
    fn first_to_serve(&self) -> Option<usize> {
        let waits = |i: &usize| {
            let person = &self.people[*i];
            person.fate == Fate::Waits && (person.role != Role::Lease || self.may_lease())
        };
        (0..self.people.len())
            .filter(waits)
            .min_by_key(|i| self.people[*i].number)
    }

    /// The free connections: when each became free, and which it is.
    fn free(&self) -> Vec<(u64, usize)> {
        let free = |(i, place): (usize, &Where)| match place {
            Where::Free(since) => Some((*since, i)),
            _ => None,
        };
        self.conns.iter().enumerate().filter_map(free).collect()
    }

    /// The free connection for a worker: its own if there is one, the last
    /// used first.
    fn pick(&self, home: u8) -> usize {
        let free = self.free();
        let own = free.iter().filter(|(_, i)| self.homes[*i] == home);
        own.max().or(free.iter().max()).unwrap().1
    }

    fn set_free(&mut self, id: usize) {
        self.clock += 1;
        self.conns[id] = Where::Free(self.clock);
    }

    /// Serves by the rules, until nobody can be.
    fn serve(&mut self) {
        if self.closed || self.is_down() {
            for person in &mut self.people {
                if person.fate == Fate::Waits {
                    person.fate = Fate::Refused;
                }
            }
        }
        while !self.free().is_empty()
            && let Some(person) = self.first_to_serve()
        {
            if self.people[person].deadline.has_passed(self.now) {
                self.people[person].fate = Fate::Late;
                self.late += 1;
                continue;
            }
            self.people[person].fate = Fate::Granted;
            let id = self.pick(self.people[person].home);
            self.conns[id] = Where::Granted(person);
            let answer = self.queue.answers.get(&self.people[person].number);
            match answer {
                Some((_, Answer::Granted { conn, .. })) => assert_eq!(conn.id, id),
                _ => panic!("{:?} was not served", self.people[person]),
            }
        }
    }

    fn after_loss(&mut self) {
        if self.open() == 0 && self.since.is_some() {
            self.since = Some(self.now);
        }
    }

    // ── What the queue did ──────────────────────────────────────────────────

    fn effects(&mut self, fx: Effects<TestConn, usize>) {
        for person in fx.wake {
            assert!(!self.people[person].woken, "woken twice");
            self.people[person].woken = true;
        }
        for conn in fx.close {
            // The model settles which of the free ones a worker's end closes.
            assert!(
                matches!(self.conns[conn.id], Where::Closed),
                "{conn:?} was closed"
            );
        }
        self.openers += fx.openers;
    }

    fn check(&self) {
        let queue = &self.queue;
        let of_ended = |conn: &TestConn| self.ended[usize::from(conn.home)];
        assert!(!queue.free.iter().any(of_ended), "of an ended worker");
        assert_eq!(queue.open(), self.open(), "open");
        assert_eq!(queue.free(), count(self.free().len()), "free");
        assert_eq!(queue.opening(), count(self.attempts.len()), "opening");
        assert_eq!(queue.openers(), self.openers + queue.opening(), "openers");
        assert!(queue.open() + queue.opening() <= self.bound, "the bound");
        assert_eq!(queue.held(Role::Lease), self.leases(), "leases");
        assert!(
            self.bound == 1 || self.leases() < self.bound,
            "leases hold everything"
        );
        let waiting = self.people.iter().filter(|p| p.fate == Fate::Waits);
        assert_eq!(queue.waiting(), count(waiting.count()), "waiting");
        assert!(
            self.free().is_empty() || self.first_to_serve().is_none(),
            "somebody waits beside a free connection"
        );
        for person in &self.people {
            let told = matches!(person.fate, Fate::Granted | Fate::Late | Fate::Refused);
            assert_eq!(person.woken, told, "{person:?}");
        }
        let totals = queue.totals();
        assert_eq!(totals.overtakings, 0);
        assert_eq!(totals.leases, self.granted_leases);
        assert_eq!(totals.late, self.late);
        // Whoever waits is waited for: by an opener, or by a holder.
        let nobody_opens = queue.openers() == 0;
        assert!(
            !(nobody_opens && self.first_to_serve().is_some() && self.open() < self.bound),
            "somebody waits, there is room, and nobody opens"
        );
        assert!(
            self.closed || !(nobody_opens && self.since.is_some() && self.open() == 0),
            "the database failed and nobody tries again"
        );
    }

    fn step(&mut self, event: &Event) {
        let mut fx = Effects::default();
        let now = self.now;
        match *event {
            Event::Come {
                role,
                home,
                deadline,
            } => {
                let role = match role {
                    0..=4 => Role::Lease,
                    5 => Role::Description,
                    _ => Role::Lane,
                };
                let deadline = match deadline {
                    // One that has passed is not brought to the queue.
                    Some(ms) => Deadline::after(now, Duration::from_millis(ms + 1)),
                    None => Deadline::NONE,
                };
                self.come(role, home, deadline, None, &mut fx);
            }
            Event::Take(which) => {
                if let Some(person) = self.pick_person(which, |fate| fate != Fate::Done) {
                    self.take(person, &mut fx);
                }
            }
            Event::Leave(which) => {
                if let Some(person) = self.pick_person(which, |fate| fate != Fate::Done) {
                    let number = self.people[person].number;
                    self.queue.leave(number, now, &mut fx);
                    self.left(person);
                }
            }
            Event::Return(which) => {
                if let Some((id, role, conn, _)) = self.pick_held(which) {
                    self.put(Place::Held(role), id, conn, &mut fx);
                }
            }
            Event::Ready(which) => {
                if let Some((id, role, conn, _)) = self.pick_held(which) {
                    self.queue.begin_readying(Place::Held(role), now, &mut fx);
                    self.conns[id] = Where::Readying(conn);
                }
            }
            Event::ReadyEnds { which, well } => {
                if let Some((id, conn)) = self.pick_readying(which) {
                    if well {
                        self.put(Place::Readying, id, conn, &mut fx);
                    } else {
                        self.queue
                            .gone(Place::Readying, End::AtReturn, now, &mut fx);
                        self.after_loss();
                    }
                }
            }
            Event::Lose(which) => {
                if let Some((_, role, ..)) = self.pick_held(which) {
                    let place = Place::Held(role);
                    self.queue.gone(place, End::Lost, now, &mut fx);
                    self.after_loss();
                }
            }
            Event::Dead(which) => {
                if let Some((_, role, _, person)) = self.pick_held(which) {
                    let old = &self.people[person];
                    let (home, deadline, number) = (old.home, old.deadline, old.number);
                    self.after_loss();
                    self.come(role, home, deadline, Some(number), &mut fx);
                }
            }
            Event::Attempt => {
                if self.openers > 0 {
                    match self.queue.attempt(now) {
                        Attempt::Go => {
                            self.openers -= 1;
                            self.attempts.push(now);
                        }
                        Attempt::Pause(until) => assert!(until > now, "a pause that is over"),
                        Attempt::Stop => self.openers -= 1,
                    }
                }
            }
            Event::Opened { home } => {
                if self.attempts.pop().is_some() {
                    self.since = None;
                    self.ended[usize::from(home)] = false;
                    let id = self.conns.len();
                    let conn = TestConn { id, home };
                    self.homes.push(home);
                    match self.queue.opened(conn, None, now, &mut fx) {
                        Some(conn) => self.conns.push(Where::Readying(conn)),
                        None => {
                            self.conns.push(Where::Closed);
                            self.set_free(id);
                        }
                    }
                }
            }
            Event::Failed => {
                if let Some(started) = self.attempts.pop() {
                    self.since.get_or_insert(now);
                    let goes_on = self.queue.failed(started, error(), 1 << 20, now, &mut fx);
                    self.openers += u32::from(goes_on);
                    // One at a time.
                    assert!(self.closed || !goes_on || self.queue.openers() == 1);
                }
            }
            Event::GivenUp => {
                if self.attempts.pop().is_some() {
                    self.queue.given_up(true, now, &mut fx);
                } else if self.openers > 0 {
                    self.openers -= 1;
                    self.queue.given_up(false, now, &mut fx);
                }
            }
            Event::Time(ms) => {
                self.now += Duration::from_millis(ms);
                self.queue.tick(self.now, &mut fx);
            }
            Event::Retire(home) => {
                // The queue names those that it closes; all are free.
                self.queue.retire(home, now, &mut fx);
                for conn in &fx.close {
                    assert_eq!(conn.home, home);
                    assert!(matches!(self.conns[conn.id], Where::Free(_)));
                    self.conns[conn.id] = Where::Closed;
                }
                self.after_loss();
                self.ended[usize::from(home)] = true;
            }
            Event::Close => {
                self.closed = true;
                for conn in self.queue.close(now, &mut fx) {
                    if let Where::Granted(person) = self.conns[conn.id] {
                        self.people[person].fate = Fate::Refused;
                    }
                    let id = conn.id;
                    self.conns[id] = Where::Readying(conn);
                }
            }
        }
        self.serve();
        self.effects(fx);
        self.check();
    }

    fn come(
        &mut self,
        role: Role,
        home: u8,
        deadline: Deadline,
        old: Option<Number>,
        fx: &mut Effects<TestConn, usize>,
    ) {
        let index = self.people.len();
        let who = Newcomer {
            role,
            home,
            deadline,
            old,
        };
        let come = match old {
            None => self.queue.come(who, || index, self.now, fx),
            Some(_) => {
                let place = Place::Held(role);
                self.queue.gone_and_back(place, who, || index, self.now, fx)
            }
        };
        let mut person = Person {
            role,
            home,
            deadline,
            number: Number(0),
            fate: Fate::Waits,
            woken: false,
        };
        match come {
            Come::Waits(number) => {
                assert!(old.is_none_or(|old| old == number), "a new number");
                person.number = number;
                self.people.push(person);
            }
            Come::Refused(refusal) => {
                match refusal {
                    Refusal::Closed => assert!(self.closed),
                    Refusal::Down(e) => assert!(self.is_down() && e == error()),
                }
                person.fate = Fate::Done;
                self.people.push(person);
            }
            Come::Now(number, conn) => {
                // Served at once: only if the rules serve them at once.
                assert!(!self.closed);
                assert!(old.is_none_or(|old| old == number), "a new number");
                person.number = number;
                self.people.push(person);
                assert_eq!(self.first_to_serve(), Some(index), "somebody was first");
                assert_eq!(conn.id, self.pick(home), "another one was due");
                self.hold(index, conn);
            }
        }
    }

    fn hold(&mut self, person: usize, conn: TestConn) {
        let role = self.people[person].role;
        self.people[person].fate = Fate::Done;
        self.people[person].woken = false;
        self.granted_leases += u64::from(role == Role::Lease);
        let id = conn.id;
        self.conns[id] = Where::Held(role, conn, person);
    }

    fn take(&mut self, index: usize, fx: &mut Effects<TestConn, usize>) {
        let (number, fate) = (self.people[index].number, self.people[index].fate);
        let late = self.people[index].deadline.has_passed(self.now);
        match self.queue.take(number, self.now, fx) {
            Taken::Waits => {
                assert_eq!(fate, Fate::Waits);
                assert!(!late, "waits on after the deadline");
            }
            Taken::Granted(conn) => {
                assert_eq!(fate, Fate::Granted);
                assert!(!late, "granted after the deadline");
                let given = &self.conns[conn.id];
                assert!(matches!(given, Where::Granted(to) if *to == index));
                self.hold(index, conn);
            }
            Taken::Late => {
                assert!(late, "too early");
                assert!(matches!(fate, Fate::Late | Fate::Waits | Fate::Granted));
                self.late += u64::from(fate != Fate::Late);
                self.left(index);
            }
            Taken::Refused(refusal) => {
                assert_eq!(fate, Fate::Refused);
                assert!(self.closed || matches!(refusal, Refusal::Down(_)));
                self.left(index);
            }
        }
    }

    /// Somebody left; what they were granted is free again, or is closed if
    /// its worker has ended.
    fn left(&mut self, person: usize) {
        let mine = |place: &Where| matches!(place, Where::Granted(to) if *to == person);
        if let Some(id) = self.conns.iter().position(mine) {
            self.freed(id);
        }
        self.people[person].fate = Fate::Done;
        self.people[person].woken = false;
    }

    fn freed(&mut self, id: usize) {
        if self.ended[usize::from(self.homes[id])] {
            self.conns[id] = Where::Closed;
            self.after_loss();
        } else {
            self.set_free(id);
        }
    }

    fn put(&mut self, from: Place, id: usize, conn: TestConn, fx: &mut Effects<TestConn, usize>) {
        match self.queue.put(from, conn, self.now, fx) {
            Some(conn) => {
                assert!(self.closed);
                self.conns[id] = Where::Readying(conn);
            }
            None => self.freed(id),
        }
    }

    fn pick_person(&self, which: usize, fits: impl Fn(Fate) -> bool) -> Option<usize> {
        let found: Vec<usize> = (0..self.people.len())
            .filter(|i| fits(self.people[*i].fate))
            .collect();
        (!found.is_empty()).then(|| found[which % found.len()])
    }

    /// Takes a connection out of its holder's hands.
    fn pick_held(&mut self, which: usize) -> Option<(usize, Role, TestConn, usize)> {
        let held: Vec<usize> = (0..self.conns.len())
            .filter(|i| matches!(self.conns[*i], Where::Held(..)))
            .collect();
        let id = *held.get(which % held.len().max(1))?;
        match std::mem::replace(&mut self.conns[id], Where::Closed) {
            Where::Held(role, conn, person) => Some((id, role, conn, person)),
            _ => None,
        }
    }

    fn pick_readying(&mut self, which: usize) -> Option<(usize, TestConn)> {
        let readying: Vec<usize> = (0..self.conns.len())
            .filter(|i| matches!(self.conns[*i], Where::Readying(_)))
            .collect();
        let id = *readying.get(which % readying.len().max(1))?;
        match std::mem::replace(&mut self.conns[id], Where::Closed) {
            Where::Readying(conn) => Some((id, conn)),
            _ => None,
        }
    }

    /// Everybody does their part until nothing is left to do: whoever waits
    /// is served in the end, and every connection is free (or, once the pool
    /// is closed, gone).
    fn wind_down(&mut self) {
        for round in 0.. {
            assert!(round < 10_000, "it does not come to an end");
            for event in [
                Event::Attempt,
                Event::Opened { home: 0 },
                Event::Take(0),
                Event::Take(round),
                Event::Return(0),
                Event::ReadyEnds {
                    which: 0,
                    well: !self.closed,
                },
                Event::Time(5),
            ] {
                self.step(&event);
            }
            let quiet = self.people.iter().all(|person| person.fate == Fate::Done)
                && self.openers + count(self.attempts.len()) == 0;
            let place = |place: &Where| matches!(place, Where::Free(_) | Where::Closed);
            if quiet && self.conns.iter().all(place) {
                break;
            }
        }
        assert_eq!(self.queue.waiting(), 0);
        assert_eq!(self.queue.free(), self.queue.open());
        if self.closed {
            assert_eq!(self.queue.open(), 0);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1_500,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_queue_does_what_the_model_does(
        bound in 1..6_u32,
        events in prop::collection::vec(event(), 1..120),
        close in prop::option::weighted(0.3, 0..120_usize),
    ) {
        let mut model = Model::new(bound);
        for (i, event) in events.iter().enumerate() {
            if close == Some(i) {
                model.step(&Event::Close);
            }
            model.step(event);
        }
        model.wind_down();
    }
}

// ── The rules one by one ────────────────────────────────────────────────────

/// A queue whose connections are all open and free.
fn full(bound: u32, now: Instant) -> TestQueue {
    let mut queue = TestQueue::new(bound, PAUSES);
    for id in 0..bound as usize {
        assert_eq!(queue.reserve(), Ok(true));
        let conn = TestConn { id, home: 0 };
        let opened = queue.opened(conn, None, now, &mut Effects::default());
        assert_eq!(opened, None);
    }
    assert_eq!(queue.reserve(), Ok(false));
    queue
}

fn who(role: Role) -> Newcomer<u8> {
    Newcomer {
        role,
        home: 0,
        deadline: Deadline::NONE,
        old: None,
    }
}

fn now_one(come: Come<TestConn>) -> (Number, TestConn) {
    match come {
        Come::Now(number, conn) => (number, conn),
        other => panic!("not at once: {other:?}"),
    }
}

fn waits(come: Come<TestConn>) -> Number {
    match come {
        Come::Waits(number) => number,
        other => panic!("does not wait: {other:?}"),
    }
}

#[test]
fn leases_leave_one_connection_to_the_others() {
    let now = Instant::now();
    let mut fx = Effects::default();
    let mut queue = full(3, now);
    for _ in 0..2 {
        now_one(queue.come(who(Role::Lease), || 0, now, &mut fx));
    }
    let third = waits(queue.come(who(Role::Lease), || 1, now, &mut fx));
    assert_eq!(queue.free(), 1);
    // Passes the lease, which cannot have it: that is no overtaking.
    let (_, conn) = now_one(queue.come(who(Role::Lane), || 2, now, &mut fx));
    assert!(matches!(queue.take(third, now, &mut fx), Taken::Waits));
    queue.put(Place::Held(Role::Lane), conn, now, &mut fx);
    assert!(matches!(queue.take(third, now, &mut fx), Taken::Waits));
    assert_eq!(queue.totals().overtakings, 0);
}

#[test]
fn a_pool_of_one_serves_a_lease() {
    let now = Instant::now();
    let mut queue = full(1, now);
    now_one(queue.come(who(Role::Lease), || 0, now, &mut Effects::default()));
}

/// Everybody's connection turns out dead: the first is first again.
#[test]
fn who_comes_back_keeps_the_place() {
    let now = Instant::now();
    let mut fx = Effects::default();
    let mut queue = full(3, now);
    let (first, _) = now_one(queue.come(who(Role::Lease), || 0, now, &mut fx));
    let (second, _) = now_one(queue.come(who(Role::Lease), || 1, now, &mut fx));
    let (_, _) = now_one(queue.come(who(Role::Lane), || 2, now, &mut fx));
    let later = waits(queue.come(who(Role::Lease), || 3, now, &mut fx));
    let back = |old| Newcomer {
        old: Some(old),
        ..who(Role::Lease)
    };
    let place = Place::Held(Role::Lease);
    // In the wrong order, and both before the one who came later.
    let come = queue.gone_and_back(place, back(second), || 4, now, &mut fx);
    assert_eq!(waits(come), second);
    let come = queue.gone_and_back(place, back(first), || 5, now, &mut fx);
    assert_eq!(waits(come), first);
    let mut served = Vec::new();
    for id in 3..5 {
        assert_eq!(queue.attempt(now), Attempt::Go);
        fx.wake.clear();
        queue.opened(TestConn { id, home: 0 }, None, now, &mut fx);
        served.extend(fx.wake.iter().copied());
    }
    assert_eq!(served, [5, 4], "in the order of their old numbers");
    assert!(matches!(queue.take(later, now, &mut fx), Taken::Waits));
    assert_eq!(queue.totals().overtakings, 0);
}

/// Pauses grow up to the longest, each less at most half of it, and a
/// success forgets them.
/// A lease that lost its connection, and whose wait for another ended at a
/// deadline, comes back later under its old number. Meanwhile younger ones
/// have all that leases may have. When one of them loses its connection too
/// and comes back, there is room for one lease, and a free connection: it is
/// for the older.
#[test]
fn who_comes_back_does_not_pass_an_older_one_who_did() {
    let now = Instant::now();
    let mut fx = Effects::default();
    let mut queue = full(3, now);
    let lease = |old| Newcomer {
        old,
        ..who(Role::Lease)
    };
    let (oldest, _lost) = now_one(queue.come(lease(None), || 0, now, &mut fx));
    queue.gone(Place::Held(Role::Lease), End::Lost, now, &mut fx);
    let (_, _held) = now_one(queue.come(lease(None), || 1, now, &mut fx));
    // One more is opened for whoever is next.
    assert_eq!(queue.free(), 1);
    assert!(queue.reserve().unwrap());
    let conn = TestConn { id: 9, home: 0 };
    assert!(queue.opened(conn, Some(Role::Lane), now, &mut fx).is_some());
    let (younger, _held) = now_one(queue.come(lease(None), || 2, now, &mut fx));
    let conn = TestConn { id: 9, home: 0 };
    queue.put(Place::Held(Role::Lane), conn, now, &mut fx);
    assert_eq!((queue.held(Role::Lease), queue.free()), (2, 1));

    assert_eq!(
        waits(queue.come(lease(Some(oldest)), || 3, now, &mut fx)),
        oldest
    );
    let back = lease(Some(younger));
    let place = Place::Held(Role::Lease);
    let come = queue.gone_and_back(place, back, || 4, now, &mut fx);
    assert_eq!(waits(come), younger);
    assert!(matches!(
        queue.take(oldest, now, &mut fx),
        Taken::Granted(_)
    ));
    assert!(matches!(queue.take(younger, now, &mut fx), Taken::Waits));
    assert_eq!(queue.totals().overtakings, 0);
}

#[test]
fn pauses_double_after_each_failure() {
    let mut now = Instant::now();
    let mut fx = Effects::default();
    let pauses = Pauses {
        patience: ms(60_000),
        ..PAUSES
    };
    let mut queue = TestQueue::new(1, pauses);
    waits(queue.come(who(Role::Lane), || 0, now, &mut fx));
    assert_eq!(fx.openers, 1);
    for (random, expected) in [
        (0, 50),
        (0, 100),
        (u32::MAX, 100),
        (0, 400),
        (u32::MAX, 200),
        (0, 400),
    ] {
        assert_eq!(queue.attempt(now), Attempt::Go);
        assert!(queue.failed(now, error(), random, now, &mut fx));
        let Attempt::Pause(until) = queue.attempt(now) else {
            panic!("no pause");
        };
        assert_eq!(until - now, ms(expected));
        now = until;
    }
    assert_eq!(queue.attempt(now), Attempt::Go);
    let given = queue.opened(TestConn { id: 0, home: 0 }, None, now, &mut fx);
    assert_eq!(given, None);
    queue.gone(Place::Held(Role::Lane), End::Lost, now, &mut fx);
    waits(queue.come(who(Role::Lane), || 0, now, &mut fx));
    assert_eq!(queue.attempt(now), Attempt::Go);
    assert!(queue.failed(now, error(), 0, now, &mut fx));
    assert_eq!(queue.attempt(now), Attempt::Pause(now + ms(50)));
}

/// While the database is down everybody is told at once, nobody has to come
/// for the attempts to go on, and one that succeeds ends it.
#[test]
fn down_until_an_attempt_succeeds() {
    let start = Instant::now();
    let mut fx = Effects::default();
    let mut queue = TestQueue::new(2, PAUSES);
    let early = waits(queue.come(who(Role::Lane), || 0, start, &mut fx));
    assert_eq!(queue.attempt(start), Attempt::Go);
    assert!(queue.failed(start, error(), 0, start, &mut fx));

    let before = start + ms(999);
    queue.tick(before, &mut fx);
    assert!(matches!(queue.take(early, before, &mut fx), Taken::Waits));
    let down = start + ms(1_000);
    assert_eq!(queue.down_at(), Some(down));
    queue.tick(down, &mut fx);
    let Taken::Refused(refusal) = queue.take(early, down, &mut fx) else {
        panic!("not refused");
    };
    assert_eq!(refusal, Refusal::Down(error()));
    let come = queue.come(who(Role::Lease), || 0, down, &mut fx);
    assert!(matches!(come, Come::Refused(Refusal::Down(_))));

    assert_eq!(queue.waiting(), 0);
    assert_eq!(queue.attempt(down), Attempt::Go, "although nobody waits");
    queue.opened(TestConn { id: 0, home: 0 }, None, down, &mut fx);
    now_one(queue.come(who(Role::Lease), || 0, down, &mut fx));
}

/// A failed attempt, "too many clients" say, tells nobody while another
/// connection is open: whoever waits will have that one.
#[test]
fn a_failure_beside_an_open_connection_fails_nobody() {
    let start = Instant::now();
    let mut fx = Effects::default();
    let mut queue = TestQueue::new(2, PAUSES);
    let first = waits(queue.come(who(Role::Lane), || 0, start, &mut fx));
    assert_eq!(queue.attempt(start), Attempt::Go);
    queue.opened(TestConn { id: 0, home: 0 }, None, start, &mut fx);
    let Taken::Granted(conn) = queue.take(first, start, &mut fx) else {
        panic!("not granted");
    };
    let second = waits(queue.come(who(Role::Lane), || 1, start, &mut fx));
    assert_eq!(queue.attempt(start), Attempt::Go);
    assert!(queue.failed(start, error(), 0, start, &mut fx));
    let late = start + ms(60_000);
    queue.tick(late, &mut fx);
    assert!(matches!(queue.take(second, late, &mut fx), Taken::Waits));
    queue.put(Place::Held(Role::Lane), conn, late, &mut fx);
    let taken = queue.take(second, late, &mut fx);
    assert!(matches!(taken, Taken::Granted(_)));
    assert_eq!(queue.attempt(late), Attempt::Stop, "nobody needs it");
}
