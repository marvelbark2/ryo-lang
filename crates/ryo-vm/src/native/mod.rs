//! Owned by T-VM-03 (Function values and native binding).
//!
//! The natives of an image, and the calls of them.
//!
//! # Linking
//!
//! An image names each native that it calls by a symbol and says what it takes
//! and gives ([`NativeDecl`](ryo_ir::lir::abi::NativeDecl)). Whoever has the
//! code states the same in a [`Record`]. [`Natives::link`] brings the two
//! together, once for each image, and refuses what does not fit. What does
//! not change from call to call is worked out there: a call finds it by the
//! number of the native.
//!
//! Linking compares the slot of every parameter and of the result, in every
//! build. A native reads its argument words by its own signature, and the
//! interpreter writes them by that of the image: an `int` read as a reference
//! would be an address that the program chose.
//!
//! # Calling
//!
//! The interpreter calls [`run`] for `call_native` and `call_native_wait`, and
//! once more for each wait of such a call that has ended.
//!
//! A native that is not marked as one that waits may do so all the same while
//! a function value that it has called waits. If it waits on its own, the
//! compiler has not been told, and the direct form of a call is wrong for it. A
//! debug build stops there (D-47(5)): see [`run`].
//!
//! What a native that calls function values owes beside that is in
//! [`Callee`](ryo_rt::abi::Callee).
//!
//! # Alternatives rejected
//!
//! - **To look a symbol up at its first call**: a native that is missing would
//!   show when a request needs it, and not when the program starts.
//! - **To leave the slots to a test over all natives**: the image can come from
//!   a file, and what is at stake is the memory of the process.
//! - **To take `waits` from the image alone**: nothing would then show that
//!   image and library disagree.

mod declared;

use core::cell::Cell;
use core::fmt;
use std::collections::HashMap;
use std::collections::hash_map::Entry;

use ryo_ir::image::Image;
use ryo_ir::lir::abi::CallTypes;
use ryo_ir::lir::id::{NativeId, TypeId};
use ryo_ir::lir::ty;
use ryo_rt::abi::{
    CallTypes as Types, Completion, Failure, Fault, FaultKind, FormError, NativeCx, NativeEntry,
    NativeFn, Outcome, ResultShape, SignalKind,
};
use ryo_rt::desc::{DescId, Ret, TyRef};
use ryo_rt::layout::Word;

/// A native as an image can be linked with it: its code and signature, and
/// whether the library says that it may wait on its own.
///
/// The second is not in [`NativeFn`], because a crate that writes natives does
/// not decide it. Whoever puts the table together takes it from the entry of
/// the library (D-47(5)).
#[derive(Clone, Copy, Debug)]
pub struct Record {
    native: NativeFn,
    waits: bool,
}

impl Record {
    /// The record of `native`, whose entry has the mark `waits` or not.
    pub const fn new(native: NativeFn, waits: bool) -> Record {
        Record { native, waits }
    }

    /// The symbol by which an image names it.
    pub const fn symbol(&self) -> &'static str {
        self.native.symbol()
    }

    /// Its code and its signature.
    pub const fn native(&self) -> &NativeFn {
        &self.native
    }

    /// Whether it may wait on its own.
    pub const fn waits(&self) -> bool {
        self.waits
    }
}

/// Why an image cannot be linked with a table of records.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LinkError {
    /// The image calls a native that no record has.
    Missing {
        /// The symbol.
        symbol: Box<str>,
    },
    /// Two records have one symbol, whether the image calls it or not.
    Twice {
        /// The symbol.
        symbol: Box<str>,
    },
    /// The parameters or the result of the record are not those that the image
    /// says: their number, the way one is passed, a type argument, a slot.
    Forms {
        /// The symbol.
        symbol: Box<str>,
        /// The first difference.
        error: FormError,
    },
    /// The image says that the native may wait on its own, and the record says
    /// that it does not.
    ///
    /// The other way round is no error (D-71(1)). Of some natives the value
    /// decides that they are given, and a direct function can call one only
    /// where the image says that it does not wait. An image that calls it in
    /// both ways has it twice. If a call in the direct form waits all the same,
    /// that is the fault `internal`.
    Waits {
        /// The symbol.
        symbol: Box<str>,
    },
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LinkError::Missing { symbol } => write!(f, "there is no native `{symbol}`"),
            LinkError::Twice { symbol } => write!(f, "there are two natives `{symbol}`"),
            LinkError::Forms { symbol, error } => write!(f, "the native `{symbol}`: {error}"),
            LinkError::Waits { symbol } => write!(
                f,
                "the native `{symbol}` may wait by the program, and not by the library"
            ),
        }
    }
}

impl std::error::Error for LinkError {}

/// The natives of one image, by their numbers. All workers share it.
///
/// The one of [`Natives::default`] is that of an image without natives; a call
/// through it ends with the fault `internal`.
#[derive(Debug, Default)]
pub struct Natives {
    all: Box<[Linked]>,
}

/// What a call needs of a native. Its signature fits what the image says of
/// it: [`Natives::link`] alone makes one.
#[derive(Debug)]
struct Linked {
    entry: NativeEntry,
    /// As the native states it, type arguments unresolved.
    result: ResultShape,
    waits: bool,
    symbol: &'static str,
}

