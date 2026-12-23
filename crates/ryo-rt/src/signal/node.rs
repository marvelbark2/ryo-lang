//! The state of one task that signals act on, and the tree that carries a
//! signal to the tasks it reaches.
//!
//! A [`Node`] is `'static` and stays on its worker. The tasks of a turn form
//! a tree: a branch hangs from the task that called `parallel`, and the first
//! task of a turn inside another from the task that runs it. Whoever raises a
//! signal raises it at one node, its *scope*, which also keeps the limit; it
//! reaches that node and all below it, but no child that was started while
//! the task above was already unwinding (such an edge is *shielded*). One that
//! was started while the task above commits is a part of that commit: what the
//! commit holds back stops at such an edge until it is over, and goes on then
//! (§11.5(5)).

use core::cell::{Cell, RefCell};
use core::fmt;
use core::task::Waker;
use std::collections::BTreeSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use smallvec::SmallVec;

use super::budget::{Budget, Pending};
use super::moment::{Moment, Monotonic};
use crate::abi::{Fault, FaultKind, SignalKind};
use crate::task::ready::{Queue, Waiting};

/// The most frames that all chains of a task may hold at once.
pub const MAX_DEPTH: u64 = 2_000;

/// The two words of a task that a back end reads and writes on its own: a
/// block that keeps its address while the task lives. Only the task's worker
/// touches it.
#[derive(Debug)]
#[repr(C)]
pub struct TaskWords {
    /// What `signal_check` counts down.
    pub budget: Cell<Budget>,
    /// The frames of all chains of the task, on top of those of the task
    /// that started it. A call that would make it more than [`MAX_DEPTH`]
    /// fails with `stack_overflow`.
    pub depth: Cell<u64>,
}

impl TaskWords {
    /// Counts one frame more, or refuses with the fault that the call at this
    /// site fails with. Every frame counted is counted off by
    /// [`TaskWords::leave`].
    #[inline]
    pub fn enter(&self) -> Result<(), Fault> {
        let depth = self.depth.get();
        if depth >= MAX_DEPTH {
            return Err(Fault::new(
                FaultKind::StackOverflow,
                "the calls of a task are nested too deeply",
            ));
        }
        self.depth.set(depth + 1);
        Ok(())
    }

    /// Counts one frame off.
    #[inline]
    pub fn leave(&self) {
        let depth = self.depth.get();
        debug_assert!(depth > 0, "a frame counted off that was not counted");
        self.depth.set(depth.saturating_sub(1));
    }
}

/// The signals in the order in which they are delivered (interim).
pub(crate) const ORDER: [SignalKind; 3] =
    [SignalKind::Cancel, SignalKind::Deadline, SignalKind::Retry];

/// Those that a commit holds back (§11.5(5)).
const HELD_BY_COMMIT: [SignalKind; 2] = [SignalKind::Cancel, SignalKind::Deadline];

const fn place(kind: SignalKind) -> usize {
    match kind {
        SignalKind::Cancel => 0,
        SignalKind::Deadline => 1,
        SignalKind::Retry => 2,
    }
}

/// A set of signals.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Kinds(u8);

impl Kinds {
    fn has(self, kind: SignalKind) -> bool {
        self.0 & (1 << place(kind)) != 0
    }

    fn with(self, kind: SignalKind) -> Kinds {
        Kinds(self.0 | 1 << place(kind))
    }

    fn without(self, kind: SignalKind) -> Kinds {
        Kinds(self.0 & !(1 << place(kind)))
    }

    fn first(self) -> Option<SignalKind> {
        ORDER.into_iter().find(|&k| self.has(k))
    }
}

/// A signal at its scope: the time it allows, and until when, once that time
/// runs.
#[derive(Clone, Copy, Debug)]
struct Raised {
    allowed: Duration,
    limit: Option<Moment>,
}

/// What the loop that runs a region's tasks has to look at next, and how it
/// is woken.
#[derive(Debug)]
pub(crate) struct Link {
    pub(crate) queue: Arc<Queue>,
    /// When a deadline or a limit passes, and the key of the task that it
    /// concerns: for each task the first, if there is one.
    alarms: RefCell<BTreeSet<(Moment, u64)>>,
    /// A task has yielded: the worker is to go round its other turns.
    yielded: Cell<bool>,
    /// The steps that turns inside a task of this loop have made during its
    /// step.
    inside: Cell<usize>,
}

