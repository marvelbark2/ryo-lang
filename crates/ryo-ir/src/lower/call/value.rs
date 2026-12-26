//! Function values (§8.5), and `parallel` (§11.6).
//!
//! What a value runs gets the function object, and then the arguments. For a
//! lambda it is the lambda's own function. For a named function, or a function of
//! the library, it is one that is added: it leaves the object alone and calls the
//! other with the rest. There is one for each instance that is used as a value,
//! and one constant, wherever and however often that is. It can always wait,
//! since whoever calls a value takes it that it does.
//!
//! What captures nothing is a constant, too: nobody can tell two of its values
//! apart.
//!
//! ## Alternatives rejected
//!
//! - **Two ways into each function**, one with an object: a function that nobody
//!   uses as a value would have both.
//! - **One added function for each place** where the name stands: as many copies
//!   as there are routes with the same middleware.

use super::super::expr::plain::operands;
use super::super::expr::work::Fx;
use super::super::flow::pattern;
use super::super::{Cx, Value};
use super::function::{environment_of, instance};
use super::library::Entered;
use super::unit::declare;
use crate::image::{ConstValue, Constant};
use crate::lir::abi::FaultKind;
use crate::lir::builder::FuncBuilder;
use crate::lir::func::FuncKind;
use crate::lir::id::{Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::Branch as Runs;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::{Kind, Ret, TyRef};
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_sema::calls::Unit;
use ryo_sema::hir::{ArgValue, BodyOwner, Branch, Call, ExprId, LambdaId};
use ryo_sema::ty::{DefId, EntryRef, Ty};

/// What a function is of which a value is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Target {
    /// One of the program.
    Function(DefId),
    /// One of the library.
    Entry(EntryRef),
}

/// Which function a value is of: what it is, and the type arguments.
pub(super) type Key = (Target, Box<[Ty]>);

/// A lambda, with what it captures as it is now.
pub(in crate::lower) fn lambda(cx: &mut Cx<'_, '_, '_>, lambda: LambdaId) -> Value {
    let node = cx.body.lambda(lambda);
    let func = cx.whole.funcs.get(&Unit::Lambda(cx.id, lambda)).copied();
    let own = func.and_then(|func| Some((func, environment_of(cx.whole, func)?)));
    let Some((func, own)) = own else {
        return cx.defect("a lambda without a function");
    };
    let ty = match cx.whole.image.types().kind(own) {
        Some(Kind::Closure { function, .. }) => *function,
        _ => own,
    };
    let record = cx.record_in(own, node);
    if node.captures.is_empty() && record.is_none() {
        let value = cx.constant_of(own, ConstValue::Function(func));
        return Some(cx.constant(value, ty));
    }
    let mut captures = Vec::with_capacity(node.captures.len());
    for local in &node.captures {
        let Some(&reg) = cx.locals.get(local) else {
            return cx.nothing();
        };
        captures.push(cx.take(reg));
    }
    if record.is_some() {
        let Some(record) = cx.state.own else {
            return cx.defect("the record of an invariant outside of it");
        };
        captures.push(cx.take(record));
    }
    let dst = cx.owned(ty);
    cx.emit(Inst::NewClosure {
        dst,
        func,
        ty: own,
        captures: List::of(&captures),
    });
    cx.made(dst)
}

/// A function of the program, as a value.
pub(in crate::lower) fn function(
    cx: &mut Cx<'_, '_, '_>,
    ty: Ty,
    span: Span,
    def: DefId,
    type_args: &[Ty],
) -> Value {
    let key = (Target::Function(def), Box::from(type_args));
    if let Some(&(value, ty)) = cx.whole.made.values.get(&key) {
        return Some(cx.constant(value, ty));
    }
    let Some(body) = instance(cx, BodyOwner::Def(def), type_args) else {
        return cx.defect("a value of a function without a body");
    };
    let Some(&func) = cx.whole.funcs.get(&Unit::Body(body)) else {
        return cx.defect("a value of a function that was not declared");
    };
    let is_never = cx.whole.calls.program().body(body).result == Ty::NEVER;
    let name = cx.whole.name_of(def);
    let target = Entered::Function { func, is_never };
    added(cx, key, name, ty, &target, span)
}

/// A function of the library, as a value.
pub(in crate::lower) fn entry(
    cx: &mut Cx<'_, '_, '_>,
    ty: Ty,
    span: Span,
    entry: EntryRef,
    type_args: &[Ty],
) -> Value {
    let key = (Target::Entry(entry), Box::from(type_args));
    if let Some(&(value, ty)) = cx.whole.made.values.get(&key) {
        return Some(cx.constant(value, ty));
    }
    let target = super::library::entered(cx, entry, type_args, &[], &[], span)?;
    let name = cx.whole.calls.program().types.show_entry(entry);
    added(cx, key, name, ty, &target, span)
}

