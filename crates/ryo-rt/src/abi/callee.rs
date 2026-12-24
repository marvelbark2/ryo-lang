//! A function value that is called many times ([`Callee`]).
//!
//! [`NativeCx::call_fn`] looks at everything in each call: whether it was given
//! a closure of its table, which function type that has, the slot of each
//! parameter and of the result. For a native that calls one function for
//! each element of a list all but the arguments is the same each time, so a
//! [`Callee`] looks once and keeps what it found.
//!
//! What is still checked in each call is what can differ: the table of the
//! context, the number of the arguments, and that each fits its parameter.
//! The back end checks the function value itself in each call too, since it
//! cannot know who asks.
//!
//! ## What a native owes that calls function values
//!
//! The function that it calls can do anything: wait, fail, call the same
//! native again. So, whether by a [`Callee`] or by [`NativeCx::call_fn`]:
//!
//! - It holds a count of the function value for as long as it may call it. A
//!   call that waits keeps what it needs itself, and the native may let go of
//!   everything that it has passed.
//! - One call of it waits at a time: it goes on with the outcome
//!   ([`NativeCx::resume`]) before it calls again and before it waits for
//!   anything else. Until then the deferred code of the function has not run.
//! - A signal goes on to the native's caller ([`NativeCx::fail`]), whatever the
//!   native does with errors and faults. The exception is a native that calls
//!   its function again after a `Retry`. It says so before the next call
//!   ([`Signals::retry_handled`](crate::signal::Signals::retry_handled)); if
//!   that gives `false`, the task still unwinds, as it did before.
//! - What it borrows of a collection stays borrowed while the function runs. A
//!   native that updates its receiver makes its changes when no function runs
//!   that has been given an element of it: the function must not see them.
//! - A native that yields its receiver and one more value does not wait, and so
//!   not for a function either.
//! - It is on the stack below all that the function calls. The room for each
//!   level of calls is reckoned with 4 KiB for the native itself; larger
//!   buffers belong on the heap.
//!
//! ## Alternatives rejected
//!
//! - **Arguments as raw words**: that is [`NativeCx::call`], which is
//!   `unsafe`. The natives of the library may not use it.
//! - **No check of an object's type** because all elements of a list have the
//!   type of its elements: true of the list, but nothing says that the native
//!   passes what it read there. The check compares two addresses if the types
//!   are the same.
//! - **A handle that borrows the function value**: a native that waits moves
//!   the handle into its future, so it holds a count.

use core::fmt;

use super::native::{
    CallArg, CallInfo, Called, Channel, INLINE_WORDS, NativeCx, arg_buffer, check_arg, result_of,
    write_arg,
};
use super::sig::{CallTypes, MAX_RESULT_WORDS};
use super::val::{Item, Owned};
use super::write::WriteError;
use crate::desc::{DescId, Kind, TyRef};
use crate::layout::{Slot, Word};

/// A function value whose type has been looked at, to be called many times.
///
/// It holds one count of the function value, and can be moved into the future
/// of a native that waits and back into its last step. Nothing in it belongs
/// to the native that made it: a generic or an updating native calls it like
/// any other, and its own type arguments stay out of the callee's sight.
///
/// ```
/// #![forbid(unsafe_code)]
///
/// use ryo_rt::abi::{CallArg, Called, Callee, NativeCx, Owned, Value};
/// use ryo_rt::layout::Scalar;
///
/// /// How many of `items` the function `test` is true for, or how the first
/// /// call that is not done has ended.
/// fn count<'r>(
///     cx: &mut NativeCx<'_, 'r>,
///     test: Owned<'r>,
///     items: &[Value<'r>],
/// ) -> Result<usize, Called<'r>> {
///     let test = Callee::new(cx, test).expect("a function value of this table");
///     let mut n = 0;
///     for item in items {
///         match test.call(cx, &[CallArg::value(item)]).expect("an argument that fits") {
///             Called::Done(Value::Scalar(Scalar::Bool(yes))) => n += usize::from(yes),
///             other => return Err(other),
///         }
///     }
///     Ok(n)
/// }
/// ```
pub struct Callee<'r> {
    function: Owned<'r>,
    /// What reads the result, and the table of the function value.
    call: CallInfo<'r>,
    /// The slot and the static type of each parameter.
    params: Box<[(Slot, DescId)]>,
    /// The number of the words of all arguments.
    words: usize,
}

