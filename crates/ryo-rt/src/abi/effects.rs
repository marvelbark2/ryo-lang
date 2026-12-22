//! What a turn holds back, and what else it carries: the effects that wait
//! for the end of its transaction, and its services.
//!
//! A native that sets a cookie, sends a message to a socket or stores a job
//! records an effect; what becomes of it depends on how the turn ends, which
//! only the transaction layer knows. That layer, in a later crate and
//! without `unsafe`, implements [`HeldEffects`]. A host carries one value of
//! it for each turn ([`super::Host::held_effects`]), and natives reach it
//! through their context. A run that starts again (§19.3(2)) gets a new
//! value, so nothing of the run before it is left.
//!
//! # When an effect is due
//!
//! | Point | Value | Taken by |
//! |---|---|---|
//! | with the commit | a `'static` value of a type that the implementation knows | the implementation alone |
//! | at the commit (§19.1(2)) | a [`Message`] | [`HeldEffects::next_after_commit`], before every block |
//! | after the commit (§19.6) | a count of a function value | [`HeldEffects::next_after_commit`] |
//! | after the response (§19.6) | a count of a function value | [`HeldEffects::next_after_response`] |
//! | collected | any `'static` value | [`HeldEffects::take_collected`], by its type |
//!
//! Within a point the order of recording holds. This crate runs none of
//! them. The taker, which owns the end of a turn, takes one, runs it, logs
//! a failure, and takes the next: one at a time, so that it finds what the
//! one before recorded.
//!
//! Where no commit is to come, because the turn has no transaction or has
//! committed already, an effect due with or at the commit is given back
//! ([`Recorded::GivenBack`]) and the native does it at once.
//!
//! # Marks
//!
//! A savepoint (§19.5) is a [`Mark`]. Rolling back to it drops what was
//! recorded since it was asked for, of every point. Concurrent branches
//! share a turn, so marks end in any order. A roll back also ends the marks
//! taken since its own; ending one of those later does nothing.
//!
//! Taking and ending a mark talk to a database, so they may wait. The
//! future of a wait is bounded by `'r` and holds no borrow of the value: the
//! host is free for the other branches meanwhile. So a roll back drops the
//! recorded effects before it returns its future, and they are gone even if
//! the rest then fails or the future is dropped.
//!
//! # A value over another
//!
//! A branch of `parallel` can be given a value of its own, which keeps what
//! the branch records and hands it on to the turn's value when the branches
//! are joined. It cannot find out what the turn's value would do by asking
//! it to record: that would leave an entry in the wrong place. It asks
//! [`HeldEffects::commit_to_come`] instead, which tells it whether an effect
//! due with or at the commit is kept or given back, and whether a roll back
//! drops anything at all.
//!
//! Where a mark of the turn's value is a savepoint of a database, a mark in
//! the branch has to be one too, so the value of the branch passes marks,
//! their release and roll backs on. And a value due with the commit whose
//! type the turn's value does not know is refused by it only when the
//! branches are joined, far from the call that made it: a branch that can
//! tell refuses it when it is recorded.
//!
//! # Counts
//!
//! Recording a block takes its count. A roll back, or dropping the value,
//! gives it back; taking the block moves it to the taker. A refused effect
//! ([`HeldEffects::record`] with a fault) is dropped.
//!
//! # Alternatives rejected
//!
//! - **One queue in this crate, with the transaction layer as a client**:
//!   the layer's jobs are written by its own statement and its marks are
//!   its savepoints; a queue here would have to be kept equal to them.
//! - **Messages as function values**: a message to a socket is Rust data
//!   made by a native. A closure object would need a function in the image
//!   for it. A type of this crate cannot name it either, since a later crate
//!   makes it: hence a boxed value with a method.
//! - **Every pending effect handed out as one list**: a block that runs can
//!   record another, which the list would miss.
//! - **A guard that ends its mark when it is dropped**: ending may wait and
//!   may fail, and a `Drop` can do neither.

use core::any::{Any, TypeId};
use core::fmt;
use core::future::Future;
use core::pin::Pin;
use std::collections::VecDeque;

use super::native::{Failure, Fault, FaultKind, NativeCx, function_type};
use super::val::Owned;

