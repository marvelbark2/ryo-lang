//! `for` and `while` (§7.7).
//!
//! What a loop walks over is evaluated once and held until the loop is left. If
//! it is read from a variable, the loop has a count of its own, or its own
//! number: the body may change the variable, and the loop does not follow.
//!
//! In each round the first thing in the body is a `signal_check`, which stops the
//! function if somebody wants that. It stands behind the step or the condition,
//! so a loop that is over does not ask.
//!
//! A range is compared before the loop and steps after the body: its last number
//! may be the largest there is, to which nothing can be added.
//!
//! A `break` in the condition of a `while` leaves the loop around it. *Interim:*
//! no rule says which one it is of; in the condition, this loop has not begun.
//!
//! ## Alternatives rejected
//!
//! - **`signal_check` before the step**: a loop over nothing would ask once, and
//!   each other one once too often.
//! - **A copy of the condition behind the body**, which saves a jump: the code
//!   would double with each loop in a condition.

use super::exits::Loop;
use crate::lir::id::{BlockId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::CheckMode;
use crate::lir::reg::{RegType, Use};
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lower::expr::Mark;
use crate::lower::expr::plain::operands;
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::hir::{ExprId, LocalId, Over, Range};

pub(in crate::lower) async fn each(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    over: &Over,
    names: &[LocalId],
    body: ExprId,
) -> Value {
    match over {
        Over::List(list) => items(f, expr, *list, names, body).await,
        Over::Map(map) => entries(f, expr, *map, names, body).await,
        Over::Range(range) => numbers(f, expr, *range, names, body).await,
        Over::Stream(source) | Over::Query(source) => arrivals(f, expr, *source, names, body).await,
    }
}

impl Cx<'_, '_, '_> {
    /// Keeps what a loop walks over, whatever the body does.
    fn hold_all(&mut self, whole: Reg) -> Reg {
        let whole = self.secured(whole);
        self.hold(whole);
        whole
    }

    fn check(&mut self, span: Span) {
        let mode = CheckMode::Deliver;
        self.emit_at(span, Inst::SignalCheck { mode });
    }
}

/// Where a loop goes on, and with how much full.
struct Ends {
    base: Mark,
    next: BlockId,
    done: BlockId,
}

/// The body of a loop, which begins in the current block and ends with a jump to
/// the next round. Goes on behind the loop.
async fn round(f: Fx<'_, '_, '_, '_, '_>, names: &[(LocalId, Reg)], body: ExprId, ends: Ends) {
    let Ends { base, next, done } = ends;
    {
        let mut cx = f.cx();
        let scopes = cx.state.scopes.len();
        cx.state.loops.push(Loop {
            base,
            scopes,
            done,
            next,
        });
        cx.open_scope();
        for &(name, reg) in names {
            cx.name(name, reg);
        }
    }
    f.unused(body).await;
    let mut cx = f.cx();
    cx.close_scope();
    cx.settle(base);
    cx.jump(next);
    cx.state.loops.pop();
    cx.func.start(done);
}

/// `while`.
pub(in crate::lower) async fn repeat(
    f: Fx<'_, '_, '_, '_, '_>,
    span: Span,
    cond: ExprId,
    body: ExprId,
) -> Value {
    let (base, next, first, done, scopes) = {
        let mut cx = f.cx();
        let (next, first, done) = (cx.func.block(), cx.func.block(), cx.func.block());
        cx.jump(next);
        cx.func.start(next);
        let scopes = cx.state.scopes.len();
        // The names of the condition are there in the body.
        cx.open_scope();
        (cx.mark(), next, first, done, scopes)
    };
    f.condition(cond, first, done).await;
    {
        let mut cx = f.cx();
        cx.func.start(first);
        cx.check(span);
        cx.state.loops.push(Loop {
            base,
            scopes,
            done,
            next,
        });
    }
    f.unused(body).await;
    let mut cx = f.cx();
    cx.close_scope();
    cx.settle(base);
    cx.jump(next);
    cx.state.loops.pop();
    cx.func.start(done);
    None
}

async fn items(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    list: ExprId,
    names: &[LocalId],
    body: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let span = f.body().expr(expr).span;
    let list = f.value(list).await?;
    let (given, ends) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let list = cx.hold_all(list);
        let ty = cx.type_of_reg(list).ty;
        let Some(&Kind::List { elem }) = cx.whole.image.types().kind(ty) else {
            return cx.defect("a loop over what is no list");
        };
        let at = cx.plain(TypeId::INT);
        let before = cx.int(-1);
        cx.put(at, before);
        let item = cx.part_of(list, elem);
        let (next, round, done) = (cx.func.block(), cx.func.block(), cx.func.block());
        cx.jump(next);
        cx.func.start(next);
        cx.emit(Inst::ListNext {
            item,
            list,
            at,
            body: round,
            done,
        });
        cx.func.start(round);
        cx.check(span);
        let given = match *names {
            [index, name] => vec![(index, at), (name, item)],
            [name] => vec![(name, item)],
            _ => Vec::new(),
        };
        let base = cx.mark();
        (given, Ends { base, next, done })
    };
    round(f, &given, body, ends).await;
    f.cx().settle(mark);
    None
}

