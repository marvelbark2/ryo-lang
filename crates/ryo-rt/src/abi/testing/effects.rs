//! A [`HeldEffects`] for tests: it lists every operation, commits when told
//! to, and waits or fails where told to.

use core::any::{Any, TypeId};
use core::cell::{RefCell, RefMut};
use core::fmt;
use core::future::poll_fn;
use core::task::Poll;
use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use crate::abi::effects::{Due, Effect, EffectPoint, HeldEffects, HeldStep, Mark, Recorded};
use crate::abi::{Failure, Fault, FaultKind, Owned};

/// The value that a [`RecordingEffects`] knows as due with the commit: a
/// job to store. Any other type is refused.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TestJob(pub String);

/// An operation of a [`RecordingEffects`] that can wait or fail.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MarkOp {
    /// [`HeldEffects::mark`].
    Mark,
    /// [`HeldEffects::release`].
    Release,
    /// [`HeldEffects::roll_back`].
    RollBack,
}

/// How a [`RecordingEffects`] ends an operation.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TestEnd {
    /// It is done, at once: what every operation does unless told
    /// otherwise.
    Done,
    /// It fails with this fault.
    Fail(Fault),
    /// It waits once, and is then done.
    Wait,
    /// It waits once, and then fails with this fault.
    WaitThenFail(Fault),
}

/// One operation of a [`RecordingEffects`], as it happened.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EffectEvent {
    /// A mark of this number was asked for.
    Mark(u64),
    /// The mark of this number was released.
    Release(u64),
    /// The mark of this number was rolled back to, which dropped so many
    /// recorded effects.
    RollBack {
        /// The mark.
        mark: u64,
        /// The number of effects dropped.
        dropped: usize,
    },
    /// An effect was recorded and kept.
    Kept(EffectPoint),
    /// An effect was given back: the transaction has committed.
    GivenBack(EffectPoint),
    /// A value due with the commit was refused: it is no [`TestJob`].
    Refused,
    /// The test committed.
    Commit,
    /// The next effect after the commit was asked for; its point, if there
    /// was one.
    NextAfterCommit(Option<EffectPoint>),
    /// The next block after the response was asked for, and whether there
    /// was one.
    NextAfterResponse(bool),
    /// Collected values of one type were asked for; how many there were.
    TakeCollected(usize),
}

/// One thing recorded, in the order of all of them.
struct Entry<'r> {
    at: u64,
    effect: Effect<'r>,
}

struct State<'r> {
    /// The number of the next mark or entry: one sequence for both, so that
    /// a mark's number says what came after it.
    next: u64,
    marks: Vec<u64>,
    entries: Vec<Entry<'r>>,
    committed: bool,
    plan: VecDeque<(MarkOp, TestEnd)>,
    log: Vec<EffectEvent>,
}

impl<'r> State<'r> {
    fn tick(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The first planned end of `op`, used up.
    fn end(&mut self, op: MarkOp) -> TestEnd {
        match self.plan.iter().position(|(o, _)| *o == op) {
            Some(i) => self.plan.remove(i).expect("the entry just found").1,
            None => TestEnd::Done,
        }
    }

    /// Takes the first entry due at `point`.
    fn take_first(&mut self, point: EffectPoint) -> Option<Effect<'r>> {
        let i = self
            .entries
            .iter()
            .position(|e| e.effect.point() == point)?;
        Some(self.entries.remove(i).effect)
    }
}

/// The effects of a turn with a transaction, for tests. Its clones share one
/// state: give one to a [`super::TestHost`] and keep another to plan, to
/// commit and to read the list of operations.
#[derive(Clone)]
pub struct RecordingEffects<'r> {
    state: Rc<RefCell<State<'r>>>,
}

impl Default for RecordingEffects<'_> {
    fn default() -> Self {
        RecordingEffects::new()
    }
}

impl<'r> RecordingEffects<'r> {
    /// A turn whose transaction has begun, with nothing recorded.
    pub fn new() -> RecordingEffects<'r> {
        RecordingEffects {
            state: Rc::new(RefCell::new(State {
                next: 0,
                marks: Vec::new(),
                entries: Vec::new(),
                committed: false,
                plan: VecDeque::new(),
                log: Vec::new(),
            })),
        }
    }

    fn state(&self) -> RefMut<'_, State<'r>> {
        self.state.borrow_mut()
    }

    /// Ends the next `op` that has no planned end yet as `end`. Ends planned
    /// for one operation are used in the order given.
    pub fn plan(&self, op: MarkOp, end: TestEnd) {
        self.state().plan.push_back((op, end));
    }

    /// Commits: the jobs recorded are given to the test, what is due after
    /// the commit is handed out from now on, and an effect due with or at a
    /// commit is given back.
    pub fn commit(&self) -> Vec<TestJob> {
        let mut s = self.state();
        s.log.push(EffectEvent::Commit);
        s.committed = true;
        let mut jobs = Vec::new();
        while let Some(Effect::WithCommit(job)) = s.take_first(EffectPoint::WithCommit) {
            jobs.push(*job.downcast::<TestJob>().expect("checked when recorded"));
        }
        jobs
    }

    /// Every operation so far.
    pub fn log(&self) -> Vec<EffectEvent> {
        self.state().log.clone()
    }

    /// The points of the effects that are kept now, in the order recorded.
    pub fn kept(&self) -> Vec<EffectPoint> {
        self.state()
            .entries
            .iter()
            .map(|e| e.effect.point())
            .collect()
    }

    /// The numbers of the marks not yet ended, in the order taken. One that
    /// was asked for and still waits is among them; one that failed, or
    /// whose future was dropped, is not.
    pub fn open_marks(&self) -> Vec<u64> {
        self.state().marks.clone()
    }
}

