//! Bodies that no text was read for: trees of nodes, drawn at random and put
//! in as they are, against a third reading of the rules (§13.1, §13.2).
//!
//! `results_model` writes text, so a `return` stands there where its grammar
//! puts one. Here one stands in many more places: in a condition, a guard, a
//! subject, an element of a list, a hole, the body of a loop, on the left of
//! `??`, and in a lambda in a lambda. The spans are drawn as well, so the order
//! of the source is not that of the walk.
//!
//! What has to come out is not read off the nodes that are new. The whole tree
//! is gone through beside the one that was drawn, and each node has to be
//! there, once, of its kind and with its id, of the type that the rules give
//! it, inside of a new node where they ask for one and nowhere else.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_base::{Span, TextRange};
use ryo_sema::hir::{
    ArgValue, Arm, BinaryOp, Block, Body, BodyId, Call, Callee, Edit, ExprId, ExprKind, Handler,
    LocalId, LocalOrigin, LogicOp, Over, PatKind, ResultConversion, ResultRow, StmtId, StmtKind,
    Template, TemplateKind, TemplatePart, Text,
};
use ryo_sema::ty::{Ty, Types};
use ryo_sema::web::results;
use ryo_sig::{Effect, Effects};
use std::collections::{BTreeSet, HashSet};
use support::{World, walked, world};

/// How many programs are drawn. Each has [`ROUTES`] routes and as many
/// functions.
const PROGRAMS: u64 = 120;
const ROUTES: usize = 20;
/// How often each kind of place comes in all of them, at least.
const LEAST: usize = 50;
/// How many nodes a body has, more or less.
const NODES: usize = 70;

/// What the parameters of a route are, and what the rules say of a value of
/// that type: the row, whether to write it waits, and the code that refuses it.
const PARAMS: [(&str, ResultRow, bool, Option<&str>); 15] = [
    ("int", ResultRow::Data, false, None),
    ("str", ResultRow::Data, false, None),
    ("bool", ResultRow::Data, false, None),
    ("int?", ResultRow::Data, false, Some("RSP0001")),
    ("[int]", ResultRow::Data, false, None),
    ("html", ResultRow::Html, true, None),
    ("[html]", ResultRow::Data, true, None),
    ("bytes", ResultRow::Data, false, Some("RSP0002")),
    ("secret", ResultRow::Data, false, Some("RSP0003")),
    ("Shelf", ResultRow::Data, false, Some("RSP0004")),
    ("Error", ResultRow::Data, false, None),
    ("Response", ResultRow::Response, false, None),
    ("stream<bytes>", ResultRow::Stream, false, None),
    ("query<{ room: str }>", ResultRow::Query, true, None),
    ("query<Shelf>", ResultRow::Query, true, Some("RSP0004")),
];
const INT: usize = 0;
const BOOL: usize = 2;
const MAYBE: usize = 3;
const LIST: usize = 4;
const ERROR: usize = 10;

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() % end as u64) as usize
    }
}

// ── What is drawn ──────────────────────────────────────────────────────────

#[derive(Debug)]
struct Tree {
    is: Is,
    /// Its type, before anything is converted.
    ty: Ty,
    span: Span,
    id: ExprId,
}

#[derive(Debug)]
enum Is {
    /// One of the parameters.
    Param,
    Throw(Box<Tree>),
    /// Something with an error in it.
    Unknown(Vec<Tree>),
    Block(Vec<Stmt>, Option<Box<Tree>>),
    If(Box<Tree>, Box<Tree>, Option<Box<Tree>>),
    /// The subject, and the guard and the body of each arm.
    Match(Box<Tree>, Vec<(Option<Tree>, Tree)>),
    /// The operand and one body for every error.
    Catch(Box<Tree>, Box<Tree>),
    /// The operand and arms.
    CatchArms(Box<Tree>, Vec<(Option<Tree>, Tree)>),
    Coalesce(Box<Tree>, Box<Tree>),
    Add(Box<Tree>, Box<Tree>),
    List(Vec<Tree>),
    Template(Vec<Tree>),
    For(Box<Tree>, Box<Tree>),
    /// A function without parameters.
    Lambda(Box<Tree>, Ty),
    /// `respond` or `created`, with the value behind the other argument or
    /// before it.
    Respond(Box<Tree>, Box<Tree>, bool),
}

#[derive(Debug)]
struct Stmt {
    is: Does,
    span: Span,
    id: StmtId,
}

#[derive(Debug)]
enum Does {
    Return(Option<Tree>),
    Expr(Tree),
    Let(Tree),
    While(Tree, Tree),
}

