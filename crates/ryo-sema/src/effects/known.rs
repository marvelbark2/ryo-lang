//! What a call says nothing about, because something was refused before.
//!
//! The acts of a node are what is known of it. None says that a function has no
//! body: its instance was never made, and somebody has said why.
//! [`Gaps`](crate::calls::Gaps) has the units in which that is so. The rules
//! here look at single calls, and one mistake in a body is no reason to pass
//! over all of them.

use super::units::Units;
use crate::calls::order::each_use;
use crate::calls::{Calls, Unit};
use crate::hir::{
    ArgValue, Body, BodyId, BodyOwner, Call, Callee, ExprId, ExprKind, LocalId, NameRef, Node,
    PatKind, StmtKind, WalkEvent,
};
use crate::ty::{DefId, ParamDefault, Presence, Ty, TyKind};
use rustc_hash::{FxHashMap, FxHashSet};

/// The units that may run any function of some type, by themselves or by what
/// they use.
///
/// A function that was refused is in no summary, and what stands in its place
/// does not say what its type would have been. So as long as anything in the
/// program is refused, such a unit may do more than its slots say, and
/// [`Gaps`](crate::calls::Gaps) does not have it. `steps` counts the uses.
pub(super) fn run_any_of_a_type(calls: &Calls<'_>, steps: &mut usize) -> FxHashSet<Unit> {
    let units = Units::of(calls);
    let mut users: Vec<Vec<usize>> = vec![Vec::new(); units.len()];
    let mut pending: Vec<usize> = Vec::new();
    for (n, &unit) in units.all().iter().enumerate() {
        if matches!(unit, Unit::Values(_)) {
            pending.push(n);
        }
        each_use(calls, unit, &mut |used| {
            *steps += 1;
            if let Some(used) = units.number(used) {
                users[used].push(n);
            }
        });
    }
    let mut found: FxHashSet<Unit> = pending.iter().map(|&n| units.all()[n]).collect();
    while let Some(used) = pending.pop() {
        for &user in &users[used] {
            *steps += 1;
            if found.insert(units.all()[user]) {
                pending.push(user);
            }
        }
    }
    found
}

/// Whether the program lacks a body that a call needs: of what is called, of a
/// default for what is left out, or of a function that it is given. That one was
/// refused, perhaps, and `named` has the [functions with a name](named_functions)
/// of the body. Asked of a call that yields something and of whose acts none does
/// anything.
pub(super) fn lacks_body(calls: &Calls<'_>, id: BodyId, expr: ExprId, named: &Named) -> bool {
    let (types, body) = (&calls.program().types, calls.program().body(id));
    let expr = body.expr(expr);
    let args = match &expr.kind {
        ExprKind::Call(call) | ExprKind::Update { call, .. } => {
            if callee_lacks_body(calls, expr.ty, call) {
                return true;
            }
            &call.args
        }
        ExprKind::Operation { args, .. } => args,
        _ => return false,
    };
    args.iter().any(|arg| match arg.value {
        ArgValue::Expr(value) => {
            let ty = types.resolve(types.without_null(body.expr(value).ty));
            matches!(types.kind(ty), TyKind::Function(..)) && is_lost(calls, body, named, value)
        }
        ArgValue::Type(_) | ArgValue::Job { .. } => false,
    })
}

