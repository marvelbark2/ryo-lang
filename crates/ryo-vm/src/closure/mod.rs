//! Owned by T-VM-03 (Function values and native binding).
//!
//! Function values: how one is made, and which function a call of one enters.
//!
//! A function value is an object of a type of its own, its environment: the
//! number of a function of the image, and then what was captured. The function
//! takes that object as its first parameter and reads the captures there. A
//! function that is named as a value has an environment without captures, and
//! can be a constant of the image.
//!
//! The interpreter calls [`run`] for `new_closure` and `call_value`. The back
//! end enters a function value from outside, for a native, a branch or a turn,
//! and asks `body_of` the same question.
//!
//! The number in the object is checked at each call, in every build. Safe code
//! can write any number there ([`NewObj::closure`](ryo_rt::abi::NewObj::closure)),
//! so an object is no proof that its function is one for its environment.
//!
//! # Alternatives rejected
//!
//! - **The address of the translated function in the object**: a function is
//!   translated at its first call, a constant would need the address before
//!   that, and safe code could still write another.
//! - **To check only that the image has a function of that number**: the
//!   function would read captures that its environment does not have.
//! - **The captures as further arguments**: a call would have to know the
//!   environment of its callee, whose type it does not.

use core::marker::PhantomData;

use ryo_ir::image::Image;
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::rules::is_body;
use ryo_ir::lir::ty;
use ryo_rt::abi::{Fault, FaultKind, NativeCx, NewObj, Owned, Val, Value, WriteError};
use ryo_rt::desc::{DescId, DescTable, FieldDecl, Kind};
use ryo_rt::layout::{Repr, Scalar, Word};

/// What an instruction asks of [`run`].
#[derive(Clone, Copy, Debug)]
pub enum Ask<'a> {
    /// `new_closure`: a function value. Answered by [`Answer::Made`].
    New {
        /// What a call of it runs.
        func: FuncId,
        /// The environment.
        ty: TypeId,
        /// The words of what is captured, in the order of the environment.
        captures: &'a [Word],
    },
    /// `call_value`: the function that a call of this function value enters.
    /// Answered by [`Answer::Enter`].
    Enter {
        /// The function value, which stays borrowed.
        callee: Val<'a>,
    },
}

/// What [`run`] answers.
#[derive(Debug)]
pub enum Answer<'r> {
    /// The function value, with one count.
    Made(Owned<'r>),
    /// The function to enter, with the function value as its first argument.
    Enter(FuncId),
}

/// Makes a function value, or says which function one calls.
///
/// An environment that is no type of the image, or a function that is not for
/// it, is the fault `internal`. If the environment is no type, or not one of a
/// function value, nothing says which captures are references: their counts stay
/// then until the region ends.
///
/// # Safety
///
/// The captures are words of the types of the environment. Each reference
/// among them has a count, which this function takes whatever it returns. It
/// gives them up if no function value is made, but for the two cases above.
pub unsafe fn run<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &Image,
    ask: Ask<'_>,
) -> Result<Answer<'r>, Fault> {
    match ask {
        Ask::Enter { callee } => body_of(image, cx.descs(), callee).map(Answer::Enter),
        // SAFETY: the caller's obligation.
        Ask::New { func, ty, captures } => unsafe { make(cx, image, func, ty, captures) },
    }
}

/// Makes a function value.
///
/// # Safety
///
/// As [`run`].
unsafe fn make<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &Image,
    func: FuncId,
    env: TypeId,
    captures: &[Word],
) -> Result<Answer<'r>, Fault> {
    let descs = cx.descs();
    let Some(desc) = descs.get(DescId(env.0)) else {
        return Err(internal("the environment of a function value is no type"));
    };
    let Kind::Closure {
        captures: decls, ..
    } = desc.kind()
    else {
        return Err(internal(
            "the environment of a function value is of no function",
        ));
    };
    let captured = Captured {
        words: captures,
        decls,
        descs,
        _counts: PhantomData,
    };
    if !enters(image, func, env) {
        return Err(internal(
            "a function value of a function that is not for it",
        ));
    }
    let made = NewObj::closure(cx, desc, func.0).and_then(|mut new| {
        for (i, v) in captured.enumerate() {
            match v {
                Value::Obj(o) => new.set(i, o),
                Value::Scalar(s) => new.set_scalar(i, s),
                Value::Null => new.set_null(i),
                Value::Void => Err(WriteError::WrongKind),
            }?;
        }
        new.finish()
    });
    made.map(Answer::Made).map_err(does_not_fit)
}