/// What is asked of a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asked {
    /// It is the result of a route, so each end has a type of its own.
    Result,
    /// It has the type of this parameter.
    Of(usize),
    /// Nothing uses it.
    Unused,
}

struct Draw<'a, 'e> {
    dice: &'a mut Dice,
    edit: &'a mut Edit<'e>,
    types: &'a mut Types,
    params: Vec<LocalId>,
    tys: Vec<Ty>,
    /// A call of `respond`, to be written again with other arguments.
    call: Call,
    response: Ty,
    left: usize,
    /// What a `return` gives: the result of a route, or a value of the type of
    /// a parameter.
    returns: Asked,
    lambdas: usize,
    places: HashSet<u32>,
}

impl Draw<'_, '_> {
    /// A place that no other node has.
    fn span(&mut self) -> Span {
        let file = self.edit.body().span.file;
        loop {
            let start = self.dice.below(1 << 20) as u32;
            if self.places.insert(start) {
                return Span::new(file, TextRange::at(start, 1));
            }
        }
    }

    fn put(&mut self, is: Is, ty: Ty, kind: ExprKind) -> Tree {
        let span = self.span();
        let id = self.edit.add(ty, span, kind);
        self.left = self.left.saturating_sub(1);
        Tree { is, ty, span, id }
    }

    fn param(&mut self, n: usize) -> Tree {
        let kind = ExprKind::Local(self.params[n]);
        self.put(Is::Param, self.tys[n], kind)
    }

    fn tree(&mut self, asked: Asked, depth: usize) -> Tree {
        if depth == 0 || self.left == 0 {
            return self.leaf(asked);
        }
        let below = depth - 1;
        match self.dice.below(14) {
            0..=2 => self.block(asked, below),
            3 | 4 => {
                let cond = self.tree(Asked::Of(BOOL), below);
                let then = self.tree(asked, below);
                let otherwise = self.tree(asked, below);
                let ty = self.shared(asked, &[&then, &otherwise]);
                let kind = ExprKind::If {
                    cond: cond.id,
                    then: then.id,
                    otherwise: Some(otherwise.id),
                };
                let is = Is::If(cond.into(), then.into(), Some(otherwise.into()));
                self.put(is, ty, kind)
            }
            5 | 6 => {
                let subject = self.tree(Asked::Of(INT), below);
                let arms = self.arms(asked, below);
                let ty = self.shared(asked, &arms.iter().map(|arm| &arm.1).collect::<Vec<_>>());
                let kind = ExprKind::Match {
                    subject: subject.id,
                    arms: self.written(subject.ty, &arms),
                };
                self.put(Is::Match(subject.into(), arms), ty, kind)
            }
            7 => {
                let operand = self.tree(asked, below);
                let body = self.tree(asked, below);
                let ty = self.shared(asked, &[&operand, &body]);
                let handler = Handler::All {
                    error: None,
                    body: body.id,
                };
                let kind = ExprKind::Catch {
                    operand: operand.id,
                    handler,
                };
                self.put(Is::Catch(operand.into(), body.into()), ty, kind)
            }
            8 => {
                let operand = self.tree(asked, below);
                let arms = self.arms(asked, below);
                let mut ends = vec![&operand];
                ends.extend(arms.iter().map(|arm| &arm.1));
                let ty = self.shared(asked, &ends);
                let kind = ExprKind::Catch {
                    operand: operand.id,
                    handler: Handler::Arms(self.written(self.tys[ERROR], &arms)),
                };
                self.put(Is::CatchArms(operand.into(), arms), ty, kind)
            }
            _ => self.inner(asked, below),
        }
    }

    /// A value that something is made of, so a `throw` will not do.
    fn some(&mut self, of: usize, below: usize) -> Tree {
        let tree = self.tree(Asked::Of(of), below);
        if tree.ty != Ty::NEVER {
            return tree;
        }
        let id = tree.id;
        let before = self.stmt_of(Does::Expr(tree), StmtKind::Expr(id));
        let value = self.param(of);
        let kind = ExprKind::Block(Block {
            stmts: vec![before.id],
            value: Some(value.id),
        });
        let ty = value.ty;
        self.put(Is::Block(vec![before], Some(value.into())), ty, kind)
    }

