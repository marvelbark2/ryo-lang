//! What a value becomes as a response (§13.1).
//!
//! The checker says at each node which row of the table it is. What follows from
//! the row is a plan, one for each node, which the runtime runs: the code hands
//! it the value and gets the `Response`. So a function that has such a node is
//! finished when the plans are written, and not before.
//!
//! What a value looks like as JSON is said by the codec of its type. Codecs are
//! made by another task, and found in
//! [`Lowering::codecs`](crate::lower::Lowering::codecs). *Interim:* the only ones
//! that are made here are those of a scalar, a `str` and a plain enum, which have
//! one leaf; for any other type without one, that is noted as missing.
//!
//! A result that is a query has not run yet. Its statement is a plan too, and
//! runs first; what it gives is converted like any list.
//!
//! ## Alternatives rejected
//!
//! - **One plan for each type**, shared by the nodes: a failure in it, such as a
//!   text that is no valid header, would be reported at the first of them.
//! - **The query as the operand of the conversion**: the plan of a response would
//!   be one that talks to the database, in its own form beside all others.

use super::super::expr::work::Fx;
use super::super::{Cx, Value};
use crate::lir::id::{PlanId, Reg};
use crate::lir::inst::Inst;
use crate::lir::ty::TyRef;
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_plan::codec::{CodecPlan, Node as Leaf};
use ryo_plan::common::{Content, Place, Signature, Ty as PlanTy};
use ryo_plan::id::CodecId;
use ryo_plan::route::{ResultPlan, ResultRow as Row};
use ryo_sema::effects::can_wait;
use ryo_sema::hir::{ExprId, Node, ResultConversion, ResultRow};
use ryo_sema::ty::{Scalar, Ty, TyKind};

pub(in crate::lower) async fn result(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    conversion: &ResultConversion,
) -> Value {
    let mark = f.cx().mark();
    let given = match conversion.operand {
        None => None,
        Some(operand) => {
            let is_void = matches!(conversion.row, ResultRow::Void);
            match f.value(operand).await {
                Some(value) => Some((operand, value)),
                None if is_void => None,
                None => return None,
            }
        }
    };
    let mut cx = f.cx();
    let cx = &mut **cx;
    let span = cx.body.expr(expr).span;
    let ty = given.map(|(operand, _)| cx.body.expr(operand).ty);
    let mut value = given.map(|(_, value)| value);
    let row = match conversion.row {
        ResultRow::Response => return value,
        ResultRow::Void => {
            cx.settle(mark);
            value = None;
            Row::Empty
        }
        ResultRow::Html => Row::Html,
        ResultRow::Stream => Row::Stream(content(cx, ty?, span)?),
        ResultRow::Data => Row::Data(codec(cx, ty?, span)?),
        ResultRow::Query => {
            let codec = codec(cx, ty?, span)?;
            value = Some(rows(cx, expr, value?, span)?);
            Row::Data(codec)
        }
    };
    let to = cx.ty(cx.body.expr(expr).ty)?;
    let params: Vec<PlanTy> = value
        .iter()
        .map(|&value| PlanTy::from(cx.type_of_reg(value)))
        .collect();
    let results = [PlanTy::from(to)];
    let waits = can_wait(cx.whole.calls, cx.id, Node::Expr(expr));
    let signature = if waits {
        Signature::waiting(params, results)
    } else {
        Signature::direct(params, results)
    };
    let place = place_of(cx, span);
    let plan = cx.whole.plans.add(ResultPlan {
        row,
        signature,
        place,
    });
    let dst = run(cx, plan.into(), value.as_slice(), to, waits, span);
    cx.finish(mark, dst)
}

/// Runs a plan with one result.
fn run(
    cx: &mut Cx<'_, '_, '_>,
    plan: PlanId,
    args: &[Reg],
    result: TyRef,
    waits: bool,
    span: Span,
) -> Reg {
    let dst = cx.fresh(result);
    let results = [dst];
    let (results, args) = (List::of(&results), List::of(args));
    cx.emit_at(
        span,
        if waits {
            Inst::RunPlanWait {
                results,
                plan,
                args,
            }
        } else {
            Inst::RunPlan {
                results,
                plan,
                args,
            }
        },
    );
    cx.state.runs_plan = true;
    dst
}

/// The rows of a query: what its statement gives.
fn rows(cx: &mut Cx<'_, '_, '_>, expr: ExprId, query: Reg, span: Span) -> Option<Reg> {
    let Some(&statement) = cx.whole.statements.get(&(cx.id, expr)) else {
        cx.lacks("data", span);
        return None;
    };
    let plan = cx.whole.plans.statement(statement);
    let result = plan.and_then(|plan| match plan.signature.results[..] {
        [ty] => Some(TyRef::from(ty)),
        _ => None,
    });
    let Some(result) = result else {
        cx.defect("a statement of a result that gives no rows");
        return None;
    };
    let rows = run(cx, statement.into(), &[query], result, true, span);
    cx.keep(rows);
    Some(rows)
}

/// Where a plan comes from.
fn place_of(cx: &Cx<'_, '_, '_>, span: Span) -> Place {
    let at = cx.whole.position(span);
    let file = cx.whole.sources.file(span.file).name();
    Place::new(file, at.at.line, at.at.column)
}

/// What the items of a stream are to whoever reads the response.
fn content(cx: &mut Cx<'_, '_, '_>, stream: Ty, span: Span) -> Option<Content> {
    let types = &cx.whole.calls.program().types;
    let TyKind::Stream(item) = types.kind(types.base(stream)) else {
        cx.defect("a response by a stream that is none");
        return None;
    };
    Some(match types.kind(types.base(item)) {
        TyKind::Scalar(Scalar::Html) => Content::Html,
        TyKind::Scalar(Scalar::Bytes) => Content::Bytes,
        _ => Content::Json(codec(cx, item, span)?),
    })
}

/// The codec of a type.
fn codec(cx: &mut Cx<'_, '_, '_>, ty: Ty, span: Span) -> Option<CodecId> {
    if let Some(&known) = cx.whole.codecs.get(&ty) {
        return Some(known);
    }
    let types = &cx.whole.calls.program().types;
    let base = types.base(types.without_null(ty));
    let is_leaf = matches!(types.kind(base), TyKind::Scalar(_)) || types.is_plain_enum(base);
    if !is_leaf {
        cx.lacks("a codec", span);
        return None;
    }
    let node = Leaf::leaf(PlanTy::from(cx.ty(ty)?));
    let place = place_of(cx, span);
    let nodes = [node].into();
    let known = cx.whole.plans.add(CodecPlan { nodes, place });
    cx.whole.codecs.insert(ty, known);
    Some(known)
}
