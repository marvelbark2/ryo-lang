//! The format of an image: what a file that is wrong in one thing is
//! refused for, and where; and which parts make no image.

#[path = "image_small.rs"]
mod small;

use ryo_ir::image::{
    ConstValue, Constant, Image, ImageBuilder, ImageError, ImageErrorKind as E, MAGIC, PartError,
    Section, VERSION,
};
use ryo_ir::lir::abi::{
    NativeDecl, NativeParam, ParamForm, Pass, PlanSig, ResultShape, TypeArg, ValueOf,
};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, Param, Pos, Signature};
use ryo_ir::lir::id::{ConstId, FuncId, PlanId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{Direction, FieldDecl, Format, IdKey, Kind, OpaqueClass, Ret, TyRef};
use ryo_ir::lir::wire::{List, Malformed};
use small::Taken;

const INT: TypeId = TypeId::INT;
const STR: TypeId = TypeId::STR;

fn refused(bytes: &[u8]) -> ImageError {
    Image::read(bytes).expect_err("it is read")
}

fn small_taken() -> Taken {
    Taken::of(&small::small().to_bytes())
}

/// The refusal of the small image with this change.
fn changed(change: impl FnOnce(&mut Taken)) -> ImageError {
    let mut t = small_taken();
    change(&mut t);
    refused(&t.bytes())
}

// ---- the file ----

#[test]
fn the_header_is_as_the_format_says() {
    let bytes = small::small().to_bytes();
    assert_eq!(bytes[..8], MAGIC);
    assert_eq!(bytes[8..12], VERSION.to_le_bytes());
    assert_eq!(bytes[12..44], [9; 32]);
    assert_eq!(bytes[76..80], 13u32.to_le_bytes());
    let numbers: Vec<u32> = small_taken().sections.iter().map(|(n, _)| *n).collect();
    assert_eq!(numbers, (1..=13).collect::<Vec<_>>());
    for s in Section::ALL {
        assert_eq!(Section::from_number(s as u32), Some(s));
    }
    // An image of nothing has all sections too.
    let empty = ImageBuilder::new([0; 32]).finish().unwrap();
    assert_eq!(Taken::of(&empty.to_bytes()).sections.len(), 13);
}

#[test]
fn a_file_of_another_kind_or_version_is_refused() {
    let bytes = small::small().to_bytes();
    let e = refused(b"#!/bin/sh");
    assert_eq!((e.at, e.kind), (0, E::NotAnImage));
    assert_eq!(refused(b"").kind, E::NotAnImage);
    let mut other = bytes.clone();
    other[8..12].copy_from_slice(&(VERSION + 1).to_le_bytes());
    // The version is told before the hash is looked at.
    let e = refused(&other);
    assert_eq!((e.at, e.kind), (8, E::Version { found: VERSION + 1 }));
    let mut damaged = bytes.clone();
    damaged[200] ^= 1;
    let e = refused(&damaged);
    assert_eq!((e.at, e.kind), (44, E::Hash));
    let e = refused(&bytes[..60]);
    assert_eq!((e.at, e.kind), (60, E::Ends));
}

#[test]
fn every_section_is_there_once_and_in_order() {
    let entry = |i: u64| 80 + 12 * i;
    let e = changed(|t| t.sections[4].0 = 14);
    assert_eq!((e.at, e.kind), (entry(4), E::UnknownSection(14)));
    let e = changed(|t| t.sections[4].0 = 0);
    assert_eq!((e.at, e.kind), (entry(4), E::UnknownSection(0)));
    let e = changed(|t| drop(t.sections.remove(8)));
    assert_eq!((e.at, e.kind), (76, E::MissingSection(Section::Plans)));
    let e = changed(|t| drop(t.sections.pop()));
    assert_eq!(e.kind, E::MissingSection(Section::Assets));
    let e = changed(|t| t.sections.insert(2, (1, Vec::new())));
    assert_eq!(
        (e.at, e.kind),
        (entry(2), E::RepeatedSection(Section::Files))
    );
    let e = changed(|t| t.sections.swap(6, 7));
    assert_eq!(
        (e.at, e.kind),
        (entry(7), E::SectionOrder(Section::Natives))
    );
}

#[test]
fn nothing_stands_after_the_end() {
    let end = small::small().to_bytes().len() as u64;
    let e = changed(|t| t.rest.push(0));
    assert_eq!((e.at, e.section, e.kind), (end, None, E::Trailing));
    // Nor after the last entry of a section.
    for s in &Section::ALL[..9] {
        let end = {
            let mut t = small_taken();
            t.start(*s) + t.section(*s).len()
        };
        let e = changed(|t| t.section(*s).push(0));
        assert_eq!(
            (e.at, e.section, e.kind),
            (end as u64, Some(*s), E::Trailing)
        );
    }
}

/// Nor after the last part of a function, whose length is stated.
#[test]
fn nothing_stands_after_a_function() {
    let mut image = ImageBuilder::new([0; 32]);
    image.add_file("a.ryo");
    gives(&mut image, &[], None);
    let bytes = image.finish().unwrap().to_bytes();
    let mut t = Taken::of(&bytes);
    let start = t.start(Section::Functions);
    let code = t.section(Section::Functions);
    // The number of functions, and the length of the only one.
    assert_eq!((code[0], usize::from(code[1])), (1, code.len() - 2));
    code[1] += 1;
    code.push(0);
    let e = refused(&t.bytes());
    assert_eq!((e.section, e.kind), (Some(Section::Functions), E::Trailing));
    assert!(e.at >= start as u64);
}

#[test]
fn a_length_that_passes_the_end_is_refused() {
    let mut bytes = small::small().to_bytes();
    // The length of the last section.
    let at = 80 + 12 * 12 + 4;
    bytes[at..at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    small::correct(&mut bytes);
    let e = refused(&bytes);
    assert_eq!((e.at, e.kind), (80 + 12 * 12, E::Ends));
}

/// A count is compared with the bytes that are left before anything is made
/// for it.
#[test]
fn a_count_is_not_believed() {
    let huge = [0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f];
    for s in &Section::ALL[..9] {
        let e = changed(|t| *t.section(*s) = huge.to_vec());
        assert_eq!(e.section, Some(*s));
        assert!(
            matches!(e.kind, E::Malformed(Malformed::Count { .. })),
            "{e}"
        );
    }
}

#[test]
fn a_value_has_one_form() {
    let files = |bytes: &[u8]| {
        let e = changed(|t| *t.section(Section::Files) = bytes.to_vec());
        assert_eq!(e.section, Some(Section::Files));
        (e.at - 80 - 12 * 13, e.kind)
    };
    // The number 1 in two bytes.
    assert_eq!(
        files(&[0x81, 0, 1, b'a']).1,
        E::Malformed(Malformed::Overlong)
    );
    assert_eq!(
        files(&[1, 2, 0xc3, 0x28]).1,
        E::Malformed(Malformed::NotUtf8)
    );
    let (at, kind) = files(&[1, 3, b'a']);
    assert_eq!((at, kind), (2, E::Malformed(Malformed::Count { count: 3 })));
    assert!(matches!(files(&[]).1, E::Malformed(Malformed::Ends)));
}

// ---- what does not fit together ----

fn with(change: impl FnOnce(&mut ImageBuilder)) -> Result<Image, PartError> {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("a.ryo");
    change(&mut b);
    b.finish()
}

/// The refusal of the parts that `change` adds; none of them can be written.
fn unfit(change: impl FnOnce(&mut ImageBuilder)) -> (Section, u32, E) {
    let e = with(change).expect_err("the parts fit");
    assert!(e.to_string().contains(e.section.name()));
    (e.section, e.entry, e.kind)
}

fn structure(change: impl FnOnce(&mut ImageBuilder)) -> (Section, u32) {
    match unfit(change) {
        (s, n, E::Structure(_)) => (s, n),
        (s, n, e) => panic!("{s} {n}: {e}"),
    }
}

/// Defines a function that gives constant `k`, or nothing.
fn gives(b: &mut ImageBuilder, params: &[Param], result: Option<ConstId>) -> FuncId {
    let ty = result.map(|k| b.const_type(k).unwrap());
    let results: Vec<TyRef> = ty.into_iter().collect();
    let id = b.declare(Signature::direct(params, results));
    let f = body(b, id, result);
    b.define(id, f);
    id
}

fn body(b: &ImageBuilder, id: FuncId, result: Option<ConstId>) -> ryo_ir::lir::func::Function {
    let sig = b.signature(id).unwrap().clone();
    let pos = Pos::new(SourceId(0), 0, 0);
    let mut f = FuncBuilder::new(b, "f", FuncKind::Added, pos, sig);
    let value = result.map(|value| {
        let ty = b.const_type(value).unwrap();
        let (from, dst) = (f.lasting(ty), f.owned(ty));
        f.push(Inst::Const { dst: from, value });
        f.push(Inst::Retain { dst, src: from });
        dst
    });
    f.push(Inst::Return {
        values: List::of(value.as_slice()),
    });
    f.finish(b).unwrap()
}

#[test]
fn a_type_fits_what_it_names() {
    let types = |kinds: Vec<Kind>| {
        structure(|b| {
            for k in kinds {
                b.add_type("t", k);
            }
        })
    };
    let (first, second) = (TypeId(13), TypeId(14));
    let case = |parent, index| Kind::Case {
        parent,
        index,
        fields: [].into(),
    };
    let cases = |c: &[TypeId]| Kind::Enum { cases: c.into() };
    // The enum has the case, and the case has the enum, by the same number.
    assert_eq!(types(vec![cases(&[STR])]), (Section::Types, 13));
    assert_eq!(
        types(vec![cases(&[second]), case(first, 1)]),
        (Section::Types, 13)
    );
    assert_eq!(
        types(vec![cases(&[]), case(first, 0)]),
        (Section::Types, 14)
    );
    assert_eq!(types(vec![case(INT, 0)]), (Section::Types, 13));
    // The enum has another one of this number.
    assert_eq!(
        types(vec![cases(&[second]), case(first, 0), case(first, 0)]),
        (Section::Types, 15)
    );
    // A built-in type has its own id and no other.
    for kind in [Kind::Bool, Kind::Int, Kind::Html, Kind::AnyError] {
        assert_eq!(types(vec![kind]), (Section::Types, 13));
    }
    let closure = Kind::Closure {
        function: STR,
        captures: [].into(),
    };
    assert_eq!(types(vec![closure]), (Section::Types, 13));
    let id = Kind::Id {
        table: "t".into(),
        key: IdKey::Declared(TypeId::FLOAT),
    };
    assert_eq!(types(vec![id]), (Section::Types, 13));
    let missing = Kind::List {
        elem: TyRef::of(TypeId(40)),
    };
    let index = |what, found| E::Index { what, found };
    assert_eq!(
        unfit(|b| {
            let _ = b.add_type("t", missing);
        }),
        (Section::Types, 13, index("type", 40))
    );
    assert_eq!(
        unfit(|b| b.set_codec(STR, Format::Json, Direction::Encode, PlanId(3))),
        (Section::Types, 4, index("plan", 3))
    );
    assert_eq!(
        structure(|b| {
            let _ = b.reserve_type();
        }),
        (Section::Types, 13)
    );
}

/// What a reserved type will be is known to nobody, so a function that uses
/// it is refused; and once it is defined, it is taken for what it is.
#[test]
fn a_function_uses_defined_types() {
    let status = |b: &ImageBuilder, t: TypeId| {
        let sig = Signature::direct([Param::borrowed(t)], [TyRef::of(INT)]);
        let mut f = FuncBuilder::new(b, "f", FuncKind::Added, Pos::new(SourceId(0), 0, 0), sig);
        let (error, dst) = (f.param(0), f.plain(INT));
        f.push(Inst::ErrorStatus { dst, error });
        f.push(Inst::Return {
            values: List::of(&[dst]),
        });
        f.finish(b)
    };
    let error = Kind::Error {
        status: 404,
        fields: [].into(),
        default_message: "bad".into(),
    };
    let color = Kind::PlainEnum {
        cases: ["red".into()].into(),
    };
    for (kind, taken) in [(error, true), (color, false)] {
        let mut b = ImageBuilder::new([0; 32]);
        b.add_file("a.ryo");
        let t = b.reserve_type();
        // One that names it is no more known than it is.
        let list = b.add_type("[t]", Kind::List { elem: TyRef::of(t) });
        assert!(b.types().get(t).is_none() && b.types().repr(t).is_none());
        assert!(!b.types().is_data(list) && !b.types().accepts(TypeId::ERROR, t));
        assert!(status(&b, t).is_err());
        b.define_type(t, "t", kind);
        assert!(b.types().is_data(list));
        assert_eq!(status(&b, t).is_ok(), taken);
    }
}

/// A function has to do with its own types only. A lambda is finished while
/// types of the function around it are still open, and what it compares can
/// be recursive.
#[test]
fn a_function_does_not_ask_for_types_of_others() {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("a.ryo");
    let around = b.reserve_type();
    let tree = b.reserve_type();
    let elem = TyRef::of(tree);
    let below = b.add_type("[Tree]", Kind::List { elem });
    let fields = [FieldDecl::new("name", STR), FieldDecl::new("below", below)];
    let row_of = None;
    let fields = fields.into();
    b.define_type(tree, "Tree", Kind::Record { fields, row_of });
    let elem = TyRef::of(around);
    let waits = b.add_type("[?]", Kind::List { elem });
    let equal = |b: &ImageBuilder, t: TypeId| {
        let sig = Signature::direct([Param::borrowed(t); 2], [TyRef::of(TypeId::BOOL)]);
        let pos = Pos::new(SourceId(0), 0, 0);
        let mut f = FuncBuilder::new(b, "f", FuncKind::Function, pos, sig);
        let (a, c, dst) = (f.param(0), f.param(1), f.plain(TypeId::BOOL));
        f.push(Inst::Eq { dst, a, b: c });
        f.push(Inst::Return {
            values: List::of(&[dst]),
        });
        f.finish(b).is_ok()
    };
    assert!(equal(&b, tree) && equal(&b, below));
    assert!(!equal(&b, waits));
    b.define_type(around, "around", Kind::List { elem: tree.into() });
    assert!(equal(&b, waits));
}

#[test]
fn a_function_is_defined_as_it_is_declared() {
    let none = Signature::direct([], []);
    assert_eq!(
        structure(|b| {
            let _ = b.declare(none.clone());
        }),
        (Section::Functions, 0)
    );
    assert_eq!(
        structure(|b| {
            let id = b.declare(none);
            let f = body(b, id, None);
            let other = b.declare(Signature::suspending([], []));
            b.define(id, f.clone());
            b.define(other, f);
        }),
        (Section::Functions, 1)
    );
}

#[test]
fn a_constant_is_a_value_of_its_type() {
    let wrong = |ty: TyRef, value: ConstValue| {
        let (section, _) = structure(|b| {
            let color = Kind::PlainEnum {
                cases: ["red".into()].into(),
            };
            assert_eq!(b.add_type("Color", color), TypeId(13));
            let elem = TyRef::of(INT);
            assert_eq!(b.add_type("[int]", Kind::List { elem }), TypeId(14));
            let fields = [FieldDecl::new("a", INT), FieldDecl::optional("b", INT)];
            let record = Kind::Record {
                fields: fields.into(),
                row_of: None,
            };
            assert_eq!(b.add_type("R", record), TypeId(15));
            b.add_constant(Constant::new(INT, ConstValue::Int(0)));
            b.add_constant(Constant::new(STR, ConstValue::Str("".into())));
            b.add_constant(Constant::new(ty, value));
        });
        assert_eq!(section, Section::Constants);
    };
    let of = TyRef::of;
    let (int, str) = (ConstId(0), ConstId(1));
    wrong(of(INT), ConstValue::Bool(true));
    wrong(of(INT), ConstValue::Null);
    wrong(of(STR), ConstValue::Bytes([].into()));
    wrong(of(TypeId(13)), ConstValue::Case(1));
    wrong(of(TypeId(14)), ConstValue::List([int, str].into()));
    // It refers to itself, and to a later one.
    wrong(of(TypeId(14)), ConstValue::List([ConstId(2)].into()));
    wrong(of(TypeId(14)), ConstValue::List([ConstId(7)].into()));
    wrong(of(TypeId(15)), ConstValue::Object([Some(int)].into()));
    wrong(of(TypeId(15)), ConstValue::Object([None, None].into()));
    wrong(of(TypeId(15)), ConstValue::Object([Some(str), None].into()));
    wrong(of(INT), ConstValue::Function(FuncId(0)));
    wrong(of(INT), ConstValue::FromNumber(0));
    // A later one is refused also where its type fits.
    let ints = Kind::List {
        elem: TyRef::of(INT),
    };
    let later = structure(|b| {
        let ty = b.add_type("[int]", ints);
        b.add_constant(Constant::new(ty, ConstValue::List([ConstId(1)].into())));
        b.add_constant(Constant::new(INT, ConstValue::Int(5)));
    });
    assert_eq!(later, (Section::Constants, 0));
    // A key stands once in a map. Equal ones that are two constants are not
    // seen here.
    let map = |keys: [i64; 2]| {
        with(|b| {
            let kind = Kind::Map {
                key: TyRef::of(INT),
                value: TyRef::of(INT),
            };
            let ty = b.add_type("map<int, int>", kind);
            let [a, c] = keys.map(|n| b.add_constant(Constant::new(INT, ConstValue::Int(n))));
            b.add_constant(Constant::new(ty, ConstValue::Map([(a, a), (c, a)].into())));
        })
    };
    assert!(map([1, 2]).is_ok());
    let e = map([1, 1]).expect_err("a key stands twice");
    assert_eq!(
        (e.section, e.entry, e.kind),
        (
            Section::Constants,
            1,
            E::Structure("a map with one key twice")
        )
    );
    let (_, n, kind) = unfit(|b| {
        b.add_constant(Constant::new(TypeId(99), ConstValue::Null));
    });
    assert_eq!(
        (n, kind),
        (
            0,
            E::Index {
                what: "type",
                found: 99
            }
        )
    );
}

#[test]
fn a_function_value_has_the_body_of_its_type() {
    let value = |captures: &[FieldDecl], params: &[Param]| {
        with(|b| {
            let text = b.add_constant(Constant::new(STR, ConstValue::Str("".into())));
            let ty = Kind::Function {
                params: [].into(),
                result: Ret::Value(TyRef::of(STR)),
            };
            let function = b.add_type("fn(): str", ty);
            let captures = captures.into();
            let env = b.add_type("env", Kind::Closure { function, captures });
            assert_eq!(env, TypeId(14));
            let f = gives(b, params, Some(text));
            b.add_constant(Constant::new(env, ConstValue::Function(f)));
        })
    };
    let own = Param::borrowed(TypeId(14));
    assert!(value(&[], &[own]).is_ok());
    for wrong in [
        value(&[], &[]),
        value(&[], &[own, own]),
        value(&[], &[Param::borrowed(STR)]),
        value(&[FieldDecl::new("a", INT)], &[own]),
    ] {
        let e = wrong.expect_err("it is no body");
        assert_eq!((e.section, e.entry), (Section::Constants, 1));
    }
}

#[test]
fn a_let_and_a_context_have_a_function_that_gives_them() {
    let text =
        |b: &mut ImageBuilder| b.add_constant(Constant::new(STR, ConstValue::Str("".into())));
    let of = TyRef::of;
    let int = [Param::borrowed(INT)];
    assert!(
        with(|b| {
            let k = text(b);
            let f = gives(b, &[], Some(k));
            b.add_let("a", of(STR), f);
            b.add_context("b", of(STR), Some(f));
            b.add_context("req", of(INT), None);
        })
        .is_ok()
    );
    assert_eq!(
        structure(|b| {
            let k = text(b);
            let f = gives(b, &[], Some(k));
            b.add_let("a", of(INT), f);
        }),
        (Section::Lets, 0)
    );
    assert_eq!(
        structure(|b| {
            let k = text(b);
            let f = gives(b, &int, Some(k));
            b.add_let("a", of(STR), f);
        }),
        (Section::Lets, 0)
    );
    // Its type may be wider than that of the function, and not narrower.
    let error = |b: &mut ImageBuilder, declared: fn(TypeId) -> TypeId, given: TypeId| {
        let kind = Kind::Error {
            status: 404,
            fields: [].into(),
            default_message: "bad".into(),
        };
        let own = b.add_type("Bad", kind);
        let k = b.add_constant(Constant::new(own, ConstValue::Object([].into())));
        let id = b.declare(Signature::direct([], [of(given)]));
        let pos = Pos::new(SourceId(0), 0, 0);
        let sig = b.signature(id).unwrap().clone();
        let mut f = FuncBuilder::new(b, "f", FuncKind::Added, pos, sig);
        let (from, dst) = (f.lasting(own), f.owned(given));
        f.push(Inst::Const {
            dst: from,
            value: k,
        });
        f.push(Inst::Retain { dst, src: from });
        f.push(Inst::Return {
            values: List::of(&[dst]),
        });
        let f = f.finish(b).unwrap();
        b.define(id, f);
        b.add_let("a", of(declared(own)), id);
    };
    let bad = TypeId(13);
    assert!(with(|b| error(b, |_| TypeId::ERROR, bad)).is_ok());
    assert_eq!(
        structure(|b| error(b, |own| own, TypeId::ERROR)),
        (Section::Lets, 0)
    );
    assert_eq!(
        structure(|b| {
            let f = gives(b, &[], None);
            b.add_context("a", of(STR), Some(f));
        }),
        (Section::Contexts, 0)
    );
    let (section, _, kind) = unfit(|b| {
        let _ = b.add_let("a", of(STR), FuncId(4));
    });
    assert_eq!(section, Section::Lets);
    assert_eq!(
        kind,
        E::Index {
            what: "function",
            found: 4
        }
    );
}

#[test]
fn a_native_has_a_signature_that_the_runtime_can_have() {
    let native = |params: &[NativeParam], result, waits| {
        with(|b| {
            b.add_native(NativeDecl {
                symbol: "std_x".into(),
                params: params.into(),
                result,
                waits,
            });
        })
        .map_err(|e| (e.section, e.kind))
    };
    let of = NativeParam::of_form;
    let value = NativeParam::ordinary(ValueOf::fixed(INT));
    let receiver = NativeParam::RECEIVER;
    let void = ResultShape::Void;
    let arg = ValueOf::Arg(TypeArg::new(0));
    for (params, result, waits) in [
        (vec![value, of(ParamForm::Block)], void, true),
        (vec![receiver, value], ResultShape::ReceiverAnd(arg), false),
        (vec![receiver, value], ResultShape::Receiver, true),
        (
            vec![of(ParamForm::TypeArg), value],
            ResultShape::Arg(TypeArg::new(0)),
            true,
        ),
        (vec![of(ParamForm::Job), of(ParamForm::JobArgs)], void, true),
        (
            vec![of(ParamForm::Contexts), of(ParamForm::Block)],
            void,
            true,
        ),
        (vec![value; 64], void, false),
    ] {
        assert!(native(&params, result, waits).is_ok(), "{params:?}");
    }
    let moved = NativeParam {
        pass: Pass::Move,
        ..value
    };
    for (params, result, waits) in [
        // The block is last, the receiver first, a choice not first, and
        // there is one rest.
        (vec![of(ParamForm::Block), value], void, false),
        (vec![value, receiver], ResultShape::Receiver, false),
        (vec![of(ParamForm::Choice)], void, false),
        (vec![of(ParamForm::JobArgs), value], void, false),
        (
            vec![of(ParamForm::JobArgs), of(ParamForm::Contexts)],
            void,
            false,
        ),
        // Only a receiver is moved, and it comes back.
        (vec![moved], void, false),
        (vec![receiver], void, false),
        (vec![value], ResultShape::Receiver, false),
        // What updates and yields a value does not wait.
        (vec![receiver], ResultShape::ReceiverAnd(arg), true),
        (vec![value; 65], void, false),
    ] {
        let e = native(&params, result, waits).expect_err("it is taken");
        assert!(matches!(e, (Section::Natives, E::Structure(_))), "{e:?}");
    }
}

#[test]
fn a_plan_has_at_most_two_results() {
    let plan = |results: usize, ty: TypeId| {
        with(|b| {
            let sig = PlanSig {
                params: [].into(),
                results: vec![TyRef::of(ty); results].into(),
                waits: false,
            };
            b.add_plan(sig, 77, b"what its owner knows");
        })
        .map_err(|e| (e.section, e.entry, e.kind))
    };
    assert!(plan(2, INT).is_ok());
    assert!(matches!(
        plan(3, INT),
        Err((Section::Plans, 0, E::Structure(_)))
    ));
    let missing = E::Index {
        what: "type",
        found: 80,
    };
    assert_eq!(
        plan(1, TypeId(80)).unwrap_err(),
        (Section::Plans, 0, missing)
    );
}

/// What the file says of an entry that is wrong in itself: the section, the
/// entry, and where that part begins.
#[test]
fn an_entry_that_does_not_fit_is_told_by_its_place() {
    let mut taken = small_taken();
    // The last `let` byte names the initialiser.
    let start = taken.start(Section::Lets) as u64;
    let lets = taken.section(Section::Lets);
    *lets.last_mut().unwrap() = 9;
    let e = refused(&taken.bytes());
    assert_eq!(
        (e.section, e.entry, e.at),
        (Some(Section::Lets), Some(0), start)
    );
    assert_eq!(
        e.kind,
        E::Index {
            what: "function",
            found: 9
        }
    );
    assert_eq!(
        e.to_string(),
        format!("byte {start}, section `lets`, entry 0: there is no function 9")
    );
}

// ---- equal programs, equal files ----

#[test]
fn an_image_taken_apart_is_the_same_again() {
    let image = small::small();
    let bytes = image.to_bytes();
    assert_eq!(small::small().to_bytes(), bytes);
    assert_eq!(image.to_bytes(), bytes);
    let again = image.clone().into_builder().finish().unwrap();
    assert!(again == image);
    assert_eq!(again.to_bytes(), bytes);
    // A constant or a native that is there is found.
    let mut b = image.clone().into_builder();
    for (i, k) in image.constants().iter().enumerate() {
        assert_eq!(b.add_constant(k.clone()), ConstId(i as u32));
    }
    for (i, n) in image.natives().iter().enumerate() {
        assert_eq!(b.add_native(n.clone()).index(), i);
    }
}

/// The bytes that this crate does not look into come back as they were, and
/// so do kinds of plans that it never heard of.
#[test]
fn what_is_not_looked_into_comes_back() {
    let image = Image::read(&small::small().to_bytes()).unwrap();
    assert_eq!(image.section_bytes(Section::Surface), b"routes");
    assert_eq!(image.section_bytes(Section::Tables), b"t");
    assert_eq!(image.section_bytes(Section::Sql), b"select");
    assert_eq!(image.section_bytes(Section::Assets), b"logo");
    assert_eq!(image.section_bytes(Section::Functions), b"");
    assert_eq!(image.plan_bytes(PlanId(0)), Some(&b"plan"[..]));
    assert_eq!(image.plan_bytes(PlanId(1)), Some(&b""[..]));
    assert_eq!(image.plan_bytes(PlanId(2)), None);
    assert_eq!(image.plans()[0].kind, 2);
    assert_eq!(image.patterns(), &["a+".into()]);
    assert_eq!(image.library(), &[9; 32]);
}

#[test]
fn an_opaque_type_keeps_its_class() {
    let class = |class| {
        let image = with(|b| {
            let _ = b.add_type("t", Kind::Opaque { class });
        })
        .unwrap();
        let read = Image::read(&image.to_bytes()).unwrap();
        assert_eq!(read.types().kind(TypeId(13)), Some(&Kind::Opaque { class }));
    };
    class(OpaqueClass::Function);
    class(OpaqueClass::Handle);
    for (encodable, constant_time) in [(false, false), (false, true), (true, false), (true, true)] {
        class(OpaqueClass::Data {
            encodable,
            constant_time,
        });
    }
}
