//! The native calling convention.

use core::cell::Cell;
use core::fmt;
use core::future::Future;
use core::marker::PhantomData;
use core::pin::Pin;
use core::ptr::NonNull;
use std::borrow::Cow;
use std::panic::{self, AssertUnwindSafe};

use super::val::{Item, Owned, Val};
use super::write::WriteError;
use crate::desc::{DescId, DescTable, Kind, Ret, TypeDesc};
use crate::layout::{
    Decimal, HEADER_SIZE, OBJECT_ALIGN, ObjHeader, Repr, Scalar, ScalarKind, Slot, Word,
};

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

/// How a reference argument is passed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pass {
    /// Borrowed for the call: the callee retains what it keeps
    /// ([`Args::own`]). The default.
    Borrow,
    /// Moved: the callee receives one count ([`Args::take`]). Meant for the
    /// receiver of an updating method (Annex B.1), so that a value held
    /// once can be changed in place without a count increment. The count
    /// is one the caller owns, and no borrowed argument lives through it
    /// alone ([`NativeEntry`], "Moved arguments").
    Move,
}

/// One parameter of a native function, made by [`Param::new`] or
/// [`Param::moved`]. It is `#[non_exhaustive]` so that a later field (a
/// parameter of a generic native whose words depend on a type argument,
/// T-VM-03) is an addition, not a breaking change.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Param {
    /// Its slot.
    pub slot: Slot,
    /// How a reference is passed (ignored for scalars).
    pub pass: Pass,
}

impl Param {
    /// A parameter passed by [`Pass::Borrow`].
    #[inline]
    pub const fn new(slot: Slot) -> Param {
        Param {
            slot,
            pass: Pass::Borrow,
        }
    }

    /// A parameter passed by [`Pass::Move`].
    #[inline]
    pub const fn moved(slot: Slot) -> Param {
        Param {
            slot,
            pass: Pass::Move,
        }
    }
}

/// What a call yields, as words.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultShape {
    /// `void`: no words.
    Void,
    /// `never`: no words, and the call never finishes with
    /// [`Status::Done`].
    Never,
    /// A value of this slot.
    Value(Slot),
}

impl ResultShape {
    /// The number of result words.
    #[inline]
    pub const fn words(self) -> u32 {
        match self {
            ResultShape::Void | ResultShape::Never => 0,
            ResultShape::Value(s) => s.words(),
        }
    }
}

/// The most words one result occupies (a nullable two-word scalar).
pub const MAX_RESULT_WORDS: usize = 3;

/// The most parameters a native function has. It bounds native signatures
/// only: a function value may have the 255 parameters of §1.4, and natives
/// call one through [`NativeCx::call_fn`], which has no such limit.
pub const MAX_PARAMS: usize = 64;

const _: () = assert!((MAX_PARAMS - 1) * MAX_RESULT_WORDS <= u8::MAX as usize);

/// The signature of a native function, as words: what the binding table
/// (T-VM-03) checks a bound function against. Made by [`NativeSig::new`];
/// `#[non_exhaustive]` for the same reason as [`Param`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct NativeSig<'s> {
    /// The parameters, in order; at most [`MAX_PARAMS`].
    pub params: &'s [Param],
    /// The result.
    pub result: ResultShape,
}