impl Link {
    pub(crate) fn new() -> Link {
        Link {
            queue: Arc::new(Queue::new()),
            alarms: RefCell::default(),
            yielded: Cell::new(false),
            inside: Cell::new(0),
        }
    }

    /// Notes that a task has become ready again behind all that is ready.
    pub(crate) fn has_yielded(&self) {
        self.yielded.set(true);
    }

    pub(crate) fn take_yielded(&self) -> bool {
        self.yielded.take()
    }

    /// A turn inside has made so many steps.
    pub(crate) fn has_worked(&self, steps: usize) {
        self.inside.set(self.inside.get() + steps);
    }

    pub(crate) fn take_worked(&self) -> usize {
        self.inside.take()
    }

    /// The first moment at which something passes.
    pub(crate) fn alarm(&self) -> Option<Moment> {
        self.alarms.borrow().first().map(|&(at, _)| at)
    }

    /// The tasks for which something has passed at `now`.
    pub(crate) fn passed(&self, now: Moment) -> Vec<u64> {
        let alarms = self.alarms.borrow();
        let passed = alarms.iter().take_while(|&&(at, _)| at <= now);
        passed.map(|&(_, key)| key).collect()
    }

    /// The first that passes for the task `key` does so at `at`, and no more
    /// at `before`.
    fn move_alarm(&self, key: u64, before: Option<Moment>, at: Option<Moment>) {
        let first = self.alarm();
        {
            let mut alarms = self.alarms.borrow_mut();
            if let Some(before) = before {
                alarms.remove(&(before, key));
            }
            if let Some(at) = at {
                alarms.insert((at, key));
            }
        }
        // One that has gone does no harm: the timer rings once in vain.
        if at.is_some_and(|at| first.is_none_or(|f| at < f)) {
            self.queue.nudge();
        }
    }
}

/// The flag by which another thread cancels a turn: the time it allows, in
/// microseconds, or `NOT_RAISED`.
pub(crate) struct Remote {
    allowed: AtomicU64,
    queue: Arc<Queue>,
}

const NOT_RAISED: u64 = u64::MAX;

impl Remote {
    pub(crate) fn raise(&self, allowed: Option<Duration>) {
        // The turn's grace period bounds what is allowed, so a caller that
        // names no time asks for the most.
        let micros = allowed.map_or(NOT_RAISED - 1, |d| {
            u64::try_from(d.as_micros())
                .unwrap_or(u64::MAX)
                .min(NOT_RAISED - 1)
        });
        // Release: what the caller did before is seen by whoever takes it.
        self.allowed.fetch_min(micros, Ordering::Release);
        self.queue.poke();
    }

    fn take(&self) -> Option<Duration> {
        if self.allowed.load(Ordering::Relaxed) == NOT_RAISED {
            return None;
        }
        match self.allowed.swap(NOT_RAISED, Ordering::Acquire) {
            NOT_RAISED => None,
            micros => Some(Duration::from_micros(micros)),
        }
    }
}

/// What tests watch and decide ([`crate::task::testing`]).
pub(crate) trait Probe {
    /// A wait of the task is about to begin.
    fn wait_begins(&self, node: &Rc<Node>);
    /// A wait of the task has suspended it for the first time.
    fn wait_suspends(&self, node: &Rc<Node>);
    /// The task makes a slow check.
    fn slow_check(&self, node: &Rc<Node>);
    /// Which of `ready` tasks goes next.
    fn choose(&self, ready: usize) -> usize;
}

/// What the tasks of one turn have in common.
pub(crate) struct TurnState {
    pub(crate) source: Arc<dyn Monotonic>,
    pub(crate) grace: Duration,
    pub(crate) steps: u32,
    pub(crate) link: Rc<Link>,
    pub(crate) probe: Option<Rc<dyn Probe>>,
    /// The turn's name in a test; empty where there is no probe.
    pub(crate) label: String,
    remote: Arc<Remote>,
    deadline: Cell<Option<Moment>>,
}

impl TurnState {
    pub(crate) fn new(
        source: Arc<dyn Monotonic>,
        grace: Duration,
        steps: u32,
        link: Rc<Link>,
        probe: Option<Rc<dyn Probe>>,
        label: String,
    ) -> TurnState {
        TurnState {
            remote: Arc::new(Remote {
                allowed: AtomicU64::new(NOT_RAISED),
                queue: link.queue.clone(),
            }),
            source,
            grace,
            steps,
            link,
            probe,
            label,
            deadline: Cell::new(None),
        }
    }

