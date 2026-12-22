//! Types that do not follow from what a node is: each program stands beside
//! one that differs only there and is accepted.

use super::loosened::counted;
use super::refused::{World, arg, at, call, finished, int, nothing, refused};
use super::typed::arithmetic;
use super::*;
use crate::ty::{
    Column, ColumnKind, Condition, Contents, DeclKind, DefId, Field, Invariant, Name, Number,
    RecordDecl, ResultType, Signature, TableDecl, TableKey, Ty, TyKind, TypeRef, Types,
};
use ryo_base::{SourceDb, Span, Symbol, TextRange};
use std::collections::BTreeSet;

/// What the programs are made with.
pub(super) struct Pen<'a> {
    pub(super) w: &'a mut World,
    pub(super) b: &'a mut BodyBuilder,
    /// Whether this is the program to refuse.
    pub(super) wrong: bool,
    pub(super) span: Span,
    /// Statements before the one that has the node.
    before: Vec<StmtId>,
}

impl Pen<'_> {
    /// One of the two, by the program.
    pub(super) fn or<T>(&self, right: T, wrong: T) -> T {
        if self.wrong { wrong } else { right }
    }

    pub(super) fn x(&mut self, ty: Ty, kind: ExprKind) -> ExprId {
        self.b.expr(ty, self.span, kind)
    }

    pub(super) fn int(&mut self) -> ExprId {
        int(self.b, self.span)
    }

    pub(super) fn literal(&mut self, kind: LiteralKind, text: &str, ty: Ty) -> ExprId {
        let literal = Literal {
            kind,
            text: text.into(),
            value: None,
        };
        self.x(ty, ExprKind::Literal(literal))
    }

    pub(super) fn str(&mut self) -> ExprId {
        self.literal(LiteralKind::Str, "a", Ty::STR)
    }

    pub(super) fn yes(&mut self) -> ExprId {
        self.literal(LiteralKind::True, "true", Ty::BOOL)
    }

    pub(super) fn null(&mut self) -> ExprId {
        self.literal(LiteralKind::Null, "null", Ty::NULL)
    }

    /// An `int` or, in the wrong program, a `str`.
    pub(super) fn int_or_str(&mut self) -> ExprId {
        if self.wrong { self.str() } else { self.int() }
    }

    /// A value of any type: a `var` that has it.
    pub(super) fn of(&mut self, name: &str, ty: Ty) -> ExprId {
        let local = self.var(name, ty);
        self.x(ty, ExprKind::Local(local))
    }

    /// The same, held by a `let`: a stable path (§5.12).
    pub(super) fn held(&mut self, name: &str, ty: Ty) -> ExprId {
        let name = self.w.name(name);
        let local = self.b.local(name, ty, self.span, LocalOrigin::Let);
        let pat = self.pat(ty, PatKind::Bind(local));
        let value = self.x(Ty::ERROR, ExprKind::Error(Vec::new()));
        let kind = StmtKind::Let {
            pat,
            ty: None,
            value,
        };
        let stmt = self.b.stmt(self.span, kind);
        self.before.push(stmt);
        self.x(ty, ExprKind::Local(local))
    }

    /// What a `let` at the top of the module holds.
    fn top(&mut self, name: &str, ty: Ty) -> ExprId {
        let def = self.w.define(name);
        let decl = LetDecl {
            written: None,
            ty: Some(ty),
            order: None,
        };
        self.w.p.set_kind(def, DefKind::Let(decl));
        let mut b = BodyBuilder::new(BodyOwner::Def(def), BodyKind::Let, self.span);
        let value = b.expr(Ty::ERROR, self.span, ExprKind::Error(Vec::new()));
        let body = b.finish(value, ty, self.w.p.types()).unwrap();
        self.w.p.body(body);
        self.x(ty, ExprKind::Name(NameRef::Let(def)))
    }

    /// The start of a path; in the wrong program a `var`, which starts none.
    fn start(&mut self, name: &str, ty: Ty) -> ExprId {
        if self.wrong {
            self.of(name, ty)
        } else {
            self.held(name, ty)
        }
    }

    /// `value`, whose test for `null` is said to have succeeded.
    fn narrowed(&mut self, value: ExprId) -> ExprId {
        let some = self.b.exprs()[value].ty;
        let some = self.w.p.types().without_null(some);
        self.x(some, ExprKind::Narrow(value))
    }

    pub(super) fn var(&mut self, name: &str, ty: Ty) -> LocalId {
        let name = self.w.name(name);
        let local = self.b.local(name, ty, self.span, LocalOrigin::Var);
        let value = self.x(Ty::ERROR, ExprKind::Error(Vec::new()));
        let kind = StmtKind::Var {
            local,
            ty: None,
            value,
        };
        let stmt = self.b.stmt(self.span, kind);
        self.before.push(stmt);
        local
    }

    pub(super) fn nullable(&mut self, ty: Ty) -> Ty {
        self.w.p.types_mut().nullable(ty)
    }

    pub(super) fn list(&mut self, ty: Ty) -> Ty {
        self.w.p.types_mut().list(ty)
    }

    pub(super) fn name(&mut self, name: &str) -> Symbol {
        self.w.name(name)
    }

    /// `int(low..9)`.
    pub(super) fn refined(&mut self, low: i64) -> Ty {
        let range = Condition::Range {
            low: Some(Number::Int(low)),
            high: Some(Number::Int(9)),
            inclusive: true,
        };
        self.w.p.types_mut().refined(Ty::INT, &[range])
    }

    /// `{ x: ty }`, or `{ x?: ty }`.
    pub(super) fn record(&mut self, ty: Ty, optional: bool) -> Ty {
        let x = self.name("x");
        let make = if optional {
            crate::ty::Field::optional
        } else {
            crate::ty::Field::required
        };
        self.w.p.types_mut().record(&[make(x, ty)])
    }

    /// `value` as an `int(low..9)`, checked at run time.
    pub(super) fn checked(&mut self, value: ExprId, low: i64) -> ExprId {
        let refined = self.refined(low);
        self.convert(refined, value, Conversion::Refine { proved: false })
    }

    /// `value in values`.
    pub(super) fn within(&mut self, value: ExprId, values: ExprId) -> ExprId {
        let within = Within::Values(values);
        self.x(Ty::BOOL, ExprKind::In { value, within })
    }

    /// A numeric literal, or `-` before one, that is a `decimal`; in the wrong
    /// program it is an `int` that is converted to one.
    pub(super) fn widened(&mut self, text: &str, negative: bool) -> ExprId {
        let ty = self.or(Ty::DECIMAL, Ty::INT);
        let mut value = self.literal(LiteralKind::Int, text, ty);
        if negative {
            let (op, operand) = (UnaryOp::Neg, value);
            value = self.x(ty, ExprKind::Unary { op, operand });
        }
        if self.wrong {
            value = self.convert(Ty::DECIMAL, value, Conversion::IntToDecimal);
        }
        value
    }

    /// `value in low..high`.
    pub(super) fn between(&mut self, value: ExprId, low: ExprId, high: ExprId) -> ExprId {
        let within = Within::Range(Range {
            low,
            high,
            inclusive: true,
        });
        self.x(Ty::BOOL, ExprKind::In { value, within })
    }

    /// The values of the branches of a construct that is needed as an `int?`,
    /// and the type that it has: each is converted, and in the wrong program
    /// none.
    pub(super) fn inside<const N: usize>(&mut self, values: [ExprId; N]) -> ([ExprId; N], Ty) {
        if self.wrong {
            return (values, Ty::INT);
        }
        let ty = self.nullable(Ty::INT);
        (
            values.map(|value| self.convert(ty, value, Conversion::Nullable)),
            ty,
        )
    }

    /// The construct with the values from [`inside`](Pen::inside), which only
    /// the wrong program converts.
    pub(super) fn outside(&mut self, whole: ExprId) -> ExprId {
        if !self.wrong {
            return whole;
        }
        let ty = self.nullable(Ty::INT);
        self.convert(ty, whole, Conversion::Nullable)
    }

    /// The key of a row of `table`.
    pub(super) fn key(&mut self, table: DefId) -> Ty {
        let types = self.w.p.types_mut();
        let row = types.declared(table, &[]);
        types.id(row)
    }

    /// `name.<the steps> op= value` for a `var` that is a `root`.
    pub(super) fn assign(
        &mut self,
        root: Ty,
        steps: Vec<(StepKind, Ty)>,
        op: Option<BinaryOp>,
        value: ExprId,
    ) -> ExprId {
        let local = self.var("a", root);
        let mut place = place(self, local, root);
        let span = self.span;
        let steps = steps.into_iter();
        place.steps = steps
            .map(|(kind, ty)| PlaceStep { kind, ty, span })
            .collect();
        self.stmt(StmtKind::Assign { place, op, value })
    }

    /// A row of the table `T`, and what `subject.name` leads to.
    pub(super) fn row(&mut self) -> ExprId {
        let table = self.w.table;
        let row = self.w.p.types_mut().declared(table, &[]);
        self.of("row", row)
    }

    pub(super) fn relation(
        &mut self,
        subject: ExprId,
        name: &str,
        to: DefId,
        maybe: bool,
    ) -> ExprId {
        let row = self.w.p.types_mut().declared(to, &[]);
        let ty = if maybe { self.nullable(row) } else { row };
        let name = self.name(name);
        self.x(ty, ExprKind::Relation { subject, name })
    }

    pub(super) fn field(&mut self, subject: ExprId, name: &str, ty: Ty) -> ExprId {
        let name = self.name(name);
        self.x(ty, ExprKind::Field { subject, name })
    }

    pub(super) fn compare(&mut self, op: BinaryOp, left: ExprId, right: ExprId) -> ExprId {
        self.x(Ty::BOOL, ExprKind::Binary { op, left, right })
    }

    pub(super) fn block(&mut self, ty: Ty, stmts: Vec<StmtId>, value: Option<ExprId>) -> ExprId {
        self.x(ty, ExprKind::Block(Block { stmts, value }))
    }

    pub(super) fn convert(&mut self, ty: Ty, operand: ExprId, conversion: Conversion) -> ExprId {
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        self.x(ty, kind)
    }

    pub(super) fn pat(&mut self, ty: Ty, kind: PatKind) -> PatId {
        self.b.pat(ty, self.span, kind)
    }

    /// `value is pat`.
    pub(super) fn is(&mut self, value: ExprId, pat: PatId) -> ExprId {
        self.x(Ty::BOOL, ExprKind::Is { value, pat })
    }

    pub(super) fn catch(&mut self, pat: PatId) -> ExprId {
        let operand = self.int();
        let body = self.int();
        let arm = Arm {
            pat,
            guard: None,
            body,
            span: self.span,
        };
        let handler = Handler::Arms(vec![arm]);
        self.x(Ty::INT, ExprKind::Catch { operand, handler })
    }

    pub(super) fn field_pat(&mut self, name: &str, ty: Ty) -> FieldPat {
        let symbol = self.name(name);
        let local = self.b.local(symbol, ty, self.span, LocalOrigin::Pattern);
        let pat = self.pat(ty, PatKind::Bind(local));
        FieldPat {
            name: crate::ty::Name {
                symbol,
                span: self.span,
            },
            pat,
        }
    }

    pub(super) fn stmt(&mut self, kind: StmtKind) -> ExprId {
        let stmt = self.b.stmt(self.span, kind);
        self.block(Ty::VOID, vec![stmt], None)
    }
}

type Case = (&'static str, fn(&mut Pen<'_>) -> ExprId);

/// Whether it is the error that a program is to be refused for.
type Wanted = fn(&HirError) -> bool;