    /// Something that hands nothing on.
    fn inner(&mut self, asked: Asked, below: usize) -> Tree {
        let free = matches!(asked, Asked::Result | Asked::Unused);
        match self.dice.below(9) {
            0 | 1 if free => {
                // An `if` without `else`: of nothing, or of a value.
                let cond = self.tree(Asked::Of(BOOL), below);
                let is_void = asked == Asked::Unused || self.dice.below(2) == 0;
                let (then, ty) = if is_void {
                    (self.tree(Asked::Unused, below), Ty::VOID)
                } else {
                    (self.tree(Asked::Of(MAYBE), below), self.tys[MAYBE])
                };
                let kind = ExprKind::If {
                    cond: cond.id,
                    then: then.id,
                    otherwise: None,
                };
                self.put(Is::If(cond.into(), then.into(), None), ty, kind)
            }
            2 if free => {
                let over = self.some(LIST, below);
                let body = self.tree(Asked::Unused, below);
                let name = self.name();
                let span = self.span();
                let item = self.edit.add_local(name, Ty::INT, span, LocalOrigin::For);
                let kind = ExprKind::For {
                    over: Over::List(over.id),
                    names: vec![item],
                    body: body.id,
                    yields: false,
                };
                self.put(Is::For(over.into(), body.into()), Ty::VOID, kind)
            }
            3 | 4 if free => self.respond(below),
            5 | 6 if free && self.lambdas < 3 => {
                // What a lambda gives back is no result of the route.
                let before = std::mem::replace(&mut self.returns, Asked::Of(INT));
                let own = match before {
                    Asked::Of(n) => n,
                    _ => INT,
                };
                self.returns = Asked::Of(own);
                self.lambdas += 1;
                let body = self.block(Asked::Of(own), below);
                self.lambdas -= 1;
                self.returns = before;
                let span = self.span();
                let result = self.tys[own];
                let lambda = self.edit.add_lambda(Vec::new(), body.id, result, span);
                let ty = self.types.function(&[], result);
                let is = Is::Lambda(body.into(), result);
                self.put(is, ty, ExprKind::Lambda(lambda))
            }
            7 if free || asked == Asked::Of(LIST) => {
                let count = self.dice.below(4);
                let all: Vec<Tree> = (0..count)
                    .map(|_| self.tree(Asked::Of(INT), below))
                    .collect();
                let kind = ExprKind::List(all.iter().map(|one| one.id).collect());
                self.put(Is::List(all), self.tys[LIST], kind)
            }
            _ if free || asked == Asked::Of(INT) => {
                if self.dice.below(2) == 0 {
                    let left = self.some(MAYBE, below);
                    let right = self.tree(Asked::Of(INT), below);
                    let kind = ExprKind::Logic {
                        op: LogicOp::Coalesce,
                        left: left.id,
                        right: right.id,
                    };
                    return self.put(Is::Coalesce(left.into(), right.into()), Ty::INT, kind);
                }
                let left = self.some(INT, below);
                let right = self.some(INT, below);
                let kind = ExprKind::Binary {
                    op: BinaryOp::Add,
                    left: left.id,
                    right: right.id,
                };
                self.put(Is::Add(left.into(), right.into()), Ty::INT, kind)
            }
            _ if asked == Asked::Of(1) => {
                let holes = 1 + self.dice.below(2);
                let all: Vec<Tree> = (0..holes)
                    .map(|_| self.tree(Asked::Of(INT), below))
                    .collect();
                let text = |span| Text {
                    text: "x".into(),
                    value: None,
                    span,
                };
                let mut parts = vec![TemplatePart::Text(text(self.span()))];
                for one in &all {
                    parts.push(TemplatePart::Hole(one.id));
                    parts.push(TemplatePart::Text(text(self.span())));
                }
                let kind = TemplateKind::Str;
                let kind = ExprKind::Template(Template { kind, parts });
                self.put(Is::Template(all), Ty::STR, kind)
            }
            _ => self.leaf(asked),
        }
    }

    fn respond(&mut self, below: usize) -> Tree {
        let given = match self.dice.below(6) {
            0 => {
                // One of any type, a branching too.
                let of = self.dice.below(PARAMS.len());
                self.tree(Asked::Of(of), below)
            }
            1 => self.respond(below.saturating_sub(1)),
            2 => {
                let cond = self.param(BOOL);
                let then = self.tree(Asked::Of(MAYBE), below);
                let kind = ExprKind::If {
                    cond: cond.id,
                    then: then.id,
                    otherwise: None,
                };
                let ty = self.tys[MAYBE];
                self.put(Is::If(cond.into(), then.into(), None), ty, kind)
            }
            _ => {
                let of = self.dice.below(PARAMS.len());
                self.leaf(Asked::Of(of))
            }
        };
        let status = self.tree(Asked::Of(INT), below);
        let is_behind = self.dice.below(2) == 0;
        let mut call = self.call.clone();
        call.args[0].value = ArgValue::Expr(given.id);
        call.args[1].value = ArgValue::Expr(status.id);
        if is_behind {
            call.args.swap(0, 1);
        }
        let Callee::Library { type_args, .. } = &mut call.callee else {
            panic!("it is a function of the library");
        };
        // For a `throw` any type will do.
        type_args[0] = if given.ty == Ty::NEVER {
            Ty::INT
        } else {
            given.ty
        };
        let is = Is::Respond(given.into(), status.into(), is_behind);
        self.put(is, self.response, ExprKind::Call(call))
    }