/// The values that were captured and are not in the function value yet. Each
/// goes there with its count; if the making ends early, the counts of the
/// others are given up here.
///
/// Whoever makes one vouches that `words` are those of values of the types
/// `decls`, one after the other, and gives up the count of each reference.
struct Captured<'a, 'r> {
    words: &'a [Word],
    decls: &'a [FieldDecl],
    descs: &'r DescTable,
    _counts: PhantomData<Owned<'r>>,
}

impl<'r> Iterator for Captured<'_, 'r> {
    type Item = Value<'r>;

    fn next(&mut self) -> Option<Value<'r>> {
        let (decl, decls) = self.decls.split_first()?;
        let slot = self.descs[decl.ty.desc].slot(decl.ty.nullable);
        let (words, rest) = self.words.split_at_checked(slot.words() as usize)?;
        (self.decls, self.words) = (decls, rest);
        Some(match slot.repr {
            // SAFETY: a slot of references holds an object or null. The caller
            // has handed over its count, and no word is looked at twice, since
            // the list goes on behind it.
            Repr::Ref => match unsafe { Owned::from_word(words[0]) } {
                Some(o) => Value::Obj(o),
                None => Value::Null,
            },
            Repr::Scalar(_) if slot.nullable && words[words.len() - 1] == Word::ZERO => Value::Null,
            // Words that are no value of the kind fit no place.
            Repr::Scalar(kind) => {
                Scalar::read_words(kind, words).map_or(Value::Void, Value::Scalar)
            }
        })
    }
}

impl Drop for Captured<'_, '_> {
    fn drop(&mut self) {
        while self.next().is_some() {}
    }
}

/// The function that a call of `callee` enters, with `callee` as its first
/// argument and those of the call behind it.
///
/// It is one whose parameters take what the function type of `callee` says,
/// and whose result is one of that type. The fault `internal` if `callee` is
/// not of a type of `descs`, is no function value, or has a number that is not
/// that of such a function of `image`. Nothing is counted.
pub(crate) fn body_of(image: &Image, descs: &DescTable, callee: Val<'_>) -> Result<FuncId, Fault> {
    let desc = callee.desc();
    if !descs.contains(desc) {
        return Err(internal("a call of a value of another program"));
    }
    let Some(func) = callee.closure_function().map(FuncId) else {
        return Err(internal("a call of what is no function value"));
    };
    if !enters(image, func, TypeId(desc.id().0)) {
        return Err(internal(
            "a call of a function value of a function that is not for it",
        ));
    }
    Ok(func)
}

/// Whether the image has the function `func`, and a function value of the
/// environment `env` can run it.
fn enters(image: &Image, func: FuncId, env: TypeId) -> bool {
    let types = image.types();
    let kind = |t: TypeId| types.get(t).map(|entry| &entry.kind);
    let Some(ty::Kind::Closure { function, .. }) = kind(env) else {
        return false;
    };
    let Some(ty::Kind::Function { params, result }) = kind(*function) else {
        return false;
    };
    let f = image.function(func);
    f.is_some_and(|f| is_body(types, f.signature(), env, params, *result))
}

#[cold]
fn internal(what: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, what)
}

#[cold]
fn does_not_fit(e: WriteError) -> Fault {
    let what = format!("what a function value captures does not fit: {e}");
    Fault::new(FaultKind::Internal, what)
}
