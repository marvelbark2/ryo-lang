//! Values in Rust and the native calling convention (T-RT-01 contract).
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
//! ## Cost
//!
//! `benches/convention.rs` measures `fn add(a: int, b: int) -> int` called
//! through [`NativeCx::invoke`]. On the development machine (shared and
//! loaded, so indicative only), with the workspace's release profile: an
//! entry that reads and writes its words itself, about 1 to 2 ns per call;
//! wrapped in [`run_native`] with the typed accessors ([`Args::int`],
//! [`Results::put_int`]), about 3 ns. T-VM-03's bench (12 ns per native
//! call) includes its own binding glue and is measured there.
//! [`NativeCx::call_fn`] of a `(int) -> int` on the test host takes about
//! 50 ns; the interpreter's host is T-VM-03's.
//!
//! ## Alternatives rejected
//!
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
//!   is not `Copy`. Its `Drop`, which gives the count back, is T-RT-02's,
//!   because releasing needs the region allocator; until T-RT-02 lands a
//!   dropped `Owned` keeps its object to the end of its region, and no
//!   consumer may rely on that ([`Owned`], "Dropping").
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

mod native;
pub mod testing;
mod val;
mod write;

pub use native::{
    Args, CallArg, Called, Channel, Completion, Failure, Fault, FaultKind, Finish, Host,
    MAX_PARAMS, MAX_RESULT_WORDS, Native, NativeCx, NativeEntry, NativeFuture, NativeSig, Outcome,
    Param, Pass, PendingCall, RawStatus, ResultShape, Results, Resumed, SignalKind, Status, Value,
    entry, run_native,
};
pub use val::{Item, Owned, Val};
pub use write::{NewObj, WriteError};