    fn arms(&mut self, asked: Asked, below: usize) -> Vec<(Option<Tree>, Tree)> {
        let count = 1 + self.dice.below(3);
        let arms = (0..count).map(|_| {
            let guard = (self.dice.below(3) == 0).then(|| self.tree(Asked::Of(BOOL), below));
            (guard, self.tree(asked, below))
        });
        arms.collect()
    }

    fn written(&mut self, subject: Ty, arms: &[(Option<Tree>, Tree)]) -> Vec<Arm> {
        let arms = arms.iter().map(|(guard, body)| {
            let span = self.span();
            let pat = self.edit.add_pat(subject, span, PatKind::Wildcard);
            Arm {
                pat,
                guard: guard.as_ref().map(|guard| guard.id),
                body: body.id,
                span,
            }
        });
        arms.collect()
    }

    fn name(&self) -> ryo_base::Symbol {
        self.edit.body().locals()[self.params[0]].name
    }

    fn block(&mut self, asked: Asked, below: usize) -> Tree {
        let mut stmts = Vec::new();
        for _ in 0..self.dice.below(3) {
            stmts.push(self.stmt(below));
        }
        let ends = matches!(asked, Asked::Result | Asked::Unused) && self.dice.below(4) == 0;
        let (value, ty) = if self.dice.below(5) == 0 {
            let value = self.returned(below);
            stmts.push(value);
            (None, Ty::NEVER)
        } else if ends {
            if let Some(Stmt {
                is: Does::Expr(_), ..
            }) = stmts.last()
            {
                let one = self.tree(Asked::Of(INT), below);
                let kind = self.a_let(&one);
                let let_ = self.stmt_of(Does::Let(one), kind);
                stmts.push(let_);
            }
            let is_left = matches!(
                stmts.last(),
                Some(Stmt {
                    is: Does::Return(_),
                    ..
                })
            );
            (None, if is_left { Ty::NEVER } else { Ty::VOID })
        } else {
            let value = self.tree(asked, below);
            let ty = match asked {
                Asked::Unused if value.ty != Ty::NEVER => Ty::VOID,
                _ => value.ty,
            };
            (Some(value), ty)
        };
        let kind = ExprKind::Block(Block {
            stmts: stmts.iter().map(|stmt| stmt.id).collect(),
            value: value.as_ref().map(|value| value.id),
        });
        self.put(Is::Block(stmts, value.map(Box::new)), ty, kind)
    }

    fn stmt_of(&mut self, is: Does, kind: StmtKind) -> Stmt {
        let span = self.span();
        let id = self.edit.add_stmt(span, kind);
        Stmt { is, span, id }
    }

    fn a_let(&mut self, value: &Tree) -> StmtKind {
        let span = self.span();
        let pat = self.edit.add_pat(value.ty, span, PatKind::Wildcard);
        StmtKind::Let {
            pat,
            ty: None,
            value: value.id,
        }
    }

    fn returned(&mut self, below: usize) -> Stmt {
        if self.returns == Asked::Result && self.dice.below(4) == 0 {
            return self.stmt_of(Does::Return(None), StmtKind::Return(None));
        }
        let value = self.tree(self.returns, below);
        let id = value.id;
        self.stmt_of(Does::Return(Some(value)), StmtKind::Return(Some(id)))
    }

    fn stmt(&mut self, below: usize) -> Stmt {
        match self.dice.below(6) {
            0 | 1 => self.returned(below),
            2 => {
                let of = self.dice.below(PARAMS.len());
                let value = self.tree(Asked::Of(of), below);
                let kind = self.a_let(&value);
                self.stmt_of(Does::Let(value), kind)
            }
            3 => {
                let cond = self.tree(Asked::Of(BOOL), below);
                let body = self.tree(Asked::Unused, below);
                let kind = StmtKind::While {
                    cond: cond.id,
                    body: body.id,
                };
                self.stmt_of(Does::While(cond, body), kind)
            }
            _ => {
                let value = self.tree(Asked::Unused, below);
                let id = value.id;
                self.stmt_of(Does::Expr(value), StmtKind::Expr(id))
            }
        }
    }

