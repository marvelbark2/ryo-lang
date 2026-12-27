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
use ryo_sema::ty::{Contents, DefId, Field, Presence, Ty, Types};
use std::collections::{HashMap, HashSet};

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
    let types = &cx.whole.calls.program().types;
    let Some(fields) = types.constructor_fields(node.ty) else {
        return cx.defect("a record of a type without fields");
    };
    let mut places = Places::of(types, fields);
    let mut given: Fields = vec![None; fields.len()];
    for (entry, value) in entries.iter().zip(values) {
        match entry {
            RecordEntry::Field { name, .. } => match places.of_name(types.text(name.symbol)) {
                Some(place) if matches!(given[place], Some(Given::Value(_))) => {
                    return cx.defect("a field that is given twice");
                }
                Some(place) => given[place] = Some(Given::Value(value)),
                None => return cx.defect("a field that its type does not have"),
            },
            RecordEntry::Spread(_) => spread(cx, value, &mut places, &mut given),
        }
    }
    let ty = cx.ty(node.ty)?;
    let dst = cx.owned(ty);
    build(cx, ty.ty, dst, fields, given, defaults, node.span)?;
    cx.finish(mark, dst)
}

/// Adds the fields of a record that is spread.
fn spread(cx: &Cx<'_, '_, '_>, record: Reg, places: &mut Places<'_>, given: &mut Fields) {
    let own = cx.whole.image.types().fields(cx.type_of_reg(record).ty);
    for (field, decl) in (0..).map(FieldId).zip(own) {
        let Some(place) = places.of_name(&decl.name) else {
            continue;
        };
        // One that can be absent does not stand for one that must be there.
        if !decl.optional || places.fields[place].is_optional() {
            given[place] = Some(Given::Of { record, field });
        }
    }
}

/// How many fields are looked through for a name, and not put into a map before.
const FEW: usize = 16;

/// The places of the fields of a declaration by their names. As a rule they are
/// asked for in their order.
struct Places<'f> {
    types: &'f Types,
    fields: &'f [Field],
    next: usize,
    /// All of them, once one of many was asked for out of order.
    known: Option<HashMap<&'f str, usize>>,
}

impl<'f> Places<'f> {
    fn of(types: &'f Types, fields: &'f [Field]) -> Places<'f> {
        Places {
            types,
            fields,
            next: 0,
            known: None,
        }
    }

    fn of_name(&mut self, name: &str) -> Option<usize> {
        let (types, fields) = (self.types, self.fields);
        let is_it = |field: &Field| types.text(field.name) == name;
        let place = if fields.get(self.next).is_some_and(is_it) {
            self.next
        } else if fields.len() <= FEW {
            fields.iter().position(is_it)?
        } else {
            let known = self.known.get_or_insert_with(|| {
                let names = fields.iter().map(|field| types.text(field.name));
                names.zip(0..).collect()
            });
            *known.get(name)?
        };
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
    spread(cx, value, &mut Places::of(types, fields), &mut given);
    let filled: HashSet<Symbol> = filled.iter().copied().collect();
    let defaults: Vec<u32> = (0..)
        .zip(fields)
        .filter(|(_, field)| filled.contains(&field.name))
        .map(|(n, _)| n)
        .collect();
    let made = cx.type_of_reg(dst).ty;
    build(cx, made, dst, fields, given, &defaults, span)
}

/// Makes an error of the library, of which every field has a default or may be
/// absent.
pub(in crate::lower) fn by_default(cx: &mut Cx<'_, '_, '_>, error: DefId, span: Span) -> Value {
    let types = &cx.whole.calls.program().types;
    let fields = match types.contents(error) {
        Some(Contents::Error(error)) => types.fields(error.fields).unwrap_or_default(),
        _ => return cx.defect("an error of the library that is none"),
    };
    let defaults = (0..).zip(fields);
    let defaults = defaults.filter(|(_, f)| matches!(f.presence(), Presence::Default(_)));
    let defaults: Vec<u32> = defaults.map(|(n, _)| n).collect();
    let Some(ty) = cx.whole.error_type(error) else {
        return cx.defect("an error of the library without a type");
    };
    let mark = cx.mark();
    let dst = cx.owned(ty);
    build(
        cx,
        ty,
        dst,
        fields,
        vec![None; fields.len()],
        &defaults,
        span,
    )?;
    cx.finish(mark, dst)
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
        let Some(field) = fields.get(place as usize) else {
            cx.defect("a default of a field that is not there");
            return None;
        };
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
    // A record type that is written twice can have them in another order.
    let mut places = Places::of(types, fields);
    let own = cx.whole.image.types().fields(ty).iter();
    let own: Vec<Option<usize>> = own.map(|field| places.of_name(&field.name)).collect();
    let mut inits = Vec::with_capacity(own.len());
    for place in own {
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
