//! AST-level optimization pass.
//!
//! Runs after name resolution and before JIT lowering / tree-walk execution.
//! Performs in a single recursive walk:
//!
//!  1. **Constant folding** – evaluates pure numeric/boolean/string binary ops
//!     and unary ops at compile time.
//!  2. **Constant propagation** – tracks `let` bindings to literal values and
//!     substitutes uses with the literal.
//!  3. **Dead branch elimination** – replaces `if true { A } else { B }` with A,
//!     `if false { A } else { B }` with B or nothing.
//!  4. **Dead code after return** – removes unreachable statements after `return`.
//!  5. **Strength reduction** – replaces `x * 2` → `x + x`, `x * 1` → `x`,
//!     `x + 0` → `x`, `x * 0` → `0`, etc.
//!  6. **Loop invariant hoisting** – moves expressions whose operands are all
//!     defined outside the loop body into a preheader position.

use std::collections::HashMap;

use crate::ast::*;
use ryo_core::span::Span;

// ── Constant value representation ──────────────────────────────────────

/// A compile-time constant value, used for propagation.
#[derive(Clone, Debug)]
enum Const {
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
    Duration(i64),
}

impl Const {
    fn to_expr_kind(&self) -> ExprKind {
        match self {
            Const::Num(n) => ExprKind::Number(*n),
            Const::Bool(b) => ExprKind::Bool(*b),
            Const::Str(s) => ExprKind::Str(s.clone()),
            Const::Null => ExprKind::Null,
            Const::Duration(n) => ExprKind::Duration(*n),
        }
    }
}

/// Try to extract a compile-time constant from an expression.
fn as_const(kind: &ExprKind) -> Option<Const> {
    match kind {
        ExprKind::Number(n) => Some(Const::Num(*n)),
        ExprKind::Bool(b) => Some(Const::Bool(*b)),
        ExprKind::Str(s) => Some(Const::Str(s.clone())),
        ExprKind::Null => Some(Const::Null),
        ExprKind::Duration(n) => Some(Const::Duration(*n)),
        _ => None,
    }
}

fn is_truthy(c: &Const) -> bool {
    match c {
        Const::Null => false,
        Const::Bool(b) => *b,
        Const::Num(n) => *n != 0.0,
        Const::Str(s) => !s.is_empty(),
        Const::Duration(n) => *n != 0,
    }
}

// ── Top-level entry points ─────────────────────────────────────────

/// Optimize an entire program in-place.
pub fn optimize_program(program: &mut Program) {
    for func in &mut program.functions {
        let mut ctx = OptCtx::new();
        optimize_block(&mut func.body, &mut ctx);
    }
    for route in &mut program.server.routes {
        let mut ctx = OptCtx::new();
        optimize_block(&mut route.handler.body, &mut ctx);
    }
    for method in &mut program.methods {
        let mut ctx = OptCtx::new();
        optimize_block(&mut method.body, &mut ctx);
    }
    for ws_route in &mut program.server.ws_routes {
        for handler in &mut ws_route.handlers {
            let mut ctx = OptCtx::new();
            optimize_block(&mut handler.body, &mut ctx);
        }
    }
    // Optimize middleware and provider bodies
    for mw in &mut program.middleware_decls {
        let mut ctx = OptCtx::new();
        optimize_block(&mut mw.body, &mut ctx);
    }
    for prov in &mut program.providers {
        let mut ctx = OptCtx::new();
        optimize_block(&mut prov.body, &mut ctx);
    }
}

/// Optimize a single function body block in-place (useful for standalone compilation).
pub fn optimize_fn_body(block: &mut Block) {
    let mut ctx = OptCtx::new();
    optimize_block(block, &mut ctx);
}

// ── Optimization context ───────────────────────────────────────────

struct OptCtx {
    /// Tracks known constant values for immutable `let` bindings.
    /// Key: variable name, Value: compile-time constant.
    consts: HashMap<String, Const>,
}

impl OptCtx {
    fn new() -> Self {
        Self {
            consts: HashMap::new(),
        }
    }
}

// ── Block optimization ─────────────────────────────────────────────

fn optimize_block(block: &mut Block, ctx: &mut OptCtx) {
    // Optimize each statement.
    for stmt in &mut block.stmts {
        optimize_stmt(stmt, ctx);
    }

    // Dead code elimination: remove stmts after `return`, `break`, `continue`, `throw`.
    if let Some(pos) = block.stmts.iter().position(|s| is_terminator(s)) {
        block.stmts.truncate(pos + 1);
    }
}

fn is_terminator(stmt: &Stmt) -> bool {
    matches!(
        stmt,
        Stmt::Return { .. } | Stmt::Break { .. } | Stmt::Continue { .. } | Stmt::Throw { .. }
    )
}

