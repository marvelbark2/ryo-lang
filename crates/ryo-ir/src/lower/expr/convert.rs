//! The conversions of §5.11, and the checks of a refinement (§5.5).
//!
//! A check is made on a value before anybody else sees it. Its message is the
//! text after the `else` of an invariant, or the type that the value does not
//! fit, as the program writes it. *Interim:* the value itself is never in it: it
//! may be a secret.
//!
//! A conversion from one nullable type to another stands around a test for
//! `null`, but where it changes nothing in the register.
//!
//! ## Alternatives rejected
//!
//! - **One function for each refined type**, called where a value is checked: the
//!   position of the fault would be in that function.
//! - **A check as a branch and a `fault`**: `check` says what it is, and the
//!   optimiser may drop one that was proved.

use super::plain::{is_null_literal, null_test};
use super::record;
use super::work::Fx;
use crate::image::ConstValue;
use crate::lir::id::{ConstId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::rules::Env;
use crate::lir::ty::TyRef;
use crate::lower::{Cx, Value, call};
use ryo_base::Span;
use ryo_sema::hir::{Body, BodyOwner, Conversion, ExprId, ExprKind, UnaryOp};
use ryo_sema::ty::{Condition, Contents, Number, Ty};

pub(in crate::lower) async fn convert(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    operand: ExprId,
    conversion: &Conversion,
) -> Value {
    let mark = f.cx().mark();
    let (ty, span) = {
        let node = f.body().expr(expr);
        (node.ty, node.span)
    };
    if is_null_literal(f.body(), operand) {
        return null_of(&mut f.cx(), ty);
    }
    let value = f.value(operand).await;
    if matches!(conversion, Conversion::Discard) {
        f.cx().settle(mark);
        return None;
    }
    let value = value?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let from = cx.body.expr(operand).ty;
    if cx.is_null(operand) {
        // A name for `null`: nothing else can come of it.
        cx.settle(mark);
        return null_of(cx, ty);
    }
    match conversion {
        Conversion::Nullable => {
            let wanted = cx.ty(ty)?;
            let (src, dst) = cx.follow(value, wanted);
            cx.emit(Inst::ToNullable { dst, src });
            cx.finish(mark, dst)
        }
        Conversion::Unrefine | Conversion::ToError => Some(value),
        Conversion::Refine { proved } => {
            if !proved {
                checked(cx, value, ty, span);
            } else if !is_measured(cx.body, operand) {
                return cx.defect("a check that was left out and not made before");
            }
            Some(value)
        }
        Conversion::IntToDecimal => {
            let wanted = cx.ty(ty)?;
            let dst = through(cx, value, wanted, span, &mut |cx, value, dst| {
                cx.emit(Inst::IntToDec { dst, a: value });
            });
            cx.finish(mark, dst)
        }
        Conversion::RowToId => {
            let wanted = cx.ty(ty)?;
            let dst = row_to_id(cx, value, from, wanted, span)?;
            cx.part(mark, dst)
        }
        Conversion::Record { filled, .. } => {
            let wanted = cx.ty(ty)?;
            let mut found = true;
            let dst = through(cx, value, wanted, span, &mut |cx, value, dst| {
                found &= record::converted(cx, value, ty, dst, filled, span).is_some();
            });
            if !found {
                return None;
            }
            cx.finish(mark, dst)
        }
        Conversion::Discard => None,
    }
}

/// Whether an expression is a literal, or one with a `-` before it, of which the
/// checker knows whether it is what a refinement wants.
fn is_measured(body: &Body, mut expr: ExprId) -> bool {
    loop {
        expr = match &body.expr(expr).kind {
            ExprKind::Literal(_) => return true,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => return matches!(body.expr(*operand).kind, ExprKind::Literal(_)),
            ExprKind::Convert { operand, .. } => *operand,
            _ => return false,
        };
    }
}

fn null_of(cx: &mut Cx<'_, '_, '_>, ty: Ty) -> Value {
    let ty = cx.ty(ty)?;
    Some(cx.null(ty))
}

/// Makes a new value of one that is not `null`. If it is `null`, the new one is
/// so, too. `make` fills the register it is given, which is of the type without
/// `null`.
fn through(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    wanted: TyRef,
    span: Span,
    make: &mut dyn FnMut(&mut Cx<'_, '_, '_>, Reg, Reg),
) -> Reg {
    let ty = cx.type_of_reg(value);
    if !ty.nullable {
        let dst = cx.fresh(wanted);
        make(cx, value, dst);
        return dst;
    }
    let dst = cx.fresh(wanted.or_null());
    let (some, none, join) = (cx.func.block(), cx.func.block(), cx.func.block());
    let is = null_test(cx, value);
    cx.branch(is, none, some);
    cx.func.start(some);
    {
        let part = unwrapped(cx, value, span);
        let mark = cx.mark();
        let made = cx.fresh(wanted.not_null());
        make(cx, part, made);
        cx.keep(made);
        wrap(cx, dst, made);
        cx.settle(mark);
    }
    cx.jump(join);
    cx.func.start(none);
    let null = cx.null(wanted);
    cx.put(dst, null);
    cx.jump(join);
    cx.func.start(join);
    dst
}

/// Fills a register for a nullable value with one that is not `null`.
pub(in crate::lower) fn wrap(cx: &mut Cx<'_, '_, '_>, dst: Reg, value: Reg) {
    let ty = cx.type_of_reg(dst);
    if !cx.is_counted(ty) || cx.is_temporary(value) {
        let (src, _) = cx.given(value);
        cx.emit(Inst::ToNullable { dst, src });
        return;
    }
    let part = cx.part_of(value, ty);
    let src = crate::lir::reg::Use::read(value);
    cx.emit(Inst::ToNullable { dst: part, src });
    cx.put(dst, part);
}

/// Fills a register for a value that is not `null` with a nullable one that is
/// known not to be.
pub(in crate::lower) fn unwrap_into(cx: &mut Cx<'_, '_, '_>, dst: Reg, value: Reg, span: Span) {
    let ty = cx.type_of_reg(dst);
    if !cx.is_counted(ty) || cx.is_temporary(value) {
        let (src, _) = cx.given(value);
        cx.emit_at(span, Inst::FromNullable { dst, src });
        return;
    }
    let part = unwrapped(cx, value, span);
    cx.put(dst, part);
}

/// A nullable value that is known not to be `null`, without taking its count.
pub(in crate::lower) fn unwrapped(cx: &mut Cx<'_, '_, '_>, value: Reg, span: Span) -> Reg {
    let ty = cx.type_of_reg(value);
    if !ty.nullable {
        return value;
    }
    let dst = cx.part_of(value, ty.not_null());
    let src = crate::lir::reg::Use::read(value);
    cx.emit_at(span, Inst::FromNullable { dst, src });
    dst
}

impl Cx<'_, '_, '_> {
    /// How an instruction is given a value: moved if it is a temporary, which is
    /// said beside it, and else read.
    pub(in crate::lower) fn given(&mut self, value: Reg) -> (crate::lir::reg::Use, bool) {
        if self.is_temporary(value) {
            (crate::lir::reg::Use::take(self.take(value)), true)
        } else {
            (crate::lir::reg::Use::read(value), false)
        }
    }
}

/// The key of a row, `null` for a row that is `null`.
fn row_to_id(
    cx: &mut Cx<'_, '_, '_>,
    row: Reg,
    from: Ty,
    wanted: TyRef,
    span: Span,
) -> Option<Reg> {
    let key = key_name(cx, from)?;
    if !cx.type_of_reg(row).nullable {
        return key_of(cx, row, key, wanted);
    }
    let mut found = true;
    let dst = through(cx, row, wanted, span, &mut |cx, row, dst| match key_of(
        cx,
        row,
        key,
        wanted.not_null(),
    ) {
        Some(part) => cx.put(dst, part),
        None => found = false,
    });
    cx.keep(dst);
    found.then_some(dst)
}

/// The name of the field with the key of a row.
fn key_name<'p>(cx: &mut Cx<'_, '_, 'p>, row: Ty) -> Option<&'p str> {
    use ryo_sema::ty::TableKey;
    let types = &cx.whole.calls.program().types;
    let table = types.row_table(types.without_null(row));
    let Some(table) = table.and_then(|table| types.table(table)) else {
        cx.defect("a row of no table");
        return None;
    };
    Some(match table.key {
        TableKey::Generated => "id",
        TableKey::Column(n) => {
            let column = table.columns.get(n as usize)?;
            types.text(column.name)
        }
    })
}

