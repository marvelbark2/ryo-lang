//! The effects that a task holds back: where a task keeps them, and the view
//! that a branch has of its parent's.

use core::any::{Any, TypeId};
use core::cell::RefCell;
use std::rc::Rc;

use super::Task;
use crate::abi::{
    Due, Effect, EffectPoint, Failure, Fault, HeldEffects, HeldStep, Mark, Owned, Recorded,
};

/// The effects as a task owns them.
pub(crate) type Boxed<'r> = Box<dyn HeldEffects<'r> + 'r>;

/// Where a task keeps its effects while none of its code runs. The host of a
/// call takes them out and puts them back.
pub(crate) struct EffectsCell<'r> {
    now: RefCell<Option<Boxed<'r>>>,
    /// The parent, for a branch.
    over: Option<Task<'r>>,
    /// What the branch has recorded, once it has asked for its effects.
    log: RefCell<Option<Rc<RefCell<Log<'r>>>>>,
}

impl<'r> EffectsCell<'r> {
    /// The cell of a turn's first task.
    pub(crate) fn of_turn(effects: Boxed<'r>) -> EffectsCell<'r> {
        EffectsCell {
            now: RefCell::new(Some(effects)),
            over: None,
            log: RefCell::new(None),
        }
    }

    /// The cell of a branch. Its value is made when it is asked for, since
    /// most branches record nothing.
    pub(crate) fn of_branch(over: Task<'r>) -> EffectsCell<'r> {
        EffectsCell {
            now: RefCell::new(None),
            over: Some(over),
            log: RefCell::new(None),
        }
    }

    /// Takes the effects out; none while they are out already.
    pub(crate) fn take(&self) -> Option<Boxed<'r>> {
        if let Some(effects) = self.now.borrow_mut().take() {
            return Some(effects);
        }
        let over = self.over.as_ref()?;
        let mut log = self.log.borrow_mut();
        if log.is_some() {
            return None;
        }
        let of_branch = Rc::new(RefCell::new(Log::default()));
        *log = Some(of_branch.clone());
        Some(Box::new(BranchEffects {
            log: of_branch,
            over: over.clone(),
        }))
    }

    pub(crate) fn put(&self, effects: Boxed<'r>) {
        *self.now.borrow_mut() = Some(effects);
    }

    /// Runs `f` with the effects; `None` if they are out, which they are not
    /// while the task waits.
    pub(crate) fn with<T>(
        &self,
        f: impl FnOnce(&mut (dyn HeldEffects<'r> + 'r)) -> T,
    ) -> Option<T> {
        let mut effects = self.take()?;
        let result = f(&mut *effects);
        self.put(effects);
        Some(result)
    }

    /// What the branch has recorded, to join it when the group ends.
    pub(crate) fn take_log(&self) -> Option<Rc<RefCell<Log<'r>>>> {
        self.log.borrow().clone()
    }

    /// Records what the branches of a group have recorded, in the order of
    /// `logs`. Gives the first refusal, after which it goes on.
    pub(crate) fn join(&self, logs: Vec<Rc<RefCell<Log<'r>>>>) -> Result<(), Fault> {
        let mut refused = Ok(());
        for log in logs {
            let recorded = std::mem::take(&mut log.borrow_mut().effects);
            for effect in recorded {
                let point = effect.point();
                let fault = match self.with(|e| e.record(effect)) {
                    Some(Ok(Recorded::Kept)) => continue,
                    Some(Ok(Recorded::GivenBack(_))) => given_back(point),
                    Some(Err(fault)) => {
                        Fault::internal(format!("an effect of a branch: {}", fault.message))
                    }
                    None => in_use(),
                };
                if refused.is_ok() {
                    refused = Err(fault);
                }
            }
        }
        refused
    }
}

fn given_back(point: EffectPoint) -> Fault {
    Fault::internal(format!(
        "an effect of a branch ({point:?}) was kept, and no commit is to come"
    ))
}

fn in_use() -> Fault {
    Fault::internal("the effects of the task are in use")
}

/// What one branch has recorded, and its open marks.
#[derive(Default)]
pub(crate) struct Log<'r> {
    effects: Vec<Effect<'r>>,
    open: Vec<Open>,
    taken: u64,
}

/// A mark of a branch: its number, how much was recorded when it was asked
/// for, and the parent's mark under it.
struct Open {
    id: u64,
    len: usize,
    under: Mark,
}

/// The effects of a branch: it keeps what the branch records until the group
/// ends, and passes marks on, since those of the turn may be savepoints of a
/// database.
///
/// *Interim:* a roll back drops what this branch has recorded and nothing of
/// the others.
struct BranchEffects<'r> {
    log: Rc<RefCell<Log<'r>>>,
    over: Task<'r>,
}

/// `step` with its result turned over by `then`, now or after its wait.
fn then<'r, T: 'r, U: 'r>(
    step: Option<HeldStep<'r, T>>,
    then: impl FnOnce(T) -> U + 'r,
) -> HeldStep<'r, U> {
    match step {
        None => HeldStep::Failed(Failure::Fault(in_use())),
        Some(HeldStep::Done(v)) => HeldStep::Done(then(v)),
        Some(HeldStep::Failed(f)) => HeldStep::Failed(f),
        Some(HeldStep::Waiting(f)) => HeldStep::wait(async move { f.await.map(then) }),
    }
}

impl BranchEffects<'_> {
    /// Ends the mark `mark` and, if `since`, those taken since. None if a
    /// roll back has ended it already.
    fn end(&self, mark: &Mark, since: bool) -> Option<Open> {
        let mut log = self.log.borrow_mut();
        let at = log.open.iter().position(|o| o.id == mark.id())?;
        if since {
            log.open.truncate(at + 1);
        }
        Some(log.open.remove(at))
    }
}

impl<'r> HeldEffects<'r> for BranchEffects<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        let (id, len) = {
            let mut log = self.log.borrow_mut();
            log.taken += 1;
            (log.taken, log.effects.len())
        };
        let log = self.log.clone();
        then(self.over.0.effects.with(|e| e.mark()), move |under| {
            log.borrow_mut().open.push(Open { id, len, under });
            Mark::new(id)
        })
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        match self.end(&mark, false) {
            Some(open) => then(self.over.0.effects.with(|e| e.release(open.under)), |()| ()),
            None => HeldStep::Done(()),
        }
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let Some(open) = self.end(&mark, true) else {
            return HeldStep::Done(());
        };
        if self.commit_to_come() {
            self.log.borrow_mut().effects.truncate(open.len);
        }
        then(
            self.over.0.effects.with(|e| e.roll_back(open.under)),
            |()| (),
        )
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        let with_the_commit = matches!(
            effect.point(),
            EffectPoint::WithCommit | EffectPoint::AtCommit
        );
        if with_the_commit && !self.commit_to_come() {
            return Ok(Recorded::GivenBack(effect));
        }
        self.log.borrow_mut().effects.push(effect);
        Ok(Recorded::Kept)
    }

    fn commit_to_come(&self) -> bool {
        self.over
            .0
            .effects
            .with(|e| e.commit_to_come())
            .unwrap_or(false)
    }

    // The end of the turn is not a branch's: it has nothing to take.

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        None
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        None
    }

    fn take_collected(&mut self, _: TypeId) -> Vec<Box<dyn Any>> {
        Vec::new()
    }
}
