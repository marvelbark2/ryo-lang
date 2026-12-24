//! What running code asks of its task: [`Runtime`].
//!
//! It is an object, and the loop is not generic over it: it is asked where
//! something waits, or about to, or is logged, never by an instruction that
//! only computes. The loop counts by itself, in the [`TaskWords`] that it is
//! lent.
//!
//! What can wait has two methods. The first is given what is asked and
//! answers with an [`Outcome`]. If that is a future, the second one ends the
//! instruction with what the future yields, in the context that the chain has
//! then, and may answer with a future again. So a runtime gives results in
//! one way, whether it has waited or not: it puts them into [`Answers`],
//! which checks each against the type that the code has for it.
//!
//! ## Alternatives rejected
//!
//! - **Closures that finish a wait** (`Completion::Finish`) in place of the
//!   second methods: they work too, and a plan may still use one; but each is
//!   a box, for what the instruction itself knows.
//! - **A context reported by its number**, by a method that the loop calls:
//!   a chain that is dropped would have to call it from its `drop`, and who
//!   forgets it leaves others waiting. A [`Report`] cannot be forgotten:
//!   dropping it is an answer too.
//! - **A yield as a future like any other**, which the loop gives to
//!   [`Runtime::wait`]: that is where signals are delivered, so the runtime
//!   would have to remember, from one call to the next, that this is a check
//!   that may hold them back.

use core::fmt;

use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::id::{ContextId, PlanId};
use ryo_rt::abi::{
    CallTypes, Completion, Failure, Fault, Item, NativeCx, NativeFuture, Outcome, Owned,
    ResultShape, SignalKind, Value, WriteError,
};
use ryo_rt::desc::{DescId, DescTable};
use ryo_rt::layout::{Repr, Slot, Word};
use ryo_rt::signal::{CheckMode, TaskWords};

use super::failure::Trace;
use super::form::Place;
use super::regs;

