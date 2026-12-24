//! The native calling convention.

use core::any::{Any, TypeId};
use core::cell::Cell;
use core::fmt;
use core::future::Future;
use core::marker::PhantomData;
use core::pin::Pin;
use core::ptr::NonNull;
use std::borrow::Cow;
use std::panic::{self, AssertUnwindSafe};

use super::effects::HeldEffects;
use super::sig::{
    CallTypes, MAX_PARAMS, MAX_RESULT_WORDS, NativeSig, Param, Pass, ResolvedSig, ResultShape,
    ValueOf, resolve_result,
};
use super::val::{Item, Owned, Val};
use super::write::WriteError;
use crate::desc::{DescId, DescTable, Kind, Ret, TypeDesc};
use crate::layout::{
    Decimal, HEADER_SIZE, OBJECT_ALIGN, ObjHeader, Repr, Scalar, ScalarKind, Slot, Word,
};
use crate::task::Task;

/// The entry point of every native function: one shape for the interpreter
/// and the native tier, so both call the same binding table (plan ch. 4.6).
/// Code that may not use `unsafe` (the standard library) writes a
/// [`Native`] and takes its entry from [`entry`].
///
/// - `cx`: the call's context, valid and exclusively the callee's for the
///   call.
/// - `args`, `nargs`: the argument words, each parameter's
///   [`Slot::words`] in order ([`NativeSig::arg_words`] in all). Reference
///   arguments are borrowed for the call unless the parameter says
///   [`Pass::Move`]. Every reference argument lives in the context's
///   region or a longer-lived one.
/// - `out`, `nout`: the result words ([`ResultShape::words`]). A reference
///   result transfers one count to the caller, but only when the call is
///   done: a call of matching counts that fails or waits has given back any
///   reference it had put, and its result words hold nothing for the caller
///   to release ([`run_native`] zeroes them). After a call whose counts
///   differ (below) they are as the caller left them, and are no result.
///
/// `nargs` and `nout` are the lengths of the two buffers, and they are
/// checked, not trusted: before reading any word, an entry compares them
/// with its signature and ends a call whose counts differ with the fault
/// `internal`, writing no result word ([`run_native`] does this). It reads
/// argument words then only to give back the counts of moved arguments,
/// and only when `nargs` matches the signature; otherwise it reads none, and
/// those counts stay until their region ends (safe and bounded). So
/// a caller must pass buffers of the lengths it states, but a count that
/// disagrees with the callee's signature is a defect reported as a fault,
/// not undefined behaviour.
///
/// The returned [`RawStatus`] says how the call ended; [`Status::Failed`]
/// and [`Status::Waiting`] leave a failure or a future in `cx`. It is a
/// plain `u32`, so a word that is none of the three statuses (a defect of
/// generated code) is checked by the caller and becomes the fault
/// `internal` ([`NativeCx::invoke`]). A native must not unwind:
/// [`run_native`] turns a panic into the fault `internal`.
///
/// # Moved arguments
///
/// A callee may change in place an object whose count it was given
/// ([`Pass::Move`]) while that count is the only one. The caller therefore
/// keeps two rules:
///
/// - **A moved argument is a count the caller owns** and gives up: never a
///   count that a field or element of another object holds. Then every
///   other way to reach the object holds a count of its own, and the
///   callee sees that the count it was given is not the only one: the same
///   object passed again borrowed (`xs.extend(xs)`), or reachable from a
///   borrowed argument (`r.kids.push(r)`, where `r` holds a count of
///   `r.kids`). A caller that has only a borrowed view of the object
///   retains it first and moves the count it took.
/// - **A borrowed argument does not live through a moved one alone.** The
///   callee may give up a moved count while
///   it still reads a borrowed argument, so the caller keeps every
///   borrowed argument live for the call by something other than a moved
///   argument: a count it holds, the region, or a frozen value.
///
/// Neither a callee nor a function it calls changes a borrowed argument in
/// place. A moved count is the callee's whatever the call's status (done,
/// failed or waiting, or a fault): it keeps what it takes and gives back
/// the rest before it returns ([`run_native`] does, D-36), so the caller
/// never releases a moved argument after the call.
///
/// # Updating calls
///
/// A native that changes its receiver (`xs.push(x)`, `xs.pop()`, Annex B.1)
/// takes it as a moved first parameter and returns the changed object: its
/// result shape is [`ResultShape::Receiver`] or
/// [`ResultShape::ReceiverAnd`], put with [`Results::put_updated`] and read
/// with [`take_updated`]. A receiver whose count was the only one is changed
/// in place; a shared one is copied first ([`crate::rc::make_unique`]).
///
/// **When the caller keeps a count of its own.** By the rule above a call
/// that fails has used up the receiver it was given. A program can catch
/// the failure, a fault included (§9.4(3)), and read the variable again. A
/// value never changes (§6.2(1)), so it must then find the one from before
/// the call. The same holds when the call succeeds and the place's
/// refinement then refuses the new value (§5.5). So a caller for which the
/// variable can still be read after either of these retains the object
/// before the call and moves the second count. The object then has two
/// holders, the native works on a copy of it, and the caller's count still
/// leads to the old value. Where nothing can read the variable afterwards,
/// the caller moves its only count and the change happens in place.
///
/// **Waiting.** A call whose result is [`ResultShape::Receiver`] may wait,
/// as `sort_by` does when its function waits. One whose result is
/// [`ResultShape::ReceiverAnd`] may not, and ends with the fault `internal`
/// if its body tries.
pub type NativeEntry = for<'c, 'r> unsafe extern "C" fn(
    cx: *mut NativeCx<'c, 'r>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus;

/// The status word a [`NativeEntry`] returns: a [`Status`] as a `u32`.
///
/// The boundary carries a `u32`, not the enum, so that the caller checks
/// the word ([`RawStatus::status`]) instead of trusting generated code to
/// return one of three values. Rust code returns a [`Status`] and converts
/// it ([`Status::raw`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(transparent)]
pub struct RawStatus(pub u32);

impl RawStatus {
    /// The status this word stands for, or `None` for a word that is none
    /// of the three.
    #[inline]
    pub const fn status(self) -> Option<Status> {
        match self.0 {
            0 => Some(Status::Done),
            1 => Some(Status::Failed),
            2 => Some(Status::Waiting),
            _ => None,
        }
    }
}

impl From<Status> for RawStatus {
    #[inline]
    fn from(s: Status) -> RawStatus {
        s.raw()
    }
}

/// How a call ended: the three ways a call returns (plan ch. 4.4, T-IR-01).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u32)]
pub enum Status {
    /// Finished: the result words are written.
    Done = 0,
    /// Failed: the context holds the [`Failure`]; the result words mean
    /// nothing.
    Failed = 1,
    /// Would wait: the context holds a [`NativeFuture`]; the caller
    /// suspends its task, awaits the future and applies its
    /// [`Completion`] ([`NativeCx::complete`]).
    Waiting = 2,
}

impl Status {
    /// The status as the word a [`NativeEntry`] returns.
    #[inline]
    pub const fn raw(self) -> RawStatus {
        RawStatus(self as u32)
    }
}

/// A signal (§11.5(1)), when a native observes one itself: a statement
/// that fails for a serialization conflict raises [`SignalKind::Retry`].
/// Signals are otherwise delivered by the task at suspension points
/// (T-RT-08).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SignalKind {
    /// Cancellation.
    Cancel,
    /// The turn's deadline.
    Deadline,
    /// A transaction retry (§19.3).
    Retry,
}

/// The faults of §9.3(2). Exhaustive, like the other type-model enums
/// (see the crate's design note): a new fault is a compile error at every
/// `match` that lists them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FaultKind {
    /// `overflow`.
    Overflow,
    /// `division_by_zero`.
    DivisionByZero,
    /// `index`.
    Index,
    /// `refinement`.
    Refinement,
    /// `conversion`.
    Conversion,
    /// `encoding`.
    Encoding,
    /// `stored_data`.
    StoredData,
    /// `not_unique`.
    NotUnique,
    /// `stack_overflow`.
    StackOverflow,
    /// `expectation`.
    Expectation,
    /// `internal`.
    Internal,
}

impl FaultKind {
    /// Every fault, in the order of §9.3(2).
    pub const ALL: [FaultKind; 11] = [
        FaultKind::Overflow,
        FaultKind::DivisionByZero,
        FaultKind::Index,
        FaultKind::Refinement,
        FaultKind::Conversion,
        FaultKind::Encoding,
        FaultKind::StoredData,
        FaultKind::NotUnique,
        FaultKind::StackOverflow,
        FaultKind::Expectation,
        FaultKind::Internal,
    ];

    /// The fault's `name` (§9.3(1)).
    pub const fn name(self) -> &'static str {
        match self {
            FaultKind::Overflow => "overflow",
            FaultKind::DivisionByZero => "division_by_zero",
            FaultKind::Index => "index",
            FaultKind::Refinement => "refinement",
            FaultKind::Conversion => "conversion",
            FaultKind::Encoding => "encoding",
            FaultKind::StoredData => "stored_data",
            FaultKind::NotUnique => "not_unique",
            FaultKind::StackOverflow => "stack_overflow",
            FaultKind::Expectation => "expectation",
            FaultKind::Internal => "internal",
        }
    }
}

/// A fault (§9.3): its kind and `message`. It becomes a `Fault` value only
/// if an arm that names `Fault` catches it (§9.4(3)).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Fault {
    /// The fault's kind, which gives its `name`.
    pub kind: FaultKind,
    /// Its `message`.
    pub message: Cow<'static, str>,
}

impl Fault {
    /// A fault.
    pub fn new(kind: FaultKind, message: impl Into<Cow<'static, str>>) -> Fault {
        Fault {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn internal(message: impl Into<Cow<'static, str>>) -> Fault {
        Fault::new(FaultKind::Internal, message)
    }
}

/// How a call failed (§9.1). Errors, faults and signals follow the same
/// unwinding edges (plan ch. 4.4).
#[derive(Debug)]
pub enum Failure<'r> {
    /// A thrown error, with the count the failure owns. Its descriptor is
    /// a [`crate::desc::Kind::Error`]; [`Channel::fail`] turns anything
    /// else into the fault `internal`.
    Error(Owned<'r>),
    /// A fault.
    Fault(Fault),
    /// A signal the native observed.
    Signal(SignalKind),
}

/// The future of a native function that would wait. It is bounded by the
/// region's lifetime and need not be `Send`: the task that awaits it never
/// leaves its worker (plan ch. 4.7). It holds what it needs after the
/// await as [`Owned`] values ([`Args::own`]), never as borrowed arguments.
pub type NativeFuture<'r> = Pin<Box<dyn Future<Output = Completion<'r>> + 'r>>;

/// The last step of a native function that waited, run with a context when
/// its task resumes, for work that needs one (allocating the result,
/// calling back). It may itself return [`Status::Waiting`] with a new
/// future.
pub type Finish<'r> = Box<dyn FnOnce(&mut NativeCx<'_, 'r>, &mut Results<'_, 'r>) -> Status + 'r>;

/// A value a call returns, typed: what a [`Completion::Ready`] and a
/// [`Called::Done`] carry. It is written into result words through the
/// checks of [`Results`].
#[derive(Debug)]
pub enum Value<'r> {
    /// No value: the result of a `void` function.
    Void,
    /// `null`.
    Null,
    /// A scalar.
    Scalar(Scalar),
    /// An object, with its count.
    Obj(Owned<'r>),
}

/// What a [`NativeFuture`] yields.
pub enum Completion<'r> {
    /// The result.
    Ready(Value<'r>),
    /// The call failed.
    Failed(Failure<'r>),
    /// Run this with a context to finish the call.
    Finish(Finish<'r>),
}

impl fmt::Debug for Completion<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Completion::Ready(v) => f.debug_tuple("Ready").field(v).finish(),
            Completion::Failed(x) => f.debug_tuple("Failed").field(x).finish(),
            Completion::Finish(_) => f.write_str("Finish(..)"),
        }
    }
}

/// How a call ended, as the caller receives it.
pub enum Outcome<'r> {
    /// Finished; the result words are written.
    Done,
    /// Failed.
    Failed(Failure<'r>),
    /// Would wait on this future.
    Waiting(NativeFuture<'r>),
}

impl fmt::Debug for Outcome<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Done => f.write_str("Done"),
            Outcome::Failed(x) => f.debug_tuple("Failed").field(x).finish(),
            Outcome::Waiting(_) => f.write_str("Waiting(..)"),
        }
    }
}

/// Where a call leaves its failure or its future.
#[derive(Default)]
pub struct Channel<'r> {
    failure: Option<Failure<'r>>,
    pending: Option<NativeFuture<'r>>,
}

impl<'r> Channel<'r> {
    /// An empty channel.
    pub fn new() -> Channel<'r> {
        Channel {
            failure: None,
            pending: None,
        }
    }

    /// Records a failure and returns [`Status::Failed`]. A thrown value
    /// that is not an error becomes the fault `internal`.
    pub fn fail(&mut self, failure: Failure<'r>) -> Status {
        let failure = match failure {
            Failure::Error(e) if e.val().desc().error().is_none() => {
                Failure::Fault(Fault::internal(format!(
                    "a thrown `{}` is not an error",
                    e.val().desc().name()
                )))
            }
            f => f,
        };
        self.failure = Some(failure);
        Status::Failed
    }

    /// Records a future and returns [`Status::Waiting`].
    pub fn wait(&mut self, future: NativeFuture<'r>) -> Status {
        self.pending = Some(future);
        Status::Waiting
    }

    /// Takes the recorded failure.
    pub fn take_failure(&mut self) -> Option<Failure<'r>> {
        self.failure.take()
    }

    /// Takes the recorded future.
    pub fn take_pending(&mut self) -> Option<NativeFuture<'r>> {
        self.pending.take()
    }

    /// Whether nothing is recorded.
    pub fn is_empty(&self) -> bool {
        self.failure.is_none() && self.pending.is_none()
    }

    fn clear(&mut self) {
        self.failure = None;
        self.pending = None;
    }

    /// Turns a status into an [`Outcome`], checking that the channel holds
    /// what the status says. A status that disagrees with the channel is a
    /// defect of the callee and becomes the fault `internal`.
    #[inline]
    pub fn outcome(&mut self, status: Status) -> Outcome<'r> {
        if status == Status::Done && self.is_empty() {
            return Outcome::Done;
        }
        self.other_outcome(status)
    }

    /// [`Channel::outcome`] of a call that has not ended well.
    fn other_outcome(&mut self, status: Status) -> Outcome<'r> {
        let internal = |what: &'static str| Outcome::Failed(Failure::Fault(Fault::internal(what)));
        match status {
            Status::Done => {
                if self.is_empty() {
                    Outcome::Done
                } else {
                    self.clear();
                    internal("a call finished while leaving a failure or a future")
                }
            }
            Status::Failed => {
                self.pending = None;
                match self.failure.take() {
                    Some(f) => Outcome::Failed(f),
                    None => internal("a call failed without a failure"),
                }
            }
            Status::Waiting => {
                let pending = self.pending.take();
                self.failure = None;
                match pending {
                    Some(p) => Outcome::Waiting(p),
                    None => internal("a call would wait without a future"),
                }
            }
        }
    }
}

