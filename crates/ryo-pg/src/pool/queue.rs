//! The queue: who gets a connection, and when one is opened.
//!
//! Pure bookkeeping. It holds no socket and reads no clock: a connection is a
//! value of type `C` that it hands on, a waiter leaves a `W` by which it can
//! be woken, and every call is given the time. So its rules can be tested
//! against a model over random orders of events (the tests below).
//!
//! # What it keeps true
//!
//! - Every connection is in one place: free, held by a lease, a lane or a
//!   description, or being made ready. Those and the ones being opened are
//!   never more than the bound.
//! - No connection is free while somebody waits whom it would serve.
//! - Of the waiters who can be served now the one with the lowest number is.
//!   Leases can be served only while they hold at most all connections but
//!   one (in a pool of one: none), and the others may then pass them. Every
//!   other time that a waiter is passed is counted ([`Totals::overtakings`]).
//!
//! # Data structure
//!
//! Two maps ordered by number, one for the leases and one for everybody else.
//! Who is next is the lower of the two first entries, or the first of the
//! second map while the leases are at their limit; so no waiter is searched
//! for, and one that leaves from the middle or comes back under its old
//! number costs a lookup. Rejected: *one list*, where the lanes behind a
//! thousand leases that wait on their limit would be looked for each time;
//! *a semaphore for each role*, which cannot say who came first.

use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

use smallvec::SmallVec;

use crate::api::{DbError, Deadline};

/// A place in the order of arrival. A lower number is served first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Number(u64);

/// What a connection is wanted for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// One turn's transaction.
    Lease,
    /// The shared statements of one worker.
    Lane,
    /// The description of one statement.
    Description,
}

/// Where a connection is that is open and not free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// In somebody's hands.
    Held(Role),
    /// Being made ready again, or saying goodbye.
    Readying,
}

/// Why a connection is no more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum End {
    /// It broke, or had to be broken off, in use.
    Lost,
    /// It came back and could not be made ready again.
    AtReturn,
    /// The pool, or the worker that opened it, has ended.
    Over,
}

/// A connection, as far as the queue knows one: it has a home, the worker
/// that opened it.
pub(crate) trait Homed {
    type Home: Copy + PartialEq;
    fn home(&self) -> Self::Home;
}

/// Why nobody is served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The database is down: the error of the last attempt to reach it.
    Down(DbError),
    /// The pool was closed.
    Closed,
}

/// Who comes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Newcomer<H> {
    pub role: Role,
    pub home: H,
    pub deadline: Deadline,
    /// The number of one who was served before and comes back.
    pub old: Option<Number>,
}

/// The answer to a newcomer.
#[derive(Debug)]
pub(crate) enum Come<C> {
    Now(Number, C),
    Waits(Number),
    Refused(Refusal),
}

/// The answer to a waiter that asks again.
#[derive(Debug)]
pub(crate) enum Taken<C> {
    Waits,
    Granted(C),
    /// Its deadline has passed.
    Late,
    Refused(Refusal),
}

/// What one who is to open a connection does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attempt {
    /// Try now.
    Go,
    /// Wait until then, call [`Queue::tick`], and ask again.
    Pause(Instant),
    /// There is no need. (It is no longer counted.)
    Stop,
}

/// What is left to do once the lock is released.
pub(crate) struct Effects<C, W> {
    /// Waiters that have an answer.
    pub wake: SmallVec<[W; 2]>,
    /// Connections to close.
    pub close: Vec<C>,
    /// How many more are to open a connection; they are counted already.
    pub openers: u32,
    /// Whether one who pauses before an attempt is to ask again now: the
    /// pause has become shorter, or there is no reason for it any more.
    pub sooner: bool,
}

impl<C, W> Default for Effects<C, W> {
    fn default() -> Self {
        Effects {
            wake: SmallVec::new(),
            close: Vec::new(),
            openers: 0,
            sooner: false,
        }
    }
}

