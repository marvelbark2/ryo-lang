//! What builds an object: a record literal, a constructor, and the conversion of
//! one record type to another.
//!
//! All values are there, those of the defaults too (§7.1(3)), before one
//! `new_object` takes them. So a failure on the way leaves nothing half built.
//!
//! Of two entries for one field the later one counts. The value of the other was
//! evaluated all the same, and is released.
//!
//! ## Alternatives rejected
//!
//! - **An empty object that is filled field by field**: it would have fields
//!   without a value, which the collector of a failure had to know.
//! - **A `field_get` for each field of a spread**: a field that is absent would
//!   come out as `null`.

use super::plain::{case_constant, operands};
use super::work::Fx;
use crate::lir::id::{FieldId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::FieldInit;
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lir::wire::List;
use crate::lower::{Cx, Value, call};
use ryo_base::{Span, Symbol};
use ryo_sema::hir::{ArgParam, ArgValue, BodyOwner, Call, ExprId, RecordEntry};
use ryo_sema::ty::{Field, Presence, Ty};

/// What a field gets.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) enum Given {
    /// A value.
    Value(Reg),
    /// What the field of another object holds.
    Of { record: Reg, field: FieldId },
}

/// What each field gets, by its place in the declaration.
pub(in crate::lower) type Fields = Vec<Option<Given>>;

pub(in crate::lower) async fn literal(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    entries: &[RecordEntry],
    defaults: &[u32],
) -> Value {
    let mark = f.cx().mark();
    let values: Vec<ExprId> = entries
        .iter()
        .map(|entry| match entry {
            RecordEntry::Field { value, .. } | RecordEntry::Spread(value) => *value,
        })
        .collect();
    let values = operands(f, &values).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let node = cx.body.expr(expr);
    let Some(fields) = cx.whole.calls.program().types.constructor_fields(node.ty) else {
        return cx.defect("a record of a type without fields");
    };
    let mut places = Places::of(fields);
    let mut given: Fields = vec![None; fields.len()];
    for (entry, value) in entries.iter().zip(values) {
        match entry {
            RecordEntry::Field { name, .. } => match places.of_name(name.symbol) {
                Some(place) => given[place] = Some(Given::Value(value)),
                None => return cx.defect("a field that its type does not have"),
            },
            RecordEntry::Spread(_) => spread(cx, value, fields, &mut given),
        }
    }
    let ty = cx.ty(node.ty)?;
    let dst = cx.owned(ty);
    build(cx, ty.ty, dst, fields, given, defaults, node.span)?;
    cx.finish(mark, dst)
}

/// Adds the fields of a record that is spread.
fn spread(cx: &Cx<'_, '_, '_>, record: Reg, fields: &[Field], given: &mut Fields) {
    let types = &cx.whole.calls.program().types;
    let own = cx.whole.image.types().fields(cx.type_of_reg(record).ty);
    let places: std::collections::HashMap<&str, usize> = fields
        .iter()
        .enumerate()
        .map(|(n, field)| (types.text(field.name), n))
        .collect();
    for (field, decl) in (0..).map(FieldId).zip(own) {
        let Some(&place) = places.get(&*decl.name) else {
            continue;
        };
        // One that can be absent does not stand for one that must be there.
        if !decl.optional || fields[place].is_optional() {
            given[place] = Some(Given::Of { record, field });
        }
    }
}

/// The places of fields by their names, in the order asked for as a rule.
struct Places<'f> {
    fields: &'f [Field],
    next: usize,
}

