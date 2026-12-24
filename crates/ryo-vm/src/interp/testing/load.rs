//! A small load: what an image needs to be run in a test.
//!
//! It makes the descriptors, the constants, the patterns and the values of
//! the top-level `let`s, and lends them to a [`Program`] for as long as a
//! closure runs. It is not how a program is loaded: it knows no opaque type
//! by itself, reads no settings, and panics where a load has to report.

use ryo_ir::image::{ConstValue, Constant, Image};
use ryo_ir::lir::func::FuncKind;
use ryo_ir::lir::id::{ConstId, LetId, TypeId};
use ryo_ir::lir::ty as code;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{Fault, NativeCx, NewObj, Owned, Value};
use ryo_rt::coll::{MAP_HOOKS, MapBuilder};
use ryo_rt::desc::{
    BUILTIN_COUNT, CodecPlanId, DescBuilder, DescId, DescTable, Direction, FieldDecl, Format,
    IdKey, Kind, OpaqueClass, OwnerHooks, Ret, TyRef,
};
use ryo_rt::layout::{Date, Decimal, Duration, Scalar, Time, Uuid};
use ryo_rt::region::{FrozenHeap, Region};
use ryo_rt::text::Pattern;
use ryo_rt::text::literal::Patterns;

use super::{Ended, GiveUp, ScriptedRuntime, run_chain};
use crate::interp::translate::desc;
use crate::interp::{Frozen, Lets, Program, Unwatched};
use crate::native::Natives;

/// Makes a constant of an opaque type from the text or the number that the
/// image has for it. What it gives has to be of that type.
pub type MakeConstant =
    for<'r> fn(&mut NativeCx<'_, 'r>, DescId, &ConstValue) -> Result<Owned<'r>, Fault>;

/// What a test says of a type of its image whose values somebody else makes:
/// an opaque type, or that of a query.
#[derive(Clone, Copy, Debug)]
pub struct OpaqueType {
    /// The type.
    pub ty: TypeId,
    /// The functions of whoever owns it.
    pub hooks: &'static OwnerHooks,
    /// Makes its constants. Those of a query do not exist.
    pub constant: MakeConstant,
}

/// The descriptors of the types of an image, under the same numbers.
///
/// # Panics
///
/// If the image has types that `ryo-rt` refuses.
pub fn descs(image: &Image, opaque: &[OpaqueType]) -> DescTable {
    let mut b = DescBuilder::new();
    for (t, entry) in image.types().iter() {
        let id = desc(t);
        if t.0 >= BUILTIN_COUNT {
            assert_eq!(b.add(entry.name.clone(), kind(&entry.kind)), id);
        }
        if let code::Kind::Map { .. } = entry.kind {
            b.set_hooks(id, &MAP_HOOKS).expect("a map has hooks");
        }
        if let Some(o) = opaque.iter().find(|o| o.ty == t) {
            b.set_hooks(id, o.hooks).expect("an opaque type has hooks");
        }
        for (format, direction, plan) in entry.codecs.iter() {
            let format = match format {
                ryo_ir::lir::ty::Format::Text => Format::Text,
                ryo_ir::lir::ty::Format::Json => Format::Json,
                ryo_ir::lir::ty::Format::Column => Format::Column,
            };
            let direction = match direction {
                ryo_ir::lir::ty::Direction::Encode => Direction::Encode,
                ryo_ir::lir::ty::Direction::Decode => Direction::Decode,
            };
            b.set_codec(id, format, direction, CodecPlanId(plan.0))
                .expect("one plan for each");
        }
    }
    b.build().unwrap_or_else(|e| panic!("{e}"))
}

fn ty_ref(t: code::TyRef) -> TyRef {
    TyRef {
        desc: desc(t.ty),
        nullable: t.nullable,
    }
}

fn fields(fields: &[code::FieldDecl]) -> Box<[FieldDecl]> {
    let one = |f: &code::FieldDecl| FieldDecl {
        name: f.name.clone(),
        ty: ty_ref(f.ty),
        optional: f.optional,
    };
    fields.iter().map(one).collect()
}