impl fmt::Debug for Channel<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Channel")
            .field("failure", &self.failure)
            .field("pending", &self.pending.as_ref().map(|_| ".."))
            .finish()
    }
}

/// What a native function may ask of the turn it runs in. The region
/// allocator (T-RT-02) provides [`Host::alloc`] and the interpreter
/// (T-VM-03) provides [`Host::call`]; [`super::testing::TestHost`]
/// provides both for tests.
///
/// # Safety
///
/// Safe code builds values from what [`Host::alloc`] returns
/// ([`super::NewObj`]), so an implementation promises what that method
/// states: the object is fresh, zeroed after its header, 8-aligned, of the
/// size asked for, with its header written, and it stays allocated for all
/// of `'r` while its count is held (a region host keeps it until the
/// region ends, which outlives `'r`). [`Host::descs`] returns the table
/// whose descriptors the turn's objects name, alive for `'r`. What
/// [`Host::call`] leaves in `out` and `channel` follows the convention of
/// [`NativeEntry`].
///
/// Services added later (a clock, the turn's deadline) will be provided
/// methods with a default, so an implementation written now keeps
/// compiling.
pub unsafe trait Host<'r> {
    /// The descriptors of the running image.
    fn descs(&self) -> &'r DescTable;

    /// Allocates an object of `size` bytes in the turn's region: 8-aligned,
    /// zeroed, with its header written as [`ObjHeader::new`]`(desc, 0)`.
    /// `size` is at least [`HEADER_SIZE`] and a multiple of
    /// [`OBJECT_ALIGN`]; `desc` belongs to [`Host::descs`]. The object
    /// lives until its count reaches zero or the region ends. Running out
    /// of memory aborts the process.
    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader>;

    /// Calls the function value `function` (a closure object) with the
    /// convention of [`NativeEntry`]: `args` holds its argument words,
    /// `out` receives its result words, and a failure or future is left in
    /// `channel`. This is the one entry through which natives call back
    /// into compiled or interpreted code (T-VM-03). A call that would wait
    /// returns [`Status::Waiting`]; the native then waits in turn, with a
    /// future that awaits the callee's.
    ///
    /// An implementation finds the code to run by the closure's function
    /// index ([`Val::closure_function`]), which [`super::NewObj::closure`]
    /// stores without checking it against the image's function table, and
    /// by the closure's descriptor, which may belong to another table: it
    /// checks both, and that the function's type is the closure's, before
    /// running anything, and ends a call that fails a check with the fault
    /// `internal`.
    ///
    /// # Safety
    ///
    /// As [`NativeCx::call`].
    unsafe fn call(
        &mut self,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status;

    /// The effects that the turn holds back until its transaction ends
    /// ([`super::HeldEffects`]). A host that runs turns answers one value
    /// for the whole of a turn, and a new one when the turn runs again.
    ///
    /// As provided there are none, and recording an effect or taking a mark
    /// is the fault `internal`.
    fn held_effects(&mut self) -> Option<&mut (dyn HeldEffects<'r> + 'r)> {
        None
    }

    /// Puts `effects` in place of the turn's and gives back those it had.
    /// They stay until they are replaced in turn: a host does not learn that
    /// the future of the one who asked was dropped
    /// ([`NativeCx::replace_held_effects`] says who puts the old ones back).
    ///
    /// As provided it refuses, and gives `effects` back as the error. A host
    /// that carries none refuses too.
    #[allow(clippy::type_complexity)]
    fn replace_held_effects(
        &mut self,
        effects: Box<dyn HeldEffects<'r> + 'r>,
    ) -> Result<Box<dyn HeldEffects<'r> + 'r>, Box<dyn HeldEffects<'r> + 'r>> {
        Err(effects)
    }

    /// What else the turn carries that this crate cannot name (its
    /// connection, its request): the value of the Rust type `ty`, if there
    /// is one. [`NativeCx::service`] asks by the type itself.
    ///
    /// As provided there is none.
    fn service(&self, ty: TypeId) -> Option<&dyn Any> {
        let _ = ty;
        None
    }

    /// The task that the call runs on, by which a native waits for time,
    /// starts children and knows its signals ([`crate::task`]).
    ///
    /// As provided there is none.
    fn task(&self) -> Option<&Task<'r>> {
        None
    }
}

/// The context of one native call: the turn's [`Host`], the call's
/// [`Channel`], and the call's static types (its type arguments and the
/// type of its result).
///
/// A call made with types of its own ([`NativeCx::invoke_with`],
/// [`NativeCx::complete_with`], [`NativeCx::call_native_with`]) runs in a
/// second context over the same host, which borrows the type arguments and
/// ends with the call: the types of the call around it are out of the
/// callee's sight, and they need no putting back, on return or on
/// unwinding.
pub struct NativeCx<'c, 'r> {
    pub(super) host: &'c mut dyn Host<'r>,
    pub(super) channel: Channel<'r>,
    pub(super) types: CallTypes<'c>,
}

impl<'c, 'r> NativeCx<'c, 'r> {
    /// A context over `host` with an empty channel.
    pub fn new(host: &'c mut dyn Host<'r>) -> NativeCx<'c, 'r> {
        NativeCx {
            host,
            channel: Channel::new(),
            types: CallTypes::NONE,
        }
    }