    fn leaf(&mut self, asked: Asked) -> Tree {
        match self.dice.below(12) {
            0 | 1 => {
                let error = self.param(ERROR);
                let kind = ExprKind::Throw(error.id);
                return self.put(Is::Throw(error.into()), Ty::NEVER, kind);
            }
            2 if self.left > 0 => {
                // A mistake that is reported already, with what is right in it.
                let inside = self.tree(Asked::Of(INT), 1);
                let kind = ExprKind::Error(vec![inside.id]);
                return self.put(Is::Unknown(vec![inside]), Ty::ERROR, kind);
            }
            _ => {}
        }
        let of = match asked {
            Asked::Of(n) => n,
            _ => self.dice.below(PARAMS.len()),
        };
        self.param(of)
    }

    /// The type of what branches, by those of its ends.
    fn shared(&mut self, asked: Asked, ends: &[&Tree]) -> Ty {
        let some: Vec<Ty> = ends
            .iter()
            .map(|end| end.ty)
            .filter(|&ty| ty != Ty::NEVER)
            .collect();
        if some.is_empty() {
            return Ty::NEVER;
        }
        if asked == Asked::Unused {
            return Ty::VOID;
        }
        let known: BTreeSet<Ty> = some.into_iter().filter(|&ty| ty != Ty::ERROR).collect();
        match (known.len(), self.dice.below(12)) {
            (0, _) | (_, 0) => Ty::ERROR,
            (1, _) => *known.first().expect("there is one"),
            _ => self.response,
        }
    }
}

// ── What has to come out ───────────────────────────────────────────────────

/// What the rules say of a type.
#[derive(Clone, Copy)]
struct Fate {
    row: ResultRow,
    waits: bool,
    refused: Option<&'static str>,
}

struct Reader<'a> {
    world: &'a World,
    body: &'a Body,
    tys: &'a [Ty],
    /// Whether a `return` gives a result of a route here.
    answers: bool,
    met: usize,
    refused: Vec<(Span, &'static str)>,
    seen: &'a mut Seen,
}

/// How many places of each kind there were.
#[derive(Debug, Default, Clone, Copy)]
struct Seen {
    leaves: usize,
    given: usize,
    unwritten: usize,
    refused: usize,
    left: usize,
    returned_in_lambdas: usize,
    returned_in_nested_lambdas: usize,
    returned_in_guards: usize,
    returned_in_conditions: usize,
    given_in_lambdas: usize,
}

/// Where a tree stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// It is a result, or hands one on.
    Result,
    /// It is what `respond` is given.
    Given,
    /// Anywhere else.
    Other,
}

/// What is around a tree, for the counts.
#[derive(Clone, Copy, Default)]
struct Around {
    lambdas: usize,
    guard: bool,
    condition: bool,
}

