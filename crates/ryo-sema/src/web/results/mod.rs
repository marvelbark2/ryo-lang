//! From results to responses (§13.1, §13.2).
//!
//! [`convert`] puts an [`ExprKind::ResultConversion`] around each value that
//! becomes a response, says there by which row of §13.1 that happens and what
//! it does, and refuses what cannot become one. Whoever comes later finds a
//! response at each of these places and has nothing to decide.
//!
//! # Where
//!
//! - *At the result positions of a route*, a `ws` excepted: its last expression
//!   and what each `return` outside of its lambdas gives. A block hands the
//!   place on to its value; an `if` with `else`, a `match` and a `catch` hand
//!   it on to each branch, for the branches may convert by different rows
//!   (§13.1(5)). The node stands where nothing is handed on any more. A place
//!   where nothing is written gets one without operand. A route behind
//!   `=> f` needs nothing of its own, since its body is one call of `f`
//!   (§13.1(4)).
//! - *Around what `respond` and `created` are given*, in every body. That is one
//!   value of one type, so the node stands around the whole of it, a block or a
//!   branching too (§13.2).
//!
//! What has the type `never` or the error type gets no node (SFI-310), and
//! neither has what would be reached through it. A `return` in there is a
//! place of its own all the same.
//!
//! A value that is refused gets its node like any other. Without it the body
//! would be none that [`Program::verify`] accepts, and what the value does
//! would be missing in the sets of effects.
//!
//! # What the node says
//!
//! Both facts are known here and are filled in at once. A query runs, so it
//! reads the database and waits. Markup may hold parts that are made later, so
//! to write it waits, wherever in a value it is; `judge` says of which types
//! that is so. A stream is only handed over.
//!
//! # Interim readings
//!
//! The specification is silent or unclear in some places. Until it says more,
//! these readings hold:
//!
//! - What may be `null` is refused as that (§13.1(1)), also if it is a `secret`
//!   or a row besides.
//! - Rows, alone or as what a query finds, are refused by §6.1(3), like all that
//!   holds one, although §13.1(2) names them too. So one mistake has one rule.
//! - A `Form<T>` is data for §6.1, and §24.3 has no form in JSON for it. It is
//!   refused by §13.1(2), alone and inside of other data.
//! - `respond` or `created` that is named and not called is a function value like
//!   any other. It gets no node and no report.
//!
//! What only shows when the program runs is not looked at: a status that is out
//! of range or allows no body, and a stream that was read before.
//!
//! # How
//!
//! Each body is walked once and only read. That gives a plan, and the plans of
//! all bodies are made before the first is carried out: whether a type holds
//! markup is remembered for the whole program, and that borrows its types. A
//! body without a plan is not edited. A second run finds a node at each place
//! and the type `Response` around it, makes no plan and reports nothing.
//!
//! Not chosen:
//!
//! - To convert while bodies are checked. Then the checker of bodies would need
//!   the rows of §13.1 to give a branch its type, and one lambda that is
//!   checked twice would report twice.
//! - To take whole `if` and `match` as one value and let the row be found when
//!   the program runs. The effects of a body would then hang on a type that
//!   nobody wrote.
//! - To leave out the node where a value is refused, and to put an error node
//!   there. The passes behind would lose what is right in the value, and would
//!   say nothing about it.
//! - To fill in the facts in a later pass, from [`ResultRow`](crate::hir::ResultRow)
//!   and the type. Each reader of a node would have to know whether that pass
//!   had run.

pub(super) mod around;
mod judge;
mod report;
pub(super) mod shown;

use crate::calls::library::library_def;
use crate::hir::{
    ArgParam, ArgValue, Block, Body, BodyId, BodyOwner, Call, Callee, DefKind, Edit, ExprId,
    ExprKind, Handler, LiteralKind, Node, Program, ResultConversion, StmtId, StmtKind, Verb,
    WalkEvent,
};
use crate::ty::{LibraryPart, Ty, Types};
use around::Around;
use judge::{Judge, Refusal, Row};
use report::Form;
use rustc_hash::FxHashSet;
use ryo_base::{Code, Diagnostic, Span};

