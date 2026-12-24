//! Random programs (§11.5, §11.6, §9.6). They run in the deterministic
//! executor, and what happened is compared with what a second reading of the
//! rules says; and they are dropped at each of their polls.
//!
//! The model knows no tasks, wakers or queues. It works a program out by
//! recursion over the time: when each step ends and how, given when signals
//! arrive. A task that misses a limit is worked out again, with that limit
//! known. Every sleep and every signal has a time of its own out of a large
//! range, so that no two things happen at once by chance and the order in
//! which ready tasks run decides nothing.

mod task_support;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::task::Poll;

use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, Fault, FaultKind, NativeCx, SignalKind, Status,
};
use ryo_rt::signal::Moment;
use ryo_rt::task::testing::{Orders, Sim, every_order};
use ryo_rt::task::{Task, TurnBuilder, TurnEnd, TurnFailure, TurnKind};
use task_support::*;

// ── Programs ───────────────────────────────────────────────────────────────

/// One statement and its number, which is written down when it has ended well.
type Line = (u32, S);
type Body = Vec<Line>;

#[derive(Clone, Debug)]
enum S {
    /// Waits for so many milliseconds.
    Nap(u64),
    /// The start of an iteration.
    Check,
    A,
    B,
    Fault,
    /// A statement that asks for another run.
    Again,
    Defer(Body),
    Frame(Body),
    /// The same through a native that calls back.
    Native(Body),
    Catch(Body),
    /// The number of each branch's task, and its code.
    Parallel(Vec<(u32, Body)>),
    Transaction(Body),
    /// Commits for so long.
    Commit(u64),
    /// Commits while the code runs.
    Commits(Body),
    /// A turn inside this one, with a deadline of its own.
    Inside(Option<u64>, u32, Body),
    /// Starts a continuation turn.
    Beside(u32, Body),
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// So many times out of 100.
    fn of_100(&mut self, times: u64) -> bool {
        self.below(100) < times
    }

    /// A time that nothing else has.
    fn time(&mut self) -> u64 {
        1 + self.below(1 << 36)
    }
}

/// Makes random programs.
struct Maker {
    rng: Rng,
    /// How many statements may still be made.
    left: u32,
    lines: u32,
    tasks: u32,
    /// Whether statements ask for another run.
    again: bool,
    /// Whether one of them commits.
    commits: bool,
}

impl Maker {
    fn body(&mut self, depth: u32, branch: bool) -> Body {
        let mut body = Vec::new();
        if branch {
            // Two branches that end at their start would do so at once.
            let nap = S::Nap(self.rng.time());
            body.push(self.line(nap));
        }
        for _ in 0..1 + self.rng.below(4) {
            if self.left == 0 {
                break;
            }
            self.left -= 1;
            let step = self.step(depth);
            body.push(self.line(step));
        }
        body
    }

    /// The code of a continuation turn. What comes before its first wait is
    /// all that one does which is cancelled from the beginning.
    fn beside(&mut self, depth: u32) -> Body {
        let mut body = Vec::new();
        if self.rng.of_100(40) {
            let code = self.body(depth + 1, false);
            body.push(self.line(S::Defer(code)));
        }
        body.extend(self.body(depth, true));
        body
    }

    fn line(&mut self, s: S) -> Line {
        self.lines += 1;
        (self.lines, s)
    }

    fn task(&mut self) -> u32 {
        self.tasks += 1;
        self.tasks
    }

    fn step(&mut self, depth: u32) -> S {
        let deep = depth < 4;
        let choice = self.rng.below(100);
        self.commits |= (46..52).contains(&choice);
        match choice {
            0..25 => S::Nap(self.rng.time()),
            25..32 => S::Check,
            32..36 => S::A,
            36..38 => S::B,
            38..40 => S::Fault,
            40..46 if self.again => S::Again,
            46..49 => S::Commit(self.rng.time()),
            49..52 if deep => S::Commits(self.body(depth + 1, true)),
            52..68 if deep => S::Defer(self.body(depth + 1, false)),
            68..72 if deep => S::Frame(self.body(depth + 1, false)),
            72..76 if deep => S::Native(self.body(depth + 1, false)),
            76..79 if deep => S::Catch(self.body(depth + 1, false)),
            79..87 if deep => {
                let branches = 1 + self.rng.below(3);
                let branch = |_| (self.task(), self.body(depth + 1, true));
                S::Parallel((0..branches).map(branch).collect())
            }
            87..91 if deep && self.again => S::Transaction(self.body(depth + 1, false)),
            87..95 if deep => S::Beside(self.task(), self.beside(depth + 1)),
            95..100 if deep => {
                let own = self.rng.of_100(40).then(|| self.rng.time());
                S::Inside(own, self.task(), self.body(depth + 1, false))
            }
            _ => S::Nap(self.rng.time()),
        }
    }
}

/// A program, and what is raised for it from outside.
#[derive(Clone, Debug)]
struct Case {
    body: Body,
    timeout: Option<u64>,
    cancel: Option<u64>,
    retry: Option<u64>,
    grace: u64,
    /// Whether it may commit.
    commits: bool,
}

/// So long that no unwinding misses it.
const FOR_EVER: u64 = 1 << 50;

fn case(seed: u64, statements: u32) -> Case {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    rng.next();
    // The limit of a `Retry` is another one's, and has tests of its own.
    let again = rng.of_100(60);
    let mut maker = Maker {
        rng,
        left: statements,
        lines: 0,
        tasks: 0,
        again,
        commits: false,
    };
    let body = maker.body(0, false);
    let commits = maker.commits;
    let mut rng = maker.rng;
    let mut at = |times| rng.of_100(times).then(|| rng.time() * 2);
    let (timeout, cancel, retry) = (at(40), at(40), at(if again { 25 } else { 0 }));
    let grace = if again { FOR_EVER } else { 1 + rng.time() / 2 };
    Case {
        body,
        timeout,
        cancel,
        retry,
        grace,
        commits,
    }
}

// ── The model ──────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fails {
    A,
    B,
    Fault,
    By(SignalKind),
    /// Not at all: the task was dropped, and none of its code runs any more.
    Gone,
}