// ── Statement optimization ─────────────────────────────────────────

fn optimize_stmt(stmt: &mut Stmt, ctx: &mut OptCtx) {
    match stmt {
        Stmt::Let {
            name,
            init,
            mutable,
            ..
        } => {
            optimize_expr(&mut init.kind, ctx);
            // Track constant immutable bindings for propagation.
            // Skip Null: runtime-injected vars (path/query params) are
            // initialized to null and overwritten before execution.
            if !*mutable {
                if let Some(c) = as_const(&init.kind) {
                    if !matches!(c, Const::Null) {
                        ctx.consts.insert(name.clone(), c);
                    }
                }
            }
        }
        Stmt::Return { value, .. } => {
            optimize_expr(&mut value.kind, ctx);
        }
        Stmt::Expr { expr, .. } => {
            optimize_expr(&mut expr.kind, ctx);
        }
        Stmt::If {
            cond, then_, else_, ..
        } => {
            optimize_expr(&mut cond.kind, ctx);

            // Dead branch elimination: if the condition is a constant, simplify.
            if let Some(c) = as_const(&cond.kind) {
                if is_truthy(&c) {
                    // Replace the If with the then-block contents.
                    optimize_block(then_, ctx);
                    *stmt = Stmt::Block(then_.clone());
                    return;
                } else if let Some(else_block) = else_ {
                    // Replace with else-block contents.
                    optimize_block(else_block, ctx);
                    *stmt = Stmt::Block(else_block.clone());
                    return;
                } else {
                    // No else, condition is false: replace with null expr.
                    *stmt = Stmt::Expr {
                        span: cond.span,
                        expr: Expr {
                            id: cond.id,
                            span: cond.span,
                            kind: ExprKind::Null,
                        },
                    };
                    return;
                }
            }

            optimize_block(then_, ctx);
            if let Some(else_block) = else_ {
                optimize_block(else_block, ctx);
            }
        }
        Stmt::While { cond, body, .. } => {
            // Invalidate any constants that are reassigned inside the loop body
            // BEFORE optimizing the condition — the condition re-evaluates each
            // iteration with loop-modified values.
            let mut assigned = std::collections::HashSet::new();
            collect_assigns(&body.stmts, &mut assigned);
            for name in &assigned {
                ctx.consts.remove(name);
            }

            optimize_expr(&mut cond.kind, ctx);
            // If condition is always false, eliminate the loop.
            if let Some(c) = as_const(&cond.kind) {
                if !is_truthy(&c) {
                    *stmt = Stmt::Expr {
                        span: cond.span,
                        expr: Expr {
                            id: cond.id,
                            span: cond.span,
                            kind: ExprKind::Null,
                        },
                    };
                    return;
                }
            }
            optimize_loop_body(body, ctx);
        }
        Stmt::ForIn {
            variable,
            index_variable,
            iterable,
            body,
            ..
        } => {
            // The iteration variable is reassigned each iteration.
            if let ExprKind::Ident(name) = &variable.kind {
                ctx.consts.remove(name);
            }
            if let Some(index_variable) = index_variable
                && let ExprKind::Ident(name) = &index_variable.kind
            {
                ctx.consts.remove(name);
            }
            // Also invalidate any variables assigned inside the loop body.
            let mut assigned = std::collections::HashSet::new();
            collect_assigns(&body.stmts, &mut assigned);
            for name in &assigned {
                ctx.consts.remove(name);
            }
            optimize_expr(&mut iterable.kind, ctx);
            optimize_loop_body(body, ctx);
        }
        Stmt::Loop { body, .. } => {
            // Invalidate any constants reassigned inside the loop body.
            let mut assigned = std::collections::HashSet::new();
            collect_assigns(&body.stmts, &mut assigned);
            for name in &assigned {
                ctx.consts.remove(name);
            }
            optimize_loop_body(body, ctx);
        }
        Stmt::Block(block) => {
            optimize_block(block, ctx);
        }
        Stmt::Throw { value, .. } => {
            optimize_expr(&mut value.kind, ctx);
        }

        Stmt::Is { cond, .. } => {
            optimize_expr(&mut cond.kind, ctx);
        }
        Stmt::SetHeaders { fields, .. } => {
            for (_, expr) in fields {
                optimize_expr(&mut expr.kind, ctx);
            }
        }
        Stmt::SetCookies { entries, .. } => {
            for entry in entries {
                optimize_expr(&mut entry.value.kind, ctx);
            }
        }
        Stmt::Emit { value, .. } | Stmt::EmitFrom { value, .. } => {
            optimize_expr(&mut value.kind, ctx);
        }
        Stmt::EmitEvent { fields, .. } => {
            for (_, expr) in fields {
                optimize_expr(&mut expr.kind, ctx);
            }
        }
        Stmt::Parallel { tasks, .. } => {
            for task in tasks {
                optimize_expr(&mut task.expr.kind, ctx);
            }
        }
        Stmt::Defer { body, .. } => {
            optimize_block(body, ctx);
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::Assert { expr, message, .. } => {
            optimize_expr(&mut expr.kind, ctx);
            if let Some(msg) = message {
                optimize_expr(&mut msg.kind, ctx);
            }
        }
        Stmt::AssertThrows {
            expr, expected_msg, ..
        } => {
            optimize_expr(&mut expr.kind, ctx);
            if let Some(msg) = expected_msg {
                optimize_expr(&mut msg.kind, ctx);
            }
        }
        Stmt::AssertApprox {
            left,
            right,
            tolerance,
            ..
        } => {
            optimize_expr(&mut left.kind, ctx);
            optimize_expr(&mut right.kind, ctx);
            if let Some(tol) = tolerance {
                optimize_expr(&mut tol.kind, ctx);
            }
        }
    }
}

// ── Loop body optimization with invariant hoisting ─────────────────

fn optimize_loop_body(body: &mut Block, ctx: &mut OptCtx) {
    // Collect names defined inside the loop body.
    let mut loop_defs = std::collections::HashSet::new();
    collect_defs(&body.stmts, &mut loop_defs);

    // Hoist loop-invariant let bindings to before the loop.
    // A let binding is invariant if its init expression has no free variables
    // defined inside the loop and has no side effects.
    let mut hoisted = Vec::new();
    let mut remaining = Vec::new();

    for stmt in body.stmts.drain(..) {
        if let Stmt::Let {
            ref name,
            ref init,
            mutable: false,
            ..
        } = stmt
        {
            if is_pure_expr(&init.kind) && !references_any(&init.kind, &loop_defs) {
                // This binding is loop-invariant — hoist it.
                loop_defs.remove(name);
                hoisted.push(stmt);
                continue;
            }
        }
        remaining.push(stmt);
    }

    // Put hoisted stmts first, then remaining.
    body.stmts = hoisted;
    body.stmts.extend(remaining);

    optimize_block(body, ctx);
}

/// Collect all variable names defined (via Let) in a statement list.
fn collect_defs(stmts: &[Stmt], defs: &mut std::collections::HashSet<String>) {
    for stmt in stmts {
        if let Stmt::Let { name, .. } = stmt {
            defs.insert(name.clone());
        }
    }
}

/// Collect all variable names that are reassigned (via Assign expressions)
/// anywhere within a statement list, recursively.
fn collect_assigns(stmts: &[Stmt], assigns: &mut std::collections::HashSet<String>) {
    for stmt in stmts {
        collect_assigns_stmt(stmt, assigns);
    }
}

fn collect_assigns_stmt(stmt: &Stmt, assigns: &mut std::collections::HashSet<String>) {
    match stmt {
        Stmt::Expr { expr, .. } => collect_assigns_expr(&expr.kind, assigns),
        Stmt::Let { init, .. } => collect_assigns_expr(&init.kind, assigns),
        Stmt::Return { value, .. } | Stmt::Throw { value, .. } => {
            collect_assigns_expr(&value.kind, assigns);
        }
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_assigns_expr(&cond.kind, assigns);
            collect_assigns(&then_.stmts, assigns);
            if let Some(e) = else_ {
                collect_assigns(&e.stmts, assigns);
            }
        }
        Stmt::While { cond, body, .. } => {
            collect_assigns_expr(&cond.kind, assigns);
            collect_assigns(&body.stmts, assigns);
        }
        Stmt::ForIn { iterable, body, .. } => {
            collect_assigns_expr(&iterable.kind, assigns);
            collect_assigns(&body.stmts, assigns);
        }
        Stmt::Loop { body, .. } | Stmt::Defer { body, .. } => {
            collect_assigns(&body.stmts, assigns);
        }
        Stmt::Block(block) => collect_assigns(&block.stmts, assigns),
        _ => {}
    }
}