/// Programs that hold one expression each.
const EXPRESSIONS: &[Case] = &[
    ("a literal", |p| {
        let ty = p.or(Ty::DECIMAL, Ty::STR);
        p.literal(LiteralKind::Int, "1", ty)
    }),
    ("a template", |p| {
        let template = Template {
            kind: TemplateKind::Str,
            parts: Vec::new(),
        };
        let ty = p.or(Ty::STR, Ty::INT);
        p.x(ty, ExprKind::Template(template))
    }),
    ("a negation", |p| {
        let operand = if p.wrong { p.yes() } else { p.int() };
        let ty = p.or(Ty::INT, Ty::BOOL);
        let op = UnaryOp::Neg;
        p.x(ty, ExprKind::Unary { op, operand })
    }),
    ("a sum", |p| {
        let (left, right) = (p.int(), p.int());
        let ty = p.or(Ty::INT, Ty::DECIMAL);
        let op = BinaryOp::Add;
        p.x(ty, ExprKind::Binary { op, left, right })
    }),
    ("something an error was reported for", |p| {
        let ty = p.or(Ty::ERROR, Ty::INT);
        p.x(ty, ExprKind::Error(Vec::new()))
    }),
    ("a construct of markup", |p| {
        let name = crate::ty::Name {
            symbol: p.name("Deferred"),
            span: p.span,
        };
        let kind = ExprKind::Operation {
            subject: Subject::Markup,
            name,
            args: Vec::new(),
            it: None,
        };
        let ty = p.or(Ty::HTML, Ty::STR);
        p.x(ty, kind)
    }),
    ("the error of a catch", |p| {
        let (operand, body, name) = (p.int(), p.int(), p.name("e"));
        let any = p.w.any_error;
        let any = p.w.p.types_mut().declared(any, &[]);
        let ty = p.or(any, Ty::STR);
        let error = Some(p.b.local(name, ty, p.span, LocalOrigin::Catch));
        let handler = Handler::All { error, body };
        p.x(Ty::INT, ExprKind::Catch { operand, handler })
    }),
    ("a refined number on the left of a sum", |p| {
        let refined = p.refined(1);
        let (mut left, right) = (p.of("a", refined), p.int());
        if !p.wrong {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
        }
        let op = BinaryOp::Add;
        p.x(Ty::INT, ExprKind::Binary { op, left, right })
    }),
    ("a refined number on the right of a sum", |p| {
        let refined = p.refined(1);
        let (left, mut right) = (p.int(), p.of("a", refined));
        if !p.wrong {
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        let op = BinaryOp::Add;
        p.x(Ty::INT, ExprKind::Binary { op, left, right })
    }),
    ("a spread of what has no fields", |p| {
        let (ty, none) = (p.record(Ty::INT, false), p.w.p.types_mut().record(&[]));
        let from = p.or(none, Ty::INT);
        let name = crate::ty::Name {
            symbol: p.name("x"),
            span: p.span,
        };
        let value = p.int();
        let entries = vec![
            RecordEntry::Spread(p.of("a", from)),
            RecordEntry::Field { name, value },
        ];
        let defaults = Vec::new();
        p.x(ty, ExprKind::Record { entries, defaults })
    }),
    ("the branch of an if without else", |p| {
        let nullable = p.nullable(Ty::INT);
        let (cond, mut then) = (p.yes(), p.int());
        if !p.wrong {
            then = p.convert(nullable, then, Conversion::Nullable);
        }
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: None,
        };
        p.x(nullable, kind)
    }),
    ("an if that never ends", |p| {
        let cond = p.yes();
        let mut leave = || {
            let value = p.int();
            let stmt = p.b.stmt(p.span, StmtKind::Return(Some(value)));
            p.block(Ty::NEVER, vec![stmt], None)
        };
        let (then, otherwise) = (leave(), Some(leave()));
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        let ty = p.or(Ty::NEVER, Ty::INT);
        p.x(ty, kind)
    }),
    ("a function as a value", |p| {
        let (def, param) = (p.w.function, p.or(Ty::INT, Ty::STR));
        let ty = p.w.p.types_mut().function(&[param, Ty::INT], Ty::INT);
        let type_args = vec![Ty::INT];
        p.w.instance(Ty::INT);
        p.x(ty, ExprKind::Name(NameRef::Function { def, type_args }))
    }),
    ("the place of an updating call", |p| {
        let element = p.or(Ty::INT, Ty::STR);
        let list = p.list(element);
        let local = p.var("a", list);
        let place = place(p, local, list);
        let args = vec![arg(1, p.int())];
        let callee = p.w.library(p.w.push, vec![Ty::INT], Vec::new());
        let ExprKind::Call(call) = call(callee, args, Vec::new()) else {
            unreachable!()
        };
        p.x(Ty::VOID, ExprKind::Update { place, call })
    }),
    ("a map", |p| {
        let ty = p.w.p.types_mut().map(Ty::STR, Ty::INT);
        let entry = (p.str(), p.int_or_str());
        p.x(ty, ExprKind::Map(vec![entry]))
    }),
    ("a key of a map", |p| {
        let ty = p.w.p.types_mut().map(Ty::STR, Ty::INT);
        let key = if p.wrong { p.int() } else { p.str() };
        let entry = (key, p.int());
        p.x(ty, ExprKind::Map(vec![entry]))
    }),
    ("a field behind a relation that may lead nowhere", |p| {
        let row = p.row();
        let above = p.relation(row, "up", p.w.table, true);
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        p.field(above, "x", ty)
    }),
    ("a refined value beside its base", |p| {
        let refined = p.refined(1);
        let (mut left, right) = (p.of("a", refined), p.of("b", Ty::INT));
        if !p.wrong {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("two values of one refined type", |p| {
        let refined = p.refined(1);
        let (mut left, mut right) = (p.of("a", refined), p.of("b", refined));
        if p.wrong {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("two values of two refined types", |p| {
        let (one, two) = (p.refined(1), p.refined(2));
        let (mut left, mut right) = (p.of("a", one), p.of("b", two));
        if !p.wrong {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a value beside one that may be null", |p| {
        let nullable = p.nullable(Ty::INT);
        let (left, mut right) = (p.of("a", nullable), p.of("b", Ty::INT));
        if !p.wrong {
            right = p.convert(nullable, right, Conversion::Nullable);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("the literal null beside such a one", |p| {
        let nullable = p.nullable(Ty::INT);
        let (left, mut right) = (p.of("a", nullable), p.null());
        if p.wrong {
            right = p.convert(nullable, right, Conversion::Nullable);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a value that is checked beside a refined one", |p| {
        // The refined value becomes the base, and the other is not checked.
        let refined = p.refined(1);
        let (mut left, mut right) = (p.of("a", Ty::INT), p.of("b", refined));
        if p.wrong {
            left = p.checked(left, 1);
        } else {
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("the same on the right, and in an order", |p| {
        let refined = p.refined(1);
        let (mut left, mut right) = (p.of("a", refined), p.of("b", Ty::INT));
        if p.wrong {
            right = p.checked(right, 1);
        } else {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("a literal that is checked beside a refined value", |p| {
        let refined = p.refined(1);
        let (mut left, mut right) = (p.int(), p.of("b", refined));
        if p.wrong {
            left = p.convert(refined, left, Conversion::Refine { proved: true });
        } else {
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("one of two refinements that becomes the other", |p| {
        let (one, two) = (p.refined(1), p.refined(2));
        let (mut left, mut right) = (p.of("a", one), p.of("b", two));
        if p.wrong {
            left = p.checked(left, 2);
        } else {
            left = p.convert(Ty::INT, left, Conversion::Unrefine);
            right = p.convert(Ty::INT, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("two values that nothing makes decimals", |p| {
        let (mut left, mut right) = (p.of("a", Ty::INT), p.of("b", Ty::INT));
        if p.wrong {
            left = p.convert(Ty::DECIMAL, left, Conversion::IntToDecimal);
            right = p.convert(Ty::DECIMAL, right, Conversion::IntToDecimal);
        }
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("a sum that nothing makes a decimal", |p| {
        let (mut left, mut right) = (p.of("a", Ty::INT), p.of("b", Ty::INT));
        let mut ty = Ty::INT;
        if p.wrong {
            ty = Ty::DECIMAL;
            left = p.convert(ty, left, Conversion::IntToDecimal);
            right = p.convert(ty, right, Conversion::IntToDecimal);
        }
        let op = BinaryOp::Add;
        p.x(ty, ExprKind::Binary { op, left, right })
    }),
    ("a literal beside a decimal", |p| {
        // The other operand's type is what it is read as (§5.10(2)).
        let left = p.of("a", Ty::DECIMAL);
        let right = if p.wrong {
            let value = p.int();
            p.convert(Ty::DECIMAL, value, Conversion::IntToDecimal)
        } else {
            p.literal(LiteralKind::Int, "1", Ty::DECIMAL)
        };
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a negative literal beside a decimal", |p| {
        let left = p.of("a", Ty::DECIMAL);
        let ty = p.or(Ty::DECIMAL, Ty::INT);
        let operand = p.literal(LiteralKind::Int, "1", ty);
        let op = UnaryOp::Neg;
        let mut right = p.x(ty, ExprKind::Unary { op, operand });
        if p.wrong {
            right = p.convert(Ty::DECIMAL, right, Conversion::IntToDecimal);
        }
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("two literals", |p| {
        // Neither is read as what the other one is, so the `int` is converted.
        let mut left = p.int();
        if !p.wrong {
            left = p.convert(Ty::DECIMAL, left, Conversion::IntToDecimal);
        }
        let right = p.literal(LiteralKind::Decimal, "1.5", Ty::DECIMAL);
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("two rows", |p| {
        // They are compared by what they hold (§6.3(5)).
        let key = p.key(p.w.table);
        let [left, right] = [p.row(), p.row()].map(|row| {
            if p.wrong {
                p.convert(key, row, Conversion::RowToId)
            } else {
                row
            }
        });
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a row in an order", |p| {
        // Only `==` and `!=` take a row beside a key (§6.3(3)).
        let key = p.key(p.w.table);
        let left = if p.wrong {
            let row = p.row();
            p.convert(key, row, Conversion::RowToId)
        } else {
            p.of("a", key)
        };
        let right = p.of("b", key);
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("a sum of refined values", |p| {
        // Both lose the refinement, although they have the same one (§6.10).
        let refined = p.refined(1);
        let [left, right] = ["a", "b"].map(|name| {
            let value = p.of(name, refined);
            if p.wrong {
                value
            } else {
                p.convert(Ty::INT, value, Conversion::Unrefine)
            }
        });
        let op = BinaryOp::Add;
        p.x(Ty::INT, ExprKind::Binary { op, left, right })
    }),
    ("lists that are loosened for nothing", |p| {
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let list = p.list(refined);
        let [left, right] = ["a", "b"].map(|name| {
            let value = p.of(name, list);
            if p.wrong {
                p.convert(ints, value, Conversion::Unrefine)
            } else {
                value
            }
        });
        let op = BinaryOp::Add;
        let ty = p.or(list, ints);
        p.x(ty, ExprKind::Binary { op, left, right })
    }),
    ("a list beside one as long of looser elements", |p| {
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let (from, to) = (counted(p, refined, 5), counted(p, Ty::INT, 5));
        let (mut left, mut right) = (p.of("a", from), p.of("b", to));
        left = p.convert(p.or(to, ints), left, Conversion::Unrefine);
        if p.wrong {
            right = p.convert(ints, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("what two lists have in common", |p| {
        // Each loses what the other one lacks, and no more.
        let (to, ints) = (counted(p, Ty::INT, 5), p.list(Ty::INT));
        let to = p.or(to, ints);
        let [left, right] = [("a", 1), ("b", 2)].map(|(name, low)| {
            let refined = p.refined(low);
            let from = counted(p, refined, 5);
            let value = p.of(name, from);
            p.convert(to, value, Conversion::Unrefine)
        });
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("what a list that is added has in common", |p| {
        // Its own condition goes in any case, but not that of its elements.
        let refined = p.refined(1);
        let from = counted(p, refined, 5);
        let to = p.list(p.or(refined, Ty::INT));
        let [left, right] = ["a", "b"].map(|name| {
            let value = p.of(name, from);
            p.convert(to, value, Conversion::Unrefine)
        });
        let op = BinaryOp::Add;
        p.x(to, ExprKind::Binary { op, left, right })
    }),
    ("what a value for null has in common", |p| {
        let (one, two) = (p.refined(1), p.refined(2));
        let (x, y) = (p.name("x"), p.name("y"));
        let shared = p.or(one, Ty::INT);
        let types = p.w.p.types_mut();
        let [left, right, to] = [(one, one), (two, one), (Ty::INT, shared)]
            .map(|(a, b)| types.record(&[Field::required(x, a), Field::required(y, b)]));
        let [maybe, some] = [left, to].map(|ty| p.nullable(ty));
        let (left, right) = (p.of("a", maybe), p.of("b", right));
        let left = p.convert(some, left, Conversion::Unrefine);
        let right = p.convert(to, right, Conversion::Unrefine);
        let op = LogicOp::Coalesce;
        p.x(to, ExprKind::Logic { op, left, right })
    }),
    ("a refined int beside a refined decimal", |p| {
        // They have no condition in common, whatever their bounds are.
        let int = p.refined(1);
        let one = Number::Decimal(1_000_000_000_000_000_000);
        let some = Condition::Range {
            low: Some(one),
            high: None,
            inclusive: true,
        };
        let decimal = p.w.p.types_mut().refined(Ty::DECIMAL, &[some]);
        let (left, mut right) = (p.of("a", int), p.of("b", decimal));
        let left = p.convert(Ty::INT, left, Conversion::Unrefine);
        let left = p.convert(Ty::DECIMAL, left, Conversion::IntToDecimal);
        if !p.wrong {
            right = p.convert(Ty::DECIMAL, right, Conversion::Unrefine);
        }
        p.compare(BinaryOp::Lt, left, right)
    }),
    ("three values of which two are refined alike", |p| {
        // The third one asks it of both.
        let refined = p.refined(1);
        let [mut value, mut low] = ["a", "b"].map(|name| p.of(name, refined));
        let high = p.of("c", Ty::INT);
        value = p.convert(Ty::INT, value, Conversion::Unrefine);
        if !p.wrong {
            low = p.convert(Ty::INT, low, Conversion::Unrefine);
        }
        p.between(value, low, high)
    }),
    (
        "the common part of two values beside what is never there",
        |p| {
            let (to, ints) = (counted(p, Ty::INT, 5), p.list(Ty::INT));
            let to = p.or(to, ints);
            let [value, high] = [("a", 1), ("b", 2)].map(|(name, low)| {
                let refined = p.refined(low);
                let from = counted(p, refined, 5);
                let value = p.of(name, from);
                p.convert(to, value, Conversion::Unrefine)
            });
            let thrown = p.x(Ty::ERROR, ExprKind::Error(Vec::new()));
            let low = p.x(Ty::NEVER, ExprKind::Throw(thrown));
            p.between(value, low, high)
        },
    ),
    ("a list beside what an error was reported for", |p| {
        // Nobody knows what that one has.
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let list = p.list(refined);
        let left = p.of("a", list);
        let left = p.convert(ints, left, Conversion::Unrefine);
        let right = p.of("b", p.or(Ty::ERROR, list));
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a value that no null stands beside", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        let (mut left, right) = (p.of("a", ty), p.null());
        if p.wrong {
            left = p.convert(nullable, left, Conversion::Nullable);
        }
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a value that is checked before it is looked for", |p| {
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let list = p.list(refined);
        let (mut value, mut values) = (p.of("a", Ty::INT), p.of("b", list));
        if p.wrong {
            value = p.checked(value, 1);
        } else {
            values = p.convert(ints, values, Conversion::Unrefine);
        }
        p.within(value, values)
    }),
    ("a list that is loosened for nothing", |p| {
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let list = p.list(refined);
        let (mut value, mut values) = (p.of("a", refined), p.of("b", list));
        if p.wrong {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
            values = p.convert(ints, values, Conversion::Unrefine);
        }
        p.within(value, values)
    }),
    ("a list that stays as long as it is looked through", |p| {
        let (refined, ints) = (p.refined(1), p.list(Ty::INT));
        let (from, to) = (counted(p, refined, 5), counted(p, Ty::INT, 5));
        let (value, values) = (p.of("a", Ty::INT), p.of("b", from));
        let values = p.convert(p.or(to, ints), values, Conversion::Unrefine);
        p.within(value, values)
    }),
    ("a map that is looked through for a key", |p| {
        // Nobody asks for what the values are.
        let refined = p.refined(1);
        let held = p.or(refined, Ty::INT);
        let types = p.w.p.types_mut();
        let (from, to) = (types.map(refined, refined), types.map(Ty::INT, held));
        let (value, values) = (p.of("a", Ty::INT), p.of("b", from));
        let values = p.convert(to, values, Conversion::Unrefine);
        p.within(value, values)
    }),
    ("the elements that something else is looked for in", |p| {
        // Beside `y`, which the value has as well, `x` is what it lacks.
        let (one, two) = (p.refined(1), p.refined(2));
        let (x, y) = (p.name("x"), p.name("y"));
        let shared = p.or(one, Ty::INT);
        let types = p.w.p.types_mut();
        let [value, element, to] = [(one, one), (two, one), (Ty::INT, shared)]
            .map(|(a, b)| types.record(&[Field::required(x, a), Field::required(y, b)]));
        let (from, looser) = (types.list(element), types.list(to));
        let (value, values) = (p.of("a", value), p.of("b", from));
        let value = p.convert(to, value, Conversion::Unrefine);
        let values = p.convert(looser, values, Conversion::Unrefine);
        p.within(value, values)
    }),
    ("the ends of a range that are checked", |p| {
        let refined = p.refined(1);
        let mut value = p.of("a", refined);
        let (mut low, mut high) = (p.int(), p.int());
        if p.wrong {
            let proved = Conversion::Refine { proved: true };
            low = p.convert(refined, low, proved.clone());
            high = p.convert(refined, high, proved);
        } else {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
        }
        let range = Range {
            low,
            high,
            inclusive: true,
        };
        let within = Within::Range(range);
        p.x(Ty::BOOL, ExprKind::In { value, within })
    }),
    ("a value that may be null in a range", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(Ty::INT, nullable);
        let [value, low, high] = ["a", "b", "c"].map(|name| p.of(name, ty));
        let range = Range {
            low,
            high,
            inclusive: true,
        };
        let within = Within::Range(range);
        p.x(Ty::BOOL, ExprKind::In { value, within })
    }),
    ("the literal null in a list that is loosened", |p| {
        let refined = p.refined(1);
        let (some, looser) = (p.nullable(refined), p.nullable(Ty::INT));
        let (list, looser) = (p.list(some), p.list(looser));
        let (value, mut values) = (p.null(), p.of("a", list));
        if p.wrong {
            values = p.convert(looser, values, Conversion::Unrefine);
        }
        p.within(value, values)
    }),
    ("a list that is loosened with what is looked for", |p| {
        // The value loses a refinement that the elements lack. They keep
        // theirs, which it has as well.
        let (x, y, refined) = (p.name("x"), p.name("y"), p.refined(1));
        let types = p.w.p.types_mut();
        let [value, element, loose] = [(refined, refined), (refined, Ty::INT), (Ty::INT, Ty::INT)]
            .map(|(a, b)| types.record(&[Field::required(x, a), Field::required(y, b)]));
        let (list, looser) = (types.list(element), types.list(loose));
        let (mut value, mut values) = (p.of("a", value), p.of("b", list));
        value = p.convert(p.or(element, loose), value, Conversion::Unrefine);
        if p.wrong {
            values = p.convert(looser, values, Conversion::Unrefine);
        }
        p.within(value, values)
    }),
    (
        "a list that is checked before something is looked for",
        |p| {
            let list = p.list(Ty::INT);
            let range = Condition::Range {
                low: Some(Number::Int(1)),
                high: Some(Number::Int(9)),
                inclusive: true,
            };
            let short = p.w.p.types_mut().refined(list, &[range]);
            let (value, mut values) = (p.of("a", Ty::INT), p.of("b", list));
            if p.wrong {
                values = p.convert(short, values, Conversion::Refine { proved: false });
            }
            p.within(value, values)
        },
    ),
    ("a value among some that may be null", |p| {
        let nullable = p.nullable(Ty::INT);
        let list = p.list(nullable);
        let (mut value, values) = (p.of("a", Ty::INT), p.of("b", list));
        if !p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        p.within(value, values)
    }),
    ("the literal null in a list", |p| {
        let nullable = p.nullable(Ty::INT);
        let list = p.list(nullable);
        let (mut value, values) = (p.null(), p.of("a", list));
        if p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        p.within(value, values)
    }),
    ("the literal null where there is none", |p| {
        let nullable = p.nullable(Ty::INT);
        let list = p.list(p.or(nullable, Ty::INT));
        let (value, values) = (p.null(), p.of("a", list));
        p.within(value, values)
    }),
    ("a value that may be null among some that may not", |p| {
        // No node can stand around an element.
        let looked = p.nullable(p.or(Ty::INT, Ty::STR));
        let list = p.list(Ty::INT);
        let (value, values) = (p.of("a", looked), p.of("b", list));
        p.within(value, values)
    }),
    ("a decimal among ints", |p| {
        let list = p.list(Ty::INT);
        let looked = p.or(Ty::DECIMAL, Ty::FLOAT);
        let (value, values) = (p.of("a", looked), p.of("b", list));
        p.within(value, values)
    }),
    ("a key among rows", |p| {
        let (table, owner) = (p.w.table, p.w.owner);
        let looked = p.key(p.or(table, owner));
        let row = p.w.p.types_mut().declared(table, &[]);
        let list = p.list(row);
        let (value, values) = (p.of("a", looked), p.of("b", list));
        p.within(value, values)
    }),
    ("a row among keys", |p| {
        let key = p.key(p.w.table);
        let list = p.list(key);
        let mut value = p.row();
        if !p.wrong {
            value = p.convert(key, value, Conversion::RowToId);
        }
        let values = p.of("a", list);
        p.within(value, values)
    }),
    ("another value for null that may be null for nothing", |p| {
        let nullable = p.nullable(Ty::INT);
        let (left, mut right) = (p.of("a", nullable), p.of("b", Ty::INT));
        if p.wrong {
            right = p.convert(nullable, right, Conversion::Nullable);
        }
        let ty = p.or(Ty::INT, nullable);
        let op = LogicOp::Coalesce;
        p.x(ty, ExprKind::Logic { op, left, right })
    }),
    ("another value for null that is checked", |p| {
        let (refined, ints) = (p.refined(1), p.nullable(Ty::INT));
        let nullable = p.nullable(refined);
        let (mut left, mut right) = (p.of("a", nullable), p.of("b", Ty::INT));
        if p.wrong {
            right = p.checked(right, 1);
        } else {
            left = p.convert(ints, left, Conversion::Unrefine);
        }
        let ty = p.or(Ty::INT, refined);
        let op = LogicOp::Coalesce;
        p.x(ty, ExprKind::Logic { op, left, right })
    }),
    ("a refined value in a list", |p| {
        let (refined, list) = (p.refined(1), p.list(Ty::INT));
        let mut value = p.of("a", refined);
        if !p.wrong {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
        }
        let within = Within::Values(p.of("b", list));
        p.x(Ty::BOOL, ExprKind::In { value, within })
    }),
    ("a spread record", |p| {
        let (ty, from) = (p.record(Ty::INT, false), p.or(Ty::INT, Ty::STR));
        let from = p.record(from, false);
        let entries = vec![RecordEntry::Spread(p.of("a", from))];
        let defaults = Vec::new();
        p.x(ty, ExprKind::Record { entries, defaults })
    }),
    ("a spread type in a projection", |p| {
        let (ty, from) = (p.record(Ty::INT, false), p.or(Ty::INT, Ty::STR));
        let (from, name) = (p.record(from, false), p.name("it"));
        let subject = p.of("a", from);
        let it =
            p.b.local(name, from, p.span, LocalOrigin::It(ItRole::Subject));
        let span = p.span;
        let entries = vec![ProjectEntry::Spread(TypeRef { ty, span })];
        let kind = ExprKind::Project {
            subject,
            it,
            entries,
        };
        p.x(ty, kind)
    }),
    ("a conversion that is written", |p| {
        let args = vec![arg(0, p.int())];
        let ty = p.or(Ty::STR, Ty::HTML);
        p.x(ty, call(Callee::Convert, args, Vec::new()))
    }),
    ("what is converted to a decimal", |p| {
        let args = vec![arg(0, p.int_or_str())];
        p.x(Ty::DECIMAL, call(Callee::Convert, args, Vec::new()))
    }),
    ("a sum of two types", |p| {
        // An `int` beside a `decimal` is converted.
        let left = p.of("a", Ty::DECIMAL);
        let mut right = p.of("b", Ty::INT);
        if !p.wrong {
            right = p.convert(Ty::DECIMAL, right, Conversion::IntToDecimal);
        }
        let op = BinaryOp::Add;
        p.x(Ty::DECIMAL, ExprKind::Binary { op, left, right })
    }),
    ("a quotient", |p| {
        let (left, right) = (p.int(), p.int());
        let ty = p.or(Ty::DECIMAL, Ty::INT);
        let op = BinaryOp::Div;
        p.x(ty, ExprKind::Binary { op, left, right })
    }),
    ("a comparison", |p| {
        let (left, right) = (p.int(), p.int_or_str());
        let op = BinaryOp::Eq;
        p.x(Ty::BOOL, ExprKind::Binary { op, left, right })
    }),
    ("a comparison with null", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        let (left, right) = (p.of("a", ty), p.null());
        let op = BinaryOp::Ne;
        p.x(Ty::BOOL, ExprKind::Binary { op, left, right })
    }),
    ("an order", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(Ty::INT, nullable);
        let (left, right) = (p.of("a", ty), p.int());
        let op = BinaryOp::Lt;
        p.x(Ty::BOOL, ExprKind::Binary { op, left, right })
    }),
    ("a conjunction", |p| {
        let left = p.yes();
        let right = if p.wrong { p.int() } else { p.yes() };
        let op = LogicOp::And;
        p.x(Ty::BOOL, ExprKind::Logic { op, left, right })
    }),
    ("a value for null", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        let (left, right) = (p.of("a", ty), p.int());
        let op = LogicOp::Coalesce;
        p.x(Ty::INT, ExprKind::Logic { op, left, right })
    }),
    ("an element of a list", |p| {
        let list = p.list(Ty::INT);
        let (value, values) = (p.int_or_str(), p.of("a", list));
        let within = Within::Values(values);
        p.x(Ty::BOOL, ExprKind::In { value, within })
    }),
    ("an index", |p| {
        let list = p.list(Ty::STR);
        let (subject, index) = (p.of("a", list), p.int_or_str());
        let at = At::One(index);
        p.x(Ty::STR, ExprKind::Index { subject, at })
    }),
    ("a value in a map", |p| {
        let map = p.w.p.types_mut().map(Ty::STR, Ty::INT);
        let nullable = p.nullable(Ty::INT);
        let (subject, key) = (p.of("a", map), p.str());
        let ty = p.or(nullable, Ty::INT);
        let at = At::One(key);
        p.x(ty, ExprKind::Index { subject, at })
    }),
    ("a list", |p| {
        let list = p.list(Ty::INT);
        let items = vec![p.int(), p.int_or_str()];
        p.x(list, ExprKind::List(items))
    }),
    ("a record", |p| {
        let record = p.w.record;
        let ty = p.w.p.types_mut().declared(record, &[]);
        let value = p.int_or_str();
        let name = crate::ty::Name {
            symbol: p.name("x"),
            span: p.span,
        };
        let kind = ExprKind::Record {
            entries: vec![RecordEntry::Field { name, value }],
            defaults: vec![1],
        };
        p.x(ty, kind)
    }),
    ("a call of a job", |p| {
        let args = vec![arg(0, p.int_or_str())];
        let callee = Callee::Job(p.w.job);
        p.x(Ty::VOID, call(callee, args, vec![1]))
    }),
    ("the result of a call", |p| {
        let args = vec![arg(0, p.int())];
        let callee = Callee::Job(p.w.job);
        let ty = p.or(Ty::VOID, Ty::INT);
        p.x(ty, call(callee, args, vec![1]))
    }),
    ("a call of the library", |p| {
        let args = vec![arg(0, p.int_or_str()), arg(1, p.str())];
        let callee = p.w.library(p.w.pick, vec![Ty::INT], vec![(1, Ty::STR)]);
        p.x(Ty::VOID, call(callee, args, Vec::new()))
    }),
    ("a call of a value", |p| {
        let ty = p.w.p.types_mut().function(&[Ty::INT], Ty::STR);
        let function = p.of("f", ty);
        let mut arg = arg(0, p.int_or_str());
        arg.param = ArgParam::Position(0);
        p.x(
            Ty::STR,
            call(Callee::Value(function), vec![arg], Vec::new()),
        )
    }),
    ("a condition", |p| {
        let cond = if p.wrong { p.int() } else { p.yes() };
        let (then, otherwise) = (p.int(), Some(p.int()));
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        p.x(Ty::INT, kind)
    }),
    ("a branch", |p| {
        let (cond, then) = (p.yes(), p.int());
        let otherwise = Some(p.int_or_str());
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        p.x(Ty::INT, kind)
    }),
    ("an if without else", |p| {
        let nullable = p.nullable(Ty::INT);
        let (cond, value) = (p.yes(), p.int());
        let then = p.convert(nullable, value, Conversion::Nullable);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: None,
        };
        let ty = p.or(nullable, Ty::INT);
        p.x(ty, kind)
    }),
    ("a block", |p| {
        let value = p.int();
        let ty = p.or(Ty::INT, Ty::STR);
        p.block(ty, Vec::new(), Some(value))
    }),
    ("a lambda", |p| {
        let value = p.int();
        let lambda = p.b.lambda(Vec::new(), value, Ty::INT, p.span);
        let result = p.or(Ty::INT, Ty::STR);
        let ty = p.w.p.types_mut().function(&[], result);
        p.x(ty, ExprKind::Lambda(lambda))
    }),
    ("the body of a lambda", |p| {
        let value = p.int_or_str();
        let lambda = p.b.lambda(Vec::new(), value, Ty::INT, p.span);
        let ty = p.w.p.types_mut().function(&[], Ty::INT);
        p.x(ty, ExprKind::Lambda(lambda))
    }),
    ("a value that a lambda drops", |p| {
        let mut value = p.int();
        if !p.wrong {
            value = p.convert(Ty::VOID, value, Conversion::Discard);
        }
        let lambda = p.b.lambda(Vec::new(), value, Ty::VOID, p.span);
        let ty = p.w.p.types_mut().function(&[], Ty::VOID);
        p.x(ty, ExprKind::Lambda(lambda))
    }),
    ("what is thrown", |p| {
        let value = p.int();
        let args = vec![arg(0, value)];
        let error = p.w.error;
        let ty = p.w.p.types_mut().declared(error, &[]);
        let thrown = p.x(ty, call(Callee::Error(error), args, Vec::new()));
        let ty = p.or(Ty::NEVER, Ty::INT);
        p.x(ty, ExprKind::Throw(thrown))
    }),
    ("a path that is no longer null", |p| {
        let nullable = p.nullable(Ty::INT);
        let operand = p.held("a", nullable);
        let ty = p.or(Ty::INT, nullable);
        p.x(ty, ExprKind::Narrow(operand))
    }),
    ("a var that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let value = p.start("a", nullable);
        p.narrowed(value)
    }),
    ("a var in place of a let at the top, narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let value = if p.wrong {
            p.of("a", nullable)
        } else {
            p.top("kept", nullable)
        };
        p.narrowed(value)
    }),
    ("what is never null, in place of an error, narrowed", |p| {
        let value = if p.wrong {
            p.held("a", Ty::INT)
        } else {
            p.x(Ty::ERROR, ExprKind::Error(Vec::new()))
        };
        p.narrowed(value)
    }),
    (
        "a field of a var in place of one of an error, narrowed",
        |p| {
            let nullable = p.nullable(Ty::INT);
            let record = p.record(nullable, false);
            let value = if p.wrong {
                p.of("a", record)
            } else {
                p.x(Ty::ERROR, ExprKind::Error(Vec::new()))
            };
            let value = p.field(value, "x", nullable);
            p.narrowed(value)
        },
    ),
    ("a field of a var that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let record = p.record(nullable, false);
        let value = p.start("a", record);
        let value = p.field(value, "x", nullable);
        p.narrowed(value)
    }),
    ("a path with a step of a var that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let inner = p.record(nullable, false);
        let inner = p.nullable(inner);
        let record = p.record(inner, false);
        let value = p.start("a", record);
        let value = p.field(value, "x", inner);
        let value = p.narrowed(value);
        let value = p.field(value, "x", nullable);
        p.narrowed(value)
    }),
    ("a field over a relation of a var that is narrowed", |p| {
        let table = p.w.table;
        let row = p.w.p.types_mut().declared(table, &[]);
        let row = p.start("row", row);
        let above = p.relation(row, "up", table, true);
        let nullable = p.nullable(Ty::INT);
        let x = p.field(above, "x", nullable);
        p.narrowed(x)
    }),
    ("a block that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let value = p.held("a", nullable);
        if p.wrong {
            let block = p.block(nullable, Vec::new(), Some(value));
            return p.narrowed(block);
        }
        let value = p.narrowed(value);
        p.block(Ty::INT, Vec::new(), Some(value))
    }),
    ("an if that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        let (cond, value) = (p.yes(), p.held("a", nullable));
        let (then, otherwise) = if p.wrong {
            (value, p.held("b", nullable))
        } else {
            (p.narrowed(value), p.int())
        };
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: Some(otherwise),
        };
        let whole = p.x(p.or(Ty::INT, nullable), kind);
        if p.wrong { p.narrowed(whole) } else { whole }
    }),
    ("an entry of a map that is narrowed", |p| {
        let nullable = p.nullable(Ty::INT);
        if !p.wrong {
            let value = p.held("a", nullable);
            return p.narrowed(value);
        }
        let map = p.w.p.types_mut().map(Ty::INT, Ty::INT);
        let (subject, key) = (p.held("a", map), p.int());
        let at = At::One(key);
        let entry = p.x(nullable, ExprKind::Index { subject, at });
        p.narrowed(entry)
    }),
    ("a step that null stops", |p| {
        let error = p.w.error;
        let ty = p.w.p.types_mut().declared(error, &[]);
        let nullable = p.nullable(ty);
        let subject = p.of("a", nullable);
        let name = p.name("n");
        let receiver = p.b.local(name, ty, p.span, LocalOrigin::Receiver);
        let own = p.x(ty, ExprKind::Local(receiver));
        let access = p.x(Ty::INT, ExprKind::Field { subject: own, name });
        let some = p.nullable(Ty::INT);
        let ty = p.or(some, Ty::INT);
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        p.x(ty, kind)
    }),
    ("what null stops", |p| {
        let refined = p.record(Ty::INT, false);
        let nullable = p.nullable(refined);
        let given = p.or(nullable, refined);
        let subject = p.of("a", given);
        let name = p.name("n");
        let receiver = p.b.local(name, refined, p.span, LocalOrigin::Receiver);
        let own = p.x(refined, ExprKind::Local(receiver));
        let access = p.field(own, "x", Ty::INT);
        let ty = p.nullable(Ty::INT);
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        p.x(ty, kind)
    }),
    ("markup", |p| {
        let value = if p.wrong {
            p.int()
        } else {
            p.x(Ty::HTML, ExprKind::Fragment(Vec::new()))
        };
        let children = vec![Child::Markup(value)];
        p.x(Ty::HTML, ExprKind::Fragment(children))
    }),
    ("a conversion to decimal", |p| {
        let value = p.int_or_str();
        p.convert(Ty::DECIMAL, value, Conversion::IntToDecimal)
    }),
    ("a conversion to a nullable", |p| {
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(Ty::INT, nullable);
        let value = p.of("a", ty);
        p.convert(nullable, value, Conversion::Nullable)
    }),
    ("two conversions of one value", |p| {
        // First what the value is, then that it may be `null`.
        let (int, nullable) = (p.int(), p.nullable(Ty::DECIMAL));
        if p.wrong {
            let maybe = p.nullable(Ty::INT);
            let value = p.convert(maybe, int, Conversion::Nullable);
            return p.convert(nullable, value, Conversion::IntToDecimal);
        }
        let value = p.convert(Ty::DECIMAL, int, Conversion::IntToDecimal);
        p.convert(nullable, value, Conversion::Nullable)
    }),
    ("from one refinement to another", |p| {
        let (from, to) = (p.refined(1), p.refined(2));
        let mut value = p.of("a", from);
        if p.wrong {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
        }
        p.convert(to, value, Conversion::Refine { proved: false })
    }),
    ("from a refinement inside to one outside", |p| {
        let from = p.refined(1);
        let (from, list) = (p.list(from), p.list(Ty::INT));
        let some = Condition::Count {
            low: Some(1),
            high: None,
            inclusive: true,
        };
        let to = p.w.p.types_mut().refined(list, &[some]);
        let mut value = p.of("a", from);
        if !p.wrong {
            value = p.convert(list, value, Conversion::Unrefine);
        }
        p.convert(to, value, Conversion::Refine { proved: false })
    }),
    ("a refinement inside, in a list that stays as long", |p| {
        // Nothing is left to check, so nothing takes the condition away first.
        let refined = p.refined(1);
        let (from, to) = (counted(p, refined, 5), counted(p, Ty::INT, 5));
        let mut value = p.of("a", from);
        if p.wrong {
            let list = p.list(Ty::INT);
            value = p.convert(list, value, Conversion::Unrefine);
            return p.convert(to, value, Conversion::Refine { proved: false });
        }
        p.convert(to, value, Conversion::Unrefine)
    }),
    ("a refinement inside, in a list that may be too long", |p| {
        // All that the list has to be is looked at in one place.
        let refined = p.refined(1);
        let (from, to) = (counted(p, refined, 5), counted(p, Ty::INT, 3));
        let (list, long) = (p.list(Ty::INT), counted(p, Ty::INT, 5));
        let value = p.of("a", from);
        let value = p.convert(p.or(list, long), value, Conversion::Unrefine);
        p.convert(to, value, Conversion::Refine { proved: false })
    }),
    ("the same, in a list that may be `null`", |p| {
        let refined = p.refined(1);
        let (from, to) = (counted(p, refined, 5), counted(p, Ty::INT, 3));
        let (list, long) = (p.list(Ty::INT), counted(p, Ty::INT, 5));
        let [from, to, list, long] = [from, to, list, long].map(|ty| p.nullable(ty));
        let value = p.of("a", from);
        let value = p.convert(p.or(list, long), value, Conversion::Unrefine);
        p.convert(to, value, Conversion::Refine { proved: false })
    }),
    ("a refinement that goes and comes back", |p| {
        let refined = p.refined(1);
        let mut value = p.of("a", refined);
        if p.wrong {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
            value = p.checked(value, 1);
        }
        let maybe = p.nullable(refined);
        p.convert(maybe, value, Conversion::Nullable)
    }),
    ("a refinement that goes before a field does", |p| {
        let (refined, [x, y, z]) = (p.refined(1), ["x", "y", "z"].map(|name| p.name(name)));
        let [x_from, x_to] = [refined, Ty::INT].map(|ty| Field::required(x, ty));
        let [y_field, z_field] = [y, z].map(|name| Field::required(name, Ty::STR));
        let types = p.w.p.types_mut();
        let from = types.record(&[x_from, y_field, z_field]);
        let turned = types.record(&[z_field, y_field, x_to]);
        let to = types.record(&[x_to]);
        let mut value = p.of("a", from);
        if p.wrong {
            value = p.convert(turned, value, Conversion::Unrefine);
        }
        let dropped = p.or(vec![y, z], vec![z, y]);
        let filled = Vec::new();
        p.convert(to, value, Conversion::Record { dropped, filled })
    }),
    ("a field that may now be absent", |p| {
        let from = p.record(Ty::INT, p.wrong);
        let to = p.record(Ty::INT, !p.wrong);
        let value = p.of("a", from);
        let (dropped, filled) = (Vec::new(), Vec::new());
        p.convert(to, value, Conversion::Record { dropped, filled })
    }),
    ("a record of which only a refinement is dropped", |p| {
        let refined = p.refined(1);
        let from = p.record(refined, false);
        let to = p.record(Ty::INT, false);
        let value = p.of("a", from);
        let (dropped, filled) = (Vec::new(), Vec::new());
        let record = Conversion::Record { dropped, filled };
        let conversion = p.or(Conversion::Unrefine, record);
        p.convert(to, value, conversion)
    }),
    ("a conversion to a key", |p| {
        let (table, owner) = (p.w.table, p.w.owner);
        let t = p.w.p.types_mut();
        let (row, other) = (t.declared(table, &[]), t.declared(owner, &[]));
        let ty = t.id(row);
        let ty_of = p.or(row, other);
        let value = p.of("a", ty_of);
        p.convert(ty, value, Conversion::RowToId)
    }),
    ("an absent field that is called filled", |p| {
        let (x, y, z) = (p.name("x"), p.name("y"), p.name("z"));
        let t = p.w.p.types_mut();
        let from = t.record(&[
            crate::ty::Field::required(x, Ty::INT),
            crate::ty::Field::required(y, Ty::STR),
        ]);
        let ty = t.record(&[
            crate::ty::Field::required(x, Ty::INT),
            crate::ty::Field::optional(z, Ty::STR),
        ]);
        let value = p.of("a", from);
        let dropped = vec![y];
        let filled = p.or(Vec::new(), vec![z]);
        p.convert(ty, value, Conversion::Record { dropped, filled })
    }),
    ("a conversion that does nothing", |p| {
        let record = p.w.record;
        let ty = p.w.p.types_mut().declared(record, &[]);
        let x = p.name("x");
        let from = [crate::ty::Field::required(x, Ty::INT)];
        let from = p.w.p.types_mut().record(&from);
        let ty_of = p.or(from, ty);
        let value = p.of("a", ty_of);
        let y = p.name("y");
        let filled = p.or(vec![y], Vec::new());
        let dropped = Vec::new();
        p.convert(ty, value, Conversion::Record { dropped, filled })
    }),
    ("a literal as the value for null", |p| {
        let nullable = p.nullable(Ty::DECIMAL);
        let (left, right) = (p.of("a", nullable), p.widened("1", false));
        let op = LogicOp::Coalesce;
        p.x(Ty::DECIMAL, ExprKind::Logic { op, left, right })
    }),
    ("a negative literal as the value for null", |p| {
        let nullable = p.nullable(Ty::DECIMAL);
        let (left, right) = (p.of("a", nullable), p.widened("1", true));
        let op = LogicOp::Coalesce;
        p.x(Ty::DECIMAL, ExprKind::Logic { op, left, right })
    }),
    ("a literal as the low end of a range", |p| {
        let (value, high) = (p.of("a", Ty::DECIMAL), p.of("b", Ty::DECIMAL));
        let low = p.widened("1", false);
        p.between(value, low, high)
    }),
    ("a literal as the high end of a range", |p| {
        let (value, low) = (p.of("a", Ty::DECIMAL), p.of("b", Ty::DECIMAL));
        let high = p.widened("9", false);
        p.between(value, low, high)
    }),
    ("a literal as an end beside one that is none", |p| {
        // The value is an `int`; it is the other end that is a `decimal`.
        let (value, high) = (p.of("a", Ty::INT), p.of("b", Ty::DECIMAL));
        let value = p.convert(Ty::DECIMAL, value, Conversion::IntToDecimal);
        let low = p.widened("1", false);
        p.between(value, low, high)
    }),
    ("a literal in a range", |p| {
        let (low, high) = (p.of("a", Ty::DECIMAL), p.of("b", Ty::DECIMAL));
        let value = p.widened("1", false);
        p.between(value, low, high)
    }),
    ("a literal among decimals", |p| {
        let list = p.list(Ty::DECIMAL);
        let (value, values) = (p.widened("1", false), p.of("a", list));
        p.within(value, values)
    }),
    ("a negative literal among decimals", |p| {
        let list = p.list(Ty::DECIMAL);
        let (value, values) = (p.widened("1", true), p.of("a", list));
        p.within(value, values)
    }),
    ("a literal among the keys of a map", |p| {
        let map = p.w.p.types_mut().map(Ty::DECIMAL, Ty::STR);
        let (value, values) = (p.widened("1", false), p.of("a", map));
        p.within(value, values)
    }),
    ("a literal behind a minus", |p| {
        let operand = p.widened("1", false);
        let op = UnaryOp::Neg;
        p.x(Ty::DECIMAL, ExprKind::Unary { op, operand })
    }),
    ("a literal behind a minus beside a decimal", |p| {
        let (left, operand) = (p.of("a", Ty::DECIMAL), p.widened("1", false));
        let op = UnaryOp::Neg;
        let right = p.x(Ty::DECIMAL, ExprKind::Unary { op, operand });
        p.compare(BinaryOp::Eq, left, right)
    }),
    ("a conversion around a block", |p| {
        let value = p.of("a", Ty::INT);
        let ([value], ty) = p.inside([value]);
        let block = p.block(ty, Vec::new(), Some(value));
        p.outside(block)
    }),
    ("a conversion around an if", |p| {
        let (cond, branches) = (p.yes(), [p.of("a", Ty::INT), p.of("b", Ty::INT)]);
        let ([then, otherwise], ty) = p.inside(branches);
        let otherwise = Some(otherwise);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        let whole = p.x(ty, kind);
        p.outside(whole)
    }),
    ("a conversion around a match", |p| {
        let (subject, bodies) = (p.yes(), [p.of("a", Ty::INT), p.of("b", Ty::INT)]);
        let (bodies, ty) = p.inside(bodies);
        let arms = bodies.map(|body| Arm {
            pat: p.pat(Ty::BOOL, PatKind::Wildcard),
            guard: None,
            body,
            span: p.span,
        });
        let arms = arms.to_vec();
        let whole = p.x(ty, ExprKind::Match { subject, arms });
        p.outside(whole)
    }),
    ("a conversion around a catch", |p| {
        let both = [p.of("a", Ty::INT), p.of("b", Ty::INT)];
        let ([operand, body], ty) = p.inside(both);
        let handler = Handler::All { error: None, body };
        let whole = p.x(ty, ExprKind::Catch { operand, handler });
        p.outside(whole)
    }),
    ("a conversion around the block of a branch", |p| {
        let (cond, value) = (p.yes(), p.of("a", Ty::INT));
        let ([value], ty) = p.inside([value]);
        let then = p.block(ty, Vec::new(), Some(value));
        let then = p.outside(then);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: None,
        };
        let nullable = p.nullable(Ty::INT);
        p.x(nullable, kind)
    }),
    ("a row that is called refined", |p| {
        let row = p.row();
        let ty = p.b.exprs()[row].ty;
        let types = p.w.p.types_mut();
        let fields = types.fields(ty).unwrap().to_vec();
        let ty = types.record(&fields);
        let (dropped, filled) = (Vec::new(), Vec::new());
        let conversion = p.or(Conversion::Record { dropped, filled }, Conversion::Unrefine);
        p.convert(ty, row, conversion)
    }),
    ("an error that is called a record", |p| {
        let error = p.w.error;
        let types = p.w.p.types_mut();
        let error = types.declared(error, &[]);
        let fields = types.fields(error).unwrap().to_vec();
        let same = types.record(&fields);
        // Row 8 leads from a record type or a row.
        let (first, rest) = fields.split_first().unwrap();
        let ty = types.record(rest);
        let from = p.or(same, error);
        let from = p.of("a", from);
        let (dropped, filled) = (vec![first.name], Vec::new());
        p.convert(ty, from, Conversion::Record { dropped, filled })
    }),
    ("a record that is called a row", |p| {
        let table = p.w.table;
        let more = p.name("more");
        let types = p.w.p.types_mut();
        let row = types.declared(table, &[]);
        let mut fields = types.fields(row).unwrap().to_vec();
        let same = types.record(&fields);
        fields.push(Field::required(more, Ty::INT));
        let from = types.record(&fields);
        let (from, ty) = (p.of("a", from), p.or(same, row));
        let (dropped, filled) = (vec![more], Vec::new());
        p.convert(ty, from, Conversion::Record { dropped, filled })
    }),
];

/// Values of a table's rows, followed over relations. What does not follow is
/// no member of the row.
const RELATIONS: &[Case] = &[
    ("a relation that leads somewhere", |p| {
        let row = p.row();
        p.relation(row, "u", p.w.owner, p.wrong)
    }),
    ("a relation that may lead nowhere", |p| {
        let row = p.row();
        p.relation(row, "up", p.w.table, !p.wrong)
    }),
    ("a relation behind one that may lead nowhere", |p| {
        let row = p.row();
        let above = p.relation(row, "up", p.w.table, true);
        p.relation(above, "u", p.w.owner, !p.wrong)
    }),
    ("the rows that lead back, behind such a relation", |p| {
        let (table, owner) = (p.w.table, p.w.owner);
        let mut row = p.row();
        if p.wrong {
            row = p.relation(row, "up", table, true);
        }
        let owner = p.relation(row, "u", owner, p.wrong);
        let t = p.w.p.types_mut();
        let back = t.declared(table, &[]);
        let back = t.query(back);
        let name = p.name("ts");
        let kind = ExprKind::Relation {
            subject: owner,
            name,
        };
        p.x(back, kind)
    }),
    ("a field of what may be null otherwise", |p| {
        // Only a relation may lead nowhere: elsewhere it is `?.`.
        let table = p.w.table;
        let row = p.w.p.types_mut().declared(table, &[]);
        let nullable = p.nullable(Ty::INT);
        let subject = if p.wrong {
            let row = p.nullable(row);
            p.of("a", row)
        } else {
            let row = p.row();
            p.relation(row, "up", table, true)
        };
        p.field(subject, "x", nullable)
    }),
];

/// Expressions that are refused for something else than a type.
const OTHERS: &[(Case, Wanted)] = &[
    (
        ("a field that nothing gives", |p| {
            let record = p.w.record;
            let ty = p.w.p.types_mut().declared(record, &[]);
            let name = crate::ty::Name {
                symbol: p.name("x"),
                span: p.span,
            };
            let mut entries = Vec::new();
            if !p.wrong {
                let value = p.int();
                entries.push(RecordEntry::Field { name, value });
            }
            let defaults = vec![1];
            p.x(ty, ExprKind::Record { entries, defaults })
        }),
        |error| matches!(error, HirError::ParameterMissing { param: 0, .. }),
    ),
    (
        ("an argument too many", |p| {
            let ty = p.w.p.types_mut().function(&[Ty::INT], Ty::STR);
            let function = p.of("f", ty);
            let args = (0..p.or(1, 2)).map(|n| {
                let mut arg = arg(n, p.int());
                arg.param = ArgParam::Position(n);
                arg
            });
            let args = args.collect();
            let callee = Callee::Value(function);
            p.x(Ty::STR, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::ArgumentWithoutParameter { arg: 1, .. }),
    ),
    (
        ("an argument that is missing", |p| {
            let ty = p.w.p.types_mut().function(&[Ty::INT], Ty::STR);
            let function = p.of("f", ty);
            let mut args = Vec::new();
            if !p.wrong {
                let mut arg = arg(0, p.int());
                arg.param = ArgParam::Position(0);
                args.push(arg);
            }
            let callee = Callee::Value(function);
            p.x(Ty::STR, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::ParameterMissing { param: 0, .. }),
    ),
    (
        ("an argument of the library that stands twice", |p| {
            let mut args = vec![arg(0, p.int()), arg(1, p.str())];
            if p.wrong {
                args.push(arg(0, p.int()));
            }
            let callee = p.w.library(p.w.pick, vec![Ty::INT], vec![(1, Ty::STR)]);
            p.x(Ty::VOID, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::ArgumentTwice { param: 0, .. }),
    ),
    (
        ("a job that is none", |p| {
            let (def, span) = (p.or(p.w.job, p.w.table), p.span);
            let defaults = Vec::new();
            let callee = Callee::Library {
                entry: p.w.enqueue,
                type_args: Vec::new(),
                job: Some(GivenJob { def, defaults }),
                choices: Vec::new(),
            };
            let mut args = vec![Arg {
                param: ArgParam::Param(0),
                label: None,
                value: ArgValue::Job { def, span },
            }];
            for n in 0..p.or(2, 0) {
                let mut arg = arg(n, p.int());
                arg.param = ArgParam::JobParam(n);
                args.push(arg);
            }
            p.x(Ty::VOID, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::WrongDef { .. }),
    ),
    (
        ("a function of the program that updates", |p| {
            p.w.instance(Ty::INT);
            let local = p.var("a", Ty::INT);
            let callee = Callee::Function {
                def: p.w.function,
                type_args: vec![Ty::INT],
            };
            let args = vec![arg(0, p.int()), arg(1, p.int())];
            let kind = call(callee, args, Vec::new());
            if !p.wrong {
                return p.x(Ty::INT, kind);
            }
            let ExprKind::Call(call) = kind else {
                unreachable!()
            };
            let place = place(p, local, Ty::INT);
            p.x(Ty::INT, ExprKind::Update { place, call })
        }),
        |error| matches!(error, HirError::WrongUpdate(_)),
    ),
    (
        ("a record that has no fields to give", |p| {
            let (record, span) = (p.record(Ty::INT, false), p.span);
            let made = p.or(record, Ty::INT);
            let symbol = p.name("x");
            let label = Some(crate::ty::Name { symbol, span });
            let mut args = Vec::new();
            if !p.wrong {
                let given = arg(0, p.int());
                args.push(Arg { label, ..given });
            }
            p.x(made, call(Callee::Record(made), args, Vec::new()))
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("an entry of the library as a value", |p| {
            let signature = Signature {
                type_params: Vec::new(),
                params: Vec::new(),
                result: ResultType::Inferred(Some(Ty::VOID)),
            };
            let known = LibraryEntry {
                signature,
                implementation: Implementation::Native,
            };
            let entry = p.w.unknown();
            if !p.wrong {
                p.w.p.entry(entry, known);
            }
            let ty = p.w.p.types_mut().function(&[], Ty::VOID);
            let type_args = Vec::new();
            p.x(ty, ExprKind::Name(NameRef::Entry { entry, type_args }))
        }),
        |error| matches!(error, HirError::UnknownEntry { .. }),
    ),
    (
        ("a step to a field that is not there", |p| {
            let record = p.record(Ty::INT, false);
            let (local, value) = (p.var("a", record), p.int());
            let name = p.or("x", "y");
            let step = PlaceStep {
                kind: StepKind::Field(p.name(name)),
                ty: Ty::INT,
                span: p.span,
            };
            let mut place = place(p, local, record);
            place.steps.push(step);
            let op = None;
            p.stmt(StmtKind::Assign { place, op, value })
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("a step behind a field that may be absent", |p| {
            // A test for `null` narrows no `var` (§5.12).
            let inner = p.record(Ty::INT, false);
            let outer = p.record(inner, p.wrong);
            let nullable = p.nullable(inner);
            let (x, value) = (p.name("x"), p.int());
            let steps = vec![
                (StepKind::Field(x), p.or(inner, nullable)),
                (StepKind::Field(x), Ty::INT),
            ];
            p.assign(outer, steps, None, value)
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("a step into what has no elements", |p| {
            let list = p.list(Ty::INT);
            let ty = p.or(list, Ty::INT);
            let (local, value, index) = (p.var("a", ty), p.int(), p.int());
            let step = PlaceStep {
                kind: StepKind::Index(index),
                ty: Ty::INT,
                span: p.span,
            };
            let mut place = place(p, local, ty);
            place.steps.push(step);
            let op = None;
            p.stmt(StmtKind::Assign { place, op, value })
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("a field that the record does not have", |p| {
            let (ty, span) = (p.record(Ty::INT, false), p.span);
            let mut entries = Vec::new();
            for name in ["x", "y"].into_iter().take(p.or(1, 2)) {
                let symbol = p.name(name);
                let name = crate::ty::Name { symbol, span };
                let value = p.int();
                entries.push(RecordEntry::Field { name, value });
            }
            let defaults = Vec::new();
            p.x(ty, ExprKind::Record { entries, defaults })
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("a spread with a field more", |p| {
            let ty = p.record(Ty::INT, false);
            let [x, y] = ["x", "y"].map(|name| p.name(name));
            let fields = [x, y].map(|name| crate::ty::Field::required(name, Ty::INT));
            let both = p.w.p.types_mut().record(&fields);
            let from = p.or(ty, both);
            let entries = vec![RecordEntry::Spread(p.of("a", from))];
            let defaults = Vec::new();
            p.x(ty, ExprKind::Record { entries, defaults })
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("an own field where there is none", |p| {
            let name = p.name("x");
            if p.wrong {
                p.x(Ty::INT, ExprKind::OwnField(name))
            } else {
                p.of("x", Ty::INT)
            }
        }),
        |error| matches!(error, HirError::UnknownMember(_)),
    ),
    (
        ("an argument of the library that is missing", |p| {
            let mut args = vec![arg(1, p.str())];
            if !p.wrong {
                args.insert(0, arg(0, p.int()));
            }
            let callee = p.w.library(p.w.pick, vec![Ty::INT], vec![(1, Ty::STR)]);
            p.x(Ty::VOID, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::ParameterMissing { param: 0, .. }),
    ),
    (
        ("a choice where there is none", |p| {
            let args = vec![arg(0, p.int()), arg(1, p.str())];
            let mut choices = vec![(1, Ty::STR)];
            if p.wrong {
                choices.insert(0, (0, Ty::INT));
            }
            let callee = p.w.library(p.w.pick, vec![Ty::INT], choices);
            p.x(Ty::VOID, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::WrongChoice { param: 0, .. }),
    ),
    (
        ("a default of a job that has an argument", |p| {
            let defaults = p.or(Vec::new(), vec![1]);
            let (def, span) = (p.w.job, p.span);
            let callee = Callee::Library {
                entry: p.w.enqueue,
                type_args: Vec::new(),
                job: Some(GivenJob { def, defaults }),
                choices: Vec::new(),
            };
            let mut args = vec![Arg {
                param: ArgParam::Param(0),
                label: None,
                value: ArgValue::Job { def, span },
            }];
            for n in 0..2 {
                let mut arg = arg(n, p.int());
                arg.param = ArgParam::JobParam(n);
                args.push(arg);
            }
            p.x(Ty::VOID, call(callee, args, Vec::new()))
        }),
        |error| matches!(error, HirError::WrongDefault { param: 1, .. }),
    ),
];

/// Programs that hold one statement each.
const STATEMENTS: &[Case] = &[
    ("a let", |p| {
        let value = p.int_or_str();
        let span = p.span;
        let pat = p.pat(Ty::INT, PatKind::Wildcard);
        let ty = Some(TypeRef { ty: Ty::INT, span });
        p.stmt(StmtKind::Let { pat, ty, value })
    }),
    ("a let that takes a record apart", |p| {
        // The field may be absent, and its name is then `null`.
        let record = p.record(Ty::INT, true);
        let value = p.of("a", record);
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        let fields = vec![p.field_pat("x", ty)];
        let pat = p.pat(record, PatKind::Record(fields));
        let ty = None;
        p.stmt(StmtKind::Let { pat, ty, value })
    }),
    ("a branch that is taken apart", |p| {
        let record = p.record(Ty::INT, true);
        let value = p.of("a", record);
        let lambda = p.b.lambda(Vec::new(), value, record, p.span);
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(nullable, Ty::INT);
        let fields = vec![p.field_pat("x", ty)];
        let pat = Some(p.pat(record, PatKind::Record(fields)));
        let branch = Branch {
            pat,
            ty: None,
            lambda,
            span: p.span,
        };
        p.stmt(StmtKind::Parallel(vec![branch]))
    }),
    ("the written type of a var", |p| {
        let (name, value, span) = (p.name("a"), p.int(), p.span);
        let local = p.b.local(name, Ty::INT, span, LocalOrigin::Var);
        let ty = p.or(Ty::INT, Ty::STR);
        let ty = Some(TypeRef { ty, span });
        p.stmt(StmtKind::Var { local, ty, value })
    }),
    ("a refined value after an operator", |p| {
        let refined = p.refined(1);
        let local = p.var("a", Ty::INT);
        let mut value = p.of("b", refined);
        if !p.wrong {
            value = p.convert(Ty::INT, value, Conversion::Unrefine);
        }
        let place = place(p, local, Ty::INT);
        let op = Some(BinaryOp::Add);
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("the root of a place", |p| {
        let local = p.var("a", Ty::INT);
        let value = p.int_or_str();
        let place = place(p, local, p.or(Ty::INT, Ty::STR));
        let op = None;
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("a step of a place", |p| {
        let record = p.record(Ty::INT, false);
        let (local, value) = (p.var("a", record), p.int_or_str());
        let step = PlaceStep {
            kind: StepKind::Field(p.name("x")),
            ty: p.or(Ty::INT, Ty::STR),
            span: p.span,
        };
        let mut place = place(p, local, record);
        place.steps.push(step);
        let op = None;
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("a step to a field", |p| {
        let record = p.record(Ty::INT, false);
        let nullable = p.nullable(Ty::INT);
        let mut value = p.int();
        if p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        let steps = vec![(StepKind::Field(p.name("x")), p.or(Ty::INT, nullable))];
        p.assign(record, steps, None, value)
    }),
    ("a step to a field that may be absent", |p| {
        // It takes what reading it yields.
        let record = p.record(Ty::INT, true);
        let nullable = p.nullable(Ty::INT);
        let mut value = p.int();
        if !p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        let steps = vec![(StepKind::Field(p.name("x")), p.or(nullable, Ty::INT))];
        p.assign(record, steps, None, value)
    }),
    ("null for a field that may be absent", |p| {
        let record = p.record(Ty::INT, true);
        let (nullable, mut value) = (p.nullable(Ty::INT), p.null());
        if !p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        let steps = vec![(StepKind::Field(p.name("x")), nullable)];
        p.assign(record, steps, None, value)
    }),
    ("a step to an element", |p| {
        let list = p.list(Ty::INT);
        let nullable = p.nullable(Ty::INT);
        let (index, mut value) = (p.int(), p.int());
        if p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        let steps = vec![(StepKind::Index(index), p.or(Ty::INT, nullable))];
        p.assign(list, steps, None, value)
    }),
    ("a step to an entry", |p| {
        // It takes a value of the map, and not what reading it yields.
        let map = p.w.p.types_mut().map(Ty::STR, Ty::INT);
        let nullable = p.nullable(Ty::INT);
        let (key, mut value) = (p.str(), p.int());
        if p.wrong {
            value = p.convert(nullable, value, Conversion::Nullable);
        }
        let steps = vec![(StepKind::Index(key), p.or(Ty::INT, nullable))];
        p.assign(map, steps, None, value)
    }),
    ("an operator on an entry", |p| {
        // It reads the entry, which yields an `int?`.
        let map = p.w.p.types_mut().map(Ty::STR, Ty::INT);
        let (key, value) = (p.str(), p.int());
        let steps = vec![(StepKind::Index(key), Ty::INT)];
        p.assign(map, steps, p.or(None, Some(BinaryOp::Add)), value)
    }),
    ("an operator on a field that may be absent", |p| {
        let record = p.record(Ty::INT, p.wrong);
        let nullable = p.nullable(Ty::INT);
        let value = p.int();
        let steps = vec![(StepKind::Field(p.name("x")), p.or(Ty::INT, nullable))];
        p.assign(record, steps, Some(BinaryOp::Add), value)
    }),
    ("an updating call on an entry", |p| {
        let list = p.list(Ty::INT);
        let map = p.w.p.types_mut().map(Ty::STR, list);
        let lists = p.list(list);
        let root = p.or(lists, map);
        let index = if p.wrong { p.str() } else { p.int() };
        let local = p.var("a", root);
        let mut place = place(p, local, root);
        place.steps.push(PlaceStep {
            kind: StepKind::Index(index),
            ty: list,
            span: p.span,
        });
        let args = vec![arg(1, p.int())];
        let callee = p.w.library(p.w.push, vec![Ty::INT], Vec::new());
        let ExprKind::Call(call) = call(callee, args, Vec::new()) else {
            unreachable!()
        };
        p.x(Ty::VOID, ExprKind::Update { place, call })
    }),
    ("a return without a value", |p| {
        let value = if p.wrong { None } else { Some(p.int()) };
        let stmt = p.b.stmt(p.span, StmtKind::Return(value));
        p.block(Ty::NEVER, vec![stmt], None)
    }),
    ("a branch whose value nothing takes", |p| {
        let mut value = p.int();
        if !p.wrong {
            value = p.convert(Ty::VOID, value, Conversion::Discard);
        }
        let result = p.or(Ty::VOID, Ty::INT);
        let lambda = p.b.lambda(Vec::new(), value, result, p.span);
        let branch = Branch {
            pat: None,
            ty: None,
            lambda,
            span: p.span,
        };
        p.stmt(StmtKind::Parallel(vec![branch]))
    }),
    ("an assignment", |p| {
        let local = p.var("a", Ty::INT);
        let value = p.int_or_str();
        let place = place(p, local, Ty::INT);
        let op = None;
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("an assignment with an operator", |p| {
        let ty = p.or(Ty::DECIMAL, Ty::INT);
        let local = p.var("a", ty);
        let value = p.literal(LiteralKind::Decimal, "1.5", Ty::DECIMAL);
        let place = place(p, local, ty);
        let op = Some(BinaryOp::Add);
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("an assignment of a literal with an operator", |p| {
        let local = p.var("a", Ty::DECIMAL);
        let ty = p.or(Ty::DECIMAL, Ty::INT);
        let mut value = p.literal(LiteralKind::Int, "1", ty);
        if p.wrong {
            value = p.convert(Ty::DECIMAL, value, Conversion::IntToDecimal);
        }
        let place = place(p, local, Ty::DECIMAL);
        let op = Some(BinaryOp::Add);
        p.stmt(StmtKind::Assign { place, op, value })
    }),
    ("a return", |p| {
        let value = p.int_or_str();
        let stmt = p.b.stmt(p.span, StmtKind::Return(Some(value)));
        p.block(Ty::NEVER, vec![stmt], None)
    }),
    ("the type of a block that returns", |p| {
        let value = p.int();
        let stmt = p.b.stmt(p.span, StmtKind::Return(Some(value)));
        let ty = p.or(Ty::NEVER, Ty::VOID);
        p.block(ty, vec![stmt], None)
    }),
    ("a require", |p| {
        let cond = if p.wrong { p.int() } else { p.yes() };
        let otherwise = Otherwise::Bare;
        p.stmt(StmtKind::Require { cond, otherwise })
    }),
    ("the message of a require", |p| {
        let cond = p.yes();
        let message = if p.wrong { p.int() } else { p.str() };
        let otherwise = Otherwise::Message(message);
        p.stmt(StmtKind::Require { cond, otherwise })
    }),
    ("a while", |p| {
        let cond = if p.wrong { p.int() } else { p.yes() };
        let body = nothing(p.b, p.span);
        p.stmt(StmtKind::While { cond, body })
    }),
    ("the name of a for", |p| {
        let list = p.list(Ty::INT);
        let over = Over::List(p.of("a", list));
        let name = p.name("x");
        let ty = p.or(Ty::INT, Ty::STR);
        let names = vec![p.b.local(name, ty, p.span, LocalOrigin::For)];
        let body = nothing(p.b, p.span);
        let kind = ExprKind::For {
            over,
            names,
            body,
            yields: false,
        };
        p.x(Ty::VOID, kind)
    }),
];

/// Programs that hold one pattern each.
const PATTERNS: &[Case] = &[
    ("a name", |p| {
        let nullable = p.nullable(Ty::INT);
        // It stands for `null` too.
        let ty = p.or(nullable, Ty::INT);
        let value = p.of("a", nullable);
        let pat = p.pat(ty, PatKind::Wildcard);
        p.is(value, pat)
    }),
    ("a literal", |p| {
        let nullable = p.nullable(Ty::INT);
        // Only `null` and what matches everything have the subject's type.
        let ty = p.or(Ty::INT, nullable);
        let value = p.of("a", nullable);
        let pat = p.pat(ty, PatKind::Literal(one()));
        p.is(value, pat)
    }),
    ("a case", |p| {
        let choice = p.w.choice;
        let ty = p.w.p.types_mut().declared(choice, &[]);
        let nullable = p.nullable(ty);
        let value = p.of("a", nullable);
        let fields = vec![p.field_pat("n", Ty::INT)];
        let (case, name) = (1, p.span);
        let kind = PatKind::Case { case, name, fields };
        let ty = p.or(ty, nullable);
        let pat = p.pat(ty, kind);
        p.is(value, pat)
    }),
    ("a field of a case", |p| {
        let choice = p.w.choice;
        let ty = p.w.p.types_mut().declared(choice, &[]);
        let value = p.of("a", ty);
        let fields = vec![p.field_pat("n", p.or(Ty::INT, Ty::STR))];
        let (case, name) = (1, p.span);
        let kind = PatKind::Case { case, name, fields };
        let pat = p.pat(ty, kind);
        p.is(value, pat)
    }),
    ("a field that is tested for", |p| {
        // It matches only where the field is there.
        let record = p.record(Ty::INT, true);
        let value = p.of("a", record);
        let nullable = p.nullable(Ty::INT);
        let ty = p.or(Ty::INT, nullable);
        let fields = vec![p.field_pat("x", ty)];
        let pat = p.pat(record, PatKind::Record(fields));
        p.is(value, pat)
    }),
    ("an error", |p| {
        let (error, any) = (p.w.error, p.w.any_error);
        let any = p.w.p.types_mut().declared(any, &[]);
        let own = p.w.p.types_mut().declared(error, &[]);
        let fields = vec![p.field_pat("n", Ty::INT)];
        // What was thrown may be any error.
        let ty = p.or(any, own);
        let kind = error_type(p, error, fields);
        let pat = p.pat(ty, kind);
        p.catch(pat)
    }),
    ("a fault", |p| {
        let (fault, any) = (p.w.fault, p.w.any_error);
        let any = p.w.p.types_mut().declared(any, &[]);
        let own = p.w.p.types_mut().declared(fault, &[]);
        let fields = vec![p.field_pat("n", Ty::STR)];
        let ty = p.or(own, any);
        let kind = error_type(p, fault, fields);
        let pat = p.pat(ty, kind);
        p.catch(pat)
    }),
    ("the variable of a name", |p| {
        let value = p.int();
        let (name, ty) = (p.name("x"), p.or(Ty::INT, Ty::STR));
        let local = p.b.local(name, ty, p.span, LocalOrigin::Pattern);
        let pat = p.pat(Ty::INT, PatKind::Bind(local));
        p.is(value, pat)
    }),
    ("a number for a text", |p| {
        let ty = p.or(Ty::INT, Ty::STR);
        let value = p.of("a", ty);
        let pat = p.pat(ty, PatKind::Literal(one()));
        p.is(value, pat)
    }),
    ("a range of texts", |p| {
        let ty = p.or(Ty::INT, Ty::STR);
        let value = p.of("a", ty);
        let kind = PatKind::Range {
            low: one(),
            high: one(),
            inclusive: true,
        };
        let pat = p.pat(ty, kind);
        p.is(value, pat)
    }),
    ("a list pattern for no list", |p| {
        let list = p.list(Ty::INT);
        let ty = p.or(list, Ty::INT);
        let value = p.of("a", ty);
        let items = Vec::new();
        let pat = p.pat(ty, PatKind::List { items, rest: None });
        p.is(value, pat)
    }),
    ("the rest of a list", |p| {
        let list = p.list(Ty::INT);
        let value = p.of("a", list);
        let name = p.name("r");
        let ty = p.or(list, Ty::INT);
        let local = p.b.local(name, ty, p.span, LocalOrigin::Pattern);
        let rest = Some(Rest {
            local: Some(local),
            span: p.span,
        });
        let items = Vec::new();
        let pat = p.pat(list, PatKind::List { items, rest });
        p.is(value, pat)
    }),
];

/// Every field that a `require` names has the type that the declaration gives
/// it, `null` included, and a row has its `id`.
#[test]
fn a_field_in_an_invariant_has_its_own_type() {
    // `type T { a: int, b?: int, require … }`, or a table with an `a: int` and
    // a `b: int?`.
    let read = |is_table: bool, name: &str, make: fn(&mut Types, Ty) -> Ty, narrow: bool| {
        let mut p = ProgramBuilder::new();
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", "0123456789").unwrap();
        let at = |start| Span::new(file, TextRange::new(start, start + 1));
        let package = p.package("app", "1");
        let files = vec![ModuleFile {
            file,
            name: "a.ryo".into(),
        }];
        let module = p.module(package, "", files);
        let [own, a, b, read] = ["T", "a", "b", name].map(|name| p.name(name));
        let named = |symbol, start| Name {
            symbol,
            span: at(start),
        };
        let own = Some(named(own, 0));
        let def = p.def(Parent::Module(module), own, "T", at(0), Visibility::Module);
        let site = p.site(def, SiteKind::Invariant, at(3));
        let invariants = vec![Invariant {
            site,
            message: "m".into(),
        }];
        let types = p.types_mut();
        let maybe = types.nullable(Ty::INT);
        let (kind, contents) = if is_table {
            let column = |name, ty| Column {
                name,
                ty,
                kind: ColumnKind::Stored,
                default: None,
                unique: false,
                stored_name: None,
            };
            let table = TableDecl {
                stored_name: None,
                key: TableKey::Generated,
                columns: vec![column(a, Ty::INT), column(b, maybe)],
                many: Vec::new(),
                uniques: Vec::new(),
                indexes: Vec::new(),
                policies: Vec::new(),
                invariants,
            };
            (DeclKind::Table, Contents::Table(table))
        } else {
            let fields = [Field::required(a, Ty::INT), Field::optional(b, Ty::INT)];
            let fields = types.record(&fields);
            let record = RecordDecl { fields, invariants };
            (DeclKind::Record, Contents::Record(record))
        };
        types.declare(def, kind, "T", &[]);
        types.set_contents(def, contents);
        let row = types.declared(def, &[]);
        let ty = make(types, row);
        assert_eq!(types.settle(), []);
        let part = |kind, name: Option<Name>, ty: Option<Ty>, start| HeaderPart {
            kind,
            name,
            ty: ty.map(|ty| TypeRef {
                ty,
                span: at(start),
            }),
            span: at(start),
        };
        let (field, second) = if is_table {
            (PartKind::Column, maybe)
        } else {
            (PartKind::Field(None), Ty::INT)
        };
        let parts = vec![
            part(field, Some(named(a, 1)), Some(Ty::INT), 1),
            part(field, Some(named(b, 2)), Some(second), 2),
            part(PartKind::Invariant, None, None, 3),
        ];
        let decl = TypeDecl { parts };
        let header = if is_table {
            DefKind::Table(decl)
        } else {
            DefKind::Type(decl)
        };
        p.set_kind(def, header);
        // `require <name> == <name>`, narrowed or not.
        let mut body = BodyBuilder::new(BodyOwner::Site(site), BodyKind::Invariant, at(3));
        let some = p.types().without_null(ty);
        let mut side = || {
            let own = body.expr(ty, at(3), ExprKind::OwnField(read));
            if narrow {
                body.expr(some, at(3), ExprKind::Narrow(own))
            } else {
                own
            }
        };
        let (left, right) = (side(), side());
        let op = BinaryOp::Eq;
        let root = body.expr(Ty::BOOL, at(3), ExprKind::Binary { op, left, right });
        let body = body.finish(root, Ty::BOOL, p.types()).unwrap();
        p.body(body);
        p.finish().err().unwrap_or_default().len()
    };
    let int = |_: &mut Types, _| Ty::INT;
    let maybe = |types: &mut Types, _| types.nullable(Ty::INT);
    let key = |types: &mut Types, row| types.id(row);
    let maybe_key = |types: &mut Types, row| {
        let key = types.id(row);
        types.nullable(key)
    };
    for is_table in [false, true] {
        assert_eq!(read(is_table, "a", int, false), 0);
        assert_eq!(read(is_table, "b", maybe, false), 0);
        assert_eq!(read(is_table, "b", maybe, true), 0);
        assert_eq!(read(is_table, "a", maybe, false), 2);
        assert_eq!(read(is_table, "a", maybe, true), 2);
        assert_eq!(read(is_table, "b", int, false), 2);
        assert_eq!(read(is_table, "a", |_, _| Ty::STR, false), 2);
    }
    assert_eq!(read(true, "id", key, false), 0);
    assert_eq!(read(true, "id", int, false), 2);
    assert_eq!(read(true, "id", maybe_key, false), 2);
}

fn one() -> PatLiteral {
    PatLiteral {
        negative: false,
        literal: Literal {
            kind: LiteralKind::Int,
            text: "1".into(),
            value: None,
        },
    }
}

fn error_type(p: &Pen<'_>, error: DefId, fields: Vec<FieldPat>) -> PatKind {
    let name = p.span;
    PatKind::ErrorType {
        error,
        name,
        fields,
    }
}

fn place(p: &Pen<'_>, local: LocalId, ty: Ty) -> Place {
    Place {
        root: PlaceRoot::Local(local),
        root_ty: ty,
        steps: Vec::new(),
        root_span: p.span,
        span: p.span,
    }
}

/// What refuses `main { let _ = <the expression>; 1 }`.
pub(super) fn verdict(make: impl FnOnce(&mut Pen<'_>) -> ExprId, wrong: bool) -> Vec<HirError> {
    holding(make, wrong).err().unwrap_or_default()
}

/// The program `main { let _ = <the expression>; 1 }`, or what refuses it.
pub(super) fn holding(
    make: impl FnOnce(&mut Pen<'_>) -> ExprId,
    wrong: bool,
) -> Result<Program, Vec<HirError>> {
    finished(|w, b| {
        let span = w.at(16);
        let mut p = Pen {
            w,
            b,
            wrong,
            span,
            before: Vec::new(),
        };
        let value = make(&mut p);
        let ty = p.b.exprs()[value].ty;
        let last = p.int();
        let pat = p.pat(ty, PatKind::Wildcard);
        let held = StmtKind::Let {
            pat,
            ty: None,
            value,
        };
        let held = p.b.stmt(span, held);
        let mut stmts = std::mem::take(&mut p.before);
        stmts.push(held);
        p.block(Ty::INT, stmts, Some(last))
    })
}

#[test]
fn a_type_that_does_not_follow_is_refused() {
    let (mut seen, mut missed) = (BTreeSet::new(), Vec::new());
    for cases in [EXPRESSIONS, STATEMENTS, PATTERNS] {
        for &(what, make) in cases {
            let right = verdict(make, false);
            if !right.is_empty() {
                missed.push(format!("refused: {what}: {right:?}"));
            }
            let found = verdict(make, true);
            let wrong = |error: &HirError| matches!(error, HirError::WrongType { .. });
            // A type of another kind has no such cases or fields, either.
            let follows = |error: &HirError| matches!(error, HirError::UnknownMember(_));
            let all = found.iter().all(|error| wrong(error) || follows(error));
            if !all || !found.iter().any(wrong) {
                missed.push(format!("accepted: {what}: {found:?}"));
            }
            seen.insert(what);
        }
    }
    assert!(missed.is_empty(), "{missed:#?}");
    assert!(seen.len() > 120, "{}", seen.len());
}

#[test]
fn what_is_no_question_of_types_is_refused_as_well() {
    for &((what, make), is_it) in OTHERS {
        assert_eq!(verdict(make, false), [], "{what}");
        let found = verdict(make, true);
        assert!(
            matches!(&found[..], [one] if is_it(one)),
            "{what}: {found:?}"
        );
    }
}

#[test]
fn what_is_followed_over_a_relation_may_be_null() {
    for &(what, make) in RELATIONS {
        assert_eq!(verdict(make, false), [], "{what}");
        let found = verdict(make, true);
        let wrong = |error: &HirError| matches!(error, HirError::UnknownMember(_));
        assert!(
            matches!(&found[..], [one] if wrong(one)),
            "{what}: {found:?}"
        );
    }
}

/// A pattern `Fault` names the fields of the library's type and no others
/// (§9.3).
#[test]
fn a_fault_has_fields_in_a_pattern() {
    let with = |name: &'static str| {
        let mut pats = Vec::new();
        let found = refused(|w, b| {
            let span = w.at(16);
            let mut p = Pen {
                w,
                b,
                wrong: false,
                span,
                before: Vec::new(),
            };
            let fault = p.w.fault;
            let ty = p.w.p.types_mut().declared(fault, &[]);
            let fields = vec![p.field_pat(name, Ty::STR)];
            let kind = error_type(&p, fault, fields);
            let pat = p.pat(ty, kind);
            pats.push(pat);
            p.catch(pat)
        });
        (found, pats[0])
    };
    assert_eq!(with("n").0, []);
    let (found, pat) = with("other");
    let place = NodeAt {
        node: Node::Pat(pat),
        ..at(ExprId::new(0))
    };
    assert_eq!(found, [HirError::UnknownMember(place)]);
    // The type of every error is no such pattern.
    let found = refused(|w, b| {
        let span = w.at(16);
        let mut p = Pen {
            w,
            b,
            wrong: false,
            span,
            before: Vec::new(),
        };
        let any = p.w.any_error;
        let ty = p.w.p.types_mut().declared(any, &[]);
        let kind = error_type(&p, any, Vec::new());
        let pat = p.pat(ty, kind);
        p.catch(pat)
    });
    let refusal = |error: &HirError| matches!(error, HirError::WrongDef { .. });
    assert!(matches!(&found[..], [one] if refusal(one)), "{found:?}");
}

/// The rows of the operator table of §6.10, and that there are no others.
#[test]
fn arithmetic_has_the_rows_of_the_table() {
    use BinaryOp::{Add, Div, Mul, Rem, Sub};
    let mut types = crate::ty::Types::new();
    let ints = types.list(Ty::INT);
    let all = [
        Ty::INT,
        Ty::DECIMAL,
        Ty::FLOAT,
        Ty::STR,
        Ty::BYTES,
        Ty::BOOL,
        Ty::DATE,
        Ty::TIME,
        Ty::DURATION,
        ints,
    ];
    let mut found = Vec::new();
    for op in [Add, Sub, Mul, Div, Rem] {
        for left in all {
            for right in all {
                if let Some((l, r, result)) = arithmetic(&types, op, left, right) {
                    assert_eq!((l, r), (left, right));
                    let is_list = matches!(types.kind(left), TyKind::List(_));
                    let show = |ty| types.show(ty).to_string();
                    assert!(!is_list || result == left);
                    found.push(format!(
                        "{op:?} {} {} = {}",
                        show(left),
                        show(right),
                        show(result)
                    ));
                }
            }
        }
    }
    let expected = [
        "Add int int = int",
        "Add decimal decimal = decimal",
        "Add float float = float",
        "Add str str = str",
        "Add bytes bytes = bytes",
        "Add time duration = time",
        "Add duration duration = duration",
        "Add [int] [int] = [int]",
        "Sub int int = int",
        "Sub decimal decimal = decimal",
        "Sub float float = float",
        "Sub time time = duration",
        "Sub time duration = time",
        "Sub duration duration = duration",
        "Mul int int = int",
        "Mul int duration = duration",
        "Mul decimal decimal = decimal",
        "Mul float float = float",
        "Mul duration int = duration",
        "Div int int = decimal",
        "Div decimal decimal = decimal",
        "Div float float = float",
        "Div duration int = duration",
        "Div duration duration = decimal",
        "Rem int int = int",
        "Rem decimal decimal = decimal",
        "Rem float float = float",
    ];
    assert_eq!(found, expected);
}