/// A signal that reaches a task.
#[derive(Clone, Copy, Debug)]
struct Arrival {
    at: u64,
    kind: SignalKind,
    allowed: u64,
    /// It was delivered, or handled.
    over: bool,
}

/// A signal raised for a turn, or for one around it that lets it through.
#[derive(Clone, Debug)]
struct Raised {
    at: u64,
    kind: SignalKind,
    allowed: u64,
    own: bool,
    /// The commits of turns that run beside one around this one and that the
    /// signal goes past on its way: from when until when.
    past: Vec<(u64, u64)>,
}

impl Raised {
    /// Whether it stops the continuation turns as well when the body of the
    /// turn has not been stopped by it: its own deadline is the body's, and
    /// its own `Retry` asks a transaction to run again.
    fn stops(&self) -> bool {
        self.kind == Cancel || !self.own
    }
}

/// One task from `now` on.
#[derive(Clone, Debug)]
struct Model {
    task: u32,
    now: u64,
    grace: u64,
    /// Whether limits may be delayed by what others do.
    delays: bool,
    /// The first of the turn that nothing is around.
    outermost: bool,
    /// When its time is over: unless it commits then, it is dropped.
    ends: Option<u64>,
    /// The same for its turn, and so for the continuation turns of that.
    turn_ends: Option<u64>,
    /// It is a branch, or in a turn that runs inside one.
    in_branch: bool,
    /// In a continuation turn.
    is_beside: bool,
    /// For a branch: whether the first of its turn unwound when it began, and
    /// so for as long as it runs.
    branch: Option<bool>,
    /// What was raised for its turn.
    raised: Vec<Raised>,
    arrivals: Vec<Arrival>,
    unwinding: Option<SignalKind>,
    /// What this task and those below have written: when, who, and what.
    lines: Vec<(u64, u32, u32)>,
    /// What the interpreter and the recorder write.
    others: Vec<String>,
    /// The commits that delay a limit: from when until when.
    commits: Vec<(u64, u64)>,
    /// Those of the continuation turns that are over.
    beside_commits: Vec<(u64, u64)>,
    /// How many commits have gone on past a limit, and how many of these in a
    /// continuation turn.
    kept: (u32, u32),
    /// Its own that are under way: when each began, and whether it delays a
    /// limit.
    committing: Vec<(u64, bool)>,
    /// The continuation turns that it and those below have started.
    beside: Vec<Beside>,
    /// Which of two things came first is not said.
    open: bool,
}

/// A continuation turn: as it began, its code, and how it has ended. Those that
/// it has started are among what it leaves.
#[derive(Clone, Debug)]
struct Beside {
    begins: Model,
    body: Body,
    /// When it and those that it has started by then were told to stop, and in
    /// what time.
    stops: Vec<(u64, u64)>,
    ends: Model,
}

impl Beside {
    fn new(begins: Model, body: &Body) -> Beside {
        let mut turn = Beside {
            ends: begins.clone(),
            begins,
            body: body.clone(),
            stops: Vec::new(),
        };
        turn.work_out();
        turn
    }

    fn work_out(&mut self) {
        let mut begins = self.begins.clone();
        begins.raised = self
            .stops
            .iter()
            .map(|&(at, allowed)| Raised {
                at,
                kind: Cancel,
                allowed,
                own: true,
                past: Vec::new(),
            })
            .collect();
        if let Some(&(at, allowed)) = self.stops.first() {
            begins.arrives(at, Cancel, allowed);
        }
        let mut ends = begins.clone();
        let mut outcome = ends.starts(&self.body);
        let limit = ends.stops_by(&self.stops);
        if ends.misses(limit) {
            ends = begins.until(limit);
            outcome = ends.starts(&self.body);
        }
        if let Err(failure @ (Fails::A | Fails::B | Fails::Fault)) = outcome {
            ends.logs(failure);
        }
        self.ends = ends;
        let ends = &mut self.ends;
        if ends.beside.is_empty() {
            return;
        }
        // A turn that ends when it was stopped stops what it has started; one
        // whose time was over has none left to give.
        let left = if outcome == Err(Fails::Gone) || ends.is_late() {
            Some(ends.grace)
        } else {
            ends.leaves(matches!(outcome, Err(Fails::By(_))))
        };
        let mut stops = self.stops.clone();
        stops.extend(left.map(|left| (ends.now, left)));
        for turn in &mut ends.beside {
            turn.stop(&stops);
        }
    }

    /// Tells it to stop, and all that it has started by then, at any depth and
    /// whether or not it still runs itself.
    fn stop(&mut self, stops: &[(u64, u64)]) {
        let since = stops.iter().filter(|(at, _)| *at >= self.begins.now);
        let before = self.stops.len();
        self.stops.extend(since);
        if self.stops.len() > before {
            self.stops.sort_unstable();
            self.work_out();
        }
    }

    /// When the last of it and of those that it has started is over.
    fn lasts(&self) -> u64 {
        let below = self.ends.beside.iter().map(Beside::lasts);
        below.fold(self.ends.now, u64::max)
    }

    /// The commits of it and of those that it has started which delay a limit
    /// around them.
    fn commits(&self) -> Vec<(u64, u64)> {
        let below = self.ends.beside.iter().flat_map(Beside::commits);
        self.ends.commits.iter().copied().chain(below).collect()
    }
}

const ORDER: [SignalKind; 3] = [Cancel, Deadline, Retry];

fn fault() -> Fault {
    Fault::new(FaultKind::Overflow, "too much")
}

impl Model {
    fn new(task: u32, now: u64, grace: u64, delays: bool) -> Model {
        Model {
            task,
            now,
            grace,
            delays,
            outermost: false,
            ends: None,
            turn_ends: None,
            in_branch: false,
            is_beside: false,
            branch: None,
            raised: Vec::new(),
            arrivals: Vec::new(),
            unwinding: None,
            lines: Vec::new(),
            others: Vec::new(),
            commits: Vec::new(),
            beside_commits: Vec::new(),
            kept: (0, 0),
            committing: Vec::new(),
            beside: Vec::new(),
            open: false,
        }
    }

