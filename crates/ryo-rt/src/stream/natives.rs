//! The records of this module's natives: their functions and their opaque
//! types. `expected-unbound.txt` has the symbols of those still to be written,
//! and there are none.
//!
//! The natives of streams, for whoever calls one from Rust
//! ([`crate::abi::NativeCx::call_native_with`]), need the type of what they
//! make as the result's ([`crate::abi::CallTypes::with_result`]). Where no task
//! runs each has the fault `internal`.

use super::node::{Node, Unread};
use super::pipe::Sending;
use super::turn::Work;
use super::{held, internal, made_for, ops};
use crate::abi::{
    Args, Completion, Failure, Fault, Native, NativeCx, NativeFn, NativeSig, OpaqueType, Owned,
    Param, ResultShape, Results, Status, TypeArg, Value,
};
use crate::desc::{OpaqueClass, TypeDesc};
use crate::layout::{MAX_LEN, ScalarKind, Slot};

/// The functions.
pub static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<Make>("std_stream_stream"),
    NativeFn::new::<Collect>("std_streams_collect"),
    NativeFn::new::<Filter>("std_streams_filter"),
    NativeFn::new::<Map>("std_streams_map"),
    NativeFn::new::<Merge>("std_streams_merge"),
    NativeFn::new::<SendItem>("std_streams_send"),
    NativeFn::new::<Take>("std_streams_take"),
];

/// The opaque types.
pub static TYPES: &[OpaqueType] = &[OpaqueType::new("std_stream_sink", OpaqueClass::Handle)];

/// The type of an item.
const T: TypeArg = TypeArg::new(0);

const REF: Param = Param::new(Slot::REF);

const STREAM: ResultShape = ResultShape::Value(Slot::REF);

/// The type of what the native makes.
fn result<'r>(cx: &NativeCx<'_, 'r>) -> Result<&'r TypeDesc, Fault> {
    cx.result_type()
        .ok_or_else(|| internal("a stream is used without its type"))
}

fn own<'r>(args: &Args<'_, 'r>, i: usize) -> Owned<'r> {
    args.own(i).expect("an object that is never null")
}

/// Ends a native with the object that `made` gives, or with its fault.
fn put<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    made: Result<Owned<'r>, Fault>,
) -> Status {
    let put = made.and_then(|v| {
        out.put(v)
            .map_err(|e| internal(format!("a stream does not fit its type: {e}")))
    });
    match put {
        Ok(()) => Status::Done,
        Err(fault) => cx.fail(Failure::Fault(fault)),
    }
}

/// `stream(T) { out => … }` (§16.2(1)). The type of the items is that of the
/// result.
#[derive(Debug)]
pub struct Make;

impl Native for Make {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::block()], STREAM);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = result(cx).and_then(|ty| {
            let (task, item) = made_for(cx, ty)?;
            let node = Node::Unstarted(Work::Block(own(args, 0)), item);
            held::stream(&task, ty, Unread::new(node))
        });
        put(cx, out, made)
    }
}

/// `s.map(f)` (§26.11).
#[derive(Debug)]
pub struct Map;

impl Native for Map {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, Param::block()], STREAM);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = result(cx).and_then(|ty| ops::each(cx, ty, &own(args, 0), own(args, 1), false));
        put(cx, out, made)
    }
}

/// `s.filter(f)` (§26.11).
#[derive(Debug)]
pub struct Filter;

impl Native for Filter {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, Param::block()], STREAM);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = result(cx).and_then(|ty| ops::each(cx, ty, &own(args, 0), own(args, 1), true));
        put(cx, out, made)
    }
}

/// `s.take(n)` (§26.11). A negative `n` is the fault `index` (*interim*).
#[derive(Debug)]
pub struct Take;

impl Native for Take {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[REF, Param::new(Slot::scalar(ScalarKind::Int))], STREAM);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = result(cx).and_then(|ty| ops::take(cx, ty, &own(args, 0), args.int(1)));
        put(cx, out, made)
    }
}

/// `merge(a, b)` (§26.11).
#[derive(Debug)]
pub struct Merge;

impl Native for Merge {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, REF], STREAM);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = result(cx).and_then(|ty| ops::merge(cx, ty, &own(args, 0), &own(args, 1)));
        put(cx, out, made)
    }
}

/// `s.collect()` (§26.11).
#[derive(Debug)]
pub struct Collect;

impl Native for Collect {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], STREAM);

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let limit = MAX_LEN as usize;
        match result(cx).and_then(|ty| ops::collect(cx, ty, &own(args, 0), limit)) {
            Ok(all) => cx.wait(Box::pin(all)),
            Err(fault) => cx.fail(Failure::Fault(fault)),
        }
    }
}

/// `out.send(x)` (§16.2(3)).
#[derive(Debug)]
pub struct SendItem;

impl Native for SendItem {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, Param::of(T)], ResultShape::Void);

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let Some(task) = cx.task().cloned() else {
            return cx.fail(Failure::Fault(internal("an item is sent by no task")));
        };
        let Some(sender) = held::sender(&own(args, 0)) else {
            return cx.fail(Failure::Fault(internal(
                "an item is sent to a sink whose block has ended",
            )));
        };
        let mut sending = Sending::new(&sender, &task, args.value(1));
        match sending.at_once() {
            Some(Ok(())) => Status::Done,
            Some(Err(failure)) => cx.fail(failure),
            None => {
                let item = sending.into_item();
                cx.wait(Box::pin(async move {
                    match Sending::new(&sender, &task, item).await {
                        Ok(()) => Completion::Ready(Value::Void),
                        Err(failure) => Completion::Failed(failure),
                    }
                }))
            }
        }
    }
}