/// No pause is longer, whatever the limits say.
const A_DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The times of [`Limits`](super::Limits) that the queue needs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pauses {
    /// After the first failed attempt.
    pub first: Duration,
    /// The longest.
    pub longest: Duration,
    /// How long attempts fail before those who wait are told.
    pub patience: Duration,
}

/// Counted since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    pub leases: u64,
    pub late: u64,
    pub opened: u64,
    pub failed: u64,
    pub lost: u64,
    pub closed_at_return: u64,
    pub overtakings: u64,
}

struct Waiter<H, W> {
    role: Role,
    home: H,
    deadline: Deadline,
    /// Whether it was served before, and comes back.
    back: bool,
    wake: W,
}

enum Answer<C> {
    Granted {
        conn: C,
        deadline: Deadline,
        back: bool,
    },
    Late,
    Refused(Refusal),
}

/// The attempts have failed since the last one that did not.
struct Failing {
    error: DbError,
    /// The time from which patience counts: of the first failure, or of the
    /// loss of the last connection if that came later.
    since: Instant,
    /// When the last failure was noted.
    last: Instant,
    pause: Duration,
    /// No attempt before then.
    not_before: Instant,
}

pub(crate) struct Queue<C: Homed, W> {
    bound: u32,
    pauses: Pauses,
    /// The one used last is at the end.
    free: Vec<C>,
    leased: u32,
    lanes: u32,
    describing: u32,
    readying: u32,
    /// Those who are to open a connection, whether they pause or try.
    openers: u32,
    /// Those of them who try. This is what counts against the bound.
    opening: u32,
    next: u64,
    leases: BTreeMap<Number, Waiter<C::Home, W>>,
    others: BTreeMap<Number, Waiter<C::Home, W>>,
    /// For waiters that have an answer and have not taken it.
    answers: BTreeMap<Number, (Role, Answer<C>)>,
    /// Workers that have ended, for the connections of theirs that are still
    /// out. Empty whenever none is.
    ended: Vec<C::Home>,
    failing: Option<Failing>,
    closed: bool,
    totals: Totals,
}

impl<C: Homed, W> Queue<C, W> {
    pub(crate) fn new(bound: u32, mut pauses: Pauses) -> Queue<C, W> {
        // So that there is a time at which each of them ends.
        pauses.longest = pauses.longest.min(A_DAY);
        pauses.first = pauses.first.min(pauses.longest);
        Queue {
            bound,
            pauses,
            free: Vec::new(),
            leased: 0,
            lanes: 0,
            describing: 0,
            readying: 0,
            openers: 0,
            opening: 0,
            next: 0,
            leases: BTreeMap::new(),
            others: BTreeMap::new(),
            answers: BTreeMap::new(),
            ended: Vec::new(),
            failing: None,
            closed: false,
            totals: Totals::default(),
        }
    }

    // ── Reading ─────────────────────────────────────────────────────────────

    pub(crate) fn bound(&self) -> u32 {
        self.bound
    }

    pub(crate) fn open(&self) -> u32 {
        count(self.free.len()) + self.leased + self.lanes + self.describing + self.readying
    }

    pub(crate) fn opening(&self) -> u32 {
        self.opening
    }

    pub(crate) fn openers(&self) -> u32 {
        self.openers
    }

    pub(crate) fn free(&self) -> u32 {
        count(self.free.len())
    }

    pub(crate) fn held(&self, role: Role) -> u32 {
        match role {
            Role::Lease => self.leased,
            Role::Lane => self.lanes,
            Role::Description => self.describing,
        }
    }

    pub(crate) fn readying(&self) -> u32 {
        self.readying
    }

    pub(crate) fn waiting(&self) -> u32 {
        count(self.leases.len() + self.others.len())
    }

    pub(crate) fn totals(&self) -> Totals {
        self.totals
    }

    /// The number of waiters whom a free connection would serve now.
    pub(crate) fn servable(&self) -> u32 {
        count(self.leases.len()).min(self.lease_room()) + count(self.others.len())
    }