/// A place in what a turn has recorded: one savepoint. It is used once, by
/// [`HeldEffects::release`] or [`HeldEffects::roll_back`]; dropping it ends
/// nothing.
///
/// An implementation of [`HeldEffects`] makes it from a number of its own.
/// A mark belongs to the value that gave it: another value
/// ([`super::Host::replace_held_effects`]) may read its number as a mark of
/// its own.
#[derive(PartialEq, Eq, Debug)]
#[must_use = "a mark is ended by a release or a roll back"]
pub struct Mark {
    id: u64,
}

impl Mark {
    /// The mark of number `id`.
    pub const fn new(id: u64) -> Mark {
        Mark { id }
    }

    /// Its number.
    pub const fn id(&self) -> u64 {
        self.id
    }
}

/// The future of a [`HeldStep`] that waits.
pub type HeldFuture<'r, T> = Pin<Box<dyn Future<Output = Result<T, Failure<'r>>> + 'r>>;

/// The end of an operation that may wait and may fail.
pub enum HeldStep<'r, T> {
    /// It is done.
    Done(T),
    /// It failed.
    Failed(Failure<'r>),
    /// It would wait; the future yields the rest. It borrows nothing of the
    /// value that made it.
    Waiting(HeldFuture<'r, T>),
}

impl<'r, T> HeldStep<'r, T> {
    /// An operation that waits on `future`.
    pub fn wait(future: impl Future<Output = Result<T, Failure<'r>>> + 'r) -> HeldStep<'r, T> {
        HeldStep::Waiting(Box::pin(future))
    }
}

impl<T: fmt::Debug> fmt::Debug for HeldStep<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeldStep::Done(v) => f.debug_tuple("Done").field(v).finish(),
            HeldStep::Failed(x) => f.debug_tuple("Failed").field(x).finish(),
            HeldStep::Waiting(_) => f.write_str("Waiting(..)"),
        }
    }
}

/// An effect due at the commit: Rust data of a crate that this one does not
/// know, and how to do it.
pub trait Message: Any {
    /// Does it, once. The taker logs a failure and goes on with the next
    /// (§19.6); it also guards against a panic.
    ///
    /// The context is the taker's: what the message needs of the turn, it
    /// finds as a service ([`NativeCx::service`]).
    fn run<'r>(self: Box<Self>, cx: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()>;
}

/// An effect to record, by the point at which it is due (this module's
/// notes).
pub enum Effect<'r> {
    /// With the commit: a value of a type that the turn's [`HeldEffects`]
    /// knows.
    WithCommit(Box<dyn Any>),
    /// At the commit.
    AtCommit(Box<dyn Message>),
    /// After the commit: one count of a function value without parameters.
    AfterCommit(Owned<'r>),
    /// After the response: one count of a function value without
    /// parameters.
    AfterResponse(Owned<'r>),
    /// Collected for the response, and taken by its type.
    Collected(Box<dyn Any>),
}

impl Effect<'_> {
    /// When it is due.
    pub fn point(&self) -> EffectPoint {
        match self {
            Effect::WithCommit(_) => EffectPoint::WithCommit,
            Effect::AtCommit(_) => EffectPoint::AtCommit,
            Effect::AfterCommit(_) => EffectPoint::AfterCommit,
            Effect::AfterResponse(_) => EffectPoint::AfterResponse,
            Effect::Collected(_) => EffectPoint::Collected,
        }
    }
}

/// The point only: an effect can hold what must not reach a log.
impl fmt::Debug for Effect<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}(..)", self.point())
    }
}

/// When an effect is due.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EffectPoint {
    /// In the transaction, as part of its commit.
    WithCommit,
    /// Once the transaction has committed, before any block.
    AtCommit,
    /// Once the transaction has committed and every message is sent.
    AfterCommit,
    /// Once the response has been sent.
    AfterResponse,
    /// When the response is made.
    Collected,
}

/// What became of a recorded effect.
#[derive(Debug)]
pub enum Recorded<'r> {
    /// It is kept until it is due, or until a roll back drops it.
    Kept,
    /// No commit is to come: the caller does it now.
    GivenBack(Effect<'r>),
}

/// What is to run after the commit.
pub enum Due<'r> {
    /// A message.
    Message(Box<dyn Message>),
    /// A block, as a count of its function value.
    Block(Owned<'r>),
}

