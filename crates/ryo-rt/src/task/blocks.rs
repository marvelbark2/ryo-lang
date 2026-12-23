//! What a block of a task needs that natives run: a point to go back to, if it
//! may run again, and a value that holds for its time.

use core::any::{Any, TypeId};
use core::fmt;
use core::future::Future;
use std::rc::{Rc, Weak};

use super::Task;
use super::contexts::Table;
use super::drive::Drive;

// ── Marks ──────────────────────────────────────────────────────────────────

/// The contexts that a task has computed, in order, and how many that were in
/// all.
#[derive(Default)]
pub(crate) struct Trail<'r> {
    done: Vec<(u64, Computed<'r>)>,
    next: u64,
}

/// The context of this number, in the computation `stamp`.
pub(crate) struct Computed<'r> {
    table: Weak<Table<'r>>,
    number: u32,
    stamp: u64,
}

impl<'r> Trail<'r> {
    fn add(&mut self, computed: Computed<'r>) {
        self.done.push((self.next, computed));
        self.next += 1;
    }

    /// Adds what a child has done.
    pub(crate) fn extend(&mut self, child: Trail<'r>) {
        for (_, computed) in child.done {
            self.add(computed);
        }
    }

    /// Takes what was done since there was `at` in all.
    fn since(&mut self, at: u64) -> Vec<(u64, Computed<'r>)> {
        let first = self.done.partition_point(|&(n, _)| n < at);
        self.done.split_off(first)
    }
}

/// What is started within a mark is known by it until this is dropped.
struct Scope<'r> {
    drive: Rc<Drive<'r>>,
    number: u64,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        self.drive.end_mark(self.number);
    }
}

/// A point of a task to go back to ([`Task::mark`]). Dropping it keeps
/// everything.
#[must_use = "a mark does nothing unless it is taken back"]
pub struct TaskMark<'r> {
    task: Task<'r>,
    /// How much the task had done.
    at: u64,
    scope: Rc<Scope<'r>>,
}

impl<'r> TaskMark<'r> {
    /// Goes back: forgets the contexts that the task and its children have
    /// computed since, and cancels the continuation turns that they have
    /// started since, both before it returns. With these go all that were
    /// started by them in turn, at any depth, also by one that has ended
    /// (§19.3(2)). What a sibling has done stays. The future ends when none of
    /// those turns runs any more; they have the grace period, and what one of
    /// them starts meanwhile has what is left of it.
    ///
    /// It takes back no effects: those have marks of their own
    /// ([`crate::abi::HeldEffects::roll_back`]).
    pub fn take_back(self) -> impl Future<Output = ()> + use<'r> {
        let task = &self.task.0;
        let since = task.trail.borrow_mut().since(self.at);
        for (_, computed) in since {
            if let Some(table) = computed.table.upgrade() {
                let held = table.forget(computed.number, computed.stamp);
                task.drive.drop_logged(held);
            }
        }
        let scope = self.scope.clone();
        let mut turns = scope.drive.cancel_in(scope.number);
        drop(self);
        async move {
            while !turns.is_empty() {
                for turn in turns {
                    turn.ended().await;
                }
                turns = scope.drive.cancel_in(scope.number);
            }
        }
    }
}

impl Drop for TaskMark<'_> {
    fn drop(&mut self) {
        let task = &self.task.0;
        let mut scopes = task.node.scopes.borrow_mut();
        scopes.retain(|&s| s != self.scope.number);
        let left = task.recording.get() - 1;
        task.recording.set(left);
        if left == 0 {
            task.trail.borrow_mut().done.clear();
        }
    }
}

impl fmt::Debug for TaskMark<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskMark")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

// ── Values ─────────────────────────────────────────────────────────────────

/// The number of a scope, and its value.
type Set = (u64, Rc<dyn Any>);

/// The values that blocks of a task have set, by the number of the scope, the
/// last one last. A branch shares its parent's list until one of the two
/// changes its own.
#[derive(Default)]
pub(crate) struct Values {
    list: Option<Rc<Vec<Set>>>,
    next: u64,
}

impl Values {
    /// Those that a branch which starts now has.
    pub(crate) fn of_branch(&self) -> Values {
        Values {
            list: self.list.clone(),
            next: self.next,
        }
    }

