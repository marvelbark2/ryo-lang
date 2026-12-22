//! Signatures of native functions, and the one place that turns a generic
//! signature into plain slots.
//!
//! # Why a signature can leave a slot open
//!
//! A native function is one entry however many types it is used with
//! (`with_retry<T>(f: () -> T) -> T` is one piece of Rust). The words of a
//! `T` differ, though: `void` has none, an `int` one and a `decimal` two,
//! and a scalar that can be null needs a presence word besides. So a [`Param`] and a
//! [`ResultShape`] can name a **type argument** ([`TypeArg`]) in place of a
//! slot, and each call brings the types ([`CallTypes`]).
//! [`NativeSig::resolve`] combines the two into a [`ResolvedSig`], whose
//! parameters and result are plain again. [`super::run_native`] goes
//! through it on the callee's side, and each caller on its own, so the two
//! cannot disagree about where a word lies.
//!
//! # Alternatives rejected
//!
//! - **One entry for each instance** (`first::<int>`, `first::<decimal>`):
//!   the standard library is compiled before the program that picks the
//!   types is known.
//! - **Boxing every `T` into a reference slot**: an allocation for each
//!   scalar that passes through a generic function, and a second
//!   representation of `int` that every reader would have to know.
//! - **The widest slot for every `T`** (three words and a tag): the caller's
//!   registers would have to be widened and narrowed around each call, and
//!   the native tier could not pass a frame's words as they are.
//! - **A word count that guesses for an unresolved signature**: a wrong
//!   count is read as a wrong offset later. The counts of an unresolved
//!   generic signature panic, and the paths that must not panic ask
//!   [`NativeSig::is_generic`] or resolve first.
//! - **A flag "generic" computed by [`NativeSig::new`]**: the fields of a
//!   signature are public and can be assigned later, and a stale flag would
//!   let a generic parameter be read by its stand-in slot. The parameters
//!   are asked in the pass that counts their words, which the compiler
//!   folds away for the constant signature of a [`super::Native`].

use core::fmt;

use smallvec::SmallVec;

use super::native::{Fault, FaultKind};
use crate::desc::{DescId, DescTable, Ret, TyRef};
use crate::layout::Slot;

/// How a reference argument is passed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pass {
    /// Borrowed for the call: the callee retains what it keeps
    /// ([`super::Args::own`]). The default.
    Borrow,
    /// Moved: the callee receives one count ([`super::Args::take`]). Meant
    /// for the receiver of an updating method (Annex B.1), so that a value
    /// held once can be changed in place without a count increment. The
    /// count is one the caller owns, and no borrowed argument lives through
    /// it alone ([`super::NativeEntry`], "Moved arguments").
    Move,
}

/// A type argument as a signature names it: number `index` of the call's
/// type arguments, in the order the function declares its type parameters
/// (`T` is 0 in `fn f<T, U>`), or the nullable form of that type (`T?`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TypeArg {
    index: u8,
    nullable: bool,
}

impl TypeArg {
    /// Type argument `index` itself (`T`).
    #[inline]
    pub const fn new(index: u8) -> TypeArg {
        TypeArg {
            index,
            nullable: false,
        }
    }

    /// The nullable form of type argument `index` (`T?`). Where the
    /// argument is nullable already, this is the argument (§5.2(2)).
    #[inline]
    pub const fn nullable(index: u8) -> TypeArg {
        TypeArg {
            index,
            nullable: true,
        }
    }

    /// Which type argument, from 0.
    #[inline]
    pub const fn index(self) -> usize {
        self.index as usize
    }

    /// Whether its nullable form is meant.
    #[inline]
    pub const fn is_nullable(self) -> bool {
        self.nullable
    }