impl fmt::Debug for Due<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Due::Message(_) => f.write_str("Message(..)"),
            Due::Block(b) => f.debug_tuple("Block").field(b).finish(),
        }
    }
}

/// The effects that a turn holds back until its transaction ends, and the
/// marks in them (this module's notes).
pub trait HeldEffects<'r> {
    /// Begins a savepoint. A mark that failed, or whose future was dropped,
    /// was not taken.
    fn mark(&mut self) -> HeldStep<'r, Mark>;

    /// Ends `mark` and keeps what was recorded since. The mark is used up
    /// also if this fails.
    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()>;

    /// Ends `mark`, and every mark taken since, and drops what was recorded
    /// since `mark` was asked for: before it returns, whatever becomes of
    /// the rest.
    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()>;

    /// Records `effect`, or gives it back where no commit is to come. The
    /// fault `internal` for a value due with the commit whose type this
    /// implementation does not know.
    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault>;

    /// Whether a commit is still to come: `true` from the start of a turn
    /// with a transaction until it has committed, `false` after that and in
    /// a turn without one. While it is `false`, [`HeldEffects::record`]
    /// gives back every effect due with the commit or at it. It changes
    /// nothing, so a value over this one can ask at any time (this module's
    /// notes).
    fn commit_to_come(&self) -> bool;

    /// The next effect to run now that the turn has succeeded: every
    /// message in the order recorded, then the blocks due after the commit
    /// in theirs. `None` while a commit is still to come.
    fn next_after_commit(&mut self) -> Option<Due<'r>>;

    /// The next block to run now that the response has been sent, in the
    /// order recorded.
    fn next_after_response(&mut self) -> Option<Owned<'r>>;

    /// Every collected value of the Rust type `ty`, in the order recorded.
    /// [`take_collected`] has them by their type.
    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>>;
}

/// Every value of the type `T` that `effects` has collected, in the order
/// recorded. The fault `internal` if it answers one of another type.
pub fn take_collected<'r, T: Any>(
    effects: &mut (dyn HeldEffects<'r> + 'r),
) -> Result<Vec<T>, Fault> {
    effects
        .take_collected(TypeId::of::<T>())
        .into_iter()
        .map(|v| {
            v.downcast::<T>()
                .map(|v| *v)
                .map_err(|_| Fault::internal("a collected value is not of the type asked for"))
        })
        .collect()
}

/// The effects of a turn without a transaction. No commit is to come, so
/// what would be due with it or at it is given back, and there is nothing
/// to roll back to: a mark does nothing. Blocks and collected values are
/// kept for the taker, who asks once the turn has succeeded.
#[derive(Default)]
pub struct PlainEffects<'r> {
    after_commit: VecDeque<Owned<'r>>,
    after_response: VecDeque<Owned<'r>>,
    collected: Collected,
}

impl PlainEffects<'_> {
    /// None recorded.
    pub fn new() -> Self {
        PlainEffects::default()
    }
}

impl fmt::Debug for PlainEffects<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlainEffects")
            .field("after_commit", &self.after_commit.len())
            .field("after_response", &self.after_response.len())
            .field("collected", &self.collected.0.len())
            .finish()
    }
}

impl<'r> HeldEffects<'r> for PlainEffects<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        HeldStep::Done(Mark::new(0))
    }

    fn release(&mut self, _: Mark) -> HeldStep<'r, ()> {
        HeldStep::Done(())
    }

    fn roll_back(&mut self, _: Mark) -> HeldStep<'r, ()> {
        HeldStep::Done(())
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        match effect {
            Effect::WithCommit(_) | Effect::AtCommit(_) => {
                return Ok(Recorded::GivenBack(effect));
            }
            Effect::AfterCommit(b) => self.after_commit.push_back(b),
            Effect::AfterResponse(b) => self.after_response.push_back(b),
            Effect::Collected(v) => self.collected.0.push(v),
        }
        Ok(Recorded::Kept)
    }

    fn commit_to_come(&self) -> bool {
        false
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        self.after_commit.pop_front().map(Due::Block)
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.after_response.pop_front()
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.collected.take(ty)
    }
}

/// Values by their Rust type, in the order recorded.
#[derive(Default)]
struct Collected(Vec<Box<dyn Any>>);

impl Collected {
    fn take(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.0.extract_if(.., |v| (**v).type_id() == ty).collect()
    }
}

