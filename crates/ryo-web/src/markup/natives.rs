//! The functions `Json` and `raw`, the type `Raw`, and their records.
//!
//! `html` has no record here: it is a type of the language, and whoever builds
//! the table of types gives it [`HTML_HOOKS`](super::HTML_HOOKS).
//!
//! [`Json`] asks the image for its programs by the service [`ImagePrograms`] of
//! the turn, as `to_json` does, and like that it waits where the encoder waits.

use ryo_codec::json::{self, ImagePrograms};
use ryo_plan::codec::Boundary;
use ryo_rt::abi::{
    Args, Completion, Failure, Fault, Native, NativeCx, NativeFn, NativeSig, OpaqueType, Output,
    Owned, Param, ResultShape, Results, Status, TypeArg, Value, WriteStep,
};
use ryo_rt::desc::{Direction, OpaqueClass, Ret};
use ryo_rt::layout::Slot;
use ryo_rt::region::RegionHost;

use super::draft::Builder;
use super::{internal, new_raw};

/// The functions.
pub static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<Json>("std_markup_json_json"),
    NativeFn::new::<Raw>("std_markup_json_raw"),
];

/// The opaque types. `Raw` is a handle and so has no hooks (*interim*).
pub static TYPES: &[OpaqueType] = &[OpaqueType::new("std_markup_types_raw", OpaqueClass::Handle)];

const REF: Param = Param::new(Slot::REF);

/// Ends a native with what `made` gives.
fn put<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    made: Result<Owned<'r>, Fault>,
) -> Status {
    let put = made.and_then(|v| {
        let put = out.put(v);
        put.map_err(|e| internal(format!("a result does not fit its type: {e}")))
    });
    match put {
        Ok(()) => Status::Done,
        Err(fault) => cx.fail(Failure::Fault(fault)),
    }
}

/// `Json(id, value)` (§14.6).
#[derive(Debug)]
pub struct Json;

impl Native for Json {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[REF, Param::of(TypeArg::new(0))],
        ResultShape::Value(Slot::REF),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let Some(id) = args.val(0).and_then(|v| v.str()) else {
            return cx.fail(Failure::Fault(internal("an `id` is no `str`")));
        };
        let mut element = Builder::new();
        element.markup("<script type=\"application/json\"");
        element.attribute("id", id);
        element.markup(">");
        let step = encoded(cx, args.value(1));
        written(cx, out, element, step.unwrap_or_else(failed))
    }
}

fn failed<'r>(fault: Fault) -> WriteStep<'r> {
    WriteStep::Failed(Failure::Fault(fault))
}

/// Begins to encode a value of the type argument.
fn encoded<'r>(cx: &mut NativeCx<'_, 'r>, value: Value<'r>) -> Result<WriteStep<'r>, Fault> {
    if let Value::Null = value {
        return Ok(WriteStep::Done(Output::from(b"null".to_vec())));
    }
    let [Ret::Value(ty), ..] = cx.type_args() else {
        return Err(internal("`Json` is called without its type"));
    };
    let desc = cx.descs().get(ty.desc);
    let desc = desc.ok_or_else(|| internal("a type has no descriptor"))?;
    let service = cx.service::<ImagePrograms>().cloned();
    let service = service.ok_or_else(|| internal("the turn has no codec programs"))?;
    let image = service.0.lend(cx)?;
    let program = image.program(desc, Direction::Encode).ok_or_else(|| {
        let name = desc.name();
        internal(format!("the image has no codec program for `{name}`"))
    })?;
    let (at, out) = (Boundary::Response, Output::new());
    Ok(json::write(cx, &image, program, at, value, out))
}

/// Ends `element` with what is encoded, now or after a wait.
fn written<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    mut element: Builder<'r>,
    step: WriteStep<'r>,
) -> Status {
    match step {
        WriteStep::Done(json) => {
            element.script(json.as_bytes());
            element.markup("</script>");
            let made = element.finish(cx);
            put(cx, out, made)
        }
        WriteStep::NoForm(_) => put(cx, out, Err(internal("a value was written by nobody"))),
        WriteStep::Failed(failure) => cx.fail(failure),
        WriteStep::Waiting(pending) => cx.wait(Box::pin(async move {
            let next = pending.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let step = cx.go_on(next);
                written(cx, out, element, step)
            }))
        })),
    }
}

/// `raw(text)` (§14.3(4)).
#[derive(Debug)]
pub struct Raw;

impl Native for Raw {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let made = trusted(cx, args);
        put(cx, out, made)
    }
}

/// The `Raw` of the argument, in the region of the task.
fn trusted<'r>(cx: &NativeCx<'_, 'r>, args: &Args<'_, 'r>) -> Result<Owned<'r>, Fault> {
    let text = args.val(0).and_then(|v| v.str());
    let text = text.ok_or_else(|| internal("what is trusted is no `str`"))?;
    let ty = cx.result_type();
    let ty = ty.ok_or_else(|| internal("`raw` is called without the type of its result"))?;
    let task = cx.task();
    let task = task.ok_or_else(|| internal("`raw` is called outside of a task"))?;
    let host = RegionHost::new(task.region(), task.descs());
    new_raw(&host, ty, text)
}