fn collect_assigns_expr(kind: &ExprKind, assigns: &mut std::collections::HashSet<String>) {
    match kind {
        ExprKind::Assign(name, expr) => {
            assigns.insert(name.clone());
            collect_assigns_expr(&expr.kind, assigns);
        }
        ExprKind::Binary(l, _, r) | ExprKind::Coalesce(l, r) | ExprKind::Pipe(l, r) => {
            collect_assigns_expr(&l.kind, assigns);
            collect_assigns_expr(&r.kind, assigns);
        }
        ExprKind::Unary(_, e) | ExprKind::Member(e, _) | ExprKind::OptMember(e, _) => {
            collect_assigns_expr(&e.kind, assigns);
        }
        ExprKind::Call(callee, args) => {
            collect_assigns_expr(&callee.kind, assigns);
            for a in args {
                collect_assigns_expr(&a.expr().kind, assigns);
            }
        }
        ExprKind::Index(a, b) => {
            collect_assigns_expr(&a.kind, assigns);
            collect_assigns_expr(&b.kind, assigns);
        }
        ExprKind::List(items) | ExprKind::InterpolatedStr(items) => {
            for i in items {
                collect_assigns_expr(&i.kind, assigns);
            }
        }
        ExprKind::Map(entries) => {
            for (_, v) in entries {
                collect_assigns_expr(&v.kind, assigns);
            }
        }
        _ => {}
    }
}