/// Adds the function for a value that calls another function, and the constant.
fn added(
    cx: &mut Cx<'_, '_, '_>,
    key: Key,
    name: String,
    ty: Ty,
    target: &Entered,
    span: Span,
) -> Value {
    let ty = cx.ty(ty)?;
    let whole = &mut *cx.whole;
    let Some(Kind::Function { params, result }) = whole.image.types().kind(ty.ty) else {
        return cx.defect("a value of a function of another type");
    };
    let (params, result) = (params.clone(), *result);
    let name = format!("{name}{}.value", whole.name_of_args(&key.1));
    let kind = Kind::Closure {
        function: ty.ty,
        captures: Box::default(),
    };
    let own = whole.image.add_type(name.as_str(), kind);
    let given: Vec<TyRef> = std::iter::once(TyRef::of(own))
        .chain(params.iter().copied())
        .collect();
    let func = declare(whole, &given, result, true);
    let place = whole.position(span);
    let signature = whole.image.signature(func).cloned()?;
    let kind = FuncKind::Added;
    let mut code = FuncBuilder::new(&*whole.image, name, kind, place, signature);
    code.at(place);
    let args: Vec<Reg> = (1..given.len() as u32).map(|n| code.param(n)).collect();
    passed_on(cx, &mut code, target, &args, result);
    let whole = &mut *cx.whole;
    whole.made.added.push((func, code));
    let value = Constant::new(own, ConstValue::Function(func));
    let value = whole.image.add_constant(value);
    whole.made.values.insert(key, (value, ty.ty));
    Some(cx.constant(value, ty))
}

/// Calls a function with the parameters of another, and gives back what it does.
fn passed_on(
    cx: &mut Cx<'_, '_, '_>,
    code: &mut FuncBuilder,
    target: &Entered,
    args: &[Reg],
    result: Ret,
) {
    let dst = result.value().map(|ty| {
        if cx.is_counted(ty) {
            code.owned(ty)
        } else {
            code.plain(ty)
        }
    });
    let args: Vec<Use> = args.iter().map(|&reg| Use::read(reg)).collect();
    code.push(target.call(cx.whole.image, List::of(dst.as_slice()), List::of(&args)));
    if result == Ret::Never {
        let text = cx
            .whole
            .str_const("a function of the type `never` came back");
        let message = code.lasting(TypeId::STR);
        code.push(Inst::Const {
            dst: message,
            value: text,
        });
        let kind = FaultKind::Internal;
        code.push(Inst::Fault { kind, message });
        return;
    }
    code.push(Inst::Return {
        values: List::of(dst.as_slice()),
    });
}

/// A call of a function value.
pub(super) async fn call(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    call: &Call,
    function: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let mut exprs = vec![function];
    for arg in &call.args {
        match arg.value {
            ArgValue::Expr(value) => exprs.push(value),
            ArgValue::Type(_) | ArgValue::Job { .. } => {
                return f
                    .cx()
                    .defect("an argument of a function value without a value");
            }
        }
    }
    let values = operands(f, &exprs).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let span = cx.body.expr(expr).span;
    let ty = cx.type_of_reg(values[0]).ty;
    let result = match cx.whole.image.types().kind(ty) {
        Some(Kind::Function { result, .. }) => *result,
        _ => return cx.defect("a call of what is no function"),
    };
    let dst = result.value().map(|ty| cx.fresh(ty));
    cx.emit_at(
        span,
        Inst::CallValue {
            results: List::of(dst.as_slice()),
            callee: values[0],
            args: List::of(&values[1..]),
        },
    );
    if result == Ret::Never {
        cx.never(span, "a function of the type `never` came back");
        return None;
    }
    let value = dst.and_then(|dst| cx.made(dst));
    cx.leave_with(mark, value)
}

/// `parallel`: the branches run at once, and then each result meets its pattern,
/// in the order written.
pub(in crate::lower) fn parallel(
    cx: &mut Cx<'_, '_, '_>,
    span: Span,
    branches: &[Branch],
) -> Value {
    let mark = cx.mark();
    let mut runs = Vec::with_capacity(branches.len());
    for branch in branches {
        let result = cx.body.lambda(branch.lambda).result;
        let result = cx.ty(result);
        let body = lambda(cx, branch.lambda)?;
        runs.push((body, result));
    }
    let runs: Vec<Runs> = runs
        .into_iter()
        .map(|(body, result)| Runs {
            body,
            result: result.map(|ty| cx.fresh(ty)),
        })
        .collect();
    let branches_run = List::of(&runs);
    cx.emit_at(
        span,
        Inst::Parallel {
            branches: branches_run,
        },
    );
    cx.settle(mark);
    for (branch, run) in branches.iter().zip(&runs) {
        match (branch.pat, run.result) {
            (Some(pat), Some(value)) => {
                cx.keep(value);
                pattern::bind(cx, pat, value);
            }
            (None, Some(value)) => {
                let mark = cx.mark();
                cx.keep(value);
                cx.settle(mark);
            }
            (_, None) => {}
        }
    }
    None
}