    /// The error that everybody gets while the database is down.
    fn down(&self, now: Instant) -> Option<&DbError> {
        let failing = self.failing.as_ref()?;
        (self.down_at()? <= now).then_some(&failing.error)
    }

    /// When those who wait are to be told, unless an attempt succeeds. Also
    /// a time that has passed.
    pub(crate) fn down_at(&self) -> Option<Instant> {
        let failing = self.failing.as_ref()?;
        match self.open() {
            // Never, if there is no such time.
            0 => failing.since.checked_add(self.pauses.patience),
            _ => None,
        }
    }

    /// How many more leases there may be: they never hold the last
    /// connection of two or more, which is kept for whoever has a lease and
    /// runs a statement outside its transaction.
    fn lease_room(&self) -> u32 {
        let most = if self.bound > 1 { self.bound - 1 } else { 1 };
        most.saturating_sub(self.leased)
    }

    fn has_room(&self, role: Role) -> bool {
        role != Role::Lease || self.lease_room() > 0
    }

    // ── Waiting ─────────────────────────────────────────────────────────────

    /// Somebody wants a connection. (Whether the deadline has passed already
    /// is for the caller to look at.)
    pub(crate) fn come(
        &mut self,
        who: Newcomer<C::Home>,
        wake: impl FnOnce() -> W,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> Come<C> {
        if self.closed {
            // One who comes back may have had the last connection.
            self.settle(now, fx);
            return Come::Refused(Refusal::Closed);
        }
        if let Some(error) = self.down(now) {
            let error = error.clone();
            // The worker of an opener may have ended: then this one opens.
            self.settle(now, fx);
            return Come::Refused(Refusal::Down(error));
        }
        let number = who.old.unwrap_or_else(|| {
            self.next += 1;
            Number(self.next)
        });
        // The way without a waiter. A free connection means that nobody waits
        // whom it would serve, but for one who waits under an older number
        // than this one, and whom `gone_and_back` has just made room for.
        if self.has_room(who.role) && !self.free.is_empty() && !self.is_passed_by(number) {
            let conn = self.pick(who.home);
            self.hold(who.role);
            self.note_lease(who.role, who.old.is_some());
            return Come::Now(number, conn);
        }
        let waiter = Waiter {
            role: who.role,
            home: who.home,
            deadline: who.deadline,
            back: who.old.is_some(),
            wake: wake(),
        };
        self.line(who.role).insert(number, waiter);
        self.settle(now, fx);
        Come::Waits(number)
    }

    /// The answer for a waiter. `Waits` if there is none; after any other it
    /// is no longer known here.
    pub(crate) fn take(
        &mut self,
        number: Number,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> Taken<C> {
        match self.answers.remove(&number) {
            Some((
                role,
                Answer::Granted {
                    conn,
                    deadline,
                    back,
                },
            )) => {
                if deadline.has_passed(now) {
                    self.totals.late += 1;
                    self.pass_on(role, conn, now, fx);
                    return Taken::Late;
                }
                self.note_lease(role, back);
                Taken::Granted(conn)
            }
            Some((_, Answer::Late)) => Taken::Late,
            Some((_, Answer::Refused(refusal))) => Taken::Refused(refusal),
            None => {
                let waiter = self.waiter(number);
                if !waiter.is_some_and(|waiter| waiter.deadline.has_passed(now)) {
                    return Taken::Waits;
                }
                self.totals.late += 1;
                self.leave(number, now, fx);
                Taken::Late
            }
        }
    }

    /// A waiter leaves. What it was given goes to the next.
    pub(crate) fn leave(&mut self, number: Number, now: Instant, fx: &mut Effects<C, W>) {
        match self.answers.remove(&number) {
            Some((role, Answer::Granted { conn, .. })) => self.pass_on(role, conn, now, fx),
            Some(_) => {}
            None => {
                if self.leases.remove(&number).is_none() {
                    self.others.remove(&number);
                }
                self.settle(now, fx);
            }
        }
    }

    /// Replaces what a waiter is woken by, if it still waits.
    pub(crate) fn rewake(&mut self, number: Number, wake: impl FnOnce(&mut W)) {
        let waiter = match self.leases.get_mut(&number) {
            Some(waiter) => Some(waiter),
            None => self.others.get_mut(&number),
        };
        if let Some(waiter) = waiter {
            wake(&mut waiter.wake);
        }
    }

    /// Moves a waiter forward to the place `old`, which was its own before.
    /// The number it has from now on.
    pub(crate) fn move_up(&mut self, number: Number, old: Number) -> Number {
        if old < number
            && let Some(waiter) = self.others.remove(&number)
        {
            self.others.insert(old, waiter);
            return old;
        }
        number
    }

    fn waiter(&self, number: Number) -> Option<&Waiter<C::Home, W>> {
        self.leases
            .get(&number)
            .or_else(|| self.others.get(&number))
    }

    fn line(&mut self, role: Role) -> &mut BTreeMap<Number, Waiter<C::Home, W>> {
        match role {
            Role::Lease => &mut self.leases,
            Role::Lane | Role::Description => &mut self.others,
        }
    }

    // ── Connections ─────────────────────────────────────────────────────────

    /// A connection comes back, fit for anybody. Once the pool is closed it
    /// is given back to the caller, who says goodbye with it and then calls
    /// [`Queue::gone`] with [`Place::Readying`].
    pub(crate) fn put(
        &mut self,
        from: Place,
        conn: C,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> Option<C> {
        self.vacate(from);
        if self.closed {
            self.readying += 1;
            return Some(conn);
        }
        if self.ended.contains(&conn.home()) {
            fx.close.push(conn);
            self.note_none_open(now, fx);
        } else {
            self.free.push(conn);
        }
        self.settle(now, fx);
        None
    }

    /// What was granted and not taken goes to the next.
    fn pass_on(&mut self, role: Role, conn: C, now: Instant, fx: &mut Effects<C, W>) {
        // `close` leaves nothing granted, so none comes back here.
        if let Some(conn) = self.put(Place::Held(role), conn, now, fx) {
            fx.close.push(conn);
            self.gone(Place::Readying, End::Over, now, fx);
        }
    }

    /// A connection is to be made ready before anybody has it.
    pub(crate) fn begin_readying(&mut self, from: Place, now: Instant, fx: &mut Effects<C, W>) {
        self.vacate(from);
        self.readying += 1;
        self.settle(now, fx);
    }

    /// A connection was closed.
    pub(crate) fn gone(&mut self, from: Place, end: End, now: Instant, fx: &mut Effects<C, W>) {
        self.strike(from, end, now, fx);
        self.settle(now, fx);
    }

    /// A connection was closed, and its holder, who has sent nothing on it,
    /// comes back in the same step: nobody who came later gets in between.
    pub(crate) fn gone_and_back(
        &mut self,
        from: Place,
        who: Newcomer<C::Home>,
        wake: impl FnOnce() -> W,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> Come<C> {
        self.strike(from, End::Lost, now, fx);
        self.come(who, wake, now, fx)
    }

    fn strike(&mut self, from: Place, end: End, now: Instant, fx: &mut Effects<C, W>) {
        self.vacate(from);
        match end {
            End::Lost => self.totals.lost += 1,
            End::AtReturn => self.totals.closed_at_return += 1,
            End::Over => {}
        }
        self.note_none_open(now, fx);
    }

    /// Patience and the pauses begin anew when the last connection goes:
    /// failures before that ("too many clients", an hour ago) said nothing of
    /// a restart that begins now, and with the long pause that they had grown
    /// to it would be seen.
    fn note_none_open(&mut self, now: Instant, fx: &mut Effects<C, W>) {
        if self.open() == 0
            && let Some(failing) = &mut self.failing
        {
            failing.since = now;
            failing.pause = Duration::ZERO;
            failing.not_before = failing.not_before.min(now + self.pauses.first);
            fx.sooner = true;
        }
    }

    fn hold(&mut self, role: Role) {
        match role {
            Role::Lease => self.leased += 1,
            Role::Lane => self.lanes += 1,
            Role::Description => self.describing += 1,
        }
    }

    fn vacate(&mut self, place: Place) {
        let count = match place {
            Place::Held(Role::Lease) => &mut self.leased,
            Place::Held(Role::Lane) => &mut self.lanes,
            Place::Held(Role::Description) => &mut self.describing,
            Place::Readying => &mut self.readying,
        };
        debug_assert!(*count > 0, "nothing is {place:?}");
        *count = count.saturating_sub(1);
    }

    /// The free connection for a worker: one that it opened, the last used
    /// first, else the last used of all. There is one.
    fn pick(&mut self, home: C::Home) -> C {
        let own = self.free.iter().rposition(|conn| conn.home() == home);
        let last = self.free.len() - 1;
        self.free.remove(own.unwrap_or(last))
    }

    // ── Opening ─────────────────────────────────────────────────────────────

    /// What an opener does next. After `Go` it says how that ended:
    /// [`Queue::opened`], [`Queue::failed`] or [`Queue::given_up`].
    pub(crate) fn attempt(&mut self, now: Instant) -> Attempt {
        let next = match &self.failing {
            _ if self.closed => Attempt::Stop,
            // Others that try already serve as many.
            None if self.servable() <= self.opening => Attempt::Stop,
            Some(_) if !self.keeps_trying() => Attempt::Stop,
            // One at a time: another one pauses already.
            Some(_) if self.openers - self.opening > 1 => Attempt::Stop,
            _ if self.open() + self.opening >= self.bound => Attempt::Stop,
            Some(failing) if now < failing.not_before => {
                let told = self.down_at().filter(|at| *at > now);
                Attempt::Pause(told.map_or(failing.not_before, |at| at.min(failing.not_before)))
            }
            _ => Attempt::Go,
        };
        match next {
            Attempt::Go => self.opening += 1,
            Attempt::Stop => self.openers -= 1,
            Attempt::Pause(_) => {}
        }
        next
    }

    /// Whether attempts go on after a failure: for somebody who waits, and
    /// for nobody while no connection is open, so that whoever comes next
    /// finds the database's state known.
    fn keeps_trying(&self) -> bool {
        self.open() == 0 || self.servable() > 0
    }

    /// Room for one attempt that nobody waits for; `None` if there is none.
    pub(crate) fn reserve(&mut self) -> Result<bool, Refusal> {
        if self.closed {
            return Err(Refusal::Closed);
        }
        let room = self.open() + self.opening < self.bound;
        if room {
            self.openers += 1;
            self.opening += 1;
        }
        Ok(room)
    }

    /// An attempt has succeeded: the opener's work is over. `place` is
    /// `None` for a connection that is for whoever waits, and otherwise
    /// where it is kept for now. What comes back is as for [`Queue::put`].
    pub(crate) fn opened(
        &mut self,
        conn: C,
        keep: Option<Role>,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> Option<C> {
        self.opening -= 1;
        self.openers -= 1;
        self.totals.opened += 1;
        fx.sooner |= self.failing.take().is_some();
        // Its home is there, whatever ended under the same name before.
        self.welcome(conn.home());
        match keep {
            Some(role) => {
                self.hold(role);
                self.settle(now, fx);
                Some(conn)
            }
            None => {
                self.readying += 1;
                self.put(Place::Readying, conn, now, fx)
            }
        }
    }

    /// An attempt that began at `started` has failed. Whether the opener
    /// goes on (and asks [`Queue::attempt`] again); otherwise it is no longer
    /// counted. `random` shortens the pause, so that the instances of a
    /// program do not all come back at once.
    pub(crate) fn failed(
        &mut self,
        started: Instant,
        error: DbError,
        random: u32,
        now: Instant,
        fx: &mut Effects<C, W>,
    ) -> bool {
        self.opening -= 1;
        self.totals.failed += 1;
        let Pauses { first, longest, .. } = self.pauses;
        let (since, pause) = match &self.failing {
            None => (now, first),
            // It ran beside the one whose failure was noted: one failure.
            Some(before) if started < before.last => (before.since, before.pause.max(first)),
            Some(before) => (before.since, (before.pause * 2).max(first).min(longest)),
        };
        // Up to half of it.
        let less = (pause / 2).mul_f64(f64::from(random) / f64::from(u32::MAX));
        self.failing = Some(Failing {
            error,
            since,
            last: now,
            pause,
            not_before: now + pause - less,
        });
        let goes_on = !self.closed && self.openers == 1 && self.keeps_trying();
        if !goes_on {
            self.openers -= 1;
        }
        self.settle(now, fx);
        goes_on
    }

    /// An opener ends before its work does. Another one is asked for if
    /// there is need.
    pub(crate) fn given_up(&mut self, attempting: bool, now: Instant, fx: &mut Effects<C, W>) {
        self.openers -= 1;
        self.opening -= u32::from(attempting);
        self.settle(now, fx);
    }

    /// An attempt outside the turn of the openers has failed
    /// ([`Queue::reserve`]). The one who made it has the error, and nobody
    /// else is told.
    pub(crate) fn failed_alone(&mut self, now: Instant, fx: &mut Effects<C, W>) {
        self.totals.failed += 1;
        self.given_up(true, now, fx);
    }

    /// Nobody is there who could open; the next to come will ask again.
    pub(crate) fn decline(&mut self, openers: u32) {
        self.openers -= openers;
    }

    /// Time has passed.
    pub(crate) fn tick(&mut self, now: Instant, fx: &mut Effects<C, W>) {
        self.settle(now, fx);
    }

    // ── Ends ────────────────────────────────────────────────────────────────

    /// Nobody is served any more. The connections nobody has are given to
    /// the caller, who says goodbye with each and then calls [`Queue::gone`]
    /// with [`Place::Readying`].
    pub(crate) fn close(&mut self, now: Instant, fx: &mut Effects<C, W>) -> Vec<C> {
        self.closed = true;
        let mut left = std::mem::take(&mut self.free);
        let answers = std::mem::take(&mut self.answers);
        for (number, (role, answer)) in answers {
            let answer = match answer {
                Answer::Granted { conn, .. } => {
                    self.vacate(Place::Held(role));
                    left.push(conn);
                    Answer::Refused(Refusal::Closed)
                }
                other => other,
            };
            self.answers.insert(number, (role, answer));
        }
        self.readying += count(left.len());
        self.settle(now, fx);
        left
    }

    /// A worker has ended, and what it opened cannot be relied on.
    pub(crate) fn retire(&mut self, home: C::Home, now: Instant, fx: &mut Effects<C, W>) {
        self.ended.push(home);
        let (gone, kept) = std::mem::take(&mut self.free)
            .into_iter()
            .partition::<Vec<C>, _>(|conn| conn.home() == home);
        self.free = kept;
        if !gone.is_empty() {
            // Otherwise it takes nothing with it, and says nothing of the
            // database.
            fx.close.extend(gone);
            self.note_none_open(now, fx);
        }
        self.settle(now, fx);
    }

    /// A worker has begun.
    pub(crate) fn welcome(&mut self, home: C::Home) {
        self.ended.retain(|ended| *ended != home);
    }

    // ── The rules ───────────────────────────────────────────────────────────

    /// Brings about what the module says is always true. The last step of
    /// every change.
    fn settle(&mut self, now: Instant, fx: &mut Effects<C, W>) {
        if self.closed {
            self.refuse_all(&Refusal::Closed, fx);
        } else if let Some(error) = self.down(now) {
            let refusal = Refusal::Down(error.clone());
            self.refuse_all(&refusal, fx);
        }
        while !self.free.is_empty()
            && let Some(number) = self.first(now, fx)
        {
            self.grant(number, fx);
        }
        if self.open() == self.free() {
            self.ended.clear();
        }
        let openers = self.openers_wanted();
        self.openers += openers;
        fx.openers += openers;
    }

    fn openers_wanted(&self) -> u32 {
        if self.closed {
            return 0;
        }
        match self.failing {
            None => {
                let room = self.bound.saturating_sub(self.open() + self.openers);
                room.min(self.servable().saturating_sub(self.openers))
            }
            Some(_) => {
                let needed = self.openers == 0 && self.keeps_trying() && self.open() < self.bound;
                u32::from(needed)
            }
        }
    }

    fn refuse_all(&mut self, refusal: &Refusal, fx: &mut Effects<C, W>) {
        let leases = std::mem::take(&mut self.leases);
        let others = std::mem::take(&mut self.others);
        for (number, waiter) in leases.into_iter().chain(others) {
            let answer = Answer::Refused(refusal.clone());
            self.answers.insert(number, (waiter.role, answer));
            fx.wake.push(waiter.wake);
        }
    }

    /// The waiter that a free connection goes to. Those before it whose
    /// deadline has passed are told so.
    fn first(&mut self, now: Instant, fx: &mut Effects<C, W>) -> Option<Number> {
        loop {
            let lease = match self.lease_room() {
                0 => None,
                _ => self.leases.first_key_value(),
            };
            let (number, waiter) = match (lease, self.others.first_key_value()) {
                (Some(lease), Some(other)) if lease.0 < other.0 => lease,
                (lease, other) => other.or(lease)?,
            };
            let number = *number;
            if !waiter.deadline.has_passed(now) {
                return Some(number);
            }
            let role = waiter.role;
            if let Some(waiter) = self.line(role).remove(&number) {
                self.totals.late += 1;
                self.answers.insert(number, (role, Answer::Late));
                fx.wake.push(waiter.wake);
            }
        }
    }

    fn grant(&mut self, number: Number, fx: &mut Effects<C, W>) {
        self.note_overtaking(number);
        let lease = self.leases.remove(&number);
        let Some(waiter) = lease.or_else(|| self.others.remove(&number)) else {
            return;
        };
        let conn = self.pick(waiter.home);
        self.hold(waiter.role);
        let answer = Answer::Granted {
            conn,
            deadline: waiter.deadline,
            back: waiter.back,
        };
        self.answers.insert(number, (waiter.role, answer));
        fx.wake.push(waiter.wake);
    }

    /// Counts a lease that is granted, once, however many connections it goes
    /// through before it finds one that is alive.
    fn note_lease(&mut self, role: Role, back: bool) {
        self.totals.leases += u64::from(role == Role::Lease && !back);
    }

    /// Counts it if a waiter before `number` could have been served. Never
    /// happens: this looks at the outcome, not at how it came about.
    fn note_overtaking(&mut self, number: Number) {
        self.totals.overtakings += u64::from(self.is_passed_by(number));
    }

    /// Whether somebody waits who could be served and came before `number`.
    fn is_passed_by(&self, number: Number) -> bool {
        let before = |line: &BTreeMap<Number, Waiter<C::Home, W>>| {
            line.first_key_value().is_some_and(|(n, _)| *n < number)
        };
        before(&self.others) || (self.lease_room() > 0 && before(&self.leases))
    }
}

impl<C: Homed, W> fmt::Debug for Queue<C, W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Queue")
            .field("bound", &self.bound)
            .field("free", &self.free.len())
            .field("leased", &self.leased)
            .field("lanes", &self.lanes)
            .field("describing", &self.describing)
            .field("readying", &self.readying)
            .field("openers", &self.openers)
            .field("opening", &self.opening)
            .field("waiting", &self.waiting())
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

fn count(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