/// The task that a chain runs on, as its code sees it. A turn can have more
/// tasks than one, a branch of `parallel` is one of its own, and each has its
/// own depth and budget. So chains of two tasks never share a runtime. Those
/// of one task may, or may have several that lend the same [`TaskWords`].
///
/// It is a safe trait: values pass through it as [`Value`]s and
/// [`Owned`]s, and what comes back is checked against the types of the
/// registers it goes to. A runtime that answers wrongly gives the program the
/// fault `internal`.
///
/// The methods whose names begin with `end` take the [`Completion`] of the
/// future that the other one of the pair has answered with, and may answer
/// with a further future. They never see a [`Completion::Failed`]: with it the
/// instruction has failed.
pub trait Runtime<'r> {
    /// The words of the task in which code counts its steps and its calls:
    /// the same two whenever it is asked.
    fn words(&self) -> &TaskWords;

    /// Makes a wait of the task of `future`, for which an instruction waits
    /// at `at` of the innermost frame. What it gives back is awaited in its
    /// place: it polls `future`, and it ends with the [`Completion`] of
    /// `future` or with a signal, for which it drops `future` first.
    ///
    /// Every future of an instruction comes here, but for the yield of a check
    /// ([`Runtime::check`]).
    ///
    /// When the wait has ended, the runtime sets the budget
    /// ([`Budget::after_wait`](ryo_rt::signal::Budget::after_wait)).
    fn wait(&self, at: FrameSite, future: NativeFuture<'r>) -> NativeFuture<'r>;

    /// The slow path of a `signal_check`
    /// ([`Budget::slow`](ryo_rt::signal::Budget::slow)) at `at` of the
    /// innermost frame, in a function that is `suspending` or not. The budget
    /// is still what it was before the check: to store what `slow` makes of it
    /// is up to the runtime.
    fn check(&self, at: FrameSite, suspending: bool, mode: CheckMode) -> Checked<'r>;

    /// An instruction has failed with this signal, and no handler has run yet.
    /// From here on the task unwinds: another signal is held back until the
    /// deferred code is done (§9.6(6), §11.5(3)).
    ///
    /// The runtime may know it already, because it has delivered the signal
    /// itself, and nothing changes then. But a native or a savepoint can also
    /// fail so at once, on its own, and the task learns it from nobody else.
    fn unwinds(&self, signal: SignalKind);

    /// The context of this number: its value, if the turn has it, or the
    /// right to compute it.
    fn context(&self, cx: &mut NativeCx<'_, 'r>, context: ContextId) -> ContextStep<'r>;

    /// Runs `branches`, function values without parameters, at the same time.
    /// `out` has a place for the result of each branch that has one, in the
    /// order written, and is filled in this order.
    ///
    /// The branches are given here once. A runtime that starts one later, or
    /// from inside a future, keeps them.
    fn parallel(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        branches: Vec<Owned<'r>>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r>;

    /// Ends [`Runtime::parallel`].
    fn end_parallel(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r>;

    /// Runs a plan with these operands. Its kind is one of those that are
    /// run.
    fn plan(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        plan: PlanId,
        operands: Operands<'_, 'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r>;

    /// Ends [`Runtime::plan`].
    fn end_plan(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        plan: PlanId,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r>;

    /// A reader of `source`, a query or a stream. Nothing is asked of the
    /// source before the first [`Reader::next`]: what is wrong with it fails
    /// there.
    fn reader(&self, cx: &mut NativeCx<'_, 'r>, source: Owned<'r>) -> Box<dyn Reader<'r> + 'r>;

    /// Logs a failure that nobody will see: a later one that `join_failures`
    /// gives up, or the one that was caught where its `rollback` fails.
    fn log(&self, failure: &Failure<'r>, trace: &Trace);

    /// A chain has failed to whoever entered it. The failure itself goes
    /// through the [`Channel`](ryo_rt::abi::Channel) of the call, which has no
    /// room for its trace (interim).
    fn chain_failed(&self, failure: &Failure<'r>, trace: Trace);
}

/// What [`Runtime::check`] answers.
pub enum Checked<'r> {
    /// The iteration begins.
    GoOn,
    /// The signal is delivered here.
    Fail(SignalKind),
    /// The task waits until its turn comes again. Only a suspending function
    /// can. The future yields no value, or a failure. It is a wait of the task
    /// already, and does not go through [`Runtime::wait`].
    Wait(NativeFuture<'r>),
}

impl fmt::Debug for Checked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Checked::GoOn => f.write_str("GoOn"),
            Checked::Fail(s) => f.debug_tuple("Fail").field(s).finish(),
            Checked::Wait(_) => f.write_str("Wait(..)"),
        }
    }
}

/// What a turn has for a context once it is read. An error is thrown again at
/// each read. A signal is none of these: it leaves the context unread.
#[derive(Debug)]
pub enum Held<'r> {
    /// Its value.
    Value(Value<'r>),
    /// The error that its body threw.
    Error(Owned<'r>),
    /// The fault that its body ended with.
    Fault(Fault),
}

/// The right to report how the body of a context ended. Dropped without a
/// report it says that nothing is held, so that the next one to ask computes.
pub type Report<'r> = Box<dyn FnOnce(Held<'r>) + 'r>;

/// What [`Runtime::context`] answers.
pub enum ContextStep<'r> {
    /// Here it is.
    Here(Held<'r>),
    /// Nobody has it yet: run its body and report. A context without a body
    /// ends with the fault `internal`.
    Compute(Report<'r>),
    /// Another part of the turn computes it: wait for this, and ask again.
    /// The future yields no value, only that it is time to ask, or a failure.
    Wait(NativeFuture<'r>),
}

impl fmt::Debug for ContextStep<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContextStep::Here(h) => f.debug_tuple("Here").field(h).finish(),
            ContextStep::Compute(_) => f.write_str("Compute(..)"),
            ContextStep::Wait(_) => f.write_str("Wait(..)"),
        }
    }
}

/// Reads the rows of a query or the items of a stream, one after the other.
/// Dropping it closes it, wherever it is.
pub trait Reader<'r> {
    /// The next item, put in `item`; done without one if there is none. One
    /// that fails stays open.
    fn next(&mut self, cx: &mut NativeCx<'_, 'r>, item: &mut Answers<'_, 'r>) -> Outcome<'r>;

    /// Ends [`Reader::next`].
    fn end_next(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
        item: &mut Answers<'_, 'r>,
    ) -> Outcome<'r>;
}

/// The results that an instruction waits for, put one after the other and
/// checked against the types of its registers.
pub struct Answers<'a, 'r> {
    descs: &'r DescTable,
    want: &'a [Place],
    got: Vec<Value<'r>>,
}

impl<'a, 'r> Answers<'a, 'r> {
    /// Places for `want`. `got` is an empty buffer.
    pub(super) fn new(
        descs: &'r DescTable,
        want: &'a [Place],
        got: Vec<Value<'r>>,
    ) -> Answers<'a, 'r> {
        debug_assert!(got.is_empty());
        Answers { descs, want, got }
    }

    /// The number of results wanted.
    pub fn wanted(&self) -> usize {
        self.want.len()
    }

    /// The number of results put.
    pub fn len(&self) -> usize {
        self.got.len()
    }

    /// Whether none has been put.
    pub fn is_empty(&self) -> bool {
        self.got.is_empty()
    }

    /// Whether all have been put.
    pub fn is_complete(&self) -> bool {
        self.got.len() == self.want.len()
    }

    /// The slot and the static type of the next result; `None` if there is no
    /// other.
    pub fn next_type(&self) -> Option<(Slot, DescId)> {
        self.want.get(self.got.len()).and_then(Place::value)
    }

    /// Puts the next result. One that does not fit is dropped, and an error.
    pub fn put(&mut self, v: Value<'r>) -> Result<(), WriteError> {
        let (slot, ty) = self.next_type().ok_or(WriteError::AlreadySet)?;
        fits(self.descs, slot, ty, &v)?;
        self.got.push(v);
        Ok(())
    }

    /// Puts what the future of a call yielded, whose result is the next one
    /// here, or nothing if there is no other.
    pub fn complete(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
    ) -> Outcome<'r> {
        let mut words = [Word::ZERO; regs::VALUE_WORDS];
        let next = self.next_type();
        let (shape, types) = match next {
            None => (ResultShape::Void, CallTypes::NONE),
            Some((slot, ty)) => (ResultShape::Value(slot), CallTypes::NONE.with_result(ty)),
        };
        let n = shape.words() as usize;
        let outcome = cx.complete_with(completion, shape, types, &mut words[..n]);
        if let (Outcome::Done, Some((slot, _))) = (&outcome, next) {
            // SAFETY: the call is done, so the words are a value of `slot`,
            // and the count of a reference among them is ours.
            self.got.push(unsafe { regs::value_of(&words, slot) });
        }
        outcome
    }

    /// Drops what has been put.
    pub fn clear(&mut self) {
        self.got.clear();
    }

    pub(super) fn into_values(self) -> Vec<Value<'r>> {
        self.got
    }
}