impl<'s> NativeSig<'s> {
    /// A signature.
    #[inline]
    pub const fn new(params: &'s [Param], result: ResultShape) -> NativeSig<'s> {
        NativeSig { params, result }
    }

    /// The number of argument words.
    pub fn arg_words(&self) -> usize {
        self.params.iter().map(|p| p.slot.words() as usize).sum()
    }

    /// The number of result words.
    #[inline]
    pub fn result_words(&self) -> usize {
        self.result.words() as usize
    }

    /// The word offset of parameter `i`.
    pub fn arg_offset(&self, i: usize) -> usize {
        self.params[..i]
            .iter()
            .map(|p| p.slot.words() as usize)
            .sum()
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

    fn internal(message: impl Into<Cow<'static, str>>) -> Fault {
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
    pub fn outcome(&mut self, status: Status) -> Outcome<'r> {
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
}

/// The context of one native call: the turn's [`Host`], the call's
/// [`Channel`], and the static type of the call's result.
pub struct NativeCx<'c, 'r> {
    host: &'c mut dyn Host<'r>,
    channel: Channel<'r>,
    result_type: Option<DescId>,
}

impl<'c, 'r> NativeCx<'c, 'r> {
    /// A context over `host` with an empty channel.
    pub fn new(host: &'c mut dyn Host<'r>) -> NativeCx<'c, 'r> {
        NativeCx {
            host,
            channel: Channel::new(),
            result_type: None,
        }
    }

    /// The descriptors of the running image.
    pub fn descs(&self) -> &'r DescTable {
        self.host.descs()
    }

    /// The static type of the running call's result, with generic
    /// parameters resolved, as the caller gave it to [`NativeCx::invoke`]
    /// or [`NativeCx::complete`]. A native reads it to allocate a result of
    /// a generic type; [`Results::put`] checks a reference result against
    /// it.
    pub fn result_type(&self) -> Option<&'r TypeDesc> {
        self.result_type.map(|id| &self.descs()[id])
    }

    /// Runs `f` with the result type `ty`, then puts back the one before,
    /// however `f` ends: a guard restores it on unwinding too, so a panic
    /// that crosses [`NativeCx::invoke`] or [`NativeCx::complete`] (a short
    /// `out` in `complete`) leaves the context as it was.
    fn with_result_type<T>(&mut self, ty: Option<DescId>, f: impl FnOnce(&mut Self) -> T) -> T {
        /// Restores `saved` when dropped, on return or on unwinding.
        struct Restore<'g, 'c, 'r> {
            cx: &'g mut NativeCx<'c, 'r>,
            saved: Option<DescId>,
        }

        impl Drop for Restore<'_, '_, '_> {
            fn drop(&mut self) {
                self.cx.result_type = self.saved;
            }
        }