    pub(crate) fn remote(&self) -> Arc<Remote> {
        self.remote.clone()
    }
}

/// The live waits of a task.
#[derive(Default)]
struct Waits {
    /// Their numbers, the oldest first.
    live: SmallVec<[u32; 4]>,
    next: u32,
    /// How the innermost is woken: the waker of its last poll.
    waker: Option<Waker>,
}

/// The nodes below one, the oldest first.
///
/// A list that keeps its room, so that a task whose groups follow one another
/// allocates once. Most groups are small and end as a whole, and then it is
/// emptied; a node that leaves before the others leaves its place empty, and
/// the list is made shorter once half of it is, so that one long group costs
/// each of its branches the same.
#[derive(Default)]
struct Children {
    next: u64,
    /// The places that are not empty.
    live: usize,
    /// By number, in order.
    nodes: Vec<(u64, Weak<Node>)>,
}

impl Children {
    fn enter(&mut self, node: &Rc<Node>) -> u64 {
        let seat = self.next;
        self.next += 1;
        self.live += 1;
        self.nodes.push((seat, Rc::downgrade(node)));
        seat
    }

    fn leave(&mut self, seat: u64) {
        let Ok(at) = self.nodes.binary_search_by_key(&seat, |&(s, _)| s) else {
            return;
        };
        self.live -= 1;
        if self.live == 0 {
            self.nodes.clear();
            return;
        }
        self.nodes[at].1 = Weak::new();
        if self.nodes.len() > 32 && self.live * 2 < self.nodes.len() {
            // Those that have left are the only ones without a node: each
            // leaves before its node is dropped.
            self.nodes.retain(|(_, node)| node.strong_count() > 0);
        }
    }
}

/// One task, as signals see it.
pub(crate) struct Node {
    pub(crate) words: TaskWords,
    pub(crate) turn: Rc<TurnState>,
    /// The task around this one: that of the `parallel` whose branch it is,
    /// or the one that runs its turn.
    parent: Option<Rc<Node>>,
    /// Which branch it is. None for the first task of a turn.
    branch: Option<usize>,
    /// By which the loop that runs the task finds it, while it does.
    key: Cell<Option<u64>>,
    /// What stands for the task among the alarms of that loop.
    alarm: Cell<Option<Moment>>,
    /// No signal comes from above.
    shielded: Cell<bool>,
    /// The task above commits, and did when this one was started: of what it
    /// holds back nothing comes from there yet.
    within_commit: Cell<bool>,
    seat: Cell<Option<u64>>,
    pending: Cell<Kinds>,
    raised: Cell<[Option<Raised>; 3]>,
    unwinding: Cell<Option<SignalKind>>,
    /// How many unwindings have begun, and by which signal the last did.
    unwindings: Cell<(u32, Option<SignalKind>)>,
    committing: Cell<u32>,
    /// The commits that delay a limit: of this task, and of those below that
    /// have a seat and are not shielded.
    commits: Cell<u32>,
    /// The atoms whose `update` runs its function in this task.
    updating: RefCell<Vec<AtomId>>,
    /// The turns that run inside this task.
    hosting: Cell<u32>,
    children: RefCell<Children>,
    waits: RefCell<Waits>,
    watchers: RefCell<Waiting>,
}

/// The service of an atom, by its address, and its number there.
pub(crate) type AtomId = (usize, u32);

impl Node {
    fn make(
        turn: Rc<TurnState>,
        parent: Option<Rc<Node>>,
        branch: Option<usize>,
        depth: u64,
    ) -> Node {
        Node {
            words: TaskWords {
                budget: Cell::new(Budget::full(turn.steps)),
                depth: Cell::new(depth),
            },
            turn,
            parent,
            branch,
            key: Cell::new(None),
            alarm: Cell::new(None),
            shielded: Cell::new(false),
            within_commit: Cell::new(false),
            seat: Cell::new(None),
            pending: Cell::default(),
            raised: Cell::new([None; 3]),
            unwinding: Cell::new(None),
            unwindings: Cell::new((0, None)),
            committing: Cell::new(0),
            commits: Cell::new(0),
            updating: RefCell::default(),
            hosting: Cell::new(0),
            children: RefCell::default(),
            waits: RefCell::default(),
            watchers: RefCell::default(),
        }
    }

