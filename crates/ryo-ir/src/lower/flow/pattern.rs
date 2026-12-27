//! Patterns (§7.9): tests, and names for what they find.
//!
//! A pattern becomes tests in the order written, each with a branch to where the
//! code goes if it fails. What a name stands for is read when its place is
//! reached. As a rule it borrows from whoever has the subject. Two things have to
//! be made, and are owned: the list behind a `...rest`, and the `name` and
//! `message` of a fault, or of an error that does not declare them. If a test
//! after them fails, they are released on the way.
//!
//! Where a name stands on both sides of a `|`, both sides fill one register. It
//! is owned if one of them has to make it.
//!
//! In a test, an optional field matches if it is there. In a `let` it is `null`
//! where it is not: a `let` cannot fail for it. The one thing for which it can
//! is the length of a list; that is the fault `index`. A checked program has no
//! other pattern in a `let` that can fail, and one that has is refused, but for
//! the sides of a `|`: they may cover together what none of them does alone. That
//! they do is not looked into, here or for a `match`: where none matches, there
//! is the fault `internal`, or `index` for a `let` that has a list anywhere.
//!
//! A pattern may be a `|` of any length, so the tests are found with a list of
//! what is still to do.
//!
//! ## Alternatives rejected
//!
//! - **A decision tree over all arms**: the fewest tests, and code that can grow
//!   with the power of the patterns. A `match` needs its tag tested once
//!   ([`super::choose`]); what is behind it is short.
//! - **A count for each name**: for most of them a pair of instructions that
//!   nobody needs.
//! - **Making the owned things after all tests**: with a `|` in the middle, what
//!   is to be made differs from side to side, and the builder rightly wants the
//!   registers for it to be full on every way there.

