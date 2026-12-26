//! Blocks and their names, and `if`.
//!
//! A `let` gives a name to a value and copies nothing where nobody can write the
//! value: a temporary stays full until the block ends, and what is borrowed from
//! a parameter, a constant or another `let` stays borrowed. What is read from a
//! `var` gets a count, for the variable may be written while the name is there.
//!
//! A `var` has a register of its own, which holds a count of its own.
//!
//! At the end of a block its names are released, the last first, after its value
//! was evaluated. If the value is what one of them holds, that count goes on
//! instead. The outermost block of a function leaves that to the end of the
//! function, since deferred code may name what it has.

use super::pattern;
use crate::lir::ty::TyRef;
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value, fail};
use ryo_sema::hir::{Block, ExprId, ExprKind, LocalId, PatId};

impl Cx<'_, '_, '_> {
    /// Whether an expression is the outermost block of the function.
    pub(in crate::lower) fn is_whole(&self, expr: ExprId) -> bool {
        self.state.whole == Some(expr)
    }

    /// Begins a block, a loop or an arm, whose names are gone at its end.
    pub fn open_scope(&mut self) {
        self.state.scopes.push(Vec::new());
    }

    /// Ends it, before what its names hold is released.
    pub fn close_scope(&mut self) {
        if let Some(locals) = self.state.scopes.pop() {
            fail::end_scope(self, &locals);
        }
    }

    /// The type of the register for what several ways lead to.
    pub(in crate::lower) fn joined(&mut self, expr: ExprId) -> Option<TyRef> {
        self.ty(self.body.expr(expr).ty)
    }
}

pub(in crate::lower) async fn block(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    block: &Block,
) -> Value {
    let mark = f.cx().mark();
    let is_whole = f.cx().is_whole(expr);
    f.cx().open_scope();
    for &stmt in &block.stmts {
        f.stmt(stmt).await;
    }
    let value = match block.value {
        Some(value) => {
            let is_wanted = {
                let mut cx = f.cx();
                let cx = &mut **cx;
                cx.joined(expr).is_some()
            };
            if is_wanted {
                f.value(value).await
            } else {
                f.unused(value).await;
                None
            }
        }
        None => None,
    };
    if is_whole {
        return value;
    }
    let mut cx = f.cx();
    cx.close_scope();
    cx.leave_with(mark, value)
}

pub(in crate::lower) async fn name(f: Fx<'_, '_, '_, '_, '_>, pat: PatId, value: ExprId) -> Value {
    if let Some(value) = f.value(value).await {
        pattern::bind(&mut f.cx(), pat, value);
    }
    None
}

pub(in crate::lower) async fn var(
    f: Fx<'_, '_, '_, '_, '_>,
    local: LocalId,
    value: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let value = f.value(value).await?;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let ty = cx.ty(cx.body.local(local).ty)?;
    let own = if cx.is_free(value) && cx.type_of_reg(value) == ty {
        value
    } else {
        let own = cx.fresh(ty);
        cx.put(own, value);
        cx.settle(mark);
        cx.keep(own);
        own
    };
    cx.name(local, own);
    cx.vary(own, local);
    None
}

/// `if`, with all the `else if`s behind it, so that a chain of them is one node
/// deep.
pub(in crate::lower) async fn branches(f: Fx<'_, '_, '_, '_, '_>, expr: ExprId) -> Value {
    let (into, join) = {
        let mut cx = f.cx();
        let ty = cx.joined(expr);
        (ty.map(|ty| cx.fresh(ty)), cx.func.block())
    };
    let mark = f.cx().mark();
    let mut next = Some(expr);
    while let Some(expr) = next {
        let ExprKind::If {
            cond,
            then,
            otherwise,
        } = &f.body().expr(expr).kind
        else {
            way(f, expr, into).await;
            f.cx().jump(join);
            break;
        };
        let (yes, no) = f.blocks();
        f.cx().open_scope();
        f.condition(*cond, yes, no).await;
        f.cx().func.start(yes);
        way(f, *then, into).await;
        let mut cx = f.cx();
        cx.close_scope();
        cx.settle(mark);
        cx.jump(join);
        cx.func.start(no);
        next = *otherwise;
        if next.is_none() {
            if let Some(into) = into {
                let ty = cx.type_of_reg(into);
                let null = cx.null(ty);
                cx.put(into, null);
            }
            cx.jump(join);
        }
    }
    let mut cx = f.cx();
    cx.func.start(join);
    into.and_then(|into| cx.made(into))
}

/// Evaluates one of several expressions of which one gives the value, into the
/// register for it, if there is one.
pub(in crate::lower) async fn way(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    into: Option<crate::lir::id::Reg>,
) {
    let Some(into) = into else {
        f.unused(expr).await;
        return;
    };
    let mark = f.cx().mark();
    if let Some(value) = f.value(expr).await {
        let mut cx = f.cx();
        cx.put(into, value);
        cx.settle(mark);
    }
}