    /// A context over the same host for a call within this one: an empty
    /// channel, and the types of that call.
    pub(super) fn inner<'x>(&'x mut self, types: CallTypes<'x>) -> NativeCx<'x, 'r> {
        NativeCx {
            host: &mut *self.host,
            channel: Channel::new(),
            types,
        }
    }

    /// The descriptors of the running image.
    pub fn descs(&self) -> &'r DescTable {
        self.host.descs()
    }

    /// The static type of the running call's result, with generic
    /// parameters resolved, as the caller gave it to [`NativeCx::invoke`]
    /// or [`NativeCx::complete`], or as a type argument gives it. For an
    /// updating call it is the type of the receiver. A native reads it to
    /// allocate a result of a generic type; [`Results::put`] checks a
    /// reference result against it.
    pub fn result_type(&self) -> Option<&'r TypeDesc> {
        self.types.result.map(|id| &self.descs()[id])
    }

    /// The static type of the value an updating call yields beside its
    /// receiver, or `None` in any other call.
    pub fn value_type(&self) -> Option<Ret> {
        self.types.value
    }

    /// The type arguments of the running call, in the order the function
    /// declares its type parameters. A call made without them (by
    /// [`NativeCx::invoke`], [`NativeCx::complete`],
    /// [`NativeCx::call_native`]) sees none, never those of the call around
    /// it.
    ///
    /// The slice does not outlive the call. A future that needs one of them
    /// takes it along ([`Ret`] is `Copy`). A [`Finish`] run
    /// with [`NativeCx::complete_with`] or [`NativeCx::resume`] sees them
    /// again.
    pub fn type_args(&self) -> &'c [Ret] {
        self.types.type_args
    }

    /// Runs `f` with the types `types`, then puts back the ones before,
    /// however `f` ends: a guard restores them on unwinding too, so a panic
    /// that crosses [`NativeCx::invoke`] or [`NativeCx::complete`] (a short
    /// `out` in `complete`) leaves the context as it was.
    fn with_types<T>(&mut self, types: CallTypes<'c>, f: impl FnOnce(&mut Self) -> T) -> T {
        /// Restores `saved` when dropped, on return or on unwinding.
        struct Restore<'g, 'c, 'r> {
            cx: &'g mut NativeCx<'c, 'r>,
            saved: CallTypes<'c>,
        }

        impl Drop for Restore<'_, '_, '_> {
            fn drop(&mut self) {
                self.cx.types = self.saved;
            }
        }

        let saved = core::mem::replace(&mut self.types, types);
        let guard = Restore { cx: self, saved };
        f(&mut *guard.cx)
    }

    /// [`NativeCx::with_types`] for a context without type arguments: a
    /// call that states its result's type only, the path of almost every
    /// one, moves no more than that type.
    #[inline]
    fn with_result_type<T>(&mut self, ty: Option<DescId>, f: impl FnOnce(&mut Self) -> T) -> T {
        /// Restores `saved` when dropped, on return or on unwinding.
        struct Restore<'g, 'c, 'r> {
            cx: &'g mut NativeCx<'c, 'r>,
            saved: Option<DescId>,
        }

        impl Drop for Restore<'_, '_, '_> {
            fn drop(&mut self) {
                self.cx.types.result = self.saved;
            }
        }

        let saved = core::mem::replace(&mut self.types.result, ty);
        let guard = Restore { cx: self, saved };
        f(&mut *guard.cx)
    }

    /// The types of a call by a form that states only its result's type.
    fn result_only(&self, ty: Option<DescId>) -> CallTypes<'static> {
        if let Some(id) = ty {
            assert!(self.descs().get(id).is_some(), "no descriptor {id}");
        }
        CallTypes {
            result: ty,
            ..CallTypes::NONE
        }
    }

    /// The results of the running call in `out`, which has the words of
    /// `shape`, checked against its static types. `TYPED` is false for a
    /// call that is known to have no value type.
    #[inline(always)]
    fn results<'o, const TYPED: bool>(
        &self,
        out: &'o mut [Word],
        shape: ResultShape,
    ) -> Results<'o, 'r> {
        let mut results = Results::blank(out, shape);
        if let Some(id) = self.types.result {
            results.expected = Some((self.descs(), id));
        }
        if TYPED && let Some(Ret::Value(t)) = self.types.value {
            results.value_type = Some(t.desc);
        }
        results
    }

    /// Allocates an object through [`Host::alloc`].
    ///
    /// # Panics
    ///
    /// If `size` is below [`HEADER_SIZE`] or not a multiple of
    /// [`OBJECT_ALIGN`], or if `desc` is not one of [`NativeCx::descs`].
    pub fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        assert!(
            size >= HEADER_SIZE && size.is_multiple_of(OBJECT_ALIGN),
            "object size {size} is not a valid object size"
        );
        assert!(self.descs().contains(desc), "descriptor of another table");
        self.host.alloc(desc, size)
    }

    /// Calls a function value through [`Host::call`] with raw words, the
    /// channel of this context receiving its failure or future: the fast
    /// path, for code that has the words already. [`NativeCx::call_fn`] is
    /// the checked one.
    ///
    /// The callee's failure or future is left in this context's channel,
    /// as if the native had recorded it. Returning [`Status::Failed`] then
    /// propagates the failure. Returning [`Status::Waiting`] as it is would
    /// make the caller apply the callee's [`Completion`] to the native's
    /// own result, which is right only if the two results have one shape
    /// and one type; otherwise the native takes the future out
    /// ([`Channel::take_pending`]) and waits on a future of its own that
    /// awaits it.
    ///
    /// # Safety
    ///
    /// `function` is a closure; `args` holds the words of its parameters,
    /// each reference word a live object of this region or a longer-lived
    /// one; `out` has room for its result words. A reference result in
    /// `out` carries one count.
    pub unsafe fn call(&mut self, function: Val<'_>, args: &[Word], out: &mut [Word]) -> Status {
        // SAFETY: the caller's obligation.
        unsafe { self.host.call(function, args, out, &mut self.channel) }
    }

    /// Calls the function value `f` with typed arguments, checked against
    /// its function type: the way back into Ryo code for a native without
    /// `unsafe`. A failure or future of the callee is returned, not left in
    /// this context's channel: a native that propagates it says so
    /// ([`NativeCx::fail`]), and one that would wait in turn awaits
    /// [`PendingCall::wait`] in its own future and resumes with
    /// [`NativeCx::resume`].
    ///
    /// An error is returned, and nothing is called, if `f` is not a closure
    /// of this context's table ([`NativeCx::descs`]) or the arguments do
    /// not fit its parameters.
    pub fn call_fn(
        &mut self,
        f: CallArg<'_, 'r>,
        args: &[CallArg<'_, 'r>],
    ) -> Result<Called<'r>, WriteError> {
        let descs = self.descs();
        let Item::Obj(fv) = f.item()? else {
            return Err(WriteError::WrongKind);
        };
        // The closure's descriptor names its function type by an id of its
        // own table: an id of another table would describe other words.
        if !descs.contains(fv.desc()) {
            return Err(WriteError::WrongType);
        }
        let Kind::Closure { function, .. } = fv.desc().kind() else {
            return Err(WriteError::WrongType);
        };
        let function = *function;
        let Kind::Function { params, .. } = descs[function].kind() else {
            return Err(WriteError::WrongType);
        };
        if params.len() != args.len() {
            return Err(WriteError::Arity {
                expected: params.len(),
                given: args.len(),
            });
        }
        for (p, a) in params.iter().zip(args) {
            let item = a.item()?;
            check_arg(item, descs[p.desc].slot(p.nullable))?;
            if let Item::Obj(v) = item
                && !descs.accepts(p.desc, v.desc())
            {
                return Err(WriteError::WrongType);
            }
        }
        let total: usize = params
            .iter()
            .map(|p| descs[p.desc].slot(p.nullable).words() as usize)
            .sum();
        let mut inline = [Word::ZERO; INLINE_WORDS];
        let mut heap = Vec::new();
        let words = arg_buffer(&mut inline, &mut heap, total);
        let mut at = 0;
        for (p, a) in params.iter().zip(args) {
            let slot = descs[p.desc].slot(p.nullable);
            let n = slot.words() as usize;
            write_arg(&mut words[at..at + n], a.item()?, slot);
            at += n;
        }
        let (shape, ty) = result_of(descs, function);
        let call = CallInfo {
            descs,
            callee: descs[function].name(),
            shape,
            ty,
        };
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..shape.words() as usize];
        let mut channel = Channel::new();
        // SAFETY: `fv` is a closure of this table whose function type is
        // `function`; the words were built from that type's parameters and
        // each reference is accepted by its type; every object came from a
        // `CallArg`, so it is a live object of this region or a longer-lived
        // one; `out` has the result's words.
        let status = unsafe { self.host.call(fv, words, out, &mut channel) };
        Ok(call.called(channel.outcome(status), out, CallTypes::NONE))
    }

    /// Calls the native function `N` directly, with typed arguments: the
    /// way for code without `unsafe` (the standard library's natives, and
    /// their tests) to run a native without the interpreter.
    ///
    /// Each argument is checked against its parameter's slot in `N::SIG`: a
    /// scalar of the slot's kind, `null` only for a nullable slot, an
    /// object for a reference slot. The object's type is not checked, since
    /// a signature has slots, not types; `N` reads it as a [`Val`], whose
    /// accessors follow the object's own descriptor. A moved parameter
    /// ([`Pass::Move`]) is given a count retained for the call, so the
    /// callee never holds the only count of an object its caller still
    /// sees; a [`CallArg::moved`] gives it the count its [`Moved`] holds
    /// instead, so an updating native is reached with a count of one and
    /// changes its receiver in place. A `Moved` given to a borrowed
    /// parameter keeps its count. `result_type` is as for [`NativeCx::invoke`]. A failure or
    /// future is returned as by [`NativeCx::call_fn`].
    ///
    /// The function sees no type arguments: a generic one is called with
    /// [`NativeCx::call_native_with`].
    ///
    /// An error is returned, and nothing is called, if the arguments do not
    /// fit the parameters, or a [`Moved`] is empty or passed twice
    /// ([`WriteError::AlreadySet`]).
    ///
    /// # Panics
    ///
    /// If `result_type` is not in [`NativeCx::descs`]. The check comes
    /// before anything else, so such a panic retains no count and leaves
    /// the context as it was.
    pub fn call_native<N: Native>(
        &mut self,
        args: &[CallArg<'_, 'r>],
        result_type: Option<DescId>,
    ) -> Result<Called<'r>, WriteError> {
        let types = self.result_only(result_type);
        self.call_native_with::<N>(args, types)
    }

    /// [`NativeCx::call_native`] with the call's types: the way to call a
    /// generic native, or one that updates its receiver alone, without
    /// `unsafe`. An argument of a parameter whose type is a type argument is
    /// checked against the slot that argument gives; for one that is `void`
    /// or `never`, whose parameter takes no word, pass `null`.
    ///
    /// A signature that does not resolve against the type arguments, or
    /// types that disagree with it, end the call with the fault `internal`
    /// ([`Called::Failed`]) before any count is taken: a [`Moved`] still
    /// holds its count. The updated receiver of a call that yields nothing
    /// is the call's [`Value::Obj`]. A native that yields an updated
    /// receiver and a value is refused in the same way, since a [`Value`] is
    /// one value: [`NativeCx::call_updating`] calls it.
    ///
    /// If the call waits, its [`PendingCall`] keeps the type arguments and
    /// the resolved shape of the result, and [`NativeCx::resume`] puts them
    /// back.
    pub fn call_native_with<N: Native>(
        &mut self,
        args: &[CallArg<'_, 'r>],
        types: CallTypes<'_>,
    ) -> Result<Called<'r>, WriteError> {
        let sig = match self.resolved::<N>(types) {
            Ok(sig) => sig,
            Err(fault) => return Ok(Called::Failed(Failure::Fault(fault))),
        };
        if let ResultShape::ReceiverAnd(_) = sig.shape {
            return Ok(Called::Failed(Failure::Fault(Fault::internal(format!(
                "`{}` yields an updated receiver and a value, which this call cannot return",
                core::any::type_name::<N>()
            )))));
        }
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..sig.result_words];
        let outcome = self.run_with_args::<N>(&sig, args, types, out)?;
        let call = CallInfo {
            descs: self.descs(),
            callee: core::any::type_name::<N>(),
            shape: sig.shape,
            ty: sig.types.result,
        };
        Ok(call.called(outcome, out, sig.types))
    }

    /// Calls the native function `N`, which updates its receiver, with
    /// typed arguments: [`NativeCx::call_native_with`] for a call whose
    /// result is an updated receiver, with or without a value. `types`
    /// states the types of both ([`CallTypes::updating`]).
    ///
    /// Done, the caller owns one count of the receiver and one of a
    /// reference value. A call that fails has used up the count of a
    /// receiver passed with [`CallArg::moved`]
    /// ([`NativeEntry`], "Updating calls").
    pub fn call_updating<N: Native>(
        &mut self,
        args: &[CallArg<'_, 'r>],
        types: CallTypes<'_>,
    ) -> Result<CalledUpdating<'r>, WriteError> {
        let fail = |f| Ok(CalledUpdating::Failed(Failure::Fault(f)));
        let sig = match self.resolved::<N>(types) {
            Ok(sig) => sig,
            Err(fault) => return fail(fault),
        };
        if !N::SIG.result.has_receiver() {
            return fail(Fault::internal(format!(
                "`{}` updates no receiver",
                core::any::type_name::<N>()
            )));
        }
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..sig.result_words];
        let outcome = self.run_with_args::<N>(&sig, args, types, out)?;
        let callee = core::any::type_name::<N>();
        Ok(match outcome {
            Outcome::Done => {
                // SAFETY: the call is done, and `out` holds the words of its
                // result of shape `sig.shape`, which `Results` wrote (every
                // entry made by `entry` runs through `run_native`). They are
                // read here once.
                match unsafe { take_updated(self.descs(), callee, sig.shape, sig.types, out) } {
                    Ok(u) => CalledUpdating::Done(u),
                    Err(fault) => return fail(fault),
                }
            }
            Outcome::Failed(f) => CalledUpdating::Failed(f),
            Outcome::Waiting(future) => {
                let call = CallInfo {
                    descs: self.descs(),
                    callee,
                    shape: sig.shape,
                    ty: sig.types.result,
                };
                CalledUpdating::Waiting(call.pending(future, sig.types))
            }
        })
    }

    /// `N`'s signature for a call with `types`: plain parameters, result
    /// words and shape, and the types the call goes by.
    fn resolved<'t, N: Native>(&self, types: CallTypes<'t>) -> Result<CallSig<'static, 't>, Fault> {
        if types == CallTypes::NONE
            && let Some((arg_words, result_words)) = N::SIG.plain_counts()
        {
            return Ok(CallSig {
                resolved: None,
                params: N::SIG.params,
                arg_words,
                result_words,
                shape: N::SIG.result,
                types,
            });
        }
        let resolved = N::SIG
            .resolve(types.type_args, self.descs())
            .map_err(|e| Fault::internal(format!("{}: {e}", core::any::type_name::<N>())))?;
        let types = resolved.types(types, self.descs())?;
        Ok(CallSig {
            params: N::SIG.params,
            arg_words: resolved.sig().arg_words(),
            result_words: resolved.sig().result_words(),
            shape: resolved.result(),
            resolved: Some(resolved),
            types,
        })
    }

    /// Checks `args` against `sig`, writes their words and runs `N`. An
    /// error means nothing was called and no count was taken.
    fn run_with_args<N: Native>(
        &mut self,
        sig: &CallSig<'static, '_>,
        args: &[CallArg<'_, 'r>],
        types: CallTypes<'_>,
        out: &mut [Word],
    ) -> Result<Outcome<'r>, WriteError> {
        let params = sig.params();
        if params.len() != args.len() {
            return Err(WriteError::Arity {
                expected: params.len(),
                given: args.len(),
            });
        }
        for (p, a) in params.iter().zip(args) {
            let item = a.item()?;
            if p.has_value() {
                check_arg(item, p.slot)?;
            } else if !matches!(item, Item::Null) {
                return Err(WriteError::NoValue);
            }
        }
        // A moved argument's count is given away once: the same `Moved`
        // twice in one call is refused, before anything is taken.
        for (i, a) in args.iter().enumerate() {
            if let Some(m) = a.moved
                && args[..i]
                    .iter()
                    .any(|b| b.moved.is_some_and(|n| core::ptr::eq(m, n)))
            {
                return Err(WriteError::AlreadySet);
            }
        }
        let mut inline = [Word::ZERO; INLINE_WORDS];
        let mut heap = Vec::new();
        let words = arg_buffer(&mut inline, &mut heap, sig.arg_words);
        let mut at = 0;
        for (p, a) in params.iter().zip(args) {
            let n = p.words() as usize;
            let w = &mut words[at..at + n];
            at += n;
            match (a.item()?, a.moved) {
                (Item::Obj(_), Some(m)) if p.pass == Pass::Move => {
                    // Checked above: present, and not passed twice.
                    w[0] = m.take().ok_or(WriteError::AlreadySet)?.into_word();
                }
                (Item::Obj(v), None) if p.pass == Pass::Move => {
                    // SAFETY: an object of a `CallArg` lives in this region
                    // or a longer-lived one.
                    w[0] = unsafe { Owned::retain(v) }.into_word();
                }
                (item, _) => write_arg(w, item, p.slot),
            }
        }
        // SAFETY: `entry::<N>()` runs `N::run` through `run_native`, so it
        // follows the convention of `NativeEntry`. The words were built from
        // `N::SIG` as the call's type arguments resolve it, which is how
        // `run_native` reads them: each scalar is a valid value of its
        // slot's kind, a `null` stands only in a nullable slot, each
        // reference is a live object of this region or a longer-lived one
        // (it came from a `CallArg`, whose holder keeps it live for the
        // call), and each moved parameter is a count retained above for the
        // callee alone.
        Ok(unsafe { self.invoke_with(entry::<N>(), words, out, types) })
    }

    /// Finishes a call of [`NativeCx::call_fn`], [`NativeCx::call_native`]
    /// or one of its forms that waited, with what its future yielded. The
    /// call's type arguments, which it kept, are those a [`Finish`] sees
    /// here. The updated receiver of a call of
    /// [`NativeCx::call_updating`] that waited is the call's
    /// [`Value::Obj`]. A call resumed with a context of another table than
    /// the one it was made with is the fault `internal`.
    pub fn resume(&mut self, resumed: Resumed<'r>) -> Called<'r> {
        let Resumed {
            completion,
            call,
            types,
        } = resumed;
        if !core::ptr::eq(call.descs, self.descs()) {
            return Called::Failed(Failure::Fault(Fault::internal(format!(
                "a call of `{}` resumed with the context of another image",
                call.callee
            ))));
        }
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..call.shape.words() as usize];
        let stated = CallTypes {
            type_args: &types.type_args,
            result: call.ty,
            value: types.value,
        };
        let outcome = self.complete_with(completion, call.shape, stated, out);
        call.called(outcome, out, stated)
    }

    /// Records a failure and returns [`Status::Failed`].
    pub fn fail(&mut self, failure: Failure<'r>) -> Status {
        self.channel.fail(failure)
    }

    /// Records a fault and returns [`Status::Failed`].
    pub fn fault(&mut self, kind: FaultKind, message: impl Into<Cow<'static, str>>) -> Status {
        self.fail(Failure::Fault(Fault::new(kind, message)))
    }

    /// Records a future and returns [`Status::Waiting`].
    pub fn wait(&mut self, future: NativeFuture<'r>) -> Status {
        self.channel.wait(future)
    }

    /// The call's channel.
    pub fn channel(&mut self) -> &mut Channel<'r> {
        &mut self.channel
    }

    /// The task that the call runs on ([`Host::task`]). It borrows the
    /// context; a future keeps a clone.
    pub fn task(&self) -> Option<&Task<'r>> {
        self.host.task()
    }

    /// Calls a native entry and receives its outcome: the caller's side of
    /// the convention, as the interpreter uses it. `result_type` is the
    /// static type of the call's result, with generic parameters resolved
    /// ([`NativeCx::result_type`]); it is needed for a reference result.
    ///
    /// The lengths of `args` and `out` are passed to `entry` as `nargs` and
    /// `nout`. `invoke` has no signature and does not compare them itself;
    /// the entry does ([`NativeEntry`]). An entry made by [`entry`] or
    /// wrapped in [`run_native`] ends a call whose counts differ from its
    /// signature with the fault `internal`, which `invoke` returns as
    /// [`Outcome::Failed`], with no result word written (argument words are
    /// read only to give back moved counts, as [`NativeEntry`] says); no
    /// count makes it panic. A returned word that is not a [`Status`]
    /// ([`RawStatus::status`]) is the fault `internal` too.
    ///
    /// # Safety
    ///
    /// `entry` follows the convention of [`NativeEntry`] (an entry made by
    /// [`entry`], or wrapped in [`run_native`], does), so it checks the
    /// counts: lengths that differ from `entry`'s signature are reported as
    /// above and are not a breach of this contract. If `args` has as
    /// many words as `entry`'s parameters, they are valid values of those
    /// parameters as [`Args::new`] requires: each reference word a live
    /// object of this region or a longer-lived one for the call, and each
    /// moved parameter a count the caller owns and gives up, as the rules
    /// of [`NativeEntry`] ("Moved arguments") say.
    ///
    /// # Panics
    ///
    /// If `result_type` is not in [`NativeCx::descs`].
    pub unsafe fn invoke(
        &mut self,
        entry: NativeEntry,
        args: &[Word],
        out: &mut [Word],
        result_type: Option<DescId>,
    ) -> Outcome<'r> {
        debug_assert!(
            self.channel.is_empty(),
            "a channel left full by an earlier call"
        );
        let types = self.result_only(result_type);
        if !self.types.is_result_only() {
            // Within a generic or an updating call: its types stay out of
            // the callee's sight.
            // SAFETY: the caller's obligation.
            return unsafe { self.invoke_with(entry, args, out, types) };
        }
        self.with_result_type(result_type, |cx| {
            // SAFETY: the caller's obligation.
            unsafe { cx.run_entry(entry, args, out) }
        })
    }

    /// [`NativeCx::invoke`] with the call's types: the type arguments of a
    /// generic native, and the types of an updating call. The interpreter
    /// and the native tier make every call of such an entry with it.
    ///
    /// The entry resolves its signature against the type arguments and
    /// checks the counts of the resolved slots ([`run_native`]). A type
    /// argument that `types` lacks and the signature needs is the fault
    /// `internal`: no word is read, the body does not run, and the counts
    /// of moved arguments stay until their region ends. Types that disagree
    /// ([`CallTypes`]) are the fault `internal` too, with the moved counts
    /// given back.
    ///
    /// Done, the result words hold what the resolved shape says; the caller
    /// of an updating call takes them apart with [`take_updated`]. This
    /// form asserts nothing about `types`.
    ///
    /// # Safety
    ///
    /// As [`NativeCx::invoke`], where the parameters of `entry` are those
    /// of its signature resolved against `types`.
    pub unsafe fn invoke_with(
        &mut self,
        entry: NativeEntry,
        args: &[Word],
        out: &mut [Word],
        types: CallTypes<'_>,
    ) -> Outcome<'r> {
        let mut cx = self.inner(types);
        // SAFETY: the caller's obligation.
        unsafe { cx.run_entry(entry, args, out) }
    }

    /// Runs `entry` in this context and receives its outcome.
    ///
    /// # Safety
    ///
    /// As [`NativeCx::invoke`].
    #[inline]
    unsafe fn run_entry(
        &mut self,
        entry: NativeEntry,
        args: &[Word],
        out: &mut [Word],
    ) -> Outcome<'r> {
        // SAFETY: `self` is a valid, exclusive context for the call; the
        // pointers and lengths come from two live slices that do not
        // overlap (`out` is borrowed mutably); the entry checks the counts,
        // and the caller vouches for the words.
        let raw = unsafe { entry(self, args.as_ptr(), args.len(), out.as_mut_ptr(), out.len()) };
        match raw.status() {
            Some(status) => self.channel.outcome(status),
            None => {
                self.channel.clear();
                Outcome::Failed(Failure::Fault(Fault::internal(format!(
                    "a native function returned the status word {}",
                    raw.0
                ))))
            }
        }
    }

    /// Applies what a [`NativeFuture`] yielded to the result words `out` of
    /// a call whose result is `shape` and of static type `result_type`. The
    /// value of a [`Completion::Ready`] is written through the checks of
    /// [`Results`]; a [`Completion::Finish`] runs here, with this context,
    /// and a panic in it becomes the fault `internal`. A result that does
    /// not fit is the fault `internal`. `out` holds a result only if the
    /// outcome is done: one put before that failed or would wait is given
    /// back, as [`run_native`] does.
    ///
    /// A `shape` that names a type argument, or a receiver and a value, is
    /// the fault `internal`: the first needs [`NativeCx::complete_with`],
    /// and a call of the second never waits.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than the result's words, or `result_type` is
    /// not in [`NativeCx::descs`].
    pub fn complete(
        &mut self,
        completion: Completion<'r>,
        shape: ResultShape,
        result_type: Option<DescId>,
        out: &mut [Word],
    ) -> Outcome<'r> {
        let types = self.result_only(result_type);
        self.complete_with(completion, shape, types, out)
    }

    /// [`NativeCx::complete`] with the call's types, which the caller kept
    /// while the call waited: `shape` may name a type argument, and a
    /// [`Completion::Finish`] sees the type arguments in its context again.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than the result's words.
    pub fn complete_with(
        &mut self,
        completion: Completion<'r>,
        shape: ResultShape,
        types: CallTypes<'_>,
        out: &mut [Word],
    ) -> Outcome<'r> {
        self.inner(types).apply(completion, shape, out)
    }

    /// Applies `completion` in this context, whose types are the call's.
    fn apply(
        &mut self,
        completion: Completion<'r>,
        shape: ResultShape,
        out: &mut [Word],
    ) -> Outcome<'r> {
        let descs = self.descs();
        let updating = shape.has_receiver();
        let checked = if let ResultShape::ReceiverAnd(_) = shape {
            Err(Fault::internal(WAITED))
        } else {
            resolve_result(shape, self.types.type_args, descs)
                .map_err(|e| Fault::internal(format!("a call that waited: {e}")))
                .and_then(|(shape, value)| {
                    let types = self.types.agree(shape, value, updating, descs)?;
                    Ok((shape, types))
                })
        };
        let (shape, types) = match checked {
            Ok(c) => c,
            Err(fault) => {
                // What the future yielded is given back; a release can
                // resume the panic of a resource's `close`.
                let status = guarded(self, |cx| {
                    drop(completion);
                    cx.fail(Failure::Fault(fault))
                });
                return self.channel.outcome(status);
            }
        };
        self.types = types;
        let n = shape.words() as usize;
        let mut results = self.results::<true>(&mut out[..n], shape);
        let status = match completion {
            Completion::Ready(v) => match results.put_value(v) {
                Ok(()) => Status::Done,
                Err(e) => self.fault(
                    FaultKind::Internal,
                    format!("a native function's result does not fit: {e}"),
                ),
            },
            Completion::Failed(f) => self.fail(f),
            Completion::Finish(finish) => guarded(self, |cx| finish(cx, &mut results)),
        };
        let status = settle(self, status, &mut results);
        self.channel.outcome(status)
    }
}