/// Check if an expression references any of the given variable names.
fn references_any(kind: &ExprKind, names: &std::collections::HashSet<String>) -> bool {
    match kind {
        ExprKind::Ident(name) => names.contains(name),
        ExprKind::Binary(l, _, r) => {
            references_any(&l.kind, names) || references_any(&r.kind, names)
        }
        ExprKind::Unary(_, e) => references_any(&e.kind, names),
        ExprKind::Call(callee, args) => {
            references_any(&callee.kind, names)
                || args.iter().any(|a| references_any(&a.expr().kind, names))
        }
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => references_any(&obj.kind, names),
        ExprKind::Index(obj, idx) => {
            references_any(&obj.kind, names) || references_any(&idx.kind, names)
        }
        ExprKind::List(items) => items.iter().any(|i| references_any(&i.kind, names)),
        ExprKind::Map(entries) => entries.iter().any(|(_, v)| references_any(&v.kind, names)),
        ExprKind::Coalesce(a, b) => {
            references_any(&a.kind, names) || references_any(&b.kind, names)
        }
        ExprKind::Assign(name, e) => names.contains(name) || references_any(&e.kind, names),
        ExprKind::InterpolatedStr(parts) => parts.iter().any(|p| references_any(&p.kind, names)),
        ExprKind::Null | ExprKind::Bool(_) | ExprKind::Number(_) | ExprKind::Str(_) => false,
        _ => true, // Conservative: assume it references loop vars.
    }
}

/// Check if an expression is pure (no side effects).
fn is_pure_expr(kind: &ExprKind) -> bool {
    match kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => true,
        ExprKind::Binary(l, _, r) => is_pure_expr(&l.kind) && is_pure_expr(&r.kind),
        ExprKind::Unary(_, e) => is_pure_expr(&e.kind),
        ExprKind::List(items) => items.iter().all(|i| is_pure_expr(&i.kind)),
        ExprKind::Map(entries) => entries.iter().all(|(_, v)| is_pure_expr(&v.kind)),
        ExprKind::Coalesce(a, b) => is_pure_expr(&a.kind) && is_pure_expr(&b.kind),
        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => is_pure_expr(&obj.kind),
        ExprKind::Index(obj, idx) => is_pure_expr(&obj.kind) && is_pure_expr(&idx.kind),
        ExprKind::InterpolatedStr(parts) => parts.iter().all(|p| is_pure_expr(&p.kind)),
        // Calls are NOT pure (they may have side effects).
        _ => false,
    }
}

// ── Expression optimization ────────────────────────────────────────

