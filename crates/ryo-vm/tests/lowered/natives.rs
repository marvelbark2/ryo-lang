//! The library of the programs, as far as they run. None needs `unsafe`.

use std::time::Duration;

use ryo_rt::abi::testing::TestJob;
use ryo_rt::abi::{
    Args, CallArg, Called, Callee, Completion, Effect, Failure, Item, NativeCx, NativeFn, Owned,
    Param, ResultShape, Results, Status, TypeArg, Value, ValueOf,
};
use ryo_rt::coll::{ListMut, MapRef, list_get, list_get_owned, list_with_capacity};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::text::value::new_str;
use ryo_vm::native::Record;

use crate::on_task::{Says, native};

const T: TypeArg = TypeArg::new(0);
const U: TypeArg = TypeArg::new(1);
const INT: Slot = Slot::scalar(ScalarKind::Int);
const REF: Param = Param::new(Slot::REF);

fn say(cx: &NativeCx<'_, '_>, what: String) {
    cx.service::<Says>()
        .expect("somebody who listens")
        .say(what);
}

/// A value as text, and an object that is none by its type.
fn told(value: Item<'_>) -> String {
    match value {
        Item::Null => "null".into(),
        Item::Scalar(Scalar::Int(n)) => n.to_string(),
        Item::Scalar(other) => format!("{other:?}"),
        Item::Obj(object) => object
            .str()
            .map_or_else(|| format!("<{}>", object.desc().name()), str::to_owned),
    }
}

native! {
    LenOfText(&[REF]) -> ResultShape::Value(INT), |_cx, args, out| {
        let text = args.val(0).unwrap().str().unwrap();
        out.put_int(text.chars().count() as i64).unwrap();
        Status::Done
    }
}

native! {
    LenOfList(&[REF]) -> ResultShape::Value(INT), |_cx, args, out| {
        out.put_int(args.val(0).unwrap().list_len().unwrap() as i64).unwrap();
        Status::Done
    }
}

native! {
    LenOfMap(&[REF]) -> ResultShape::Value(INT), |_cx, args, out| {
        out.put_int(MapRef::of(args.val(0).unwrap()).unwrap().len() as i64).unwrap();
        Status::Done
    }
}

native! {
    Push(&[Param::receiver(), Param::of(T)]) -> ResultShape::Receiver, |cx, args, out| {
        let mut list = args.take(0).unwrap();
        let item = args.value(1);
        let pushed = ListMut::of(cx, &mut list).and_then(|mut l| l.push(cx, item));
        match pushed {
            Ok(()) => {
                out.put(list).unwrap();
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

native! {
    Pop(&[Param::receiver()]) -> ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    |cx, args, out| {
        let mut list = args.take(0).unwrap();
        let last = ListMut::of(cx, &mut list).and_then(|mut l| l.pop(cx));
        match last {
            Ok(last) => {
                out.put_updated(list, last.unwrap_or(Value::Null)).unwrap();
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

native! {
    /// Adds an item at the end, and gives back the place that it was told.
    Put(&[Param::receiver(), Param::of(T), Param::new(INT)])
        -> ResultShape::ReceiverAnd(ValueOf::Slot(INT)),
    |cx, args, out| {
        let mut list = args.take(0).unwrap();
        let item = args.value(1);
        let at = Value::Scalar(Scalar::Int(args.int(2)));
        let pushed = ListMut::of(cx, &mut list).and_then(|mut l| l.push(cx, item));
        match pushed {
            Ok(()) => {
                out.put_updated(list, at).unwrap();
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

native! {
    Second(&[Param::of(T), Param::of(U)]) -> ResultShape::Arg(U), |_cx, args, out| {
        out.put_value(args.value(1)).unwrap();
        Status::Done
    }
}

native! {
    Map(&[REF, Param::block()]) -> ResultShape::Value(Slot::REF), |cx, args, out| {
        let xs = args.own(0).unwrap();
        let desc = cx.result_type().unwrap();
        let made = list_with_capacity(cx, desc, 0).unwrap();
        let f = Callee::new(cx, args.own(1).unwrap()).unwrap();
        map_from(cx, out, Mapping { xs, made, f, at: 0 })
    }
}

/// A `map` on its way.
struct Mapping<'r> {
    xs: Owned<'r>,
    made: Owned<'r>,
    f: Callee<'r>,
    at: i64,
}

fn map_from<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    mapping: Mapping<'r>,
) -> Status {
    let Ok(item) = list_get_owned(&mapping.xs, mapping.at) else {
        out.put(mapping.made).unwrap();
        return Status::Done;
    };
    let called = mapping.f.call(cx, &[CallArg::value(&item)]).unwrap();
    mapped(cx, out, mapping, called)
}

fn mapped<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    mut mapping: Mapping<'r>,
    called: Called<'r>,
) -> Status {
    match called {
        Called::Done(value) => {
            let mut list = ListMut::of(cx, &mut mapping.made).unwrap();
            list.push(cx, value).unwrap();
            mapping.at += 1;
            map_from(cx, out, mapping)
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                mapped(cx, out, mapping, called)
            }))
        })),
    }
}

fn gives<'r>(cx: &mut NativeCx<'_, 'r>, out: &mut Results<'_, 'r>, called: Called<'r>) -> Status {
    match called {
        Called::Done(value) => {
            out.put_value(value).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                gives(cx, out, called)
            }))
        })),
    }
}