fn key_of(cx: &mut Cx<'_, '_, '_>, row: Reg, key: &str, wanted: TyRef) -> Option<Reg> {
    let Some(field) = cx.field_named(row, key) else {
        cx.defect("a row without its key");
        return None;
    };
    let dst = cx.part_of(row, wanted);
    cx.emit(Inst::FieldGet {
        dst,
        object: row,
        field,
    });
    Some(dst)
}

/// What an element of a list, or a key of a map, is where `x in c` compares it
/// with `x`: by rows 3 to 5 of §5.11.
pub(in crate::lower) fn as_looked_for(
    cx: &mut Cx<'_, '_, '_>,
    item: Reg,
    from: Ty,
    wanted: TyRef,
    span: Span,
) -> Option<Reg> {
    let given = cx.type_of_reg(item);
    let types = cx.whole.image.types();
    if types.accepts_use(given, wanted) || types.accepts_use(wanted, given) {
        return Some(item);
    }
    let is_same = types.accepts(wanted.ty, given.ty) || types.accepts(given.ty, wanted.ty);
    let inner = TyRef {
        nullable: given.nullable,
        ..wanted
    };
    let item = if is_same {
        item
    } else if given.ty == TypeId::INT && wanted.ty == TypeId::DECIMAL {
        let dst = through(cx, item, inner, span, &mut |cx, value, dst| {
            cx.emit(Inst::IntToDec { dst, a: value });
        });
        cx.keep(dst);
        dst
    } else {
        row_to_id(cx, item, from, inner, span)?
    };
    if cx.type_of_reg(item).nullable == wanted.nullable {
        return Some(item);
    }
    let (src, dst) = cx.follow(item, wanted);
    cx.emit(Inst::ToNullable { dst, src });
    cx.keep(dst);
    Some(dst)
}