fn optimize_expr(kind: &mut ExprKind, ctx: &mut OptCtx) {
    match kind {
        // Constant propagation: replace known-constant idents.
        ExprKind::Ident(name) => {
            if let Some(c) = ctx.consts.get(name) {
                *kind = c.to_expr_kind();
            }
        }

        ExprKind::Binary(lhs, op, rhs) => {
            optimize_expr(&mut lhs.kind, ctx);
            optimize_expr(&mut rhs.kind, ctx);

            // Strength reduction.
            if let Some(folded) = try_strength_reduce(&lhs.kind, *op, &rhs.kind) {
                *kind = folded;
                return;
            }

            // Constant folding.
            if let (Some(lc), Some(rc)) = (as_const(&lhs.kind), as_const(&rhs.kind)) {
                if let Some(result) = fold_binary(&lc, *op, &rc) {
                    *kind = result.to_expr_kind();
                }
            }
        }

        ExprKind::Unary(op, expr) => {
            optimize_expr(&mut expr.kind, ctx);
            if let Some(c) = as_const(&expr.kind) {
                if let Some(result) = fold_unary(*op, &c) {
                    *kind = result.to_expr_kind();
                }
            }
        }

        ExprKind::Assign(name, expr) => {
            optimize_expr(&mut expr.kind, ctx);
            // Variable is being reassigned — it's no longer a known constant.
            ctx.consts.remove(name);
        }

        ExprKind::Call(callee, args) => {
            optimize_expr(&mut callee.kind, ctx);
            for arg in args {
                optimize_expr(&mut arg.expr_mut().kind, ctx);
            }
        }

        ExprKind::Fetch { base, selection } => {
            optimize_expr(&mut base.kind, ctx);
            fn opt_sel(sels: &mut [FieldSel], ctx: &mut OptCtx) {
                for sel in sels {
                    for arg in &mut sel.args {
                        optimize_expr(&mut arg.expr_mut().kind, ctx);
                    }
                    opt_sel(&mut sel.selection, ctx);
                }
            }
            opt_sel(selection, ctx);
        }

        ExprKind::Member(obj, _) | ExprKind::OptMember(obj, _) => {
            optimize_expr(&mut obj.kind, ctx);
        }

        ExprKind::Index(obj, idx) => {
            optimize_expr(&mut obj.kind, ctx);
            optimize_expr(&mut idx.kind, ctx);
        }

        ExprKind::List(items) => {
            for item in items {
                optimize_expr(&mut item.kind, ctx);
            }
        }

        ExprKind::Map(entries) => {
            for (_, val) in entries {
                optimize_expr(&mut val.kind, ctx);
            }
        }

        ExprKind::InterpolatedStr(parts) => {
            for part in parts.iter_mut() {
                optimize_expr(&mut part.kind, ctx);
            }
            // Fold adjacent string literal parts.
            fold_interpolated_parts(parts);
        }

        ExprKind::Coalesce(a, b) => {
            optimize_expr(&mut a.kind, ctx);
            optimize_expr(&mut b.kind, ctx);
            // If a is a non-null constant, replace with a.
            if let Some(c) = as_const(&a.kind) {
                if !matches!(c, Const::Null) {
                    *kind = a.kind.clone();
                }
            }
        }

        ExprKind::Match { value, arms } => {
            optimize_expr(&mut value.kind, ctx);
            for (_, body) in arms {
                optimize_expr(&mut body.kind, ctx);
            }
        }

        ExprKind::StructInit(_, fields) => {
            for (_, expr) in fields {
                optimize_expr(&mut expr.kind, ctx);
            }
        }

        ExprKind::FieldAssign(obj, _, val) => {
            optimize_expr(&mut obj.kind, ctx);
            optimize_expr(&mut val.kind, ctx);
        }

        ExprKind::IndexAssign(obj, idx, val) => {
            optimize_expr(&mut obj.kind, ctx);
            optimize_expr(&mut idx.kind, ctx);
            optimize_expr(&mut val.kind, ctx);
        }

        ExprKind::ForceThrow(inner) => {
            optimize_expr(&mut inner.kind, ctx);
        }

        ExprKind::Catch(inner, handler) => {
            optimize_expr(&mut inner.kind, ctx);
            match handler {
                CatchHandler::Block(_, block) => optimize_block(block, ctx),
                CatchHandler::Arrow(_, expr) => optimize_expr(&mut expr.kind, ctx),
            }
        }

        ExprKind::Lambda(_, body) => {
            optimize_expr(&mut body.kind, ctx);
        }

        ExprKind::Pipe(a, b) => {
            optimize_expr(&mut a.kind, ctx);
            optimize_expr(&mut b.kind, ctx);
        }

        // Literals and unsupported — nothing to optimize.
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
        | ExprKind::Str(_) => {}

        ExprKind::Stream(_) | ExprKind::ParallelStream { .. } | ExprKind::Html(_) => {}

        ExprKind::IsType(inner, _) => {
            optimize_expr(&mut inner.kind, ctx);
        }

        ExprKind::TraceBlock { name, body } => {
            optimize_expr(&mut name.kind, ctx);
            for stmt in &mut body.stmts {
                optimize_stmt(stmt, ctx);
            }
        }

        ExprKind::ShCmd { parts, opts: _ } => {
            for p in parts {
                optimize_expr(&mut p.kind, ctx);
            }
        }

        ExprKind::ShBlock { lines, opts: _ } => {
            for line in lines {
                for p in line {
                    optimize_expr(&mut p.kind, ctx);
                }
            }
        }
    }
}

// ── Constant folding ───────────────────────────────────────────────