impl Natives {
    /// Finds each native of `image` among `records` by its symbol, and holds
    /// the record against what the image says of it.
    ///
    /// Everything that is wrong is given back, in the order of the natives in
    /// the image, records of one symbol first. The list is never empty. Of a
    /// symbol with two records nothing else is said, since neither is the one
    /// that was meant.
    ///
    /// ```no_run
    /// use ryo_ir::image::ImageBuilder;
    /// use ryo_vm::native::{Natives, Record};
    ///
    /// // The natives of `std.turns`, as the library marks them.
    /// let records: Vec<Record> = ryo_rt::atom::natives::FUNCTIONS
    ///     .iter()
    ///     .map(|f| Record::new(*f, f.symbol() == "std_turns_sleep"))
    ///     .collect();
    /// let image = ImageBuilder::new([0; 32]).finish().unwrap();
    /// assert!(Natives::link(&image, &[&records]).is_ok());
    /// ```
    pub fn link(image: &Image, records: &[&[Record]]) -> Result<Natives, Vec<LinkError>> {
        let mut errors = Vec::new();
        // None for a symbol that is there twice.
        let mut by_symbol: HashMap<&str, Option<&Record>> = HashMap::new();
        for record in records.iter().copied().flatten() {
            match by_symbol.entry(record.symbol()) {
                Entry::Vacant(place) => {
                    place.insert(Some(record));
                }
                Entry::Occupied(mut place) => {
                    if place.insert(None).is_some() {
                        let symbol = record.symbol().into();
                        errors.push(LinkError::Twice { symbol });
                    }
                }
            }
        }
        let mut all = Vec::with_capacity(image.natives().len());
        for decl in image.natives() {
            let symbol = || decl.symbol.clone();
            let record = match by_symbol.get(&*decl.symbol) {
                Some(Some(record)) => record,
                Some(None) => continue,
                None => {
                    errors.push(LinkError::Missing { symbol: symbol() });
                    continue;
                }
            };
            let sig = record.native().sig();
            if let Err(error) = declared::fits(image.types(), decl, sig) {
                let symbol = symbol();
                errors.push(LinkError::Forms { symbol, error });
            }
            if decl.waits && !record.waits() {
                errors.push(LinkError::Waits { symbol: symbol() });
            }
            all.push(Linked {
                entry: record.native().entry(),
                result: sig.result,
                waits: record.waits(),
                symbol: record.symbol(),
            });
        }
        if errors.is_empty() {
            Ok(Natives { all: all.into() })
        } else {
            Err(errors)
        }
    }

    /// The number of natives.
    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// Whether the image calls no native.
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
}

/// Which part of a call [`run`] does.
#[derive(Debug)]
pub enum Step<'a, 'r> {
    /// It begins.
    Start {
        /// The words of the arguments, one after the other.
        args: &'a [Word],
    },
    /// It goes on after a wait, with what its future yielded.
    Finish(Completion<'r>),
}

/// Calls a native, or ends a call of it that has waited. `out` receives the
/// words of the instruction's results, one after the other, an updated
/// receiver first; a reference among them carries one count.
///
/// `natives` are those of `image`. A number that they do not have is the fault
/// `internal`; nothing says then which arguments were moved, and their counts
/// stay until the region ends.
///
/// # Panics
///
/// In a debug build,
///
/// - if a native without the mark `waits` waits although no function value that
///   it has called in this step does. That a call in the direct form does not
///   wait, whatever the marks, is checked by the interpreter, which knows the
///   form, and in every build;
/// - if a native ends well although a function value that it has called in this
///   step has failed with a signal, and the task still unwinds. No code handles
///   a signal (§11.5(3)). The exception is a `Retry`, after which a native may
///   run a block again: only a task that still unwinds by the `Retry` itself
///   has not got past it. One that unwinds by another signal, as deferred code
///   does after a cancellation, goes on with that when the native has ended.
///
/// On a task that is the fault `internal`. The frames that have led to the call
/// are not unwound then: their counts stay until the region ends.
///
/// Both go by what the back end is told, and one case escapes them: the call of
/// a function value waits, and the native lets go of it for a future of its own.
///
/// # Safety
///
/// `args` are words of the types of the native's parameters in this call,
/// and `out` has the words of its results. A borrowed argument stays alive
/// until the call has ended, its waits included. The count of a moved one
/// goes with it, whatever the outcome. A [`Step::Finish`] is for the call
/// with the same `native` and `types` that gave [`Outcome::Waiting`].
pub unsafe fn run<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &Image,
    natives: &Natives,
    native: NativeId,
    types: CallTypes<'_>,
    step: Step<'_, 'r>,
    out: &mut [Word],
) -> Outcome<'r> {
    let Some(linked) = natives.all.get(native.index()) else {
        return Outcome::Failed(Failure::Fault(not_linked(image, native)));
    };
    let before = CHECKED.then(|| (CODE_WAITS.get(), CODE_SIGNALS.get()));
    let outcome = if types.type_args.is_empty() && types.value.is_none() {
        let result = types.result.map(desc);
        match step {
            // SAFETY: every `NativeFn` has an entry that follows the
            // convention with the signature that it states. That is the one of
            // the image, by `Natives::link`, and so the caller vouches for the
            // words.
            Step::Start { args } => unsafe { cx.invoke(linked.entry, args, out, result) },
            Step::Finish(completion) => cx.complete(completion, linked.result, result, out),
        }
    } else {
        // SAFETY: the caller's obligations; the native is that of `native`.
        unsafe { run_typed(cx, linked, types, step, out) }
    };
    if let Some((waits, signals)) = before {
        match outcome {
            Outcome::Waiting(_) => assert!(
                linked.waits || CODE_WAITS.get() != waits,
                "the native `{}` waits by itself, and its record has no mark `waits`",
                linked.symbol
            ),
            Outcome::Done => assert!(
                !signals.are_swallowed(cx),
                "the native `{}` ends well after a signal",
                linked.symbol
            ),
            Outcome::Failed(_) => {}
        }
    }
    outcome
}

