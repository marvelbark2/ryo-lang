//! `catch` (§9.4).
//!
//! The operand is lowered as it would be without its `catch`, under a handler
//! that takes errors, and faults too if an arm names `Fault`. If it does not
//! fail, its value goes into the register that the ways share. That is all that
//! this way has to do.
//!
//! The handler has the failure in a register of its own, which is full until the
//! arm is done. So the error can be borrowed from it, and whoever leaves out of an
//! arm releases it. Where no arm matches, the failure goes on as it is, with the
//! trace that it has.
//!
//! The arms, their guards and what is thrown in them have the handler around the
//! `catch`: that is the one that is there again as soon as the operand is written.
//!
//! # Savepoints
//!
//! Which `catch` has one says [`super::savepoint`]. It begins before the operand
//! and is released behind it. *Interim:* both stand under the handler around the
//! `catch`, so that if one of them fails it is as if something beside the operand
//! had failed. In the handler, the work is taken back before any arm is tried
//! (interim), and if that fails, that failure goes on in place of the other one.
//!
//! *Interim:* who leaves the operand with a `return`, `break` or `continue` has not
//! failed. So the mark is an entry of what is full ([`Held::Mark`]), and is
//! released on such a way. A failure that the `catch` does not take leaves the mark
//! behind: a `rollback` further out ends it, and so does the end of the
//! transaction.
//!
//! All three have the position of the `catch` (interim).
//!
//! ## Alternatives rejected
//!
//! - **One handler for both classes, always**, which goes on with a fault that no
//!   arm is for: each fault would come by, and with a savepoint it would take work
//!   back that whoever is further out takes back in any case.
//! - **`rollback` where an arm has matched**: a guard would see what the operand
//!   has written, and the arms behind it would not.
//! - **A copy of the arms for faults**: see [`crate::lower::flow::choose`].

use crate::lir::func::HandlerKind;
use crate::lir::id::TypeId;
use crate::lir::inst::Inst;
use crate::lir::reg::{RegType, Use};
use crate::lower::expr::frame::Held;
use crate::lower::expr::work::Fx;
use crate::lower::flow::block::way;
use crate::lower::flow::choose::{Caught, Failure, arms};
use crate::lower::flow::pattern::is_fault;
use crate::lower::{Cx, Value};
use ryo_sema::hir::{Arm, ExprId, Handler, PatKind};

/// Lowers [`ExprKind::Catch`](ryo_sema::hir::ExprKind::Catch).
pub(in crate::lower) async fn catch(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    operand: ExprId,
    handler: &Handler,
) -> Value {
    let span = f.body().expr(expr).span;
    let faults = match handler {
        Handler::All { .. } => false,
        Handler::Arms(arms) => takes_faults(&f.cx(), arms),
    };
    let is_savepoint = f.cx().is_savepoint(operand);
    let (mark, into, join, entry, failure, point, around) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let mark = cx.mark();
        let ty = cx.joined(expr);
        let into = ty.map(|ty| cx.fresh(ty));
        let (join, entry) = (cx.func.block(), cx.func.block());
        let around = cx.handler;
        let point = is_savepoint.then(|| cx.plain(RegType::Mark));
        if let Some(dst) = point {
            cx.emit_at(span, Inst::Savepoint { dst });
            cx.push(Held::Mark(dst, span), around);
        }
        let failure = cx.owned(RegType::Failure);
        let kind = HandlerKind::Catch { faults };
        let own = cx.func.handler(kind, entry, failure, around);
        cx.guard(Some(own));
        (mark, into, join, entry, failure, point, around)
    };
    way(f, operand, into).await;
    let none = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        cx.guard(around);
        cx.settle(mark);
        cx.jump(join);
        cx.func.start(entry);
        cx.keep(failure);
        if let Some(mark) = point {
            cx.emit_at(span, Inst::Rollback { mark, failure });
        }
        cx.func.block()
    };
    match handler {
        Handler::All { error, body } => {
            if let Some(local) = *error {
                let mut cx = f.cx();
                let cx = &mut **cx;
                let error = cx.part_of(failure, TypeId::ERROR);
                let read = Inst::FailureError {
                    dst: error,
                    failure: Use::read(failure),
                };
                cx.emit_at(span, read);
                cx.name(local, error);
            }
            way(f, *body, into).await;
            let mut cx = f.cx();
            cx.settle(mark);
            cx.jump(join);
        }
        Handler::Arms(all) => {
            let caught = {
                let mut cx = f.cx();
                let cx = &mut **cx;
                let class = faults.then(|| cx.plain(TypeId::INT));
                if let Some(dst) = class {
                    cx.emit(Inst::FailureKind { dst, failure });
                }
                Caught {
                    value: cx.part_of(failure, TypeId::ERROR),
                    failure: Some(Failure {
                        reg: failure,
                        class,
                    }),
                    arms: all,
                    into,
                    none,
                }
            };
            let ends = arms(f, caught, mark, span, join).await;
            let mut cx = f.cx();
            if ends {
                cx.func.start(none);
                cx.emit_at(span, Inst::Rethrow { failure });
            }
            cx.forget_down_to(mark);
        }
    }
    let mut cx = f.cx();
    cx.func.start(join);
    into.and_then(|into| cx.made(into))
}

/// Whether an arm names `Fault`, be it beside a `|`.
fn takes_faults(cx: &Cx<'_, '_, '_>, arms: &[Arm]) -> bool {
    let mut pending: Vec<_> = arms.iter().map(|arm| arm.pat).collect();
    while let Some(pat) = pending.pop() {
        match &cx.body.pat(pat).kind {
            PatKind::Or(sides) => pending.extend(sides),
            PatKind::ErrorType { error, .. } if is_fault(cx, *error) => return true,
            _ => {}
        }
    }
    false
}
