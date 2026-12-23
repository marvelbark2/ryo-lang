//! The loop that runs the tasks of one region.

use core::cell::{Cell, RefCell};
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use super::group::Group;
use super::ready::{Bell, TaskWaker};
use super::runtime::{Live, Runtime};
use super::turn::Started;
use super::{Ending, Recorder, Task, TurnFailure, caught, log_fault};
use crate::abi::{Failure, SignalKind, Value};
use crate::desc::DescTable;
use crate::region::Region;
use crate::signal::node::{Link, Node, earlier};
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
    pub(crate) region: &'r Region,
    pub(crate) descs: &'r DescTable,
    recorder: Rc<dyn Recorder>,
    link: Rc<Link>,
    /// The body's.
    root: Rc<Node>,
    slots: RefCell<Slots<'r>>,
    /// The continuation turns that run, in the order started.
    turns: RefCell<Vec<(u64, Rc<Node>)>>,
    /// How the body has ended.
    body: RefCell<Option<Result<(), TurnFailure>>>,
    /// The tasks of the round that is under way.
    round: RefCell<VecDeque<u64>>,
    /// Set to the alarm, once there is one.
    timer: RefCell<Option<Sleep>>,
    bell: Waker,
    /// Tasks that are being dropped.
    grave: RefCell<VecDeque<Entry<'r>>>,
    burying: Cell<bool>,
}

/// How the tasks of a region have ended.
pub(crate) enum Driven {
    /// All of them, the body so.
    Ended(Result<(), TurnFailure>),
    /// The turn was dropped past its limit.
    Abandoned,
}

