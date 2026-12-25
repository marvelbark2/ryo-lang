//! `throw`, `catch`, `require` and `defer`.
//!
//! The rest of lowering calls the functions here at the places named below, and
//! knows nothing of handlers. In turn they lower what is in their nodes with
//! [`super::expr`]. Until they are written each notes what is missing.
//!
//! | Function | Is called |
//! |---|---|
//! | [`begin`] | first in each function, when its parameters are in `locals` |
//! | [`throw`], [`catch`] | for these expressions |
//! | [`require`], [`defer`] | for these statements |
//! | [`end_scope`] | where a block is left, with its locals still in scope: at its end, and at each `break` or `continue` that leads out of it. A loop has such a block too. The outermost block of a function is no case of it |
//! | [`leave`] | before each `ret`, when the result is in its register: a `return`, and the end of the function |
//!
//! `break` and `continue` run no deferred code, since a `defer` belongs to the
//! function or lambda (§9.6). Nothing is called at an instruction that can
//! fail: it goes to the handler that [`FuncBuilder::protect`] named last.
//!
//! [`FuncBuilder::protect`]: crate::lir::builder::FuncBuilder::protect

use super::{Cx, Value};
use ryo_sema::hir::{ExprId, LocalId, StmtId};

/// What the deferred code of a function needs while the function is lowered.
/// It is empty until [`begin`], and only this module looks into it.
#[derive(Debug, Default)]
pub struct Defers {}

/// Prepares for the `defer`s in the function.
pub fn begin(cx: &mut Cx<'_, '_, '_>) {
    let _ = cx;
}

/// Lowers [`ExprKind::Throw`](ryo_sema::hir::ExprKind::Throw). Nothing comes
/// back from it: the caller goes on in a new block, or not at all.
pub fn throw(cx: &mut Cx<'_, '_, '_>, expr: ExprId) -> Value {
    let span = cx.body.expr(expr).span;
    cx.missing("throw", span)
}

/// Lowers [`ExprKind::Catch`](ryo_sema::hir::ExprKind::Catch), with its
/// operand and its arms. Whether it is a savepoint is asked of
/// [`ryo_sema::effects::within`] for the operand (§19.5(1)).
pub fn catch(cx: &mut Cx<'_, '_, '_>, expr: ExprId) -> Value {
    let span = cx.body.expr(expr).span;
    cx.missing("catch", span)
}

/// Lowers [`StmtKind::Require`](ryo_sema::hir::StmtKind::Require).
pub fn require(cx: &mut Cx<'_, '_, '_>, stmt: StmtId) {
    let span = cx.body.stmt(stmt).span;
    cx.missing("require", span);
}

/// Lowers [`StmtKind::Defer`](ryo_sema::hir::StmtKind::Defer).
pub fn defer(cx: &mut Cx<'_, '_, '_>, stmt: StmtId) {
    let span = cx.body.stmt(stmt).span;
    cx.missing("defer", span);
}

/// Keeps the values of these locals for the entries that were deferred with
/// them (§9.6(3)): the locals of the block that is being left. Those of the
/// outermost block live until [`leave`] and need no call.
pub fn end_scope(cx: &mut Cx<'_, '_, '_>, locals: &[LocalId]) {
    let _ = (cx, locals);
}

/// Runs what is deferred, as the function is left without a failure. `result`
/// is kept until after it.
pub fn leave(cx: &mut Cx<'_, '_, '_>, result: Value) {
    let _ = (cx, result);
}