fn kind(k: &code::Kind) -> Kind {
    match k {
        code::Kind::Bool => Kind::Bool,
        code::Kind::Int => Kind::Int,
        code::Kind::Decimal => Kind::Decimal,
        code::Kind::Float => Kind::Float,
        code::Kind::Str => Kind::Str,
        code::Kind::Bytes => Kind::Bytes,
        code::Kind::Time => Kind::Time,
        code::Kind::Date => Kind::Date,
        code::Kind::Duration => Kind::Duration,
        code::Kind::Json => Kind::Json,
        code::Kind::Html => Kind::Html,
        code::Kind::Secret => Kind::Secret,
        code::Kind::Id { table, key } => Kind::Id {
            table: table.clone(),
            key: match key {
                code::IdKey::Generated => IdKey::Generated,
                code::IdKey::Declared(t) => IdKey::Declared(desc(*t)),
            },
        },
        code::Kind::PlainEnum { cases } => Kind::PlainEnum {
            cases: cases.clone(),
        },
        code::Kind::List { elem } => Kind::List {
            elem: ty_ref(*elem),
        },
        code::Kind::Map { key, value } => Kind::Map {
            key: ty_ref(*key),
            value: ty_ref(*value),
        },
        code::Kind::Record { fields: f, row_of } => Kind::Record {
            fields: fields(f),
            row_of: row_of.clone(),
        },
        code::Kind::Enum { cases } => Kind::Enum {
            cases: cases.iter().map(|c| desc(*c)).collect(),
        },
        code::Kind::Case {
            parent,
            index,
            fields: f,
        } => Kind::Case {
            parent: desc(*parent),
            index: *index,
            fields: fields(f),
        },
        code::Kind::Error {
            status,
            fields: f,
            default_message,
        } => Kind::Error {
            status: *status,
            fields: fields(f),
            default_message: default_message.clone(),
        },
        code::Kind::Function { params, result } => Kind::Function {
            params: params.iter().map(|p| ty_ref(*p)).collect(),
            result: match result {
                code::Ret::Void => Ret::Void,
                code::Ret::Never => Ret::Never,
                code::Ret::Value(t) => Ret::Value(ty_ref(*t)),
            },
        },
        code::Kind::Closure { function, captures } => Kind::Closure {
            function: desc(*function),
            captures: fields(captures),
        },
        code::Kind::Query { row } => Kind::Query { row: ty_ref(*row) },
        code::Kind::Stream { item } => Kind::Stream {
            item: ty_ref(*item),
        },
        code::Kind::Opaque { class } => Kind::Opaque {
            class: match *class {
                code::OpaqueClass::Data {
                    encodable,
                    constant_time,
                } => OpaqueClass::Data {
                    encodable,
                    constant_time,
                },
                code::OpaqueClass::Function => OpaqueClass::Function,
                code::OpaqueClass::Handle => OpaqueClass::Handle,
            },
        },
        code::Kind::AnyError => Kind::AnyError,
    }
}

/// The patterns of an image, for the service that `matches` asks for.
///
/// # Panics
///
/// If one is no pattern.
pub fn patterns(image: &Image) -> Patterns {
    let all: Vec<_> = image
        .patterns()
        .iter()
        .map(|p| Pattern::new(p).unwrap_or_else(|e| panic!("{p}: {e:?}")))
        .collect();
    Patterns::new(&all)
}

/// The constants of an image, each frozen in `heap`.
///
/// # Panics
///
/// If one is refused, or is of an opaque type that `opaque` does not have or
/// whose maker gives an object of another type.
pub fn constants<'f>(
    image: &Image,
    descs: &'f DescTable,
    heap: &'f FrozenHeap<'f>,
    opaque: &[OpaqueType],
) -> Vec<Frozen<'f>> {
    let mut made = vec![None; image.constants().len()];
    for i in 0..made.len() {
        constant(image, descs, heap, opaque, &mut made, i);
    }
    made.into_iter().map(|v| v.expect("made")).collect()
}