native! {
    Apply(&[Param::block()]) -> ResultShape::Arg(T), |cx, args, out| {
        let f = Callee::new(cx, args.own(0).unwrap()).unwrap();
        let called = f.call(cx, &[] as &[CallArg<'_, '_>]).unwrap();
        gives(cx, out, called)
    }
}

native! {
    /// Form 2: the type says how much it gives.
    DefaultOf(&[Param::new(INT)]) -> ResultShape::Value(INT), |cx, args, out| {
        let count = cx.type_args().len() as i64;
        out.put_int(args.int(0) * 10 + count).unwrap();
        Status::Done
    }
}

native! {
    Halved(&[Param::new(INT), Param::new(INT)]) -> ResultShape::Value(INT), |_cx, args, out| {
        out.put_int(args.int(0) * 100 + args.int(1)).unwrap();
        Status::Done
    }
}

native! {
    Info(&[REF, Param::of(TypeArg::nullable(0))]) -> ResultShape::Void, |cx, args, _out| {
        let text = args.val(0).unwrap().str().unwrap().to_owned();
        let text = match args.item(1) {
            Item::Null => text,
            data => format!("{text} {}", told(data)),
        };
        say(cx, text);
        Status::Done
    }
}

native! {
    /// Form 3: the job by its name, and a record of its arguments.
    Enqueue(&[Param::job(), Param::job_args()]) -> ResultShape::Void, |cx, args, _out| {
        let job = args.val(0).unwrap().str().unwrap().to_owned();
        let record = args.own(1).unwrap();
        say(cx, format!("{job}({})", fields(&record)));
        Status::Done
    }
}

fn fields(record: &Owned<'_>) -> String {
    let decls = record.val().desc().field_decls();
    let own = decls.iter().enumerate().map(|(n, decl)| {
        let value = record.val().field(n).unwrap_or(Item::Null);
        format!("{}: {}", decl.name, told(value))
    });
    own.collect::<Vec<_>>().join(", ")
}

native! {
    /// Form 4: a record of the contexts given.
    WithContext(&[Param::contexts(), Param::block()]) -> ResultShape::Arg(T), |cx, args, out| {
        let given = args.own(0).unwrap();
        say(cx, format!("with {}", fields(&given)));
        let f = Callee::new(cx, args.own(1).unwrap()).unwrap();
        let called = f.call(cx, &[] as &[CallArg<'_, '_>]).unwrap();
        gives(cx, out, called)
    }
}

