//! How the parameters and the result of a signature become the parameters
//! and the result of a native function.
//!
//! The standard library's functions are declared by signatures that say
//! more than a function type can: an updated receiver, a type passed as an
//! argument, the arguments of a job, a choice between types. Three parties
//! must agree on what each of these is at the native boundary: the compiler
//! that emits the call, the library that writes the native, and the table
//! that binds the two. This module is that agreement. [`ParamForm`] lists
//! the forms, each with its rule and with the constructor of its [`Param`],
//! and [`check_forms`] says whether a [`NativeSig`] is what a list of forms
//! asks for.
//!
//! The crate that reads signatures is not a dependency of this one, so the
//! forms are stated in this crate's terms, and the binding table (T-VM-03)
//! translates.
//!
//! # Rules for a whole signature
//!
//! - One form gives one parameter, in order, but for a type argument, which
//!   gives none: a type travels in the call's type arguments
//!   ([`super::CallTypes`]), written or inferred alike.
//! - An updated receiver is the first form.
//! - A choice is never the first form.
//! - A rest ([`ParamForm::JobArgs`], [`ParamForm::Contexts`]) is the last
//!   form, or the last before a final block, and there is at most one.
//! - A block is the last form.
//! - A default is the caller's business: a call passes every parameter, so
//!   a function has one number of them.
//!
//! # Alternatives rejected
//!
//! - **A table of signatures here**: it would be a second list of the
//!   standard library, to be kept equal to the first by hand.
//! - **A presence word for each defaulted parameter**: every native would
//!   repeat the default that its signature states.
//! - **One native for each member of a choice**: a choice of three types
//!   beside another of two would need six entries, chosen by the caller
//!   from a value it would have to inspect first.

use core::fmt;

use super::sig::{MAX_PARAMS, NativeSig, Param, Pass, ResultShape, TypeArg, ValueOf};
use crate::layout::Slot;

/// The type of an ordinary parameter, or of a result: what a form knows
/// about its slot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FormType {
    /// A fixed type whose slot is not stated: the binding table knows the
    /// signature before any descriptor exists, and leaves the comparison of
    /// slots to the image load. Any slot fits; a type argument does not.
    Open,
    /// The slot of the static type.
    Slot(Slot),
    /// A bare type parameter, `T` or `T?`. A type built from one (`[T]`,
    /// `(T) -> U`) is a plain reference, and a bound on `T` changes nothing.
    Arg(TypeArg),
}

/// One parameter of a signature, by how it is written. The list is closed:
/// a new form is a compile error at every `match`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ParamForm {
    /// `x: T`. One parameter, borrowed ([`Param::new`], or [`Param::of`]
    /// for a bare type parameter).
    Ordinary(FormType),
    /// A last parameter of function type, which a call can write as a
    /// block. One borrowed reference, the function value
    /// ([`Param::block`]).
    Block,
    /// `var xs: [T]`, the receiver of an updating function (Annex B.1),
    /// always the first form. One moved reference ([`Param::receiver`]);
    /// the function gives the changed receiver back in its result.
    Receiver,
    /// `t: type<T>`. No parameter: what the caller writes here binds `T`, and
    /// reaches the native as inferred types do ([`super::CallTypes`]).
    TypeArg,
    /// `j: job`. One borrowed reference, to a `str` that the image holds: it
    /// names the job by its module's path and its own name
    /// ([`Param::job`]).
    Job,
    /// `...job`, the arguments of the job named before it. One borrowed
    /// reference, to a record that has every parameter of the job as a
    /// field, those left to their default too ([`Param::job_args`]). The
    /// record can be empty; it is never null.
    JobArgs,
    /// `...context`, the contexts a call sets for its block. One borrowed
    /// reference, to a record whose fields are the contexts set, by their
    /// names ([`Param::contexts`]). The record can be empty; it is never
    /// null.
    Contexts,
    /// `name: A | B`, never the first form. One borrowed reference
    /// ([`Param::choice`]), which no scalar can be a member of; the native
    /// tells the members apart by the descriptor in the header. The
    /// [`crate::desc::DescId`] of a built-in member is a constant, for
    /// [`crate::desc::DescTable::accepts`]; any other is known by the
    /// [`crate::desc::Kind`] of its object's descriptor. The object of an
    /// enum with payloads names one of its cases, whose `parent` is the
    /// enum.
    Choice,
}

