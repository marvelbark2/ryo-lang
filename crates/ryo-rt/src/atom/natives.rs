//! The natives of `Atom` and of `sleep`, for whoever calls one from Rust
//! ([`crate::abi::NativeCx::call_native_with`]). An image finds them through
//! [`crate::atom::FUNCTIONS`].

use std::time::Duration;

use super::{Atom, Atoms, CLASS, HOOKS, Seen, internal};
use crate::abi::{
    Args, CallArg, Called, Completion, Failure, Fault, FaultKind, Native, NativeCx, NativeFn,
    NativeSig, OpaqueType, Owned, Param, ResultShape, Results, Status, TypeArg, Value, WriteError,
};
use crate::layout::{Scalar, ScalarKind, Slot};
use crate::signal::node::Updates;
use crate::task::Task;

/// The records of the natives, by the symbols that the signatures of the
/// standard library give them.
pub static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<Make>("std_turns_app_atom"),
    NativeFn::new::<Get>("std_turns_app_get"),
    NativeFn::new::<Set>("std_turns_app_set"),
    NativeFn::new::<Update>("std_turns_app_update"),
    NativeFn::new::<Sleep>("std_turns_sleep"),
];

/// The record of the type `Atom`.
pub static TYPES: &[OpaqueType] = &[OpaqueType::new("std_turns_atom", CLASS).with_hooks(&HOOKS)];

/// The type of what the atom holds.
const T: TypeArg = TypeArg::new(0);

const REF: Param = Param::new(Slot::REF);

/// Ends a native with what `made` gives, or with its fault.
fn put<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    made: Result<Value<'r>, Fault>,
) -> Status {
    let put = made.and_then(|v| out.put_value(v).map_err(no_fit));
    match put {
        Ok(()) => Status::Done,
        Err(fault) => cx.fail(Failure::Fault(fault)),
    }
}

fn no_fit(e: WriteError) -> Fault {
    internal(format!("a value of an atom does not fit its type: {e}"))
}

fn task_of<'r>(cx: &NativeCx<'_, 'r>) -> Result<Task<'r>, Fault> {
    let task = cx.task().cloned();
    task.ok_or_else(|| internal("an atom is used where no task runs"))
}

/// `atom(initial)` (§11.7(1)): `T` is its type argument, and the type of the
/// atom its result type.
#[derive(Debug)]
pub struct Make;

impl Native for Make {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::of(T)], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = match cx.result_type() {
            Some(ty) => Atoms::add(cx, ty, &args.value(0)).map(Value::Obj),
            None => Err(internal("an atom is made without its type")),
        };
        put(cx, out, made)
    }
}

/// `a.get()` (§11.7(2)).
#[derive(Debug)]
pub struct Get;

impl Native for Get {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], ResultShape::Arg(T));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let got = Atom::of(cx, args.val(0).expect("an atom"))
            .and_then(|atom| atom.look().copy(&task_of(cx)?));
        put(cx, out, got)
    }
}

/// `a.set(v)` (§11.7(2)).
#[derive(Debug)]
pub struct Set;

impl Native for Set {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, Param::of(T)], ResultShape::Void);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let set = Atom::of(cx, args.val(0).expect("an atom")).and_then(|atom| {
            atom.may_be_stored_to(cx)?;
            let value = atom.all.keep(&args.value(1))?;
            atom.store(value, None);
            Ok(Value::Void)
        });
        put(cx, out, set)
    }
}

/// `a.update(f)` (§11.7(2)). If `f` stores in the atom itself, by `set` or by
/// another `update`, which the compiler lets no function do, that call ends
/// with the fault `internal`: otherwise `f` would be called for ever.
#[derive(Debug)]
pub struct Update;

impl Native for Update {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, REF], ResultShape::Arg(T));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let atom = Atom::of(cx, args.val(0).expect("an atom")).and_then(|atom| {
            atom.may_be_stored_to(cx)?;
            Ok((atom, task_of(cx)?))
        });
        let (atom, task) = match atom {
            Ok(found) => found,
            Err(fault) => return cx.fail(Failure::Fault(fault)),
        };
        let function = args.own(1).expect("a function value");
        Updating {
            _under_way: task.0.node.updates(atom.id()),
            atom,
            task,
            function,
        }
        .go_on(None, cx, out)
    }
}

/// An `update` that is under way.
struct Updating<'r> {
    atom: Atom,
    task: Task<'r>,
    function: Owned<'r>,
    /// Lets the function change the atom in no other way.
    _under_way: Updates,
}

impl<'r> Updating<'r> {
    /// Calls the function with the value of this moment, again and again
    /// until nobody else has stored meanwhile. `under_way` is a call that has
    /// waited.
    fn go_on(
        self,
        mut under_way: Option<(Seen, Called<'r>)>,
        cx: &mut NativeCx<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        loop {
            let begun = match under_way.take() {
                Some(call) => Ok(call),
                None => self.call(cx),
            };
            let (seen, next) = match begun {
                Ok((seen, Called::Done(next))) => (seen, next),
                Ok((_, Called::Failed(failure))) => return cx.fail(failure),
                Ok((seen, Called::Waiting(call))) => {
                    return cx.wait(Box::pin(async move {
                        let resumed = call.wait().await;
                        Completion::Finish(Box::new(move |cx, out| {
                            let called = cx.resume(resumed);
                            self.go_on(Some((seen, called)), cx, out)
                        }))
                    }));
                }
                Err(fault) => return cx.fail(Failure::Fault(fault)),
            };
            let value = match self.atom.all.keep(&next) {
                Ok(value) => value,
                Err(fault) => return cx.fail(Failure::Fault(fault)),
            };
            if self.atom.store(value, Some(&seen)) {
                return put(cx, out, Ok(next));
            }
        }
    }

    fn call(&self, cx: &mut NativeCx<'_, 'r>) -> Result<(Seen, Called<'r>), Fault> {
        let seen = self.atom.look();
        let value = seen.copy(&self.task)?;
        // The function takes a count of its own if it keeps the value.
        let args = [CallArg::value(&value)];
        let called = cx.call_fn(CallArg::owned(&self.function), &args);
        Ok((seen, called.map_err(no_fit)?))
    }
}

/// `sleep(d)` (§11.4(2), §26.5). *Interim:* a `d` of zero suspends the task
/// once, and a negative one is the fault `refinement`.
#[derive(Debug)]
pub struct Sleep;

impl Native for Sleep {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::new(Slot::scalar(ScalarKind::Duration))],
        ResultShape::Void,
    );

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let Some(Scalar::Duration(d)) = args.scalar(0) else {
            return cx.fault(FaultKind::Internal, "a time to sleep that is none");
        };
        let Ok(micros) = u64::try_from(d.0) else {
            return cx.fault(FaultKind::Refinement, "`sleep` of a negative duration");
        };
        let Some(task) = cx.task() else {
            return cx.fault(FaultKind::Internal, "a sleep where no task runs");
        };
        let nap = task.sleep(Duration::from_micros(micros));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Void)
        }))
    }
}