    fn begin(&mut self, value: Rc<dyn Any>) -> u64 {
        let id = self.next;
        self.next += 1;
        Rc::make_mut(self.list.get_or_insert_default()).push((id, value));
        id
    }

    /// Ends the scope `id`, and gives its value back: dropping it runs code.
    fn end(&mut self, id: u64) -> Option<Rc<dyn Any>> {
        let list = Rc::make_mut(self.list.as_mut()?);
        let at = list.iter().rposition(|&(i, _)| i == id)?;
        let (_, value) = list.remove(at);
        if list.is_empty() {
            self.list = None;
        }
        Some(value)
    }

    fn find(&self, ty: TypeId) -> Option<Rc<dyn Any>> {
        let values = self.list.iter().flat_map(|list| list.iter().rev());
        let found = values.map(|(_, v)| v).find(|v| (***v).type_id() == ty);
        found.cloned()
    }
}

/// While it lives, its task has a value ([`Task::with_value`]).
#[must_use = "the value is gone when the scope is dropped"]
pub struct ValueScope<'r> {
    task: Task<'r>,
    id: u64,
}

impl Drop for ValueScope<'_> {
    fn drop(&mut self) {
        let value = self.task.0.values.borrow_mut().end(self.id);
        // Outside the borrow.
        self.task.0.drive.drop_logged(value);
    }
}

impl fmt::Debug for ValueScope<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ValueScope(..)")
    }
}

impl<'r> Task<'r> {
    /// Marks this point of the task, for a block that may have to run again
    /// within the turn: an explicit `transaction` (§19.3).
    pub fn mark(&self) -> TaskMark<'r> {
        let task = &self.0;
        task.recording.set(task.recording.get() + 1);
        let scope = Scope {
            drive: task.drive.clone(),
            number: task.drive.begin_mark(),
        };
        task.node.scopes.borrow_mut().push(scope.number);
        TaskMark {
            at: task.trail.borrow().next,
            task: self.clone(),
            scope: Rc::new(scope),
        }
    }

    pub(crate) fn has_computed(&self, table: &Rc<Table<'r>>, number: u32, stamp: u64) {
        if self.0.recording.get() > 0 {
            self.0.trail.borrow_mut().add(Computed {
                table: Rc::downgrade(table),
                number,
                stamp,
            });
        }
    }

    /// Gives the task `value` until the scope is dropped: for a block that
    /// changes what is done in it and in what it calls, such as `sudo`
    /// (§21.5(1)) or an explicit `transaction` (§19.2(5)). It is found by its
    /// Rust type ([`Task::value`]); of several of one type, that of the scope
    /// which began last counts.
    ///
    /// The branches of a `parallel` that begins meanwhile have it too, for as
    /// long as they run. Nobody else has: not a sibling of this task, whatever
    /// runs at the same time, nor a continuation turn or a turn inside that is
    /// started in the block. A service of the turn, which all of these see, is
    /// not the place for it. A task that goes over to another turn within the
    /// block ([`Task::go_over`]) keeps it.
    ///
    /// ```
    /// use std::rc::Rc;
    /// use ryo_rt::task::{Task, TurnEnd, TurnKind, testing::Sim};
    ///
    /// struct PoliciesOff;
    ///
    /// let sim = Sim::new(Rc::default());
    /// let turn = sim.runtime().turn(TurnKind::Test).run([], async |task: Task<'_>, []| {
    ///     let block = task.with_value(PoliciesOff);
    ///     assert!(task.value::<PoliciesOff>().is_some());
    ///     drop(block);
    ///     assert!(task.value::<PoliciesOff>().is_none());
    ///     Ok(())
    /// });
    /// assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    /// ```
    pub fn with_value<T: Any>(&self, value: T) -> ValueScope<'r> {
        ValueScope {
            id: self.0.values.borrow_mut().begin(Rc::new(value)),
            task: self.clone(),
        }
    }

    /// The value of the type `T` that a block of this task has set, or one
    /// around the `parallel` whose branch it is ([`Task::with_value`]). It is no
    /// service: [`crate::abi::NativeCx::service`] does not find it, so a native
    /// for which a block and the turn may both have something asks here first.
    pub fn value<T: Any>(&self) -> Option<Rc<T>> {
        let found = self.0.values.borrow().find(TypeId::of::<T>());
        found.and_then(|v| v.downcast().ok())
    }
}