impl ParamForm {
    /// The parameter this form asks for: `None` for a type argument, which
    /// has none, and for an ordinary parameter whose slot is open.
    pub const fn param(self) -> Option<Param> {
        match self {
            ParamForm::Ordinary(FormType::Open) | ParamForm::TypeArg => None,
            ParamForm::Ordinary(FormType::Slot(s)) => Some(Param::new(s)),
            ParamForm::Ordinary(FormType::Arg(a)) => Some(Param::of(a)),
            ParamForm::Block => Some(Param::block()),
            ParamForm::Receiver => Some(Param::receiver()),
            ParamForm::Job => Some(Param::job()),
            ParamForm::JobArgs => Some(Param::job_args()),
            ParamForm::Contexts => Some(Param::contexts()),
            ParamForm::Choice => Some(Param::choice()),
        }
    }

    /// Whether it is a rest.
    const fn is_rest(self) -> bool {
        matches!(self, ParamForm::JobArgs | ParamForm::Contexts)
    }
}

impl Param {
    /// The parameter of a [`ParamForm::Block`]: a function value, borrowed.
    #[inline]
    pub const fn block() -> Param {
        Param::new(Slot::REF)
    }

    /// The parameter of a [`ParamForm::Receiver`]: the object to update,
    /// moved.
    #[inline]
    pub const fn receiver() -> Param {
        Param::moved(Slot::REF)
    }

    /// The parameter of a [`ParamForm::Job`]: a `str`, borrowed.
    #[inline]
    pub const fn job() -> Param {
        Param::new(Slot::REF)
    }

    /// The parameter of a [`ParamForm::JobArgs`]: a record, borrowed.
    #[inline]
    pub const fn job_args() -> Param {
        Param::new(Slot::REF)
    }

    /// The parameter of a [`ParamForm::Contexts`]: a record, borrowed.
    #[inline]
    pub const fn contexts() -> Param {
        Param::new(Slot::REF)
    }

    /// The parameter of a [`ParamForm::Choice`]: an object of any member,
    /// borrowed.
    #[inline]
    pub const fn choice() -> Param {
        Param::new(Slot::REF)
    }
}

/// The result of a signature. After an updated receiver the native's result
/// carries that receiver too ([`ResultForm::shape`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultForm {
    /// `void`.
    Void,
    /// `never`.
    Never,
    /// A value: a type argument only for a bare type parameter, as for a
    /// parameter.
    Value(FormType),
}

impl ResultForm {
    /// The result shape this form asks for, `updating` saying whether the
    /// function has an updated receiver. `None` where the slot is open. A
    /// function that never returns gives no receiver back.
    pub const fn shape(self, updating: bool) -> Option<ResultShape> {
        Some(match (self, updating) {
            (ResultForm::Never, _) => ResultShape::Never,
            (ResultForm::Void, false) => ResultShape::Void,
            (ResultForm::Void, true) => ResultShape::Receiver,
            (ResultForm::Value(FormType::Open), _) => return None,
            (ResultForm::Value(FormType::Slot(s)), false) => ResultShape::Value(s),
            (ResultForm::Value(FormType::Slot(s)), true) => {
                ResultShape::ReceiverAnd(ValueOf::Slot(s))
            }
            (ResultForm::Value(FormType::Arg(a)), false) => ResultShape::Arg(a),
            (ResultForm::Value(FormType::Arg(a)), true) => {
                ResultShape::ReceiverAnd(ValueOf::Arg(a))
            }
        })
    }

    /// Whether `shape` is what this form asks for, an open slot allowing
    /// any.
    fn fits(self, updating: bool, shape: ResultShape) -> bool {
        match self.shape(updating) {
            Some(s) => s == shape,
            None if updating => {
                matches!(shape, ResultShape::ReceiverAnd(ValueOf::Slot(_)))
            }
            None => matches!(shape, ResultShape::Value(_)),
        }
    }
}