/// The fault of a call that would wait although it yields an updated
/// receiver and a value.
const WAITED: &str = "a call that yields an updated receiver and a value would wait";

/// The signature of a call of a [`Native`], resolved, with the types the
/// call goes by.
struct CallSig<'s, 't> {
    /// `None` where the signature's own parameters are plain.
    resolved: Option<ResolvedSig<'s>>,
    params: &'s [Param],
    arg_words: usize,
    result_words: usize,
    shape: ResultShape,
    types: CallTypes<'t>,
}

impl CallSig<'_, '_> {
    fn params(&self) -> &[Param] {
        match &self.resolved {
            Some(r) => r.params(),
            None => self.params,
        }
    }
}

/// The words a call of the function type `function` yields, and the
/// result's static type.
pub(super) fn result_of(descs: &DescTable, function: DescId) -> (ResultShape, Option<DescId>) {
    match descs[function].kind() {
        Kind::Function { result, .. } => match result {
            Ret::Void => (ResultShape::Void, None),
            Ret::Never => (ResultShape::Never, None),
            Ret::Value(t) => (
                ResultShape::Value(descs[t.desc].slot(t.nullable)),
                Some(t.desc),
            ),
        },
        _ => unreachable!("a closure's function is a function type (checked when built)"),
    }
}

/// Argument words that [`NativeCx::call_fn`] and [`NativeCx::call_native`]
/// keep on the stack; more go to the heap.
pub(super) const INLINE_WORDS: usize = 32;

/// `total` zeroed argument words: in `inline` if they fit, else in `heap`.
pub(super) fn arg_buffer<'b>(
    inline: &'b mut [Word; INLINE_WORDS],
    heap: &'b mut Vec<Word>,
    total: usize,
) -> &'b mut [Word] {
    if total <= INLINE_WORDS {
        &mut inline[..total]
    } else {
        heap.resize(total, Word::ZERO);
        heap
    }
}

/// Whether `item` is a value of `slot`, by representation: `null` only for a
/// nullable slot, a scalar of the slot's kind, an object for a reference.
pub(super) fn check_arg(item: Item<'_>, slot: Slot) -> Result<(), WriteError> {
    match (item, slot.repr) {
        (Item::Null, _) if slot.nullable => Ok(()),
        (Item::Null, _) => Err(WriteError::NotNullable),
        (Item::Scalar(s), Repr::Scalar(kind)) if s.is_of(kind) => Ok(()),
        (Item::Obj(_), Repr::Ref) => Ok(()),
        _ => Err(WriteError::WrongKind),
    }
}

/// Writes `item`, checked by [`check_arg`], as the words `w` of `slot`
/// (zeroed, so `null` writes nothing). A reference is written borrowed.
pub(super) fn write_arg(w: &mut [Word], item: Item<'_>, slot: Slot) {
    match item {
        Item::Null => {}
        Item::Scalar(s) => {
            s.write_words(w);
            if slot.has_presence() {
                w[w.len() - 1] = Word::from_bits(1);
            }
        }
        Item::Obj(v) => w[0] = v.word(),
    }
}

/// What a call of [`NativeCx::call_fn`] or [`NativeCx::call_native`] needs
/// to read its result, then or after a wait: the table it was made with,
/// the callee's name (for messages), its result's words and static type.
#[derive(Clone, Copy)]
pub(super) struct CallInfo<'r> {
    pub(super) descs: &'r DescTable,
    pub(super) callee: &'r str,
    pub(super) shape: ResultShape,
    pub(super) ty: Option<DescId>,
}

impl<'r> CallInfo<'r> {
    /// The caller's view of an outcome whose result words are `out`, of a
    /// call with the types `types`.
    pub(super) fn called(
        self,
        outcome: Outcome<'r>,
        out: &[Word],
        types: CallTypes<'_>,
    ) -> Called<'r> {
        match outcome {
            Outcome::Done => match decode(self.descs, self.callee, self.shape, self.ty, out) {
                Ok(v) => Called::Done(v),
                Err(fault) => Called::Failed(Failure::Fault(fault)),
            },
            Outcome::Failed(f) => Called::Failed(f),
            Outcome::Waiting(future) => Called::Waiting(self.pending(future, types)),
        }
    }

    /// The call, waiting on `future`: it keeps a copy of its types, which
    /// allocates only for a call with type arguments.
    fn pending(self, future: NativeFuture<'r>, types: CallTypes<'_>) -> PendingCall<'r> {
        PendingCall {
            future,
            call: self,
            types: KeptTypes {
                type_args: types.type_args.into(),
                value: types.value,
            },
        }
    }
}

impl fmt::Debug for CallInfo<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CallInfo")
            .field("callee", &self.callee)
            .field("shape", &self.shape)
            .field("ty", &self.ty)
            .finish_non_exhaustive()
    }
}

/// The types of a call that waits, beside the result type in its
/// [`CallInfo`].
#[derive(Debug)]
struct KeptTypes {
    type_args: Box<[Ret]>,
    value: Option<Ret>,
}

/// For a closure descriptor of `descs`: the number of argument words of
/// its function type, the words its result takes, and the result's static
/// type. `None` for anything else.
pub(crate) fn function_type(
    descs: &DescTable,
    closure: &TypeDesc,
) -> Option<(usize, ResultShape, Option<DescId>)> {
    if !descs.contains(closure) {
        return None;
    }
    let Kind::Closure { function, .. } = closure.kind() else {
        return None;
    };
    let Kind::Function { params, .. } = descs[*function].kind() else {
        return None;
    };
    let words = params
        .iter()
        .map(|p| descs[p.desc].slot(p.nullable).words() as usize)
        .sum();
    let (shape, ty) = result_of(descs, *function);
    Some((words, shape, ty))
}

/// Reads the result words of a finished call of `callee`, whose result is
/// `shape` of static type `ty` in `descs`. An updated receiver without a
/// value is the value read; one with a value is not for this function
/// ([`take_updated`]).
fn decode<'r>(
    descs: &'r DescTable,
    callee: &str,
    shape: ResultShape,
    ty: Option<DescId>,
    out: &[Word],
) -> Result<Value<'r>, Fault> {
    match shape {
        ResultShape::Void => Ok(Value::Void),
        ResultShape::Never => Err(Fault::internal("a function that never returns finished")),
        ResultShape::Value(slot) => decode_value(descs, callee, slot, ty, out),
        ResultShape::Receiver => decode_value(descs, callee, Slot::REF, ty, out),
        ResultShape::Arg(_) | ResultShape::ReceiverAnd(_) => Err(Fault::internal(format!(
            "the result of `{callee}` is not one plain value"
        ))),
    }
}

/// Reads one value of `slot`, of static type `ty`, from the result words
/// `out` of a finished call of `callee`.
fn decode_value<'r>(
    descs: &'r DescTable,
    callee: &str,
    slot: Slot,
    ty: Option<DescId>,
    out: &[Word],
) -> Result<Value<'r>, Fault> {
    let null = slot.nullable
        && if slot.has_presence() {
            out[out.len() - 1] == Word::ZERO
        } else {
            out[0].as_ptr().is_null()
        };
    match slot.repr {
        _ if null => Ok(Value::Null),
        Repr::Ref => {
            // SAFETY: the words come from one of two writers, and both
            // leave a non-null reference result as a live object of the
            // region or a longer-lived one, with one count: `Host::call`,
            // by the contract of `Host` (`call_fn`); or `Results`, which
            // writes a reference only from an `Owned<'r>` (`call_native`
            // through `run_native`, and `complete` on `resume`). A caller
            // of `take_updated` vouches for the same.
            match unsafe { Owned::from_word(out[0]) } {
                Some(o) if ty.is_none_or(|t| descs.accepts(t, o.val().desc())) => Ok(Value::Obj(o)),
                Some(o) => Err(Fault::internal(format!(
                    "a call of `{}` returned a `{}`, which its result type does not accept",
                    callee,
                    o.val().desc().name()
                ))),
                None => Err(Fault::internal(
                    "a function returned null for a type that is not nullable",
                )),
            }
        }
        Repr::Scalar(kind) => match Scalar::read_words(kind, out) {
            Some(s) => Ok(Value::Scalar(s)),
            None => Err(Fault::internal(format!(
                "a call of `{callee}` returned a malformed result"
            ))),
        },
    }
}

/// What an updating call yields: the receiver with its change, and the
/// call's value ([`Value::Void`] where it yields none). The caller owns one
/// count of the receiver, and one of a reference value.
#[derive(Debug)]
pub struct Updated<'r> {
    /// The updated receiver, which the caller stores back in the place the
    /// call was made on.
    pub receiver: Owned<'r>,
    /// The call's value.
    pub value: Value<'r>,
}

