//! `match` (§7.8), and the arms of a `catch`.
//!
//! The patterns of all arms are laid out in rows, one for each side of a `|` at
//! the top of a pattern. The rows are tried in order. What makes that short is
//! what is known of the subject by then ([`Seen`]): once it is known to be the
//! case `k`, the next row that can match is the next one for `k`, or for
//! anything. So a `match` over an enum begins with one `case_index` and one
//! `switch`, and nobody asks for the tag again.
//!
//! What is known gets lost in one way: rows behind an arm for anything whose
//! guard has failed. There the subject may be what several rows before have
//! found it to be. Such a row is entered by its *checked* entry, which asks for
//! `null` and for the tag, and goes to the checked entry of the next one. So a
//! row has two entries at most, and the code grows with the arms and patterns.
//!
//! An arm with several rows has its guard and its body once. The rows go there
//! when they have filled the registers of its names.
//!
//! # A `catch`
//!
//! What was thrown is an error or a fault, and a fault is no value: only a row for
//! `Fault` fits one, and to that nothing else comes. So the two classes are two
//! ways through the same rows ([`Seen::Fault`]), and each passes over the rows of
//! the other. They meet in an arm that has rows for both. Its guard and its body
//! do not know which it was. If the guard fails, the class is asked again, and
//! the error is read again, since on the way of a fault nobody had it.
//!
//! A guard is evaluated when its pattern has matched, and all rows before it
//! have failed: it may do something that can be seen.
//!
//! The subject is held until an arm is done, since names borrow from it. If it
//! is read from a variable that something in the `match` changes, it gets a
//! count first.
//!
//! ## Alternatives rejected
//!
//! - **The tests of each arm, one after the other**: a `match` over an enum of
//!   fifty cases would ask for the tag fifty times, and which of them a pass
//!   could leave out is only known here.
//! - **One entry for each row and each thing known**: exact, and as many blocks
//!   as cases for each arm that takes anything.
//! - **A guard as a part of its row**: with `p | q if g`, twice.
//! - **The arms once for errors and once for faults**: an arm for both would have
//!   its body twice, and so would each `catch` in it: with every level twice as
//!   much.

use super::block::way;
use super::pattern::{Names, is_case, is_fault};
use crate::lir::id::{BlockId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lir::wire::List;
use crate::lower::expr::Mark;
use crate::lower::expr::plain::null_test;
use crate::lower::expr::work::Fx;
use crate::lower::{Cx, Value};
use ryo_base::Span;
use ryo_sema::hir::{Arm, ExprId, LiteralKind, PatId, PatKind};
use std::collections::HashMap;
use std::ops::Range;

/// What [`arms`] is given.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Caught<'p> {
    /// The value: for a `catch` the error, in a register of type `Error`, which is
    /// read from the failure here.
    pub value: Reg,
    /// The failure, for a `catch`.
    pub failure: Option<Failure>,
    /// The arms.
    pub arms: &'p [Arm],
    /// The register for the value of the chosen one, if they have values.
    pub into: Option<Reg>,
    /// Where it goes if none matches.
    pub none: BlockId,
}

/// What a `catch` has caught.
#[derive(Debug, Clone, Copy)]
pub(in crate::lower) struct Failure {
    /// The failure itself.
    pub reg: Reg,
    /// Its class, as a number, if it may be a fault.
    pub class: Option<Reg>,
}

/// What a row can match, as far as the tag says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// `null`.
    Null,
    /// A case, of an enum.
    Case(u32),
    /// Anything, `null` too, but no fault.
    Any,
    /// What only tests can say, and never `null`.
    Other,
    /// A fault, of a `catch`.
    Fault,
}

/// What is known of the subject at some place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// That it is `null`.
    Null,
    /// That it is this case.
    Case(u32),
    /// That it is not `null`.
    Some,
    /// Nothing.
    Nothing,
    /// That a fault was caught, and no error.
    Fault,
    /// That something was caught. No row is entered with that: the class is asked
    /// before.
    Failure,
}