/// Where a [`NativeSig`] is not what the forms of a signature ask for
/// ([`check_forms`]). `param` counts the native's parameters and `form` the
/// signature's, both from 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum FormError {
    /// The forms break a rule of their order (this module's notes): the
    /// signature itself is wrong, whatever the native.
    Order {
        /// The form out of its place.
        form: usize,
    },
    /// Another number of parameters, or more than [`MAX_PARAMS`].
    Count {
        /// How many the forms ask for.
        expected: usize,
        /// How many the native has.
        given: usize,
    },
    /// A parameter passed the wrong way.
    Pass {
        /// The parameter.
        param: usize,
        /// The way its form is passed.
        expected: Pass,
    },
    /// A parameter of another slot.
    Slot {
        /// The parameter.
        param: usize,
        /// The slot of its form.
        expected: Slot,
        /// The native's.
        given: Slot,
    },
    /// A parameter that names a type argument its form does not, or the
    /// other way round.
    TypeArg {
        /// The parameter.
        param: usize,
        /// What its form names.
        expected: Option<TypeArg>,
        /// What the native names.
        given: Option<TypeArg>,
    },
    /// Another result.
    Result {
        /// What the forms ask for, or `None` for a value of an open slot.
        expected: Option<ResultShape>,
        /// The native's.
        given: ResultShape,
    },
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormError::Order { form } => {
                write!(f, "parameter {form} of the signature is out of its place")
            }
            FormError::Count { expected, given } => {
                write!(f, "{given} native parameters for {expected}")
            }
            FormError::Pass { param, expected } => write!(
                f,
                "native parameter {param} is not {}",
                match expected {
                    Pass::Borrow => "borrowed",
                    Pass::Move => "moved",
                }
            ),
            FormError::Slot {
                param,
                expected,
                given,
            } => write!(
                f,
                "native parameter {param} has the slot {given:?} for {expected:?}"
            ),
            FormError::TypeArg {
                param,
                expected,
                given,
            } => {
                write!(f, "native parameter {param} is ")?;
                name(f, *given)?;
                f.write_str(" for ")?;
                name(f, *expected)
            }
            FormError::Result {
                expected: Some(e),
                given,
            } => write!(f, "the native's result is {given:?} for {e:?}"),
            FormError::Result {
                expected: None,
                given,
            } => write!(f, "the native's result is {given:?} for a value"),
        }
    }
}

/// Writes what a parameter's slot comes from.
fn name(f: &mut fmt::Formatter<'_>, arg: Option<TypeArg>) -> fmt::Result {
    match arg {
        Some(a) => write!(f, "{a}"),
        None => f.write_str("a fixed type"),
    }
}

impl std::error::Error for FormError {}

/// Whether the native signature `sig` is what the parameters `forms` and
/// the result `result` of a signature ask for, or the first place where it
/// is not: the order of the forms, the number of parameters, then for each
/// parameter its pass, its type argument and its slot, then the result. A
/// slot that a form leaves open is not compared; everything else is.
///
/// The binding table calls it with open slots when it is built, and the
/// image load with the slots of its descriptors.
pub fn check_forms(
    forms: &[ParamForm],
    result: ResultForm,
    sig: &NativeSig<'_>,
) -> Result<(), FormError> {
    let mut rest = false;
    for (i, form) in forms.iter().enumerate() {
        let last = i + 1 == forms.len();
        let in_place = match form {
            ParamForm::Receiver => i == 0,
            ParamForm::Choice => i != 0,
            ParamForm::Block => last,
            ParamForm::JobArgs | ParamForm::Contexts => {
                let before_block = i + 2 == forms.len() && forms[i + 1] == ParamForm::Block;
                !rest && (last || before_block)
            }
            ParamForm::Ordinary(_) | ParamForm::TypeArg | ParamForm::Job => true,
        };
        if !in_place {
            return Err(FormError::Order { form: i });
        }
        rest |= form.is_rest();
    }

    let expected = forms.iter().filter(|f| **f != ParamForm::TypeArg).count();
    let given = sig.params.len();
    if expected != given || given > MAX_PARAMS {
        return Err(FormError::Count { expected, given });
    }
    let values = forms.iter().filter(|f| **f != ParamForm::TypeArg);
    for (param, (form, p)) in values.zip(sig.params).enumerate() {
        let want = form.param();
        // An open slot is one of an ordinary parameter, borrowed.
        let pass = want.map_or(Pass::Borrow, |w| w.pass);
        if p.pass != pass {
            return Err(FormError::Pass {
                param,
                expected: pass,
            });
        }
        let arg = want.and_then(Param::type_arg);
        if p.type_arg() != arg {
            return Err(FormError::TypeArg {
                param,
                expected: arg,
                given: p.type_arg(),
            });
        }
        if let Some(w) = want
            && p.slot != w.slot
        {
            return Err(FormError::Slot {
                param,
                expected: w.slot,
                given: p.slot,
            });
        }
    }

    let updating = forms.first() == Some(&ParamForm::Receiver);
    if !result.fits(updating, sig.result) {
        return Err(FormError::Result {
            expected: result.shape(updating),
            given: sig.result,
        });
    }
    Ok(())
}