impl<'f> Places<'f> {
    fn of(fields: &'f [Field]) -> Places<'f> {
        Places { fields, next: 0 }
    }

    fn of_name(&mut self, name: Symbol) -> Option<usize> {
        let count = self.fields.len();
        let place = (0..count)
            .map(|n| (self.next + n) % count)
            .find(|&n| self.fields[n].name == name)?;
        self.next = place + 1;
        Some(place)
    }
}

/// The constructor of a record type, a case or an error, whose arguments are its
/// fields. `case` is the place of the case.
pub(in crate::lower) async fn constructor(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    call: &Call,
    of: Ty,
    case: Option<u32>,
) -> Value {
    let mark = f.cx().mark();
    let mut values = Vec::with_capacity(call.args.len());
    for arg in &call.args {
        let ArgValue::Expr(value) = arg.value else {
            return f.cx().defect("a field that gets no value");
        };
        values.push(value);
    }
    let values = operands(f, &values).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let node = cx.body.expr(expr);
    let types = &cx.whole.calls.program().types;
    let fields = match case {
        Some(case) => types.payload(of, case),
        None => types.constructor_fields(of),
    };
    let ty = cx.ty(node.ty)?;
    let made = match (case, cx.whole.image.types().kind(ty.ty)) {
        (Some(case), Some(Kind::PlainEnum { .. })) => {
            let value = case_constant(cx, ty.ty, case)?;
            return Some(cx.constant(value, ty));
        }
        (Some(case), Some(Kind::Enum { cases })) => match cases.get(case as usize) {
            Some(&ty) => ty,
            None => return cx.defect("a case that its enum does not have"),
        },
        _ => ty.ty,
    };
    let fields = fields.unwrap_or_default();
    let mut given: Fields = vec![None; fields.len()];
    for (arg, value) in call.args.iter().zip(values) {
        let place = match arg.param {
            ArgParam::Param(place) => given.get_mut(place as usize),
            _ => None,
        };
        match place {
            Some(place) => *place = Some(Given::Value(value)),
            None => return cx.defect("a field that its type does not have"),
        }
    }
    let dst = cx.owned(ty);
    build(cx, made, dst, fields, given, &call.defaults, node.span)?;
    cx.finish(mark, dst)
}

/// Fills `dst` with a new record that has what the fields of `value` hold, and
/// the defaults of `filled` (§5.11, row 7).
pub(in crate::lower) fn converted(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    ty: Ty,
    dst: Reg,
    filled: &[Symbol],
    span: Span,
) -> Option<()> {
    let types = &cx.whole.calls.program().types;
    let fields = types.fields(types.without_null(ty)).unwrap_or_default();
    let mut given: Fields = vec![None; fields.len()];
    spread(cx, value, fields, &mut given);
    let defaults: Vec<u32> = (0..)
        .zip(fields)
        .filter(|(_, field)| filled.contains(&field.name))
        .map(|(n, _)| n)
        .collect();
    let made = cx.type_of_reg(dst).ty;
    build(cx, made, dst, fields, given, &defaults, span)
}

/// Runs the defaults and builds the object. `None` if a default has no value.
fn build(
    cx: &mut Cx<'_, '_, '_>,
    ty: TypeId,
    dst: Reg,
    fields: &[Field],
    mut given: Fields,
    defaults: &[u32],
    span: Span,
) -> Option<()> {
    let types = &cx.whole.calls.program().types;
    for &place in defaults {
        let field = fields.get(place as usize)?;
        let Presence::Default(site) = field.presence() else {
            cx.defect("a default of a field that has none");
            return None;
        };
        let (site, args) = types.used_site(site);
        let wanted = cx.ty(field.ty)?;
        let mut earlier = |cx: &mut Cx<'_, '_, '_>, n: u32| match *given.get(n as usize)? {
            Some(Given::Value(reg)) => Some(reg),
            Some(Given::Of { record, field }) => Some(cx.field_of(record, field)),
            None => None,
        };
        let owner = BodyOwner::Site(site);
        let value = call::function::default(cx, owner, args, wanted, &mut earlier, span)?;
        given[place as usize] = Some(Given::Value(value));
    }
    let count = cx.whole.image.types().fields(ty).len();
    let mut inits = Vec::with_capacity(count);
    for n in 0..count {
        let place = place_of(cx, ty, n, fields);
        inits.push(match place.and_then(|place| given[place]) {
            Some(Given::Value(value)) => FieldInit::Value(cx.take(value)),
            Some(Given::Of { record, field }) => FieldInit::Of { record, field },
            None => FieldInit::Absent,
        });
    }
    let fields = List::of(&inits);
    cx.emit(Inst::NewObject { dst, ty, fields });
    Some(())
}

/// Which field of the declaration a field of the object is. They have one order,
/// but for a record type that is written in two.
fn place_of(cx: &Cx<'_, '_, '_>, ty: TypeId, n: usize, fields: &[Field]) -> Option<usize> {
    let types = &cx.whole.calls.program().types;
    let name = &*cx.whole.image.types().fields(ty)[n].name;
    let is_it = |field: &Field| types.text(field.name) == name;
    if fields.get(n).is_some_and(is_it) {
        return Some(n);
    }
    fields.iter().position(is_it)
}
