//! `parallel` and `parallel_map` (§11.6): a group of children, and the wait
//! of their parent.

use core::cell::RefCell;
use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};
use std::rc::Rc;
use std::time::Duration;

use super::contexts::Tables;
use super::drive::Role;
use super::effects::{EffectsCell, LogRef};
use super::wait::{Place, no_task};
use super::{Task, log_fault};
use crate::abi::{
    Completion, Failure, Fault, FaultKind, NativeCx, Owned, Results, SignalKind, Status, Value,
};
use crate::coll::list_get_owned;
use crate::signal::Moment;
use crate::signal::node::Node;

/// Runs `branches`, function values without parameters, as children of the
/// task that `cx` belongs to, and then `last` with a context and their values
/// in the order written (§11.6(1)).
///
/// The parent only waits. The children run beside it on the same worker, in
/// the same region, with the turn's held contexts and with a view of its
/// effects of their own. They become ready in the order written.
///
/// - The first branch that fails with an error or a fault decides: the others
///   are cancelled, and once all have ended the call fails with that failure
///   (§11.6(4)). Those that follow are logged; a branch that ends by its
///   cancellation is no failure (*interim*). A branch that has not started
///   never does (*interim*).
/// - If a signal stops the turn, each branch unwinds by it, and the call then
///   fails with it too, even if a branch had failed before: that failure is
///   logged (*interim*). A branch that fails with `Retry` stops its siblings,
///   and takes the place of an earlier error likewise, but a signal of the
///   turn comes before it.
/// - The effects of the branches are joined as they are written, not as they
///   have ended, and a cancelled branch's are among them. If the turn refuses
///   one there, the call fails with the fault `internal`.
///
/// No child outlives the call: if its future is dropped, they are too.
///
/// It ends like a native that waits: [`Status::Waiting`] with its future in
/// the channel of `cx`. Without a branch there is no wait, and `last` runs at
/// once. A host without a task is the fault `internal`.
pub fn parallel<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    branches: Vec<Owned<'r>>,
    last: impl FnOnce(&mut NativeCx<'_, 'r>, &mut Results<'_, 'r>, Vec<Value<'r>>) -> Status + 'r,
) -> Status {
    let limit = branches.len();
    let work = Work::Branches(branches.into_iter().map(Some).collect());
    run(cx, out, work, limit, last)
}

/// Calls `function` with each element of the list `items`, at most `limit` at
/// once, and then `last` with what the calls have given, sorted as their
/// elements are (§11.6(7)). Each call is a branch, by the rules of
/// [`parallel`]; the next one starts when one has ended.
///
/// If `limit` is not at least 1, nothing starts, and the call fails with the
/// fault `refinement` (*interim*).
pub fn parallel_map<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    items: Owned<'r>,
    limit: i64,
    function: Owned<'r>,
    last: impl FnOnce(&mut NativeCx<'_, 'r>, &mut Results<'_, 'r>, Vec<Value<'r>>) -> Status + 'r,
) -> Status {
    let limit = match usize::try_from(limit) {
        Ok(limit @ 1..) => limit,
        _ if limit > 0 => usize::MAX,
        _ => {
            return cx.fault(
                FaultKind::Refinement,
                format!("the limit of a `parallel_map` is {limit}, and must be at least 1"),
            );
        }
    };
    let Some(count) = items.val().list_len() else {
        return cx.fault(FaultKind::Internal, "`parallel_map` of what is no list");
    };
    let work = Work::Map {
        items,
        function,
        count,
    };
    run(cx, out, work, limit, last)
}

fn run<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    work: Work<'r>,
    limit: usize,
    last: impl FnOnce(&mut NativeCx<'_, 'r>, &mut Results<'_, 'r>, Vec<Value<'r>>) -> Status + 'r,
) -> Status {
    let count = work.count();
    if count == 0 {
        return last(cx, out, Vec::new());
    }
    let Some(parent) = cx.task().cloned() else {
        return cx.fail(Failure::Fault(no_task()));
    };
    if parent.0.node.key().is_none() {
        // Only the `Drop` of something that it held can still come here.
        let fault = Fault::internal("a task that has ended starts branches");
        return cx.fail(Failure::Fault(fault));
    }
    // The wait is made before the children start and before the back end wraps
    // the future: of the parent's waits it is the innermost.
    let place = Place::new(&parent.0.node);
    let group = Rc::new(Group {
        depth: parent.0.node.words.depth.get(),
        limit,
        count,
        state: RefCell::new(State {
            work,
            slots: Vec::with_capacity(count),
            running: 0,
            stopping: false,
            failure: None,
            limit: None,
            logs: Vec::new(),
            waiter: None,
        }),
        parent,
    });
    group.start();
    cx.wait(Box::pin(GroupWait {
        group,
        place,
        last: Some(last),
    }))
}

