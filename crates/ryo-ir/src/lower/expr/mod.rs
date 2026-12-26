//! Expressions: their values, in the order in which §7.1 evaluates them.
//!
//! | Module | Has |
//! |---|---|
//! | `work` | the list of what is half done, in place of the native stack |
//! | [`frame`] | registers, and who has the count of what is in them |
//! | `facts` | when a variable changes |
//! | `plain` | literals, names, operators, text, lists and maps |
//! | `convert` | the conversions of §5.11 and the checks of §5.5 |
//! | `record` | what builds an object |
//!
//! Each node has one function, which `start` finds. It asks for the value of
//! one operand after the other, and writes its instruction when it has them
//! all. Whether an operand has to be secured against what a later one does is
//! asked of `facts`, once for each operand.
//!
//! # A value that is not there
//!
//! `None` says that no value comes of an expression. There are three reasons,
//! and the caller does not ask which: its type is `void`; nothing comes back
//! from it; something in it is not lowered yet. A node of which an operand is
//! `None` evaluates the others, so that all that is missing gets noted, and
//! writes nothing. That is right for the second reason, since the code after it
//! is not reached, and for the third, since the function is dropped. If it
//! happened for no reason, the function would silently do less than its source;
//! so whoever has no value to give, and does not know why, writes a read of an
//! empty register (`Cx::nothing`). The builder leaves it out where it is not
//! reached, and refuses the function where it is.
//!
//! Nobody has to remember it: the list in `work` writes one behind every node
//! whose type has values and that gave none, unless the function is refused or
//! dropped already.
//!
//! # For `lower::fail`
//!
//! [`value`] and [`unused`] are what it calls, with
//! [`condition`](super::flow::condition) and [`arms`](super::flow::arms) of
//! [`super::flow`], and the functions that [`frame`] lists. *Interim:* the
//! signatures of the four are fixed here.
//!
//! ## Alternatives rejected
//!
//! - **A register that the caller names** for each value (`into: Reg`): a name
//!   would be copied where it could be read, and every operand of a `+` would
//!   need a register before its kind is known.
//! - **A trait with a method for each node**: its default methods hide a node
//!   that nobody lowers. The `match` in `start` has no `_`.

pub(in crate::lower) mod convert;
pub(in crate::lower) mod facts;
pub mod frame;
pub(in crate::lower) mod plain;
pub(in crate::lower) mod record;
pub(in crate::lower) mod work;

pub use frame::{Mark, State};

use super::{Cx, Value, call, flow};
use ryo_sema::hir::{ExprId, ExprKind, LiteralKind, StmtKind};
use work::{Fx, Job, Work, run};

/// The value of an expression, with the code for it. If it is a temporary, it is
/// on the stack of what is full ([`frame`]) and the caller gives it back.
pub fn value(cx: &mut Cx<'_, '_, '_>, expr: ExprId) -> Value {
    run(cx, Job::Value(expr))
}

/// Evaluates an expression whose value nobody wants. If there is one, it is
/// released.
pub fn unused(cx: &mut Cx<'_, '_, '_>, expr: ExprId) {
    let mark = cx.mark();
    run(cx, Job::Value(expr));
    cx.settle(mark);
}

/// The value of an expression without operands: a register that is there, or a
/// constant.
pub(in crate::lower) fn leaf(cx: &mut Cx<'_, '_, '_>, expr: ExprId) -> Option<Value> {
    let node = cx.body.expr(expr);
    match &node.kind {
        ExprKind::Literal(literal) => match literal.kind {
            LiteralKind::Sql | LiteralKind::Sh => Some(cx.lacks("data", node.span)),
            _ => Some(plain::literal(cx, node.ty, literal)),
        },
        ExprKind::Local(local) => Some(plain::local(cx, *local)),
        ExprKind::OwnField(name) => Some(plain::own_field(cx, *name)),
        _ => None,
    }
}

/// The function that lowers something, on the list.
pub(in crate::lower) fn start<'s>(f: Fx<'s, '_, '_, '_, '_>, job: Job<'s>) -> Work<'s> {
    match job {
        Job::Value(expr) => node(f, expr),
        Job::Stmt(stmt) => statement(f, stmt),
        Job::Condition { expr, yes, no } => Box::pin(flow::cond::condition(f, expr, yes, no)),
        Job::Arms(arms) => Box::pin(flow::choose::caught(f, arms)),
    }
}