impl Seen {
    /// What is known where the code comes from both.
    fn or(self, other: Seen) -> Seen {
        match (self, other) {
            (a, b) if a == b => a,
            (Seen::Fault | Seen::Failure, _) | (_, Seen::Fault | Seen::Failure) => Seen::Failure,
            (Seen::Null | Seen::Nothing, _) | (_, Seen::Null | Seen::Nothing) => Seen::Nothing,
            (Seen::Case(_) | Seen::Some, _) => Seen::Some,
        }
    }
}

/// An entry of a row, and what is known by all who come there.
#[derive(Debug, Clone, Copy)]
struct Door {
    block: BlockId,
    seen: Seen,
}

#[derive(Debug)]
struct Row {
    pat: PatId,
    head: Head,
    /// For who knows that the head fits.
    known: Option<Door>,
    /// For who does not.
    checked: Option<Door>,
}

/// The rows, with what finds the next one for something known.
#[derive(Debug)]
struct Rows {
    rows: Vec<Row>,
    /// For each case, the rows for it, in order.
    cases: HashMap<u32, Vec<u32>>,
    nulls: Vec<u32>,
    any: Vec<u32>,
    others: Vec<u32>,
    faults: Vec<u32>,
    /// Where it goes if no row is left.
    none: BlockId,
    /// Whether something goes there.
    ends: bool,
    /// Whether it was asked which case the subject is.
    has_asked: bool,
    /// Blocks of tests that have failed, each with the row from which it goes on
    /// and what is known there.
    outs: Vec<(BlockId, u32, Seen)>,
}

/// The first of the rows from one on; `u32::MAX` if there is none.
fn after(rows: &[u32], from: u32) -> u32 {
    let next = rows.partition_point(|&row| row < from);
    rows.get(next).copied().unwrap_or(u32::MAX)
}

impl Rows {
    fn new(none: BlockId) -> Rows {
        Rows {
            rows: Vec::new(),
            cases: HashMap::new(),
            nulls: Vec::new(),
            any: Vec::new(),
            others: Vec::new(),
            faults: Vec::new(),
            none,
            ends: false,
            has_asked: false,
            outs: Vec::new(),
        }
    }

    fn push(&mut self, pat: PatId, head: Head) {
        let row = self.rows.len() as u32;
        match head {
            Head::Null => self.nulls.push(row),
            Head::Any => self.any.push(row),
            Head::Other => self.others.push(row),
            Head::Fault => self.faults.push(row),
            Head::Case(case) => self.cases.entry(case).or_default().push(row),
        }
        self.rows.push(Row {
            pat,
            head,
            known: None,
            checked: None,
        });
    }

    /// Where the code goes that has failed before the row `from` and knows this.
    fn door(&mut self, cx: &mut Cx<'_, '_, '_>, from: u32, seen: Seen) -> BlockId {
        self.door_at(cx, from, seen, None)
    }

    /// The same. If nobody went there before, it is the block that is given.
    fn door_at(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        from: u32,
        seen: Seen,
        new: Option<BlockId>,
    ) -> BlockId {
        let row = match seen {
            Seen::Null => after(&self.nulls, from).min(after(&self.any, from)),
            Seen::Case(case) => {
                let own = self
                    .cases
                    .get(&case)
                    .map_or(u32::MAX, |rows| after(rows, from));
                own.min(after(&self.any, from))
                    .min(after(&self.others, from))
            }
            Seen::Some => {
                let mut row = from;
                // As many steps as there are arms for `null`, which is one, or a
                // few that can never be chosen; and in a `catch` as there are for
                // `Fault` behind each other, which only the first one takes.
                while self
                    .rows
                    .get(row as usize)
                    .is_some_and(|r| matches!(r.head, Head::Null | Head::Fault))
                {
                    row += 1;
                }
                row
            }
            Seen::Fault => after(&self.faults, from),
            Seen::Nothing | Seen::Failure => from,
        };
        let Some(row) = self.rows.get_mut(row as usize) else {
            self.ends = true;
            return self.none;
        };
        let is_known = match (row.head, seen) {
            (Head::Any | Head::Fault, _)
            | (Head::Null, Seen::Null)
            | (Head::Case(_), Seen::Case(_))
            | (Head::Other, Seen::Case(_) | Seen::Some) => true,
            (Head::Null | Head::Case(_) | Head::Other, _) => false,
        };
        let door = if is_known {
            &mut row.known
        } else {
            &mut row.checked
        };
        match door {
            Some(door) => {
                door.seen = door.seen.or(seen);
                door.block
            }
            None => {
                let block = new.unwrap_or_else(|| cx.func.block());
                *door = Some(Door { block, seen });
                block
            }
        }
    }