    /// The type it stands for in a call with the type arguments `args`:
    /// `void`, `never`, or a type of `descs`.
    pub fn resolve(self, args: &[Ret], descs: &DescTable) -> Result<Ret, SigError> {
        let index = self.index();
        match args.get(index) {
            None => Err(SigError::MissingTypeArg {
                index,
                given: args.len(),
            }),
            Some(Ret::Void | Ret::Never) if self.nullable => Err(SigError::NoNullable { index }),
            Some(&r @ (Ret::Void | Ret::Never)) => Ok(r),
            Some(&Ret::Value(t)) => {
                if descs.get(t.desc).is_none() {
                    return Err(SigError::UnknownType {
                        index,
                        desc: t.desc,
                    });
                }
                Ok(Ret::Value(TyRef {
                    desc: t.desc,
                    nullable: t.nullable || self.nullable,
                }))
            }
        }
    }
}

impl fmt::Display for TypeArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let form = if self.nullable {
            "the nullable form of "
        } else {
            ""
        };
        write!(f, "{form}type argument {}", self.index)
    }
}

/// Where a parameter's slot comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Source {
    /// The parameter says it.
    Slot,
    /// A type argument of the call says it.
    Arg(TypeArg),
    /// Resolved, and there is none: the type argument is `void` or `never`,
    /// so the parameter takes no word and holds no value.
    Nothing,
}

/// One parameter of a native function: a slot ([`Param::new`],
/// [`Param::moved`]) or a type argument ([`Param::of`],
/// [`Param::moved_of`]). `#[non_exhaustive]`, so a later field is an
/// addition.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct Param {
    /// Its slot. For a parameter of a type argument this is
    /// [`Slot::NULLABLE_REF`], a stand-in that says nothing about the
    /// argument: ask [`Param::type_arg`] first, or resolve the signature.
    pub slot: Slot,
    /// How a reference is passed (ignored for scalars).
    pub pass: Pass,
    source: Source,
}

impl Param {
    /// A parameter passed by [`Pass::Borrow`].
    #[inline]
    pub const fn new(slot: Slot) -> Param {
        Param {
            slot,
            pass: Pass::Borrow,
            source: Source::Slot,
        }
    }

    /// A parameter passed by [`Pass::Move`].
    #[inline]
    pub const fn moved(slot: Slot) -> Param {
        Param {
            slot,
            pass: Pass::Move,
            source: Source::Slot,
        }
    }

    /// A parameter whose type is a type argument, passed by
    /// [`Pass::Borrow`].
    #[inline]
    pub const fn of(arg: TypeArg) -> Param {
        Param {
            slot: Slot::NULLABLE_REF,
            pass: Pass::Borrow,
            source: Source::Arg(arg),
        }
    }

    /// A parameter whose type is a type argument, passed by [`Pass::Move`]:
    /// it carries a count only where the argument is a reference.
    #[inline]
    pub const fn moved_of(arg: TypeArg) -> Param {
        Param {
            slot: Slot::NULLABLE_REF,
            pass: Pass::Move,
            source: Source::Arg(arg),
        }
    }

    /// The type argument that gives its slot, or `None` for a parameter
    /// whose slot is [`Param::slot`] (and for every parameter of a
    /// [`ResolvedSig`]).
    #[inline]
    pub const fn type_arg(self) -> Option<TypeArg> {
        match self.source {
            Source::Arg(a) => Some(a),
            Source::Slot | Source::Nothing => None,
        }
    }

    /// Whether it holds a value: `false` only for a resolved parameter
    /// whose type argument is `void` or `never`, which takes no word.
    #[inline]
    pub const fn has_value(self) -> bool {
        !matches!(self.source, Source::Nothing)
    }

    /// Its words, once resolved; for a parameter that names a type argument
    /// a number that means nothing. No panic and one branch, so that a loop
    /// over a constant signature folds.
    #[inline]
    pub(crate) const fn words(self) -> u32 {
        if self.has_value() {
            self.slot.words()
        } else {
            0
        }
    }

    /// Whether it is a moved reference, which carries a count.
    #[inline]
    pub(crate) fn moves_ref(self) -> bool {
        self.pass == Pass::Move && self.has_value() && self.slot.storage().is_ref()
    }

    fn resolve(self, args: &[Ret], descs: &DescTable) -> Result<Param, SigError> {
        let Source::Arg(a) = self.source else {
            return Ok(self);
        };
        Ok(match a.resolve(args, descs)? {
            Ret::Void | Ret::Never => Param {
                slot: Slot::NULLABLE_REF,
                pass: self.pass,
                source: Source::Nothing,
            },
            Ret::Value(t) => Param {
                slot: descs[t.desc].slot(t.nullable),
                pass: self.pass,
                source: Source::Slot,
            },
        })
    }
}

