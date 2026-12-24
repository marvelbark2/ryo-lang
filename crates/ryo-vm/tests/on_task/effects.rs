//! The effects of a turn with a transaction, whose marks can also end with a
//! signal.

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::future::poll_fn;
use std::rc::Rc;
use std::task::Poll;

use ryo_rt::abi::testing::{EffectEvent, MarkOp, RecordingEffects, TestEnd};
use ryo_rt::abi::{
    Due, Effect, Failure, Fault, HeldEffects, HeldStep, Mark, Owned, Recorded, SignalKind,
};

/// What becomes of an operation on a savepoint.
#[derive(Clone, Debug)]
pub enum MarkEnd {
    /// As [`RecordingEffects`] can.
    Plain(MarkOp, TestEnd),
    /// This signal is its failure, without a wait.
    Signal(MarkOp, SignalKind),
    /// It waits, and then this signal is its failure.
    LateSignal(MarkOp, SignalKind),
}

pub struct Marks<'r> {
    recording: RecordingEffects<'r>,
    /// The operation, its signal, and whether it waits first.
    signals: Vec<(MarkOp, SignalKind, bool)>,
}

impl<'r> Marks<'r> {
    /// The effects, and what copies all that they have seen into `seen` when it
    /// is dropped, however the turn ends.
    pub fn new(ends: &[MarkEnd], seen: &Rc<RefCell<Seen>>) -> (Marks<'r>, CopyOut<'r>) {
        let recording = RecordingEffects::new();
        let mut signals = Vec::new();
        for end in ends {
            match end {
                MarkEnd::Plain(op, end) => recording.plan(*op, end.clone()),
                MarkEnd::Signal(op, kind) => signals.push((*op, *kind, false)),
                MarkEnd::LateSignal(op, kind) => signals.push((*op, *kind, true)),
            }
        }
        let export = CopyOut(recording.clone(), seen.clone());
        (Marks { recording, signals }, export)
    }

    /// What `op` does, if it is to end with a signal.
    fn signal<T: 'r>(&mut self, op: MarkOp) -> Option<HeldStep<'r, T>> {
        let at = self.signals.iter().position(|(o, ..)| *o == op)?;
        let (_, kind, late) = self.signals.remove(at);
        if !late {
            return Some(HeldStep::Failed(Failure::Signal(kind)));
        }
        Some(HeldStep::wait(async move {
            let mut waited = false;
            poll_fn(|cx| {
                if std::mem::replace(&mut waited, true) {
                    return Poll::Ready(());
                }
                cx.waker().wake_by_ref();
                Poll::Pending
            })
            .await;
            Err(Failure::Signal(kind))
        }))
    }
}

impl<'r> HeldEffects<'r> for Marks<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        let signal = self.signal(MarkOp::Mark);
        signal.unwrap_or_else(|| self.recording.mark())
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let signal = self.signal(MarkOp::Release);
        signal.unwrap_or_else(|| self.recording.release(mark))
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let signal = self.signal(MarkOp::RollBack);
        signal.unwrap_or_else(|| self.recording.roll_back(mark))
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        self.recording.record(effect)
    }

    fn commit_to_come(&self) -> bool {
        self.recording.commit_to_come()
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        self.recording.next_after_commit()
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.recording.next_after_response()
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.recording.take_collected(ty)
    }
}

/// What the effects of a turn have seen.
#[derive(Default)]
pub struct Seen {
    pub events: Vec<EffectEvent>,
    /// The marks that nobody has released or rolled back.
    pub open: Vec<u64>,
}

pub struct CopyOut<'r>(RecordingEffects<'r>, Rc<RefCell<Seen>>);

impl Drop for CopyOut<'_> {
    fn drop(&mut self) {
        self.1.replace(Seen {
            events: self.0.log(),
            open: self.0.open_marks(),
        });
    }
}
