//! Calls that change what they are called on (form 6): `xs.push(x)`.
//!
//! The receiver is the first operand, so it is read before the arguments are
//! evaluated: in `xs[9].push(f())` the fault comes before `f` runs, and if `f()`
//! stood for something that assigns `xs`, the list from before is the one that
//! grows. The native takes the count of the receiver and gives back the changed
//! one, which is checked against the type of the place and then stored there.
//!
//! # Whose count the native gets
//!
//! If nobody else has one, it changes the object where it is; else it makes a
//! copy. So the value is taken out of its place, but only where nothing in the
//! arguments names the variable, be it to read, to change or to capture it. If
//! something does, the native gets a second count.
//!
//! | The place | is emptied |
//! |---|---|
//! | the variable itself, or a field of it | right before the call: no failure of an argument can find it empty |
//! | an element, or what is below one | before the arguments, since reading it can fail. Nothing in them may leave the loop or the function |
//!
//! A variable is emptied by moving its count, a field or an element by an
//! exchange for something empty. In neither case may anybody see the variable
//! after a failure of the call: if deferred code names it, or a `catch` stands
//! between, the native gets a second count.
//!
//! ## Alternatives rejected
//!
//! - **Always a second count**: each `push` in a loop would copy the list.
//! - **No second count where the arguments only read the variable**, as in
//!   `xs.push(xs.len())`: they are done when the variable is emptied, so nobody
//!   would see it. The decisions for this task want the count.
//! - **A native that is given the place**: it would have to know of variables,
//!   and of records with invariants.

use super::super::expr::convert::checked;
use super::super::expr::work::Fx;
use super::super::flow::assign::{New, Spot, indexes};
use super::super::{Cx, Value};
use super::function::arguments;
use super::library::called;
use crate::image::ConstValue;
use crate::lir::id::Reg;
use crate::lir::inst::Inst;
use crate::lir::operand::Step;
use crate::lir::rules::Env;
use crate::lir::ty::{Kind, TyRef};
use crate::lir::wire::List;
use ryo_base::Span;
use ryo_sema::hir::{ArgValue, Call, ExprId, Place};

/// When the receiver is read, and whose count the native gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// After the arguments, with the count of the place.
    Late,
    /// Before the arguments, with the count of the place.
    Early,
    /// Before the arguments, with a count of its own.
    Shared,
}

pub(in crate::lower) async fn update<'p>(
    f: Fx<'_, '_, '_, '_, 'p>,
    expr: ExprId,
    place: &'p Place,
    call: &'p Call,
) -> Value {
    let mark = f.cx().mark();
    let at = indexes(place);
    let args: Vec<ExprId> = call
        .args
        .iter()
        .filter_map(|arg| match arg.value {
            ArgValue::Expr(value) => Some(value),
            ArgValue::Type(_) | ArgValue::Job { .. } => None,
        })
        .collect();
    let given = match args.last().or(at.last()) {
        Some(&last) => f.until(&at, last).await?,
        None => Vec::new(),
    };
    let (spot, how, early) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let span = cx.body.expr(expr).span;
        let spot = Spot::of(cx, place, &given)?;
        let how = how(cx, expr, &spot, &args);
        let early = match how {
            How::Late => None,
            How::Early => Some(taken_out(cx, &spot, span)?),
            How::Shared => {
                let old = spot.read(cx);
                Some(cx.retained(old))
            }
        };
        if let Some(early) = early {
            cx.keep(early);
        }
        (spot, how, early)
    };
    let given = arguments(f, call).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    let given = given?;
    let span = cx.body.expr(expr).span;
    let receiver = match early {
        Some(early) => cx.take(early),
        None if spot.path.is_empty() => spot.root,
        None => taken_out(cx, &spot, span)?,
    };
    let (changed, value) = called(cx, expr, call, &given, Some(receiver))?;
    let Some(changed) = changed else {
        return cx.defect("a call that changes nothing");
    };
    cx.keep(changed);
    checked(cx, changed, place.ty(), span);
    if how == How::Late && spot.path.is_empty() {
        let src = cx.take(changed);
        cx.emit(Inst::Move {
            dst: spot.root,
            src,
        });
    } else {
        let change = cx.state.facts.update(expr);
        spot.change(cx, New::Value(changed), change, span);
    }
    cx.leave_with(mark, value)
}

fn how(cx: &Cx<'_, '_, '_>, expr: ExprId, spot: &Spot<'_>, args: &[ExprId]) -> How {
    let facts = &cx.state.facts;
    if facts.outlives(spot.var, facts.update(expr)) {
        return How::Shared;
    }
    if !spot.path.is_empty() && empty(cx, spot).is_none() {
        return How::Shared;
    }
    let there = match args {
        [] => None,
        [first, ..] => args.last().map(|last| facts.across(*first, *last)),
    };
    let is_index = |step: &Step| !matches!(step, Step::Field(_));
    if spot.path.iter().any(is_index) {
        let is_free =
            there.is_none_or(|there| !facts.is_used(spot.var, there) && !facts.has_exit(there));
        return if is_free { How::Early } else { How::Shared };
    }
    match there {
        Some(there) if facts.is_used(spot.var, there) => How::Shared,
        _ => How::Late,
    }
}

/// Something empty of the type of what is at the end of a path.
fn empty(cx: &Cx<'_, '_, '_>, spot: &Spot<'_>) -> Option<(TyRef, ConstValue)> {
    let ty = spot.ty();
    let value = match cx.whole.image.types().kind(ty.ty)? {
        Kind::List { .. } => ConstValue::List(Box::default()),
        Kind::Map { .. } => ConstValue::Map(Box::default()),
        Kind::Str => ConstValue::Str(Box::default()),
        Kind::Bytes => ConstValue::Bytes(Box::default()),
        _ => return None,
    };
    Some((ty, value))
}

/// Takes the value out of a field or an element, in which something empty stands
/// until the new one is stored.
fn taken_out(cx: &mut Cx<'_, '_, '_>, spot: &Spot<'_>, span: Span) -> Option<Reg> {
    let (ty, value) = empty(cx, spot)?;
    let value = cx.constant_of(ty, value);
    let value = cx.constant(value, ty);
    let value = cx.retained(value);
    let dst = cx.owned(ty);
    cx.emit_at(
        span,
        Inst::Exchange {
            dst,
            root: spot.root,
            path: List::of(&spot.path),
            value,
        },
    );
    Some(dst)
}