/// The panic of a word count asked of an unresolved generic signature.
#[cold]
#[inline(never)]
fn unresolved() -> ! {
    panic!("a signature that names a type argument has no word counts before it is resolved")
}

/// The type of a value beside an updated receiver
/// ([`ResultShape::ReceiverAnd`]): a slot, or a type argument.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ValueOf {
    /// A value of this slot.
    Slot(Slot),
    /// A value of this type argument.
    Arg(TypeArg),
}

/// What a call yields, as words.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultShape {
    /// `void`: no words.
    Void,
    /// `never`: no words, and the call never finishes with
    /// [`super::Status::Done`].
    Never,
    /// A value of this slot.
    Value(Slot),
    /// A value of this type argument. Resolved, it is one of the three
    /// above.
    Arg(TypeArg),
    /// The updated receiver of a call that yields `void` (`xs.push(x)`,
    /// Annex B.1): one reference, never null.
    Receiver,
    /// The updated receiver of a call that yields a value, and that value
    /// (`xs.pop()`). The call never waits ([`super::run_native`]).
    /// Resolved, its value is a slot; a value of a type argument that is
    /// `void` leaves [`ResultShape::Receiver`], and one that is `never`
    /// leaves [`ResultShape::Never`].
    ReceiverAnd(ValueOf),
}

impl ResultShape {
    /// The number of result words.
    ///
    /// # Panics
    ///
    /// If the shape names a type argument: resolve the signature first
    /// ([`NativeSig::resolve`]).
    #[inline]
    pub const fn words(self) -> u32 {
        match self.plain_words() {
            Some(n) => n,
            None => panic!("a result of a type argument has no word count before it is resolved"),
        }
    }

    /// Its words, or `None` while a type argument gives them.
    #[inline]
    pub(crate) const fn plain_words(self) -> Option<u32> {
        match self {
            ResultShape::Void | ResultShape::Never => Some(0),
            ResultShape::Value(s) => Some(s.words()),
            ResultShape::Receiver => Some(1),
            ResultShape::ReceiverAnd(ValueOf::Slot(s)) => Some(1 + s.words()),
            ResultShape::Arg(_) | ResultShape::ReceiverAnd(ValueOf::Arg(_)) => None,
        }
    }

    /// The type argument it names, if any.
    #[inline]
    pub const fn type_arg(self) -> Option<TypeArg> {
        match self {
            ResultShape::Arg(a) | ResultShape::ReceiverAnd(ValueOf::Arg(a)) => Some(a),
            _ => None,
        }
    }

    /// Whether it carries an updated receiver.
    #[inline]
    pub const fn has_receiver(self) -> bool {
        matches!(self, ResultShape::Receiver | ResultShape::ReceiverAnd(_))
    }
}

/// The most words one value occupies (a nullable two-word scalar).
pub(crate) const MAX_VALUE_WORDS: usize = 3;

/// The most words one result occupies: an updated receiver and a nullable
/// two-word scalar.
pub const MAX_RESULT_WORDS: usize = 1 + MAX_VALUE_WORDS;

/// The most parameters a native function has. It bounds native signatures
/// only: a function value may have the 255 parameters of §1.4, and natives
/// call one through [`super::NativeCx::call_fn`], which has no such limit.
pub const MAX_PARAMS: usize = 64;

// The word offsets of the parameters are kept as `u8`s (`Args`).
const _: () = assert!((MAX_PARAMS - 1) * MAX_VALUE_WORDS <= u8::MAX as usize);