/// What the branches run.
enum Work<'r> {
    Branches(Vec<Option<Owned<'r>>>),
    Map {
        items: Owned<'r>,
        function: Owned<'r>,
        count: usize,
    },
}

impl<'r> Work<'r> {
    fn count(&self) -> usize {
        match self {
            Work::Branches(b) => b.len(),
            Work::Map { count, .. } => *count,
        }
    }

    /// The function value of the branch `index` and its argument.
    fn take(&mut self, index: usize) -> Result<(Owned<'r>, Option<Value<'r>>), Failure<'r>> {
        match self {
            Work::Branches(b) => Ok((b[index].take().expect("a branch starts once"), None)),
            Work::Map {
                items, function, ..
            } => {
                let item =
                    list_get_owned(items, index as i64).map_err(|e| Failure::Fault(e.fault()))?;
                Ok((function.clone(), Some(item)))
            }
        }
    }
}

/// One branch.
enum Slot<'r> {
    Running(u64, Task<'r>),
    Done(Value<'r>),
    Failed,
}

/// The children of one `parallel`.
pub(crate) struct Group<'r> {
    parent: Task<'r>,
    /// The parent's when it called `parallel`: the children count on from it
    /// (*interim*).
    depth: u64,
    /// How many run at once.
    limit: usize,
    count: usize,
    state: RefCell<State<'r>>,
}

struct State<'r> {
    work: Work<'r>,
    /// The branches that have started, in the order written.
    slots: Vec<Slot<'r>>,
    running: usize,
    /// A branch has failed: the others are cancelled and none starts.
    stopping: bool,
    failure: Option<Failure<'r>>,
    /// The time to unwind of a branch that failed with a signal of its own.
    limit: Option<Moment>,
    /// What the branches have recorded.
    logs: Vec<(usize, LogRef<'r>)>,
    waiter: Option<Waker>,
}

impl<'r> Group<'r> {
    /// Starts as many branches as may run now.
    fn start(self: &Rc<Self>) {
        loop {
            let (index, work) = {
                let mut state = self.state.borrow_mut();
                let index = state.slots.len();
                if state.stopping
                    || state.running >= self.limit
                    || index == self.count
                    || self.parent.0.node.due().is_some()
                {
                    return;
                }
                (index, state.work.take(index))
            };
            let (function, item) = match work {
                Ok(work) => work,
                Err(failure) => {
                    self.state.borrow_mut().slots.push(Slot::Failed);
                    self.failed(failure, None);
                    return;
                }
            };
            let task = self.child(index);
            let future = Box::pin(branch(task.clone(), function, item));
            let role = Role::Branch(self.clone(), index);
            let key = self.parent.0.drive.spawn(task.clone(), role, future);
            let mut state = self.state.borrow_mut();
            state.slots.push(Slot::Running(key, task));
            state.running += 1;
        }
    }

