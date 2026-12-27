//! `throw`, and what `require` throws (§9.5).
//!
//! A failure that is written as one is an instruction, and nothing comes back
//! from it. It gives the error away: a value that somebody else has as well gets
//! a count first, so nobody has to release it on the way out.
//!
//! *Interim:* an error that was caught and is thrown again starts a new trace, at
//! the place of this `throw`. What goes on with the old one is a `catch` of which
//! no arm matches.
//!
//! *Interim:* what `require` throws has the position of the statement, and not of
//! its condition or of the error. The error is evaluated only where the condition
//! does not hold, and there the names of an `is` are not known.
//!
//! What a text stands for is built here. The library has a function for it,
//! `invalid`, but no program has to have its body, and a call would show in the
//! trace.
//!
//! ## Alternatives rejected
//!
//! - **`require` as an `if` with a `throw` in it**, made before lowering: the
//!   names of the condition would end with the `if`.
//! - **A constant for the one mistake that a text names**, where the text is a
//!   literal: a second way to build the same thing, for a value that is made where
//!   nothing is in a hurry.

use crate::lir::id::{Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::FieldInit;
use crate::lir::rules::Env;
use crate::lir::wire::List;
use crate::lower::call::parse;
use crate::lower::expr::Mark;
use crate::lower::expr::record::by_default;
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::calls::library::library_def;
use ryo_sema::hir::{ExprId, Otherwise};

/// The code of a mistake that only a text says something of.
const CODE: &str = "custom";

/// Lowers [`ExprKind::Throw`](ryo_sema::hir::ExprKind::Throw).
pub(in crate::lower) async fn throw(f: Fx<'_, '_, '_, '_, '_>, error: ExprId, span: Span) -> Value {
    let mark = f.cx().mark();
    let error = f.value(error).await;
    give_away(&mut f.cx(), error, mark, span);
    None
}

/// Throws an error, if there is one, and goes on where nothing comes, with no more
/// full than at the mark.
fn give_away(cx: &mut Cx<'_, '_, '_>, error: Value, mark: Mark, span: Span) {
    if let Some(error) = error {
        let error = cx.take(error);
        cx.emit_at(span, Inst::Throw { error });
    }
    cx.after_the_end();
    cx.forget_down_to(mark);
}

/// Lowers [`StmtKind::Require`](ryo_sema::hir::StmtKind::Require). The names of
/// the condition belong to the block around.
pub(in crate::lower) async fn require(
    f: Fx<'_, '_, '_, '_, '_>,
    cond: ExprId,
    otherwise: Otherwise,
    span: Span,
) -> Value {
    let mark = f.cx().mark();
    let (yes, no) = f.blocks();
    f.condition(cond, yes, no).await;
    let full = f.cx().set_height(mark);
    f.cx().func.start(no);
    match otherwise {
        Otherwise::Bare => {
            let mut cx = f.cx();
            let error = forbidden(&mut cx, span);
            give_away(&mut cx, error, mark, span);
        }
        Otherwise::Error(error) => {
            throw(f, error, span).await;
        }
        Otherwise::Message(text) => {
            let text = f.value(text).await;
            let mut cx = f.cx();
            if let Some(text) = text {
                refuse(&mut cx, text, span);
            }
            cx.after_the_end();
            cx.forget_down_to(mark);
        }
    }
    let mut cx = f.cx();
    cx.set_height(full);
    cx.func.start(yes);
    None
}

/// A line of a table that says `require`, which is no statement: goes on
/// if the row passes, and throws the library's `Invalid` with this message if it
/// does not. Whoever writes a row evaluates the condition, and calls it with the
/// answer.
pub fn require_of_table(cx: &mut Cx<'_, '_, '_>, holds: Reg, message: &str, span: Span) {
    let (yes, no) = (cx.func.block(), cx.func.block());
    cx.branch(holds, yes, no);
    cx.func.start(no);
    let text = cx.whole.str_const(message);
    let text = cx.constant(text, TypeId::STR);
    refuse(cx, text, span);
    cx.func.start(yes);
}

/// The library's `Forbidden`, as it is without arguments.
fn forbidden(cx: &mut Cx<'_, '_, '_>, span: Span) -> Value {
    match library_def(cx.whole.calls.program(), "Forbidden") {
        Some(def) => by_default(cx, def, span),
        None => cx.defect("a library without `Forbidden`"),
    }
}

/// Throws the library's `Invalid` with one mistake, of which there is this text.
fn refuse(cx: &mut Cx<'_, '_, '_>, text: Reg, span: Span) {
    let Some(invalid) = cx.whole.invalid() else {
        cx.defect("a library without `Invalid`");
        return;
    };
    let names = cx.whole.image.types().fields(invalid.item).iter();
    let names: Vec<(Box<str>, bool)> = names.map(|f| (f.name.clone(), f.optional)).collect();
    let mut fields = Vec::with_capacity(names.len());
    for (name, is_optional) in names {
        let value = match &*name {
            "message" => text,
            "field" | "code" => {
                let value = if *name == *"code" { CODE } else { "" };
                let value = cx.whole.str_const(value);
                cx.constant(value, TypeId::STR)
            }
            _ if is_optional => {
                fields.push(FieldInit::Absent);
                continue;
            }
            _ => {
                cx.defect("a `FieldError` with more in it");
                return;
            }
        };
        fields.push(FieldInit::Value(cx.take(value)));
    }
    let item = cx.owned(invalid.item);
    cx.emit(Inst::NewObject {
        dst: item,
        ty: invalid.item,
        fields: List::of(&fields),
    });
    let errors = cx.owned(invalid.list);
    cx.emit(Inst::NewList {
        dst: errors,
        items: List::of(&[item]),
    });
    parse::throw(cx, invalid, errors, span);
}