impl fmt::Debug for RecordingEffects<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.state.try_borrow() {
            Ok(s) => f
                .debug_struct("RecordingEffects")
                .field("committed", &s.committed)
                .field("entries", &s.entries.len())
                .field("marks", &s.marks)
                .finish_non_exhaustive(),
            Err(_) => f.write_str("RecordingEffects(..)"),
        }
    }
}

/// Holds a mark that was asked for until its future is ready. Dropped
/// before that, it ends the mark, which was not taken. It keeps nothing of
/// the turn alive.
struct Asked<'r> {
    state: Weak<RefCell<State<'r>>>,
    id: u64,
}

impl Asked<'_> {
    /// The mark was taken: it stays open.
    fn taken(mut self) {
        self.state = Weak::new();
    }
}

impl Drop for Asked<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.upgrade()
            && let Ok(mut s) = state.try_borrow_mut()
        {
            s.marks.retain(|&m| m != self.id);
        }
    }
}

/// `value` by the planned `end`.
fn finish<'r, T: 'r>(end: TestEnd, value: T) -> HeldStep<'r, T> {
    let (waits, result) = match end {
        TestEnd::Done => (false, Ok(value)),
        TestEnd::Fail(f) => (false, Err(Failure::Fault(f))),
        TestEnd::Wait => (true, Ok(value)),
        TestEnd::WaitThenFail(f) => (true, Err(Failure::Fault(f))),
    };
    if waits {
        return HeldStep::wait(async move {
            let mut asked = false;
            poll_fn(|task| {
                if asked {
                    return Poll::Ready(());
                }
                asked = true;
                task.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            result
        });
    }
    match result {
        Ok(v) => HeldStep::Done(v),
        Err(f) => HeldStep::Failed(f),
    }
}

impl<'r> HeldEffects<'r> for RecordingEffects<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        let mut s = self.state();
        let id = s.tick();
        s.log.push(EffectEvent::Mark(id));
        let end = s.end(MarkOp::Mark);
        // One that waits is open from now on: what is recorded meanwhile
        // comes after it.
        if !matches!(end, TestEnd::Fail(_) | TestEnd::WaitThenFail(_)) {
            s.marks.push(id);
        }
        drop(s);
        match finish(end, Mark::new(id)) {
            HeldStep::Waiting(future) => {
                let asked = Asked {
                    state: Rc::downgrade(&self.state),
                    id,
                };
                HeldStep::wait(async move {
                    let mark = future.await?;
                    asked.taken();
                    Ok(mark)
                })
            }
            step => step,
        }
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let mut s = self.state();
        s.log.push(EffectEvent::Release(mark.id()));
        s.marks.retain(|&m| m != mark.id());
        finish(s.end(MarkOp::Release), ())
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let mut s = self.state();
        let mut dropped = Vec::new();
        if s.marks.contains(&mark.id()) {
            s.marks.retain(|&m| m < mark.id());
            dropped = s
                .entries
                .extract_if(.., |e| e.at > mark.id())
                .collect::<Vec<_>>();
        }
        s.log.push(EffectEvent::RollBack {
            mark: mark.id(),
            dropped: dropped.len(),
        });
        let end = s.end(MarkOp::RollBack);
        // An effect's own `Drop` may come back to this value.
        drop(s);
        drop(dropped);
        finish(end, ())
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        let mut s = self.state();
        let point = effect.point();
        if let Effect::WithCommit(v) = &effect
            && !v.is::<TestJob>()
        {
            s.log.push(EffectEvent::Refused);
            return Err(Fault::new(
                FaultKind::Internal,
                "the test effects know no value of this type as due with the commit",
            ));
        }
        if s.committed && matches!(point, EffectPoint::WithCommit | EffectPoint::AtCommit) {
            s.log.push(EffectEvent::GivenBack(point));
            return Ok(Recorded::GivenBack(effect));
        }
        let at = s.tick();
        s.log.push(EffectEvent::Kept(point));
        s.entries.push(Entry { at, effect });
        Ok(Recorded::Kept)
    }

    /// Not listed among the operations: it changes nothing.
    fn commit_to_come(&self) -> bool {
        !self.state().committed
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        let mut s = self.state();
        let found = if s.committed {
            s.take_first(EffectPoint::AtCommit)
                .or_else(|| s.take_first(EffectPoint::AfterCommit))
        } else {
            None
        };
        s.log.push(EffectEvent::NextAfterCommit(
            found.as_ref().map(Effect::point),
        ));
        match found? {
            Effect::AtCommit(m) => Some(Due::Message(m)),
            Effect::AfterCommit(b) => Some(Due::Block(b)),
            _ => unreachable!("taken by its point"),
        }
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        let mut s = self.state();
        let found = s.take_first(EffectPoint::AfterResponse);
        s.log.push(EffectEvent::NextAfterResponse(found.is_some()));
        match found? {
            Effect::AfterResponse(b) => Some(b),
            _ => unreachable!("taken by its point"),
        }
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        let mut s = self.state();
        let found: Vec<Box<dyn Any>> = s
            .entries
            .extract_if(
                ..,
                |e| matches!(&e.effect, Effect::Collected(v) if (**v).type_id() == ty),
            )
            .filter_map(|e| match e.effect {
                Effect::Collected(v) => Some(v),
                _ => None,
            })
            .collect();
        s.log.push(EffectEvent::TakeCollected(found.len()));
        found
    }
}