impl fmt::Debug for Answers<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Answers")
            .field("wanted", &self.want.len())
            .field("got", &self.got)
            .finish()
    }
}

/// Whether `v` may be the value of a register with this slot and static type.
pub(super) fn fits(
    descs: &DescTable,
    slot: Slot,
    ty: DescId,
    v: &Value<'_>,
) -> Result<(), WriteError> {
    match (v, slot.repr) {
        (Value::Null, _) if slot.nullable => Ok(()),
        (Value::Null, _) => Err(WriteError::NotNullable),
        (Value::Scalar(s), Repr::Scalar(kind)) if s.is_of(kind) => Ok(()),
        (Value::Obj(o), Repr::Ref) => match descs.accepts(ty, o.val().desc()) {
            true => Ok(()),
            false => Err(WriteError::WrongType),
        },
        _ => Err(WriteError::WrongKind),
    }
}

/// The operands of a plan. They are borrowed from the frame, and what they
/// refer to stays alive until the plan has ended, its waits included.
#[derive(Clone, Copy)]
pub struct Operands<'a, 'r> {
    words: &'a [Word],
    places: &'a [Place],
    _region: core::marker::PhantomData<&'r ()>,
}

impl<'a, 'r> Operands<'a, 'r> {
    /// The operands whose words stand in `words` one after the other.
    ///
    /// # Safety
    ///
    /// They are values of the types of `places`, and what they refer to
    /// lives for `'a` and is of the region `'r` or outlives it.
    pub(super) unsafe fn new(words: &'a [Word], places: &'a [Place]) -> Operands<'a, 'r> {
        Operands {
            words,
            places,
            _region: core::marker::PhantomData,
        }
    }

    /// Their words, one operand after the other.
    pub fn words(&self) -> &'a [Word] {
        self.words
    }

    /// Their number.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    fn find(&self, i: usize) -> Option<(&'a [Word], Slot)> {
        let (slot, _) = self.places.get(i)?.value()?;
        let before = self.places[..i].iter().map(|p| p.words as usize);
        Some((&self.words[before.sum()..], slot))
    }

    /// Operand `i`; `None` if there is none.
    pub fn item(&self, i: usize) -> Option<Item<'a>> {
        let (words, slot) = self.find(i)?;
        // SAFETY: `new`: they are the words of a value of this slot, alive
        // for `'a`.
        Some(unsafe { regs::item_of(words, slot) })
    }

    /// A count of what operand `i` refers to, for a future; `None` if it is
    /// `null`, no reference, or not there.
    pub fn own(&self, i: usize) -> Option<Owned<'r>> {
        let v = self.item(i)?.as_obj()?;
        // SAFETY: `new`: the object lives now, in the region `'r` or longer.
        Some(unsafe { regs::count_of(v) })
    }
}

impl fmt::Debug for Operands<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let items = (0..self.len()).map(|i| self.item(i));
        f.debug_list().entries(items.flatten()).finish()
    }
}