/// Makes the constant of this number, after those that it refers to.
fn constant<'f>(
    image: &Image,
    descs: &'f DescTable,
    heap: &'f FrozenHeap<'f>,
    opaque: &[OpaqueType],
    made: &mut [Option<Frozen<'f>>],
    i: usize,
) -> Frozen<'f> {
    if let Some(v) = made[i] {
        return v;
    }
    let Constant { ty, value } = &image.constants()[i];
    let mut part = |k: &ConstId| constant(image, descs, heap, opaque, made, k.index());
    let parts: Vec<Option<Frozen<'f>>> = match value {
        ConstValue::List(items) => items.iter().map(|k| Some(part(k))).collect(),
        ConstValue::Map(entries) => entries
            .iter()
            .flat_map(|(k, v)| [*k, *v])
            .map(|k| Some(part(&k)))
            .collect(),
        ConstValue::Object(fields) => fields.iter().map(|k| k.as_ref().map(&mut part)).collect(),
        _ => Vec::new(),
    };
    let scalar = |s| Frozen::Scalar(s);
    let v = match value {
        ConstValue::Null => Frozen::Null,
        ConstValue::Bool(b) => scalar(Scalar::Bool(*b)),
        ConstValue::Int(n) => scalar(Scalar::Int(*n)),
        ConstValue::Decimal(d) => scalar(Scalar::Decimal(Decimal(*d))),
        ConstValue::Float(bits) => scalar(Scalar::Float(f64::from_bits(*bits))),
        ConstValue::Time(t) => scalar(Scalar::Time(Time(*t))),
        ConstValue::Date(d) => scalar(Scalar::Date(Date(i32::try_from(*d).expect("a date")))),
        ConstValue::Duration(d) => scalar(Scalar::Duration(Duration(*d))),
        ConstValue::Uuid(id) => scalar(Scalar::Uuid(Uuid(*id))),
        ConstValue::Case(n) => scalar(Scalar::Enum(*n)),
        ConstValue::Str(_)
        | ConstValue::Bytes(_)
        | ConstValue::List(_)
        | ConstValue::Map(_)
        | ConstValue::Object(_)
        | ConstValue::Function(_)
        | ConstValue::FromText(_)
        | ConstValue::FromNumber(_) => {
            // Built in a region that goes, and frozen.
            let region = Region::new();
            let mut host = TestHost::over(&region, descs);
            let mut cx = NativeCx::new(&mut host);
            let new = object(&mut cx, desc(ty.ty), value, &parts, opaque);
            let frozen = heap.freeze(new.val());
            Frozen::Obj(frozen.unwrap_or_else(|e| panic!("constant {i}: {e}")))
        }
    };
    made[i] = Some(v);
    v
}

/// The same value, as one to put in an object.
fn value<'r>(v: Frozen<'r>) -> Value<'r> {
    match v {
        Frozen::Null => Value::Null,
        Frozen::Scalar(s) => Value::Scalar(s),
        Frozen::Obj(o) => Value::Obj(o.owned()),
    }
}