    /// The same, whose time is over at `limit` at the latest.
    fn until(mut self, limit: u64) -> Model {
        self.ends = Some(self.ends.map_or(limit, |e| e.min(limit)));
        self.forgets_its_deadline();
        self
    }

    /// The deadline of its turn is nothing to the first task of that once its
    /// time is over.
    fn forgets_its_deadline(&mut self) {
        let Some(ends) = self.ends.filter(|_| self.branch.is_none()) else {
            return;
        };
        let own = |r: &Raised| r.own && r.kind == Deadline && r.at >= ends;
        for r in self.raised.extract_if(.., |r| own(r)) {
            self.open |= r.at == ends;
            let is_it = |a: &Arrival| a.kind == Deadline && a.at == r.at;
            self.arrivals.retain(|a| !is_it(a));
        }
    }

    /// Whether its time is over. What commits goes on, and nobody asks what is
    /// a part of that.
    fn is_late(&self) -> bool {
        self.committing.is_empty() && self.ends.is_some_and(|e| e <= self.now)
    }

    /// Runs `body` from its beginning, which has not come if the time is over.
    fn starts(&mut self, body: &Body) -> Result<(), Fails> {
        if self.is_late() {
            return Err(Fails::Gone);
        }
        self.body(body)
    }

    fn arrives(&mut self, at: u64, kind: SignalKind, allowed: u64) {
        self.arrivals.push(Arrival {
            at,
            kind,
            allowed,
            over: false,
        });
    }

    fn pending(&self, at: u64) -> impl Iterator<Item = SignalKind> {
        let here = self.arrivals.iter().filter(move |a| a.at <= at && !a.over);
        here.map(|a| a.kind)
    }

    /// Whether a commit of this task holds `kind` back.
    fn holds(&self, kind: SignalKind) -> bool {
        !self.committing.is_empty() && kind != Retry
    }

    fn due(&self, at: u64) -> Option<SignalKind> {
        let pending: Vec<_> = self.pending(at).filter(|&k| !self.holds(k)).collect();
        let first = ORDER.into_iter().find(|k| pending.contains(k));
        first.filter(|_| self.unwinding.is_none())
    }

    /// The task unwinds by `kind` from now on, unless it does already.
    fn unwind(&mut self, kind: SignalKind) -> Fails {
        if self.unwinding.is_none() {
            self.unwinding = Some(kind);
            self.settle(kind);
        }
        Fails::By(kind)
    }

    fn settle(&mut self, kind: SignalKind) {
        let now = self.now;
        for a in &mut self.arrivals {
            a.over |= a.at <= now && a.kind == kind;
        }
    }

    /// Waits until `end`, for a signal at most, or until it is dropped.
    fn wait(&mut self, end: u64) -> Result<(), Fails> {
        let live = self.arrivals.iter().filter(|a| !a.over);
        let first = live
            .filter(|a| !self.holds(a.kind) && self.unwinding.is_none())
            .map(|a| a.at.max(self.now))
            .min();
        let ends = self.ends.filter(|_| self.committing.is_empty());
        let ends = ends.map(|e| e.max(self.now));
        // A signal that is due ends a wait where it begins.
        let first = first.filter(|&at| at == self.now || ends.is_none_or(|e| at < e));
        match (first, ends) {
            (Some(at), _) if at < end => {
                self.now = at;
                self.look()
            }
            (_, Some(at)) if at <= end => {
                self.open |= at == end;
                self.now = at;
                Err(Fails::Gone)
            }
            _ => {
                self.now = end;
                Ok(())
            }
        }
    }

    fn look(&mut self) -> Result<(), Fails> {
        match self.due(self.now) {
            Some(kind) => Err(self.unwind(kind)),
            None => Ok(()),
        }
    }

    fn logs(&mut self, failure: Fails) {
        let line = match failure {
            Fails::A => "logged error A".to_owned(),
            Fails::B => "logged error B".to_owned(),
            Fails::Fault => format!("logged fault {}: too much", fault().kind.name()),
            Fails::By(kind) => format!("logged signal {kind:?}"),
            Fails::Gone => return,
        };
        self.others.push(line);
    }

    fn body(&mut self, body: &Body) -> Result<(), Fails> {
        let mut deferred = Vec::new();
        let mut ending = Ok(());
        for (line, step) in body {
            if let S::Defer(code) = step {
                deferred.push(code);
                continue;
            }
            ending = self.step(step);
            if ending == Err(Fails::Gone) {
                return ending;
            }
            if ending.is_err() {
                break;
            }
            self.lines.push((self.now, self.task, *line));
        }
        while let Some(code) = deferred.pop() {
            let by_signal = |f| matches!(f, Fails::By(_));
            match (self.body(code), ending) {
                (Err(Fails::Gone), _) => return Err(Fails::Gone),
                (Err(failure), Ok(())) => ending = Err(failure),
                // Nothing but a signal takes the place of what came first.
                (Err(failure), Err(first)) if by_signal(failure) && !by_signal(first) => {
                    ending = Err(failure);
                    self.logs(first);
                }
                (Err(failure), Err(_)) => self.logs(failure),
                (Ok(()), _) => {}
            }
        }
        ending
    }

    fn step(&mut self, step: &S) -> Result<(), Fails> {
        match step {
            S::Nap(time) => self.wait(self.now + time),
            S::Check => self.look(),
            S::A => Err(Fails::A),
            S::B => Err(Fails::B),
            S::Fault => Err(Fails::Fault),
            S::Again => Err(self.unwind(Retry)),
            S::Defer(_) => unreachable!("a part of its body"),
            S::Frame(body) | S::Native(body) => self.body(body),
            S::Catch(body) => match self.body(body) {
                Err(Fails::A | Fails::B) => {
                    self.others.push("caught Error(..)".into());
                    Ok(())
                }
                other => other,
            },
            S::Commit(time) => self.commit(|task| task.wait(task.now + time)),
            S::Commits(body) => self.commit(|task| task.body(body)),
            S::Transaction(body) => self.transaction(body),
            S::Parallel(branches) => self.parallel(branches),
            S::Inside(own, task, body) => self.inside(*own, *task, body),
            S::Beside(task, body) => {
                let mut begins = Model::new(*task, self.now, self.grace, self.delays);
                (begins.ends, begins.turn_ends) = (self.turn_ends, self.turn_ends);
                begins.is_beside = true;
                let mut turn = Beside::new(begins, body);
                // What a turn starts that is stopped is so from the beginning.
                if let Some(left) = self.leaves(false) {
                    turn.stop(&[(self.now, left)]);
                }
                self.beside.push(turn);
                Ok(())
            }
        }
    }