    /// Goes where the code goes that has failed before the row `from`, and knows
    /// this. The block that is written ends with it.
    fn go_on(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        from: u32,
        seen: Seen,
        subject: Subject,
        failure: Option<Failure>,
    ) {
        // Only the first time, and behind an arm for both classes, is there no error.
        let Some(failure) = failure.filter(|_| from == 0 || seen == Seen::Failure) else {
            let next = self.door(cx, from, seen);
            cx.jump(next);
            return;
        };
        let next = self.door(cx, from, Seen::Some);
        // Who goes where no arm is needs no error.
        let is_read = next != self.none;
        if let (Some(class), Seen::Failure) = (failure.class, seen) {
            let error = if is_read { cx.func.block() } else { next };
            let fault = self.door(cx, from, Seen::Fault);
            self.ends = true;
            // The numbers are those of `FailureClass`. No signal comes here.
            cx.emit(Inst::Switch {
                value: class,
                targets: List::of(&[self.none, error, fault]),
                otherwise: self.none,
            });
            if !is_read {
                return;
            }
            cx.func.start(error);
        }
        if is_read {
            let read = Inst::FailureError {
                dst: subject.whole,
                failure: Use::read(failure.reg),
            };
            cx.emit_at(subject.span, read);
        }
        cx.jump(next);
    }

    /// Connects the blocks of tests that have failed with the rows after them.
    /// The block before was ended, and the caller starts another.
    fn settle(&mut self, cx: &mut Cx<'_, '_, '_>) {
        for (out, from, seen) in std::mem::take(&mut self.outs) {
            let to = self.door_at(cx, from, seen, Some(out));
            if to != out {
                cx.func.start(out);
                cx.jump(to);
            }
        }
    }

    /// Goes on at a row, where the subject is known to fit its head. `None` if
    /// nothing comes there.
    fn enter(&mut self, cx: &mut Cx<'_, '_, '_>, n: u32, subject: Subject) -> Option<Seen> {
        let row = &self.rows[n as usize];
        let head = row.head;
        let Some(door) = row.checked else {
            let door = row.known?;
            cx.func.start(door.block);
            return Some(head.with(door.seen));
        };
        cx.func.start(door.block);
        if door.seen == Seen::Nothing {
            let (is, some) = (null_test(cx, subject.whole), cx.func.block());
            let null = if head == Head::Null { n } else { n + 1 };
            let null = self.door(cx, null, Seen::Null);
            cx.branch(is, null, some);
            cx.func.start(some);
            cx.emit_at(
                subject.span,
                Inst::FromNullable {
                    dst: subject.some,
                    src: Use::read(subject.whole),
                },
            );
            if head == Head::Null {
                let next = self.door(cx, n + 1, Seen::Some);
                cx.jump(next);
                cx.func.start(null);
                return Some(Seen::Null);
            }
        }
        let Head::Case(case) = head else {
            return self.fits(cx, n, Seen::Some);
        };
        if self.asks_for_all(n)
            && let Some(cases) = subject.cases
        {
            let value = cx.plain(TypeId::INT);
            cx.emit(Inst::CaseIndex {
                dst: value,
                value: subject.some,
            });
            let targets = (0..cases).map(|case| self.door(cx, n, Seen::Case(case)));
            let targets: Vec<BlockId> = targets.collect();
            self.ends = true;
            cx.emit(Inst::Switch {
                value,
                targets: List::of(&targets),
                otherwise: self.none,
            });
        } else if let Some(is) = is_case(cx, subject.some, case) {
            let yes = self.door(cx, n, Seen::Case(case));
            let no = self.door(cx, n + 1, Seen::Some);
            cx.branch(is, yes, no);
        } else {
            return self.fits(cx, n, Seen::Case(case));
        }
        let door = self.rows[n as usize].known?;
        cx.func.start(door.block);
        Some(Seen::Case(case))
    }