/// Takes the result of a finished updating call apart: the caller's half of
/// [`Results::put_updated`], and the only code that knows how the two lie
/// in the result words. `shape` is the call's resolved result
/// ([`ResolvedSig::result`]), `types` what the call was made with, and
/// `callee` its name for a message.
///
/// The counts in the words move to the [`Updated`]. A receiver or a value
/// that its type does not accept, words of another number, or a shape
/// without a receiver, are the fault `internal`; every count that was read
/// is then given back.
///
/// # Safety
///
/// `out` holds the result words of a call that ended with
/// [`Status::Done`], whose resolved result is `shape`: each non-null
/// reference is a live object of the region or a longer-lived one, with one
/// count that belongs to the caller. The words are not read again.
pub unsafe fn take_updated<'r>(
    descs: &'r DescTable,
    callee: &str,
    shape: ResultShape,
    types: CallTypes<'_>,
    out: &[Word],
) -> Result<Updated<'r>, Fault> {
    let slot = match shape {
        ResultShape::Receiver => None,
        ResultShape::ReceiverAnd(ValueOf::Slot(s)) => Some(s),
        _ => {
            return Err(Fault::internal(format!(
                "the result of `{callee}` has no updated receiver"
            )));
        }
    };
    if out.len() != shape.words() as usize {
        return Err(Fault::internal(format!(
            "the result of `{callee}` was read with the wrong number of words"
        )));
    }
    let receiver = decode_value(descs, callee, Slot::REF, types.result, &out[..1]);
    let value = match slot {
        None => Ok(Value::Void),
        Some(s) => {
            let ty = match types.value {
                Some(Ret::Value(t)) => Some(t.desc),
                _ => None,
            };
            decode_value(descs, callee, s, ty, &out[1..])
        }
    };
    // Both words were read, so an error of one gives back the count of the
    // other as it goes.
    match (receiver?, value?) {
        (Value::Obj(receiver), value) => Ok(Updated { receiver, value }),
        _ => Err(Fault::internal(format!(
            "the updated receiver of `{callee}` is not an object"
        ))),
    }
}

impl fmt::Debug for NativeCx<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCx")
            .field("channel", &self.channel)
            .field("types", &self.types)
            .finish_non_exhaustive()
    }
}

/// An argument of [`NativeCx::call_fn`]: `null`, a scalar, or an object
/// known to live in the caller's region or a longer-lived one (an
/// [`Owned`] of it, an argument of the running call, or a [`Moved`]).
#[derive(Clone, Copy, Debug)]
pub struct CallArg<'x, 'r> {
    item: Item<'x>,
    /// For [`CallArg::moved`]: the cell whose count a moved parameter of
    /// [`NativeCx::call_native`] takes. `item` is then unused.
    moved: Option<&'x Moved<'r>>,
    _region: PhantomData<&'r ObjHeader>,
}

impl<'x, 'r> CallArg<'x, 'r> {
    /// `null`.
    pub fn null() -> CallArg<'x, 'r> {
        CallArg {
            item: Item::Null,
            moved: None,
            _region: PhantomData,
        }
    }

    /// A scalar.
    pub fn scalar(s: Scalar) -> CallArg<'x, 'r> {
        CallArg {
            item: Item::Scalar(s),
            moved: None,
            _region: PhantomData,
        }
    }

    /// A value whatever its type: a scalar, an object borrowed from its
    /// count, or `null`, which stands for [`Value::Void`] too, since a
    /// parameter whose type is `void` takes no word. This is how a generic
    /// native gives a `T` it holds to a function value.
    pub fn value(v: &'x Value<'r>) -> CallArg<'x, 'r> {
        match v {
            Value::Void | Value::Null => CallArg::null(),
            Value::Scalar(s) => CallArg::scalar(*s),
            Value::Obj(o) => CallArg::owned(o),
        }
    }

    /// An object, borrowed from its [`Owned`] for the call.
    pub fn owned(v: &'x Owned<'r>) -> CallArg<'x, 'r> {
        CallArg {
            item: Item::Obj(v.val()),
            moved: None,
            _region: PhantomData,
        }
    }

    /// The object of `m`, whose count a moved parameter of
    /// [`NativeCx::call_native`] takes (and a borrowed one borrows). An
    /// empty `m` is refused when the call is made.
    pub fn moved(m: &'x Moved<'r>) -> CallArg<'x, 'r> {
        CallArg {
            item: Item::Null,
            moved: Some(m),
            _region: PhantomData,
        }
    }

    /// The argument's item: for a [`Moved`], its object while it holds
    /// one ([`WriteError::AlreadySet`] once its count is given away). The
    /// view is valid until the count is taken, which only
    /// [`NativeCx::call_native`] does, after its last read.
    pub(super) fn item(&self) -> Result<Item<'x>, WriteError> {
        match self.moved {
            None => Ok(self.item),
            Some(m) => m.peek().map(Item::Obj).ok_or(WriteError::AlreadySet),
        }
    }
}

/// A count to move into a call: the argument of [`CallArg::moved`], so
/// that code without `unsafe` (the standard library's tests) gives an
/// updating native the only count of its receiver, as the interpreter
/// does, and reaches the in-place path. A [`CallArg`] stays `Copy`, so the
/// count lives here, and the call that takes it leaves this cell empty.
pub struct Moved<'r> {
    ptr: Cell<Option<NonNull<ObjHeader>>>,
    _region: PhantomData<&'r ObjHeader>,
}

impl<'r> Moved<'r> {
    /// A cell holding the count `v`.
    pub fn new(v: Owned<'r>) -> Moved<'r> {
        Moved {
            ptr: Cell::new(Some(v.into_raw())),
            _region: PhantomData,
        }
    }

    /// Whether the count was given to a call.
    pub fn is_taken(&self) -> bool {
        self.ptr.get().is_none()
    }

    /// The count, if no call took it.
    pub fn into_inner(self) -> Option<Owned<'r>> {
        self.take()
    }

    /// The object, while the cell holds its count.
    fn peek(&self) -> Option<Val<'_>> {
        // SAFETY: the count the cell holds keeps the object live; callers
        // use the view only until the count is taken.
        self.ptr.get().map(|p| unsafe { Val::from_raw(p) })
    }

    fn take(&self) -> Option<Owned<'r>> {
        // SAFETY: the cell held this count; taking it empties the cell, so
        // it is handed out once.
        self.ptr.take().map(|p| unsafe { Owned::from_raw(p) })
    }
}

impl Drop for Moved<'_> {
    /// Gives back the count if no call took it.
    fn drop(&mut self) {
        drop(self.take());
    }
}

impl fmt::Debug for Moved<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.peek() {
            Some(v) => write!(f, "Moved({v:?})"),
            None => f.write_str("Moved(taken)"),
        }
    }
}

/// How a call of [`NativeCx::call_fn`] ended.
#[derive(Debug)]
pub enum Called<'r> {
    /// It finished with this value.
    Done(Value<'r>),
    /// It failed.
    Failed(Failure<'r>),
    /// It would wait.
    Waiting(PendingCall<'r>),
}

/// How a call of [`NativeCx::call_updating`] ended.
#[derive(Debug)]
pub enum CalledUpdating<'r> {
    /// It finished with this receiver and value.
    Done(Updated<'r>),
    /// It failed.
    Failed(Failure<'r>),
    /// It would wait: only a call that yields nothing beside its receiver
    /// can. [`NativeCx::resume`] gives the receiver as the call's
    /// [`Value::Obj`].
    Waiting(PendingCall<'r>),
}

/// A call of [`NativeCx::call_fn`], [`NativeCx::call_native`] or one of its
/// forms that would wait.
pub struct PendingCall<'r> {
    future: NativeFuture<'r>,
    call: CallInfo<'r>,
    types: KeptTypes,
}

impl<'r> PendingCall<'r> {
    /// Awaits the callee; [`NativeCx::resume`] then finishes the call.
    ///
    /// A panic of the callee's future goes on to whoever polls this one, as
    /// it does from any [`NativeFuture`]: the loop that runs the turn's
    /// tasks guards each poll and makes it the fault `internal` of the task.
    /// Every count that the future held is given back on the way.
    pub async fn wait(self) -> Resumed<'r> {
        Resumed {
            completion: self.future.await,
            call: self.call,
            types: self.types,
        }
    }
}

impl fmt::Debug for PendingCall<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingCall")
            .field("call", &self.call)
            .finish_non_exhaustive()
    }
}

/// What a [`PendingCall`] yielded, for [`NativeCx::resume`].
#[derive(Debug)]
pub struct Resumed<'r> {
    completion: Completion<'r>,
    call: CallInfo<'r>,
    types: KeptTypes,
}

/// The argument words of a native call, read by parameter.
///
/// Reading checks each parameter's slot, so a native cannot read a scalar
/// as a reference: a mismatch, a malformed word, or reading `null` with a
/// typed accessor panics, which [`run_native`] turns into the fault
/// `internal`. A borrowed reference argument is a [`Val`] for the call
/// (`'a`); [`Args::own`] retains it as an [`Owned`] of the region (`'r`),
/// to keep it beyond the call or store it in a new object.
///
/// Each parameter's word offset is computed once, when the arguments are
/// made, so every accessor is O(1); a typed accessor of a plain one-word
/// parameter ([`Args::int`] of an `int`) reads its word directly.
#[derive(Debug)]
pub struct Args<'a, 'r> {
    words: &'a [Word],
    sig: &'a NativeSig<'a>,
    offsets: [u8; MAX_PARAMS],
    taken: Cell<u64>,
    _region: PhantomData<&'r ObjHeader>,
}

/// The word offset of each parameter of `params` (at most [`MAX_PARAMS`]).
fn arg_offsets(params: &[Param]) -> [u8; MAX_PARAMS] {
    let mut offsets = [0u8; MAX_PARAMS];
    let mut at = 0u32;
    for (o, p) in offsets.iter_mut().zip(params) {
        // At most (MAX_PARAMS - 1) * MAX_VALUE_WORDS, asserted to fit.
        *o = at as u8;
        at += p.words();
    }
    offsets
}

impl<'a, 'r> Args<'a, 'r> {
    /// The arguments in `words`, by `sig`, for code that holds argument
    /// words itself (a test, a helper of an entry). [`run_native`] does not
    /// call it: it compares a call's counts with its signature first and
    /// reports a mismatch as the fault `internal`, and builds its `Args`
    /// only from counts that match.
    ///
    /// # Safety
    ///
    /// Each parameter's words form a valid value of its slot, and each
    /// reference word is null (for a nullable parameter) or a live object
    /// for `'a` that lives in a region outliving `'r` (or is frozen), as
    /// [`Val::from_raw`] requires; a moved parameter carries one count that
    /// the caller owned and gives to the callee, as the rules of
    /// [`NativeEntry`] ("Moved arguments") say. That count is the `Args`'s
    /// until [`Args::take`] hands it out, and dropping the `Args` gives back
    /// every one not taken: two `Args` over the same words with a moved
    /// parameter would give its count back twice. (The numbers of words
    /// and parameters are checked, below, and are not part of this
    /// obligation.)
    ///
    /// # Panics
    ///
    /// If `words` does not have [`NativeSig::arg_words`] words, if `sig`
    /// has more than [`MAX_PARAMS`] parameters, or if a parameter names a
    /// type argument (the signature of a [`ResolvedSig`] has none): a
    /// panic, not a fault. Called
    /// inside the body [`run_native`] runs, that panic becomes the fault
    /// `internal`, as any panic there does.
    pub unsafe fn new(words: &'a [Word], sig: &'a NativeSig<'a>) -> Args<'a, 'r> {
        assert_eq!(
            words.len(),
            sig.arg_words(),
            "argument words do not match the signature"
        );
        assert!(sig.params.len() <= MAX_PARAMS, "too many parameters");
        Args {
            words,
            sig,
            offsets: arg_offsets(sig.params),
            taken: Cell::new(0),
            _region: PhantomData,
        }
    }

    /// Parameter `i` and its word offset.
    #[inline]
    fn param(&self, i: usize) -> (Param, usize) {
        (self.sig.params[i], usize::from(self.offsets[i]))
    }

    /// Parameter `i`, which must hold a value, and its word offset.
    fn valued(&self, i: usize) -> (Param, usize) {
        let (p, at) = self.param(i);
        assert!(
            p.has_value(),
            "argument {i} has no value: its type argument is void or never"
        );
        (p, at)
    }

    /// Whether the slot `slot` at word `at` holds `null`.
    #[inline]
    fn null_at(&self, slot: Slot, at: usize) -> bool {
        if !slot.nullable {
            false
        } else if slot.has_presence() {
            self.words[at + slot.words() as usize - 1] == Word::ZERO
        } else {
            self.words[at].as_ptr().is_null()
        }
    }