        if let Some(id) = ty {
            assert!(self.descs().get(id).is_some(), "no descriptor {id}");
        }
        let saved = core::mem::replace(&mut self.result_type, ty);
        let guard = Restore { cx: self, saved };
        f(&mut *guard.cx)
    }

    fn results<'o>(&self, out: &'o mut [Word], shape: ResultShape) -> Results<'o, 'r> {
        let results = Results::new(out, shape);
        match self.result_type {
            Some(id) => results.expecting(self.descs(), id),
            None => results,
        }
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
        Ok(call.called(channel.outcome(status), out))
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
        if let Some(id) = result_type {
            assert!(self.descs().get(id).is_some(), "no descriptor {id}");
        }
        let sig = &N::SIG;
        if sig.params.len() != args.len() {
            return Err(WriteError::Arity {
                expected: sig.params.len(),
                given: args.len(),
            });
        }
        for (p, a) in sig.params.iter().zip(args) {
            check_arg(a.item()?, p.slot)?;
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
        let words = arg_buffer(&mut inline, &mut heap, sig.arg_words());
        let mut at = 0;
        for (p, a) in sig.params.iter().zip(args) {
            let n = p.slot.words() as usize;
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
        let call = CallInfo {
            descs: self.descs(),
            callee: core::any::type_name::<N>(),
            shape: sig.result,
            ty: result_type,
        };
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..sig.result_words()];
        /// Puts the caller's channel back when dropped, on return or on
        /// unwinding, so a panic that crosses the call leaves the context as
        /// it was.
        struct RestoreChannel<'g, 'c, 'r> {
            cx: &'g mut NativeCx<'c, 'r>,
            saved: Channel<'r>,
        }

        impl Drop for RestoreChannel<'_, '_, '_> {
            fn drop(&mut self) {
                self.cx.channel = core::mem::take(&mut self.saved);
            }
        }

        let saved = core::mem::take(&mut self.channel);
        let guard = RestoreChannel { cx: self, saved };
        // SAFETY: `entry::<N>()` runs `N::run` through `run_native`, so it
        // follows the convention of `NativeEntry`. The words were built from
        // `N::SIG`: each scalar is a valid value of its slot's kind, a
        // `null` stands only in a nullable slot, each reference is a live
        // object of this region or a longer-lived one (it came from a
        // `CallArg`, whose holder keeps it live for the call), and each
        // moved parameter is a count retained above for the callee alone.
        let outcome = unsafe { guard.cx.invoke(entry::<N>(), words, out, result_type) };
        drop(guard);
        Ok(call.called(outcome, out))
    }

    /// Finishes a call of [`NativeCx::call_fn`] or [`NativeCx::call_native`]
    /// that waited, with what its future yielded. A call resumed with a
    /// context of another table than the one it was made with is the
    /// fault `internal`.
    pub fn resume(&mut self, resumed: Resumed<'r>) -> Called<'r> {
        let Resumed { completion, call } = resumed;
        if !core::ptr::eq(call.descs, self.descs()) {
            return Called::Failed(Failure::Fault(Fault::internal(format!(
                "a call of `{}` resumed with the context of another image",
                call.callee
            ))));
        }
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..call.shape.words() as usize];
        let saved = core::mem::take(&mut self.channel);
        let outcome = self.complete(completion, call.shape, call.ty, out);
        self.channel = saved;
        call.called(outcome, out)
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
        let raw = self.with_result_type(result_type, |cx| {
            // SAFETY: `cx` is a valid, exclusive context for the call; the
            // pointers and lengths come from two live slices that do not
            // overlap (`out` is borrowed mutably); the entry checks the
            // counts, and the caller vouches for the words.
            unsafe { entry(cx, args.as_ptr(), args.len(), out.as_mut_ptr(), out.len()) }
        });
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
        let n = shape.words() as usize;
        let status = self.with_result_type(result_type, |cx| {
            let mut results = cx.results(&mut out[..n], shape);
            let status = match completion {
                Completion::Ready(v) => match results.put_value(v) {
                    Ok(()) => Status::Done,
                    Err(e) => cx.fault(
                        FaultKind::Internal,
                        format!("a native function's result does not fit: {e}"),
                    ),
                },
                Completion::Failed(f) => cx.fail(f),
                Completion::Finish(finish) => guarded(cx, |cx| finish(cx, &mut results)),
            };
            settle(cx, status, &mut results)
        });
        self.channel.outcome(status)
    }
}