    /// Goes on from the checked entry of a row to the other one, if somebody
    /// comes there.
    fn fits(&self, cx: &mut Cx<'_, '_, '_>, n: u32, seen: Seen) -> Option<Seen> {
        let Some(door) = self.rows[n as usize].known else {
            return Some(seen);
        };
        cx.jump(door.block);
        cx.func.start(door.block);
        Some(seen.or(door.seen))
    }

    /// Whether this is the place to ask which case it is: once, where several
    /// are still asked for.
    fn asks_for_all(&mut self, from: u32) -> bool {
        if self.has_asked {
            return false;
        }
        self.has_asked = true;
        let left = self
            .cases
            .values()
            .filter(|rows| after(rows, from) != u32::MAX);
        left.count() > 1
    }
}

impl Head {
    /// What is known behind it, with what was known before.
    fn with(self, seen: Seen) -> Seen {
        match (self, seen) {
            (Head::Null, _) => Seen::Null,
            (Head::Case(case), _) => Seen::Case(case),
            (Head::Fault, _) => Seen::Fault,
            (Head::Any, seen) | (Head::Other, seen @ Seen::Case(_)) => seen,
            (Head::Other, _) => Seen::Some,
        }
    }
}

/// The subject, in each form in which it is asked for.
#[derive(Debug, Clone, Copy)]
struct Subject {
    /// As it is.
    whole: Reg,
    /// Without `null`: filled wherever it is known not to be.
    some: Reg,
    /// How many cases its enum has, if it is one.
    cases: Option<u32>,
    span: Span,
}

pub(in crate::lower) async fn choose(
    f: Fx<'_, '_, '_, '_, '_>,
    expr: ExprId,
    subject: ExprId,
    arms: &[Arm],
) -> Value {
    let mark = f.cx().mark();
    let value = f.value(subject).await;
    let (into, join) = {
        let mut cx = f.cx();
        let ty = cx.joined(expr);
        (ty.map(|ty| cx.fresh(ty)), cx.func.block())
    };
    let Some(value) = value else {
        // Nothing comes here, or something is missing.
        return None;
    };
    let (value, none, span) = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        let ty = cx.body.expr(subject).ty;
        let value = cx.as_error(value, ty);
        let is_changed = cx.var_of(value).is_some_and(|var| {
            let facts = &cx.state.facts;
            facts.is_changed(var, facts.during(expr))
        });
        let value = if is_changed { cx.apart(value) } else { value };
        cx.hold(value);
        (value, cx.func.block(), cx.body.expr(expr).span)
    };
    let caught = Caught {
        value,
        failure: None,
        arms,
        into,
        none,
    };
    let ends = self::arms(f, caught, mark, span, join).await;
    let mut cx = f.cx();
    let cx = &mut **cx;
    if ends {
        cx.func.start(none);
        cx.never(span, "no arm of a `match` fits");
    }
    cx.forget_down_to(mark);
    cx.func.start(join);
    into.and_then(|into| cx.made(into))
}