impl<'r> Callee<'r> {
    /// Looks at `function`, whose count it takes.
    ///
    /// An error is returned if `function` is no closure of the table of `cx`,
    /// as by [`NativeCx::call_fn`].
    pub fn new(cx: &NativeCx<'_, 'r>, function: Owned<'r>) -> Result<Callee<'r>, WriteError> {
        let descs = cx.descs();
        let desc = function.val().desc();
        // The ids in a descriptor are those of its own table.
        if !descs.contains(desc) {
            return Err(WriteError::WrongType);
        }
        let Kind::Closure { function: ty, .. } = desc.kind() else {
            return Err(WriteError::WrongType);
        };
        let Kind::Function { params, .. } = descs[*ty].kind() else {
            return Err(WriteError::WrongType);
        };
        let slot = |p: &TyRef| (descs[p.desc].slot(p.nullable), p.desc);
        let params: Box<[_]> = params.iter().map(slot).collect();
        let (shape, result) = result_of(descs, *ty);
        Ok(Callee {
            words: params.iter().map(|(slot, _)| slot.words() as usize).sum(),
            params,
            call: CallInfo {
                descs,
                callee: descs[*ty].name(),
                shape,
                ty: result,
            },
            function,
        })
    }

    /// The function value.
    pub fn function(&self) -> &Owned<'r> {
        &self.function
    }

    /// The number of its parameters.
    pub fn arity(&self) -> usize {
        self.params.len()
    }

    /// Calls the function with `args`: [`NativeCx::call_fn`], with the same
    /// answers and the same errors. A call that waits is awaited and resumed
    /// as one of that ([`NativeCx::resume`]), and does not need this handle
    /// any more.
    ///
    /// An error is returned, and nothing is called, if the arguments do not
    /// fit, or if `cx` is of another table than the context that this was made
    /// with.
    pub fn call(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        args: &[CallArg<'_, 'r>],
    ) -> Result<Called<'r>, WriteError> {
        let descs = self.call.descs;
        if !core::ptr::eq(cx.descs(), descs) {
            return Err(WriteError::WrongType);
        }
        if args.len() != self.params.len() {
            return Err(WriteError::Arity {
                expected: self.params.len(),
                given: args.len(),
            });
        }
        let mut inline = [Word::ZERO; INLINE_WORDS];
        let mut heap = Vec::new();
        let words = arg_buffer(&mut inline, &mut heap, self.words);
        let mut at = 0;
        for (&(slot, ty), arg) in self.params.iter().zip(args) {
            let item = arg.item()?;
            check_arg(item, slot)?;
            if let Item::Obj(v) = item
                && !descs.accepts(ty, v.desc())
            {
                return Err(WriteError::WrongType);
            }
            let n = slot.words() as usize;
            write_arg(&mut words[at..at + n], item, slot);
            at += n;
        }
        let mut out = [Word::ZERO; MAX_RESULT_WORDS];
        let out = &mut out[..self.call.shape.words() as usize];
        let mut channel = Channel::new();
        // SAFETY: `new` takes closures only, and `self` keeps this one alive;
        // that `cx` has its table was compared above. The loop has filled the
        // buffer from front to back, each place with an argument that its slot
        // and type accept, and a `CallArg` refers to nothing that this region
        // could outlive. `out` was cut to the result of the function type.
        let status = unsafe {
            let function = self.function.val();
            cx.host.call(function, words, out, &mut channel)
        };
        // The type arguments of the call around this one are none of the
        // function's.
        let outcome = channel.outcome(status);
        Ok(self.call.called(outcome, out, CallTypes::NONE))
    }
}

impl fmt::Debug for Callee<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Callee")
            .field("function", &self.function)
            .field("arity", &self.arity())
            .finish_non_exhaustive()
    }
}