fn fold_binary(lhs: &Const, op: BinOp, rhs: &Const) -> Option<Const> {
    match (lhs, op, rhs) {
        // Number arithmetic
        (Const::Num(a), BinOp::Add, Const::Num(b)) => Some(Const::Num(a + b)),
        (Const::Num(a), BinOp::Sub, Const::Num(b)) => Some(Const::Num(a - b)),
        (Const::Num(a), BinOp::Mul, Const::Num(b)) => Some(Const::Num(a * b)),
        (Const::Num(a), BinOp::Div, Const::Num(b)) if *b != 0.0 => Some(Const::Num(a / b)),
        (Const::Num(a), BinOp::Mod, Const::Num(b)) if *b != 0.0 => Some(Const::Num(a % b)),

        // Number comparisons
        (Const::Num(a), BinOp::Lt, Const::Num(b)) => Some(Const::Bool(a < b)),
        (Const::Num(a), BinOp::Lte, Const::Num(b)) => Some(Const::Bool(a <= b)),
        (Const::Num(a), BinOp::Gt, Const::Num(b)) => Some(Const::Bool(a > b)),
        (Const::Num(a), BinOp::Gte, Const::Num(b)) => Some(Const::Bool(a >= b)),
        (Const::Num(a), BinOp::Eq, Const::Num(b)) => Some(Const::Bool(a == b)),
        (Const::Num(a), BinOp::Ne, Const::Num(b)) => Some(Const::Bool(a != b)),

        // String concatenation
        (Const::Str(a), BinOp::Add, Const::Str(b)) => {
            let mut s = a.clone();
            s.push_str(b);
            Some(Const::Str(s))
        }

        // String equality
        (Const::Str(a), BinOp::Eq, Const::Str(b)) => Some(Const::Bool(a == b)),
        (Const::Str(a), BinOp::Ne, Const::Str(b)) => Some(Const::Bool(a != b)),

        // Boolean logic
        (Const::Bool(a), BinOp::And, Const::Bool(b)) => Some(Const::Bool(*a && *b)),
        (Const::Bool(a), BinOp::Or, Const::Bool(b)) => Some(Const::Bool(*a || *b)),
        (Const::Bool(a), BinOp::Eq, Const::Bool(b)) => Some(Const::Bool(a == b)),
        (Const::Bool(a), BinOp::Ne, Const::Bool(b)) => Some(Const::Bool(a != b)),

        // Null equality
        (Const::Null, BinOp::Eq, Const::Null) => Some(Const::Bool(true)),
        (Const::Null, BinOp::Ne, Const::Null) => Some(Const::Bool(false)),
        (Const::Null, BinOp::Eq, _) | (_, BinOp::Eq, Const::Null) => Some(Const::Bool(false)),
        (Const::Null, BinOp::Ne, _) | (_, BinOp::Ne, Const::Null) => Some(Const::Bool(true)),

        // Duration arithmetic
        (Const::Duration(a), BinOp::Add, Const::Duration(b)) => Some(Const::Duration(a + b)),
        (Const::Duration(a), BinOp::Sub, Const::Duration(b)) => Some(Const::Duration(a - b)),
        (Const::Duration(a), BinOp::Mul, Const::Num(b)) => {
            Some(Const::Duration((*a as f64 * b) as i64))
        }
        (Const::Num(a), BinOp::Mul, Const::Duration(b)) => {
            Some(Const::Duration((a * *b as f64) as i64))
        }
        (Const::Duration(a), BinOp::Div, Const::Num(b)) if *b != 0.0 => {
            Some(Const::Duration((*a as f64 / b) as i64))
        }
        (Const::Duration(a), BinOp::Div, Const::Duration(b)) if *b != 0 => {
            Some(Const::Num(*a as f64 / *b as f64))
        }
        (Const::Duration(a), BinOp::Mod, Const::Duration(b)) if *b != 0 => {
            Some(Const::Duration(a % b))
        }
        // Duration comparisons
        (Const::Duration(a), BinOp::Lt, Const::Duration(b)) => Some(Const::Bool(a < b)),
        (Const::Duration(a), BinOp::Lte, Const::Duration(b)) => Some(Const::Bool(a <= b)),
        (Const::Duration(a), BinOp::Gt, Const::Duration(b)) => Some(Const::Bool(a > b)),
        (Const::Duration(a), BinOp::Gte, Const::Duration(b)) => Some(Const::Bool(a >= b)),
        (Const::Duration(a), BinOp::Eq, Const::Duration(b)) => Some(Const::Bool(a == b)),
        (Const::Duration(a), BinOp::Ne, Const::Duration(b)) => Some(Const::Bool(a != b)),

        _ => None,
    }
}