    /// Reads parameter `i`, of slot `slot` at word `at`.
    fn read(&self, i: usize, slot: Slot, at: usize) -> Item<'a> {
        if self.null_at(slot, at) {
            return Item::Null;
        }
        let w = &self.words[at..at + slot.words() as usize];
        match slot.repr {
            Repr::Ref => {
                // SAFETY: by the contract of `Args::new`, a non-null
                // reference word of a reference parameter is a live object
                // for 'a.
                Item::Obj(unsafe { Val::from_word(w[0]) }.expect("a non-null reference"))
            }
            Repr::Scalar(kind) => match Scalar::read_words(kind, w) {
                Some(s) => Item::Scalar(s),
                None => panic!("argument {i} is not a valid {kind:?}"),
            },
        }
    }

    /// The number of parameters.
    pub fn len(&self) -> usize {
        self.sig.params.len()
    }

    /// Whether there are no parameters.
    pub fn is_empty(&self) -> bool {
        self.sig.params.is_empty()
    }

    /// Whether parameter `i` holds a value: `false` only where its type is
    /// a type argument that the call binds to `void` or `never`. Such a
    /// parameter takes no word, and every method below that reads it, but
    /// [`Args::words`] and [`Args::value`], panics.
    pub fn has_value(&self, i: usize) -> bool {
        self.sig.params[i].has_value()
    }

    /// The slot of parameter `i`, which for one of a type argument is the
    /// slot of the type the call binds it to.
    ///
    /// # Panics
    ///
    /// If it holds no value ([`Args::has_value`]).
    pub fn slot(&self, i: usize) -> Slot {
        self.valued(i).0.slot
    }

    /// The words of parameter `i`.
    pub fn words(&self, i: usize) -> &'a [Word] {
        let (p, at) = self.param(i);
        &self.words[at..at + p.words() as usize]
    }

    /// Whether parameter `i` is `null`.
    pub fn is_null(&self, i: usize) -> bool {
        let (p, at) = self.valued(i);
        self.null_at(p.slot, at)
    }

    /// Parameter `i` as a value to keep, whatever its type: a borrowed
    /// reference is retained ([`Args::own`]), a moved one is taken
    /// ([`Args::take`]), and a parameter that holds none is
    /// [`Value::Void`]. This is how a generic native passes a `T` on, to
    /// [`Results::put_value`] or into its future.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a moved reference that was taken already.
    pub fn value(&self, i: usize) -> Value<'r> {
        let (p, _) = self.param(i);
        if !p.has_value() {
            return Value::Void;
        }
        let obj = if p.moves_ref() {
            self.take(i)
        } else if p.slot.storage().is_ref() {
            self.own(i)
        } else {
            return match self.scalar(i) {
                Some(s) => Value::Scalar(s),
                None => Value::Null,
            };
        };
        obj.map_or(Value::Null, Value::Obj)
    }

    /// Parameter `i` as an item.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a moved reference: its count is the callee's,
    /// reached only through [`Args::take`].
    pub fn item(&self, i: usize) -> Item<'a> {
        let (p, at) = self.valued(i);
        assert!(
            !(p.pass == Pass::Move && p.slot.storage().is_ref()),
            "argument {i} is moved: take it"
        );
        self.read(i, p.slot, at)
    }

    /// Scalar parameter `i`, or `None` if it is `null`.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a reference.
    pub fn scalar(&self, i: usize) -> Option<Scalar> {
        let (p, at) = self.valued(i);
        assert!(!p.slot.storage().is_ref(), "argument {i} is a reference");
        self.read(i, p.slot, at).as_scalar()
    }

    /// Reference parameter `i`, borrowed for the call, or `None` if it is
    /// `null`.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a scalar.
    pub fn val(&self, i: usize) -> Option<Val<'a>> {
        assert!(self.slot(i).storage().is_ref(), "argument {i} is a scalar");
        self.item(i).as_obj()
    }

    /// Retains reference parameter `i`: an [`Owned`] that keeps it for the
    /// region, to store in a new object, return, or keep across a wait.
    /// `None` if it is `null`.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a scalar.
    pub fn own(&self, i: usize) -> Option<Owned<'r>> {
        // SAFETY: by the contract of `Args::new`, a reference argument
        // lives in a region that outlives 'r, or is frozen.
        self.val(i).map(|v| unsafe { Owned::retain(v) })
    }

    /// Takes the count of moved parameter `i` ([`Pass::Move`]), once.
    /// `None` if it is `null`. A moved argument the callee never takes is
    /// given back when the `Args` is dropped (D-36), so its count does not
    /// stay on the object.
    ///
    /// # Panics
    ///
    /// If parameter `i` is not a moved reference, or was taken already.
    pub fn take(&self, i: usize) -> Option<Owned<'r>> {
        let (p, at) = self.param(i);
        assert!(p.moves_ref(), "argument {i} is not a moved reference");
        let bit = 1u64 << i;
        assert_eq!(self.taken.get() & bit, 0, "argument {i} is taken already");
        self.taken.set(self.taken.get() | bit);
        // SAFETY: a moved argument carries one count, given to the callee
        // (contract of `Args::new`); the bit above hands it out once.
        unsafe { Owned::from_word(self.words[at]) }
    }

    /// Borrowed parameter `i` as an argument of [`NativeCx::call_fn`].
    ///
    /// # Panics
    ///
    /// If parameter `i` is a moved reference.
    pub fn pass(&self, i: usize) -> CallArg<'a, 'r> {
        CallArg {
            item: self.item(i),
            moved: None,
            _region: PhantomData,
        }
    }

    #[cold]
    #[inline(never)]
    fn expect(&self, i: usize) -> Scalar {
        self.scalar(i)
            .unwrap_or_else(|| panic!("argument {i} is null"))
    }

    /// `bool` parameter `i`.
    #[inline]
    pub fn bool(&self, i: usize) -> bool {
        let (p, at) = self.param(i);
        if p.slot == Slot::scalar(ScalarKind::Bool) {
            match self.words[at].bits() {
                0 => return false,
                1 => return true,
                _ => {}
            }
        }
        match self.expect(i) {
            Scalar::Bool(v) => v,
            s => wrong_type(i, s, "a bool"),
        }
    }

    /// `int` parameter `i`.
    #[inline]
    pub fn int(&self, i: usize) -> i64 {
        let (p, at) = self.param(i);
        if p.slot == Slot::scalar(ScalarKind::Int) {
            return self.words[at].as_i64();
        }
        match self.expect(i) {
            Scalar::Int(v) => v,
            s => wrong_type(i, s, "an int"),
        }
    }

    /// `float` parameter `i`.
    #[inline]
    pub fn float(&self, i: usize) -> f64 {
        let (p, at) = self.param(i);
        if p.slot == Slot::scalar(ScalarKind::Float) {
            return self.words[at].as_f64();
        }
        match self.expect(i) {
            Scalar::Float(v) => v,
            s => wrong_type(i, s, "a float"),
        }
    }

    /// `decimal` parameter `i`.
    #[inline]
    pub fn decimal(&self, i: usize) -> Decimal {
        let (p, at) = self.param(i);
        if p.slot == Slot::scalar(ScalarKind::Decimal) {
            return Decimal::from_words(self.words[at], self.words[at + 1]);
        }
        match self.expect(i) {
            Scalar::Decimal(v) => v,
            s => wrong_type(i, s, "a decimal"),
        }
    }
}

impl Drop for Args<'_, '_> {
    /// Gives back the count of every moved reference argument that
    /// [`Args::take`] did not hand out (D-36): the count is the callee's,
    /// and one left on its object would keep an updating method from
    /// changing that object in place until its region ends.
    fn drop(&mut self) {
        // Most natives move nothing: one pass over the parameters, and no
        // offset is read.
        if !self.sig.params.iter().any(|p| p.pass == Pass::Move) {
            return;
        }
        // SAFETY: by the contract of `Args::new` (or of `run_native`, which
        // builds an `Args` only from words that match its signature), a
        // moved reference word is null or one count given to the callee;
        // `take` sets a parameter's bit when it hands that count out, so a
        // clear bit means the count is still here, and this is its one
        // release.
        unsafe { release_moved(self.words, self.sig.params, self.taken.get()) }
    }
}

/// Gives back the count of each moved reference parameter of `params`
/// whose bit in `taken` is clear (parameter `i` is bit `i`; one at or past
/// [`MAX_PARAMS`] has no bit and is given back). A null word holds no
/// count.
///
/// # Safety
///
/// `words` holds the argument words of `params` (as many as
/// [`NativeSig::arg_words`] counts), each moved reference word null or one
/// count the caller gives up; a parameter whose bit is set has had its
/// count handed out already.
// Kept out of line: inlined into each `run_native` it made every native
// call about 4 ns slower, natives that move nothing included
// (`benches/convention.rs`).
#[inline(never)]
unsafe fn release_moved(words: &[Word], params: &[Param], taken: u64) {
    let mut at = 0usize;
    for (i, p) in params.iter().enumerate() {
        let was_taken = i < MAX_PARAMS && taken & (1 << i) != 0;
        if p.moves_ref() && !was_taken {
            // SAFETY: as stated: a moved reference word not handed out is
            // null or a count given up here.
            drop(unsafe { Owned::from_word(words[at]) });
        }
        at += p.words() as usize;
    }
}

/// The panic of a typed accessor given a parameter of another type.
#[cold]
#[inline(never)]
fn wrong_type(i: usize, s: Scalar, want: &str) -> ! {
    panic!("argument {i} is {s:?}, not {want}")
}

/// The result words of a native call, written once.
#[derive(Debug)]
pub struct Results<'a, 'r> {
    words: &'a mut [Word],
    shape: ResultShape,
    written: bool,
    expected: Option<(&'r DescTable, DescId)>,
    /// The static type of the value beside an updated receiver.
    value_type: Option<DescId>,
}

impl<'a, 'r> Results<'a, 'r> {
    /// The result words `words` of a call whose result is `shape`, zeroed,
    /// with no static result type.
    ///
    /// # Panics
    ///
    /// If `words` does not have [`ResultShape::words`] words, or the shape
    /// names a type argument: a panic, not
    /// a fault. [`run_native`] compares `nout` with its signature before it
    /// makes its `Results`, so the panic cannot happen there; called inside
    /// the body it runs, it becomes the fault `internal`.
    pub fn new(words: &'a mut [Word], shape: ResultShape) -> Results<'a, 'r> {
        assert_eq!(
            words.len(),
            shape.words() as usize,
            "result words do not match the shape"
        );
        Results::blank(words, shape)
    }

    /// Nothing written yet into `words`, whose number is that of `shape`.
    #[inline(always)]
    fn blank(words: &'a mut [Word], shape: ResultShape) -> Results<'a, 'r> {
        words.fill(Word::ZERO);
        Results {
            words,
            shape,
            written: false,
            expected: None,
            value_type: None,
        }
    }

    /// The same, with the static result type `ty` of `descs`, which
    /// [`Results::put`] checks.
    pub fn expecting(mut self, descs: &'r DescTable, ty: DescId) -> Results<'a, 'r> {
        self.expected = Some((descs, ty));
        self
    }

    /// The result's shape.
    pub fn shape(&self) -> ResultShape {
        self.shape
    }

    /// Whether the result is complete: always for `void`, never for
    /// `never`, and for a value once one has been put.
    #[inline]
    pub fn is_complete(&self) -> bool {
        match self.shape {
            ResultShape::Void => true,
            ResultShape::Never => false,
            _ => self.written,
        }
    }

    /// The slot of a result that is one value; an updated receiver alone is
    /// one.
    #[inline]
    fn value_slot(&self) -> Result<Slot, WriteError> {
        match self.shape {
            ResultShape::Value(s) => Ok(s),
            ResultShape::Receiver => Ok(Slot::REF),
            ResultShape::ReceiverAnd(_) => Err(WriteError::ReceiverAndValue),
            ResultShape::Void | ResultShape::Never | ResultShape::Arg(_) => {
                Err(WriteError::NoValue)
            }
        }
    }

    #[inline]
    fn put_once(&mut self) -> Result<(), WriteError> {
        if self.written {
            return Err(WriteError::AlreadySet);
        }
        self.written = true;
        Ok(())
    }

    /// Puts a scalar result.
    #[inline]
    pub fn put_scalar(&mut self, v: Scalar) -> Result<(), WriteError> {
        let slot = self.value_slot()?;
        let Repr::Scalar(kind) = slot.repr else {
            return Err(WriteError::WrongKind);
        };
        if !v.is_of(kind) {
            return Err(WriteError::WrongKind);
        }
        self.put_once()?;
        v.write_words(self.words);
        if slot.has_presence() {
            let last = self.words.len() - 1;
            self.words[last] = Word::from_bits(1);
        }
        Ok(())
    }

    /// Puts `null`.
    pub fn put_null(&mut self) -> Result<(), WriteError> {
        let slot = self.value_slot()?;
        if !slot.nullable {
            return Err(WriteError::NotNullable);
        }
        self.put_once()?;
        self.words.fill(Word::ZERO);
        Ok(())
    }

    /// Puts a reference result, giving its count to the caller. The
    /// object's descriptor must be accepted by the static result type
    /// ([`DescTable::accepts`]); without one ([`NativeCx::result_type`]) a
    /// reference cannot be put. On an error the value is dropped
    /// ([`Owned`] says what dropping does).
    pub fn put(&mut self, v: Owned<'r>) -> Result<(), WriteError> {
        let slot = self.value_slot()?;
        if !slot.storage().is_ref() {
            return Err(WriteError::WrongKind);
        }
        let (descs, ty) = self.expected.ok_or(WriteError::UnknownType)?;
        if !descs.accepts(ty, v.val().desc()) {
            return Err(WriteError::WrongType);
        }
        self.put_once()?;
        self.words[0] = v.into_word();
        Ok(())
    }

    /// Puts a typed value: `void` for a `void` result, or `null`, a scalar
    /// or an object as the `put` methods do.
    pub fn put_value(&mut self, v: Value<'r>) -> Result<(), WriteError> {
        match v {
            Value::Void if self.shape == ResultShape::Void => Ok(()),
            Value::Void => Err(WriteError::WrongKind),
            Value::Null => self.put_null(),
            Value::Scalar(s) => self.put_scalar(s),
            Value::Obj(o) => self.put(o),
        }
    }

    /// Puts the result of an updating call: the updated receiver, whose
    /// count goes to the caller, and the call's value, which is
    /// [`Value::Void`] where it yields none. This is the one function that
    /// writes the two; the caller takes them apart with [`take_updated`].
    ///
    /// The receiver must be an object that its static type accepts
    /// ([`NativeCx::result_type`]), and the value one of the result's slot,
    /// a reference accepted by [`NativeCx::value_type`]. On an error both
    /// are dropped, and nothing is written.
    pub fn put_updated(&mut self, receiver: Owned<'r>, value: Value<'r>) -> Result<(), WriteError> {
        let slot = match (self.shape, &value) {
            (ResultShape::Receiver, Value::Void) => return self.put(receiver),
            (ResultShape::Receiver, _) => return Err(WriteError::NoValue),
            (ResultShape::ReceiverAnd(ValueOf::Slot(s)), _) => s,
            _ => return Err(WriteError::WrongKind),
        };
        let (descs, ty) = self.expected.ok_or(WriteError::UnknownType)?;
        if !descs.accepts(ty, receiver.val().desc()) {
            return Err(WriteError::WrongType);
        }
        match (&value, slot.repr) {
            (Value::Null, _) if slot.nullable => {}
            (Value::Null, _) => return Err(WriteError::NotNullable),
            (Value::Scalar(s), Repr::Scalar(kind)) if s.is_of(kind) => {}
            (Value::Obj(o), Repr::Ref) => {
                let ty = self.value_type.ok_or(WriteError::UnknownType)?;
                if !descs.accepts(ty, o.val().desc()) {
                    return Err(WriteError::WrongType);
                }
            }
            _ => return Err(WriteError::WrongKind),
        }
        self.put_once()?;
        self.words[0] = receiver.into_word();
        match value {
            Value::Void | Value::Null => {}
            Value::Scalar(s) => write_arg(&mut self.words[1..], Item::Scalar(s), slot),
            Value::Obj(o) => self.words[1] = o.into_word(),
        }
        Ok(())
    }

    /// Takes back a result already put: the words are zeroed, and the count
    /// of a reference result is returned, for an updating call both counts.
    fn take_back(&mut self) -> [Option<Owned<'r>>; 2] {
        if !self.written {
            return [None, None];
        }
        self.written = false;
        let (first, second) = match self.shape {
            ResultShape::Value(s) => (s.storage().is_ref(), false),
            ResultShape::Receiver => (true, false),
            ResultShape::ReceiverAnd(ValueOf::Slot(s)) => (true, s.storage().is_ref()),
            _ => (false, false),
        };
        let word = |i: usize, is_ref: bool| if is_ref { self.words[i] } else { Word::ZERO };
        let (first, second) = (word(0, first), word(1, second));
        self.words.fill(Word::ZERO);
        // SAFETY: `written` was set, so the word of a reference slot is null
        // (`put_null`, a null value) or a count of an object of 'r that
        // `put` or `put_updated` was given; any other word was replaced by
        // null above. Only this `Results` writes the words it borrows, and
        // `written` is cleared above, so each count is taken once.
        unsafe { [Owned::from_word(first), Owned::from_word(second)] }
    }