/// Makes a response of every result of a route and of all that `respond` and
/// `created` are given, and reports what cannot become one.
///
/// It runs on the finished program, behind
/// [`routes::check`](super::routes::check()) and before any slot is filled. A
/// program that [`Program::verify`] accepts is accepted afterwards as well,
/// whether or not something is reported. A second run changes nothing.
///
/// The reports come in the order of the bodies, and for one body in that of the
/// source. A place in a function is reported once, for the first of its
/// instances that is wrong there.
///
/// In a program without the library's `Response` there is nothing to make, and
/// so nothing happens.
pub fn convert(program: &mut Program) -> Vec<Diagnostic> {
    let Some(def) = library_def(program, "Response") else {
        return Vec::new();
    };
    let response = program.types.declared(def, &[]);
    let mut reports = Vec::new();
    let mut plans = Vec::new();
    {
        let program = &*program;
        let mut judge = Judge::new(program, def);
        let mut said: FxHashSet<(Code, Span)> = FxHashSet::default();
        for (id, body) in program.bodies().iter() {
            let mut plan = Plan::default();
            plan.read(program, body, response, &mut judge);
            plan.refused.sort_by_key(|(expr, _)| body.expr(*expr).span);
            for (expr, refusal) in &plan.refused {
                let span = body.expr(*expr).span;
                let report = report::refused(&program.types, span, refusal, form(body, *expr));
                if said.insert((report.code(), span)) {
                    reports.push(report);
                }
            }
            if !plan.is_empty() {
                plans.push((id, plan));
            }
        }
    }
    for (id, plan) in plans {
        carry_out(program, id, plan, response);
    }
    reports
}

fn carry_out(program: &mut Program, id: BodyId, plan: Plan, response: Ty) {
    program
        .edit(id, |edit, _: &mut Types| plan.carry_out(edit, response))
        .expect("each value is where it was, inside of one node more");
}

/// How a value that may be `null` is written.
fn form(body: &Body, expr: ExprId) -> Form {
    match &body.expr(expr).kind {
        ExprKind::Literal(literal) if literal.kind == LiteralKind::Null => Form::Null,
        ExprKind::If {
            otherwise: None, ..
        } => Form::If,
        _ => Form::Other,
    }
}

/// What has to be changed in a body.
#[derive(Default)]
struct Plan {
    /// The values that get a node, with what it says.
    values: Vec<(ExprId, Row)>,
    /// The blocks that end without a value.
    ends: Vec<ExprId>,
    /// Each `return` without a value.
    returns: Vec<StmtId>,
    /// What hands its place on and has another type than `Response` so far.
    passed: Vec<ExprId>,
    /// Whether the body yields a `Response` from now on.
    result: bool,
    /// The values of which no response can be made.
    refused: Vec<(ExprId, Refusal)>,
}

impl Plan {
    const fn is_empty(&self) -> bool {
        self.values.is_empty()
            && self.ends.is_empty()
            && self.returns.is_empty()
            && self.passed.is_empty()
            && !self.result
    }

