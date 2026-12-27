//! `T.parse(text)` (§5.13(4)).
//!
//! The text is read as a value of the type without its refinements, and then the
//! conditions are asked, each for itself, so that what is thrown names all that
//! does not hold. That is the library's `Invalid`, with one `FieldError` for
//! each. *Interim:* its `field` is empty, its `message` is the type as the
//! program writes it, and its `code` is, in this order, `type`; `range`, for the
//! limits of a number and for its scale; `length`; `pattern`.
//!
//! *Interim:* the code for `99999999999999999999` as an `int` is `type`, where
//! `range` would say more: `parse` tells only whether it has found a value.
//!
//! Every `FieldError` is a constant, and the list of them grows in blocks that
//! nobody comes to if all is well.
//!
//! ## Alternatives rejected
//!
//! - **The first condition that fails**, alone: a form would show one mistake at
//!   a time.
//! - **A codec**: its answer is a failure too, but one with the path of a field,
//!   and with a plan for every type that is parsed.

use super::super::expr::convert::{message, tests};
use super::super::expr::plain::{null_test, operands};
use super::super::expr::work::Fx;
use super::super::{Cx, Lowering, Value};
use super::only;
use crate::image::ConstValue;
use crate::lir::id::{ConstId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::FieldInit;
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_sema::calls::library::library_def;
use ryo_sema::hir::{Call, ExprId};
use ryo_sema::ty::{Condition, Ty};

/// The error that is thrown, and what is in it.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Invalid {
    error: TypeId,
    /// The type of its list.
    pub(in crate::lower) list: TypeId,
    /// The type of an item of the list.
    pub(in crate::lower) item: TypeId,
}

impl Lowering<'_, '_> {
    pub(in crate::lower) fn invalid(&mut self) -> Option<Invalid> {
        if let Some(known) = self.made.invalid {
            return Some(known);
        }
        let def = library_def(self.calls.program(), "Invalid")?;
        let error = self.error_type(def)?;
        let types = self.image.types();
        let mut fields = types.fields(error).iter();
        let list = fields.find(|field| &*field.name == "errors")?.ty.ty;
        let Some(Kind::List { elem }) = types.kind(list) else {
            return None;
        };
        let item = elem.ty;
        let known = Invalid { error, list, item };
        self.made.invalid = Some(known);
        Some(known)
    }
}

pub(super) async fn parse(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId, call: &Call, of: Ty) -> Value {
    let mark = f.cx().mark();
    let Some(text) = only(call) else {
        return f.cx().defect("a `parse` without a text");
    };
    let text = operands(f, &[text]).await?[0];
    let mut cx = f.cx();
    let cx = &mut **cx;
    let span = cx.body.expr(expr).span;
    let ty = cx.ty(of)?.not_null();
    let Some(invalid) = cx.whole.invalid() else {
        return cx.defect("a library without `Invalid`");
    };
    let found = cx.fresh(ty.or_null());
    cx.emit(Inst::Parse { dst: found, text });
    cx.keep(found);
    let (good, bad) = (cx.func.block(), cx.func.block());
    let is = null_test(cx, found);
    cx.branch(is, bad, good);
    cx.func.start(bad);
    let types = &cx.whole.calls.program().types;
    let what = types.show(types.without_null(of)).to_string();
    let what = cx.whole.str_const(&what);
    let item = field_error(cx, invalid, "type", what)?;
    let one = cx.constant_of(invalid.list, ConstValue::List([item].into()));
    let one = cx.constant(one, invalid.list);
    let one = cx.retained(one);
    throw(cx, invalid, one, span)?;
    cx.func.start(good);
    let (src, value) = cx.follow(found, ty);
    cx.emit_at(span, Inst::FromNullable { dst: value, src });
    let value = cx.finish(mark, value);
    conditions(cx, value?, of, invalid, span)?;
    value
}

/// Asks all conditions of the type, and throws if one does not hold.
fn conditions(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    of: Ty,
    invalid: Invalid,
    span: Span,
) -> Option<()> {
    let types = &cx.whole.calls.program().types;
    let mut asked: Vec<(&str, &Condition)> = Vec::new();
    for condition in types.conditions(of) {
        let code = match condition {
            Condition::Range { .. } | Condition::Scale(_) => "range",
            Condition::Count { .. } => "length",
            Condition::Pattern(_) => "pattern",
            Condition::Invariant(_) => {
                // Only a record has one, and none is read from a text.
                cx.defect("a `parse` of a type with an invariant");
                return None;
            }
        };
        asked.push((code, condition));
    }
    if asked.is_empty() {
        return Some(());
    }
    let place = |code: &str| {
        ["range", "length", "pattern"]
            .iter()
            .position(|&c| c == code)
    };
    asked.sort_by_key(|&(code, _)| place(code));
    let none = cx.constant_of(invalid.list, ConstValue::List(Box::default()));
    let none = cx.constant(none, invalid.list);
    let errors = cx.retained(none);
    for (code, condition) in asked {
        let what = message(cx, of, condition);
        let item = field_error(cx, invalid, code, what)?;
        tests(cx, value, condition, span, &mut |cx, holds| {
            let (next, add) = (cx.func.block(), cx.func.block());
            cx.branch(holds, next, add);
            cx.func.start(add);
            let item = cx.constant(item, invalid.item);
            let item = cx.retained(item);
            cx.emit_at(
                span,
                Inst::ListAppend {
                    list: errors,
                    value: item,
                },
            );
            cx.jump(next);
            cx.func.start(next);
        });
    }
    let count = cx.plain(TypeId::INT);
    cx.emit(Inst::Len {
        dst: count,
        value: errors,
    });
    let zero = cx.int(0);
    let is_empty = cx.plain(TypeId::BOOL);
    cx.emit(Inst::Eq {
        dst: is_empty,
        a: count,
        b: zero,
    });
    let (good, bad) = (cx.func.block(), cx.func.block());
    cx.branch(is_empty, good, bad);
    cx.func.start(bad);
    throw(cx, invalid, errors, span)?;
    cx.func.start(good);
    cx.emit(Inst::Release { value: errors });
    Some(())
}

/// The constant for one mistake.
fn field_error(
    cx: &mut Cx<'_, '_, '_>,
    invalid: Invalid,
    code: &str,
    message: ConstId,
) -> Option<ConstId> {
    let code = cx.whole.str_const(code);
    let none = cx.whole.str_const("");
    let mut fields = Vec::new();
    for field in cx.whole.image.types().fields(invalid.item) {
        fields.push(match &*field.name {
            "field" => Some(none),
            "code" => Some(code),
            "message" => Some(message),
            _ if field.optional => None,
            _ => {
                cx.defect("a `FieldError` with more in it");
                return None;
            }
        });
    }
    Some(cx.constant_of(invalid.item, ConstValue::Object(fields.into())))
}

/// Throws the error with this list, whose count it takes.
pub(in crate::lower) fn throw(
    cx: &mut Cx<'_, '_, '_>,
    invalid: Invalid,
    errors: Reg,
    span: Span,
) -> Option<()> {
    let ty = invalid.error;
    let mut fields = Vec::new();
    for field in cx.whole.image.types().fields(ty) {
        fields.push(match &*field.name {
            "errors" => FieldInit::Value(errors),
            _ if field.optional => FieldInit::Absent,
            _ => {
                cx.defect("an `Invalid` with more in it");
                return None;
            }
        });
    }
    let error = cx.owned(ty);
    let fields = List::of(&fields);
    cx.emit(Inst::NewObject {
        dst: error,
        ty,
        fields,
    });
    cx.emit_at(span, Inst::Throw { error });
    Some(())
}