/// The words a call of the function type `function` yields, and the
/// result's static type.
fn result_of(descs: &DescTable, function: DescId) -> (ResultShape, Option<DescId>) {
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
const INLINE_WORDS: usize = 32;

/// `total` zeroed argument words: in `inline` if they fit, else in `heap`.
fn arg_buffer<'b>(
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
fn check_arg(item: Item<'_>, slot: Slot) -> Result<(), WriteError> {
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
fn write_arg(w: &mut [Word], item: Item<'_>, slot: Slot) {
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
struct CallInfo<'r> {
    descs: &'r DescTable,
    callee: &'r str,
    shape: ResultShape,
    ty: Option<DescId>,
}

impl<'r> CallInfo<'r> {
    /// The caller's view of an outcome whose result words are `out`.
    fn called(self, outcome: Outcome<'r>, out: &[Word]) -> Called<'r> {
        match outcome {
            Outcome::Done => decode(self.descs, self.callee, self.shape, self.ty, out),
            Outcome::Failed(f) => Called::Failed(f),
            Outcome::Waiting(future) => Called::Waiting(PendingCall { future, call: self }),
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
/// `shape` of static type `ty` in `descs`.
fn decode<'r>(
    descs: &'r DescTable,
    callee: &str,
    shape: ResultShape,
    ty: Option<DescId>,
    out: &[Word],
) -> Called<'r> {
    let value = match shape {
        ResultShape::Void => Value::Void,
        ResultShape::Never => {
            return Called::Failed(Failure::Fault(Fault::internal(
                "a function that never returns finished",
            )));
        }
        ResultShape::Value(slot) => {
            let null = slot.nullable
                && if slot.has_presence() {
                    out[out.len() - 1] == Word::ZERO
                } else {
                    out[0].as_ptr().is_null()
                };
            match slot.repr {
                _ if null => Value::Null,
                Repr::Ref => {
                    // SAFETY: the words come from one of two writers, and
                    // both leave a non-null reference result as a live
                    // object of the region or a longer-lived one, with one
                    // count: `Host::call`, by the contract of `Host`
                    // (`call_fn`); or `Results`, which writes a reference
                    // only from an `Owned<'r>` (`call_native` through
                    // `run_native`, and `complete` on `resume`).
                    match unsafe { Owned::from_word(out[0]) } {
                        Some(o) if ty.is_none_or(|t| descs.accepts(t, o.val().desc())) => {
                            Value::Obj(o)
                        }
                        Some(o) => {
                            return Called::Failed(Failure::Fault(Fault::internal(format!(
                                "a call of `{}` returned a `{}`, which its result type does \
                                 not accept",
                                callee,
                                o.val().desc().name()
                            ))));
                        }
                        None => {
                            return Called::Failed(Failure::Fault(Fault::internal(
                                "a function returned null for a type that is not nullable",
                            )));
                        }
                    }
                }
                Repr::Scalar(kind) => match Scalar::read_words(kind, out) {
                    Some(s) => Value::Scalar(s),
                    None => {
                        return Called::Failed(Failure::Fault(Fault::internal(format!(
                            "a call of `{}` returned a malformed result",
                            callee
                        ))));
                    }
                },
            }
        }
    };
    Called::Done(value)
}

impl fmt::Debug for NativeCx<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeCx")
            .field("channel", &self.channel)
            .field("result_type", &self.result_type)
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
    fn item(&self) -> Result<Item<'x>, WriteError> {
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

/// A call of [`NativeCx::call_fn`] or [`NativeCx::call_native`] that would
/// wait.
pub struct PendingCall<'r> {
    future: NativeFuture<'r>,
    call: CallInfo<'r>,
}

impl<'r> PendingCall<'r> {
    /// Awaits the callee; [`NativeCx::resume`] then finishes the call.
    pub async fn wait(self) -> Resumed<'r> {
        Resumed {
            completion: self.future.await,
            call: self.call,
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
        // At most (MAX_PARAMS - 1) * MAX_RESULT_WORDS, asserted to fit.
        *o = at as u8;
        at += p.slot.words();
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
    /// If `words` does not have [`NativeSig::arg_words`] words, or `sig`
    /// has more than [`MAX_PARAMS`] parameters: a panic, not a fault. Called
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

    /// The slot of parameter `i`.
    pub fn slot(&self, i: usize) -> Slot {
        self.sig.params[i].slot
    }

    /// The words of parameter `i`.
    pub fn words(&self, i: usize) -> &'a [Word] {
        let (p, at) = self.param(i);
        &self.words[at..at + p.slot.words() as usize]
    }

    /// Whether parameter `i` is `null`.
    pub fn is_null(&self, i: usize) -> bool {
        let (p, at) = self.param(i);
        self.null_at(p.slot, at)
    }

    /// Parameter `i` as an item.
    ///
    /// # Panics
    ///
    /// If parameter `i` is a moved reference: its count is the callee's,
    /// reached only through [`Args::take`].
    pub fn item(&self, i: usize) -> Item<'a> {
        let (p, at) = self.param(i);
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
        let (p, at) = self.param(i);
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
        assert!(
            p.pass == Pass::Move && p.slot.storage().is_ref(),
            "argument {i} is not a moved reference"
        );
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
        if p.pass == Pass::Move && p.slot.storage().is_ref() && !was_taken {
            // SAFETY: as stated: a moved reference word not handed out is
            // null or a count given up here.
            drop(unsafe { Owned::from_word(words[at]) });
        }
        at += p.slot.words() as usize;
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
}

impl<'a, 'r> Results<'a, 'r> {
    /// The result words `words` of a call whose result is `shape`, zeroed,
    /// with no static result type.
    ///
    /// # Panics
    ///
    /// If `words` does not have [`ResultShape::words`] words: a panic, not
    /// a fault. [`run_native`] compares `nout` with its signature before it
    /// makes its `Results`, so the panic cannot happen there; called inside
    /// the body it runs, it becomes the fault `internal`.
    pub fn new(words: &'a mut [Word], shape: ResultShape) -> Results<'a, 'r> {
        assert_eq!(
            words.len(),
            shape.words() as usize,
            "result words do not match the shape"
        );
        words.fill(Word::ZERO);
        Results {
            words,
            shape,
            written: false,
            expected: None,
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
    pub fn is_complete(&self) -> bool {
        match self.shape {
            ResultShape::Void => true,
            ResultShape::Never => false,
            ResultShape::Value(_) => self.written,
        }
    }

    fn value_slot(&self) -> Result<Slot, WriteError> {
        match self.shape {
            ResultShape::Value(s) => Ok(s),
            _ => Err(WriteError::NoValue),
        }
    }

    fn put_once(&mut self) -> Result<(), WriteError> {
        if self.written {
            return Err(WriteError::AlreadySet);
        }
        self.written = true;
        Ok(())
    }

    /// Puts a scalar result.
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

    /// Takes back a result already put: the words are zeroed, and the count
    /// of a reference result is returned.
    fn take_back(&mut self) -> Option<Owned<'r>> {
        if !self.written {
            return None;
        }
        self.written = false;
        let is_ref = self.value_slot().is_ok_and(|s| s.storage().is_ref());
        let first = self.words.first().copied().unwrap_or(Word::ZERO);
        self.words.fill(Word::ZERO);
        if !is_ref {
            return None;
        }
        // SAFETY: `written` was set, so for a reference slot the first word
        // is null (`put_null`) or a count of an object of 'r that `put` was
        // given. Only this `Results` writes the words it borrows, and
        // `written` is cleared above, so the count is taken once.
        unsafe { Owned::from_word(first) }
    }

    /// Puts an `int` result.
    pub fn put_int(&mut self, v: i64) -> Result<(), WriteError> {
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
    match panic::catch_unwind(AssertUnwindSafe(|| f(&mut *cx))) {
        Ok(status) => status,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "a native function panicked".to_owned());
            cx.channel.clear();
            cx.fault(FaultKind::Internal, message)
        }
    }
}

/// Checks a callee's status against its results and channel: finishing
/// without a complete result, or finishing a `never` function, is the fault
/// `internal`. A call that ends any other way than done yields no result,
/// so a result put before that is given back.
fn settle<'r>(cx: &mut NativeCx<'_, 'r>, status: Status, results: &mut Results<'_, 'r>) -> Status {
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
/// and the result words are zeroed (D-38).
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
    if nargs != sig.arg_words() || nout != sig.result_words() || sig.params.len() > MAX_PARAMS {
        if nargs == sig.arg_words() && nargs > 0 {
            // The argument words match the signature, so by this function's
            // contract they are valid values of its parameters: the moved
            // counts, which the body will never take, are given back (D-36).
            // With any other number of words nothing can be read, and they
            // stay until their region ends. A release can resume the panic
            // of a resource's `close`; it must not unwind out of the entry.
            // SAFETY: the caller guarantees `args` points to `nargs` words.
            let words = unsafe { core::slice::from_raw_parts(args, nargs) };
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                // SAFETY: the words are the arguments of `sig`, each moved
                // reference word a count given to the callee, none taken.
                unsafe { release_moved(words, sig.params, 0) }
            }));
        }
        return cx
            .fault(
                FaultKind::Internal,
                "a native function was called with the wrong number of words",
            )
            .raw();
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
    let mut results = cx.results(out, sig.result);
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
    settle(cx, status, &mut results).raw()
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