/// The signature of a native function, as words: what the binding table
/// (T-VM-03) checks a bound function against. Made by [`NativeSig::new`],
/// in a `const` where wanted; `#[non_exhaustive]` for the same reason as
/// [`Param`].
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

    /// Whether a parameter or the result names a type argument, so that the
    /// word counts depend on the call.
    pub fn is_generic(&self) -> bool {
        self.result.type_arg().is_some() || self.params.iter().any(|p| p.type_arg().is_some())
    }

    /// The number of argument words.
    ///
    /// # Panics
    ///
    /// If a parameter names a type argument: resolve the signature first
    /// ([`NativeSig::resolve`]). So do the two methods below.
    pub fn arg_words(&self) -> usize {
        self.arg_offset(self.params.len())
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
            .map(|p| {
                if p.type_arg().is_some() {
                    unresolved();
                }
                p.words() as usize
            })
            .sum()
    }

    /// The argument and result words of a signature that needs neither type
    /// arguments nor the types of an updating call, or `None`: one pass, on
    /// the path of every native call.
    #[inline]
    pub(crate) fn plain_counts(&self) -> Option<(usize, usize)> {
        let result = match self.result {
            ResultShape::Void | ResultShape::Never => 0,
            ResultShape::Value(s) => s.words(),
            _ => return None,
        };
        // No early exit: the loop then folds for a constant signature.
        let (mut args, mut open) = (0, false);
        for p in self.params {
            args += p.words();
            open |= p.type_arg().is_some();
        }
        if open {
            None
        } else {
            Some((args as usize, result as usize))
        }
    }

    /// The signature with every type argument replaced by what `type_args`
    /// binds it to: plain slots, from which word counts and offsets follow.
    /// This is the only place that does it. `descs` is the table the type
    /// arguments name.
    ///
    /// The words of a type argument are those of the slot its descriptor
    /// gives; one that is `void` or `never` has none, and as a result it is
    /// [`ResultShape::Void`] or [`ResultShape::Never`]. Nothing is
    /// allocated for a signature whose parameters are plain, or of up to
    /// eight parameters.
    pub fn resolve(
        &self,
        type_args: &[Ret],
        descs: &DescTable,
    ) -> Result<ResolvedSig<'s>, SigError> {
        if self.params.len() > MAX_PARAMS {
            return Err(SigError::TooManyParams {
                given: self.params.len(),
            });
        }
        let params = if self.params.iter().all(|p| p.type_arg().is_none()) {
            Params::Same(self.params)
        } else {
            let mut own = SmallVec::with_capacity(self.params.len());
            for p in self.params {
                own.push(p.resolve(type_args, descs)?);
            }
            Params::Own(own)
        };
        let (result, value) = resolve_result(self.result, type_args, descs)?;
        Ok(ResolvedSig {
            params,
            result,
            value,
            updating: self.result.has_receiver(),
            may_wait: !matches!(self.result, ResultShape::ReceiverAnd(_)),
        })
    }
}

/// A result shape without type arguments, and the type its type argument
/// gave its value (`None` for a shape that names none).
pub(crate) fn resolve_result(
    shape: ResultShape,
    type_args: &[Ret],
    descs: &DescTable,
) -> Result<(ResultShape, Option<Ret>), SigError> {
    let Some(arg) = shape.type_arg() else {
        return Ok((shape, None));
    };
    let ty = arg.resolve(type_args, descs)?;
    let updating = shape.has_receiver();
    let plain = match ty {
        Ret::Never => ResultShape::Never,
        Ret::Void if updating => ResultShape::Receiver,
        Ret::Void => ResultShape::Void,
        Ret::Value(t) => {
            let slot = descs[t.desc].slot(t.nullable);
            if updating {
                ResultShape::ReceiverAnd(ValueOf::Slot(slot))
            } else {
                ResultShape::Value(slot)
            }
        }
    };
    Ok((plain, Some(ty)))
}

/// The parameters of a [`ResolvedSig`]: the signature's own where none
/// names a type argument.
#[derive(Clone)]
enum Params<'s> {
    Same(&'s [Param]),
    Own(SmallVec<[Param; 8]>),
}

/// A [`NativeSig`] whose type arguments are filled in
/// ([`NativeSig::resolve`]): every parameter and the result is a plain
/// slot, or nothing. A call site of the image can keep one.
#[derive(Clone)]
pub struct ResolvedSig<'s> {
    params: Params<'s>,
    result: ResultShape,
    value: Option<Ret>,
    updating: bool,
    may_wait: bool,
}