async fn entries(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    map: ExprId,
    names: &[LocalId],
    body: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let span = f.body().expr(expr).span;
    let map = f.value(map).await?;
    let (given, ends) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let map = cx.hold_all(map);
        let ty = cx.type_of_reg(map).ty;
        let Some(&Kind::Map { key, value }) = cx.whole.image.types().kind(ty) else {
            return cx.defect("a loop over what is no map");
        };
        let cursor = cx.plain(RegType::Cursor);
        cx.emit(Inst::MapStart { dst: cursor, map });
        let (key, value) = (cx.part_of(map, key), cx.part_of(map, value));
        let (next, round, done) = (cx.func.block(), cx.func.block(), cx.func.block());
        cx.jump(next);
        cx.func.start(next);
        cx.emit(Inst::MapNext {
            key,
            value,
            map,
            cursor,
            body: round,
            done,
        });
        cx.func.start(round);
        cx.check(span);
        let given = names.iter().copied().zip([key, value]).collect::<Vec<_>>();
        let base = cx.mark();
        (given, Ends { base, next, done })
    };
    round(f, &given, body, ends).await;
    f.cx().settle(mark);
    None
}

async fn numbers(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    range: Range,
    names: &[LocalId],
    body: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let span = f.body().expr(expr).span;
    let inclusive = range.inclusive;
    let ends = operands(f, &[range.low, range.high]).await?;
    let (at, end, first, next, done) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let at = cx.apart(ends[0]);
        let end = cx.hold_all(ends[1]);
        let is = cx.plain(TypeId::BOOL);
        let (dst, a, b) = (is, at, end);
        cx.emit(if inclusive {
            Inst::Le { dst, a, b }
        } else {
            Inst::Lt { dst, a, b }
        });
        let (first, next, done) = (cx.func.block(), cx.func.block(), cx.func.block());
        cx.branch(is, first, done);
        cx.func.start(first);
        cx.check(span);
        (at, end, first, next, done)
    };
    let given: Vec<(LocalId, Reg)> = names.iter().map(|&name| (name, at)).collect();
    let base = f.cx().mark();
    round(f, &given, body, Ends { base, next, done }).await;
    let mut cx = f.cx();
    cx.func.start(next);
    cx.emit(Inst::RangeNext {
        at,
        end,
        inclusive,
        body: first,
        done,
    });
    cx.func.start(done);
    cx.settle(mark);
    None
}

/// The items of a stream, or the rows of a query. The reader is full until the
/// loop is left, in whatever way; releasing it closes it.
async fn arrivals(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    source: ExprId,
    names: &[LocalId],
    body: ExprId,
) -> Value {
    let mark = f.cx().mark();
    let span = f.body().expr(expr).span;
    let source = f.value(source).await?;
    let (given, ends) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let ty = cx.type_of_reg(source).ty;
        let (Some(&Kind::Stream { item }) | Some(&Kind::Query { row: item })) =
            cx.whole.image.types().kind(ty)
        else {
            return cx.defect("a loop over what is no stream or query");
        };
        let reader = cx.owned(RegType::Reader(ty));
        cx.emit(Inst::ReaderOpen {
            dst: reader,
            source,
        });
        // The reader has what it needs of the source.
        cx.settle(mark);
        cx.keep(reader);
        cx.hold(reader);
        let base = cx.mark();
        let more = cx.plain(TypeId::BOOL);
        let maybe = cx.fresh(item.or_null());
        let (next, round, end, done) = (
            cx.func.block(),
            cx.func.block(),
            cx.func.block(),
            cx.func.block(),
        );
        cx.jump(next);
        cx.func.start(next);
        cx.emit_at(
            span,
            Inst::ReaderNext {
                more,
                item: maybe,
                reader,
            },
        );
        cx.branch(more, round, end);
        cx.func.start(end);
        if cx.is_counted(item) {
            cx.emit(Inst::Release { value: maybe });
        }
        cx.jump(done);
        cx.func.start(round);
        cx.check(span);
        let item = if item.nullable {
            maybe
        } else {
            let dst = cx.fresh(item);
            let src = if cx.is_counted(item) {
                Use::take(maybe)
            } else {
                Use::read(maybe)
            };
            cx.emit_at(span, Inst::FromNullable { dst, src });
            dst
        };
        cx.keep(item);
        let given: Vec<(LocalId, Reg)> = names.iter().map(|&name| (name, item)).collect();
        (given, Ends { base, next, done })
    };
    round(f, &given, body, ends).await;
    f.cx().settle(mark);
    None
}