impl Reader<'_> {
    fn fate(&self, ty: Ty) -> Fate {
        if let Some(n) = self.tys.iter().position(|&own| own == ty) {
            let (_, row, waits, refused) = PARAMS[n];
            return Fate {
                row,
                waits,
                refused,
            };
        }
        if ty == Ty::VOID {
            return Fate {
                row: ResultRow::Void,
                waits: false,
                refused: None,
            };
        }
        // There is only one more kind of type in these trees.
        let shown = self.world.program.types.show(ty).to_string();
        assert!(shown.contains("->"), "{shown}");
        Fate {
            row: ResultRow::Data,
            waits: false,
            refused: Some("RSP0005"),
        }
    }

    /// Goes through a tree and what stands in its place now.
    fn tree(&mut self, tree: &Tree, now: ExprId, place: Place, around: Around) {
        let is_left = [Ty::NEVER, Ty::ERROR].contains(&tree.ty);
        let hands_on = match &tree.is {
            Is::Block(..) | Is::Match(..) | Is::Catch(..) | Is::CatchArms(..) => true,
            Is::If(.., otherwise) => otherwise.is_some(),
            _ => false,
        };
        let goes_on = place == Place::Result && hands_on && !is_left;
        let is_value = !is_left
            && match place {
                Place::Result => !hands_on,
                Place::Given => true,
                Place::Other => false,
            };
        if place != Place::Other && is_left {
            self.seen.left += 1;
        }
        let mut now = now;
        if is_value {
            let fate = self.fate(tree.ty);
            let expr = self.body.expr(now);
            assert_eq!(expr.span, tree.span);
            assert_eq!(expr.ty, self.body.result_of(self.world));
            assert_eq!(
                expr.kind,
                ExprKind::ResultConversion(ResultConversion {
                    operand: Some(tree.id),
                    row: fate.row,
                    effects: Some(match fate.row {
                        ResultRow::Query => Effects::NONE.with(Effect::DbRead),
                        _ => Effects::NONE,
                    }),
                    can_wait: Some(fate.waits),
                })
            );
            now = tree.id;
            self.met += 1;
            match place {
                Place::Given => {
                    self.seen.given += 1;
                    self.seen.given_in_lambdas += usize::from(around.lambdas > 0);
                }
                _ => self.seen.leaves += 1,
            }
            if let Some(code) = fate.refused {
                self.refused.push((tree.span, code));
            }
        }
        assert_eq!(now, tree.id, "it is where it was");
        self.met += 1;
        let expr = self.body.expr(now);
        assert_eq!(expr.span, tree.span);
        let ty = if goes_on {
            self.body.result_of(self.world)
        } else {
            tree.ty
        };
        assert_eq!(expr.ty, ty);
        let inside = if goes_on { Place::Result } else { Place::Other };
        let condition = Around {
            condition: true,
            ..around
        };
        match (&tree.is, &expr.kind) {
            (Is::Param, ExprKind::Local(_)) => {}
            (Is::Throw(one), &ExprKind::Throw(own)) => self.tree(one, own, Place::Other, around),
            (Is::Unknown(all), ExprKind::Error(own)) | (Is::List(all), ExprKind::List(own)) => {
                assert_eq!(all.len(), own.len());
                for (one, &own) in all.iter().zip(own) {
                    self.tree(one, own, Place::Other, around);
                }
            }
            (Is::Block(stmts, value), ExprKind::Block(own)) => {
                assert_eq!(stmts.len(), own.stmts.len());
                for (stmt, &own) in stmts.iter().zip(&own.stmts) {
                    self.stmt(stmt, own, around);
                }
                match (value, own.value) {
                    (Some(value), Some(own)) => self.tree(value, own, inside, around),
                    (None, Some(own)) if goes_on => self.unwritten(own, tree.span),
                    (None, None) if !goes_on => {}
                    _ => panic!("a value came or went"),
                }
            }
            (
                Is::If(cond, then, otherwise),
                &ExprKind::If {
                    cond: a,
                    then: b,
                    otherwise: c,
                },
            ) => {
                self.tree(cond, a, Place::Other, condition);
                self.tree(then, b, inside, around);
                match (otherwise, c) {
                    (Some(otherwise), Some(c)) => self.tree(otherwise, c, inside, around),
                    (None, None) => {}
                    _ => panic!("a branch came or went"),
                }
            }
            (Is::Match(one, all), ExprKind::Match { subject, arms }) => {
                self.tree(one, *subject, Place::Other, condition);
                self.arms(all, arms, inside, around);
            }
            (
                Is::Catch(one, two),
                &ExprKind::Catch {
                    operand,
                    handler: Handler::All { error: None, body },
                },
            ) => {
                self.tree(one, operand, inside, around);
                self.tree(two, body, inside, around);
            }
            (
                Is::CatchArms(one, all),
                ExprKind::Catch {
                    operand,
                    handler: Handler::Arms(arms),
                },
            ) => {
                self.tree(one, *operand, inside, around);
                self.arms(all, arms, inside, around);
            }
            (
                Is::Coalesce(one, two),
                &ExprKind::Logic {
                    op: LogicOp::Coalesce,
                    left,
                    right,
                },
            )
            | (
                Is::Add(one, two),
                &ExprKind::Binary {
                    op: BinaryOp::Add,
                    left,
                    right,
                },
            ) => {
                self.tree(one, left, Place::Other, around);
                self.tree(two, right, Place::Other, around);
            }
            (Is::Template(all), ExprKind::Template(own)) => {
                let holes = own.parts.iter().filter_map(|part| match part {
                    TemplatePart::Hole(own) => Some(*own),
                    TemplatePart::Text(_) => None,
                });
                let holes: Vec<ExprId> = holes.collect();
                assert_eq!(all.len(), holes.len());
                for (one, own) in all.iter().zip(holes) {
                    self.tree(one, own, Place::Other, around);
                }
            }
            (
                Is::For(one, two),
                &ExprKind::For {
                    over: Over::List(over),
                    body,
                    ..
                },
            ) => {
                self.tree(one, over, Place::Other, around);
                self.tree(two, body, Place::Other, around);
            }
            (Is::Lambda(one, result), &ExprKind::Lambda(own)) => {
                let around = Around {
                    lambdas: around.lambdas + 1,
                    ..around
                };
                let own = self.body.lambda(own);
                assert_eq!(own.result, *result);
                self.tree(one, own.body, Place::Other, around);
            }
            (Is::Respond(given, status, is_behind), ExprKind::Call(call)) => {
                let args: Vec<ExprId> = call
                    .args
                    .iter()
                    .map(|arg| match arg.value {
                        ArgValue::Expr(own) => own,
                        _ => panic!("both are values"),
                    })
                    .collect();
                let (a, b) = match is_behind {
                    true => (args[1], args[0]),
                    false => (args[0], args[1]),
                };
                self.tree(given, a, Place::Given, around);
                self.tree(status, b, Place::Other, around);
            }
            (is, kind) => panic!("{is:?} became {kind:?}"),
        }
    }

    fn arms(&mut self, all: &[(Option<Tree>, Tree)], arms: &[Arm], inside: Place, around: Around) {
        assert_eq!(all.len(), arms.len());
        for ((guard, body), arm) in all.iter().zip(arms) {
            match (guard, arm.guard) {
                (Some(guard), Some(own)) => {
                    let around = Around {
                        guard: true,
                        ..around
                    };
                    self.tree(guard, own, Place::Other, around);
                }
                (None, None) => {}
                _ => panic!("a guard came or went"),
            }
            self.tree(body, arm.body, inside, around);
        }
    }

    /// The node for a value that nobody wrote.
    fn unwritten(&mut self, now: ExprId, span: Span) {
        let expr = self.body.expr(now);
        assert_eq!(
            (expr.ty, expr.span),
            (self.body.result_of(self.world), span)
        );
        assert_eq!(
            expr.kind,
            ExprKind::ResultConversion(ResultConversion {
                operand: None,
                row: ResultRow::Void,
                effects: Some(Effects::NONE),
                can_wait: Some(false),
            })
        );
        self.met += 1;
        self.seen.unwritten += 1;
    }

    fn stmt(&mut self, stmt: &Stmt, now: StmtId, around: Around) {
        assert_eq!(now, stmt.id);
        let own = self.body.stmt(now);
        assert_eq!(own.span, stmt.span);
        match (&stmt.is, &own.kind) {
            (Does::Return(value), &StmtKind::Return(own)) => {
                let is_result = self.answers && around.lambdas == 0;
                self.seen.returned_in_lambdas += usize::from(around.lambdas == 1);
                self.seen.returned_in_nested_lambdas += usize::from(around.lambdas > 1);
                self.seen.returned_in_guards += usize::from(is_result && around.guard);
                self.seen.returned_in_conditions += usize::from(is_result && around.condition);
                let place = if is_result {
                    Place::Result
                } else {
                    Place::Other
                };
                match (value, own) {
                    (Some(value), Some(own)) => self.tree(value, own, place, around),
                    (None, Some(own)) if is_result => self.unwritten(own, stmt.span),
                    _ => panic!("a value came or went"),
                }
            }
            (Does::Expr(value), &StmtKind::Expr(own)) => {
                self.tree(value, own, Place::Other, around);
            }
            (Does::Let(value), &StmtKind::Let { value: own, .. }) => {
                self.tree(value, own, Place::Other, around);
            }
            (Does::While(one, two), &StmtKind::While { cond, body }) => {
                let condition = Around {
                    condition: true,
                    ..around
                };
                self.tree(one, cond, Place::Other, condition);
                self.tree(two, body, Place::Other, around);
            }
            (is, kind) => panic!("{is:?} became {kind:?}"),
        }
    }
}