    fn read(&mut self, program: &Program, body: &Body, response: Ty, judge: &mut Judge<'_>) {
        let answers = answers(program, body);
        self.result = answers && body.result != response;
        let mut places = Vec::new();
        if answers {
            places.push(body.root);
        }
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            let WalkEvent::Enter(node) = event else {
                continue;
            };
            match node {
                Node::Expr(expr) => {
                    if let ExprKind::Call(call) = &body.expr(expr).kind
                        && let Some(value) = given(&program.types, call)
                    {
                        self.value(program, body, value, judge);
                    }
                }
                Node::Stmt(stmt) if answers && walk.lambda().is_none() => {
                    match body.stmt(stmt).kind {
                        StmtKind::Return(Some(value)) => places.push(value),
                        StmtKind::Return(None) => self.returns.push(stmt),
                        _ => {}
                    }
                }
                Node::Stmt(_) | Node::Pat(_) | Node::Lambda(_) => {}
            }
        }
        self.go_down(program, body, places, response, judge);
    }

    /// Goes from result positions to where nothing hands them on any more.
    fn go_down(
        &mut self,
        program: &Program,
        body: &Body,
        mut places: Vec<ExprId>,
        response: Ty,
        judge: &mut Judge<'_>,
    ) {
        while let Some(expr) = places.pop() {
            let ty = body.expr(expr).ty;
            if is_left(&program.types, ty) {
                continue;
            }
            match &body.expr(expr).kind {
                ExprKind::Block(Block { value: None, .. }) => {
                    self.ends.push(expr);
                    continue;
                }
                ExprKind::Block(Block {
                    value: Some(value), ..
                }) => places.push(*value),
                ExprKind::If {
                    then,
                    otherwise: Some(otherwise),
                    ..
                } => places.extend([*then, *otherwise]),
                ExprKind::Match { arms, .. } => places.extend(arms.iter().map(|arm| arm.body)),
                ExprKind::Catch { operand, handler } => {
                    places.push(*operand);
                    match handler {
                        Handler::All { body, .. } => places.push(*body),
                        Handler::Arms(arms) => places.extend(arms.iter().map(|arm| arm.body)),
                    }
                }
                _ => {
                    self.value(program, body, expr, judge);
                    continue;
                }
            }
            if ty != response {
                self.passed.push(expr);
            }
        }
    }

    /// A value that becomes a response as a whole.
    fn value(&mut self, program: &Program, body: &Body, expr: ExprId, judge: &mut Judge<'_>) {
        let ty = body.expr(expr).ty;
        let is_done = matches!(body.expr(expr).kind, ExprKind::ResultConversion(_));
        if is_done || is_left(&program.types, ty) {
            return;
        }
        let (row, refusal) = judge.ask(ty);
        self.values.push((expr, row));
        self.refused.extend(refusal.map(|refusal| (expr, refusal)));
    }

    fn carry_out(self, edit: &mut Edit<'_>, response: Ty) {
        for expr in self.passed {
            edit.retype(expr, response);
        }
        for block in self.ends {
            let span = edit.body().expr(block).span;
            let value = Some(edit.add(response, span, conversion(None, Row::VOID)));
            let ExprKind::Block(Block { stmts, .. }) = &edit.body().expr(block).kind else {
                unreachable!("only blocks end without a value");
            };
            let stmts = stmts.clone();
            edit.replace(block, response, ExprKind::Block(Block { stmts, value }));
        }
        for stmt in self.returns {
            let span = edit.body().stmt(stmt).span;
            let value = edit.add(response, span, conversion(None, Row::VOID));
            edit.replace_stmt(stmt, StmtKind::Return(Some(value)));
        }
        let nodes = self.values.into_iter().map(|(expr, row)| Around {
            expr,
            ty: response,
            kind: conversion(Some(expr), row),
        });
        around::put(edit, nodes.collect());
        if self.result {
            edit.retype_result(None, response);
        }
    }
}

const fn conversion(operand: Option<ExprId>, row: Row) -> ExprKind {
    ExprKind::ResultConversion(ResultConversion {
        operand,
        row: row.row,
        effects: Some(row.effects),
        can_wait: Some(row.can_wait),
    })
}

/// Whether the results of a body are responses: those of a route are, and those
/// of a `ws` are not.
fn answers(program: &Program, body: &Body) -> bool {
    let BodyOwner::Def(def) = body.owner else {
        return false;
    };
    matches!(&program.def(def).kind, DefKind::Route(route) if route.verb != Verb::Ws)
}

/// Whether a value gets no node: nothing comes of a `never`, and of the error
/// type nothing is known.
fn is_left(types: &Types, ty: Ty) -> bool {
    let ty = types.resolve(ty);
    ty == Ty::NEVER || ty == Ty::ERROR
}

/// What a call of `respond` or `created` is given for its first parameter,
/// wherever that is written.
fn given(types: &Types, call: &Call) -> Option<ExprId> {
    let Callee::Library { entry, .. } = &call.callee else {
        return None;
    };
    let is_one = matches!(entry.part, LibraryPart::Prelude(_))
        && matches!(types.text(entry.name), "respond" | "created");
    if !is_one {
        return None;
    }
    call.args
        .iter()
        .find_map(|arg| match (arg.param, &arg.value) {
            (ArgParam::Param(0), &ArgValue::Expr(value)) => Some(value),
            _ => None,
        })
}