    fn commit(&mut self, work: impl FnOnce(&mut Model) -> Result<(), Fails>) -> Result<(), Fails> {
        self.look()?;
        if self.is_late() {
            // None begins then. The signal is that by which the task unwinds;
            // one that does not has none of its own to fail with.
            self.open |= self.unwinding.is_none();
            return Err(self.unwind(self.unwinding.unwrap_or(Cancel)));
        }
        let (begun, counts) = (self.now, self.unwinding.is_none());
        self.committing.push((begun, counts));
        let ended = work(self);
        self.committing.pop();
        if counts {
            self.commits.push((begun, self.now));
        }
        if self.is_late() {
            self.kept.0 += 1;
            self.kept.1 += u32::from(self.is_beside);
        }
        ended
    }

    fn transaction(&mut self, body: &Body) -> Result<(), Fails> {
        for run in 1.. {
            let before = self.beside.len();
            let ended = self.body(body);
            let again = ended == Err(Fails::By(Retry)) && self.unwinding == Some(Retry);
            if !again || run == 5 {
                return ended;
            }
            self.unwinding = None;
            let (now, outermost) = (self.now, self.outermost);
            for a in &mut self.arrivals {
                if a.kind == Retry && a.at <= now {
                    // One of the turn is not for a task below to handle.
                    a.over = outermost;
                }
            }
            // The turns that the block has started are cancelled, and those
            // that they have started.
            let mut gone = now;
            for turn in &mut self.beside[before..] {
                turn.stop(&[(now, self.grace)]);
                gone = gone.max(turn.lasts());
            }
            self.look()?;
            self.wait(gone)?;
        }
        unreachable!()
    }

    /// A task below this one, which begins now. One that is started while
    /// this one unwinds by a signal hears of none that comes to this one, and
    /// one that is over before a commit is of none that the commit holds back.
    fn below(&self, task: u32) -> Model {
        let mut below = Model::new(task, self.now, self.grace, self.delays);
        // What is a part of a commit has the time that this takes.
        below.ends = self.ends.filter(|_| self.committing.is_empty());
        (below.in_branch, below.is_beside) = (self.in_branch, self.is_beside);
        if self.unwinding.is_none() {
            below.arrivals.clone_from(&self.arrivals);
            below.arrivals.retain(|a| !a.over && !self.holds(a.kind));
            // What comes when its time is over goes no further, but for a
            // `Retry`, by which a commit can fail.
            if let Some(ends) = below.ends {
                let kept = |a: &Arrival| a.kind == Retry || a.at < ends;
                below.open |= below.arrivals.iter().any(|a| a.at == ends);
                below.arrivals.retain(kept);
            }
        }
        below
    }

    fn takes(&mut self, below: Model) {
        self.now = self.now.max(below.now);
        self.open |= below.open;
        self.kept.0 += below.kept.0;
        self.kept.1 += below.kept.1;
        self.beside.extend(below.beside);
        self.lines.extend(below.lines);
        self.others.extend(below.others);
        if self.unwinding.is_none() {
            self.commits.extend(below.commits);
        }
    }

    /// Until when the last of the commits lasts that are under way at `at`.
    fn commits_at(&self, at: u64) -> Option<u64> {
        let commits = self.commits.iter().filter(|(b, e)| *b <= at && at < *e);
        commits.map(|&(_, e)| e).max()
    }

    /// When a task that is told at `at` to stop in the time `allowed` is
    /// dropped.
    fn limit(&self, at: u64, allowed: u64) -> u64 {
        self.commits_at(at).unwrap_or(at) + allowed
    }

    /// The same for one that is told more than once. Another time can only make
    /// it sooner.
    fn stops_by(&self, stops: &[(u64, u64)]) -> u64 {
        let (mut limit, mut allowed) = (u64::MAX, u64::MAX);
        let mut waits: Option<u64> = None;
        for &(at, time) in stops {
            if let Some(over) = waits.take_if(|over| *over <= at) {
                limit = limit.min(over + allowed);
            }
            allowed = allowed.min(time);
            if waits.is_none() {
                waits = self.commits_at(at);
                if waits.is_none() {
                    limit = limit.min(at + allowed);
                }
            }
        }
        waits.map_or(limit, |over| limit.min(over + allowed))
    }

    /// Whether the task has not ended by `limit`.
    fn misses(&mut self, limit: u64) -> bool {
        // Two limits that begin when a commit ends pass at once.
        self.open |= limit == self.now;
        limit < self.now
    }

