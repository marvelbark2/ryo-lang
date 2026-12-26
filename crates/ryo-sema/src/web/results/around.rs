//! Putting nodes around many expressions of a body.
//!
//! [`Edit::wrap`] goes over all that is directly in the parent, so twenty
//! thousand links in one list would cost their square. A parent that can be
//! that wide is changed once, when all of its nodes are there. Any other holds
//! as many expressions as somebody wrote into it by hand.
//!
//! Not chosen: to change every parent in that way. A call, a statement or an
//! `if` would then be copied to exchange one id.

use crate::hir::{Arm, Edit, ExprId, ExprKind, Handler, Node};
use crate::ty::Ty;
use rustc_hash::{FxHashMap, FxHashSet};

/// A node that is to stand around an expression, which `kind` names.
pub(in crate::web) struct Around {
    pub(in crate::web) expr: ExprId,
    pub(in crate::web) ty: Ty,
    pub(in crate::web) kind: ExprKind,
}

/// Puts each node around its expression, which keeps its id. No expression
/// may be there twice.
pub(in crate::web) fn put(edit: &mut Edit<'_>, nodes: Vec<Around>) {
    let mut wide: Vec<ExprId> = Vec::new();
    let mut met: FxHashSet<ExprId> = FxHashSet::default();
    let mut outer: FxHashMap<ExprId, ExprId> = FxHashMap::default();
    for Around { expr, ty, kind } in nodes {
        match edit.parent(Node::Expr(expr)) {
            Some(Node::Expr(parent)) if is_wide(&edit.body().expr(parent).kind) => {
                let span = edit.body().expr(expr).span;
                outer.insert(expr, edit.add(ty, span, kind));
                if met.insert(parent) {
                    wide.push(parent);
                }
            }
            _ => _ = edit.wrap(expr, ty, |_| kind),
        }
    }
    for parent in wide {
        let expr = edit.body().expr(parent);
        let (ty, mut kind) = (expr.ty, expr.kind.clone());
        exchange(&mut kind, &outer);
        edit.replace(parent, ty, kind);
    }
}

/// Whether it can hold as many expressions as a program can have.
const fn is_wide(kind: &ExprKind) -> bool {
    matches!(
        kind,
        ExprKind::List(_)
            | ExprKind::Map(_)
            | ExprKind::Match { .. }
            | ExprKind::Catch {
                handler: Handler::Arms(_),
                ..
            }
    )
}

/// Lets what is wide name the nodes around the expressions that it has.
fn exchange(kind: &mut ExprKind, outer: &FxHashMap<ExprId, ExprId>) {
    let one = |id: &mut ExprId| {
        if let Some(&outer) = outer.get(id) {
            *id = outer;
        }
    };
    let each = |arms: &mut Vec<Arm>| {
        for arm in arms {
            arm.guard.iter_mut().for_each(one);
            one(&mut arm.body);
        }
    };
    match kind {
        ExprKind::List(items) => items.iter_mut().for_each(one),
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                one(key);
                one(value);
            }
        }
        ExprKind::Match { subject, arms } => {
            one(subject);
            each(arms);
        }
        ExprKind::Catch {
            operand,
            handler: Handler::Arms(arms),
        } => {
            one(operand);
            each(arms);
        }
        _ => {}
    }
}