impl<'r> Drive<'r> {
    pub(crate) fn new(
        runtime: Runtime,
        region: &'r Region,
        descs: &'r DescTable,
        recorder: Rc<dyn Recorder>,
        root: Rc<Node>,
    ) -> Drive<'r> {
        Drive {
            runtime,
            region,
            descs,
            recorder,
            link: root.turn.link.clone(),
            bell: Waker::from(Arc::new(Bell(root.turn.link.queue.clone()))),
            root,
            slots: RefCell::default(),
            turns: RefCell::default(),
            body: RefCell::new(None),
            round: RefCell::default(),
            timer: RefCell::new(None),
            grave: RefCell::default(),
            burying: Cell::new(false),
        }
    }

    /// Adds a task, which is ready. Gives its key.
    pub(crate) fn spawn(&self, task: Task<'r>, role: Role<'r>, future: TaskFuture<'r>) -> u64 {
        let (key, waker) = {
            let mut slots = self.slots.borrow_mut();
            (slots.reserve(), slots.wakers.pop())
        };
        let ready = waker
            .and_then(|mut w| TaskWaker::reuse(&mut w, key).then_some(w))
            .unwrap_or_else(|| TaskWaker::queued(key, &self.link.queue));
        if let Role::Turn(started) = &role {
            started.key.set(key);
            self.turns.borrow_mut().push((key, task.0.node.clone()));
        }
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
    /// the order in which they became ready. After a round in which a task has
    /// yielded, and after [`ROUNDS`] of them, the worker goes round its other
    /// turns first.
    pub(crate) fn poll(&self, cx: &mut Context<'_>) -> Poll<Driven> {
        let queue = &self.link.queue;
        let probe = self.runtime.0.probe.clone();
        let mut round = self.round.take();
        let (poked, rang) = queue.begin(cx.waker(), probe.is_none().then_some(&mut round));
        if poked {
            self.root.look_here();
            let turns = self.turns.borrow().clone();
            for (_, node) in turns {
                node.look_here();
            }
        }
        if let Some(at) = self.link.alarm() {
            let now = self.runtime.0.source.moment();
            if now >= at && !self.pass(now) {
                self.clear();
                return Poll::Ready(Driven::Abandoned);
            }
        }
        match probe {
            None => {
                for ran in 1.. {
                    while let Some(key) = round.pop_front() {
                        self.step(key);
                    }
                    if self.link.take_yielded() {
                        // The turn around this one yields with it.
                        if let Some(outer) = self.root.around() {
                            outer.turn.link.has_yielded();
                        }
                        break;
                    }
                    if ran == ROUNDS || !queue.next_round(&mut round) {
                        break;
                    }
                }
                self.round.replace(round);
            }
            // One step at a time, so that every order of the steps of all
            // turns can be chosen.
            Some(probe) => {
                if let Some(key) = queue.pick(|n| probe.choose(n)) {
                    self.step(key);
                }
            }
        }
        if self.turns.borrow().is_empty()
            && let Some(end) = self.body.take()
        {
            queue.end();
            return Poll::Ready(Driven::Ended(end));
        }
        if self.link.is_stale() {
            self.link.set_alarm(self.next_alarm());
        }
        let due = match self.link.alarm() {
            Some(at) => self.set_timer(at, rang),
            None => {
                self.timer.replace(None);
                false
            }
        };
        if queue.end() || due {
            cx.waker().wake_by_ref();
        }
        Poll::Pending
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

    /// The first moment at which a deadline or a limit passes.
    fn next_alarm(&self) -> Option<Moment> {
        let slots = self.slots.borrow();
        let entries = slots.slots.iter().filter_map(|s| s.entry.as_ref());
        entries.fold(None, |least, e| earlier(least, e.task.0.node.next_alarm()))
    }

    /// Raises the deadlines that have passed at `now`, and drops the tasks
    /// that had to be gone by now. Says whether the turn goes on.
    fn pass(&self, now: Moment) -> bool {
        let keys = self.slots.borrow().keys();
        for key in keys {
            let node = match self.slots.borrow_mut().get(key) {
                Some(entry) => entry.task.0.node.clone(),
                None => continue,
            };
            if node.is_root() {
                node.look_here();
            }
            let Some(kind) = node.overdue(now) else {
                continue;
            };
            if !node.is_root() && kind == SignalKind::Cancel {
                // A sibling's cancellation: this branch alone.
                self.abandon(key);
                continue;
            }
            let root = node.root();
            if Rc::ptr_eq(root, &self.root) {
                return false;
            }
            let turn = self
                .turns
                .borrow()
                .iter()
                .find(|(_, n)| Rc::ptr_eq(n, root))
                .map(|&(key, _)| key);
            if let Some(key) = turn {
                self.abandon(key);
            }
        }
        self.link.set_alarm(self.next_alarm());
        true
    }

    /// Drops the task `key` past its limit, and says so to whoever waits.
    fn abandon(&self, key: u64) {
        let Some(entry) = self.take_out(key) else {
            return;
        };
        let task = entry.task.clone();
        match &entry.role {
            Role::Body => {}
            Role::Branch(group, index) => {
                let (group, index) = (group.clone(), *index);
                self.bury(entry);
                group.ended(index, &task, None);
            }
            Role::Turn(started) => {
                let started = started.clone();
                self.bury(entry);
                started.has_ended(Ending::Abandoned);
            }
        }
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
                if let Some(entry) = self.slots.borrow_mut().get(key) {
                    entry.future = Some((future, waker));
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
        match role {
            Role::Body => self.body_ended(&task, &result),
            Role::Branch(group, index) => group.ended(index, &task, Some(result)),
            Role::Turn(started) => {
                if let Err(f) = &result
                    && !matches!(f, Failure::Signal(_))
                {
                    task.log(f);
                }
                started.has_ended(match &result {
                    Ok(_) => Ending::Done,
                    Err(f) => Ending::of(f),
                });
            }
        }
    }

    fn body_ended(&self, task: &Task<'r>, result: &Result<Value<'r>, Failure<'r>>) {
        let node = &task.0.node;
        if node.unwinding().is_some() || matches!(result, Err(Failure::Signal(_))) {
            // It was stopped, and so are the turns that it started (interim),
            // in what is left of its time.
            let grace = self.runtime.0.grace;
            let now = self.runtime.0.source.moment();
            let left = node.limit().map_or(grace, |l| l.since(now));
            let turns = self.turns.borrow().clone();
            for (_, turn) in turns {
                turn.raise(SignalKind::Cancel, left);
            }
        }
        let end = match result {
            Ok(_) => Ok(()),
            Err(f) => Err(TurnFailure::of(f)),
        };
        self.body.replace(Some(end));
    }

    /// Takes the task `key` out of the tables, not yet dropped.
    fn take_out(&self, key: u64) -> Option<Entry<'r>> {
        let entry = self.slots.borrow_mut().remove(key)?;
        entry.task.0.node.leave_seat();
        if let Role::Turn(_) = entry.role {
            self.turns.borrow_mut().retain(|&(k, _)| k != key);
        }
        Some(entry)
    }

    /// Drops the task `key`: its group is gone, or goes on without it.
    pub(crate) fn drop_task(&self, key: u64) {
        if let Some(entry) = self.take_out(key) {
            self.bury(entry);
        }
    }

    /// Drops a task. The futures in it may hold groups whose children are
    /// dropped with them: those wait here for their turn, so that groups
    /// nested deeply take no stack.
    fn bury(&self, entry: Entry<'r>) {
        self.grave.borrow_mut().push_back(entry);
        if self.burying.replace(true) {
            return;
        }
        loop {
            let next = self.grave.borrow_mut().pop_front();
            let Some(entry) = next else { break };
            self.drop_logged(entry);
        }
        self.burying.set(false);
    }

    /// Drops `v`; a panic in it is logged.
    fn drop_logged<T>(&self, v: T) {
        if let Err(fault) = caught(|| drop(v)) {
            log_fault(&*self.recorder, fault);
        }
    }

    /// Drops every task: the turn is over, or its future was dropped.
    pub(crate) fn clear(&self) {
        let keys = self.slots.borrow().keys();
        for key in keys {
            let role = self
                .slots
                .borrow_mut()
                .get(key)
                .and_then(|e| match &e.role {
                    Role::Turn(started) => Some(started.clone()),
                    _ => None,
                });
            self.drop_task(key);
            if let Some(started) = role {
                started.has_ended(Ending::Abandoned);
            }
        }
        self.timer.replace(None);
    }
}