impl ResolvedSig<'_> {
    /// The plain signature, for all that reads one: word counts, offsets,
    /// [`super::Args`], [`super::Results`].
    pub fn sig(&self) -> NativeSig<'_> {
        NativeSig::new(self.params(), self.result)
    }

    /// The parameters: a slot each, or no value ([`Param::has_value`]).
    pub fn params(&self) -> &[Param] {
        match &self.params {
            Params::Same(p) => p,
            Params::Own(p) => p,
        }
    }

    /// The result: never a type argument.
    pub fn result(&self) -> ResultShape {
        self.result
    }

    /// The static type that a type argument gives the call's value, or
    /// `None` where the signature's result names none.
    pub fn value_type(&self) -> Option<Ret> {
        self.value
    }

    /// Whether the call may wait: every call but one that yields an updated
    /// receiver and a value.
    pub fn may_wait(&self) -> bool {
        self.may_wait
    }

    /// The types a call of this signature goes by, from those its caller
    /// states: a type that a type argument gives is filled in. An error is
    /// the fault `internal` that such a call ends with: the types stated
    /// disagree with the signature or with a type argument, or an updating
    /// call lacks the type of its receiver or of its value. `descs` is the
    /// table the signature was resolved with. The check at image load makes
    /// it once for each call site.
    pub fn types<'t>(
        &self,
        stated: CallTypes<'t>,
        descs: &DescTable,
    ) -> Result<CallTypes<'t>, Fault> {
        stated.agree(self.result, self.value, self.updating, descs)
    }
}

impl fmt::Debug for ResolvedSig<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedSig")
            .field("params", &self.params())
            .field("result", &self.result)
            .field("value", &self.value)
            .field("may_wait", &self.may_wait)
            .finish()
    }
}

/// Why a signature does not resolve against a call's type arguments. A call
/// made so is the fault `internal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum SigError {
    /// The signature names type argument `index`, and the call gives only
    /// `given`.
    MissingTypeArg {
        /// The type argument named.
        index: usize,
        /// How many the call gives.
        given: usize,
    },
    /// The signature names the nullable form of a type argument that is
    /// `void` or `never`, which have none.
    NoNullable {
        /// The type argument.
        index: usize,
    },
    /// The type argument names a descriptor the table does not have.
    UnknownType {
        /// The type argument.
        index: usize,
        /// The descriptor it names.
        desc: DescId,
    },
    /// The signature has more than [`MAX_PARAMS`] parameters.
    TooManyParams {
        /// How many it has.
        given: usize,
    },
}

impl fmt::Display for SigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SigError::MissingTypeArg { index, given } => write!(
                f,
                "the signature names type argument {index}, and the call gives {given}"
            ),
            SigError::NoNullable { index } => {
                write!(f, "type argument {index} has no nullable form")
            }
            SigError::UnknownType { index, desc } => {
                write!(f, "type argument {index} names no descriptor ({desc})")
            }
            SigError::TooManyParams { given } => {
                write!(f, "{given} parameters, more than {MAX_PARAMS}")
            }
        }
    }
}

impl std::error::Error for SigError {}

/// The static types of one call, as its caller knows them: the type
/// arguments, and the type of the result. The callee reads them from its
/// context ([`super::NativeCx::type_args`], [`super::NativeCx::result_type`]).
///
/// - A **plain** call states its result's type with
///   [`CallTypes::with_result`]. It is needed for a reference result; where
///   the result is a type argument it comes from that argument and may be
///   left out.
/// - An **updating** call (a result with an updated receiver) states the
///   receiver's type and its value's with [`CallTypes::updating`]: `void`
///   for a call that yields nothing.
///
/// Types that disagree with the signature or with the type arguments end
/// the call with the fault `internal`, before its body runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CallTypes<'t> {
    pub(crate) type_args: &'t [Ret],
    /// The type of a plain result, or of the updated receiver.
    pub(crate) result: Option<DescId>,
    /// The type of the value of an updating call.
    pub(crate) value: Option<Ret>,
}