/// The library's `Response`.
trait ResultOf {
    fn result_of(&self, world: &World) -> Ty;
}

impl ResultOf for Body {
    fn result_of(&self, world: &World) -> Ty {
        // One of the parameters of each body is one.
        let at = PARAMS.iter().position(|own| own.0 == "Response");
        let ty = self.locals()[self.params[at.expect("it is there")]].ty;
        assert_eq!(world.program.types.show(ty).to_string(), "Response");
        ty
    }
}

fn source() -> String {
    let params: Vec<String> = PARAMS
        .iter()
        .enumerate()
        .map(|(n, own)| format!("p{n}: {}", own.0))
        .collect();
    let params = params.join(", ");
    let mut text = String::from("table Shelf { room: str, floor: int }\n");
    for n in 0..ROUTES {
        text += &format!("get \"/a{n}\" ({params}) {{ respond(1, 201) }}\n");
        let own = n % PARAMS.len();
        let ty = PARAMS[own].0;
        text += &format!("fn f{n}({params}) -> {ty} {{ p{own} }}\n");
    }
    text
}

/// Draws a body and puts it in place of the one that is there.
fn drawn(world: &mut World, id: BodyId, call: &Call, dice: &mut Dice) -> Tree {
    let body = world.program.body(id);
    let params = body.params.clone();
    let tys: Vec<Ty> = params.iter().map(|&own| body.locals()[own].ty).collect();
    let response = body.result_of(world);
    let is_route = world.at(body.span).starts_with("get");
    let result = tys.iter().position(|&ty| ty == body.result);
    let edited = world.program.edit(id, |edit, types| {
        let returns = match is_route {
            true => Asked::Result,
            false => Asked::Of(result.expect("it gives one of its parameters")),
        };
        let mut draw = Draw {
            dice,
            edit,
            types,
            params,
            tys,
            call: call.clone(),
            response,
            left: NODES,
            returns,
            lambdas: 0,
            places: HashSet::new(),
        };
        let tree = draw.tree(returns, 7);
        // The root keeps its id, so what was drawn stands in a block.
        let root = edit.body().root;
        let span = edit.body().expr(root).span;
        let kind = ExprKind::Block(Block {
            stmts: Vec::new(),
            value: Some(tree.id),
        });
        let ty = tree.ty;
        edit.replace(root, ty, kind);
        if is_route {
            edit.retype_result(None, response);
        }
        Tree {
            is: Is::Block(Vec::new(), Some(tree.into())),
            ty,
            span,
            id: root,
        }
    });
    edited.expect("the nodes are a tree")
}