    /// The first task of a turn, inside the task `outer` if there is one.
    pub(crate) fn of_turn(turn: Rc<TurnState>, outer: Option<Rc<Node>>) -> Rc<Node> {
        let depth = outer.as_ref().map_or(0, |o| o.words.depth.get());
        Rc::new(Node::make(turn, outer, None, depth))
    }

    /// A branch of `parent`, linked to it.
    pub(crate) fn of_branch(parent: &Rc<Node>, index: usize, depth: u64) -> Rc<Node> {
        let node = Rc::new(Node::make(
            parent.turn.clone(),
            Some(parent.clone()),
            Some(index),
            depth,
        ));
        node.take_seat();
        node
    }

    /// The loop runs the task from now on, and finds it by `key`.
    pub(crate) fn begin(&self, key: u64) {
        self.key.set(Some(key));
        self.set_alarm();
    }

    /// By which the loop finds the task, while it runs it.
    pub(crate) fn key(&self) -> Option<u64> {
        self.key.get()
    }

    /// The task has ended.
    pub(crate) fn end(&self) {
        if let (Some(key), before @ Some(_)) = (self.key.take(), self.alarm.take()) {
            self.turn.link.move_alarm(key, before, None);
        }
        self.leave_seat();
    }

    /// Tells the loop when something passes here first. Whatever changes the
    /// deadline or a limit does this.
    fn set_alarm(&self) {
        let Some(key) = self.key.get() else { return };
        let at = self.next_alarm();
        let before = self.alarm.replace(at);
        if at != before {
            self.turn.link.move_alarm(key, before, at);
        }
    }

    /// The turn of this node, which is its first, has the deadline `at`.
    pub(crate) fn set_deadline(&self, at: Option<Moment>) {
        self.turn.deadline.set(at);
        self.set_alarm();
    }

    /// Hangs the node below its parent: from now on it gets the signals that
    /// reach that one, and at once those that are pending there. Not so if
    /// the parent unwinds; and what a commit of the parent holds back it gets
    /// when that is over.
    fn take_seat(self: &Rc<Node>) {
        let parent = self.parent.as_ref().expect("a node below another");
        let seat = parent.children.borrow_mut().enter(self);
        self.seat.set(Some(seat));
        self.shielded.set(parent.unwinding.get().is_some());
        self.within_commit.set(parent.committing.get() > 0);
        let commits = self.commits.get();
        self.for_those_above(|n| n.commits.set(n.commits.get() + commits));
        self.inherit();
        self.wake_if_due();
    }

    /// Whether `kind` comes here from the task above.
    fn lets_in(&self, kind: SignalKind) -> bool {
        self.seat.get().is_some()
            && !self.shielded.get()
            && !(self.within_commit.get() && HELD_BY_COMMIT.contains(&kind))
    }

    /// Takes over what is pending at the task above, as far as it comes from
    /// there. What this task unwinds by it has got already.
    fn inherit(&self) {
        let Some(parent) = &self.parent else { return };
        for kind in ORDER {
            if parent.is_pending(kind) && self.lets_in(kind) && self.unwinding.get() != Some(kind) {
                self.pending.set(self.pending.get().with(kind));
            }
        }
    }

    /// Takes the node out of the tree. A commit whose guard is still kept
    /// somewhere, or was leaked, delays no limit above it any more.
    fn leave_seat(&self) {
        if self.seat.get().is_none() {
            return;
        }
        let commits = self.commits.get();
        if commits > 0 {
            self.for_those_above(|n| n.uncount(commits));
        }
        if let (Some(seat), Some(parent)) = (self.seat.take(), &self.parent) {
            parent.children.borrow_mut().leave(seat);
        }
    }

    /// The keys of the branches below this one, in the order in which they
    /// were started.
    pub(crate) fn branches(&self) -> Vec<u64> {
        let children = self.children.borrow();
        let nodes = children.nodes.iter().filter_map(|(_, n)| n.upgrade());
        nodes
            .filter(|n| !n.is_root())
            .filter_map(|n| n.key.get())
            .collect()
    }

    /// The node of the turn's first task.
    pub(crate) fn root(self: &Rc<Node>) -> &Rc<Node> {
        let mut node = self;
        while node.branch.is_some() {
            node = node.parent.as_ref().expect("a branch has a parent");
        }
        node
    }

    /// The task that runs the turn of this node, which is its first.
    pub(crate) fn around(&self) -> Option<&Rc<Node>> {
        self.parent.as_ref().filter(|_| self.is_root())
    }

