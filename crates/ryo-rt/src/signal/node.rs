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
//!
//! A continuation turn has nobody above it. It knows the first task of the turn
//! whose region it uses, its *owner*, and that turn has a list of those that
//! run beside it. When the owner has ended, what reaches it is passed on to
//! them as a cancellation.
//!
//! # Limits and commits
//!
//! A commit outlives every limit, in whichever task it runs (*interim*). That
//! takes two things:
//!
//! - The time of a signal begins when the last commit that it has found under
//!   way is over. Those are the commits of the tasks that it reaches and, below
//!   a turn inside, of the continuation turns of that: whoever runs the turn has
//!   to wait for them. Each notes the scopes that wait for it. A commit that
//!   begins later is not waited for, or one after the other could put off a
//!   limit without end. What commits beside the body of a turn inside puts off
//!   the limits around that turn, but not that of the body, as if nothing were
//!   around it: then the first task of the turn has a limit of its own.
//! - When a limit has passed, its scope is *late* ([`Node::ends_now`]), and all
//!   at and below it is dropped but what commits, what is a part of that, and
//!   the tasks above it that wait for it. Each time a commit is over there the
//!   loop looks again ([`Node::past_limit`]). A task that is late raises
//!   nothing and begins no commit any more, so this ends when the commits do
//!   that were under way.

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
    /// How many commits have to be over before the time runs.
    waits: u32,
    /// The scope is further out. The limit is here because what commits beside
    /// the turn puts off the one there, and not that of its first task.
    from_above: bool,
}

/// What the loop that runs a region's tasks has to look at next, and how it
/// is woken.
#[derive(Debug)]
pub(crate) struct Link {
    pub(crate) queue: Arc<Queue>,
    /// When a deadline or a limit passes, and the key of the task that it
    /// concerns: for each task the first, if there is one.
    alarms: RefCell<BTreeSet<(Moment, u64)>>,
    /// The tasks that are late and may still have commits below them.
    late: RefCell<Vec<Weak<Node>>>,
    /// Something has changed for one of those.
    look_at_late: Cell<bool>,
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
            late: RefCell::default(),
            look_at_late: Cell::new(false),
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

    /// The loop has to look at the tasks that are late.
    fn look_at_late(&self) {
        self.look_at_late.set(true);
        self.queue.nudge();
    }

