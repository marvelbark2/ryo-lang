//! The loop that runs the tasks of one region.

use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use super::beside::Beside;
use super::group::Group;
use super::host::Backend;
use super::ready::{Bell, TaskWaker};
use super::runtime::{Live, Runtime};
use super::turn::Started;
use super::{Continuation, Ending, Recorder, Task, TurnFailure, caught, drop_logged};
use crate::abi::{Failure, SignalKind, Value};
use crate::desc::DescTable;
use crate::region::Region;
use crate::signal::node::{Link, Node};
use crate::signal::{Moment, Sleep};

/// What a task runs.
pub(crate) type TaskFuture<'r> = Pin<Box<dyn Future<Output = Result<Value<'r>, Failure<'r>>> + 'r>>;

/// Who is told when a task has ended.
pub(crate) enum Role<'r> {
    /// The body of the turn that owns the region.
    Body,
    /// The branch of this number.
    Branch(Rc<Group<'r>>, usize),
    /// The first task of a continuation turn.
    Turn(Rc<Started>),
}

pub(crate) struct Entry<'r> {
    /// None while it is polled.
    future: Option<(TaskFuture<'r>, Waker)>,
    ready: Arc<TaskWaker>,
    role: Role<'r>,
    task: Task<'r>,
    _live: Live,
}

struct Slot<'r> {
    generation: u32,
    entry: Option<Entry<'r>>,
}

#[derive(Default)]
struct Slots<'r> {
    slots: Vec<Slot<'r>>,
    free: Vec<u32>,
    /// Wakers of tasks that have ended, for the next ones.
    wakers: Vec<Arc<TaskWaker>>,
}

/// How many wakers are kept.
const WAKERS: usize = 16;

/// How many rounds a turn runs before the worker goes round the others. A
/// `parallel` whose branches wait for nothing is over in the second.
const ROUNDS: usize = 8;

/// After how many steps of its tasks it does so before that: a round is as
/// long as there are branches that are ready. Those of a turn inside a task
/// count as well.
const STEPS: usize = 128;

fn split(key: u64) -> (usize, u32) {
    ((key & u64::from(u32::MAX)) as usize, (key >> 32) as u32)
}

impl<'r> Slots<'r> {
    /// The key of the next entry.
    fn reserve(&mut self) -> u64 {
        let at = self.free.pop().unwrap_or_else(|| {
            self.slots.push(Slot {
                generation: 0,
                entry: None,
            });
            u32::try_from(self.slots.len() - 1).expect("fewer than 2^32 tasks")
        });
        u64::from(self.slots[at as usize].generation) << 32 | u64::from(at)
    }

    fn get(&mut self, key: u64) -> Option<&mut Entry<'r>> {
        let (at, generation) = split(key);
        let slot = &mut self.slots[at];
        slot.entry
            .as_mut()
            .filter(|_| slot.generation == generation)
    }

    fn remove(&mut self, key: u64) -> Option<Entry<'r>> {
        self.get(key)?;
        let (at, _) = split(key);
        let slot = &mut self.slots[at];
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(at as u32);
        slot.entry.take()
    }

    fn keys(&self) -> Vec<u64> {
        let key = |(at, s): (usize, &Slot<'r>)| {
            s.entry
                .is_some()
                .then_some(u64::from(s.generation) << 32 | at as u64)
        };
        self.slots.iter().enumerate().filter_map(key).collect()
    }
}

/// The tasks of one region: those of the turn that owns it and of its
/// continuation turns. The future of the turn polls it.
pub(crate) struct Drive<'r> {
    pub(crate) runtime: Runtime,
    /// The one of `runtime`. The turn holds a count of it that goes after the
    /// region.
    pub(crate) backend: &'r dyn Backend,
    pub(crate) region: &'r Region,
    pub(crate) descs: &'r DescTable,
    recorder: Rc<dyn Recorder>,
    link: Rc<Link>,
    /// The body's.
    pub(crate) root: Rc<Node>,
    slots: RefCell<Slots<'r>>,
    /// The continuation turns that run.
    beside: RefCell<Beside>,
    /// How the body has ended.
    body: RefCell<Option<Result<(), TurnFailure>>>,
    /// The tasks of the round that is under way, which come before those that
    /// have become ready since.
    round: RefCell<VecDeque<u64>>,
    /// Set to the alarm, once there is one.
    timer: RefCell<Option<Sleep>>,
    bell: Waker,
    /// The turn is over, and no task can be added any more.
    closed: Cell<bool>,
}

