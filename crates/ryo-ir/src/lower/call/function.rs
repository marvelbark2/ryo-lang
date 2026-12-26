//! Calls of functions of the program, and defaults.
//!
//! # A default
//!
//! It is a function of its own, that of the body of its site or of its entry. It
//! is called for each call that leaves the parameter out, after all that is
//! written there, with the values of the earlier parameters that it names.
//!
//! A default that is a literal is put in place: its value is the same constant
//! wherever it stands. That is also how a default is lowered whose body still
//! names a type parameter, which can only be `null` of an optional parameter: its
//! type is that of the parameter in this call.
//!
//! ## Alternatives rejected
//!
//! - **The body of a default written out at each call**: its positions are those
//!   of another file, and its locals would have to be told from those around.

use super::super::expr::plain::{literal_constant, operands};
use super::super::expr::work::Fx;
use super::super::{Cx, Lowering, Value};
use crate::lir::id::{FuncId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::TyRef;
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_sema::calls::Unit;
use ryo_sema::hir::{
    ArgParam, ArgValue, Body, BodyId, BodyOwner, Call, Conversion, ExprId, ExprKind, Literal,
    LiteralKind, LocalOrigin,
};
use ryo_sema::ty::{DefId, ParamDefault, Ty};

/// The body of something with these type arguments. What names none of them has
/// one body for all.
pub(in crate::lower) fn instance(
    cx: &Cx<'_, '_, '_>,
    owner: BodyOwner,
    args: &[Ty],
) -> Option<BodyId> {
    let program = cx.whole.calls.program();
    let own = program.body_of(owner, args);
    own.or_else(|| program.body_of(owner, &[]))
}

/// The number that a parameter of a body has in the declaration that it is of.
pub(super) fn number_of(body: &Body, param: usize) -> u32 {
    match body.local(body.params[param]).origin {
        LocalOrigin::Param(n) | LocalOrigin::Earlier(n) => n,
        _ => param as u32,
    }
}

impl Lowering<'_, '_> {
    /// The parameters of a body, by their places in the function: in the order of
    /// their numbers.
    pub(super) fn params_of(&self, body: &Body) -> Vec<usize> {
        let mut params: Vec<usize> = (0..body.params.len()).collect();
        params.sort_by_key(|&n| number_of(body, n));
        params
    }
}

/// The values of the arguments of a call, in the order written, each beside its
/// place among them. An argument of the type `void` has none, and neither has the
/// name of a type or of a job.
pub(super) async fn arguments(f: Fx<'_, '_, '_, '_, '_>, call: &Call) -> Option<Vec<Option<Reg>>> {
    let mut exprs = Vec::with_capacity(call.args.len());
    let mut places = Vec::with_capacity(call.args.len());
    let mut given = vec![None; call.args.len()];
    for (place, arg) in call.args.iter().enumerate() {
        let ArgValue::Expr(value) = arg.value else {
            continue;
        };
        let is_void = f.body().expr(value).ty == Ty::VOID;
        exprs.push(value);
        places.push((place, is_void));
    }
    if places.iter().all(|&(_, is_void)| !is_void) {
        let values = operands(f, &exprs).await?;
        for (&(place, _), value) in places.iter().zip(values) {
            given[place] = Some(value);
        }
        return Some(given);
    }
    let last = *exprs.last()?;
    let mut is_whole = true;
    for (&expr, &(place, is_void)) in exprs.iter().zip(&places) {
        match f.value(expr).await {
            Some(value) => given[place] = Some(f.cx().until(value, expr, last)),
            None => is_whole &= is_void,
        }
    }
    is_whole.then_some(given)
}

/// A call of a function, a component or a job.
pub(super) async fn function(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    call: &Call,
    def: DefId,
    type_args: &[Ty],
) -> Value {
    let mark = f.cx().mark();
    let given = arguments(f, call).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let span = cx.body.expr(expr).span;
    let Some(signature) = cx.whole.calls.program().def(def).kind.signature() else {
        return cx.defect("a call of what is no function");
    };
    let mut values = vec![None; signature.params.len()];
    for (arg, value) in call.args.iter().zip(given?) {
        if let ArgParam::Param(n) = arg.param
            && let Some(place) = values.get_mut(n as usize)
        {
            *place = value;
        }
    }
    for &n in &call.defaults {
        let Some(param) = signature.params.get(n as usize) else {
            return cx.defect("a default of a parameter that is not there");
        };
        let ParamDefault::Site(site) = param.default else {
            return cx.defect("a default of a parameter that has none");
        };
        let owner = BodyOwner::Site(site);
        let value = default_for(cx, owner, type_args, param.ty(), &values, span)?;
        values[n as usize] = Some(value);
    }
    let Some(body) = instance(cx, BodyOwner::Def(def), type_args) else {
        return cx.defect("a call of a function without a body");
    };
    let value = call_with(cx, body, &values, span);
    cx.leave_with(mark, value)
}

/// A default whose parameter has a type that may name type parameters.
pub(super) fn default_for(
    cx: &mut Cx<'_, '_, '_>,
    owner: BodyOwner,
    args: &[Ty],
    ty: Option<Ty>,
    values: &[Option<Reg>],
    span: Span,
) -> Option<Reg> {
    let Some(ty) = ty else {
        cx.defect("a default of a parameter that has no type");
        return None;
    };
    let Some(wanted) = cx.whole.type_in(ty, args).value() else {
        cx.defect("a default of a parameter that has no type");
        return None;
    };
    let mut earlier = |_: &mut Cx<'_, '_, '_>, n: u32| *values.get(n as usize)?;
    default(cx, owner, args, wanted, &mut earlier, span)
}

/// The value of a default. `earlier` has the values of the parameters or fields
/// before it, by their numbers; it is asked for those that the default names, and
/// says `None` for an optional field that is absent.
pub(in crate::lower) fn default(
    cx: &mut Cx<'_, '_, '_>,
    owner: BodyOwner,
    args: &[Ty],
    wanted: TyRef,
    earlier: &mut dyn FnMut(&mut Cx<'_, '_, '_>, u32) -> Option<Reg>,
    span: Span,
) -> Option<Reg> {
    let Some(id) = instance(cx, owner, args) else {
        cx.defect("a default without a body");
        return None;
    };
    let body = cx.whole.calls.program().body(id);
    if let Some((literal, ty)) = in_place(body) {
        if literal.kind == LiteralKind::Null {
            return Some(cx.null(wanted));
        }
        let ty = cx.ty(ty)?;
        let ty = TyRef {
            nullable: wanted.nullable,
            ..ty
        };
        let value = literal_constant(cx, ty, literal)?;
        return Some(cx.constant(value, ty));
    }
    let mut values = Vec::with_capacity(body.params.len());
    for n in cx.whole.params_of(body) {
        let Some(ty) = cx.ty(body.local(body.params[n]).ty) else {
            continue;
        };
        let value = earlier(cx, number_of(body, n));
        values.push(cx.fitting(value, ty)?);
    }
    call_body(cx, id, &values, span)
}

/// The literal that a body consists of, with its type, if it is one.
fn in_place(body: &Body) -> Option<(&Literal, Ty)> {
    let mut at = body.root;
    loop {
        let node = body.expr(at);
        match &node.kind {
            ExprKind::Literal(literal) => {
                let is_text = matches!(literal.kind, LiteralKind::Sql | LiteralKind::Sh);
                return (!is_text).then_some((literal, node.ty));
            }
            ExprKind::Convert {
                operand,
                conversion:
                    Conversion::Nullable | Conversion::Unrefine | Conversion::Refine { proved: true },
            } => at = *operand,
            _ => return None,
        }
    }
}

impl Cx<'_, '_, '_> {
    /// A value where one of this type is wanted that may be `null`, or is absent.
    fn fitting(&mut self, value: Option<Reg>, wanted: TyRef) -> Option<Reg> {
        let Some(value) = value else {
            if wanted.nullable {
                return Some(self.null(wanted));
            }
            self.nothing();
            return None;
        };
        if self.type_of_reg(value).nullable || !wanted.nullable {
            return Some(value);
        }
        // The value itself is still wanted where it stands.
        let dst = self.part_of(value, wanted);
        let src = Use::read(value);
        self.emit(Inst::ToNullable { dst, src });
        Some(dst)
    }
}

/// Calls the function of a body with the values of the parameters of its
/// declaration, by their numbers.
pub(super) fn call_with(
    cx: &mut Cx<'_, '_, '_>,
    id: BodyId,
    values: &[Option<Reg>],
    span: Span,
) -> Value {
    let body = cx.whole.calls.program().body(id);
    let mut args = Vec::with_capacity(body.params.len());
    for n in cx.whole.params_of(body) {
        match values.get(number_of(body, n) as usize) {
            Some(&Some(value)) => args.push(value),
            // One of the type `void` takes none.
            _ if cx.ty(body.local(body.params[n]).ty).is_none() => {}
            _ => return cx.defect("a parameter without a value"),
        }
    }
    call_body(cx, id, &args, span)
}

/// Calls the function of a body. All arguments are borrowed.
pub(in crate::lower) fn call_body(
    cx: &mut Cx<'_, '_, '_>,
    id: BodyId,
    args: &[Reg],
    span: Span,
) -> Value {
    let Some(&func) = cx.whole.funcs.get(&Unit::Body(id)) else {
        // Its kind is one of those that another task lowers.
        return cx.lacks("data", span);
    };
    let result = cx.whole.calls.program().body(id).result;
    call_func(cx, func, args, result == Ty::NEVER, span)
}

/// Calls a function, in the form that it has.
pub(super) fn call_func(
    cx: &mut Cx<'_, '_, '_>,
    func: FuncId,
    args: &[Reg],
    is_never: bool,
    span: Span,
) -> Value {
    let signature = cx.whole.image.signature(func);
    let (result, suspending) = match signature {
        Some(signature) => (signature.results.first().copied(), signature.suspending),
        None => return cx.defect("a call of a function that was not declared"),
    };
    let dst = result.map(|ty| cx.fresh(ty));
    let args: Vec<Use> = args.iter().map(|&reg| Use::read(reg)).collect();
    let (results, args) = (List::of(dst.as_slice()), List::of(&args));
    cx.emit_at(
        span,
        if suspending {
            Inst::CallWait {
                results,
                func,
                args,
            }
        } else {
            Inst::Call {
                results,
                func,
                args,
            }
        },
    );
    if is_never {
        cx.never(span, "a function of the type `never` came back");
        return None;
    }
    cx.made(dst?)
}

/// The type of the function object that a function takes first.
pub(super) fn environment_of(whole: &Lowering<'_, '_>, func: FuncId) -> Option<TypeId> {
    let signature = whole.image.signature(func)?;
    signature.params.first().map(|param| param.ty.ty)
}