    /// Puts an `int` result.
    #[inline]
    pub fn put_int(&mut self, v: i64) -> Result<(), WriteError> {
        // As `put_scalar`, for a slot that fits: one word.
        if let ResultShape::Value(slot) = self.shape
            && slot == Slot::scalar(ScalarKind::Int)
        {
            self.put_once()?;
            self.words[0] = Word::from_i64(v);
            return Ok(());
        }
        self.put_scalar(Scalar::Int(v))
    }

    /// Puts a `bool` result.
    pub fn put_bool(&mut self, v: bool) -> Result<(), WriteError> {
        self.put_scalar(Scalar::Bool(v))
    }

    /// Puts a `decimal` result.
    pub fn put_decimal(&mut self, v: Decimal) -> Result<(), WriteError> {
        self.put_scalar(Scalar::Decimal(v))
    }
}

/// Runs `f`, turning a panic into the fault `internal`.
fn guarded<'c, 'r>(
    cx: &mut NativeCx<'c, 'r>,
    f: impl FnOnce(&mut NativeCx<'c, 'r>) -> Status,
) -> Status {
    match caught(|| f(&mut *cx)) {
        Ok(status) => status,
        Err(fault) => {
            // What the body left there may break as well when it is dropped.
            let _ = caught(|| drop(cx.channel.take_failure()));
            let _ = caught(|| drop(cx.channel.take_pending()));
            cx.channel.fail(Failure::Fault(fault))
        }
    }
}

/// What `f` yields, or the fault `internal` if it panics.
pub(super) fn caught<T>(f: impl FnOnce() -> T) -> Result<T, Fault> {
    caught_as("a native function panicked", f)
}

/// What `f` yields, or the fault `internal` if it panics, with the text of
/// the panic, or `unsaid` if it has none. No panic leaves this function.
pub(crate) fn caught_as<T>(unsaid: &'static str, f: impl FnOnce() -> T) -> Result<T, Fault> {
    panic::catch_unwind(AssertUnwindSafe(f)).map_err(|payload| panic_fault(payload, unsaid))
}

/// The fault `internal` for a panic with `payload`, which is dropped.
#[cold]
fn panic_fault(payload: Box<dyn Any + Send>, unsaid: &'static str) -> Fault {
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned());
    let fault = Fault::internal(message.unwrap_or_else(|| unsaid.to_owned()));
    // What was thrown may panic when it is dropped, and so may what that
    // throws. Whoever goes on like this is let go in the end.
    let mut thrown = payload;
    for _ in 0..4 {
        match panic::catch_unwind(AssertUnwindSafe(|| drop(thrown))) {
            Ok(()) => return fault,
            Err(again) => thrown = again,
        }
    }
    std::mem::forget(thrown);
    fault
}

/// Checks a callee's status against its results and channel: finishing
/// without a complete result, or finishing a `never` function, is the fault
/// `internal`. A call that ends any other way than done yields no result,
/// so a result put before that is given back.
#[inline]
fn settle<'r>(cx: &mut NativeCx<'_, 'r>, status: Status, results: &mut Results<'_, 'r>) -> Status {
    if status == Status::Done && results.is_complete() && cx.channel.is_empty() {
        return Status::Done;
    }
    settle_other(cx, status, results)
}

/// [`settle`] for a call that has not ended well.
#[inline(never)]
fn settle_other<'r>(
    cx: &mut NativeCx<'_, 'r>,
    status: Status,
    results: &mut Results<'_, 'r>,
) -> Status {
    let status = match status {
        Status::Done if !results.is_complete() => {
            cx.channel.clear();
            cx.fault(
                FaultKind::Internal,
                "a native function finished without its result",
            )
        }
        Status::Done if !cx.channel.is_empty() => {
            cx.channel.clear();
            cx.fault(
                FaultKind::Internal,
                "a native function finished while leaving a failure or a future",
            )
        }
        Status::Failed if cx.channel.failure.is_none() => {
            cx.channel.clear();
            cx.fault(
                FaultKind::Internal,
                "a native function failed without a failure",
            )
        }
        Status::Waiting if cx.channel.pending.is_none() => {
            cx.channel.clear();
            cx.fault(
                FaultKind::Internal,
                "a native function would wait without a future",
            )
        }
        s => s,
    };
    if status != Status::Done && results.written {
        return give_back_result(cx, status, results);
    }
    status
}

/// Gives back the result a call put before it ended with `status`, which is
/// not done. Its caller reads no result, so the count would otherwise stay
/// on the object until its region ends (D-38). A release can resume the
/// panic of a resource's `close`, which must become the fault `internal`,
/// as it does for a moved argument, not unwind out of the entry.
#[cold]
#[inline(never)]
fn give_back_result<'r>(
    cx: &mut NativeCx<'_, 'r>,
    status: Status,
    results: &mut Results<'_, 'r>,
) -> Status {
    guarded(cx, |_| {
        drop(results.take_back());
        status
    })
}

/// A native function written without `unsafe`: its signature and its
/// body. [`entry`] makes its [`NativeEntry`], which runs the body through
/// [`run_native`], so the entry checks its word counts, gives the body
/// checked [`Args`] and [`Results`], and turns a panic, a missing result or
/// a status that disagrees with the channel into the fault `internal`.
///
/// This is how the standard library writes its natives: `ryo-std` forbids
/// `unsafe`, and neither defining a `Native` nor taking its entry needs
/// any. Running an entry with raw words ([`NativeCx::invoke`]) is the
/// interpreter's and the native tier's (T-VM-03); code without `unsafe`
/// runs a native with typed arguments through [`NativeCx::call_native`].
///
/// ```
/// #![forbid(unsafe_code)]
///
/// use ryo_rt::abi::{entry, Args, FaultKind, Native, NativeCx, NativeEntry, NativeSig, Param,
///                   ResultShape, Results, Status};
/// use ryo_rt::layout::{ScalarKind, Slot};
///
/// /// `fn add(a: int, b: int) -> int`, with the `overflow` fault of §6.4(2).
/// struct Add;
///
/// impl Native for Add {
///     const SIG: NativeSig<'static> = NativeSig::new(
///         &[Param::new(Slot::scalar(ScalarKind::Int)), Param::new(Slot::scalar(ScalarKind::Int))],
///         ResultShape::Value(Slot::scalar(ScalarKind::Int)),
///     );
///
///     fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
///         match args.int(0).checked_add(args.int(1)) {
///             Some(v) => {
///                 out.put_int(v).unwrap();
///                 Status::Done
///             }
///             None => cx.fault(FaultKind::Overflow, "int addition"),
///         }
///     }
/// }
///
/// /// What the binding table (T-VM-03) holds for it.
/// pub static ADD: (NativeEntry, &NativeSig<'static>) = (entry::<Add>(), &Add::SIG);
/// ```
pub trait Native {
    /// The signature the entry checks its words against.
    const SIG: NativeSig<'static>;

    /// The body, run with the call's context, its arguments read by
    /// [`Native::SIG`], and its result words, expecting the call's static
    /// result type ([`NativeCx::result_type`]).
    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>)
    -> Status;
}

/// The [`NativeEntry`] of the native function `N`.
#[inline]
pub const fn entry<N: Native>() -> NativeEntry {
    trampoline::<N>
}

/// The entry [`entry`] gives: `N`'s body run by [`run_native`] with its
/// signature.
///
/// # Safety
///
/// As [`run_native`]: the caller follows the convention of [`NativeEntry`].
unsafe extern "C" fn trampoline<'c, 'r, N: Native>(
    cx: *mut NativeCx<'c, 'r>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: an entry is called with the convention of `NativeEntry`,
    // which is what `run_native` requires (the word counts are checked
    // against `N::SIG` there, not trusted).
    unsafe { run_native(cx, args, nargs, out, nout, &N::SIG, N::run) }
}

/// The callee's side of the convention: turns the raw words of a
/// [`NativeEntry`] into [`Args`] and [`Results`] by `sig` (the results
/// expecting the context's [`NativeCx::result_type`]), runs `body`, and
/// checks what it did. Every entry made by [`entry`] runs its [`Native`]
/// through this; an entry written by hand (in `ryo-rt`, `ryo-vm` or
/// `ryo-jit`, which may use `unsafe`) does too.
///
/// The counts are checked first, before any word is written: `nargs` or
/// `nout` other than `sig` gives, or a `sig` with more than [`MAX_PARAMS`]
/// parameters, ends the call with the fault `internal`
/// ([`Status::Failed`]), never a panic, and `body` does not run. When
/// `nargs` still matches `sig`, the moved counts among the arguments are
/// given back first, since nothing will take them; with any other `nargs`
/// no argument word is read. The [`Args`] and [`Results`] are built only
/// from counts that passed, so the panics of [`Args::new`] and
/// [`Results::new`] over a count cannot happen here. A panic of `body` (one
/// of those constructors called in it with a wrong count included), a
/// result left unwritten, or a status that disagrees with the channel
/// becomes the fault `internal` too. The moved arguments `body` did not
/// take are given back when it returns or unwinds (D-36). A result `body`
/// put is the caller's only if the call is done; otherwise it is given back
/// and the result words are zeroed (D-38), for an updating call the
/// receiver and the value both.
///
/// A signature that names a type argument is resolved against the context's
/// [`NativeCx::type_args`] before any count is compared
/// ([`NativeSig::resolve`]), and everything above goes by the resolved
/// slots. One that does not resolve is the fault `internal`: no word is
/// read, `body` does not run, and the moved counts stay until their region
/// ends. Types that disagree with the signature ([`CallTypes`]) are the
/// fault `internal` as well, and so is waiting in a call that yields an
/// updated receiver and a value; what the future held is given back.
///
/// ```
/// use ryo_rt::abi::{run_native, NativeCx, NativeSig, Param, RawStatus, ResultShape, Status};
/// use ryo_rt::layout::{ScalarKind, Slot, Word};
///
/// static NEG: NativeSig<'static> = NativeSig::new(
///     &[Param::new(Slot::scalar(ScalarKind::Int))],
///     ResultShape::Value(Slot::scalar(ScalarKind::Int)),
/// );
///
/// /// `fn neg(a: int) -> int`, an entry written by hand.
/// unsafe extern "C" fn neg(
///     cx: *mut NativeCx<'_, '_>,
///     args: *const Word,
///     nargs: usize,
///     out: *mut Word,
///     nout: usize,
/// ) -> RawStatus {
///     // SAFETY: the caller follows the native calling convention.
///     unsafe {
///         run_native(cx, args, nargs, out, nout, &NEG, |cx, args, out| {
///             match args.int(0).checked_neg() {
///                 Some(v) => {
///                     out.put_int(v).unwrap();
///                     Status::Done
///                 }
///                 None => cx.fault(ryo_rt::abi::FaultKind::Overflow, "int negation"),
///             }
///         })
///     }
/// }
/// # let _: ryo_rt::abi::NativeEntry = neg;
/// ```
///
/// # Safety
///
/// `cx` is a valid context, exclusively the callee's for the call; `args`
/// points to `nargs` readable words (or `nargs` is 0) and `out` to `nout`
/// writable words (or `nout` is 0), the two not overlapping. If `nargs` is
/// [`NativeSig::arg_words`] of `sig`, the words are valid values of its
/// parameters as [`Args::new`] requires. Counts that differ from `sig` are
/// checked here and are not a breach of this contract.
pub unsafe fn run_native<'c, 'r, F>(
    cx: *mut NativeCx<'c, 'r>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
    sig: &NativeSig<'_>,
    body: F,
) -> RawStatus
where
    F: FnOnce(&mut NativeCx<'c, 'r>, &Args<'_, 'r>, &mut Results<'_, 'r>) -> Status,
{
    // SAFETY: the caller guarantees `cx` is valid and exclusive for the
    // call.
    let cx = unsafe { &mut *cx };
    // The path of almost every call, and for a constant signature the only
    // one compiled: no type argument, no receiver to give back.
    if let Some(counts) = sig.plain_counts() {
        if cx.types.value.is_some() {
            // SAFETY: the caller's obligation, and `counts` are the words of
            // the plain signature `sig`.
            return unsafe { refuse_updating(cx, (args, nargs), sig, counts.0) }.raw();
        }
        // SAFETY: the caller's obligation: `args` and `out` as stated, and
        // `counts` are the words of the plain signature `sig`.
        return unsafe { run_plain::<false, F>(cx, (args, nargs), (out, nout), sig, counts, body) }
            .raw();
    }
    // SAFETY: as above.
    unsafe { run_typed(cx, (args, nargs), (out, nout), sig, body) }.raw()
}

/// Ends a call that states the types of an updating call for a native of the
/// plain signature `sig`, which updates nothing.
///
/// # Safety
///
/// As [`run_native`], and `words` are the argument words of `sig`.
#[cold]
#[inline(never)]
unsafe fn refuse_updating(
    cx: &mut NativeCx<'_, '_>,
    (args, nargs): (*const Word, usize),
    sig: &NativeSig<'_>,
    words: usize,
) -> Status {
    if nargs == words {
        // SAFETY: the caller guarantees `args` points to `nargs` words,
        // which are the arguments of `sig`.
        unsafe { give_back_moved(args, nargs, sig.params) };
    }
    cx.fault(
        FaultKind::Internal,
        "a call that updates no receiver was given the types of one",
    )
}