    fn parallel(&mut self, branches: &[(u32, Body)]) -> Result<(), Fails> {
        self.look()?;
        let mut running: Vec<_> = branches
            .iter()
            .map(|(task, body)| {
                let mut begins = self.below(*task);
                begins.branch = Some(self.turn_unwinds());
                begins.in_branch = true;
                begins.turn_ends = self.turn_ends;
                begins.raised.clone_from(&self.raised);
                let mut ends = begins.clone();
                let outcome = ends.starts(body);
                (begins, body, ends, outcome)
            })
            .collect();
        let mut group = self.clone();
        let (mut stopping, mut failure) = (false, None);
        while !running.is_empty() {
            let next = (0..running.len())
                .min_by_key(|&i| running[i].2.now)
                .unwrap();
            let (_, _, ended, outcome) = running.remove(next);
            let at = ended.now;
            group.takes(ended);
            let Err(failed) = outcome else { continue };
            // Dropped by a cancellation of this group, or with the parent, which
            // asks for no failure then.
            if failed == Fails::Gone || group.is_late() {
                if !matches!(failed, Fails::By(_)) {
                    group.logs(failed);
                }
                stopping = true;
                continue;
            }
            let of_the_turn = match failed {
                Fails::By(kind) => self.pending(at).any(|k| k == kind) && self.due(at).is_some(),
                _ => false,
            };
            if of_the_turn || stopping && failed == Fails::By(Cancel) {
                continue;
            }
            let by_signal = |f| matches!(f, Fails::By(_));
            let logged = match failure {
                None => failure.replace(failed),
                Some(first) if by_signal(first) || !by_signal(failed) => Some(failed),
                Some(_) => failure.replace(failed),
            };
            if let Some(logged) = logged.filter(|&f| !by_signal(f)) {
                group.now = at;
                group.logs(logged);
            }
            if std::mem::replace(&mut stopping, true) {
                continue;
            }
            // Who was told first of a signal that comes at the same time?
            group.open |= self.arrivals.iter().any(|a| a.at == at);
            for (begins, body, ends, outcome) in &mut running {
                begins.arrives(at, Cancel, self.grace);
                *ends = begins.clone();
                *outcome = ends.starts(body);
                let limit = ends.limit(at, self.grace);
                if ends.misses(limit) {
                    *ends = begins.clone().until(limit);
                    *outcome = ends.starts(body);
                }
            }
        }
        *self = group;
        if self.is_late() {
            return Err(Fails::Gone);
        }
        if let Some(kind) = self.due(self.now) {
            if let Some(f @ (Fails::A | Fails::B | Fails::Fault)) = failure {
                self.logs(f);
            }
            return Err(self.unwind(kind));
        }
        match failure {
            None => Ok(()),
            Some(Fails::By(kind)) => Err(self.unwind(kind)),
            Some(failure) => Err(failure),
        }
    }

    fn inside(&mut self, own: Option<u64>, task: u32, body: &Body) -> Result<(), Fails> {
        // Nothing is begun when a signal is due, or past the limit.
        self.look()?;
        if self.is_late() {
            return Err(Fails::Gone);
        }
        let mut inside = self.below(task);
        inside.turn_ends = inside.ends;
        // One that comes later is another of its kind, as from a sibling.
        let reaches = |r: &Raised| {
            let mut all = inside.arrivals.iter();
            all.any(|a| a.kind == r.kind && a.at <= r.at)
        };
        let again = self.raised.iter().filter(|r| r.stops() && reaches(r));
        let beside: Vec<_> = self.beside.iter().flat_map(Beside::commits).collect();
        let mut raised: Vec<_> = again.cloned().collect();
        for r in raised.iter_mut().filter(|r| !r.own) {
            // It comes from further out, and past those that run beside this
            // turn.
            r.past.extend(&beside);
        }
        raised.extend(inside.arrivals.iter().map(|a| Raised {
            at: a.at,
            kind: a.kind,
            allowed: a.allowed,
            own: false,
            past: Vec::new(),
        }));
        for r in &mut raised {
            r.own = false;
        }
        inside.raised = raised;
        if let Some(time) = own {
            inside.is_raised(self.now + time, Deadline);
            inside.forgets_its_deadline();
        }
        let end = inside.turn(body);
        let beside = std::mem::take(&mut inside.beside_commits);
        inside.commits.extend(beside);
        self.takes(inside);
        // The task has waited for it until its own time was over.
        if self.is_late() {
            return Err(Fails::Gone);
        }
        let line = format!("the turn inside: {end:?}");
        self.others.push(line);
        Ok(())
    }
}

impl Model {
    /// `kind` is raised at `at` for the turn whose first task this is.
    fn is_raised(&mut self, at: u64, kind: SignalKind) {
        let (allowed, own) = (self.grace, true);
        self.arrives(at, kind, allowed);
        self.raised.push(Raised {
            at,
            kind,
            allowed,
            own,
            past: Vec::new(),
        });
    }

    /// Whether the first task of its turn unwinds.
    fn turn_unwinds(&self) -> bool {
        self.branch.unwrap_or(self.unwinding.is_some())
    }

    /// The time that its turn leaves now to what it starts and has started, if
    /// it is stopped.
    fn leaves(&mut self, by_signal: bool) -> Option<u64> {
        let all = by_signal || self.turn_unwinds();
        let mut counted = self.raised.clone();
        counted.retain(|r| r.at <= self.now && (all || r.stops()));
        if counted.is_empty() && !all {
            return None;
        }
        // Commits of its siblings may delay a limit, and are not known here.
        // Those beside a turn around it do not delay its own.
        let unknown = self.branch.is_some() || self.in_branch && counted.iter().any(|r| !r.own);
        self.open |= unknown && self.delays;
        let left = counted.iter().map(|r| {
            let delayed = self.committing.iter().any(|&(b, c)| c && b <= r.at);
            let limit = self.limit(r.at, r.allowed).saturating_sub(self.now);
            if delayed {
                r.allowed
            } else {
                limit.min(r.allowed)
            }
        });
        Some(left.min().unwrap_or(self.grace))
    }

    /// When the time of its first task is over, if that has not ended by then.
    fn time_over(&mut self) -> Option<u64> {
        let beside: Vec<_> = self.beside.iter().flat_map(Beside::commits).collect();
        let mut first = None;
        for r in self.raised.clone() {
            let limit = self.limit(r.at, r.allowed);
            // The limit of a signal from further out is worked out there, but
            // for this: what commits beside the turn delays it there, and gives
            // the first task no more time.
            let under_way = |&(b, e): &(u64, u64)| b <= r.at && r.at < e;
            let apart = r.own || beside.iter().chain(&r.past).any(under_way);
            if r.at >= self.now || !apart || !self.misses(limit) {
                continue;
            }
            self.open |= !r.own && self.in_branch;
            first = Some(first.map_or(limit, |f: u64| f.min(limit)));
        }
        first
    }