fn fold_unary(op: UnOp, val: &Const) -> Option<Const> {
    match (op, val) {
        (UnOp::Neg, Const::Num(n)) => Some(Const::Num(-n)),
        (UnOp::Neg, Const::Duration(n)) => Some(Const::Duration(-n)),
        (UnOp::Not, Const::Bool(b)) => Some(Const::Bool(!b)),
        (UnOp::Not, Const::Null) => Some(Const::Bool(true)),
        (UnOp::Not, Const::Num(n)) => Some(Const::Bool(*n == 0.0)),
        (UnOp::Not, Const::Str(s)) => Some(Const::Bool(s.is_empty())),
        _ => None,
    }
}

// ── Strength reduction ─────────────────────────────────────────────

fn try_strength_reduce(lhs: &ExprKind, op: BinOp, rhs: &ExprKind) -> Option<ExprKind> {
    match op {
        BinOp::Mul => {
            // x * 0 → 0
            if matches!(rhs, ExprKind::Number(n) if *n == 0.0) {
                return Some(ExprKind::Number(0.0));
            }
            if matches!(lhs, ExprKind::Number(n) if *n == 0.0) {
                return Some(ExprKind::Number(0.0));
            }
            // x * 1 → x
            if matches!(rhs, ExprKind::Number(n) if *n == 1.0) {
                return Some(lhs.clone());
            }
            if matches!(lhs, ExprKind::Number(n) if *n == 1.0) {
                return Some(rhs.clone());
            }
            None
        }
        BinOp::Add => {
            // x + 0 → x (numeric only — string + 0 would differ)
            if matches!(rhs, ExprKind::Number(n) if *n == 0.0) && !matches!(lhs, ExprKind::Str(_)) {
                return Some(lhs.clone());
            }
            if matches!(lhs, ExprKind::Number(n) if *n == 0.0) && !matches!(rhs, ExprKind::Str(_)) {
                return Some(rhs.clone());
            }
            // "" + x → x, x + "" → x (string identity)
            if matches!(rhs, ExprKind::Str(s) if s.is_empty()) {
                return Some(lhs.clone());
            }
            if matches!(lhs, ExprKind::Str(s) if s.is_empty()) {
                return Some(rhs.clone());
            }
            None
        }
        BinOp::Sub => {
            // x - 0 → x
            if matches!(rhs, ExprKind::Number(n) if *n == 0.0) {
                return Some(lhs.clone());
            }
            None
        }
        BinOp::Div => {
            // x / 1 → x
            if matches!(rhs, ExprKind::Number(n) if *n == 1.0) {
                return Some(lhs.clone());
            }
            None
        }
        _ => None,
    }
}

// ── Interpolated string folding ────────────────────────────────────