    pub(crate) fn is_root(&self) -> bool {
        self.branch.is_none()
    }

    /// Whether this is `other` or a task that it started, at any depth.
    pub(crate) fn is_at_or_below(self: &Rc<Node>, other: &Rc<Node>) -> bool {
        let mut node = self;
        loop {
            if Rc::ptr_eq(node, other) {
                return true;
            }
            match &node.parent {
                Some(p) => node = p,
                None => return false,
            }
        }
    }

    /// The task's name in a test: the turn's, then the number of the branch
    /// at each level.
    pub(crate) fn path(&self) -> String {
        match (self.branch, &self.parent) {
            (Some(index), Some(parent)) => format!("{}.{index}", parent.path()),
            _ => self.turn.label.clone(),
        }
    }

    // ── What is pending ────────────────────────────────────────────────

    /// The signal to deliver now, if there is one.
    pub(crate) fn due(&self) -> Option<SignalKind> {
        if self.unwinding.get().is_some() || self.hosting.get() > 0 {
            return None;
        }
        let pending = self.pending.get();
        let holds = self.committing.get() > 0;
        ORDER
            .into_iter()
            .find(|k| pending.has(*k) && !(holds && HELD_BY_COMMIT.contains(k)))
    }

    /// What a signal does at a slow check.
    pub(crate) fn state(&self) -> Pending {
        if self.pending.get() == Kinds::default() {
            Pending::None
        } else if self.due().is_some() {
            Pending::Due
        } else {
            Pending::Held
        }
    }

    pub(crate) fn is_pending(&self, kind: SignalKind) -> bool {
        self.pending.get().has(kind)
    }

    pub(crate) fn first_pending(&self) -> Option<SignalKind> {
        self.pending.get().first()
    }

    pub(crate) fn unwinding(&self) -> Option<SignalKind> {
        self.unwinding.get()
    }

    /// How many unwindings the task has begun. It tells a later one from the
    /// one that is under way.
    pub(crate) fn unwindings(&self) -> u32 {
        self.unwindings.get().0
    }

    /// By which signal the last unwinding began since there were `before`. It
    /// may be over: a `Retry` can be handled.
    pub(crate) fn unwound_since(&self, before: u32) -> Option<SignalKind> {
        let (now, last) = self.unwindings.get();
        last.filter(|_| now != before)
    }

    fn unwind_by(&self, kind: SignalKind) {
        self.pending.set(self.pending.get().without(kind));
        self.unwinding.set(Some(kind));
        let (before, _) = self.unwindings.get();
        self.unwindings.set((before.wrapping_add(1), Some(kind)));
    }

    // ── Raising ────────────────────────────────────────────────────────

    /// Raises `kind` for this node and all that it reaches below, with
    /// `allowed` to unwind, or the grace period if that is less.
    pub(crate) fn raise(self: &Rc<Node>, kind: SignalKind, allowed: Duration) {
        let allowed = allowed.min(self.turn.grace);
        let now = self.turn.source.moment();
        let mut raised = self.raised.get();
        let before = raised[place(kind)];
        let mut entry = Raised {
            allowed: before.map_or(allowed, |b| b.allowed.min(allowed)),
            limit: before.and_then(|b| b.limit),
        };
        if kind == SignalKind::Retry || self.commits.get() == 0 {
            let limit = now.after(allowed);
            entry.limit = Some(entry.limit.map_or(limit, |l| l.min(limit)));
        }
        raised[place(kind)] = Some(entry);
        self.raised.set(raised);
        self.set_alarm();
        if before.is_some() {
            // Every task that it reaches has it already.
            return;
        }
        self.spread(kind);
    }

    /// Makes `kind` pending here and at all that it reaches below.
    fn spread(self: &Rc<Node>, kind: SignalKind) {
        let mut reached: Vec<Rc<Node>> = vec![self.clone()];
        while let Some(node) = reached.pop() {
            node.pending.set(node.pending.get().with(kind));
            node.wake_if_due();
            let children = node.children.borrow();
            reached.extend(
                children
                    .nodes
                    .iter()
                    .rev()
                    .filter_map(|(_, node)| node.upgrade())
                    .filter(|c| c.lets_in(kind)),
            );
        }
    }

    /// Spends the word and wakes whoever delivers, if a signal is due.
    fn wake_if_due(&self) {
        if self.due().is_none() {
            return;
        }
        let budget = &self.words.budget;
        budget.set(budget.get().spend());
        let waker = self.waits.borrow_mut().waker.take();
        if let Some(waker) = waker {
            waker.wake();
        }
        self.tell_watchers();
    }