    /// The first task of a turn runs `body`. The turn is over with its
    /// continuation turns.
    fn turn(&mut self, body: &Body) -> TurnEnd<i64> {
        let begins = self.clone();
        let mut outcome = self.body(body);
        let limit = self.time_over();
        if let Some(limit) = limit {
            let open = self.open;
            *self = begins.until(limit);
            self.turn_ends = self.ends;
            self.open = open;
            outcome = self.body(body);
        }
        let ended = self.now;
        let mut beside = std::mem::take(&mut self.beside);
        let lasts = beside.iter().map(Beside::lasts).max();
        if limit.is_none()
            && let Some(lasts) = lasts.filter(|&at| at > ended)
        {
            let mut stops = Vec::new();
            if let Some(left) = self.leaves(matches!(outcome, Err(Fails::By(_)))) {
                stops.push((ended, left));
            }
            // They hear what comes to the turn later, in place of its body.
            let mut later: Vec<_> = self.raised.iter().filter(|r| r.at > ended).collect();
            later.sort_unstable_by_key(|r| r.at);
            for r in later.into_iter().filter(|r| r.stops() && r.at < lasts) {
                let sooner = |&(at, allowed)| at + allowed <= r.at + r.allowed;
                if !stops.iter().any(sooner) {
                    stops.push((r.at, r.allowed));
                }
            }
            for turn in &mut beside {
                turn.stop(&stops);
            }
        }
        if let Err(failure @ (Fails::A | Fails::B | Fails::Fault)) = outcome
            && self.is_late()
        {
            // Its end does not say it.
            self.logs(failure);
        }
        self.gather(beside);
        match limit {
            Some(_) => TurnEnd::Abandoned,
            None => ends_with(outcome),
        }
    }

    /// Takes in what `turns` have done.
    fn gather(&mut self, turns: Vec<Beside>) {
        for turn in turns {
            let mut ends = turn.ends;
            let below = std::mem::take(&mut ends.beside);
            // They delay no limit of this turn, but those around it.
            self.beside_commits.append(&mut ends.commits);
            self.takes(ends);
            self.gather(below);
        }
    }
}

fn ends_with(outcome: Result<(), Fails>) -> TurnEnd<i64> {
    TurnEnd::Failed(match outcome {
        Ok(()) => return TurnEnd::Value(0),
        Err(Fails::A) => TurnFailure::Error("A".into()),
        Err(Fails::B) => TurnFailure::Error("B".into()),
        Err(Fails::Fault) => TurnFailure::Fault(fault()),
        Err(Fails::By(kind)) => TurnFailure::Signal(kind),
        Err(Fails::Gone) => return TurnEnd::Abandoned,
    })
}

/// What a run has left: how the turn ended and when, what each task wrote, in
/// order, and all that was written beside that.
#[derive(PartialEq, Debug)]
struct Seen {
    end: TurnEnd<i64>,
    at: u64,
    lines: BTreeMap<u32, Vec<(u64, u32)>>,
    others: Vec<String>,
}

/// What the model says; `None` where the rules leave it open.
fn told(case: &Case) -> Option<Seen> {
    follow(case).0
}

/// The same, and how many commits have gone on past a limit there, and how many
/// of these in a continuation turn.
fn follow(case: &Case) -> (Option<Seen>, (u32, u32)) {
    let delays = case.commits && case.grace != FOR_EVER;
    let mut model = Model::new(0, 0, case.grace, delays);
    model.outermost = true;
    let raised = [
        (case.cancel, Cancel),
        (case.timeout, Deadline),
        (case.retry, Retry),
    ];
    for (at, kind) in raised {
        if let Some(at) = at {
            model.is_raised(at, kind);
        }
    }
    let end = model.turn(&case.body);
    let mut lines = BTreeMap::<_, Vec<_>>::new();
    for (at, task, line) in model.lines {
        lines.entry(task).or_default().push((at, line));
    }
    let mut others = model.others;
    others.sort();
    let seen = Seen {
        end,
        at: model.now,
        lines,
        others,
    };
    ((!model.open).then_some(seen), model.kept)
}

// ── The runs ───────────────────────────────────────────────────────────────

/// Watches the futures of the tasks: what is live, and whether something of a
/// task that has begun later is still there when a task's code is gone.
#[derive(Default)]
struct Live {
    next: Cell<u32>,
    /// By number: whose it is, and whether it lives as long as the task's code.
    all: RefCell<BTreeMap<u32, (u32, bool)>>,
    /// The task that each task is part of.
    parts: RefCell<BTreeMap<u32, u32>>,
    wrong: RefCell<Vec<String>>,
}

struct Lives(Rc<Live>, u32);

impl Live {
    fn of(self: &Rc<Live>, task: u32, whole: bool) -> Lives {
        let number = self.next.get();
        self.next.set(number + 1);
        self.all.borrow_mut().insert(number, (task, whole));
        Lives(self.clone(), number)
    }

    fn is_part_of(&self, mut task: u32, whole: u32) -> bool {
        let parts = self.parts.borrow();
        while task != whole {
            match parts.get(&task) {
                Some(&above) => task = above,
                None => return false,
            }
        }
        true
    }
}

impl Drop for Lives {
    fn drop(&mut self) {
        let live = &self.0;
        let mut all = live.all.borrow_mut();
        let (task, whole) = all.remove(&self.1).unwrap();
        for (other, _) in all.values() {
            if whole && live.is_part_of(*other, task) {
                let line = format!("{other} is there when {task} is gone");
                live.wrong.borrow_mut().push(line);
            }
        }
    }
}

/// Makes the functions of a program.
struct Coder<'a> {
    s: &'a Rc<Script>,
    /// Watches them, for a run that is dropped.
    live: Option<Rc<Live>>,
}

