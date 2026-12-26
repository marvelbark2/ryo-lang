//! Runs a function without a task. That evaluates the `let`s of the program and
//! gives a failure as it is, but there are no natives. A constant of an opaque
//! type is made here: its body is the text or the number that it is made from.

use ryo_ir::image::{ConstValue, Image};
use ryo_ir::lir::ty::{Kind, OpaqueClass};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{Failure, Item, NewBody, Val, Value};
use ryo_rt::coll::MapRef;
use ryo_rt::desc::OwnerHooks;
use ryo_rt::layout::Scalar;
use ryo_rt::region::Region;
use ryo_vm::interp::Unwatched;
use ryo_vm::interp::testing::{
    Ended, GiveUp, OpaqueType, ScriptedRuntime, run_chain, with_program,
};

use crate::cases::function;

static HOOKS: OwnerHooks = OwnerHooks::slots();

/// The opaque types of an image, but for handles, which have no body.
pub fn opaque(image: &Image) -> Vec<OpaqueType> {
    let types = image.types().iter();
    let opaque = types.filter(|(_, entry)| match entry.kind {
        Kind::Opaque { class } => class != OpaqueClass::Handle,
        Kind::Query { .. } => true,
        _ => false,
    });
    let opaque = opaque.map(|(ty, _)| OpaqueType {
        ty,
        hooks: &HOOKS,
        constant: |cx, ty, from| {
            let text = match from {
                ConstValue::FromText(text) => text.to_string(),
                ConstValue::FromNumber(n) => n.to_string(),
                other => panic!("{other:?} makes no opaque value"),
            };
            let desc = &cx.descs()[ty];
            let mut made = NewBody::new(cx, desc, 0, text.len()).expect("a body");
            made.bytes_mut().copy_from_slice(text.as_bytes());
            Ok(made.finish())
        },
    });
    opaque.collect()
}

/// The end of a call without arguments, as text with all that is in it.
pub fn call(image: &Image, name: &str) -> String {
    let func = function(image, name);
    with_program(image, &opaque(image), |program, patterns| {
        let region = Region::new();
        let end = {
            let mut host = TestHost::over(&region, program.descs()).with_service(patterns.clone());
            let runtime = ScriptedRuntime::new(1_000);
            let ended = run_chain(
                &mut host,
                program,
                &runtime,
                Unwatched,
                func,
                Vec::new(),
                GiveUp::Never,
            );
            assert_eq!(runtime.depth(), 0, "{name} leaves a frame");
            runtime.clear();
            match ended {
                Ended::Done(value) => value_as_text(&value),
                Ended::Failed(Failure::Error(error)) => format!("error {}", object(error.val())),
                Ended::Failed(Failure::Fault(fault)) => format!("fault {}", fault.kind.name()),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(region.stats().live(), 0, "{name} leaves objects");
        end
    })
}

pub fn value_as_text(value: &Value<'_>) -> String {
    match value {
        Value::Void => "nothing".into(),
        Value::Null => "null".into(),
        Value::Scalar(scalar) => item(Item::Scalar(*scalar)),
        Value::Obj(object) => item(Item::Obj(object.val())),
    }
}

/// A value with all that is in it.
pub fn item(value: Item<'_>) -> String {
    match value {
        Item::Null => "null".into(),
        Item::Scalar(Scalar::Int(n)) => n.to_string(),
        Item::Scalar(other) => format!("{other:?}"),
        Item::Obj(value) => object(value),
    }
}

fn object(value: Val<'_>) -> String {
    if let Some(text) = value.str() {
        return text.to_owned();
    }
    if let Some(body) = value.body_bytes() {
        return format!(
            "{} of {}",
            value.desc().name(),
            String::from_utf8_lossy(body)
        );
    }
    if let Some(len) = value.list_len() {
        let items = (0..len).map(|n| item(value.list_get(n).expect("an item")));
        return format!("[{}]", items.collect::<Vec<_>>().join(", "));
    }
    if let Ok(map) = MapRef::of(value) {
        let entries = map.iter().map(|(k, v)| format!("{}: {}", item(k), item(v)));
        return format!("[{}]", entries.collect::<Vec<_>>().join(", "));
    }
    let fields = value.desc().field_decls().iter().enumerate();
    let fields = fields.filter(|(n, _)| value.field_present(*n) != Some(false));
    let fields = fields.map(|(n, decl)| {
        let own = value.field(n).expect("a field");
        format!("{}: {}", decl.name, item(own))
    });
    let fields = fields.collect::<Vec<_>>().join(", ");
    format!("{}({fields})", value.desc().name())
}
