//! Values in Rust, the native calling convention (T-RT-01 contract), and
//! what natives and the crates that own a type build on it (T-RT-09
//! contract).
//!
//! # Region values
//!
//! [`Val<'r>`] is a borrowed reference to an object of a region, valid for
//! `'r`; [`Owned<'r>`] is one count of such an object. The lifetime is what
//! plan ch. 4.5 asks for: a value cannot be stored in anything that
//! outlives its region, and the compiler, not a review, rejects the
//! attempt (see [`Val`] for the compile-fail tests). [`Item`] is one value
//! read from a slot, and [`NewObj`] builds an object by its descriptor's
//! layout, checking each reference it stores against the field's static
//! type.
//!
//! # The convention
//!
//! A native function is one [`NativeEntry`]:
//!
//! ```text
//! unsafe extern "C" fn(cx: *mut NativeCx, args: *const Word, nargs: usize,
//!                      out: *mut Word, nout: usize) -> RawStatus
//! ```
//!
//! Code that may not use `unsafe` never writes one: it implements
//! [`Native`] (a signature and a safe body) and takes the entry from
//! [`entry`]. That is how the standard library writes its natives.
//!
//! - **Arguments and results are slots.** Each parameter occupies its
//!   [`crate::layout::Slot::words`] consecutive words of `args`: one for a
//!   one-word scalar or a reference, two (low, high) for a `decimal` or a
//!   generated `id`, plus a presence word (`1` or `0`) for a nullable
//!   scalar; `null` of a reference is the null pointer. The result is one
//!   slot in `out`, or nothing for `void` and `never` ([`ResultShape`]).
//!   The interpreter passes its frame's registers directly; the native
//!   tier passes the same words.
//! - **Counts.** Reference arguments are borrowed for the call
//!   ([`Pass::Borrow`]) unless a parameter is moved ([`Pass::Move`], for
//!   the receiver of an updating method). A reference result transfers one
//!   count to the caller. A native keeps a borrowed argument by retaining
//!   it ([`Args::own`]); every count it handles is an [`Owned`], so a
//!   native needs no `unsafe` to build, store, return or throw values. A
//!   moved count is one the caller owns, and no borrowed argument lives
//!   through it alone ([`NativeEntry`], "Moved arguments").
//! - **Static result type.** The caller gives each call its result type,
//!   with generic parameters resolved ([`NativeCx::invoke`],
//!   [`NativeCx::result_type`]). A generic native allocates its result by
//!   it, and [`Results::put`] checks a reference result against it.
//! - **Three outcomes**, returned as a [`RawStatus`] word that the caller
//!   checks (a word that is none of them is the fault `internal`).
//!   [`Status::Done`]: the result is written.
//!   [`Status::Failed`]: the context holds a [`Failure`], an error value, a
//!   fault (§9.3) or a signal the native observed (§11.5).
//!   [`Status::Waiting`]: the context holds a [`NativeFuture`] bounded by
//!   the region's lifetime; the task awaits it and applies its
//!   [`Completion`], which is the typed result, a failure, or a last step
//!   run with a context when the task resumes. A native that does not wait
//!   never allocates a future.
//! - **One way back.** A native calls a function value through
//!   [`NativeCx::call_fn`], with typed arguments checked against the
//!   function's type, or through [`NativeCx::call`] with raw words; both
//!   follow the same convention in the other direction ([`Host::call`]).
//!   A closure of another image's table is refused before anything is
//!   read from its descriptor. [`NativeCx::call_native`] runs a [`Native`]
//!   directly with typed arguments, without `unsafe`.
//!
//! The callee's side is [`run_native`], which checks `nargs` and `nout`
//! against a [`NativeSig`] before touching a word (a mismatch is the fault
//! `internal`, never undefined behaviour: the counts are checked, not
//! trusted; [`Args::new`] and [`Results::new`], for code that holds words
//! itself, panic on a mismatch instead), builds checked [`Args`] and
//! [`Results`] from the raw words, turns a panic into the fault
//! `internal`, and checks that the status agrees with what the native
//! left. The caller's side is [`NativeCx::invoke`] and
//! [`NativeCx::complete`].
//!
//! ## Generic natives
//!
//! A native of a generic function is one entry for every type it is used
//! with. Its signature names a type argument ([`TypeArg`]) where a slot
//! would stand ([`Param::of`], [`ResultShape::Arg`]), and a call brings the
//! types ([`CallTypes`], [`NativeCx::invoke_with`]). [`NativeSig::resolve`]
//! turns the two into plain slots. The callee calls it, and so does every
//! caller and whoever checks an image's calls; no second code does it. A
//! type argument `void` or `never` takes no word. A native reads such an
//! argument as a [`Value`] ([`Args::value`]) and puts one
//! ([`Results::put_value`]), so it needs neither `unsafe` nor a case for
//! each type. Its types are borrowed for the call ([`NativeCx::type_args`]);
//! a call that waited sees them again when it goes on
//! ([`NativeCx::resume`]).
//!
//! ## From a declaration to a signature
//!
//! A signature manifest describes a parameter by what it is for: a value, a
//! block, the receiver, a job and its arguments. [`ParamForm`] and
//! [`ResultForm`] are those forms, and state for each the parameter and the
//! result it becomes. [`check_forms`] compares a declaration with the
//! signature that a native was written with, and says which part differs.
//!
//! ## Updating calls
//!
//! A method that updates its receiver (Annex B.1) takes it as a moved count
//! and gives it back changed. A signature says so by its result:
//! [`ResultShape::Receiver`], or [`ResultShape::ReceiverAnd`] with the
//! call's value. [`Results::put_updated`] writes both and [`take_updated`]
//! takes them apart; nothing else knows how they lie in the words, which is
//! the receiver's word and then the value's slot. Waiting in a call with a
//! value is the fault `internal`. How a caller keeps the old value for the
//! case of a failure is in the contract of [`NativeEntry`].
//!
//! ## Registration
//!
//! A crate states its natives and its opaque types as two `static` slices of
//! [`NativeFn`] and [`OpaqueType`], in safe code. The record of an opaque
//! type carries the hooks of its owner ([`crate::desc::OwnerHooks`]).
//!
//! # Objects of one owner
//!
//! [`NewBody`] makes the object of a type whose body its own module defines:
//! references, then bytes. [`Val::body_slot`] and [`Val::body_bytes`] read
//! it. [`StrBuilder`] builds a string in its own object.
//! [`NativeCx::write_owned`] writes a value whose form only its owner knows
//! to an [`Output`], also where that waits.
//!
//! # What a turn carries
//!
//! [`HeldEffects`] is what a turn holds back until its transaction ends, and
//! the marks of its savepoints. [`NativeCx::service`] finds anything else
//! that a host carries, by its Rust type. A host that carries neither needs
//! to know of neither: the methods of [`Host`] are provided.
//!
//! ## Cost
//!
//! `benches/convention.rs` measures `fn add(a: int, b: int) -> int` called
//! through [`NativeCx::invoke`]. On the development machine (shared and
//! loaded, so indicative only), with the workspace's release profile: an
//! entry that reads and writes its words itself takes about 5 ns per call;
//! wrapped in [`run_native`] with the typed accessors ([`Args::int`],
//! [`Results::put_int`]), about 17 ns. T-VM-03's bench of a native call
//! includes its own binding glue and is measured there.
//! [`NativeCx::call_fn`] of a `(int) -> int` on the test host takes about
//! 50 ns; the interpreter's host is T-VM-03's.
//!
//! A native whose signature is constant and names no type argument pays
//! nothing for the others: [`run_native`] compiles to the plain path alone.
//! One that names a type argument, or updates its receiver, resolves its
//! signature in each call, without allocating for up to eight parameters:
//! about 60 ns for an updating call of one argument and a value
//! (`benches/abi9_update.rs`).
//!
//! ## Alternatives rejected
//!
//! - **One record for the two results of an updating call**, allocated by
//!   the native and freed by its caller: measured at 1.2 times the two slots
//!   (`benches/abi9_update.rs`), and every such method would need a record
//!   type in the image.
//! - **The updated receiver written back through a pointer**: it would
//!   alias the caller's frame, and a call that fails half way would have to
//!   say what the place holds.
//! - **An updating call with a value that may wait**: its receiver would be
//!   out of the caller's hands for the length of a wait, and no method of
//!   Annex B.1 that yields a value calls a function. `sort_by`, which does,
//!   yields none.
//! - **A Rust-ABI function per signature**: the native tier needs a stable
//!   ABI, and one shape lets the interpreter and the native tier share the
//!   binding table (plan ch. 4.6). Words in memory cost a store per
//!   argument (see "Cost" above).
//! - **Returning a Rust enum**: not FFI-safe. The status is a `u32`; the
//!   payloads travel in the context.
//! - **A `'static` or `Send` future**: a future holds region values and
//!   runs on its task's worker, so it is bounded by `'r` and not `Send`.
//! - **A future that writes the caller's frame**: it would alias the
//!   interpreter's frame across suspension. A future yields words, or a
//!   last step that runs with a context once the task resumes.
//! - **A counting `Val`**: a `Copy` value that also owned a count would
//!   let safe code give one count away twice. Counts are [`Owned`], which
//!   is not `Copy`. Its `Drop`, which gives the count back, is T-RT-02's
//!   ([`crate::rc`]), because releasing needs the region allocator
//!   ([`Owned`], "Dropping").
//! - **A macro that writes each entry, or entries written by hand in the
//!   standard library**: either puts `unsafe` in `ryo-std`, which forbids
//!   it. A trait with a generic trampoline ([`Native`], [`entry`]) keeps
//!   the one `unsafe` block in `ryo-rt`.
//! - **The status as a `#[repr(u32)]` enum across `extern "C"`**: a word
//!   outside its three values, from generated code, would be undefined
//!   behaviour on the Rust side. The boundary carries a `u32`
//!   ([`RawStatus`]) that the caller checks; Rust code keeps the enum.
//! - **`unsafe` setters that trust the caller's types**: the standard
//!   library's natives may not use `unsafe` (only `ryo-rt`, `ryo-vm`,
//!   `ryo-jit` and `ryo-http` may: `cargo xtask unsafe-audit`), and compiled
//!   code trusts the layouts that static types give. Setters and results
//!   check the object's descriptor against the static type instead
//!   ([`crate::desc::DescTable::accepts`]): a comparison of two type
//!   classes computed when the table is built, O(1) and allocation-free.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod append;
mod body;
mod callee;
mod effects;
mod forms;
mod native;
mod output;
mod record;
mod sig;
pub mod testing;
mod val;
mod write;

pub use append::StrBuilder;
pub use body::NewBody;
pub use callee::Callee;
pub use effects::{
    Due, Effect, EffectPoint, HeldEffects, HeldFuture, HeldStep, Mark, Message, PlainEffects,
    Recorded, take_collected,
};
pub use forms::{FormError, FormType, ParamForm, ResultForm, check_forms};
pub(crate) use native::caught_as;
pub use native::{
    Args, CallArg, Called, CalledUpdating, Channel, Completion, Failure, Fault, FaultKind, Finish,
    Host, Moved, Native, NativeCx, NativeEntry, NativeFuture, Outcome, PendingCall, RawStatus,
    Results, Resumed, SignalKind, Status, Updated, Value, entry, run_native, take_updated,
};
pub use output::{Output, PendingWrite, WriteNext, WriteStep};
pub use record::{NativeFn, OpaqueType};
pub use sig::{
    CallTypes, MAX_PARAMS, MAX_RESULT_WORDS, NativeSig, Param, Pass, ResolvedSig, ResultShape,
    SigError, TypeArg, ValueOf,
};
pub use val::{Item, Owned, Val};
pub use write::{NewObj, WriteError};