native! {
    /// Form 7: the header names the member.
    Shown(&[REF, Param::choice()]) -> ResultShape::Value(Slot::REF), |cx, args, out| {
        let label = args.val(0).unwrap().str().unwrap();
        let given = args.val(1).unwrap();
        let text = match given.list_len() {
            None => given.str().unwrap(),
            Some(_) => match list_get(given, 0).unwrap() {
                Item::Obj(first) => first.str().unwrap(),
                other => panic!("{other:?}"),
            },
        };
        let made = new_str(cx, &format!("{label}:{text}")).unwrap();
        out.put(made).unwrap();
        Status::Done
    }
}

native! {
    Pause(&[Param::new(Slot::scalar(ScalarKind::Duration))]) -> ResultShape::Void,
    |cx, args, _out| {
        let Some(Scalar::Duration(micros)) = args.scalar(0) else {
            panic!("a duration");
        };
        let nap = cx.task().unwrap().sleep(Duration::from_micros(micros.0.unsigned_abs()));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Void)
        }))
    }
}

native! {
    Fetch(&[REF]) -> ResultShape::Value(Slot::REF), |cx, args, _out| {
        let name = args.own(0).unwrap();
        let nap = cx.task().unwrap().sleep(Duration::from_millis(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Obj(name))
        }))
    }
}

/// Records what is given, and gives its length: what stands for a statement, an
/// event, a job and a message.
fn record<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
    let text = args.val(0).unwrap().str().unwrap();
    out.put_int(text.chars().count() as i64).unwrap();
    let Ok(effects) = cx.held_effects() else {
        // There is no transaction.
        return Status::Done;
    };
    match effects.record(Effect::WithCommit(Box::new(TestJob(text.into())))) {
        Ok(_) => Status::Done,
        Err(fault) => cx.fail(Failure::Fault(fault)),
    }
}

native! {
    WriteRow(&[REF]) -> ResultShape::Value(INT), |cx, args, out| record(cx, args, out)
}

native! {
    EmitEvent(&[REF]) -> ResultShape::Value(INT), |cx, args, out| record(cx, args, out)
}

native! {
    EnqueueJob(&[REF]) -> ResultShape::Value(INT), |cx, args, out| record(cx, args, out)
}

native! {
    PublishText(&[REF]) -> ResultShape::Value(INT), |cx, args, out| record(cx, args, out)
}

pub static NATIVES: [Record; 21] = [
    Record::new(NativeFn::new::<LenOfText>("t_len"), false),
    Record::new(NativeFn::new::<LenOfList>("t_len_2"), false),
    Record::new(NativeFn::new::<LenOfMap>("t_len_3"), false),
    Record::new(NativeFn::new::<Push>("t_push"), false),
    Record::new(NativeFn::new::<Pop>("t_pop"), false),
    Record::new(NativeFn::new::<Put>("t_put"), false),
    Record::new(NativeFn::new::<Second>("t_second"), false),
    Record::new(NativeFn::new::<Map>("t_map"), false),
    Record::new(NativeFn::new::<Apply>("t_apply"), false),
    Record::new(NativeFn::new::<DefaultOf>("t_default_of"), false),
    Record::new(NativeFn::new::<Halved>("t_halved"), false),
    Record::new(NativeFn::new::<Info>("t_info"), true),
    Record::new(NativeFn::new::<Enqueue>("t_enqueue"), false),
    Record::new(NativeFn::new::<WithContext>("t_with_context"), false),
    Record::new(NativeFn::new::<Shown>("t_shown"), false),
    Record::new(NativeFn::new::<Pause>("t_pause"), true),
    Record::new(NativeFn::new::<Fetch>("t_fetch"), true),
    Record::new(NativeFn::new::<WriteRow>("t_write_row"), true),
    Record::new(NativeFn::new::<EmitEvent>("t_emit_event"), true),
    Record::new(NativeFn::new::<EnqueueJob>("t_enqueue_job"), true),
    Record::new(NativeFn::new::<PublishText>("t_publish_text"), true),
];