use super::exits::Way;
use crate::lir::abi::FaultKind;
use crate::lir::id::{BlockId, FieldId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::reg::Use;
use crate::lir::rules::Env;
use crate::lir::ty::Kind;
use crate::lower::Cx;
use crate::lower::expr::Mark;
use crate::lower::expr::convert::unwrapped;
use crate::lower::expr::plain::{case_constant, equal, literal_constant, null_test};
use ryo_base::Span;
use ryo_sema::hir::{
    FieldPat, LiteralKind, LocalId, Node, PatId, PatKind, PatLiteral, Value as Known, WalkEvent,
};
use ryo_sema::ty::{Contents, DefId, Ty};
use std::collections::{HashMap, HashSet};

/// The names of a pattern, while its tests are written.
#[derive(Debug)]
pub(in crate::lower) struct Names {
    /// Whether it takes a value apart, and does not test it.
    is_let: bool,
    /// The registers of those that stand in several places.
    shared: HashMap<LocalId, Reg>,
    /// Those of the shared ones that are owned.
    owned: HashSet<Reg>,
    /// What each name stands for, in the order in which they are found.
    found: Vec<(LocalId, Reg)>,
    /// The block to which a test of the whole goes that fails, if one can.
    out: Option<BlockId>,
}

/// Where the code goes if a test fails, and what is full there.
#[derive(Debug, Clone, Copy)]
struct No {
    /// The block; if there is none, that of the whole pattern.
    to: Option<BlockId>,
    /// What is full there.
    mark: Mark,
    /// Whether this is in a side of a `|`, which need not match alone.
    is_side: bool,
}

/// What a name is given.
#[derive(Debug, Clone, Copy)]
enum What {
    /// A part of the subject.
    Part(Reg),
    /// What a list has from a place on.
    Rest { list: Reg, from: i64, span: Span },
}

enum Task {
    Test {
        pat: PatId,
        value: Reg,
        no: No,
    },
    Give {
        local: LocalId,
        what: What,
    },
    /// The end of one side of a `|`, and the start of the next thing.
    Then {
        join: BlockId,
        next: BlockId,
        mark: Mark,
    },
}

impl Names {
    /// Finds which names stand in several places of these patterns, and makes
    /// the registers for them. All are matched with `subject`, or parts of it, or
    /// with a fault if `is_caught` says that there may be one.
    pub(in crate::lower) fn of(
        cx: &mut Cx<'_, '_, '_>,
        pats: &[PatId],
        subject: Reg,
        is_let: bool,
        is_caught: bool,
    ) -> Names {
        let mut names = Names {
            is_let,
            shared: HashMap::new(),
            owned: HashSet::new(),
            found: Vec::new(),
            out: None,
        };
        let mut counts: HashMap<LocalId, u32> = HashMap::new();
        let mut made: HashSet<LocalId> = HashSet::new();
        let mut order = Vec::new();
        let body = cx.body;
        for &pat in pats {
            for event in body.walk_from(Node::Pat(pat)) {
                let WalkEvent::Enter(node @ Node::Pat(pat)) = event else {
                    continue;
                };
                body.each_declared(node, &mut |local| {
                    let count = counts.entry(local).or_insert_with(|| {
                        order.push(local);
                        0
                    });
                    *count += 1;
                });
                match &body.pat(pat).kind {
                    PatKind::List { rest, .. } => {
                        made.extend(rest.as_ref().and_then(|rest| rest.local));
                    }
                    PatKind::ErrorType { error, fields, .. } => {
                        let is_of_fault = is_caught && is_fault(cx, *error);
                        let texts = fields.iter();
                        let texts = texts.filter(|f| is_of_fault || is_made(cx, *error, f));
                        for field in texts {
                            for event in body.walk_from(Node::Pat(field.pat)) {
                                if let WalkEvent::Enter(node) = event {
                                    body.each_declared(node, &mut |local| {
                                        made.insert(local);
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        for local in order {
            if counts[&local] < 2 {
                continue;
            }
            let Some(ty) = cx.ty(body.local(local).ty) else {
                continue;
            };
            let reg = if made.contains(&local) && cx.is_counted(ty) {
                let reg = cx.owned(ty);
                names.owned.insert(reg);
                reg
            } else {
                cx.part_of(subject, ty)
            };
            names.shared.insert(local, reg);
            names.found.push((local, reg));
        }
        names
    }

    /// Names the block to which a test of the whole goes that fails. Without it,
    /// it is made when it is needed.
    pub(in crate::lower) fn fail_to(&mut self, no: BlockId) {
        self.out = Some(no);
    }

    fn give(&mut self, cx: &mut Cx<'_, '_, '_>, local: LocalId, what: What) {
        let shared = self.shared.get(&local).copied();
        let dst = match (what, shared) {
            (What::Part(value), None) => value,
            (What::Part(value), Some(dst)) => {
                if self.owned.contains(&dst) {
                    cx.emit(Inst::Retain { dst, src: value });
                    cx.keep(dst);
                } else {
                    cx.emit(Inst::Copy { dst, src: value });
                }
                dst
            }
            (What::Rest { list, from, span }, _) => {
                let dst = shared.unwrap_or_else(|| cx.owned(cx.type_of_reg(list)));
                let from = cx.int(from);
                let to = cx.plain(TypeId::INT);
                cx.emit(Inst::Len {
                    dst: to,
                    value: list,
                });
                cx.emit_at(
                    span,
                    Inst::ListSlice {
                        dst,
                        list,
                        from,
                        to,
                        inclusive: false,
                    },
                );
                cx.keep(dst);
                dst
            }
        };
        if shared.is_none() {
            self.found.push((local, dst));
        }
    }

    /// Gives the names to what was found, once all has matched.
    pub(in crate::lower) fn finish(&self, cx: &mut Cx<'_, '_, '_>) {
        for &(local, value) in &self.found {
            cx.name(local, value);
        }
    }

    /// Ends one side of a `|`, which goes on in a block that the other sides go
    /// to as well: what only this one has made is released, and what all of them
    /// have made is given back, to be [kept](Cx::keep) in that block.
    pub(in crate::lower) fn end_side(&self, cx: &mut Cx<'_, '_, '_>, mark: Mark) -> Vec<Reg> {
        let mut both = Vec::new();
        for reg in cx.regs_above(mark) {
            if self.owned.contains(&reg) {
                both.push(reg);
            } else {
                cx.emit(Inst::Release { value: reg });
            }
        }
        cx.forget_down_to(mark);
        both.reverse();
        both
    }

    /// Writes the tests of a pattern. The code goes on where all of them have
    /// succeeded. Gives back the block to which it goes where one fails, with no
    /// more full than at the mark, if one can. `is_known` says that the subject
    /// is the case that the pattern is for, or the `null`.
    pub(in crate::lower) fn try_one(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        pat: PatId,
        value: Reg,
        mark: Mark,
        is_known: bool,
    ) -> Option<BlockId> {
        let no = No {
            to: None,
            mark,
            is_side: false,
        };
        let mut tasks = Vec::new();
        if is_known && let PatKind::Case { case, fields, .. } = &cx.body.pat(pat).kind {
            let span = cx.body.pat(pat).span;
            self.case(cx, (value, *case), fields, no, span, &mut tasks);
        } else if !is_known {
            tasks.push(Task::Test { pat, value, no });
        }
        self.work(cx, tasks)
    }

    /// The same for a pattern for `Fault`, where a fault was caught.
    pub(in crate::lower) fn try_fault(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        pat: PatId,
        failure: Reg,
        mark: Mark,
    ) -> Option<BlockId> {
        let no = No {
            to: None,
            mark,
            is_side: false,
        };
        let mut tasks = Vec::new();
        if let PatKind::ErrorType { fields, .. } = &cx.body.pat(pat).kind {
            for field in fields {
                if matches!(cx.body.pat(field.pat).kind, PatKind::Wildcard) {
                    continue;
                }
                let types = &cx.whole.calls.program().types;
                let dst = cx.owned(TypeId::STR);
                let read = match types.text(field.name.symbol) {
                    "name" => Inst::FaultName { dst, failure },
                    "message" => Inst::FaultMessage { dst, failure },
                    _ => {
                        cx.defect("a field that a fault does not have");
                        break;
                    }
                };
                cx.emit_at(field.name.span, read);
                cx.keep(dst);
                let (pat, value) = (field.pat, dst);
                tasks.push(Task::Test { pat, value, no });
            }
            tasks.reverse();
        }
        self.work(cx, tasks)
    }

    fn work(&mut self, cx: &mut Cx<'_, '_, '_>, mut tasks: Vec<Task>) -> Option<BlockId> {
        while let Some(task) = tasks.pop() {
            match task {
                Task::Test { pat, value, no } => self.test_one(cx, pat, value, no, &mut tasks),
                Task::Give { local, what } => self.give(cx, local, what),
                Task::Then { join, next, mark } => {
                    let both = self.end_side(cx, mark);
                    cx.jump(join);
                    cx.func.start(next);
                    if next == join {
                        both.into_iter().for_each(|reg| cx.keep(reg));
                    }
                }
            }
        }
        self.out.take()
    }

    fn case(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        (value, case): (Reg, u32),
        fields: &[FieldPat],
        no: No,
        span: Span,
        tasks: &mut Vec<Task>,
    ) {
        if !fields.is_empty()
            && let Some(object) = as_case(cx, value, case, span)
        {
            self.parts(cx, object, fields, no, tasks);
        }
    }

    /// Goes on if a register has `true`, and else to where a failed test goes. It
    /// is for all tests but that of a length: in a `let` no other can fail.
    fn go_on_if(&mut self, cx: &mut Cx<'_, '_, '_>, is: Reg, no: No) {
        self.is_free(cx, no);
        self.go(cx, is, no, true);
    }

    /// Asks that a pattern may fail here.
    fn is_free(&self, cx: &mut Cx<'_, '_, '_>, no: No) {
        if self.is_let && !no.is_side {
            cx.defect("a pattern of a `let` that may not match");
        }
    }

    /// The block to which a failed test goes.
    fn to(&mut self, cx: &mut Cx<'_, '_, '_>, no: No) -> BlockId {
        match no.to {
            Some(block) => block,
            None => *self.out.get_or_insert_with(|| cx.func.block()),
        }
    }

    fn go(&mut self, cx: &mut Cx<'_, '_, '_>, is: Reg, no: No, goes_on: bool) {
        let on = cx.func.block();
        let to = self.to(cx, no);
        let way = Way::failed(cx, no.mark, to);
        if goes_on {
            cx.branch(is, on, way.first());
        } else {
            cx.branch(is, way.first(), on);
        }
        way.write(cx);
        cx.func.start(on);
    }

    /// Goes to where a failed test goes, whatever the value is. The code goes on
    /// in a block that nothing leads to: there the names of these fields have
    /// registers, so that what uses them can be written, and those stay empty.
    fn never(&mut self, cx: &mut Cx<'_, '_, '_>, fields: &[FieldPat], value: Reg, no: No) {
        self.is_free(cx, no);
        let to = self.to(cx, no);
        let way = Way::failed(cx, no.mark, to);
        cx.jump(way.first());
        way.write(cx);
        let on = cx.func.block();
        cx.func.start(on);
        let body = cx.body;
        let mut locals = Vec::new();
        for field in fields {
            for event in body.walk_from(Node::Pat(field.pat)) {
                if let WalkEvent::Enter(node @ Node::Pat(_)) = event {
                    body.each_declared(node, &mut |local| locals.push(local));
                }
            }
        }
        // One may stand on both sides of a `|` in here.
        locals.sort_unstable();
        locals.dedup();
        for local in locals {
            match self.shared.get(&local) {
                // The sides of a `|` have made the same when they meet.
                Some(dst) if self.owned.contains(dst) => cx.keep(*dst),
                Some(_) => {}
                None => {
                    if let Some(ty) = cx.ty(body.local(local).ty) {
                        self.found.push((local, cx.part_of(value, ty)));
                    }
                }
            }
        }
    }

    fn test_one(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        pat: PatId,
        value: Reg,
        no: No,
        tasks: &mut Vec<Task>,
    ) {
        let types = &cx.whole.calls.program().types;
        let node = cx.body.pat(pat);
        let span = node.span;
        match &node.kind {
            PatKind::Wildcard => return,
            PatKind::Bind(local) => {
                self.give(cx, *local, What::Part(value));
                return;
            }
            PatKind::Or(sides) => {
                let (join, mark) = (cx.func.block(), cx.mark());
                let (mut next, mut no) = (
                    join,
                    No {
                        is_side: true,
                        ..no
                    },
                );
                for (n, &pat) in sides.iter().enumerate().rev() {
                    tasks.push(Task::Then { join, next, mark });
                    tasks.push(Task::Test { pat, value, no });
                    if n > 0 {
                        // Where this side begins, if the one before it fails.
                        next = cx.func.block();
                        no = No {
                            to: Some(next),
                            mark,
                            is_side: true,
                        };
                    }
                }
                return;
            }
            PatKind::Literal(literal) if literal.literal.kind == LiteralKind::Null => {
                if types.resolve(node.ty) != Ty::NULL {
                    let is = null_test(cx, value);
                    self.go_on_if(cx, is, no);
                }
                return;
            }
            PatKind::Error(_) => {
                cx.defect("a pattern that an error was reported for");
                return;
            }
            PatKind::Literal(_)
            | PatKind::Range { .. }
            | PatKind::Case { .. }
            | PatKind::ErrorType { .. }
            | PatKind::Record(_)
            | PatKind::List { .. } => {}
        }
        // None of the others matches `null`.
        let value = if cx.type_of_reg(value).nullable {
            self.is_free(cx, no);
            let is = null_test(cx, value);
            self.go(cx, is, no, false);
            unwrapped(cx, value, span)
        } else {
            value
        };
        match &node.kind {
            PatKind::Wildcard | PatKind::Bind(_) | PatKind::Or(_) | PatKind::Error(_) => {}
            PatKind::Literal(literal) => {
                let Some(wanted) = constant(cx, node.ty, literal) else {
                    return;
                };
                let is = equal(cx, value, wanted, span);
                self.go_on_if(cx, is, no);
            }
            PatKind::Range {
                low,
                high,
                inclusive,
            } => {
                let Some(low) = constant(cx, node.ty, low) else {
                    return;
                };
                let is = cx.plain(TypeId::BOOL);
                cx.emit(Inst::Le {
                    dst: is,
                    a: low,
                    b: value,
                });
                self.go_on_if(cx, is, no);
                let Some(high) = constant(cx, node.ty, high) else {
                    return;
                };
                let is = cx.plain(TypeId::BOOL);
                let (dst, a, b) = (is, value, high);
                cx.emit(if *inclusive {
                    Inst::Le { dst, a, b }
                } else {
                    Inst::Lt { dst, a, b }
                });
                self.go_on_if(cx, is, no);
            }
            PatKind::Case { case, fields, .. } => {
                let is = is_case(cx, value, *case);
                if let Some(is) = is {
                    self.go_on_if(cx, is, no);
                }
                self.case(cx, (value, *case), fields, no, span, tasks);
            }
            PatKind::ErrorType { error, fields, .. } => {
                let Some(wanted) = cx.whole.error_type(*error) else {
                    // A fault is no value. It matches in the arms of a `catch`
                    // alone, which do not ask here.
                    self.never(cx, fields, value, no);
                    return;
                };
                let value = cx.as_error(value, node.ty);
                let object = if cx.type_of_reg(value).ty == TypeId::ERROR {
                    let is = cx.plain(TypeId::BOOL);
                    cx.emit(Inst::IsType {
                        dst: is,
                        value,
                        ty: wanted,
                    });
                    self.go_on_if(cx, is, no);
                    if fields.is_empty() {
                        return;
                    }
                    as_type(cx, value, wanted, span)
                } else {
                    value
                };
                self.parts(cx, object, fields, no, tasks);
            }
            PatKind::Record(fields) => self.parts(cx, value, fields, no, tasks),
            PatKind::List { items, rest } => {
                let count = items.len() as i64;
                let len = cx.plain(TypeId::INT);
                cx.emit(Inst::Len { dst: len, value });
                let wanted = cx.int(count);
                let is = cx.plain(TypeId::BOOL);
                if rest.is_none() {
                    let (dst, a, b) = (is, len, wanted);
                    cx.emit(Inst::Eq { dst, a, b });
                    self.go(cx, is, no, true);
                } else if count > 0 {
                    let (dst, a, b) = (is, wanted, len);
                    cx.emit(Inst::Le { dst, a, b });
                    self.go(cx, is, no, true);
                }
                let Some(Kind::List { elem }) =
                    cx.whole.image.types().kind(cx.type_of_reg(value).ty)
                else {
                    cx.defect("a list pattern for what is no list");
                    return;
                };
                let elem = *elem;
                // The elements are read first, in their order, and tested then.
                let mut tests = Vec::with_capacity(items.len());
                for (n, &pat) in (0..).zip(items) {
                    if matches!(cx.body.pat(pat).kind, PatKind::Wildcard) {
                        continue;
                    }
                    let index = cx.int(n);
                    let item = cx.part_of(value, elem);
                    cx.emit_at(
                        cx.body.pat(pat).span,
                        Inst::ListGet {
                            dst: item,
                            list: value,
                            index,
                            proved: false,
                        },
                    );
                    tests.push(Task::Test {
                        pat,
                        value: item,
                        no,
                    });
                }
                if let Some(local) = rest.as_ref().and_then(|rest| rest.local) {
                    let (list, from) = (value, count);
                    tasks.push(Task::Give {
                        local,
                        what: What::Rest { list, from, span },
                    });
                }
                tasks.extend(tests.into_iter().rev());
            }
        }
    }

    /// Reads the fields that a pattern names, and puts the tests of what they
    /// hold on the list.
    fn parts(
        &mut self,
        cx: &mut Cx<'_, '_, '_>,
        object: Reg,
        fields: &[FieldPat],
        no: No,
        tasks: &mut Vec<Task>,
    ) {
        let mut tests = Vec::with_capacity(fields.len());
        for field in fields {
            let types = &cx.whole.calls.program().types;
            let text = types.text(field.name.symbol);
            let is_wildcard = matches!(cx.body.pat(field.pat).kind, PatKind::Wildcard);
            let value = if let Some(place) = cx.field_named(object, text) {
                let ty = cx.type_of_reg(object).ty;
                let is_optional = cx.whole.image.types().fields(ty)[place.index()].optional;
                if is_optional && !self.is_let {
                    self.present(cx, object, place, no);
                    if is_wildcard {
                        continue;
                    }
                    let value = cx.field_of(object, place);
                    unwrapped(cx, value, field.name.span)
                } else if is_wildcard {
                    continue;
                } else {
                    cx.field_of(object, place)
                }
            } else if is_wildcard {
                continue;
            } else {
                match of_every_error(cx, object, text) {
                    Some(value) => value,
                    None => return,
                }
            };
            tests.push(Task::Test {
                pat: field.pat,
                value,
                no,
            });
        }
        tasks.extend(tests.into_iter().rev());
    }

    fn present(&mut self, cx: &mut Cx<'_, '_, '_>, object: Reg, field: FieldId, no: No) {
        let is = cx.plain(TypeId::BOOL);
        cx.emit(Inst::FieldPresent {
            dst: is,
            object,
            field,
        });
        self.go_on_if(cx, is, no);
    }
}

/// Whether the declaration of an error is that of `Fault`.
pub(in crate::lower) fn is_fault(cx: &Cx<'_, '_, '_>, error: DefId) -> bool {
    let types = &cx.whole.calls.program().types;
    !matches!(types.contents(error), Some(Contents::Error(_)))
}

/// Whether a pattern asks for a text of an error that its type does not declare.
fn is_made(cx: &Cx<'_, '_, '_>, error: DefId, field: &FieldPat) -> bool {
    let types = &cx.whole.calls.program().types;
    if !matches!(types.text(field.name.symbol), "name" | "message") {
        return false;
    }
    match types.contents(error) {
        Some(Contents::Error(error)) => types.field(error.fields, field.name.symbol).is_none(),
        _ => false,
    }
}

/// What every error has, for one whose type does not declare it.
pub(in crate::lower) fn of_every_error(
    cx: &mut Cx<'_, '_, '_>,
    error: Reg,
    name: &str,
) -> Option<Reg> {
    let kind = cx.whole.image.types().kind(cx.type_of_reg(error).ty);
    let is_error = matches!(kind, Some(Kind::AnyError | Kind::Error { .. }));
    let dst = match name {
        "status" if is_error => {
            let dst = cx.plain(TypeId::INT);
            cx.emit(Inst::ErrorStatus { dst, error });
            dst
        }
        "name" if is_error => {
            let dst = cx.owned(TypeId::STR);
            cx.emit(Inst::ErrorName { dst, error });
            dst
        }
        "message" if is_error => {
            let dst = cx.owned(TypeId::STR);
            cx.emit(Inst::ErrorMessage { dst, error });
            dst
        }
        _ => {
            cx.defect("a field that its type does not have");
            return None;
        }
    };
    cx.keep(dst);
    Some(dst)
}

/// Whether a value of an enum is this case; `None` if it can be no other.
pub(in crate::lower) fn is_case(cx: &mut Cx<'_, '_, '_>, value: Reg, case: u32) -> Option<Reg> {
    let ty = cx.type_of_reg(value).ty;
    let (count, wanted) = match cx.whole.image.types().kind(ty) {
        Some(Kind::PlainEnum { cases }) => (cases.len(), None),
        Some(Kind::Enum { cases }) => (cases.len(), cases.get(case as usize).copied()),
        _ => {
            cx.defect("a case pattern for what is no enum");
            return None;
        }
    };
    if count == 1 {
        return None;
    }
    let dst = cx.plain(TypeId::BOOL);
    if let Some(ty) = wanted {
        cx.emit(Inst::IsType { dst, value, ty });
    } else {
        let wanted = case_constant(cx, ty, case)?;
        let b = cx.constant(wanted, ty);
        cx.emit(Inst::Eq { dst, a: value, b });
    }
    Some(dst)
}

/// A value of an enum as the case that it is.
fn as_case(cx: &mut Cx<'_, '_, '_>, value: Reg, case: u32, span: Span) -> Option<Reg> {
    let ty = cx.type_of_reg(value).ty;
    let ty = match cx.whole.image.types().kind(ty) {
        Some(Kind::Enum { cases }) => cases.get(case as usize).copied(),
        _ => None,
    };
    let Some(ty) = ty else {
        cx.defect("a pattern for a field of a case that has none");
        return None;
    };
    Some(as_type(cx, value, ty, span))
}

pub(in crate::lower) fn as_type(
    cx: &mut Cx<'_, '_, '_>,
    value: Reg,
    ty: TypeId,
    span: Span,
) -> Reg {
    let dst = cx.part_of(value, ty);
    cx.emit_at(
        span,
        Inst::AsType {
            dst,
            value: Use::read(value),
            ty,
        },
    );
    dst
}

fn constant(cx: &mut Cx<'_, '_, '_>, ty: Ty, literal: &PatLiteral) -> Option<Reg> {
    let ty = cx.ty(ty)?.not_null();
    let value = if literal.negative {
        let mut other = literal.literal.clone();
        other.value = match other.value {
            Some(Known::Int(n)) => n.checked_neg().map(Known::Int),
            Some(Known::Decimal(n)) => n.checked_neg().map(Known::Decimal),
            Some(Known::Duration(n)) => n.checked_neg().map(Known::Duration),
            Some(Known::Float(n)) => ryo_sema::ty::FloatBits::new(-n.get()).map(Known::Float),
            other => other,
        };
        literal_constant(cx, ty, &other)?
    } else {
        literal_constant(cx, ty, &literal.literal)?
    };
    Some(cx.constant(value, ty))
}

/// Gives names to the parts of a value, for a `let` or the like. What is read
/// from a variable gets a count of its own, and a temporary stays full as long as
/// the names.
pub(in crate::lower) fn bind(cx: &mut Cx<'_, '_, '_>, pat: PatId, value: Reg) {
    let value = cx.secured(value);
    cx.hold(value);
    let mut names = Names::of(cx, &[pat], value, true, false);
    let mark = cx.mark();
    if let Some(out) = names.try_one(cx, pat, value, mark, false) {
        let on = cx.func.block();
        cx.jump(on);
        cx.func.start(out);
        let (body, span) = (cx.body, cx.body.pat(pat).span);
        let has_list = body.walk_from(Node::Pat(pat)).any(|event| {
            matches!(event, WalkEvent::Enter(Node::Pat(pat))
                if matches!(body.pat(pat).kind, PatKind::List { .. }))
        });
        if has_list {
            cx.fault(span, FaultKind::Index, "the list has another length");
        } else {
            cx.never(span, "no side of the pattern matches");
        }
        cx.func.start(on);
    }
    names.finish(cx);
}