/// A turn whose host carries no effects.
fn no_effects() -> Fault {
    Fault::internal("this host holds no effects of a turn")
}

/// What the turn holds back, and its services.
impl<'r> NativeCx<'_, 'r> {
    /// The effects that the turn holds back. The fault `internal` if the
    /// host carries none.
    pub fn held_effects(&mut self) -> Result<&mut (dyn HeldEffects<'r> + 'r), Fault> {
        self.host.held_effects().ok_or_else(no_effects)
    }

    /// Puts `effects` in place of the turn's and gives back those it had,
    /// for a transaction within a turn that has none. The caller puts the
    /// old ones back when it ends. A host that does not allow it gives
    /// `effects` back as the error.
    ///
    /// **A transaction dropped while it waits.** Its future is then dropped
    /// without a context, so it cannot put anything back: `effects` stay the
    /// turn's, and the old ones are lost with the future if it held them
    /// alone. Where the turn ends with the future, nothing is amiss. Where
    /// it can go on, as after a branch of `parallel` that was cancelled, the
    /// old value is one whose handles share their state, whoever goes on
    /// with the turn has kept a handle to it, and puts that back before the
    /// turn records anything more.
    #[allow(clippy::type_complexity)]
    pub fn replace_held_effects(
        &mut self,
        effects: Box<dyn HeldEffects<'r> + 'r>,
    ) -> Result<Box<dyn HeldEffects<'r> + 'r>, Box<dyn HeldEffects<'r> + 'r>> {
        self.host.replace_held_effects(effects)
    }

    /// Begins a savepoint ([`HeldEffects::mark`]). The fault `internal` if
    /// the host carries no effects.
    pub fn take_mark(&mut self) -> HeldStep<'r, Mark> {
        match self.held_effects() {
            Ok(e) => e.mark(),
            Err(f) => HeldStep::Failed(Failure::Fault(f)),
        }
    }

    /// Ends `mark` and keeps what was recorded since
    /// ([`HeldEffects::release`]).
    pub fn release_mark(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        match self.held_effects() {
            Ok(e) => e.release(mark),
            Err(f) => HeldStep::Failed(Failure::Fault(f)),
        }
    }

    /// Ends `mark` and drops what was recorded since
    /// ([`HeldEffects::roll_back`]).
    pub fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        match self.held_effects() {
            Ok(e) => e.roll_back(mark),
            Err(f) => HeldStep::Failed(Failure::Fault(f)),
        }
    }

    /// Records `effect` ([`HeldEffects::record`]). An effect given back is
    /// the caller's to do now. The fault `internal` also if the host carries
    /// no effects, or if a block is no function value of this image without
    /// parameters; the effect is dropped then.
    pub fn record_effect(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        if let Effect::AfterCommit(b) | Effect::AfterResponse(b) = &effect
            && function_type(self.descs(), b.val().desc()).is_none_or(|(words, ..)| words != 0)
        {
            return Err(Fault::new(
                FaultKind::Internal,
                format!(
                    "a `{}` recorded as a block to run later",
                    b.val().desc().name()
                ),
            ));
        }
        self.held_effects()?.record(effect)
    }

    /// The next effect to run after the commit
    /// ([`HeldEffects::next_after_commit`]); none if the host carries no
    /// effects.
    pub fn next_after_commit(&mut self) -> Option<Due<'r>> {
        self.host.held_effects()?.next_after_commit()
    }

    /// The next block to run after the response
    /// ([`HeldEffects::next_after_response`]); none if the host carries no
    /// effects.
    pub fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.host.held_effects()?.next_after_response()
    }

    /// Every collected value of the type `T`, in the order recorded
    /// ([`take_collected`]); none if the host carries no effects.
    pub fn take_collected<T: Any>(&mut self) -> Result<Vec<T>, Fault> {
        match self.host.held_effects() {
            Some(e) => take_collected(e),
            None => Ok(Vec::new()),
        }
    }

    /// What the turn carries of the Rust type `T` ([`super::Host::service`]):
    /// its connection, its request. It borrows the context; a service that
    /// is needed across a call or a wait is a handle to clone.
    pub fn service<T: Any>(&self) -> Option<&T> {
        self.host.service(TypeId::of::<T>())?.downcast_ref()
    }
}