/// Tries the arms, each of which goes on to `join` with no more full than at the
/// mark. Gives back whether something goes to the block for none.
pub(in crate::lower) async fn arms(
    f: Fx<'_, '_, '_, '_, '_>,
    caught: Caught<'_>,
    mark: Mark,
    span: Span,
    join: BlockId,
) -> bool {
    let Caught {
        value: whole,
        failure,
        arms,
        into,
        none,
    } = caught;
    let mut rows = Rows::new(none);
    let mut ends = Vec::with_capacity(arms.len());
    let subject = {
        let mut cx = f.cx();
        let cx = &mut **cx;
        for arm in arms {
            heads(cx, arm.pat, failure.is_some(), &mut rows);
            ends.push(rows.rows.len() as u32);
        }
        let ty = cx.type_of_reg(whole);
        let subject = Subject {
            whole,
            some: if ty.nullable {
                cx.part_of(whole, ty.not_null())
            } else {
                whole
            },
            cases: match cx.whole.image.types().kind(ty.ty) {
                Some(Kind::PlainEnum { cases }) => Some(cases.len() as u32),
                Some(Kind::Enum { cases }) => Some(cases.len() as u32),
                _ => None,
            },
            span,
        };
        let seen = match failure {
            Some(failure) if failure.class.is_some() => Seen::Failure,
            _ if ty.nullable => Seen::Nothing,
            _ => Seen::Some,
        };
        rows.go_on(cx, 0, seen, subject, failure);
        subject
    };
    let mut row = 0;
    for (arm, &end) in arms.iter().zip(&ends) {
        let held = f.cx().mark();
        let found = matched(&mut f.cx(), &mut rows, subject, failure, row..end);
        row = end;
        let Some((names, seen)) = found else {
            // Nothing is left for it.
            continue;
        };
        names.finish(&mut f.cx());
        if let Some(guard) = arm.guard {
            let bound = f.cx().mark();
            let (yes, no) = f.blocks();
            f.condition(guard, yes, no).await;
            let mut cx = f.cx();
            let cx = &mut **cx;
            // Where it fails, only the names of the pattern are there.
            let full = cx.set_height(bound);
            cx.func.start(no);
            cx.release_down_to(held);
            rows.go_on(cx, end, seen, subject, failure);
            cx.set_height(full);
            cx.func.start(yes);
        }
        way(f, arm.body, into).await;
        let mut cx = f.cx();
        cx.release_down_to(mark);
        cx.jump(join);
        cx.forget_down_to(held);
        rows.settle(&mut cx);
    }
    rows.ends
}

/// Writes the tests for the rows of an arm, and goes on where one of them has
/// matched. Gives back what is known of the subject there; `None` if nothing
/// comes to any of the rows.
fn matched(
    cx: &mut Cx<'_, '_, '_>,
    rows: &mut Rows,
    subject: Subject,
    failure: Option<Failure>,
    own: Range<u32>,
) -> Option<(Names, Seen)> {
    let mark = cx.mark();
    let pats: Vec<PatId> = own.clone().map(|n| rows.rows[n as usize].pat).collect();
    let mut names = Names::of(cx, &pats, subject.whole, false, failure.is_some());
    let body = (own.len() > 1).then(|| cx.func.block());
    let mut met = None::<Seen>;
    let mut both = Vec::new();
    for n in own {
        let Some(seen) = rows.enter(cx, n, subject) else {
            continue;
        };
        let row = &rows.rows[n as usize];
        let (value, is_known) = match row.head {
            Head::Any => (subject.whole, false),
            Head::Null => (subject.whole, true),
            Head::Case(_) => (subject.some, true),
            Head::Other | Head::Fault => (subject.some, false),
        };
        let out = match failure {
            Some(failure) if row.head == Head::Fault => {
                names.try_fault(cx, row.pat, failure.reg, mark)
            }
            _ => names.try_one(cx, row.pat, value, mark, is_known),
        };
        if let Some(out) = out {
            rows.outs.push((out, n + 1, seen));
        }
        met = Some(met.map_or(seen, |met| met.or(seen)));
        if let Some(body) = body {
            both = names.end_side(cx, mark);
            cx.jump(body);
            rows.settle(cx);
        }
    }
    let seen = met?;
    if let Some(body) = body {
        cx.func.start(body);
        both.into_iter().for_each(|reg| cx.keep(reg));
    }
    Some((names, seen))
}

/// Lays out a pattern in rows.
fn heads(cx: &mut Cx<'_, '_, '_>, pat: PatId, is_catch: bool, rows: &mut Rows) {
    let mut pending = vec![pat];
    while let Some(pat) = pending.pop() {
        let head = match &cx.body.pat(pat).kind {
            PatKind::Or(sides) => {
                pending.extend(sides.iter().rev());
                continue;
            }
            PatKind::Wildcard | PatKind::Bind(_) => Head::Any,
            PatKind::Literal(literal) if literal.literal.kind == LiteralKind::Null => Head::Null,
            PatKind::Case { case, .. } => Head::Case(*case),
            PatKind::ErrorType { error, .. } if is_catch && is_fault(cx, *error) => Head::Fault,
            PatKind::Literal(_)
            | PatKind::Range { .. }
            | PatKind::ErrorType { .. }
            | PatKind::Record(_)
            | PatKind::List { .. }
            | PatKind::Error(_) => Head::Other,
        };
        rows.push(pat, head);
    }
}