    fn child(&self, index: usize) -> Task<'r> {
        let effects = EffectsCell::of_branch(self.parent.clone());
        let parent = &self.parent.0;
        let task = Task::new(
            Node::of_branch(&parent.node, index, self.depth),
            parent.drive.clone(),
            parent.turn.clone(),
            effects,
            Tables::new(parent.contexts.borrow().now()),
        );
        task.0.recording.set(u32::from(parent.recording.get() > 0));
        task.0.values.replace(parent.values.borrow().of_branch());
        task
    }

    /// The branch `index` has ended with `result`, or was dropped past the
    /// limit of its cancellation or with the group. If the parent is late it
    /// will not go on, and asks for no failure: no sibling is cancelled for
    /// one, and an error is logged.
    pub(crate) fn ended(
        self: &Rc<Self>,
        index: usize,
        task: &Task<'r>,
        result: Option<Result<Value<'r>, Failure<'r>>>,
    ) {
        self.takes_trail(task);
        let has_failed = !matches!(result, Some(Ok(_)));
        let nobody_asks = has_failed && self.parent.0.node.is_late().is_some();
        let failure = {
            let mut state = self.state.borrow_mut();
            if let Some(log) = task.0.effects.take_log() {
                state.logs.push((index, log));
            }
            state.running -= 1;
            state.stopping |= nobody_asks;
            let (slot, failure) = match result {
                Some(Ok(value)) => (Slot::Done(value), None),
                Some(Err(failure)) => (Slot::Failed, Some(failure)),
                None if state.stopping => (Slot::Failed, None),
                None => (Slot::Failed, Some(Failure::Signal(SignalKind::Cancel))),
            };
            state.slots[index] = slot;
            failure
        };
        match failure {
            Some(failure) if nobody_asks => self.logs_other(failure),
            Some(failure) => self.failed(failure, task.0.node.limit()),
            None => {}
        }
        self.start();
        let waiter = {
            let mut state = self.state.borrow_mut();
            (state.running == 0).then(|| state.waiter.take()).flatten()
        };
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }

    /// What the child `task` has done that a mark takes back is the parent's
    /// from now on.
    pub(crate) fn takes_trail(&self, task: &Task<'r>) {
        if self.parent.0.recording.get() > 0 {
            let trail = task.0.trail.take();
            self.parent.0.trail.borrow_mut().extend(trail);
        }
    }

    /// A branch has failed; `limit` is what it had to unwind.
    fn failed(&self, failure: Failure<'r>, limit: Option<Moment>) {
        let parent = &self.parent;
        let mut state = self.state.borrow_mut();
        let by_signal = match &failure {
            // Its cancellation by this group, or a signal of the turn, which
            // the parent has too and fails with.
            Failure::Signal(SignalKind::Cancel) if state.stopping => return,
            Failure::Signal(kind)
                if parent.0.node.is_pending(*kind) && parent.0.node.due().is_some() =>
            {
                return;
            }
            Failure::Signal(_) => true,
            _ => false,
        };
        let replaces = match &state.failure {
            None => true,
            // A `Retry` prevails over an earlier error (interim).
            Some(Failure::Signal(_)) => false,
            Some(_) => by_signal,
        };
        let logged = if replaces {
            state.limit = limit.filter(|_| by_signal);
            state.failure.replace(failure)
        } else {
            Some(failure)
        };
        if state.stopping {
            drop(state);
        } else {
            state.stopping = true;
            let running: Vec<_> = state
                .slots
                .iter()
                .filter_map(|s| match s {
                    Slot::Running(_, task) => Some(task.0.node.clone()),
                    _ => None,
                })
                .collect();
            drop(state);
            for node in running {
                node.raise(SignalKind::Cancel, Duration::MAX);
            }
        }
        if let Some(failure) = logged {
            self.logs_other(failure);
        }
    }

    /// Logs a failure that is not the outcome, and drops it: an error can hold
    /// the last count of a value whose release panics.
    fn logs_other(&self, failure: Failure<'r>) {
        if !matches!(failure, Failure::Signal(_)) {
            self.parent.log(&failure);
        }
        self.parent.0.drive.drop_logged(failure);
    }

    /// Whether every branch has ended or will never start.
    fn is_over(&self) -> bool {
        let state = self.state.borrow();
        state.running == 0
            && (state.stopping
                || state.slots.len() == self.count
                || self.parent.0.node.due().is_some())
    }

    /// What the parent goes on with. The parent waits, so its effects are in
    /// their place.
    fn finish(&self) -> Result<Vec<Value<'r>>, Failure<'r>> {
        let parent = &self.parent;
        let (slots, failure, limit) = {
            let mut state = self.state.borrow_mut();
            (
                std::mem::take(&mut state.slots),
                state.failure.take(),
                state.limit.take(),
            )
        };
        let refused = parent.0.effects.join(self.logs()).err();
        let node = &parent.0.node;
        let failure = match (node.due(), failure) {
            (Some(kind), earlier) => {
                if let Some(f) = earlier {
                    self.logs_other(f);
                }
                node.deliver(kind);
                Some(Failure::Signal(kind))
            }
            (None, Some(Failure::Signal(kind))) => {
                node.begin_unwinding(kind, limit);
                Some(Failure::Signal(kind))
            }
            (None, failure) => failure,
        };
        match (failure, refused) {
            (Some(failure), refused) => {
                if let Some(fault) = refused {
                    log_fault(&*parent.0.turn.recorder, fault);
                }
                self.gives_back(slots);
                Err(failure)
            }
            (None, Some(fault)) => {
                self.gives_back(slots);
                Err(Failure::Fault(fault))
            }
            (None, None) => slots
                .into_iter()
                .map(|s| match s {
                    Slot::Done(v) => Ok(v),
                    _ => Err(Failure::Fault(Fault::internal(
                        "a branch has ended and left nothing",
                    ))),
                })
                .collect(),
        }
    }

    /// What the branches have recorded, in the order written.
    fn logs(&self) -> Vec<LogRef<'r>> {
        let mut logs = std::mem::take(&mut self.state.borrow_mut().logs);
        logs.sort_by_key(|&(index, _)| index);
        logs.into_iter().map(|(_, log)| log).collect()
    }

    /// Drops the values that nobody gets. One whose release panics changes
    /// neither the outcome nor what becomes of the others.
    fn gives_back(&self, slots: Vec<Slot<'r>>) {
        for slot in slots {
            self.parent.0.drive.drop_logged(slot);
        }
    }

    /// The parent's wait is over, or was dropped: then the children that run
    /// are dropped as well, and what they have recorded is joined all the
    /// same.
    fn give_up(&self) {
        let (slots, work, failure) = {
            let mut state = self.state.borrow_mut();
            state.stopping = true;
            let none = Work::Branches(Vec::new());
            (
                std::mem::take(&mut state.slots),
                std::mem::replace(&mut state.work, none),
                state.failure.take(),
            )
        };
        let drive = &self.parent.0.drive;
        for (index, slot) in slots.iter().enumerate() {
            if let Slot::Running(key, task) = slot {
                let dropped = drive.drop_tree(*key);
                drive.drop_logged(dropped);
                if let Some(log) = task.0.effects.take_log() {
                    self.state.borrow_mut().logs.push((index, log));
                }
            }
        }
        self.gives_back(slots);
        drive.drop_logged(work);
        drive.drop_logged(failure);
        if !drive.is_closed() {
            let parent = &self.parent.0;
            parent.effects.join_late(self.logs(), &parent.turn.recorder);
        }
    }
}