impl<'t> CallTypes<'t> {
    /// No types: a call that yields nothing or a scalar.
    pub const NONE: CallTypes<'static> = CallTypes {
        type_args: &[],
        result: None,
        value: None,
    };

    /// The types of a call with these type arguments, in the order the
    /// function declares its type parameters, inferred or written.
    #[inline]
    pub const fn new(type_args: &'t [Ret]) -> CallTypes<'t> {
        CallTypes {
            type_args,
            result: None,
            value: None,
        }
    }

    /// The same, for a plain call whose result has static type `ty`.
    #[inline]
    pub const fn with_result(self, ty: DescId) -> CallTypes<'t> {
        CallTypes {
            result: Some(ty),
            value: None,
            ..self
        }
    }

    /// The same, for an updating call: its receiver has static type
    /// `receiver`, and it yields `value`.
    #[inline]
    pub const fn updating(self, receiver: DescId, value: Ret) -> CallTypes<'t> {
        CallTypes {
            result: Some(receiver),
            value: Some(value),
            ..self
        }
    }

    /// Whether they are no more than the type of a result.
    #[inline]
    pub(crate) const fn is_result_only(&self) -> bool {
        self.type_args.is_empty() && self.value.is_none()
    }

    /// The type arguments.
    #[inline]
    pub const fn type_args(&self) -> &'t [Ret] {
        self.type_args
    }

    /// The static type of a plain result, or of the updated receiver.
    #[inline]
    pub const fn result(&self) -> Option<DescId> {
        self.result
    }

    /// The static type of the value of an updating call.
    #[inline]
    pub const fn value(&self) -> Option<Ret> {
        self.value
    }

    /// The types a resolved call goes by, or why the ones stated here do
    /// not agree with it. `value_arg` is what a type argument gave the
    /// call's value ([`ResolvedSig::value_type`]).
    pub(crate) fn agree(
        self,
        shape: ResultShape,
        value_arg: Option<Ret>,
        updating: bool,
        descs: &DescTable,
    ) -> Result<CallTypes<'t>, Fault> {
        let refuse = |what: &'static str| Err(Fault::new(FaultKind::Internal, what));
        if self.result.is_some_and(|id| descs.get(id).is_none()) {
            return refuse("a call's result type names no descriptor");
        }
        if !updating {
            if self.value.is_some() {
                return refuse("a call that updates no receiver was given the types of one");
            }
            return match value_arg {
                None => Ok(self),
                Some(Ret::Value(t)) => match self.result {
                    Some(id) if !descs.same_type(id, t.desc) => {
                        refuse("a call's result type is not its type argument")
                    }
                    _ => Ok(CallTypes {
                        result: Some(t.desc),
                        ..self
                    }),
                },
                Some(Ret::Void | Ret::Never) if self.result.is_some() => {
                    refuse("a call's result type is not its type argument")
                }
                Some(Ret::Void | Ret::Never) => Ok(self),
            };
        }
        if self.result.is_none() {
            return refuse("an updating call without the type of its receiver");
        }
        if let Some(arg) = value_arg {
            return match self.value {
                Some(v) if !same_ret(descs, v, arg) => {
                    refuse("the value of an updating call is not of its type argument")
                }
                _ => Ok(CallTypes {
                    value: Some(arg),
                    ..self
                }),
            };
        }
        let fits = match (shape, self.value) {
            (ResultShape::ReceiverAnd(ValueOf::Slot(s)), Some(Ret::Value(t))) => {
                descs.get(t.desc).is_some_and(|d| d.slot(t.nullable) == s)
            }
            (ResultShape::Receiver, None | Some(Ret::Void)) => true,
            _ => false,
        };
        if fits {
            Ok(self)
        } else {
            refuse("the types of an updating call do not fit its signature")
        }
    }
}

/// Whether two results are of one type.
fn same_ret(descs: &DescTable, a: Ret, b: Ret) -> bool {
    match (a, b) {
        (Ret::Value(a), Ret::Value(b)) => {
            a.nullable == b.nullable && descs.same_type(a.desc, b.desc)
        }
        (a, b) => a == b,
    }
}