/// The same for all but the arguments. `ty` is the type of the call.
fn callee_lacks_body(calls: &Calls<'_>, ty: Ty, call: &Call) -> bool {
    let program = calls.program();
    let types = &program.types;
    let is_there = |owner, type_args: &[Ty]| has_body(calls, owner, type_args);
    let has_defaults = |def: DefId, type_args: &[Ty], left_out: &[u32]| {
        let signature = program.def(def).kind.signature();
        let params = signature.map_or(&[][..], |signature| &signature.params);
        left_out.iter().all(|&n| match params[n as usize].default {
            ParamDefault::Site(site) => is_there(BodyOwner::Site(site), type_args),
            ParamDefault::None | ParamDefault::Entry => true,
        })
    };
    let is_whole = match &call.callee {
        Callee::Function { def, type_args } => {
            is_there(BodyOwner::Def(*def), type_args)
                && has_defaults(*def, type_args, &call.defaults)
        }
        Callee::Library {
            entry,
            type_args,
            job,
            ..
        } => {
            let mut own = call.defaults.iter();
            let of_job = job.as_ref();
            own.all(|&param| {
                let entry = *entry;
                is_there(BodyOwner::EntryDefault { entry, param }, type_args)
            }) && of_job.is_none_or(|job| has_defaults(job.def, &[], &job.defaults))
        }
        Callee::Record(_) | Callee::Error(_) | Callee::Case(_) => {
            let fields = match call.callee {
                Callee::Case(case) => types.payload(ty, case),
                _ => types.constructor_fields(ty),
            };
            let fields = fields.unwrap_or_default();
            let left_out = call.defaults.iter().filter_map(|&n| fields.get(n as usize));
            left_out
                .filter_map(|field| match field.presence() {
                    Presence::Default(used) => Some(types.used_site(used)),
                    _ => None,
                })
                .all(|(site, type_args)| is_there(BodyOwner::Site(site), type_args))
        }
        // A job yields nothing and a function of a client has an effect, so
        // nobody asks about a call of either.
        Callee::Job(_) | Callee::ClientFn(_) => true,
        Callee::Value(_) | Callee::Convert | Callee::Parse(_) | Callee::Cases(_) => true,
    };
    !is_whole
}

/// The locals of a body that stand for one function by a `let`, and whether
/// [nothing is known](is_lost) of that one. The others are not in it.
pub(super) type Named = FxHashMap<LocalId, bool>;

/// What the locals of the body stand for.
pub(super) fn named_functions(calls: &Calls<'_>, id: BodyId) -> Named {
    let body = calls.program().body(id);
    let mut named = Named::default();
    for event in body.walk() {
        let WalkEvent::Enter(Node::Stmt(stmt)) = event else {
            continue;
        };
        let StmtKind::Let { pat, value, .. } = body.stmt(stmt).kind else {
            continue;
        };
        let PatKind::Bind(local) = body.pat(pat).kind else {
            continue;
        };
        if let Some(is_lost) = stands_for_lost(calls, body, &named, value) {
            named.insert(local, is_lost);
        }
    }
    named
}

/// Whether nothing is known of the function that is this value: it was refused,
/// it names a function without a body, or it is a local that stands for such a
/// one.
pub(super) fn is_lost(calls: &Calls<'_>, body: &Body, named: &Named, value: ExprId) -> bool {
    stands_for_lost(calls, body, named, value) == Some(true)
}

/// The same, and `None` for a value that may be any function of its type.
fn stands_for_lost(calls: &Calls<'_>, body: &Body, named: &Named, value: ExprId) -> Option<bool> {
    let expr = body.expr(behind(body, value));
    let known = match &expr.kind {
        // It is there, whatever else is wrong with it or with its type.
        ExprKind::Lambda(_) | ExprKind::Name(NameRef::Entry { .. } | NameRef::ClientFn(_)) => {
            Some(false)
        }
        ExprKind::Name(NameRef::Function { def, type_args }) => {
            Some(!has_body(calls, BodyOwner::Def(*def), type_args))
        }
        ExprKind::Local(local) => named.get(local).copied(),
        _ => None,
    };
    known.or_else(|| calls.program().types.has_error(expr.ty).then_some(true))
}

/// The expression without what only makes another type of its value.
fn behind(body: &Body, mut expr: ExprId) -> ExprId {
    while let ExprKind::Convert { operand, .. } | ExprKind::Narrow(operand) = body.expr(expr).kind {
        expr = operand;
    }
    expr
}

/// Whether there is a body for these type arguments, or one that serves all.
fn has_body(calls: &Calls<'_>, owner: BodyOwner, type_args: &[Ty]) -> bool {
    let program = calls.program();
    program.body_of(owner, type_args).is_some() || program.body_of(owner, &[]).is_some()
}