    fn tell_watchers(&self) {
        let watchers = self.watchers.borrow_mut().take();
        for waker in watchers {
            waker.wake();
        }
    }

    /// Takes in what has come about since: a cancellation from another
    /// thread and a deadline that has passed, of this turn and of those
    /// around it.
    pub(crate) fn look(self: &Rc<Node>) {
        let mut node = self;
        loop {
            let root = node.root();
            root.look_here();
            match &root.parent {
                Some(outer) if root.seat.get().is_some() => node = outer,
                _ => return,
            }
        }
    }

    /// [`Node::look`] for the turn of this node alone, which is its first.
    pub(crate) fn look_here(self: &Rc<Node>) {
        if let Some(allowed) = self.turn.remote.take() {
            self.raise(SignalKind::Cancel, allowed);
        }
        if self.deadline_to_come().is_some() {
            self.pass(self.turn.source.moment());
        }
    }

    /// Raises the deadline of the turn if it has passed at `now`.
    pub(crate) fn pass(self: &Rc<Node>, now: Moment) {
        if self.is_root() && self.deadline_to_come().is_some_and(|at| at <= now) {
            self.raise(SignalKind::Deadline, self.turn.grace);
        }
    }

    fn deadline_to_come(&self) -> Option<Moment> {
        let raised = self.raised.get()[place(SignalKind::Deadline)].is_some();
        self.turn.deadline.get().filter(|_| !raised)
    }

    // ── Unwinding ──────────────────────────────────────────────────────

    /// Delivers `kind`, which is due: the task unwinds by it from now on.
    pub(crate) fn deliver(&self, kind: SignalKind) {
        debug_assert_eq!(self.due(), Some(kind));
        self.unwind_by(kind);
    }

    /// The task has failed with the signal `kind` by itself: a statement
    /// that asks for another run of its transaction, or a branch that did.
    /// `limit` is that of the branch.
    pub(crate) fn begin_unwinding(self: &Rc<Node>, kind: SignalKind, limit: Option<Moment>) {
        if self.unwinding.get().is_some() {
            return;
        }
        self.unwind_by(kind);
        self.tell_watchers();
        let mut node = self;
        loop {
            if node.raised.get()[place(kind)].is_some() {
                return;
            }
            match &node.parent {
                Some(p) if node.lets_in(kind) => node = p,
                _ => break,
            }
        }
        let own = self.turn.source.moment().after(self.turn.grace);
        let limit = limit.map_or(own, |l| l.min(own));
        let mut raised = self.raised.get();
        raised[place(kind)] = Some(Raised {
            allowed: self.turn.grace,
            limit: Some(limit),
        });
        self.raised.set(raised);
        self.set_alarm();
    }

    /// Ends the unwinding that a `Retry` began: whoever handles it is about
    /// to run its work again. Says whether there was one.
    pub(crate) fn retry_handled(&self) -> bool {
        if self.unwinding.get() != Some(SignalKind::Retry) {
            return false;
        }
        self.unwinding.set(None);
        self.pending
            .set(self.pending.get().without(SignalKind::Retry));
        let mut raised = self.raised.get();
        raised[place(SignalKind::Retry)] = None;
        self.raised.set(raised);
        self.set_alarm();
        // One of the turn is not this task's to handle.
        self.inherit();
        // What was held back is due from now on.
        self.start_limits(true);
        self.wake_if_due();
        true
    }

    /// Starts the time to unwind of the signals raised at this node that a
    /// commit holds back; `anew` also that of those whose time runs.
    fn start_limits(&self, anew: bool) {
        if self.commits.get() > 0 {
            return;
        }
        let mut raised = self.raised.get();
        for kind in [SignalKind::Cancel, SignalKind::Deadline] {
            if let Some(r) = &mut raised[place(kind)]
                && (anew || r.limit.is_none())
            {
                r.limit = Some(self.turn.source.moment().after(r.allowed));
            }
        }
        self.raised.set(raised);
        self.set_alarm();
    }

    /// The moment by which the task must have ended, if it is being stopped.
    pub(crate) fn limit(&self) -> Option<Moment> {
        let mut least = self.own_limit();
        let mut node = self;
        while let Some(parent) = &node.parent {
            least = earlier(least, parent.own_limit());
            node = parent;
        }
        least
    }