pub(in crate::lower) async fn narrow(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    operand: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let value = f.value(operand).await?;
    let mut cx = f.cx();
    let ty = cx.type_of_reg(value);
    if !ty.nullable {
        return Some(value);
    }
    let (src, dst) = cx.follow(value, ty.not_null());
    let span = cx.body.expr(expr).span;
    cx.emit_at(span, Inst::FromNullable { dst, src });
    cx.finish(mark, dst)
}

/// Checks a value against the conditions of a type, in order. `null` fits.
pub(in crate::lower) fn checked(cx: &mut Cx<'_, '_, '_>, value: Reg, ty: Ty, span: Span) {
    let types = &cx.whole.calls.program().types;
    let ty = types.without_null(ty);
    if types.conditions(ty).len() == 0 {
        return;
    }
    if !cx.type_of_reg(value).nullable {
        checked_some(cx, value, ty, span);
        return;
    }
    let (some, join) = (cx.func.block(), cx.func.block());
    let is = null_test(cx, value);
    cx.branch(is, join, some);
    cx.func.start(some);
    let part = unwrapped(cx, value, span);
    checked_some(cx, part, ty, span);
    cx.jump(join);
    cx.func.start(join);
}

fn checked_some(cx: &mut Cx<'_, '_, '_>, value: Reg, ty: Ty, span: Span) {
    let types = &cx.whole.calls.program().types;
    for condition in types.conditions(ty) {
        checked_by(cx, value, ty, condition, span);
    }
}

/// Checks a value against one condition of a type.
pub(in crate::lower) fn checked_by(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    ty: Ty,
    condition: &Condition,
    span: Span,
) {
    let message = message(cx, ty, condition);
    tests(cx, value, condition, span, &mut |cx, cond| {
        cx.emit_at(span, Inst::Check { cond, message });
    });
}