    /// The tasks that are late, in the order in which they became so, if
    /// something has changed there since this was asked.
    pub(crate) fn late(&self) -> Option<Vec<Rc<Node>>> {
        if !self.look_at_late.take() {
            return None;
        }
        let mut all = Vec::new();
        self.late.borrow_mut().retain(|node| {
            // One that has ended has no more below it, unless it was the body.
            let node = node.upgrade().filter(|n| {
                let is_body = n.is_root() && n.turn.owner.is_none();
                n.key.get().is_some() || is_body
            });
            all.extend(node.clone());
            node.is_some()
        });
        Some(all)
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
    /// The task has made a wait, whether or not it is ever awaited.
    fn wait_made(&self, node: &Rc<Node>);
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
    /// Of a continuation turn: the first task of the turn whose region it
    /// uses.
    owner: Option<Rc<Node>>,
    /// The first tasks of the continuation turns that run in this turn's
    /// region.
    beside: RefCell<Children>,
    /// Since the body has ended all of those have been cancelled, and had to be
    /// gone by then.
    stopped: Cell<Option<Moment>>,
}

impl TurnState {
    pub(crate) fn new(
        source: Arc<dyn Monotonic>,
        grace: Duration,
        steps: u32,
        link: Rc<Link>,
        probe: Option<Rc<dyn Probe>>,
        label: String,
        owner: Option<Rc<Node>>,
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
            owner,
            beside: RefCell::default(),
            stopped: Cell::new(None),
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

    fn all(&self) -> impl DoubleEndedIterator<Item = Rc<Node>> {
        self.nodes.iter().filter_map(|(_, node)| node.upgrade())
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
    /// The place below its parent or, for the first task of a continuation
    /// turn, among those beside its owner.
    seat: Cell<Option<u64>>,
    pending: Cell<Kinds>,
    raised: Cell<[Option<Raised>; 3]>,
    unwinding: Cell<Option<SignalKind>>,
    /// How many unwindings have begun, and by which signal the last did.
    unwindings: Cell<(u32, Option<SignalKind>)>,
    committing: Cell<u32>,
    /// How many of its commits delay a limit: those that began while it did not
    /// unwind.
    commits: Cell<u32>,
    /// The scopes, each with a signal, whose time waits for these.
    delays: RefCell<Vec<(Weak<Node>, SignalKind)>>,
    /// The signal whose limit is over for this task and all below it. Only
    /// commits go on there.
    late: Cell<Option<SignalKind>>,
    /// The atoms whose `update` runs its function in this task.
    updating: RefCell<Vec<AtomId>>,
    /// The turns that run inside this task.
    hosting: Cell<u32>,
    children: RefCell<Children>,
    waits: RefCell<Waits>,
    watchers: RefCell<Waiting>,
    /// The task has ended. Its turn may go on with those that it has started.
    over: Cell<bool>,
    /// The scopes that what this task starts is in, beside those of the task
    /// above: the marks that it has taken and, for the first task of a
    /// continuation turn, that turn and what it was started in.
    pub(crate) scopes: RefCell<Vec<u64>>,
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
            delays: RefCell::default(),
            late: Cell::new(None),
            updating: RefCell::default(),
            hosting: Cell::new(0),
            children: RefCell::default(),
            waits: RefCell::default(),
            watchers: RefCell::default(),
            over: Cell::new(false),
            scopes: RefCell::default(),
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

    /// The task has ended. The first of a turn stays where it is in the tree
    /// until the turn is over ([`Node::unhost`]): what reaches it from above is
    /// for the turns that it has started.
    pub(crate) fn end(&self) {
        if let (Some(key), before @ Some(_)) = (self.key.take(), self.alarm.take()) {
            self.turn.link.move_alarm(key, before, None);
        }
        if self.committing.get() > 0 {
            // Its guard is still kept somewhere, or was leaked.
            self.commit_is_over();
        }
        if self.is_root() {
            self.over.set(true);
            if let Some(owner) = &self.turn.owner
                && let Some(seat) = self.seat.take()
            {
                owner.turn.beside.borrow_mut().leave(seat);
            }
        } else {
            self.leave_seat();
        }
    }

    /// The first task of a continuation turn, which runs from now on, takes its
    /// place beside its owner.
    pub(crate) fn goes_beside(self: &Rc<Node>) {
        let owner = self.turn.owner.as_ref().expect("a continuation turn");
        let seat = owner.turn.beside.borrow_mut().enter(self);
        self.seat.set(Some(seat));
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

    /// Takes the node out of the tree.
    fn leave_seat(&self) {
        if let (Some(seat), Some(parent)) = (self.seat.take(), &self.parent) {
            parent.children.borrow_mut().leave(seat);
        }
    }

    /// The keys of the branches below this one, in the order in which they
    /// were started.
    pub(crate) fn branches(&self) -> Vec<u64> {
        let children = self.children.borrow();
        children
            .all()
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

    /// The task whose branch this is; none for the first of a turn.
    pub(crate) fn over_branch(&self) -> Option<&Rc<Node>> {
        self.parent.as_ref().filter(|_| !self.is_root())
    }

    /// The task that runs the turn of this node, which is its first.
    pub(crate) fn around(&self) -> Option<&Rc<Node>> {
        self.parent.as_ref().filter(|_| self.is_root())
    }

    /// The task whose end this one's may not outlast: the one above it, or the
    /// owner of a continuation turn.
    fn above(&self) -> Option<&Rc<Node>> {
        self.parent.as_ref().or(self.turn.owner.as_ref())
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
        let before = self.raised.get()[place(kind)];
        let held = match kind {
            SignalKind::Retry => Vec::new(),
            _ => self.commits_found(kind, false, allowed),
        };
        self.allows(kind, allowed, &held, false);
        // If it was raised before, every task that it reaches has it already,
        // and only the time may be shorter.
        self.reach(kind, before.is_none_or(|b| b.from_above));
    }

    /// Gives this node and all below it the time `allowed` to unwind by `kind`,
    /// or the grace period if that is less, from when the commits of the tasks
    /// `held` are over. It can only become less by that.
    fn allows(
        self: &Rc<Node>,
        kind: SignalKind,
        allowed: Duration,
        held: &[Rc<Node>],
        above: bool,
    ) {
        let allowed = allowed.min(self.turn.grace);
        let mut raised = self.raised.get();
        let entry = raised[place(kind)].get_or_insert(Raised {
            allowed,
            limit: None,
            waits: 0,
            from_above: above,
        });
        entry.allowed = entry.allowed.min(allowed);
        entry.from_above &= above;
        if entry.waits == 0 {
            entry.waits = held.len() as u32;
            for node in held {
                node.delays.borrow_mut().push((Rc::downgrade(self), kind));
            }
            self.starts_if_free(entry);
        }
        self.raised.set(raised);
        self.set_alarm();
    }

    /// The time of a signal that was raised here runs if no commit delays it.
    fn starts_if_free(&self, raised: &mut Raised) {
        if raised.waits == 0 {
            let limit = self.turn.source.moment().after(raised.allowed);
            raised.limit = Some(raised.limit.map_or(limit, |l| l.min(limit)));
        }
    }

    /// One of the commits that delay `kind` here is over.
    fn waits_for_one_less(&self, kind: SignalKind) {
        let mut raised = self.raised.get();
        if let Some(entry) = raised[place(kind)].as_mut().filter(|r| r.waits > 0) {
            entry.waits -= 1;
            self.starts_if_free(entry);
            self.raised.set(raised);
            self.set_alarm();
        }
    }

    /// The tasks whose commits delay the signal `kind` that is raised here, or
    /// has come from `above`: those that it reaches, and those of continuation
    /// turns below a turn inside that it reaches. The body of such a turn, whose
    /// limit these do not put off, gets one of its own then.
    fn commits_found(
        self: &Rc<Node>,
        kind: SignalKind,
        above: bool,
        allowed: Duration,
    ) -> Vec<Rc<Node>> {
        // Each with the turn inside that it runs beside.
        let mut found: Vec<(Rc<Node>, Option<usize>)> = Vec::new();
        // The turns inside that the signal reaches, each with the one around
        // it.
        let mut turns: Vec<(Rc<Node>, Option<usize>)> = Vec::new();
        let mut next = vec![(self.clone(), None, false)];
        while let Some((node, mut turn, beside)) = next.pop() {
            if node.is_root() && (above || !Rc::ptr_eq(&node, self)) {
                if !beside {
                    turns.push((node.clone(), turn));
                    turn = Some(turns.len() - 1);
                }
                let others = node.turn.beside.borrow();
                next.extend(others.all().map(|n| (n, turn, true)));
            }
            if node.commits.get() > 0 && !node.over.get() {
                found.push((node.clone(), turn.filter(|_| beside)));
            }
            let children = node.children.borrow();
            let reached = children.all().filter(|c| c.lets_in(kind));
            next.extend(reached.map(|n| (n, turn, beside)));
        }
        if found.iter().any(|(_, turn)| turn.is_some()) {
            for (at, (first, _)) in turns.iter().enumerate() {
                let around = |turn: Option<usize>| {
                    std::iter::successors(Some(at), |&t| turns[t].1).any(|t| turn == Some(t))
                };
                let others = found.iter().filter(|(_, turn)| !around(*turn));
                let others: Vec<_> = others.map(|(node, _)| node.clone()).collect();
                if others.len() < found.len() && !first.over.get() {
                    first.allows(kind, allowed, &others, true);
                }
            }
        }
        found.into_iter().map(|(node, _)| node).collect()
    }

    /// Makes `kind` pending here and at all that it reaches below.
    fn spread(self: &Rc<Node>, kind: SignalKind) {
        self.reach(kind, true);
    }

    /// Goes to all that `kind` reaches from here. It becomes pending there if
    /// it is new, and where the first task of a turn is over it is passed on to
    /// the continuation turns in any case. A scope that is late takes note of
    /// it for whoever asks, and it goes no further: there is nothing left to
    /// stop there but commits.
    fn reach(self: &Rc<Node>, kind: SignalKind, new: bool) {
        let mut reached: Vec<Rc<Node>> = vec![self.clone()];
        while let Some(node) = reached.pop() {
            if new {
                node.pending.set(node.pending.get().with(kind));
                node.wake_if_due();
            }
            if node.late.get().is_some() && HELD_BY_COMMIT.contains(&kind) {
                continue;
            }
            if node.over.get() && node.is_stopped() {
                node.stop_beside(false);
            }
            let children = node.children.borrow();
            reached.extend(children.all().rev().filter(|c| c.lets_in(kind)));
        }
    }

    /// The first task of the turn has ended and the turn is stopped, then or
    /// now: so are all continuation turns beside it, in what is left of its time
    /// (interim). Being asked again changes nothing unless that has become less.
    /// Beside one that is late nothing is left but commits.
    pub(crate) fn stop_beside(&self, by_signal: bool) {
        if self.late.get().is_some() {
            return;
        }
        let now = self.turn.source.moment();
        let left = self.time_to_stop(now, by_signal);
        let limit = now.after(left);
        if self
            .turn
            .stopped
            .get()
            .is_some_and(|before| before <= limit)
        {
            return;
        }
        self.turn.stopped.set(Some(limit));
        let turns: Vec<_> = self.turn.beside.borrow().all().collect();
        for first in turns {
            first.raise(SignalKind::Cancel, left);
        }
    }

    /// Until when the continuation turns beside this one had to be gone, if
    /// they have been stopped.
    pub(crate) fn beside_stopped(&self) -> Option<Moment> {
        self.turn.stopped.get()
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
    /// around it. For a continuation turn these are the one whose region it uses
    /// and those around that.
    pub(crate) fn look(self: &Rc<Node>) {
        let mut node = self;
        loop {
            let root = node.root();
            root.look_here();
            if root.parent.is_some() && root.seat.get().is_none() {
                return;
            }
            match root.above() {
                Some(above) => node = above,
                None => return,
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

    /// The deadline of the turn, if it has not passed yet and still counts.
    fn deadline_to_come(&self) -> Option<Moment> {
        if self.late.get().is_some() {
            return None;
        }
        let raised = self.raised.get()[place(SignalKind::Deadline)];
        let deadline = self.turn.deadline.get();
        deadline.filter(|_| raised.is_none_or(|r| r.from_above))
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
            waits: 0,
            from_above: false,
        });
        self.raised.set(raised);
        self.set_alarm();
    }

    /// Ends the unwinding that a `Retry` began: whoever handles it is about
    /// to run its work again. Says whether there was one. A task that is late
    /// has no time for another run.
    pub(crate) fn retry_handled(&self) -> bool {
        if self.unwinding.get() != Some(SignalKind::Retry) || self.is_late().is_some() {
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
        self.start_limits_anew();
        self.wake_if_due();
        true
    }

    /// Starts the time to unwind of the signals that this node is the scope of,
    /// also if it runs, unless a commit delays it.
    fn start_limits_anew(&self) {
        let mut raised = self.raised.get();
        for kind in HELD_BY_COMMIT {
            if let Some(r) = raised[place(kind)].as_mut().filter(|r| !r.from_above)
                && r.waits == 0
            {
                r.limit = None;
                self.starts_if_free(r);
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

    /// Whether the turn of this node, its first, is being stopped, and so what
    /// it starts and has started (interim): it unwinds by a signal, or one is
    /// pending that stops them too even if it ends before that is delivered.
    /// These are a cancellation and whatever comes from a turn around it. Its
    /// own deadline is over with its work, and a `Retry` that nothing has
    /// failed with is too.
    pub(crate) fn is_stopped(&self) -> bool {
        self.unwinding.get().is_some()
            || self.is_pending(SignalKind::Cancel)
            || self.around().is_some_and(|outer| {
                ORDER
                    .into_iter()
                    .any(|k| outer.is_pending(k) && self.lets_in(k))
            })
    }

    /// The time from `now` that a turn which is stopped leaves to what it
    /// starts and has started: what is left of the limits here and above, or
    /// all that a signal allows if a commit still delays its limit. A signal
    /// of its own that does not stop them ([`Node::is_stopped`]) is left out,
    /// unless the turn has ended `by_signal`.
    pub(crate) fn time_to_stop(&self, now: Moment, by_signal: bool) -> Duration {
        let unwinding = self.unwinding.get();
        let stops = |kind| by_signal || unwinding.is_some() || kind == SignalKind::Cancel;
        let has = |kind| unwinding == Some(kind) || self.is_pending(kind);
        let mut left = self.turn.grace;
        let mut above = Some(self);
        while let Some(node) = above {
            for (kind, raised) in ORDER.into_iter().zip(node.raised.get()) {
                let Some(raised) = raised else { continue };
                if std::ptr::eq(node, self) && !raised.from_above && !stops(kind) {
                    continue;
                }
                match raised.limit {
                    Some(limit) => left = left.min(limit.since(now)),
                    None if has(kind) => left = left.min(raised.allowed),
                    None => {}
                }
            }
            above = node.parent.as_deref();
        }
        left
    }

    /// The signal whose limit is over for this task: it had to be gone by then.
    /// The limits are those raised here and above. What bounds a continuation
    /// turn beside its own are the limits of the turn whose region it uses, as
    /// long as the body of that runs, and those around it: at these it is
    /// dropped too. None for what commits, or is a part of a commit, but for the
    /// limits below that.
    pub(crate) fn out_of_time(&self) -> Option<SignalKind> {
        let mut now = None;
        let kind = self.bounded_by(|node| {
            node.late.get().or_else(|| {
                node.own_limit()?;
                let now = *now.get_or_insert_with(|| self.turn.source.moment());
                node.overdue(now)
            })
        });
        kind.map(|kind| self.unwinding.get().unwrap_or(kind))
    }

    /// The signal whose limit the loop knows to be over for this task: it will
    /// drop it.
    pub(crate) fn is_late(&self) -> Option<SignalKind> {
        self.bounded_by(|node| node.late.get())
    }

    /// The first that `f` finds among the nodes whose limits this task has.
    fn bounded_by<T>(&self, mut f: impl FnMut(&Node) -> Option<T>) -> Option<T> {
        let mut node = self;
        let mut beside = false;
        loop {
            // The commit of the body is not the continuation turn's.
            if !beside && node.committing.get() > 0 {
                return None;
            }
            // Its own deadline is over with a body.
            if !node.over.get()
                && let Some(found) = f(node)
            {
                return Some(found);
            }
            if node.within_commit.get() {
                return None;
            }
            beside = node.parent.is_none();
            node = node.above()?;
        }
    }

    // ── Past the limit ─────────────────────────────────────────────────

    /// The time of this task and of all below it is over, by the signal `kind`.
    /// The loop that runs it drops what no commit keeps.
    pub(crate) fn ends_now(self: &Rc<Node>, kind: SignalKind) {
        if self.late.get().is_none() {
            self.late.set(Some(kind));
            self.set_alarm();
            let link = &self.turn.link;
            link.late.borrow_mut().push(Rc::downgrade(self));
            link.look_at_late();
        }
    }

    pub(crate) fn late(&self) -> Option<SignalKind> {
        self.late.get()
    }

    /// What is to be dropped at and below this task now that its time is over;
    /// none if that is all of it, since nothing there commits. A task stays that
    /// commits, with all that is a part of its commit, and so do those above it.
    pub(crate) fn past_limit(self: &Rc<Node>) -> Option<PastLimit> {
        struct Found {
            node: Rc<Node>,
            above: usize,
            /// Another loop runs it.
            inside: bool,
            stays: bool,
        }
        let found = |node: Rc<Node>, above: usize, inside: bool| Found {
            above,
            inside: inside || node.is_root(),
            stays: node.committing.get() > 0 && !node.over.get(),
            node,
        };
        // Each after the one above it.
        let mut all = vec![found(self.clone(), 0, false)];
        all[0].inside = false;
        let mut at = 0;
        while let Some(Found { node, inside, .. }) = all.get(at) {
            let (node, inside) = (node.clone(), *inside);
            let children = node.children.borrow();
            let apart = children.all().filter(|c| !c.within_commit.get());
            all.extend(apart.map(|c| found(c, at, inside)));
            if inside && node.is_root() {
                let beside = node.turn.beside.borrow();
                all.extend(beside.all().map(|c| found(c, at, true)));
            }
            at += 1;
        }
        for at in (1..all.len()).rev() {
            if all[at].stays {
                let above = all[at].above;
                all[above].stays = true;
            }
        }
        if !all[0].stays {
            return None;
        }
        let mut left = PastLimit::default();
        for task in &all[1..] {
            let above = &all[task.above];
            if above.inside || !above.stays {
                continue;
            }
            if task.inside {
                left.inside.push(task.node.clone());
            } else if !task.stays {
                left.dropped.extend(task.node.key.get());
            }
        }
        Some(left)
    }

    // ── What bounds a task ─────────────────────────────────────────────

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
        let limit = self.own_limit().filter(|_| self.late.get().is_none());
        earlier(limit, deadline)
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

    /// Begins a commit, unless a signal is due or the time of the task is over.
    /// Says whether it delays limits.
    pub(crate) fn begin_commit(&self) -> Result<bool, SignalKind> {
        if let Some(kind) = self.due().or_else(|| self.out_of_time()) {
            return Err(kind);
        }
        self.committing.set(self.committing.get() + 1);
        // The time to unwind of a task that unwinds has begun already.
        let counts = self.unwinding.get().is_none();
        if counts {
            self.commits.set(self.commits.get() + 1);
        }
        Ok(counts)
    }

    pub(crate) fn end_commit(&self, counts: bool) {
        self.committing.set(self.committing.get() - 1);
        if counts {
            self.commits.set(self.commits.get() - 1);
        }
        if self.committing.get() == 0 {
            self.let_go();
            self.commit_is_over();
        }
        self.wake_if_due();
    }

    /// The commit is over: what it has held back goes on to those that were
    /// started within it and still run. If they commit, that delays the limits
    /// as well from now on.
    fn let_go(&self) {
        let children = self.children.borrow();
        let within: Vec<Rc<Node>> = (children.all())
            .filter(|c| c.within_commit.replace(false))
            .collect();
        drop(children);
        for child in within {
            for kind in HELD_BY_COMMIT {
                if self.is_pending(kind) && child.lets_in(kind) {
                    child.delay_too(kind, &self.delays.borrow());
                    child.spread(kind);
                }
            }
        }
    }

    /// What `kind` finds here has to be over as well before the time of those
    /// `scopes` runs that wait for the commit above.
    fn delay_too(self: &Rc<Node>, kind: SignalKind, scopes: &[(Weak<Node>, SignalKind)]) {
        let scopes = scopes.iter().filter(|(_, k)| *k == kind);
        for scope in scopes.filter_map(|(scope, _)| scope.upgrade()) {
            let mut raised = scope.raised.get();
            let Some(entry) = &mut raised[place(kind)] else {
                continue;
            };
            let found = self.commits_found(kind, true, entry.allowed);
            entry.waits += found.len() as u32;
            for node in found {
                node.delays.borrow_mut().push((Rc::downgrade(&scope), kind));
            }
            scope.raised.set(raised);
        }
    }

    /// The task commits no more, or has ended: limits that have waited for that
    /// begin, and where one is over already the loops look what is left.
    fn commit_is_over(&self) {
        for (scope, kind) in self.delays.take() {
            if let Some(scope) = scope.upgrade() {
                scope.waits_for_one_less(kind);
            }
        }
        let mut above = Some(self);
        while let Some(node) = above {
            if node.late.get().is_some() {
                node.turn.link.look_at_late();
            }
            above = node.above().map(|n| &**n);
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

    /// The turn has ended, and its task goes on: it has no deadline, and what
    /// was pending is gone, but for a cancellation and for what comes from a
    /// turn around this one, which has not ended.
    pub(crate) fn leave_turn(&self) {
        self.turn.deadline.set(None);
        let mut raised = self.raised.get();
        for kind in [SignalKind::Deadline, SignalKind::Retry] {
            self.pending.set(self.pending.get().without(kind));
            // The limit that comes from a turn around this one stays too.
            let own = raised[place(kind)].is_some_and(|r| !r.from_above);
            if own && self.unwinding.get() != Some(kind) {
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

/// What is not kept by a commit below a task whose time is over
/// ([`Node::past_limit`]).
#[derive(Default)]
pub(crate) struct PastLimit {
    /// The keys of the tasks to drop, each with all below it.
    pub(crate) dropped: Vec<u64>,
    /// The first tasks of turns inside those that stay. The time of these is
    /// over as well, and their loops do the same there.
    pub(crate) inside: Vec<Rc<Node>>,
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