    fn own_limit(&self) -> Option<Moment> {
        self.raised
            .get()
            .into_iter()
            .flatten()
            .filter_map(|r| r.limit)
            .min()
    }

    /// The signal raised here whose limit has passed.
    pub(crate) fn overdue(&self, now: Moment) -> Option<SignalKind> {
        let raised = self.raised.get();
        ORDER
            .into_iter()
            .find(|&k| raised[place(k)].is_some_and(|r| r.limit.is_some_and(|l| l <= now)))
    }

    /// The first moment at which something passes at this node.
    fn next_alarm(&self) -> Option<Moment> {
        let deadline = self.deadline_to_come().filter(|_| self.is_root());
        earlier(self.own_limit(), deadline)
    }

    /// The moment that bounds a statement or a call begun now.
    pub(crate) fn bound(&self) -> Option<Moment> {
        if self.committing.get() > 0 {
            return None;
        }
        let (mut node, mut least) = (self, None);
        // A task that unwinds has what is left of its limit, and what is a part
        // of a commit has no deadline from above it.
        let mut by_limits = false;
        loop {
            by_limits |= node.unwinding.get().is_some();
            least = earlier(least, node.own_limit());
            if node.is_root() && !by_limits {
                least = earlier(least, node.turn.deadline.get());
            }
            by_limits |= node.shielded.get() || node.within_commit.get();
            match &node.parent {
                Some(p) => node = p,
                None => return least,
            }
        }
    }

    // ── Holding back ───────────────────────────────────────────────────

    /// Begins a commit, unless a signal is due. Says whether it delays the
    /// limits here and above.
    pub(crate) fn begin_commit(&self) -> Result<bool, SignalKind> {
        if let Some(kind) = self.due() {
            return Err(kind);
        }
        self.committing.set(self.committing.get() + 1);
        // The time to unwind of a task that unwinds has begun already.
        let counts = self.unwinding.get().is_none();
        if counts {
            self.commits.set(self.commits.get() + 1);
            self.for_those_above(|n| n.commits.set(n.commits.get() + 1));
        }
        Ok(counts)
    }

    pub(crate) fn end_commit(&self, counts: bool) {
        self.committing.set(self.committing.get() - 1);
        if counts {
            self.uncount(1);
            self.for_those_above(|n| n.uncount(1));
        }
        if self.committing.get() == 0 {
            self.let_go();
        }
        self.wake_if_due();
    }

    /// The commit is over: what it has held back goes on to those that were
    /// started within it and still run.
    fn let_go(&self) {
        let children = self.children.borrow();
        let within: Vec<Rc<Node>> = (children.nodes.iter())
            .filter_map(|(_, node)| node.upgrade())
            .filter(|c| c.within_commit.replace(false))
            .collect();
        drop(children);
        for child in within {
            for kind in HELD_BY_COMMIT {
                if self.is_pending(kind) && child.lets_in(kind) {
                    child.spread(kind);
                }
            }
        }
    }

    /// So many commits that have counted here are over.
    fn uncount(&self, commits: u32) {
        self.commits.set(self.commits.get() - commits);
        self.start_limits(false);
    }

    /// The nodes above this one whose limits wait for its commits: those from
    /// which a signal reaches it, now or once a commit is over.
    fn for_those_above(&self, f: impl Fn(&Node)) {
        let mut node = self;
        while let Some(parent) = &node.parent
            && node.seat.get().is_some()
            && !node.shielded.get()
        {
            f(parent);
            node = parent;
        }
    }

    /// The task runs the turn of `inner` from now on, and hands it the
    /// signals that are pending.
    pub(crate) fn host(inner: &Rc<Node>) {
        if let Some(outer) = &inner.parent {
            inner.take_seat();
            outer.hosting.set(outer.hosting.get() + 1);
        }
    }

    pub(crate) fn unhost(inner: &Rc<Node>) {
        if let Some(outer) = &inner.parent {
            inner.leave_seat();
            outer.hosting.set(outer.hosting.get() - 1);
            outer.wake_if_due();
        }
    }

    // ── Going over to another turn ─────────────────────────────────────

    /// The turn has ended, and its task goes on: no deadline, and of what is
    /// pending only a cancellation stays, and what comes from a turn around
    /// this one, which has not ended.
    pub(crate) fn leave_turn(&self) {
        self.turn.deadline.set(None);
        let mut raised = self.raised.get();
        for kind in [SignalKind::Deadline, SignalKind::Retry] {
            self.pending.set(self.pending.get().without(kind));
            if self.unwinding.get() != Some(kind) {
                raised[place(kind)] = None;
            }
        }
        self.raised.set(raised);
        self.set_alarm();
        self.inherit();
        self.refill();
    }