/// [`run`] for a call with type arguments, or with an updated receiver.
///
/// # Safety
///
/// As [`run`], where `linked` is the native.
#[inline(never)]
unsafe fn run_typed<'r>(
    cx: &mut NativeCx<'_, 'r>,
    linked: &Linked,
    types: CallTypes<'_>,
    step: Step<'_, 'r>,
    out: &mut [Word],
) -> Outcome<'r> {
    // Few functions have more than two type parameters.
    let mut few = [Ret::Void; 4];
    let many: Vec<Ret>;
    let type_args = match few.get_mut(..types.type_args.len()) {
        Some(places) => {
            for (place, r) in places.iter_mut().zip(types.type_args.iter()) {
                *place = ret(r);
            }
            &*places
        }
        None => {
            many = types.type_args.iter().map(ret).collect();
            &many
        }
    };
    let given = Types::new(type_args);
    let given = match (types.result, types.value) {
        (Some(receiver), Some(value)) => given.updating(desc(receiver), ret(value)),
        (Some(result), None) => given.with_result(desc(result)),
        (None, _) => given,
    };
    match step {
        // SAFETY: as in `run`.
        Step::Start { args } => unsafe { cx.invoke_with(linked.entry, args, out, given) },
        Step::Finish(completion) => cx.complete_with(completion, linked.result, given, out),
    }
}

#[cold]
fn not_linked(image: &Image, native: NativeId) -> Fault {
    let what = match image.natives().get(native.index()) {
        Some(decl) => format!(
            "the program was not linked with its native `{}`",
            decl.symbol
        ),
        None => format!("the program has no native {}", native.0),
    };
    Fault::new(FaultKind::Internal, what)
}

/// The descriptor of a type: a program's table has them under the same
/// numbers.
fn desc(t: TypeId) -> DescId {
    DescId(t.0)
}

fn ret(r: ty::Ret) -> Ret {
    match r {
        ty::Ret::Void => Ret::Void,
        ty::Ret::Never => Ret::Never,
        ty::Ret::Value(t) => Ret::Value(TyRef {
            desc: desc(t.ty),
            nullable: t.nullable,
        }),
    }
}

/// What a debug build only needs.
const CHECKED: bool = cfg!(debug_assertions);

std::thread_local! {
    /// How often [`code_waits`] was called.
    static CODE_WAITS: Cell<u64> = const { Cell::new(0) };
    /// What [`code_signals`] was told.
    static CODE_SIGNALS: Cell<Signals> = const { Cell::new(Signals { retries: 0, others: 0 }) };
}

/// How many signals there were at instructions of this thread's tasks.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Signals {
    /// Each a `Retry`, which a native can handle.
    retries: u64,
    /// The others, which nobody can.
    others: u64,
}

impl Signals {
    /// Whether a native that ends well now, and began its step at this count,
    /// has kept a signal to itself.
    fn are_swallowed(self, cx: &NativeCx<'_, '_>) -> bool {
        let now = CODE_SIGNALS.get();
        match cx.task().and_then(|task| task.signals().unwinding()) {
            None => false,
            Some(SignalKind::Retry) => now != self,
            Some(_) => now.others != self.others,
        }
    }
}

/// Ryo code of this thread's task waits: what a debug build compares when a
/// native waits. The back end calls it for each wait of an instruction and for
/// each yield.
#[inline]
pub(crate) fn code_waits() {
    // A count and not a flag: one step of a native can go on with a callback
    // that has waited and find the next one waiting.
    if CHECKED {
        CODE_WAITS.set(CODE_WAITS.get().wrapping_add(1));
    }
}

/// Counts a signal at an instruction of this thread's task, which a debug build
/// compares when a native ends well. The back end calls it.
#[cold]
pub(crate) fn code_signals(kind: SignalKind) {
    if CHECKED {
        let mut signals = CODE_SIGNALS.get();
        let count = match kind {
            SignalKind::Retry => &mut signals.retries,
            SignalKind::Cancel | SignalKind::Deadline => &mut signals.others,
        };
        *count = count.wrapping_add(1);
        CODE_SIGNALS.set(signals);
    }
}