impl Coder<'_> {
    /// Adds the function of a task that is part of `above`.
    fn task(&self, task: u32, above: Option<u32>, body: &Body) -> u32 {
        let function = self.body(task, body);
        let Some(live) = &self.live else {
            return function;
        };
        if let Some(above) = above {
            live.parts.borrow_mut().insert(task, above);
        }
        let (live, block) = (live.clone(), self.s.ids.block);
        self.s.add([native(move |cx| {
            let lives = live.of(task, true);
            let function = closure(cx, block, function);
            let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
            goes_on(cx, called, lives)
        })])
    }

    fn body(&self, task: u32, body: &Body) -> u32 {
        let s = self.s;
        let mut steps = Vec::new();
        for (line, step) in body {
            steps.push(match step {
                S::Nap(time) => match &self.live {
                    Some(live) => {
                        let (live, time) = (live.clone(), *time);
                        waits(move |t| {
                            let (lives, nap) = (live.of(task, false), t.sleep(ms(time)));
                            async move {
                                let _lives = lives;
                                nap.await
                            }
                        })
                    }
                    None => Sleep(*time),
                },
                S::Check => Loop(1),
                S::A => FailA,
                S::B => FailB,
                S::Fault => Fault,
                S::Again => FailWith(Retry),
                S::Defer(body) => {
                    steps.push(defer(Call(self.body(task, body))));
                    continue;
                }
                S::Frame(body) => Call(self.body(task, body)),
                S::Native(body) => s.calls_back(self.body(task, body), ms(0)),
                S::Catch(body) => s.catches(self.body(task, body)),
                S::Parallel(branches) => {
                    let branches = branches.iter();
                    Parallel(
                        branches
                            .map(|(t, b)| self.task(*t, Some(task), b))
                            .collect(),
                    )
                }
                S::Transaction(body) => s.transaction(self.body(task, body)),
                S::Commit(time) => commits(*time),
                S::Commits(body) => {
                    let (function, block) = (self.body(task, body), s.ids.block);
                    native(move |cx| {
                        let guard = match cx.task().unwrap().signals().commit() {
                            Ok(guard) => guard,
                            Err(kind) => return cx.fail(Failure::Signal(kind)),
                        };
                        let function = closure(cx, block, function);
                        let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
                        goes_on(cx, called, guard)
                    })
                }
                S::Inside(own, t, body) => {
                    let own = *own;
                    s.turn_inside(self.task(*t, Some(task), body), move |turn| match own {
                        Some(time) => turn.timeout(ms(time)),
                        None => turn,
                    })
                }
                S::Beside(t, body) => {
                    let (function, block) = (self.task(*t, None, body), s.ids.block);
                    does(move |cx| {
                        let function = closure(cx, block, function);
                        let _ = cx.task().unwrap().continuation().call(function, vec![]);
                    })
                }
            });
            let (script, line) = (Rc::downgrade(s), *line);
            steps.push(does(move |cx| {
                let source = cx.task().unwrap().signals().source().clone();
                let at = source.moment().since(Moment::START).as_millis();
                let script = script.upgrade().unwrap();
                script.say(format!("{task} {at} {line}"));
            }));
        }
        s.add(steps)
    }
}

/// Goes on with a call, and keeps `kept` until that has ended.
fn goes_on<'r, T: 'static>(cx: &mut NativeCx<'_, 'r>, called: Called<'r>, kept: T) -> Status {
    let status = match called {
        Called::Done(_) => Status::Done,
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => {
            return cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| {
                    let called = cx.resume(resumed);
                    goes_on(cx, called, kept)
                }))
            }));
        }
    };
    drop(kept);
    status
}

/// An executor for `case`, and its turn, which has what is raised.
fn set_up(s: &Rc<Script>, case: &Case, orders: &Orders) -> (Sim, TurnBuilder) {
    let grace = ms(case.grace);
    let sim = s.sim_builder().orders(orders).runtime(|r| r.grace(grace));
    let sim = sim.build();
    let mut turn = sim.runtime().turn(TurnKind::Request);
    if let Some(time) = case.timeout {
        turn = turn.timeout(ms(time));
    }
    let signals = turn.signals();
    for (at, kind) in [(case.cancel, Cancel), (case.retry, Retry)] {
        if let Some(at) = at {
            sim.raise_at(&signals, ms(at), kind);
        }
    }
    (sim, turn)
}

fn seen(case: &Case, orders: &Orders) -> Seen {
    let s = Script::new();
    let coder = Coder { s: &s, live: None };
    let main = coder.task(0, None, &case.body);
    let (sim, turn) = set_up(&s, case, orders);
    let end = s.run(&sim, turn, main);
    let mut lines = BTreeMap::<_, Vec<_>>::new();
    let mut others = Vec::new();
    for line in s.said() {
        let numbers: Vec<u64> = line.split(' ').map_while(|n| n.parse().ok()).collect();
        match numbers[..] {
            [task, at, line] => {
                let of_task = lines.entry(task as u32).or_default();
                of_task.push((at, line as u32));
            }
            _ => others.push(line),
        }
    }
    others.sort();
    Seen {
        end,
        at: sim.elapsed().as_millis() as u64,
        lines,
        others,
    }
}