    // ── Waits ──────────────────────────────────────────────────────────

    /// Enters a wait, and gives its number.
    pub(crate) fn begin_wait(&self) -> u32 {
        let mut waits = self.waits.borrow_mut();
        let id = waits.next;
        waits.next = waits.next.wrapping_add(1);
        waits.live.push(id);
        id
    }

    /// Whether the wait `id` is the one that delivers.
    pub(crate) fn is_innermost(&self, id: u32) -> bool {
        self.waits.borrow().live.first() == Some(&id)
    }

    /// The number of the next wait: it changes when one is made.
    pub(crate) fn waits_made(&self) -> u32 {
        self.waits.borrow().next
    }

    /// Whether no wait of the task delivers.
    pub(crate) fn has_no_wait(&self) -> bool {
        self.waits.borrow().live.is_empty()
    }

    pub(crate) fn is_live(&self, id: u32) -> bool {
        self.waits.borrow().live.contains(&id)
    }

    /// Keeps `waker` to wake the innermost wait.
    pub(crate) fn set_waker(&self, waker: &Waker) {
        let mut waits = self.waits.borrow_mut();
        match &mut waits.waker {
            Some(w) => w.clone_from(waker),
            none => *none = Some(waker.clone()),
        }
    }

    /// The wait `id` has ended, and the word is full again. No wait is left
    /// that delivers: frames may be about to be entered with its result, and
    /// they come before the natives that wait further out.
    pub(crate) fn end_wait(&self, id: u32) {
        let mut waits = self.waits.borrow_mut();
        if waits.live.contains(&id) {
            waits.live.clear();
            waits.waker = None;
        }
        drop(waits);
        self.refill();
    }

    /// Stores the word that a task has after a wait.
    pub(crate) fn refill(&self) {
        let after = Budget::after_wait(self.turn.steps, self.state());
        self.words.budget.set(after);
    }

    /// The wait `id` was dropped before it ended.
    pub(crate) fn drop_wait(&self, id: u32) {
        let mut waits = self.waits.borrow_mut();
        // The one made last is dropped first, mostly.
        if let Some(at) = waits.live.iter().rposition(|&w| w == id) {
            waits.live.remove(at);
        }
    }

    // ── Atoms ──────────────────────────────────────────────────────────

    /// The function of an `update` of the atom `atom` runs in this task until
    /// what this gives is dropped.
    pub(crate) fn updates(self: &Rc<Node>, atom: AtomId) -> Updates {
        self.updating.borrow_mut().push(atom);
        Updates(self.clone(), atom)
    }

    /// Whether this task, or one above it, runs the function of an `update`
    /// of the atom `atom`.
    pub(crate) fn is_updating(&self, atom: AtomId) -> bool {
        let mut node = self;
        loop {
            if node.updating.borrow().contains(&atom) {
                return true;
            }
            match &node.parent {
                Some(p) => node = p,
                None => return false,
            }
        }
    }

    // ── Those who wait for a signal without a wait of the task ─────────

    pub(crate) fn watch(&self, place: &mut Option<u64>, waker: &Waker) {
        self.watchers.borrow_mut().enter(place, waker);
    }

    pub(crate) fn unwatch(&self, place: Option<u64>) {
        self.watchers.borrow_mut().leave(place);
    }
}

/// An `update` that is under way in a task ([`Node::updates`]).
pub(crate) struct Updates(Rc<Node>, AtomId);

impl Drop for Updates {
    fn drop(&mut self) {
        let mut updating = self.0.updating.borrow_mut();
        if let Some(at) = updating.iter().rposition(|a| *a == self.1) {
            updating.remove(at);
        }
    }
}

/// The earlier of two moments, where there are any.
pub(crate) fn earlier(a: Option<Moment>, b: Option<Moment>) -> Option<Moment> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pending: Vec<_> = ORDER.into_iter().filter(|&k| self.is_pending(k)).collect();
        f.debug_struct("Node")
            .field("branch", &self.branch)
            .field("pending", &pending)
            .field("unwinding", &self.unwinding.get())
            .field("committing", &(self.committing.get() > 0))
            .field("hosting", &(self.hosting.get() > 0))
            .finish_non_exhaustive()
    }
}