/// An object from its parts.
fn object<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: DescId,
    from: &ConstValue,
    parts: &[Option<Frozen<'r>>],
    opaque: &[OpaqueType],
) -> Owned<'r> {
    let d = &cx.descs()[ty];
    let all = || parts.iter().map(|p| value(p.expect("a part")));
    match from {
        ConstValue::Str(s) => {
            // An id with a declared key is a value of the type of its key.
            assert!(matches!(d.kind(), Kind::Str | Kind::Id { .. }));
            ryo_rt::text::value::new_str(cx, s).expect("a `str`")
        }
        ConstValue::Bytes(b) => ryo_rt::bytes::value::new_bytes(cx, b).expect("`bytes`"),
        ConstValue::List(_) => {
            let mut new = NewObj::list(cx, d, parts.len()).expect("a list");
            for v in all() {
                match v {
                    Value::Scalar(s) => new.push_scalar(s),
                    Value::Obj(o) => new.push(o),
                    Value::Null | Value::Void => new.push_null(),
                }
                .expect("an element");
            }
            new.finish().expect("a list")
        }
        ConstValue::Map(_) => {
            let mut new = MapBuilder::new(cx, d).expect("a map");
            let mut all = all();
            while let (Some(k), Some(v)) = (all.next(), all.next()) {
                new.push(cx, k, v).expect("an entry");
            }
            new.finish()
        }
        ConstValue::Object(_) => {
            let mut new = NewObj::fields(cx, d).expect("an object");
            for (i, part) in parts.iter().enumerate() {
                match part.map(value) {
                    None => new.set_absent(i),
                    Some(Value::Scalar(s)) => new.set_scalar(i, s),
                    Some(Value::Obj(o)) => new.set(i, o),
                    Some(Value::Null | Value::Void) => new.set_null(i),
                }
                .expect("a field");
            }
            new.finish().expect("an object")
        }
        ConstValue::Function(f) => NewObj::closure(cx, d, f.0)
            .and_then(NewObj::finish)
            .expect("a function value"),
        from => {
            let of = opaque.iter().find(|o| desc(o.ty) == ty);
            let of = of.unwrap_or_else(|| panic!("no maker for constants of `{}`", d.name()));
            let made = (of.constant)(cx, ty, from).unwrap_or_else(|f| panic!("{f:?}"));
            // The code reads the constant by its type, and the maker is safe
            // code that can give any object.
            assert!(
                cx.descs().accepts(ty, made.val().desc()),
                "a constant of `{}` was made as one of `{}`",
                d.name(),
                made.val().desc().name()
            );
            made
        }
    }
}

/// Evaluates the top-level `let`s of a program, from the first to the last
/// (§11.2(1)): each is run, frozen in `heap`, and set in `lets`, which are
/// those of the program.
///
/// # Panics
///
/// If one fails.
pub fn evaluate_lets<'f>(
    program: &Program<'f>,
    heap: &'f FrozenHeap<'f>,
    lets: &Lets<'f>,
    patterns: &Patterns,
) {
    for (i, entry) in program.image().lets().iter().enumerate() {
        debug_assert_eq!(
            program.image().functions()[entry.init.index()].kind(),
            FuncKind::Let
        );
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs()).with_service(patterns.clone());
        let runtime = ScriptedRuntime::new(1_000);
        let ended = run_chain(
            &mut host,
            program,
            &runtime,
            Unwatched,
            entry.init,
            Vec::new(),
            GiveUp::Never,
        );
        let v = match ended {
            Ended::Done(Value::Scalar(s)) => Frozen::Scalar(s),
            Ended::Done(Value::Null) => Frozen::Null,
            Ended::Done(Value::Obj(o)) => {
                let frozen = heap.freeze(o.val());
                Frozen::Obj(frozen.unwrap_or_else(|e| panic!("`{}`: {e}", entry.name)))
            }
            ended => panic!("the `let` `{}` ends with {ended:?}", entry.name),
        };
        lets.set(LetId(i as u32), v).expect("set once");
    }
}

/// Loads an image and gives its program and its patterns to `run`.
///
/// # Panics
///
/// If the verifier refuses the image, or as the other functions here.
pub fn with_program<T>(
    image: &Image,
    opaque: &[OpaqueType],
    run: impl FnOnce(&Program<'_>, &Patterns) -> T,
) -> T {
    if let Err(refusal) = ryo_ir::verify::verify(image) {
        panic!("the verifier refuses the image: {refusal:?}");
    }
    let descs = descs(image, opaque);
    let heap = FrozenHeap::new(&descs);
    let constants = constants(image, &descs, &heap, opaque);
    let lets = Lets::new(image.lets().len());
    let natives = Natives::default();
    let patterns = patterns(image);
    // SAFETY: the verifier has passed the image, and what stands above has
    // made the descriptors, the constants and the values of the `let`s of
    // it.
    let program = unsafe { Program::new(image, &descs, &constants, &lets, &natives) };
    evaluate_lets(&program, &heap, &lets, &patterns);
    run(&program, &patterns)
}