#[test]
fn every_place_is_found_in_trees_that_nobody_wrote() {
    let base = world(&source());
    let own: Vec<BodyId> = {
        let bodies = base.program.bodies().iter();
        let own = bodies.filter(|(_, body)| body.params.len() == PARAMS.len());
        own.map(|(id, _)| id).collect()
    };
    assert_eq!(own.len(), 2 * ROUTES);
    let call = walked(base.body("route"))
        .into_iter()
        .find_map(|(_, expr)| match &expr.kind {
            ExprKind::Call(call) => Some(call.clone()),
            _ => None,
        });
    let call = call.expect("a route calls `respond`");
    let mut seen = Seen::default();
    for seed in 0..PROGRAMS {
        let mut dice = Dice(seed);
        let mut world = base.clone();
        let mut trees = Vec::new();
        for &id in &own {
            trees.push((id, drawn(&mut world, id, &call, &mut dice)));
        }
        if let Err(errors) = world.program.verify() {
            panic!("{seed}, as it was drawn: {errors:#?}");
        }
        let reports = results::convert(&mut world.program);
        if let Err(errors) = world.program.verify() {
            panic!("{seed}: {errors:#?}");
        }
        let mut expected = Vec::new();
        for (id, tree) in &trees {
            let body = world.program.body(*id);
            let tys: Vec<Ty> = body
                .params
                .iter()
                .map(|&own| body.locals()[own].ty)
                .collect();
            let answers = world.at(body.span).starts_with("get");
            let mut reader = Reader {
                world: &world,
                body,
                tys: &tys,
                answers,
                met: 0,
                refused: Vec::new(),
                seen: &mut seen,
            };
            let place = if answers { Place::Result } else { Place::Other };
            reader.tree(tree, body.root, place, Around::default());
            let met = reader.met;
            let mut refused = std::mem::take(&mut reader.refused);
            assert_eq!(met, walked(body).len(), "there is nothing else");
            if answers {
                assert_eq!(body.result, body.result_of(&world));
            }
            refused.sort();
            seen.refused += refused.len();
            expected.extend(refused);
        }
        let mut said = HashSet::new();
        expected.retain(|one| said.insert(*one));
        let found: Vec<(Span, String)> = reports
            .iter()
            .map(|one| (one.span(), one.code().to_string()))
            .collect();
        let expected: Vec<(Span, String)> = expected
            .into_iter()
            .map(|(span, code)| (span, code.to_owned()))
            .collect();
        assert_eq!(found, expected, "{seed}");
        let after = world.program.clone();
        assert_eq!(results::convert(&mut world.program), []);
        assert_eq!(world.program.bodies(), after.bodies());
    }
    // Each kind of place comes often enough that the comparison says something.
    let Seen {
        leaves,
        given,
        unwritten,
        refused,
        left,
        returned_in_lambdas,
        returned_in_nested_lambdas,
        returned_in_guards,
        returned_in_conditions,
        given_in_lambdas,
    } = seen;
    let counts = [
        leaves,
        given,
        unwritten,
        refused,
        left,
        returned_in_lambdas,
        returned_in_nested_lambdas,
        returned_in_guards,
        returned_in_conditions,
        given_in_lambdas,
    ];
    assert!(counts.iter().all(|&count| count >= LEAST), "{seen:#?}");
}