/// [`run_native`] for a signature that names a type argument or updates its
/// receiver: resolves it and checks the call's types, then runs it as a
/// plain one with the types filled in.
///
/// # Safety
///
/// As [`run_native`].
#[inline(never)]
unsafe fn run_typed<'c, 'r, F>(
    cx: &mut NativeCx<'c, 'r>,
    (args, nargs): (*const Word, usize),
    (out, nout): (*mut Word, usize),
    sig: &NativeSig<'_>,
    body: F,
) -> Status
where
    F: FnOnce(&mut NativeCx<'c, 'r>, &Args<'_, 'r>, &mut Results<'_, 'r>) -> Status,
{
    let descs = cx.descs();
    let resolved = match sig.resolve(cx.types.type_args, descs) {
        Ok(r) => r,
        // Without its type arguments nothing says where a word lies: none
        // is read, and the moved counts stay until their region ends.
        Err(e) => {
            return cx.fail(Failure::Fault(Fault::internal(format!(
                "a native call: {e}"
            ))));
        }
    };
    let plain = resolved.sig();
    let counts = (plain.arg_words(), plain.result_words());
    let types = match resolved.types(cx.types, descs) {
        Ok(types) => types,
        Err(fault) => {
            if counts.0 == nargs {
                // SAFETY: the caller guarantees `args` points to `nargs`
                // words, which are the arguments of the resolved signature.
                unsafe { give_back_moved(args, nargs, plain.params) };
            }
            return cx.fail(Failure::Fault(fault));
        }
    };
    cx.with_types(types, |cx| {
        // SAFETY: the caller's obligation, with the resolved signature,
        // whose words `counts` are.
        let status =
            unsafe { run_plain::<true, F>(cx, (args, nargs), (out, nout), &plain, counts, body) };
        if status == Status::Waiting && !resolved.may_wait() {
            // Dropping the future gives back what it holds; a release can
            // resume the panic of a resource's `close`.
            return guarded(cx, |cx| {
                drop(cx.channel.take_pending());
                cx.fault(FaultKind::Internal, WAITED)
            });
        }
        status
    })
}

/// Gives back the moved counts among argument words that no body will read.
/// A release can resume the panic of a resource's `close`: it must neither
/// unwind out of the entry nor keep the next arguments from being given back,
/// so each is released by itself.
///
/// # Safety
///
/// `args` points to `nargs` words, valid values of `params`, whose moved
/// references are counts given to the callee, none taken.
#[cold]
#[inline(never)]
unsafe fn give_back_moved(args: *const Word, nargs: usize, params: &[Param]) {
    if nargs == 0 {
        return;
    }
    // SAFETY: the caller guarantees `args` points to `nargs` words.
    let mut words = unsafe { core::slice::from_raw_parts(args, nargs) };
    for p in params {
        let (own, rest) = words.split_at(p.words() as usize);
        words = rest;
        let _ = caught(|| {
            // SAFETY: the words are the argument of the one parameter `p`, a
            // moved reference word a count given to the callee, not taken.
            unsafe { release_moved(own, core::slice::from_ref(p), 0) }
        });
    }
}

/// [`run_native`] for a signature of plain slots, whose argument and result
/// words `counts` are.
///
/// # Safety
///
/// As [`run_native`], and `counts` are the word counts of `sig`, no
/// parameter of which names a type argument.
// `TYPED` tells its two callers apart, and is here for the machine code as
// much as for `cx.results`: with one instance for both, the guarded closure
// below has two callers and is not inlined, the constant signature of a
// native is no constant in it, and every call walks its parameters (twice
// the time, `benches/convention.rs`).
#[inline(always)]
unsafe fn run_plain<'c, 'r, const TYPED: bool, F>(
    cx: &mut NativeCx<'c, 'r>,
    (args, nargs): (*const Word, usize),
    (out, nout): (*mut Word, usize),
    sig: &NativeSig<'_>,
    counts: (usize, usize),
    body: F,
) -> Status
where
    F: FnOnce(&mut NativeCx<'c, 'r>, &Args<'_, 'r>, &mut Results<'_, 'r>) -> Status,
{
    if (nargs, nout) != counts || sig.params.len() > MAX_PARAMS {
        if nargs == counts.0 {
            // The argument words match the signature, so by this function's
            // contract they are valid values of its parameters: the moved
            // counts, which the body will never take, are given back (D-36).
            // With any other number of words nothing can be read, and they
            // stay until their region ends.
            // SAFETY: as just stated.
            unsafe { give_back_moved(args, nargs, sig.params) };
        }
        return cx.fault(
            FaultKind::Internal,
            "a native function was called with the wrong number of words",
        );
    }
    let args: &[Word] = if nargs == 0 {
        &[]
    } else {
        // SAFETY: the caller guarantees `args` points to `nargs` words.
        unsafe { core::slice::from_raw_parts(args, nargs) }
    };
    let out: &mut [Word] = if nout == 0 {
        &mut []
    } else {
        // SAFETY: the caller guarantees `out` points to `nout` writable
        // words, not aliased by `args` for the call.
        unsafe { core::slice::from_raw_parts_mut(out, nout) }
    };
    let words = args;
    let mut results = cx.results::<TYPED>(out, sig.result);
    let status = guarded(cx, |cx| {
        // Made inside the guarded call, so the `Drop` that gives back the
        // moved arguments the body did not take (D-36) runs inside the
        // guard, on return or unwinding: a release can resume the panic of
        // a resource's `close`, which must become the fault `internal`, not
        // unwind out of the entry.
        let args = Args {
            words,
            sig,
            offsets: arg_offsets(sig.params),
            taken: Cell::new(0),
            _region: PhantomData,
        };
        body(cx, &args, &mut results)
    });
    settle(cx, status, &mut results)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell as StdCell;
    use std::rc::Rc;

    use super::*;
    use crate::abi::NewObj;
    use crate::desc::{DescBuilder, TyRef};
    use crate::handle::{self, Resource};
    use crate::region::{Region, RegionHost};

    /// A table with `stream<str>`, a handle type, and its id.
    fn table() -> (DescTable, DescId) {
        let mut b = DescBuilder::new();
        let stream = b.add(
            "stream<str>",
            Kind::Stream {
                item: TyRef::of(DescId::STR),
            },
        );
        (b.build().unwrap(), stream)
    }

    fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
        let desc = &cx.descs()[DescId::STR];
        NewObj::byte_string(cx, desc, s.as_bytes()).unwrap()
    }

    /// How a native ends after it has put its result.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum End {
        Fault,
        FailedWithoutFailure,
        Wait,
        WaitingWithoutFuture,
        Panic,
        DoneWithFailure,
        DoneWithFuture,
    }

    const ENDS: [End; 7] = [
        End::Fault,
        End::FailedWithoutFailure,
        End::Wait,
        End::WaitingWithoutFuture,
        End::Panic,
        End::DoneWithFailure,
        End::DoneWithFuture,
    ];

    fn end(cx: &mut NativeCx<'_, '_>, how: End) -> Status {
        let ready = || Box::pin(async { Completion::Ready(Value::Null) });
        match how {
            End::Fault => cx.fault(FaultKind::Index, "after the result"),
            End::FailedWithoutFailure => Status::Failed,
            End::Wait => cx.wait(ready()),
            End::WaitingWithoutFuture => Status::Waiting,
            End::Panic => panic!("after the result"),
            End::DoneWithFailure => {
                let _ = cx.fault(FaultKind::Index, "after the result");
                Status::Done
            }
            End::DoneWithFuture => {
                let _ = cx.wait(ready());
                Status::Done
            }
        }
    }

    /// Checks the outcome a call that ends with `how` must have.
    fn check(how: End, outcome: Outcome<'_>) {
        match (how, outcome) {
            (End::Wait, Outcome::Waiting(_)) => {}
            (End::Fault, Outcome::Failed(Failure::Fault(f))) => {
                assert_eq!(f.kind, FaultKind::Index, "the native's own fault");
            }
            (End::Fault | End::Wait, other) => panic!("{how:?} ended as {other:?}"),
            (_, Outcome::Failed(Failure::Fault(f))) => {
                assert_eq!(f.kind, FaultKind::Internal, "{how:?}");
            }
            (_, other) => panic!("{how:?} ended as {other:?}"),
        }
    }

    static NULLABLE_REF: NativeSig<'static> =
        NativeSig::new(&[], ResultShape::Value(Slot::new(Repr::Ref, true)));

    thread_local! {
        static HOW: StdCell<End> = const { StdCell::new(End::Fault) };
    }

    /// `fn f() -> str?`, which puts a new string and then ends as `HOW`
    /// says.
    unsafe extern "C" fn puts_then_ends(
        cx: *mut NativeCx<'_, '_>,
        args: *const Word,
        nargs: usize,
        out: *mut Word,
        nout: usize,
    ) -> RawStatus {
        // SAFETY: the caller follows the convention of `NativeEntry`.
        unsafe {
            run_native(cx, args, nargs, out, nout, &NULLABLE_REF, |cx, _, out| {
                let v = text(cx, "put");
                out.put(v).unwrap();
                end(cx, HOW.get())
            })
        }
    }

    #[test]
    fn a_result_put_before_a_call_fails_or_waits_is_given_back() {
        let (descs, _) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        for how in ENDS {
            HOW.set(how);
            let mut out = [Word::from_bits(u64::MAX)];
            // SAFETY: the entry goes through `run_native`; it takes no
            // argument word and yields one word, as `out` has.
            let outcome = unsafe { cx.invoke(puts_then_ends, &[], &mut out, Some(DescId::STR)) };
            check(how, outcome);
            assert_eq!(region.stats().live(), 0, "{how:?}");
            assert_eq!(out[0], Word::ZERO, "{how:?}: no result word is left");
        }
    }

    #[test]
    fn a_result_put_by_a_resumed_call_that_then_fails_is_given_back() {
        let (descs, _) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        for how in ENDS {
            let finish: Finish<'_> = Box::new(move |cx, out| {
                let v = text(cx, "put");
                out.put(v).unwrap();
                end(cx, how)
            });
            let mut out = [Word::from_bits(u64::MAX)];
            let outcome = cx.complete(
                Completion::Finish(finish),
                NULLABLE_REF.result,
                Some(DescId::STR),
                &mut out,
            );
            check(how, outcome);
            assert_eq!(region.stats().live(), 0, "{how:?}");
            assert_eq!(out[0], Word::ZERO, "{how:?}: no result word is left");
        }
    }

    /// Puts `v` as a result of `shape` and settles the call as failed. The
    /// value may be one the caller still holds, which a `Finish` cannot
    /// borrow.
    fn put_then_fail<'r>(cx: &mut NativeCx<'_, 'r>, shape: ResultShape, v: Value<'r>) {
        let descs = cx.descs();
        let mut out = [Word::from_bits(u64::MAX); MAX_RESULT_WORDS];
        let out = &mut out[..shape.words() as usize];
        let mut results = Results::new(out, shape).expecting(descs, DescId::STR);
        results.put_value(v).unwrap();
        let status = cx.fault(FaultKind::Index, "after the result");
        assert_eq!(settle(cx, status, &mut results), Status::Failed);
        assert!(!results.is_complete());
        assert!(out.iter().all(|&w| w == Word::ZERO));
        assert!(cx.channel().take_failure().is_some());
    }

    /// Only the count that was put is given back: an object held elsewhere
    /// stays, and a null or scalar result has no count.
    #[test]
    fn giving_back_a_result_takes_one_count() {
        let (descs, _) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let kept = text(&mut cx, "kept");
        put_then_fail(
            &mut cx,
            ResultShape::Value(Slot::REF),
            Value::Obj(kept.clone()),
        );
        assert_eq!(kept.val().count(), 1);
        assert_eq!(kept.val().str(), Some("kept"));
        put_then_fail(&mut cx, NULLABLE_REF.result, Value::Null);
        let int = ResultShape::Value(Slot::scalar(ScalarKind::Int));
        put_then_fail(&mut cx, int, Value::Scalar(Scalar::Int(-1)));
        let decimal = ResultShape::Value(Slot::scalar(ScalarKind::Decimal));
        put_then_fail(
            &mut cx,
            decimal,
            Value::Scalar(Scalar::Decimal(Decimal::MIN)),
        );
        drop(kept);
        assert_eq!(region.stats().live(), 0);
    }

    /// A result put by a call that is done stays the caller's.
    #[test]
    fn a_result_of_a_call_that_is_done_is_kept() {
        let (descs, _) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let finish: Finish<'_> = Box::new(|cx, out| {
            let v = text(cx, "done");
            out.put(v).unwrap();
            Status::Done
        });
        let mut out = [Word::ZERO];
        let outcome = cx.complete(
            Completion::Finish(finish),
            NULLABLE_REF.result,
            Some(DescId::STR),
            &mut out,
        );
        assert!(matches!(outcome, Outcome::Done));
        // SAFETY: the call is done, so the word is one count of a live
        // object of the region, taken here once.
        let v = unsafe { Owned::from_word(out[0]) }.unwrap();
        assert_eq!(v.val().str(), Some("done"));
        assert_eq!(region.stats().live(), 1);
        drop(v);
        assert_eq!(region.stats().live(), 0);
    }

    /// A resource whose `close` panics, counting its calls.
    struct Broken(Rc<StdCell<u32>>);

    impl Resource for Broken {
        fn close(self: Box<Self>) {
            self.0.set(self.0.get() + 1);
            panic!("closing failed");
        }
    }

    /// Giving back a handle closes its resource. A panic of that `close` is
    /// the fault `internal` of the call, whatever the call ended with, and
    /// never unwinds out of the entry.
    #[test]
    fn a_close_that_panics_while_a_result_is_given_back_is_the_fault_internal() {
        let (descs, stream) = table();
        for how in ENDS {
            let closed = Rc::new(StdCell::new(0));
            let region = Region::new();
            let handles = RegionHost::new(&region, &descs);
            let mut host = RegionHost::new(&region, &descs);
            let mut cx = host.cx();
            let h = handle::new_object(&handles, &descs[stream], Box::new(Broken(closed.clone())))
                .unwrap();
            let finish: Finish<'_> = Box::new(move |cx, out| {
                out.put(h).unwrap();
                end(cx, how)
            });
            let mut out = [Word::ZERO];
            let outcome = cx.complete(
                Completion::Finish(finish),
                ResultShape::Value(Slot::REF),
                Some(stream),
                &mut out,
            );
            match outcome {
                Outcome::Failed(Failure::Fault(f)) => {
                    assert_eq!(f.kind, FaultKind::Internal, "{how:?}");
                    assert!(f.message.contains("closing failed"), "{how:?}: {f:?}");
                }
                other => panic!("{how:?} ended as {other:?}"),
            }
            assert_eq!(closed.get(), 1, "{how:?}: closed once");
            assert_eq!(out[0], Word::ZERO, "{how:?}");
            assert_eq!(region.open_handles(), 0, "{how:?}");
            assert_eq!(region.stats().live(), 0, "{how:?}");
            assert!(cx.channel().is_empty(), "{how:?}");
        }
    }
}
