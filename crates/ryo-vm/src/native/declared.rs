//! What an image says of a native, in the terms of `ryo-rt`.
//!
//! Every `match` here is without a wildcard, so that a new form, shape or
//! scalar on either side does not compile before both know it.

use ryo_ir::lir::abi as code;
use ryo_ir::lir::ty::{self, TypeTable};
use ryo_rt::abi::{
    FormError, FormType, NativeSig, ParamForm, ResultForm, TypeArg, ValueOf, check_forms,
};
use ryo_rt::layout::{Repr, ScalarKind, Slot};

/// Whether a native with the signature `sig` is what `decl` says, or the first
/// place where it is not.
pub(super) fn fits(
    types: &TypeTable,
    decl: &code::NativeDecl,
    sig: &NativeSig<'_>,
) -> Result<(), FormError> {
    let forms: Vec<_> = decl.params.iter().map(|p| form(types, p)).collect();
    check_forms(&forms, result(types, decl.result), sig)?;
    // The other forms are references by their definition, and that is all that
    // `check_forms` can compare. The type that the image gives such a
    // parameter still decides the words of the call, so it has to be one of a
    // reference too.
    let values = decl
        .params
        .iter()
        .filter(|p| p.form != code::ParamForm::TypeArg);
    for (param, (p, native)) in values.zip(sig.params).enumerate() {
        match (p.form, value(types, p.ty)) {
            (code::ParamForm::Ordinary, _) => {}
            (_, ValueOf::Slot(slot)) if slot == native.slot => {}
            (_, ValueOf::Slot(expected)) => {
                return Err(FormError::Slot {
                    param,
                    expected,
                    given: native.slot,
                });
            }
            (_, ValueOf::Arg(arg)) => {
                return Err(FormError::TypeArg {
                    param,
                    expected: Some(arg),
                    given: None,
                });
            }
        }
    }
    Ok(())
}

fn form(types: &TypeTable, p: &code::NativeParam) -> ParamForm {
    match p.form {
        code::ParamForm::Ordinary => ParamForm::Ordinary(known(value(types, p.ty))),
        code::ParamForm::Block => ParamForm::Block,
        code::ParamForm::Receiver => ParamForm::Receiver,
        code::ParamForm::TypeArg => ParamForm::TypeArg,
        code::ParamForm::Job => ParamForm::Job,
        code::ParamForm::JobArgs => ParamForm::JobArgs,
        code::ParamForm::Contexts => ParamForm::Contexts,
        code::ParamForm::Choice => ParamForm::Choice,
    }
}

fn result(types: &TypeTable, r: code::ResultShape) -> ResultForm {
    match r {
        code::ResultShape::Void | code::ResultShape::Receiver => ResultForm::Void,
        code::ResultShape::Never => ResultForm::Never,
        code::ResultShape::Value(s) => ResultForm::Value(FormType::Slot(slot_type(types, s))),
        code::ResultShape::Arg(a) => ResultForm::Value(FormType::Arg(type_arg(a))),
        code::ResultShape::ReceiverAnd(v) => ResultForm::Value(known(value(types, v))),
    }
}

fn known(v: ValueOf) -> FormType {
    match v {
        ValueOf::Slot(s) => FormType::Slot(s),
        ValueOf::Arg(a) => FormType::Arg(a),
    }
}

fn value(types: &TypeTable, v: code::ValueOf) -> ValueOf {
    match v {
        code::ValueOf::Slot(s) => ValueOf::Slot(slot_type(types, s)),
        code::ValueOf::Arg(a) => ValueOf::Arg(type_arg(a)),
    }
}

fn type_arg(a: code::TypeArg) -> TypeArg {
    if a.nullable {
        TypeArg::nullable(a.index)
    } else {
        TypeArg::new(a.index)
    }
}

fn slot_type(types: &TypeTable, s: code::SlotType) -> Slot {
    match s {
        // An open type is one of objects.
        code::SlotType::Open { nullable } => Slot::new(Repr::Ref, nullable),
        code::SlotType::Fixed(t) => {
            let s = types
                .slot(t)
                .expect("an image names no type that it does not have");
            Slot::new(repr(s.repr), s.nullable)
        }
    }
}

fn repr(r: ty::Repr) -> Repr {
    let kind = match r {
        ty::Repr::Ref => return Repr::Ref,
        ty::Repr::Scalar(kind) => kind,
    };
    Repr::Scalar(match kind {
        ty::ScalarKind::Bool => ScalarKind::Bool,
        ty::ScalarKind::Int => ScalarKind::Int,
        ty::ScalarKind::Float => ScalarKind::Float,
        ty::ScalarKind::Time => ScalarKind::Time,
        ty::ScalarKind::Date => ScalarKind::Date,
        ty::ScalarKind::Duration => ScalarKind::Duration,
        ty::ScalarKind::Enum { cases } => ScalarKind::Enum { cases },
        ty::ScalarKind::Decimal => ScalarKind::Decimal,
        ty::ScalarKind::Uuid => ScalarKind::Uuid,
    })
}