/// What a check says when it fails.
pub(in crate::lower) fn message(cx: &mut Cx<'_, '_, '_>, ty: Ty, condition: &Condition) -> ConstId {
    let types = &cx.whole.calls.program().types;
    if let Condition::Invariant(site) = condition {
        let (site, _) = types.used_site(*site);
        let owner = cx.whole.calls.program().sites()[site].owner;
        if let Some(Contents::Record(record)) = types.contents(owner) {
            let line = record.invariants.iter().find(|line| line.site == site);
            if let Some(line) = line.filter(|line| !line.message.is_empty()) {
                return cx.whole.str_const(&line.message);
            }
        }
    }
    let text = types.show(types.without_null(ty)).to_string();
    cx.whole.str_const(&text)
}

/// Asks whether a value meets a condition: one `bool` for each question, handed
/// on before the next is asked.
pub(in crate::lower) fn tests(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    condition: &Condition,
    span: Span,
    then: &mut dyn FnMut(&mut Cx<'_, '_, '_>, Reg),
) {
    match condition {
        Condition::Range {
            low,
            high,
            inclusive,
        } => {
            let low = low.map(|low| number(cx, low));
            bounds(cx, value, low, high.as_ref(), *inclusive, then);
        }
        Condition::Count {
            low,
            high,
            inclusive,
        } => {
            let len = cx.plain(TypeId::INT);
            cx.emit(Inst::Len { dst: len, value });
            let low = low.map(|low| cx.int(low));
            let high = high.map(Number::Int);
            bounds(cx, len, low, high.as_ref(), *inclusive, then);
        }
        Condition::Scale(most) => {
            let places = cx.plain(TypeId::INT);
            cx.emit(Inst::DecPlaces { dst: places, value });
            let most = Number::Int(i64::from(*most));
            bounds(cx, places, None, Some(&most), true, then);
        }
        Condition::Pattern(text) => {
            let text = cx.whole.calls.program().types.text(*text);
            let pattern = cx.whole.pattern(text);
            let dst = cx.plain(TypeId::BOOL);
            cx.emit(Inst::Matches {
                dst,
                text: value,
                pattern,
            });
            then(cx, dst);
        }
        Condition::Invariant(site) => {
            let types = &cx.whole.calls.program().types;
            let (site, args) = types.used_site(*site);
            let owner = BodyOwner::Site(site);
            match call::function::instance(cx, owner, args) {
                Some(body) => {
                    if let Some(holds) = call::function::call_body(cx, body, &[value], span) {
                        then(cx, holds);
                    }
                }
                None => {
                    cx.defect("a condition without a body");
                }
            }
        }
    }
}

fn bounds(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    low: Option<Reg>,
    high: Option<&Number>,
    inclusive: bool,
    then: &mut dyn FnMut(&mut Cx<'_, '_, '_>, Reg),
) {
    if let Some(low) = low {
        let dst = cx.plain(TypeId::BOOL);
        cx.emit(Inst::Le {
            dst,
            a: low,
            b: value,
        });
        then(cx, dst);
    }
    if let Some(high) = high {
        let high = number(cx, *high);
        let dst = cx.plain(TypeId::BOOL);
        let (a, b) = (value, high);
        cx.emit(if inclusive {
            Inst::Le { dst, a, b }
        } else {
            Inst::Lt { dst, a, b }
        });
        then(cx, dst);
    }
}

fn number(cx: &mut Cx<'_, '_, '_>, number: Number) -> Reg {
    let (ty, value) = match number {
        Number::Int(n) => (TypeId::INT, ConstValue::Int(n)),
        Number::Decimal(n) => (TypeId::DECIMAL, ConstValue::Decimal(n)),
        Number::Float(n) => (TypeId::FLOAT, ConstValue::Float(n.get().to_bits())),
        Number::Duration(n) => (TypeId::DURATION, ConstValue::Duration(n)),
    };
    let value = cx.constant_of(ty, value);
    cx.constant(value, ty)
}