/// What a child runs. One that has a signal due when its turn first comes
/// never starts.
async fn branch<'r>(
    task: Task<'r>,
    function: Owned<'r>,
    item: Option<Value<'r>>,
) -> Result<Value<'r>, Failure<'r>> {
    if let Some(kind) = task.0.node.due() {
        task.0.node.deliver(kind);
        return Err(Failure::Signal(kind));
    }
    task.run_call(function, item.as_slice()).await
}

/// The wait of the parent. A signal does not end it, since the children have
/// it too; dropping it drops them.
struct GroupWait<'r, L> {
    group: Rc<Group<'r>>,
    place: Place,
    last: Option<L>,
}

impl<L> Unpin for GroupWait<'_, L> {}

impl<'r, L> Future for GroupWait<'r, L>
where
    L: FnOnce(&mut NativeCx<'_, 'r>, &mut Results<'_, 'r>, Vec<Value<'r>>) -> Status + 'r,
{
    type Output = Completion<'r>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        let this = self.get_mut();
        if !this.group.is_over() {
            let mut state = this.group.state.borrow_mut();
            match &mut state.waiter {
                Some(w) => w.clone_from(cx.waker()),
                none => *none = Some(cx.waker().clone()),
            }
            return Poll::Pending;
        }
        let last = this.last.take().expect("a wait polled after its end");
        let finished = this.group.finish();
        this.place.end();
        Poll::Ready(match finished {
            Ok(values) => Completion::Finish(Box::new(move |cx, out| last(cx, out, values))),
            Err(failure) => Completion::Failed(failure),
        })
    }
}

impl<L> Drop for GroupWait<'_, L> {
    fn drop(&mut self) {
        self.group.give_up();
    }
}

impl fmt::Debug for Group<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Group")
            .field("count", &self.count)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}