/// Takes the statement `at` out of `body`, all of them counted from the top
/// and from `first` on.
fn without(body: &mut Body, first: usize, at: &mut u32) -> bool {
    for i in first..body.len() {
        if *at == 0 {
            body.remove(i);
            return true;
        }
        *at -= 1;
        let found = match &mut body[i].1 {
            S::Defer(b) | S::Frame(b) | S::Native(b) | S::Catch(b) => without(b, 0, at),
            S::Transaction(b) | S::Inside(_, _, b) | S::Commits(b) => without(b, 0, at),
            // Its first wait keeps a branch from ending at its start.
            S::Beside(_, b) => {
                let nap = b.iter().position(|(_, s)| matches!(s, S::Nap(_)));
                without(b, nap.map_or(0, |i| i + 1), at)
            }
            S::Parallel(branches) => branches.iter_mut().any(|(_, b)| without(b, 1, at)),
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}

/// The smallest part of `case` that is still `wrong`, as it is.
fn smallest(mut case: Case, wrong: impl Fn(&Case) -> bool) -> Case {
    'smaller: loop {
        for at in 0.. {
            let mut less = case.clone();
            if !without(&mut less.body, 0, &mut { at }) {
                break;
            }
            if wrong(&less) {
                case = less;
                continue 'smaller;
            }
        }
        for clear in [
            |c: &mut Case| c.timeout.take(),
            |c: &mut Case| c.cancel.take(),
            |c: &mut Case| c.retry.take(),
        ] {
            let mut less = case.clone();
            if clear(&mut less).is_some() && wrong(&less) {
                case = less;
                continue 'smaller;
            }
        }
        return case;
    }
}

/// Compares a run with what the model says, if the rules say all.
fn compare(case: Case, orders: &Orders) -> Option<Seen> {
    let differs = |case: &Case| told(case).is_some_and(|told| seen(case, orders) != told);
    let expected = told(&case)?;
    if !differs(&case) {
        return Some(expected);
    }
    let case = smallest(case, differs);
    let (runs, told) = (seen(&case, orders), told(&case));
    panic!("{case:?}\n  runs {runs:?}\n  told {told:?}");
}

#[test]
fn random_programs_do_what_the_model_says() {
    let programs = if cfg!(miri) { 12 } else { 20_000 };
    let (mut open, mut kept, mut beside) = (0, 0, 0);
    for seed in 1..=programs {
        let case = case(seed, 24);
        let of_case = follow(&case).1;
        if compare(case, &Orders::first()).is_none() {
            open += 1;
            continue;
        }
        kept += u32::from(of_case.0 > 0);
        beside += u32::from(of_case.1 > 0);
    }
    assert!(open * 50 <= programs as u32, "{open} left open");
    // Some of those that were compared have commits past a limit.
    if !cfg!(miri) {
        assert!(
            kept >= 40 && beside >= 15,
            "{kept}, of a continuation turn {beside}"
        );
    }
}

/// The order in which ready tasks go decides nothing here.
#[test]
fn every_order_does_what_the_model_says() {
    // The third of them is the first in which there is a choice.
    let (programs, choices) = if cfg!(miri) { (5, 3) } else { (2_000, 9) };
    let mut all = 0;
    for seed in 1..=programs {
        let case = case(seed ^ 0xabcd_0000, 10);
        let first = Orders::first();
        compare(case.clone(), &first);
        // Each choice is mostly one of two.
        if first.taken().len() <= choices {
            all += every_order(20_000, |orders| {
                compare(case.clone(), orders);
            });
        }
    }
    assert!(all >= 5 * programs as usize, "{all} orders");
}

/// Looks, as the last thing of a turn's body, whether anything is left in its
/// region.
struct Empties<'r> {
    task: Task<'r>,
    live: Rc<Live>,
    /// An error that the turn ends with.
    but: u64,
}

impl Drop for Empties<'_> {
    fn drop(&mut self) {
        let left = self.task.region().stats().live();
        // A turn beside it may have objects of its own.
        if left > self.but && self.task.runtime().live_tasks() <= 1 {
            self.live
                .wrong
                .borrow_mut()
                .push(format!("{left} objects are left"));
        }
    }
}

/// Runs `case` and drops its turn at its `at`th poll. Yields whether it had
/// not ended before, or what is wrong.
fn dropped_at(case: &Case, at: u32) -> Result<bool, String> {
    let s = Script::new();
    let live = Rc::new(Live::default());
    let coder = Coder {
        s: &s,
        live: Some(live.clone()),
    };
    let main = coder.task(0, None, &case.body);
    let (sim, turn) = set_up(&s, case, &Orders::first());
    let (script, to) = (s.clone(), live.clone());
    let mut turn = Some(Box::pin(turn.run([], async move |task: Task<'_>, []| {
        let (live, but) = (to, 0);
        let task = &task;
        let mut empties = Empties {
            task: task.clone(),
            live,
            but,
        };
        let main = script.value(task, main);
        let ended = task.call(&main, vec![]).await;
        empties.but = u64::from(matches!(ended, Err(Failure::Error(_))));
        ended.map(|_| ())
    })));
    let mut polls = 0;
    let early = sim.block_on(std::future::poll_fn(|cx| {
        if polls < at {
            polls += 1;
            let turn = turn.as_mut().expect("the turn");
            return match turn.as_mut().poll(cx) {
                Poll::Ready(_) => Poll::Ready(false),
                Poll::Pending => Poll::Pending,
            };
        }
        s.said();
        turn = None;
        Poll::Ready(true)
    }));
    assert!(turn.is_none() || !early);
    nothing_is_left(&sim);
    // Whatever still knew of the turn has all the time there is.
    let later = sim.runtime().turn(TurnKind::Test);
    let later = later.run([], async |task: Task<'_>, []| {
        task.sleep(ms(FOR_EVER)).await;
        Ok(())
    });
    assert_eq!(sim.block_on(later), TurnEnd::Value(()));
    let mut wrong = live.wrong.take();
    let left = live.all.borrow();
    wrong.extend(
        left.iter()
            .map(|(_, (task, _))| format!("a future of {task} is left")),
    );
    if early {
        wrong.extend(s.said().iter().map(|line| format!("still says {line}")));
    }
    if !wrong.is_empty() {
        return Err(format!("dropped at poll {at}: {wrong:?}"));
    }
    Ok(early)
}

/// How often `case` can be dropped, or what goes wrong.
fn drops(case: &Case) -> Result<u32, String> {
    let mut at = 0;
    while dropped_at(case, at)? {
        at += 1;
    }
    Ok(at)
}

/// Every future goes, those of a branch or of a turn inside before those of
/// the task around it; no count is left, and nothing runs any more.
#[test]
fn a_turn_can_be_dropped_at_each_of_its_polls() {
    let programs = if cfg!(miri) { 6 } else { 2_500 };
    let mut all = 0;
    for seed in 1..=programs {
        let case = case(seed ^ 0x1234_0000, 20);
        all += drops(&case).unwrap_or_else(|_| {
            let case = smallest(case, |case| drops(case).is_err());
            panic!("{case:?}\n  {:?}", drops(&case));
        });
    }
    assert!(all > 4 * programs as u32, "only {all}");
}