/// How the tasks of a region have ended.
pub(crate) enum Driven {
    /// All of them, the body so.
    Ended(Result<(), TurnFailure>),
    /// The body has missed its limit. What was left then has been dropped.
    Abandoned,
}

impl<'r> Drive<'r> {
    pub(crate) fn new(
        runtime: Runtime,
        backend: &'r dyn Backend,
        region: &'r Region,
        descs: &'r DescTable,
        recorder: Rc<dyn Recorder>,
        root: Rc<Node>,
    ) -> Drive<'r> {
        Drive {
            runtime,
            backend,
            region,
            descs,
            recorder,
            link: root.turn.link.clone(),
            bell: Waker::from(Arc::new(Bell(root.turn.link.queue.clone()))),
            root,
            slots: RefCell::default(),
            beside: RefCell::default(),
            body: RefCell::new(None),
            round: RefCell::default(),
            timer: RefCell::new(None),
            closed: Cell::new(false),
        }
    }

    /// Adds a task, which is ready. Gives its key. Once the turn is over it
    /// is dropped instead: only the `Drop` of something in the turn can still
    /// start one then. The first of a continuation turn comes by
    /// [`Drive::spawn_turn`].
    pub(crate) fn spawn(&self, task: Task<'r>, role: Role<'r>, future: TaskFuture<'r>) -> u64 {
        let (key, waker) = {
            let mut slots = self.slots.borrow_mut();
            (slots.reserve(), slots.wakers.pop())
        };
        if self.closed.get() {
            self.drop_logged(future);
            return key;
        }
        task.0.node.begin(key);
        let ready = waker
            .and_then(|mut w| TaskWaker::reuse(&mut w, key).then_some(w))
            .unwrap_or_else(|| TaskWaker::queued(key, &self.link.queue));
        let entry = Entry {
            future: Some((future, Waker::from(ready.clone()))),
            ready,
            role,
            task,
            _live: self.runtime.count_task(),
        };
        self.slots.borrow_mut().slots[split(key).0].entry = Some(entry);
        key
    }

    /// Runs rounds: each is every task that is ready when it begins, once, in
    /// the order in which they became ready. As soon as a task has yielded, and
    /// after [`ROUNDS`] of them or [`STEPS`] steps, the worker goes round its
    /// other turns before this one goes on. So they wait for one task that uses
    /// up its budget, and not for each of those that are ready.
    ///
    /// If the task around the turn is late, this never says that the turn is
    /// over. That task was only kept for a commit in here, or beside it, and
    /// would go on with its own code; its loop drops it when this has returned.
    pub(crate) fn poll(&self, cx: &mut Context<'_>) -> Poll<Driven> {
        let queue = &self.link.queue;
        let probe = self.runtime.0.probe.clone();
        let mut round = self.round.take();
        let (poked, rang) = queue.begin(cx.waker(), probe.is_none().then_some(&mut round));
        if poked {
            self.root.look_here();
            for turn in self.running_turns() {
                turn.node.look_here();
            }
        }
        if let Some(at) = self.link.alarm() {
            let now = self.runtime.0.source.moment();
            if now >= at {
                self.pass(now);
            }
        }
        if !self.drop_late() {
            return self.is_abandoned();
        }
        match probe {
            None => {
                let Some((steps, others_first)) = self.run_rounds(&mut round) else {
                    return self.is_abandoned();
                };
                // The turn around this one has worked and yields with it.
                if let Some(outer) = self.root.around() {
                    outer.turn.link.has_worked(steps);
                    if others_first {
                        outer.turn.link.has_yielded();
                    }
                }
            }
            // One step at a time, so that every order of the steps of all
            // turns can be chosen.
            Some(probe) => {
                if let Some(key) = queue.pick(|n| probe.choose(n)) {
                    self.step(key);
                    if !self.drop_late() {
                        return self.is_abandoned();
                    }
                }
            }
        }
        if self.beside.borrow().is_empty()
            && self.body.borrow().is_some()
            && !self.is_kept_back()
            && let Some(end) = self.body.take()
        {
            queue.end();
            return Poll::Ready(Driven::Ended(end));
        }
        let due = match self.link.alarm() {
            Some(at) => self.set_timer(at, rang),
            None => {
                self.timer.replace(None);
                false
            }
        };
        if queue.end() || due || !round.is_empty() {
            cx.waker().wake_by_ref();
        }
        self.round.replace(round);
        Poll::Pending
    }

    /// The body has missed its limit, and no commit is left.
    fn is_abandoned(&self) -> Poll<Driven> {
        self.clear();
        self.link.queue.end();
        if self.is_kept_back() {
            return Poll::Pending;
        }
        Poll::Ready(Driven::Abandoned)
    }

    /// Whether the task that runs this turn is late, and so must not go on.
    fn is_kept_back(&self) -> bool {
        self.root
            .around()
            .is_some_and(|outer| outer.is_late().is_some())
    }

    fn running_turns(&self) -> Vec<Rc<Started>> {
        self.beside.borrow().all()
    }

    /// Runs `round`, and those after it, until nothing is ready or the others
    /// on the worker come first. Gives the steps that it took, and says whether
    /// they do; nothing if the turn is abandoned.
    fn run_rounds(&self, round: &mut VecDeque<u64>) -> Option<(usize, bool)> {
        let mut steps = 0;
        for _ in 0..ROUNDS {
            while let Some(key) = round.pop_front() {
                self.step(key);
                if !self.drop_late() {
                    return None;
                }
                steps += 1 + self.link.take_worked();
                if self.link.take_yielded() || steps >= STEPS {
                    return Some((steps, true));
                }
            }
            if !self.link.queue.next_round(round) {
                return Some((steps, false));
            }
        }
        Some((steps, true))
    }

    /// Sets the timer to `at`, and says whether that has come. One that is set
    /// to it already and has not rung has nothing new to say.
    fn set_timer(&self, at: Moment, rang: bool) -> bool {
        let mut timer = self.timer.borrow_mut();
        let sleep = match &mut *timer {
            Some(sleep) if sleep.at() == at && !rang => return false,
            Some(sleep) => {
                sleep.reset(at);
                sleep
            }
            none => none.insert(Sleep::until(self.runtime.0.source.clone(), at)),
        };
        let over = Pin::new(sleep).poll(&mut Context::from_waker(&self.bell));
        if over.is_ready() {
            // Made anew when it is next needed.
            *timer = None;
        }
        over.is_ready()
    }

    /// Raises the deadlines that have passed at `now`, and says of the tasks
    /// that had to be gone by now that their time is over.
    fn pass(&self, now: Moment) {
        for key in self.link.passed(now) {
            let node = match self.slots.borrow_mut().get(key) {
                Some(entry) => entry.task.0.node.clone(),
                None => continue,
            };
            node.pass(now);
            let Some(kind) = node.overdue(now) else {
                continue;
            };
            // A sibling's cancellation is over for this branch alone.
            if kind != SignalKind::Cancel {
                node.root().ends_now(kind);
            }
            node.ends_now(kind);
        }
    }

    /// Drops what is late, but for the commits there and the tasks that wait for
    /// them (§11.5(5)). It is asked before each step and after it, so that
    /// nothing runs between the end of a commit and this but the rest of that
    /// step. Says whether the turn goes on: not if its body is late and nothing
    /// in its region commits.
    fn drop_late(&self) -> bool {
        while let Some(late) = self.link.late() {
            for top in late {
                let Some(kind) = top.late() else { continue };
                let left = top.past_limit();
                if Rc::ptr_eq(&top, &self.root) {
                    let turns = self.running_turns();
                    if left.is_none() && turns.iter().all(|t| t.node.past_limit().is_none()) {
                        return false;
                    }
                    for turn in turns {
                        turn.node.ends_now(kind);
                    }
                }
                match (left, top.key()) {
                    (Some(left), _) => {
                        for first in left.inside {
                            first.ends_now(kind);
                        }
                        for key in left.dropped {
                            self.abandon(key);
                        }
                    }
                    (None, Some(key)) => self.abandon(key),
                    (None, None) => {}
                }
            }
        }
        true
    }

    /// Drops the task `key` past its limit, and says so to whoever waits.
    fn abandon(&self, key: u64) {
        let Some((role, task)) = self.drop_tree(key) else {
            return;
        };
        match role {
            Role::Branch(group, index) => group.ended(index, &task, None),
            // Nothing is left of its time. Those that it has started and that
            // nobody has told yet have the grace period from now on.
            Role::Turn(started) => self.stop_those_of(&started, Duration::MAX),
            Role::Body => {}
        }
        self.drop_logged(task);
    }

    /// Polls the task `key` once, if it is still there.
    fn step(&self, key: u64) {
        let taken = self.slots.borrow_mut().get(key).and_then(|entry| {
            entry.ready.taken();
            entry.future.take()
        });
        let Some((mut future, waker)) = taken else {
            return;
        };
        let polled = caught(|| future.as_mut().poll(&mut Context::from_waker(&waker)));
        let result = match polled {
            Ok(Poll::Pending) => {
                let mut slots = self.slots.borrow_mut();
                match slots.get(key) {
                    Some(entry) => entry.future = Some((future, waker)),
                    None => {
                        // It was dropped by what it did itself.
                        drop(slots);
                        self.drop_logged(future);
                    }
                }
                return;
            }
            Ok(Poll::Ready(result)) => result,
            Err(fault) => Err(Failure::Fault(fault)),
        };
        self.drop_logged(future);
        let Some(entry) = self.take_out(key) else {
            return;
        };
        // None is left, unless the wait of a group was leaked.
        for child in entry.task.0.node.branches() {
            let dropped = self.drop_tree(child);
            self.drop_logged(dropped);
        }
        drop(waker);
        let Entry {
            role, task, ready, ..
        } = entry;
        {
            let mut slots = self.slots.borrow_mut();
            if slots.wakers.len() < WAKERS {
                slots.wakers.push(ready);
            }
        }
        // It has ended in the step in which its commit was over.
        let late = task.0.node.late().is_some();
        match role {
            Role::Branch(group, index) => group.ended(index, &task, Some(result)),
            Role::Body => {
                self.body_ended(&result);
                if let Err(f) = &result
                    && late
                    && !matches!(f, Failure::Signal(_))
                {
                    // The end of the turn does not say it.
                    task.log(f);
                }
                self.drop_logged(result);
            }
            Role::Turn(started) => {
                let by_signal = matches!(result, Err(Failure::Signal(_)));
                if late {
                    self.stop_those_of(&started, Duration::MAX);
                } else if by_signal || started.node.is_stopped() {
                    let now = self.runtime.0.source.moment();
                    let left = started.node.time_to_stop(now, by_signal);
                    self.stop_those_of(&started, left);
                }
                if let Err(f) = &result
                    && !matches!(f, Failure::Signal(_))
                {
                    task.log(f);
                }
                started.has_ended(match &result {
                    _ if late => Ending::Abandoned,
                    Ok(_) => Ending::Done,
                    Err(f) => Ending::of(f),
                });
                self.drop_logged(result);
            }
        }
        // With what the task held: contexts, effects.
        self.drop_logged(task);
    }

    fn body_ended(&self, result: &Result<Value<'r>, Failure<'r>>) {
        let by_signal = matches!(result, Err(Failure::Signal(_)));
        if by_signal || self.root.is_stopped() {
            self.root.stop_beside(by_signal);
        }
        let end = match result {
            Ok(_) => Ok(()),
            Err(f) => Err(TurnFailure::of(f)),
        };
        self.body.replace(Some(end));
    }

    // ── Stopping what runs beside a turn (interim) ─────────────────────

    /// The continuation turn `started` was stopped and has ended: so are those
    /// that it has started, and they, in the time `left`.
    fn stop_those_of(&self, started: &Started, left: Duration) {
        let below = self.beside.borrow().started_in(started.number.get());
        for turn in below {
            turn.node.raise(SignalKind::Cancel, left);
        }
    }

    /// The time that the turn of the task `by` leaves to one that it starts
    /// now, if it is stopped.
    fn stops_at_birth(&self, by: &Rc<Node>) -> Option<Duration> {
        let now = self.runtime.0.source.moment();
        let first = by.root();
        let of_body = first.beside_stopped();
        of_body
            .map(|limit| limit.since(now))
            .or_else(|| first.is_stopped().then(|| first.time_to_stop(now, false)))
    }

    /// Starts `task` as the first of the continuation turn `started`, which
    /// the task `by` asks for. If the turn of that one is stopped, this one is
    /// too, from the beginning. None starts once the time of the body or of
    /// `by` is over, nor one that would have no time from the beginning.
    pub(crate) fn spawn_turn(
        &self,
        task: Task<'r>,
        started: &Rc<Started>,
        future: TaskFuture<'r>,
        by: &Rc<Node>,
    ) {
        let stopped = self.stops_at_birth(by);
        let is_over = self.root.late().is_some() || by.is_late().is_some();
        if self.closed.get() || is_over || stopped == Some(Duration::ZERO) {
            self.drop_logged(future);
            started.has_ended(Ending::Abandoned);
            return;
        }
        self.beside.borrow_mut().enter(started, by);
        started.node.goes_beside();
        self.spawn(task, Role::Turn(started.clone()), future);
        if let Some(left) = stopped {
            started.node.raise(SignalKind::Cancel, left);
        }
    }

    /// The scope of a new mark: that of a block which can be taken back.
    pub(crate) fn begin_mark(&self) -> u64 {
        self.beside.borrow_mut().begin_mark()
    }

    pub(crate) fn end_mark(&self, scope: u64) {
        self.beside.borrow_mut().end_mark(scope);
    }

    /// Cancels every continuation turn that runs and was started in `scope`,
    /// and gives them.
    pub(crate) fn cancel_in(&self, scope: u64) -> Vec<Continuation> {
        let inside = self.beside.borrow().started_in(scope);
        let turns: Vec<_> = inside.into_iter().map(Continuation).collect();
        for turn in &turns {
            turn.cancel();
        }
        turns
    }

    /// Takes the task `key` out of the tables, not yet dropped.
    fn take_out(&self, key: u64) -> Option<Entry<'r>> {
        let entry = self.slots.borrow_mut().remove(key)?;
        entry.task.0.node.end();
        if let Role::Turn(started) = &entry.role {
            self.beside.borrow_mut().leave(started);
        }
        Some(entry)
    }

    /// Drops the task `key` before its end, and all that it has started with
    /// `parallel` and that they have: the inner before the outer, and the
    /// branches of a group in the order written. So whatever a future holds
    /// around a `parallel` outlives the branches. They are taken out of the
    /// tables first, and dropping one drops no other: groups nested deeply
    /// take no stack.
    pub(crate) fn drop_tree(&self, key: u64) -> Option<(Role<'r>, Task<'r>)> {
        // Each before those below it, and the last of a group before the
        // first.
        let mut found = Vec::new();
        let mut keys = vec![key];
        while let Some(key) = keys.pop() {
            if let Some(entry) = self.take_out(key) {
                keys.extend(entry.task.0.node.branches());
                found.push(entry);
            }
        }
        let mut last = None;
        for entry in found.into_iter().rev() {
            let Entry {
                future,
                role,
                task,
                _live,
                ..
            } = entry;
            // With its group, which may be the last thing to hold a failure.
            self.drop_logged(last.take());
            self.drop_logged(future);
            match &role {
                Role::Body => {}
                Role::Branch(group, _) => group.takes_trail(&task),
                Role::Turn(started) => started.has_ended(Ending::Abandoned),
            }
            last = Some((role, task));
        }
        last
    }

    /// Drops `v`; a panic in it is logged.
    pub(crate) fn drop_logged<T>(&self, v: T) {
        drop_logged(&*self.recorder, v);
    }

    /// Whether the turn is over.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.get()
    }

    /// Drops every task: the turn is over, or its future was dropped.
    pub(crate) fn clear(&self) {
        self.closed.set(true);
        let keys = self.slots.borrow().keys();
        for key in keys {
            let dropped = self.drop_tree(key);
            self.drop_logged(dropped);
        }
        self.timer.replace(None);
    }
}
