//! The host of a task's calls, and the way to the back end.

use core::any::{Any, TypeId};
use core::ptr::NonNull;
use std::rc::Rc;

use super::effects::Boxed;
use super::{Task, caught, drop_logged};
use crate::abi::{Channel, Failure, HeldEffects, Host, NativeCx, Status, Val};
use crate::desc::{DescTable, TypeDesc};
use crate::layout::{ObjHeader, Word};

/// What runs Ryo code: the interpreter, with the native tier behind it. A
/// [`crate::task::Runtime`] has one.
///
/// It is entered for each call of a function value, and again from inside a
/// call, so it takes a shared reference; its frames belong to the call.
/// However many of them a call that waits has, it gives back a single future,
/// whose last step ([`crate::abi::Completion::Finish`]) enters the innermost
/// one again. Ryo code of the task runs in that step and not in the future,
/// which has no context.
///
/// What a back end owes to the task that it is given:
///
/// - Every future that makes it wait goes through [`Task::wait`], but for the
///   one of [`Task::slow_check`], which has done so already.
/// - It steps the budget of [`Task::words`] at each check, and asks
///   [`Task::slow_check`] when the check is slow.
/// - It counts its frames in the depth of [`Task::words`], those that wait
///   too.
/// - When a native, or a step at a savepoint, fails with
///   [`Failure::Signal`] without having waited, it calls
///   [`crate::signal::Signals::begin_unwinding`].
/// - Of the failures of one frame and of its deferred code the first goes on,
///   but a signal comes before an error or a fault (*interim*). Those that do
///   not go on it gives to [`Task::log`].
///
/// # Safety
///
/// An implementation keeps the contract of [`Host::call`]: it checks that
/// `function` is a closure of the table [`Task::descs`], that the image has
/// its code, and that `args` and `out` have the words of its type, and ends
/// a call that fails a check with the fault `internal`. Done, `out` holds the
/// words of a value of the function's result type, a reference with one count
/// of a live object of the task's region or of one that outlives it; any other
/// status leaves its failure or its future in `channel`. What it keeps over a
/// wait it keeps as counts, since the arguments are borrowed for the call.
pub unsafe trait Backend {
    /// Calls `function`, in a frame of `task`. `host` is the task's, for the
    /// contexts of the natives that the frames call.
    ///
    /// The back end is lent for `'r`: a turn keeps it until its region is gone,
    /// even when nobody else has the runtime any more. So a call that waits may
    /// keep references into what the back end owns.
    ///
    /// # Safety
    ///
    /// As [`NativeCx::call`]: `function` is a closure; `args` holds the words
    /// of its parameters, each reference a live object of the task's region or
    /// of one that outlives it; `out` has room for its result.
    unsafe fn call<'r>(
        &'r self,
        task: &Task<'r>,
        host: &mut dyn Host<'r>,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status;
}

/// The host of one step of a task. It is made for each entry into Ryo code or
/// a native, and never lives across a wait. The effects are taken out of the
/// task when they are first asked for, and put back when it is dropped.
pub(crate) struct TaskHost<'t, 'r> {
    task: &'t Task<'r>,
    effects: Option<Boxed<'r>>,
}

impl<'t, 'r> TaskHost<'t, 'r> {
    fn effects(&mut self) -> Option<&mut Boxed<'r>> {
        if self.effects.is_none() {
            self.effects = self.task.0.effects.take();
        }
        self.effects.as_mut()
    }
}

impl Drop for TaskHost<'_, '_> {
    fn drop(&mut self) {
        if let Some(effects) = self.effects.take() {
            self.task.0.effects.put(effects);
        }
    }
}

// SAFETY: `alloc` is `Region::alloc`, which returns a fresh object of the size
// asked for, 8-aligned, zeroed after the header that it writes; the region
// lives for 'r (the drive of the task borrows it) and frees the object only
// with its last count or when it ends. `descs` is the table that the runtime
// was made with, borrowed for 'r. `call` leaves in `out` and `channel` what
// the back end does, which its implementer answers for (`Backend`). No panic
// leaves it: after one of the back end it drops what was in `channel` under a
// guard, and leaves no word of a result and one failure.
unsafe impl<'r> Host<'r> for TaskHost<'_, 'r> {
    fn descs(&self) -> &'r DescTable {
        self.task.descs()
    }

    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.task.region().alloc(desc, size)
    }

    unsafe fn call(
        &mut self,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        let task = self.task;
        let backend = task.0.drive.backend;
        let called = caught(|| {
            // SAFETY: the caller of `Host::call` keeps what `NativeCx::call`
            // asks of `function`, `args` and `out`, which is what
            // `Backend::call` asks: the task is the one of this host, whose
            // region is the caller's.
            unsafe { backend.call(task, self, function, args, &mut *out, &mut *channel) }
        });
        called.unwrap_or_else(|fault| {
            out.fill(Word::ZERO);
            // What the back end left there may break as well when it is
            // dropped.
            let recorder = &**task.recorder();
            drop_logged(recorder, channel.take_failure());
            drop_logged(recorder, channel.take_pending());
            channel.fail(Failure::Fault(fault))
        })
    }

    fn held_effects(&mut self) -> Option<&mut (dyn HeldEffects<'r> + 'r)> {
        self.effects().map(|e| &mut **e)
    }

    fn replace_held_effects(&mut self, effects: Boxed<'r>) -> Result<Boxed<'r>, Boxed<'r>> {
        match self.effects() {
            Some(old) => Ok(std::mem::replace(old, effects)),
            None => Err(effects),
        }
    }

    fn service(&self, ty: TypeId) -> Option<&dyn Any> {
        self.task.0.turn.services.find(ty)
    }

    fn task(&self) -> Option<&Task<'r>> {
        Some(self.task)
    }
}

impl<'r> Task<'r> {
    /// Runs `f` with a context of this task: the way from the turn's body to
    /// natives and to values of the region. The context sees the task's
    /// effects and services.
    pub fn with_cx<T>(&self, f: impl FnOnce(&mut NativeCx<'_, 'r>) -> T) -> T {
        let mut host = TaskHost {
            task: self,
            effects: None,
        };
        f(&mut NativeCx::new(&mut host))
    }
}

/// The services of a turn, by their Rust type: its own, then those of the
/// turn around it, then the runtime's.
#[derive(Default)]
pub(crate) struct Services {
    pub(crate) own: Vec<Rc<dyn Any>>,
    pub(crate) then: Option<Rc<Services>>,
}

impl Services {
    /// Those of a turn that has `own` and otherwise what this one has. They
    /// take the place of this one's of the same type, so that turns which start
    /// one another without end have no more each time.
    pub(crate) fn with(self: &Rc<Services>, own: Vec<Rc<dyn Any>>) -> Rc<Services> {
        if own.is_empty() {
            return self.clone();
        }
        let ty = |s: &Rc<dyn Any>| (**s).type_id();
        let stay = self
            .own
            .iter()
            .filter(|s| own.iter().all(|o| ty(o) != ty(s)));
        Rc::new(Services {
            own: stay.cloned().chain(own.iter().cloned()).collect(),
            then: self.then.clone(),
        })
    }

    fn find(&self, ty: TypeId) -> Option<&dyn Any> {
        let mut services = self;
        loop {
            // The last one given of a type takes the place of the others.
            let own = services.own.iter().rev().map(|s| &**s);
            if let Some(found) = own.into_iter().find(|s| (*s).type_id() == ty) {
                return Some(found);
            }
            services = services.then.as_deref()?;
        }
    }
}