/// Merge adjacent Str parts in an interpolated string.
fn fold_interpolated_parts(parts: &mut Vec<Expr>) {
    if parts.len() <= 1 {
        return;
    }

    let mut merged = Vec::with_capacity(parts.len());
    let mut current_str: Option<(ExprId, Span, String)> = None;

    for part in parts.drain(..) {
        if let ExprKind::Str(s) = &part.kind {
            match &mut current_str {
                Some((_, _, acc)) => {
                    acc.push_str(s);
                }
                None => {
                    current_str = Some((part.id, part.span, s.clone()));
                }
            }
        } else {
            if let Some((id, span, acc)) = current_str.take() {
                merged.push(Expr {
                    id,
                    span,
                    kind: ExprKind::Str(acc),
                });
            }
            merged.push(part);
        }
    }

    if let Some((id, span, acc)) = current_str.take() {
        merged.push(Expr {
            id,
            span,
            kind: ExprKind::Str(acc),
        });
    }

    *parts = merged;

    // If after merging we have a single Str part, the outer compile_expr
    // will emit it as a simple string literal — no concat needed.
}

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_core::span::Span;

    fn dummy_span() -> Span {
        Span { start: 0, end: 0 }
    }

    fn num_expr(n: f64) -> Expr {
        Expr {
            id: ExprId(0),
            span: dummy_span(),
            kind: ExprKind::Number(n),
        }
    }

    fn bool_expr(b: bool) -> Expr {
        Expr {
            id: ExprId(0),
            span: dummy_span(),
            kind: ExprKind::Bool(b),
        }
    }

    fn ident_expr(name: &str) -> Expr {
        Expr {
            id: ExprId(0),
            span: dummy_span(),
            kind: ExprKind::Ident(name.to_string()),
        }
    }

    fn binary_expr(l: Expr, op: BinOp, r: Expr) -> Expr {
        Expr {
            id: ExprId(0),
            span: dummy_span(),
            kind: ExprKind::Binary(Box::new(l), op, Box::new(r)),
        }
    }

    #[test]
    fn test_constant_folding_arithmetic() {
        // 2 + 3 → 5
        let mut kind =
            ExprKind::Binary(Box::new(num_expr(2.0)), BinOp::Add, Box::new(num_expr(3.0)));
        let mut ctx = OptCtx::new();
        optimize_expr(&mut kind, &mut ctx);
        assert!(matches!(kind, ExprKind::Number(n) if n == 5.0));
    }

    #[test]
    fn test_constant_folding_comparison() {
        // 5 > 3 → true
        let mut kind =
            ExprKind::Binary(Box::new(num_expr(5.0)), BinOp::Gt, Box::new(num_expr(3.0)));
        let mut ctx = OptCtx::new();
        optimize_expr(&mut kind, &mut ctx);
        assert!(matches!(kind, ExprKind::Bool(true)));
    }

    #[test]
    fn test_strength_reduction_mul_zero() {
        // x * 0 → 0
        let mut kind = ExprKind::Binary(
            Box::new(ident_expr("x")),
            BinOp::Mul,
            Box::new(num_expr(0.0)),
        );
        let mut ctx = OptCtx::new();
        optimize_expr(&mut kind, &mut ctx);
        assert!(matches!(kind, ExprKind::Number(n) if n == 0.0));
    }

    #[test]
    fn test_strength_reduction_mul_one() {
        // x * 1 → x
        let mut kind = ExprKind::Binary(
            Box::new(ident_expr("x")),
            BinOp::Mul,
            Box::new(num_expr(1.0)),
        );
        let mut ctx = OptCtx::new();
        optimize_expr(&mut kind, &mut ctx);
        assert!(matches!(kind, ExprKind::Ident(ref n) if n == "x"));
    }

    #[test]
    fn test_constant_propagation() {
        // let x = 5; x + 1 → 5 + 1 → 6
        let mut block = Block {
            span: dummy_span(),
            stmts: vec![
                Stmt::Let {
                    id: ExprId(0),
                    span: dummy_span(),
                    mutable: false,
                    name: "x".to_string(),
                    type_ann: None,
                    init: num_expr(5.0),
                },
                Stmt::Expr {
                    span: dummy_span(),
                    expr: binary_expr(ident_expr("x"), BinOp::Add, num_expr(1.0)),
                },
            ],
        };
        let mut ctx = OptCtx::new();
        optimize_block(&mut block, &mut ctx);
        // The second stmt should be folded to Number(6.0)
        if let Stmt::Expr { expr, .. } = &block.stmts[1] {
            assert!(matches!(expr.kind, ExprKind::Number(n) if n == 6.0));
        } else {
            panic!("Expected Expr stmt");
        }
    }

    #[test]
    fn test_dead_branch_elimination() {
        // if true { 1 } else { 2 } → Block containing 1
        let mut stmt = Stmt::If {
            span: dummy_span(),
            cond: bool_expr(true),
            then_: Block {
                span: dummy_span(),
                stmts: vec![Stmt::Expr {
                    span: dummy_span(),
                    expr: num_expr(1.0),
                }],
            },
            else_: Some(Block {
                span: dummy_span(),
                stmts: vec![Stmt::Expr {
                    span: dummy_span(),
                    expr: num_expr(2.0),
                }],
            }),
        };
        let mut ctx = OptCtx::new();
        optimize_stmt(&mut stmt, &mut ctx);
        // Should have been replaced with Block containing the then branch
        if let Stmt::Block(block) = &stmt {
            assert_eq!(block.stmts.len(), 1);
            if let Stmt::Expr { expr, .. } = &block.stmts[0] {
                assert!(matches!(expr.kind, ExprKind::Number(n) if n == 1.0));
            }
        } else {
            panic!("Expected Block stmt after dead branch elimination");
        }
    }

    #[test]
    fn test_dead_code_after_return() {
        let mut block = Block {
            span: dummy_span(),
            stmts: vec![
                Stmt::Return {
                    span: dummy_span(),
                    value: num_expr(42.0),
                },
                Stmt::Expr {
                    span: dummy_span(),
                    expr: num_expr(99.0),
                },
            ],
        };
        let mut ctx = OptCtx::new();
        optimize_block(&mut block, &mut ctx);
        assert_eq!(block.stmts.len(), 1);
        assert!(matches!(block.stmts[0], Stmt::Return { .. }));
    }

    #[test]
    fn test_unary_fold() {
        // -5 → -5
        let mut kind = ExprKind::Unary(UnOp::Neg, Box::new(num_expr(5.0)));
        let mut ctx = OptCtx::new();
        optimize_expr(&mut kind, &mut ctx);
        assert!(matches!(kind, ExprKind::Number(n) if n == -5.0));

        // !true → false
        let mut kind2 = ExprKind::Unary(UnOp::Not, Box::new(bool_expr(true)));
        optimize_expr(&mut kind2, &mut ctx);
        assert!(matches!(kind2, ExprKind::Bool(false)));
    }
}