fn node<'s>(f: Fx<'s, '_, '_, '_, '_>, expr: ExprId) -> Work<'s> {
    let node = f.body().expr(expr);
    let span = node.span;
    match &node.kind {
        // Those three are answered before anybody asks for a function.
        ExprKind::Literal(_) | ExprKind::Local(_) | ExprKind::OwnField(_) => {
            Box::pin(async move { leaf(&mut f.cx(), expr).flatten() })
        }
        ExprKind::Template(template) => Box::pin(plain::template(f, expr, template)),
        ExprKind::Name(name) => Box::pin(plain::name(f, expr, name)),
        ExprKind::Unary { op, operand } => Box::pin(plain::unary(f, expr, *op, *operand)),
        ExprKind::Binary { op, left, right } => {
            Box::pin(plain::binary(f, expr, *op, *left, *right))
        }
        ExprKind::Logic { op, left, right } => {
            Box::pin(flow::cond::logic(f, expr, *op, *left, *right))
        }
        ExprKind::In { value, within } => Box::pin(flow::cond::within(f, expr, *value, *within)),
        ExprKind::Is { .. } => Box::pin(flow::cond::as_bool(f, expr)),
        ExprKind::Throw(_) => Box::pin(async move { outside(f, expr, super::fail::throw) }),
        ExprKind::Field { subject, name } => Box::pin(plain::field(f, expr, *subject, *name)),
        ExprKind::Safe {
            subject,
            receiver,
            access,
        } => Box::pin(flow::cond::safe(f, expr, *subject, *receiver, *access)),
        ExprKind::Index { subject, at } => Box::pin(plain::index(f, expr, *subject, *at)),
        ExprKind::Call(call) => Box::pin(call::call(f, expr, call)),
        ExprKind::Update { place, call } => Box::pin(call::update::update(f, expr, place, call)),
        ExprKind::Operation { .. } | ExprKind::Relation { .. } | ExprKind::Project { .. } => {
            Box::pin(async move { f.cx().lacks("data", span) })
        }
        ExprKind::Record { entries, defaults } => {
            Box::pin(record::literal(f, expr, entries, defaults))
        }
        ExprKind::List(items) => Box::pin(plain::list(f, expr, items)),
        ExprKind::Map(entries) => Box::pin(plain::map(f, expr, entries)),
        ExprKind::Block(block) => Box::pin(flow::block::block(f, expr, block)),
        ExprKind::If { .. } => Box::pin(flow::block::branches(f, expr)),
        ExprKind::Match { subject, arms } => {
            Box::pin(flow::choose::choose(f, expr, *subject, arms))
        }
        ExprKind::Catch { .. } => Box::pin(async move { outside(f, expr, super::fail::catch) }),
        ExprKind::For {
            over,
            names,
            body,
            yields,
        } => {
            if *yields {
                Box::pin(async move { f.cx().lacks("markup", span) })
            } else {
                Box::pin(flow::loops::each(f, expr, over, names, *body))
            }
        }
        ExprKind::Lambda(lambda) => {
            let lambda = *lambda;
            Box::pin(async move { call::value::lambda(&mut f.cx(), lambda) })
        }
        ExprKind::Element(_) | ExprKind::Fragment(_) => {
            Box::pin(async move { f.cx().lacks("markup", span) })
        }
        ExprKind::Convert {
            operand,
            conversion,
        } => Box::pin(convert::convert(f, expr, *operand, conversion)),
        ExprKind::Narrow(operand) => Box::pin(convert::narrow(f, expr, *operand)),
        ExprKind::ResultConversion(conversion) => {
            Box::pin(call::result::result(f, expr, conversion))
        }
        ExprKind::Link { literal, target } => Box::pin(plain::link(f, expr, *literal, target)),
        ExprKind::Error(_) => {
            Box::pin(async move { f.cx().defect("a node that an error was reported for") })
        }
    }
}

/// What [`super::fail`] writes. It works with the [`Cx`] itself, and begins a
/// list of its own for what is in its nodes.
fn outside(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    lower: fn(&mut Cx<'_, '_, '_>, ExprId) -> Value,
) -> Value {
    let mut cx = f.cx();
    let known = cx.whole.missing.len();
    let value = lower(&mut cx, expr);
    // It notes what it cannot do, and only here is it known that the value of
    // the node is not there because of it.
    if value.is_none() && cx.whole.missing.len() > known {
        cx.state.lacks = true;
    }
    if matches!(cx.body.expr(expr).kind, ExprKind::Throw(_)) {
        cx.after_the_end();
    }
    value
}

fn statement<'s>(f: Fx<'s, '_, '_, '_, '_>, stmt: ryo_sema::hir::StmtId) -> Work<'s> {
    let node = f.body().stmt(stmt);
    match &node.kind {
        StmtKind::Let { pat, ty: _, value } => Box::pin(flow::block::name(f, *pat, *value)),
        StmtKind::Var {
            local,
            ty: _,
            value,
        } => Box::pin(flow::block::var(f, *local, *value)),
        StmtKind::Assign { place, op, value } => {
            Box::pin(flow::assign::assign(f, node.span, place, *op, *value))
        }
        StmtKind::While { cond, body } => Box::pin(flow::loops::repeat(f, node.span, *cond, *body)),
        StmtKind::Return(value) => Box::pin(flow::exits::back(f, *value)),
        StmtKind::Break => Box::pin(async move { flow::exits::out(&mut f.cx(), false) }),
        StmtKind::Continue => Box::pin(async move { flow::exits::out(&mut f.cx(), true) }),
        StmtKind::Require { .. } => Box::pin(async move {
            super::fail::require(&mut f.cx(), stmt);
            None
        }),
        StmtKind::Defer(_) => Box::pin(async move {
            super::fail::defer(&mut f.cx(), stmt);
            None
        }),
        StmtKind::Parallel(branches) => {
            Box::pin(async move { call::value::parallel(&mut f.cx(), node.span, branches) })
        }
        StmtKind::Expr(expr) => {
            let expr = *expr;
            Box::pin(async move {
                f.unused(expr).await;
                None
            })
        }
    }
}
