//! Draws a program from a list of numbers.
//!
//! Each choice takes the next number, and 0 where there is none left. The first
//! choice is always the simplest one, so a list that is shorter or has smaller
//! numbers is a smaller program, and whoever shrinks the list shrinks that.

use super::tree::{
    Arm, BY, Block, CASES, Cmp, E, Expr, Func, Handler, Kind, NOTE, Name, Op, Otherwise, Param,
    Pat, Place, Program, S, SENDERS, Step, Stmt, Ty,
};
use std::cell::Cell;

/// How many statements a program has at most.
pub const STATEMENTS: i32 = 200;
/// How many expressions, beyond which only leaves are drawn.
const EXPRESSIONS: i32 = 900;

const KEYS: [&str; 4] = ["a", "b", "c", "d"];
const TEXTS: [&str; 7] = ["a", "b", "", "ab", "é", "c", "𝄞x"];
const NUMBERS: [i64; 10] = [1, 0, 2, 3, 5, 10, 60, 99, 1_000_000_007, i64::MAX];

/// Texts that are read as numbers, but for the last ones.
const DIGITS: [&str; 6] = ["5", "0", "-3", "99", "100", "x"];

/// Names of faults that programs have.
const FAULTS: [&str; 3] = ["index", "overflow", "division_by_zero"];

const DATA: [Ty; 19] = [
    Ty::Int,
    Ty::Str,
    Ty::Ints,
    Ty::Item,
    Ty::Ages,
    Ty::Shape,
    Ty::Small,
    Ty::Bool,
    Ty::Few,
    Ty::Texts,
    Ty::Rows,
    Ty::Items,
    Ty::Span,
    Ty::Crate,
    Ty::MaybeInt,
    Ty::MaybeStr,
    Ty::MaybeItem,
    Ty::Wide,
    Ty::Error,
];

/// What is known of the type where an expression stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// It is written, so a value becomes what is wanted.
    Known,
    /// It is the operand of something that takes a refined value as well.
    Operand,
    /// Nothing says it but the expression.
    Exact,
}

#[derive(Clone, Copy)]
struct Local {
    name: Name,
    ty: Ty,
    /// Whether it can still be assigned. A variable that a lambda has captured
    /// is not.
    is_var: bool,
    /// Whether deferred code assigns it, which is done after all else: no lambda
    /// can capture it from then on, but for those in the same code.
    is_held: bool,
    /// In how many loops it is declared, those around a lambda included.
    loops: u32,
}

/// Where something stands: in a function, a lambda, a default, or a branch.
#[derive(Clone, Copy)]
struct Unit {
    /// The names from here on are its own. Of those before it only what is not
    /// assigned any more can be read.
    first: usize,
    /// What `return` gives, if there can be one.
    result: Option<(Ty, Slot)>,
    /// The loops that can be left.
    loops: u32,
    may: May,
    /// Whether it is deferred code, whose loops cannot be left. That stands in a
    /// function, whose names it has.
    is_deferred: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum May {
    /// Only what gives a value and tells nothing of its order.
    Give,
    /// Calls as well.
    Call,
    /// Statements as well.
    All,
}

struct Draw<'a> {
    numbers: std::slice::Iter<'a, u32>,
    names: Name,
    scope: Vec<Local>,
    /// The parameters of each function so far, whether each has a default, and
    /// the result.
    funcs: Vec<(Vec<(Ty, bool)>, Ty)>,
    unit: Unit,
    /// What the function gives, or the default. The checked program has a
    /// `return` in a lambda only where that gives the same **(I)**.
    result: Ty,
    /// The loops around what is drawn, through all lambdas.
    loops: u32,
    statements: i32,
    expressions: i32,
    /// What the deferred code that is drawn assigns.
    held: Vec<Name>,
}

/// The program that these numbers say.
pub fn program(numbers: &[u32]) -> Program {
    let mut draw = Draw {
        numbers: numbers.iter(),
        names: 0,
        scope: Vec::new(),
        funcs: Vec::new(),
        unit: Unit {
            first: 0,
            result: None,
            loops: 0,
            may: May::Call,
            is_deferred: false,
        },
        result: Ty::Int,
        loops: 0,
        statements: STATEMENTS,
        expressions: EXPRESSIONS,
        held: Vec::new(),
    };
    let count = 1 + draw.below(3);
    let funcs = (0..count).map(|_| draw.func()).collect();
    draw.scope.clear();
    // Their function is `main`, which gives back a text.
    draw.result = Ty::Str;
    let args = draw.args(count - 1, 1);
    Program { funcs, args }
}

fn node(ty: Ty, kind: Kind) -> Expr {
    let at = Cell::new((0, 0));
    Expr { ty, kind, at }
}

fn boxed(expr: Expr) -> Box<Expr> {
    Box::new(expr)
}

fn stmt(kind: S) -> Stmt {
    let at = Cell::new((0, 0));
    Stmt { kind, at }
}

impl Draw<'_> {
    /// A number below `n`, and 0 when there are none left.
    fn below(&mut self, n: usize) -> usize {
        let next = self.numbers.next().copied().unwrap_or(0);
        ((u64::from(next) * n as u64) >> 32) as usize
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }

    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == one_in - 1
    }

    fn name(&mut self) -> Name {
        self.names += 1;
        self.names - 1
    }

    fn declare(&mut self, ty: Ty, is_var: bool) -> Name {
        let name = self.name();
        let loops = self.loops;
        self.scope.push(Local {
            name,
            ty,
            is_var,
            is_held: false,
            loops,
        });
        name
    }

    /// Draws what stands in a function of its own. Its names are forgotten.
    fn within<T>(&mut self, unit: Unit, go: impl FnOnce(&mut Self) -> T) -> T {
        let (before, own) = (self.scope.len(), self.unit);
        self.unit = unit;
        let made = go(self);
        self.unit = own;
        self.scope.truncate(before);
        made
    }

    /// A lambda with this result. It captures some of the variables, which
    /// nobody assigns from then on: neither those that are declared outside of
    /// a loop in which it stands, nor what is captured already.
    fn lambda<T>(&mut self, result: Option<(Ty, Slot)>, go: impl FnOnce(&mut Self) -> T) -> T {
        for n in self.unit.first..self.scope.len() {
            let local = self.scope[n];
            let can = local.is_var && !local.is_held && local.loops == self.loops;
            if can && self.chance(4) {
                self.scope[n].is_var = false;
            }
        }
        let unit = Unit {
            first: self.scope.len(),
            result: result.filter(|(ty, _)| *ty == self.result),
            loops: 0,
            may: May::All,
            is_deferred: false,
        };
        self.within(unit, go)
    }

    fn func(&mut self) -> Func {
        self.scope.clear();
        self.held.clear();
        let count = self.below(4);
        let mut params = Vec::new();
        for _ in 0..count {
            let ty = self.kind_of_variable();
            // After a default there are only others with one.
            let has_default = params.last().is_some_and(|p: &Param| p.default.is_some());
            let unit = Unit {
                first: self.scope.len(),
                result: None,
                loops: 0,
                may: May::All,
                is_deferred: false,
            };
            self.result = ty;
            let default = (has_default || self.chance(4))
                .then(|| self.within(unit, |draw| draw.expr(ty, Slot::Known, 1)));
            let name = self.declare(ty, false);
            params.push(Param { name, ty, default });
        }
        let result = self.of(&DATA);
        self.result = result;
        let unit = Unit {
            first: 0,
            result: Some((result, Slot::Known)),
            loops: 0,
            may: May::All,
            is_deferred: false,
        };
        let body = self.within(unit, |draw| {
            // Something to change.
            let mut stmts = Vec::new();
            for _ in 0..1 + draw.below(4) {
                stmts.push(draw.variable(true));
            }
            let mut body = draw.block(result, Slot::Known, 14, 3);
            stmts.append(&mut body.stmts);
            body.stmts = stmts;
            body
        });
        let types = params.iter().map(|p| (p.ty, p.default.is_some()));
        self.funcs.push((types.collect(), result));
        Func {
            params,
            result,
            body,
        }
    }

    fn kind_of_variable(&mut self) -> Ty {
        if self.chance(12) {
            Ty::Fun
        } else {
            self.of(&DATA)
        }
    }

    /// The arguments of a call. Some that have a default are left out, and the
    /// others stand in any order.
    fn args(&mut self, func: usize, depth: u32) -> Vec<(usize, Expr)> {
        let params = self.funcs[func].0.clone();
        let mut left: Vec<usize> = Vec::new();
        for (n, (_, has_default)) in params.iter().enumerate() {
            if !has_default || self.chance(2) {
                left.push(n);
            }
        }
        let is_mixed = self.chance(3);
        let mut args = Vec::new();
        while !left.is_empty() {
            let next = if is_mixed { self.below(left.len()) } else { 0 };
            let n = left.remove(next);
            args.push((n, self.expr(params[n].0, Slot::Known, depth)));
        }
        args
    }

    // ── What is in reach ───────────────────────────────────────────────────

    fn visible(&self) -> Vec<Local> {
        let own = self.scope.iter().enumerate();
        let own = own.filter(|(n, local)| *n >= self.unit.first || !local.is_var);
        own.map(|(_, local)| *local).collect()
    }

    /// The locals of this type, and the fields of others that have it.
    fn reads(&self, ty: Ty) -> Vec<(Local, Vec<&'static str>)> {
        let mut found = Vec::new();
        for local in self.visible() {
            if local.ty == ty {
                found.push((local, Vec::new()));
            }
            for (name, own) in local.ty.fields() {
                if *own == ty {
                    found.push((local, vec![*name]));
                }
                for (inner, own) in own.fields() {
                    if *own == ty {
                        found.push((local, vec![*name, *inner]));
                    }
                }
            }
        }
        found
    }

    fn read(&mut self, reads: &[(Local, Vec<&'static str>)]) -> Expr {
        let (local, path) = &reads[self.below(reads.len())];
        let mut expr = node(local.ty, Kind::Local(local.name));
        for name in path {
            let fields = expr.ty.fields();
            let ty = fields.iter().find(|(field, _)| field == name);
            let ty = ty.expect("a field").1;
            expr = node(ty, Kind::Field(boxed(expr), name));
        }
        expr
    }

    // ── Expressions ────────────────────────────────────────────────────────

    /// Whether an expression of this type can be drawn there.
    fn can(&self, ty: Ty, slot: Slot) -> bool {
        slot == Slot::Known || has_literal(ty) || !self.reads(ty).is_empty()
    }

    fn expr(&mut self, ty: Ty, slot: Slot, depth: u32) -> Expr {
        self.expressions -= 1;
        if depth == 0 || self.expressions < 0 || self.chance(3) {
            return self.leaf(ty, slot);
        }
        // What the arms of something are.
        let inner = if slot == Slot::Operand {
            Slot::Exact
        } else {
            slot
        };
        let depth = depth - 1;
        match self.below(18) {
            0..5 => {}
            5 => {
                let before = self.scope.len();
                let cond = self.cond(depth);
                let mut then = self.block(ty, inner, 2, depth);
                self.scope.truncate(before);
                let mut otherwise = self.block(ty, inner, 2, depth);
                if self.chance(4) {
                    let is_first = self.chance(2);
                    if let Some(way) = self.way_out() {
                        let leaves = if is_first { &mut otherwise } else { &mut then };
                        leaves.value = None;
                        leaves.stmts.push(way);
                    }
                }
                return node(ty, Kind::If(boxed(cond), then, otherwise));
            }
            6 => return node(ty, Kind::Block(self.block(ty, inner, 3, depth))),
            7 => {
                if let Some(subject) = self.subject(depth) {
                    let arms =
                        self.arms(subject.ty, depth, |draw, depth| draw.expr(ty, inner, depth));
                    return node(ty, Kind::Match(boxed(subject), arms));
                }
            }
            // What is seen from outside, and changes what else is read here.
            8 | 9 if self.unit.may == May::All => {
                return node(ty, Kind::Block(self.noted(ty, inner)));
            }
            10 | 11 if self.unit.may >= May::Call => {
                let func = self.funcs.iter().position(|(_, result)| *result == ty);
                if let Some(func) = func {
                    return node(ty, Kind::Call(func, self.args(func, depth)));
                }
            }
            12 | 13 if self.unit.may >= May::Call => {
                // Its value has the type that it has inside.
                let own = if slot == Slot::Known { ty.simple() } else { ty };
                let body = self.lambda(Some((own, Slot::Exact)), |draw| {
                    let can = own != Ty::Fun && draw.can(own, Slot::Exact);
                    can.then(|| draw.block(own, Slot::Exact, 3, depth))
                });
                if let Some(body) = body {
                    return node(own, Kind::Apply(body));
                }
            }
            14..17 => {
                let operand = self.risky(ty, inner, depth);
                let kind = self.caught(operand, depth, |draw, depth| {
                    if draw.chance(6) {
                        return draw.throw(ty, depth);
                    }
                    draw.expr(ty, inner, depth)
                });
                return node(ty, kind);
            }
            17 if slot == Slot::Known && self.chance(3) => return self.throw(ty, depth),
            _ => {}
        }
        match self.of_type(ty, slot, depth) {
            Some(expr) => expr,
            None => self.leaf(ty, slot),
        }
    }

    fn leaf(&mut self, ty: Ty, slot: Slot) -> Expr {
        let mut reads = self.reads(ty);
        let more: &[Ty] = match (slot, ty) {
            (Slot::Known, Ty::Small) => &[Ty::Int],
            (Slot::Known, Ty::Few) => &[Ty::Ints],
            (Slot::Known, Ty::MaybeInt) => &[Ty::Int, Ty::Small],
            (Slot::Known, Ty::MaybeStr) => &[Ty::Str],
            (Slot::Known, Ty::MaybeItem) => &[Ty::Item],
            (Slot::Known, Ty::Wide) => &[Ty::Span],
            (Slot::Known | Slot::Operand, Ty::Int) => &[Ty::Small],
            (Slot::Known | Slot::Operand, Ty::Ints) => &[Ty::Few],
            _ => &[],
        };
        // A condition fails often enough.
        if !matches!(ty, Ty::Small | Ty::Few) || self.chance(4) {
            for &ty in more {
                reads.append(&mut self.reads(ty));
            }
        }
        let is_free = slot == Slot::Known || has_literal(ty);
        if !reads.is_empty() && (!is_free || !self.chance(4)) {
            return self.read(&reads);
        }
        if ty == Ty::MaybeInt && slot != Slot::Known {
            // `null` alone does not say its type.
            let key = node(Ty::Str, Kind::Str(self.of(&KEYS)));
            let ages = self.literal(Ty::Ages);
            return node(ty, Kind::Index(Box::new([ages, key])));
        }
        self.literal(ty)
    }

    fn literal(&mut self, ty: Ty) -> Expr {
        let kind = match ty {
            Ty::Int => Kind::Int(self.of(&NUMBERS[..])),
            Ty::Small => Kind::Int(self.of(&NUMBERS[..8])),
            Ty::Str => Kind::Str(self.of(&TEXTS)),
            Ty::Bool => Kind::Bool(self.below(2) == 0),
            Ty::Ints | Ty::Few | Ty::Texts | Ty::Rows => {
                let element = ty.element().expect("a list");
                let count = 1 + self.below(3);
                Kind::List((0..count).map(|_| self.literal(element)).collect())
            }
            Ty::Items => {
                let count = 1 + self.below(2);
                Kind::List((0..count).map(|_| self.literal(Ty::Item)).collect())
            }
            Ty::Ages => {
                let count = 1 + self.below(3);
                let entries = KEYS[..count].iter().rev();
                Kind::Map(entries.map(|key| (*key, self.literal(Ty::Int))).collect())
            }
            Ty::Item => {
                let mut fields = vec![
                    ("name", self.literal(Ty::Str)),
                    ("size", self.literal(Ty::Small)),
                    ("xs", self.literal(Ty::Ints)),
                ];
                if self.chance(2) {
                    fields.push((NOTE, self.literal(Ty::Str)));
                }
                Kind::Record(None, fields)
            }
            Ty::Span => {
                let low = [1, 0, 2][self.below(3)];
                let high = [3, 10, 49][self.below(3)];
                let int = |n| node(Ty::Int, Kind::Int(n));
                Kind::Record(None, vec![("low", int(low)), ("high", int(high))])
            }
            Ty::Crate => {
                let fields = ty.fields().iter();
                let fields = fields.map(|(name, ty)| (*name, self.literal(*ty)));
                Kind::Record(None, fields.collect())
            }
            Ty::Shape => {
                let case = self.below(3);
                let fields = CASES[case].1.iter();
                Kind::Case(case, fields.map(|(_, ty)| self.literal(*ty)).collect())
            }
            Ty::MaybeInt | Ty::MaybeStr | Ty::MaybeItem => {
                let some = match ty {
                    Ty::MaybeInt => Ty::Int,
                    Ty::MaybeStr => Ty::Str,
                    _ => Ty::Item,
                };
                if self.chance(3) {
                    return self.literal(some);
                }
                Kind::Null
            }
            Ty::Wide => {
                let int = |n| node(Ty::Int, Kind::Int(n));
                Kind::Record(None, vec![("high", int(3)), ("low", int(1))])
            }
            Ty::Fun => {
                let param = self.name();
                Kind::Lambda(param, boxed(node(Ty::Int, Kind::Local(param))))
            }
            Ty::Error => match self.below(3) {
                0 => Kind::Error(E::Gone, Vec::new()),
                1 => {
                    let fields = vec![self.literal(Ty::Str), self.literal(Ty::Int)];
                    Kind::Error(E::Refused, fields)
                }
                _ => Kind::Error(E::Forbidden, vec![self.literal(Ty::Str)]),
            },
        };
        let own = match ty {
            Ty::Small => Ty::Int,
            Ty::Few => Ty::Ints,
            other => other,
        };
        node(own, kind)
    }

    /// Something that is made in a way of its own for each type.
    fn of_type(&mut self, ty: Ty, slot: Slot, depth: u32) -> Option<Expr> {
        use Slot::{Exact, Known, Operand};
        let kind = match ty {
            Ty::Int => match self.below(15) {
                0..3 => {
                    let ops = [Op::Add, Op::Sub, Op::Add, Op::Mul, Op::Rem, Op::Div];
                    let op = self.of(&ops);
                    Kind::Arith(op, self.pair(Ty::Int, Operand, depth))
                }
                3 => Kind::Len(boxed({
                    let ty = self.of(&[Ty::Ints, Ty::Str, Ty::Ages, Ty::Texts]);
                    self.expr(ty, Exact, depth)
                })),
                4 => {
                    let xs = self.expr(Ty::Ints, Operand, depth);
                    Kind::Index(Box::new([xs, self.index(depth)]))
                }
                5 => {
                    let first = self.expr(Ty::MaybeInt, Exact, depth);
                    let second = if self.chance(4) {
                        self.throw(Ty::Int, depth)
                    } else {
                        self.expr(Ty::Int, Exact, depth)
                    };
                    Kind::OrElse(Box::new([first, second]))
                }
                6 => Kind::Neg(boxed(self.expr(Ty::Int, Exact, depth))),
                _ if self.unit.may == May::Give => return None,
                7 | 8 => {
                    let funs = self.reads(Ty::Fun);
                    if funs.is_empty() {
                        return None;
                    }
                    let of = funs[self.below(funs.len())].0.name;
                    Kind::CallLocal(of, boxed(self.expr(Ty::Int, Known, depth)))
                }
                9 if slot != Known => {
                    let x = self.expr(Ty::Int, Exact, depth);
                    Kind::Twice(Box::new([x, self.expr(Ty::Fun, Known, depth)]))
                }
                10 => Kind::Context(1),
                13 | 14 if self.unit.may == May::All => self.send(depth),
                _ => {
                    let is_small = slot != Exact && self.chance(2);
                    let ty = if is_small { Ty::Small } else { Ty::Int };
                    let text = if self.chance(5) {
                        self.expr(Ty::Str, Exact, depth)
                    } else {
                        node(Ty::Str, Kind::Str(self.of(&DIGITS)))
                    };
                    return Some(node(ty, Kind::Parse(ty, boxed(text))));
                }
            },
            Ty::Fun => return Some(self.function(slot, depth)),
            Ty::Str => match self.below(7) {
                0 => Kind::Concat(self.pair(Ty::Str, Exact, depth)),
                1 | 2 => {
                    let mut parts = Vec::new();
                    for _ in 0..1 + self.below(3) {
                        let ty = self.of(&[Ty::Int, Ty::Str]);
                        parts.push(Err(self.expr(ty, Exact, depth)));
                        parts.push(Ok(self.of(&["-", " ", "é"])));
                    }
                    Kind::Template(parts)
                }
                3 => {
                    let xs = self.expr(Ty::Texts, Exact, depth);
                    Kind::Index(Box::new([xs, self.index(depth)]))
                }
                _ if self.can(Ty::MaybeStr, Exact) => {
                    let first = self.expr(Ty::MaybeStr, Exact, depth);
                    let second = self.expr(Ty::Str, Exact, depth);
                    Kind::OrElse(Box::new([first, second]))
                }
                5 if self.unit.may >= May::Call => {
                    Kind::Fetch(boxed(self.expr(Ty::Str, Exact, depth)))
                }
                6 if self.unit.may >= May::Call => Kind::Context(0),
                _ => return None,
            },
            Ty::Bool => self.test(depth),
            Ty::Ints | Ty::Texts | Ty::Rows => match self.below(5) {
                0 | 1 => {
                    let element = ty.element().expect("a list");
                    let count = 1 + self.below(4);
                    let items = (0..count).map(|_| self.expr(element, Exact, depth));
                    Kind::List(items.collect())
                }
                2 => {
                    let xs = self.expr(ty, Exact, depth);
                    let (from, to) = if self.chance(6) {
                        let [from, to] = *self.pair(Ty::Int, Operand, 0);
                        (from, to)
                    } else {
                        let int = |n| node(Ty::Int, Kind::Int(n));
                        (int(0), int(self.below(2) as i64))
                    };
                    let is_empty = matches!(to.kind, Kind::Int(0));
                    let inclusive = is_empty && self.chance(2);
                    Kind::Slice(Box::new([xs, from, to]), inclusive)
                }
                3 if ty == Ty::Ints && self.unit.may >= May::Call => {
                    let xs = self.expr(Ty::Ints, Exact, depth);
                    Kind::Mapped(Box::new([xs, self.function(Exact, depth)]))
                }
                _ if ty == Ty::Ints => {
                    let rows = self.expr(Ty::Rows, Exact, depth);
                    Kind::Index(Box::new([rows, self.index(depth)]))
                }
                _ => return None,
            },
            Ty::Ages => {
                let count = 1 + self.below(3);
                let first = self.below(2);
                let keys = KEYS.iter().skip(first).take(count).rev();
                Kind::Map(
                    keys.map(|key| (*key, self.expr(Ty::Int, Exact, depth)))
                        .collect(),
                )
            }
            Ty::Items if slot == Known => {
                let count = 1 + self.below(3);
                let items = (0..count).map(|_| self.expr(Ty::Item, Known, depth));
                Kind::List(items.collect())
            }
            Ty::Item if !self.reads(Ty::Items).is_empty() && self.chance(3) => {
                let xs = self.expr(Ty::Items, Exact, 0);
                Kind::Index(Box::new([xs, self.index(depth)]))
            }
            Ty::Item | Ty::Span | Ty::Crate | Ty::Wide if slot == Known => self.record(ty, depth),
            Ty::Shape => {
                let case = self.below(CASES.len());
                let fields = CASES[case].1.iter();
                let values = fields.map(|(_, ty)| self.expr(*ty, Known, depth));
                Kind::Case(case, values.collect())
            }
            Ty::MaybeInt => {
                let lists = self.places(|ty| matches!(ty, Ty::Ints | Ty::Few));
                if !lists.is_empty() && self.chance(2) {
                    Kind::Pop(self.place(&lists, depth))
                } else {
                    let ages = self.expr(Ty::Ages, Exact, depth);
                    let key = self.key(depth);
                    Kind::Index(Box::new([ages, key]))
                }
            }
            Ty::MaybeStr if self.can(Ty::MaybeItem, Exact) => {
                let item = self.expr(Ty::MaybeItem, Exact, depth);
                Kind::Safe(boxed(item), self.of(&["name", NOTE]))
            }
            // Something that has to hold.
            Ty::Small if slot == Known => {
                let value = self.of_type(Ty::Int, Exact, depth)?;
                // A literal that does not hold is refused when it is checked.
                return match &value.kind {
                    Kind::Neg(inner) if matches!(inner.kind, Kind::Int(_)) => None,
                    _ => Some(value),
                };
            }
            Ty::Few if slot == Known => return self.of_type(Ty::Ints, Exact, depth),
            Ty::MaybeItem if slot == Known => return self.of_type(Ty::Item, Known, depth),
            Ty::Error if slot == Known => match self.below(3) {
                0 => Kind::Error(E::Gone, Vec::new()),
                1 => {
                    let message = self.expr(Ty::Str, Known, depth);
                    let by = self.expr(Ty::Int, Known, depth);
                    Kind::Error(E::Refused, vec![message, by])
                }
                _ => Kind::Error(E::Forbidden, vec![self.expr(Ty::Str, Known, depth)]),
            },
            _ => return None,
        };
        Some(node(ty, kind))
    }

    /// Two operands. Often it can be seen which one is evaluated first, or the
    /// second one changes what the first one reads.
    fn pair(&mut self, ty: Ty, slot: Slot, depth: u32) -> Box<[Expr; 2]> {
        if depth > 0 && self.unit.may == May::All && self.chance(5) {
            let first = node(ty, Kind::Block(self.noted(ty, Slot::Exact)));
            let second = Kind::Block(self.noted(ty, Slot::Exact));
            return Box::new([first, node(ty, second)]);
        }
        let own = self.reads(ty).into_iter();
        let own: Vec<_> = own.filter(|(local, _)| local.is_var).collect();
        if depth > 0 && self.unit.may == May::All && !own.is_empty() && self.chance(6) {
            let (var, path) = own[self.below(own.len())].clone();
            let value = self.leaf(var.ty, Slot::Known);
            self.hold(var.name);
            let place = Place {
                root: var.name,
                root_ty: var.ty,
                steps: Vec::new(),
            };
            let block = Block {
                stmts: vec![stmt(S::Assign(place, None, value))],
                value: Some(boxed(self.leaf(ty, Slot::Exact))),
            };
            let first = self.read(&[(var, path)]);
            return Box::new([first, node(ty, Kind::Block(block))]);
        }
        let first = self.expr(ty, slot, depth);
        Box::new([first, self.expr(ty, slot, depth)])
    }

    /// An index, which is often one of the first ones.
    fn index(&mut self, depth: u32) -> Expr {
        match self.below(16) {
            0..14 => node(Ty::Int, Kind::Int(0)),
            14 => node(Ty::Int, Kind::Int(1)),
            _ => self.expr(Ty::Int, Slot::Known, depth),
        }
    }

    fn key(&mut self, depth: u32) -> Expr {
        if self.chance(3) {
            return self.expr(Ty::Str, Slot::Known, depth);
        }
        node(Ty::Str, Kind::Str(self.of(&KEYS)))
    }

    /// A record, or one with some fields of another. The fields stand in any
    /// order.
    fn record(&mut self, ty: Ty, depth: u32) -> Kind {
        let mut fields: Vec<_> = ty.fields().to_vec();
        let mut others = vec![ty];
        if ty == Ty::Wide {
            others.push(Ty::Span);
        }
        others.retain(|&ty| !self.reads(ty).is_empty());
        let from = !others.is_empty() && self.chance(2);
        let from = from.then(|| self.of(&others));
        let has: Vec<&str> = from.map_or(Vec::new(), |ty| {
            ty.fields().iter().map(|(name, _)| *name).collect()
        });
        let from = from.map(|ty| boxed(self.expr(ty, Slot::Exact, 0)));
        let mut given = Vec::new();
        while !fields.is_empty() {
            let at = self.below(fields.len());
            let (name, ty) = fields.remove(at);
            let can_be = has.contains(&name) || name == NOTE || name == BY;
            let is_left_out = can_be && self.chance(2);
            if !is_left_out {
                let ty = if name == NOTE { Ty::Str } else { ty };
                given.push((name, self.expr(ty, Slot::Known, depth)));
            }
        }
        Kind::Record(from, given)
    }

    /// Something that is true or not.
    fn test(&mut self, depth: u32) -> Kind {
        use Slot::{Exact, Operand};
        match self.below(11) {
            0..3 => {
                let cmp = [Cmp::Lt, Cmp::Le, Cmp::Gt, Cmp::Ge, Cmp::Eq, Cmp::Ne];
                let cmp = self.of(&cmp);
                let ty = self.of(&[Ty::Int, Ty::Int, Ty::Str]);
                Kind::Compare(cmp, self.pair(ty, Exact, depth))
            }
            3 => {
                let types = [
                    Ty::Ints,
                    Ty::Shape,
                    Ty::Ages,
                    Ty::Item,
                    Ty::Span,
                    Ty::Rows,
                    Ty::MaybeInt,
                    Ty::MaybeStr,
                    Ty::Bool,
                ];
                let mut ty = self.of(&types);
                if !self.can(ty, Exact) {
                    ty = Ty::Ints;
                }
                let cmp = self.of(&[Cmp::Eq, Cmp::Ne]);
                Kind::Compare(cmp, self.pair(ty, Exact, depth))
            }
            4 => {
                let mut ty = self.of(&[Ty::MaybeInt, Ty::MaybeStr, Ty::MaybeItem]);
                if !self.can(ty, Exact) {
                    ty = Ty::MaybeInt;
                }
                let value = self.expr(ty, Exact, depth);
                Kind::IsNull(boxed(value), self.chance(2))
            }
            5 => Kind::And(self.pair(Ty::Bool, Exact, depth)),
            6 => Kind::Or(self.pair(Ty::Bool, Exact, depth)),
            7 => Kind::Not(boxed(self.expr(Ty::Bool, Exact, depth))),
            8 => {
                let (x, xs) = self.of(&[
                    (Ty::Int, Ty::Ints),
                    (Ty::Str, Ty::Texts),
                    (Ty::Str, Ty::Ages),
                    (Ty::Ints, Ty::Rows),
                ]);
                let x = self.expr(x, Exact, depth);
                Kind::In(Box::new([x, self.expr(xs, Exact, depth)]))
            }
            9 => {
                let x = self.expr(Ty::Int, Operand, depth);
                let low = self.expr(Ty::Int, Operand, depth);
                let high = self.expr(Ty::Int, Operand, depth);
                Kind::Between(Box::new([x, low, high]), self.chance(2))
            }
            _ => match self.subject(depth) {
                Some(subject) => {
                    let pat = self.pattern(subject.ty, 2, false);
                    Kind::Is(boxed(subject), pat)
                }
                None => Kind::Bool(self.chance(2)),
            },
        }
    }

    // ── Patterns ───────────────────────────────────────────────────────────

    /// What a pattern takes apart.
    fn subject(&mut self, depth: u32) -> Option<Expr> {
        let types = [
            Ty::Int,
            Ty::Shape,
            Ty::Str,
            Ty::Ints,
            Ty::MaybeInt,
            Ty::Item,
            Ty::MaybeStr,
            Ty::MaybeItem,
            Ty::Rows,
            Ty::Span,
            Ty::Items,
            Ty::Crate,
            Ty::Wide,
            Ty::Error,
        ];
        let ty = self.of(&types);
        let can = self.can(ty, Slot::Exact);
        can.then(|| self.expr(ty, Slot::Exact, depth))
    }

    /// Arms that take every value. The names of each are in reach in its guard
    /// and in its body.
    fn arms(
        &mut self,
        ty: Ty,
        depth: u32,
        mut body: impl FnMut(&mut Self, u32) -> Expr,
    ) -> Vec<Arm> {
        let mut arms = Vec::new();
        let depth = depth.min(2);
        for n in (0..1 + self.below(5)).rev() {
            let before = self.scope.len();
            let pat = match n {
                0 if self.chance(2) => Pat::Bind(self.declare(ty, false)),
                0 => Pat::Any,
                _ => self.pattern(ty, 2, true),
            };
            let guard = n > 0 && self.chance(3);
            let guard = guard.then(|| self.cond(depth));
            let body = body(self, depth);
            self.scope.truncate(before);
            arms.push(Arm { pat, guard, body });
        }
        arms
    }

    fn pattern(&mut self, ty: Ty, depth: u32, binds: bool) -> Pat {
        if binds && self.chance(4) {
            return Pat::Bind(self.declare(ty, false));
        }
        let some = match ty {
            Ty::MaybeInt => Ty::Int,
            Ty::MaybeStr => Ty::Str,
            Ty::MaybeItem => Ty::Item,
            other => other,
        };
        if some != ty && self.chance(3) {
            return Pat::Null;
        }
        let depth = depth.saturating_sub(1);
        match some {
            Ty::Int | Ty::Small if self.chance(3) => Pat::Or(vec![
                Pat::Int(self.of(&NUMBERS[..8])),
                self.range(),
                Pat::Int(self.of(&NUMBERS[..8])),
            ]),
            Ty::Int if self.chance(5) => Pat::Int(-1),
            Ty::Int | Ty::Small if self.chance(2) => self.range(),
            Ty::Int | Ty::Small => Pat::Int(self.of(&NUMBERS[..8])),
            Ty::Str if self.chance(3) => {
                Pat::Or(vec![Pat::Str(self.of(&TEXTS)), Pat::Str(self.of(&TEXTS))])
            }
            Ty::Str => Pat::Str(self.of(&TEXTS)),
            Ty::Error => self.error_pattern(depth, binds),
            Ty::Shape if binds && self.chance(4) => {
                let name = self.declare(Ty::Int, false);
                let circle = Pat::Case(1, vec![("radius", Pat::Bind(name))]);
                Pat::Or(vec![circle, Pat::Case(2, vec![("high", Pat::Bind(name))])])
            }
            Ty::Shape => {
                let case = self.below(CASES.len());
                Pat::Case(case, self.field_patterns(CASES[case].1, depth, binds))
            }
            Ty::Item | Ty::Span | Ty::Wide | Ty::Crate if depth > 0 => {
                let mut fields = self.field_patterns(some.fields(), depth, binds);
                if fields.is_empty() {
                    let (name, ty) = some.fields()[1];
                    fields.push((name, self.pattern(ty, depth, binds)));
                }
                Pat::Record(some, fields)
            }
            Ty::Ints | Ty::Few | Ty::Texts | Ty::Rows | Ty::Items if depth > 0 => {
                self.list_pattern(some.element().expect("a list"), depth, binds)
            }
            _ => Pat::Any,
        }
    }

    /// An error, or two of them with one name.
    fn error_pattern(&mut self, depth: u32, binds: bool) -> Pat {
        if binds && self.chance(5) {
            let name = self.declare(Ty::Str, false);
            let refused = Pat::Error(E::Refused, vec![("message", Pat::Bind(name))]);
            let forbidden = Pat::Error(E::Forbidden, vec![("message", Pat::Bind(name))]);
            return Pat::Or(vec![refused, forbidden]);
        }
        let error = self.of(&[E::Gone, E::Refused, E::Invalid, E::Forbidden]);
        Pat::Error(error, self.field_patterns(error.fields(), depth, binds))
    }

    /// What a `catch` tries against an error or a fault.
    fn thrown_pattern(&mut self) -> Pat {
        match self.below(10) {
            0..4 => self.error_pattern(2, true),
            4 => Pat::Bind(self.declare(Ty::Error, false)),
            5 => Pat::Any,
            6 => Pat::Fault(None),
            7 => {
                let name = match self.below(2) {
                    0 => Pat::Bind(self.declare(Ty::Str, false)),
                    _ => Pat::Str(self.of(&FAULTS)),
                };
                Pat::Fault(Some(Box::new(name)))
            }
            8 => {
                let name = self.declare(Ty::Str, false);
                let refused = Pat::Error(E::Refused, vec![("message", Pat::Bind(name))]);
                let fault = Pat::Fault(Some(Box::new(Pat::Bind(name))));
                let mut sides = vec![refused, fault];
                if self.chance(2) {
                    sides.swap(0, 1);
                }
                Pat::Or(sides)
            }
            _ => {
                let error = self.error_pattern(0, false);
                Pat::Or(vec![
                    error,
                    Pat::Fault(None),
                    Pat::Error(E::Invalid, Vec::new()),
                ])
            }
        }
    }

    fn list_pattern(&mut self, element: Ty, depth: u32, binds: bool) -> Pat {
        let count = self.below(4);
        let items = (0..count).map(|_| self.pattern(element, depth, binds));
        let items = items.collect();
        let rest = match self.below(3) {
            0 => None,
            1 if binds => {
                let list = match element {
                    Ty::Int => Ty::Ints,
                    Ty::Str => Ty::Texts,
                    Ty::Ints => Ty::Rows,
                    Ty::Item => Ty::Items,
                    other => panic!("no list of {other:?}"),
                };
                Some(Some(self.declare(list, false)))
            }
            _ => Some(None),
        };
        Pat::List(items, rest)
    }

    fn range(&mut self) -> Pat {
        let low = self.of(&[0, 1, 5, -3]);
        Pat::Range(low, low + 1 + self.below(9) as i64, self.chance(2))
    }

    fn field_patterns(
        &mut self,
        fields: &'static [(&'static str, Ty)],
        depth: u32,
        binds: bool,
    ) -> Vec<(&'static str, Pat)> {
        let mut own = Vec::new();
        for &(name, ty) in fields {
            if self.chance(2) {
                // In a test an optional field is there.
                let ty = if name == NOTE { Ty::Str } else { ty };
                own.push((name, self.pattern(ty, depth, binds)));
            }
        }
        own
    }

    // ── Places ─────────────────────────────────────────────────────────────

    /// The steps from each variable to something of a type that is wanted.
    fn places(&self, is_wanted: impl Fn(Ty) -> bool) -> Vec<(Local, Vec<Hop>)> {
        let mut found = Vec::new();
        if self.unit.may != May::All {
            return found;
        }
        let own = self.scope[self.unit.first..].iter();
        for local in own.filter(|local| local.is_var) {
            let mut open = vec![(local.ty, Vec::new())];
            while let Some((ty, hops)) = open.pop() {
                if is_wanted(ty) {
                    found.push((*local, hops.clone()));
                }
                let next = |hop| {
                    let mut hops: Vec<Hop> = hops.clone();
                    hops.push(hop);
                    hops
                };
                for &field in ty.fields() {
                    open.push((field.1, next(Hop::Field(ty, field))));
                }
                if let Some(element) = ty.element() {
                    open.push((element, next(Hop::Element(element))));
                }
            }
        }
        found
    }

    /// Notes that something is assigned here.
    fn hold(&mut self, name: Name) {
        if self.unit.is_deferred {
            self.held.push(name);
        }
    }

    fn place(&mut self, places: &[(Local, Vec<Hop>)], depth: u32) -> Place {
        let (local, hops) = &places[self.below(places.len())];
        self.hold(local.name);
        let steps = hops.iter().map(|hop| match *hop {
            Hop::Field(ty, field) => Step::Field(ty, field),
            Hop::Element(ty) => Step::Element(self.index(depth), ty),
        });
        Place {
            root: local.name,
            root_ty: local.ty,
            steps: steps.collect(),
        }
    }

    // ── Statements ─────────────────────────────────────────────────────────

    fn block(&mut self, ty: Ty, slot: Slot, most: usize, depth: u32) -> Block {
        let before = self.scope.len();
        let stmts = self.stmts(most, depth);
        let value = Some(boxed(self.expr(ty, slot, depth)));
        self.scope.truncate(before);
        Block { stmts, value }
    }

    /// The body of a statement.
    fn body(&mut self, depth: u32) -> Block {
        let before = self.scope.len();
        let mut stmts = self.stmts(4, depth);
        if self.chance(8) {
            stmts.extend(self.way_out());
        }
        self.scope.truncate(before);
        Block { stmts, value: None }
    }

    /// Something that is written down or changed, and then a value.
    fn noted(&mut self, ty: Ty, slot: Slot) -> Block {
        self.statements -= 1;
        let is_plain = |ty: Ty| ty.fields().is_empty() && ty.element().is_none();
        let kind = self.below(7);
        if kind == 6 {
            let what = self.below(SENDERS.len());
            let text = node(Ty::Str, Kind::Str(self.of(&TEXTS)));
            let sent = node(Ty::Int, Kind::Send(what, boxed(text)));
            let value = Some(boxed(self.leaf(ty, slot)));
            let stmts = vec![stmt(S::Unused(sent))];
            return Block { stmts, value };
        }
        let places = match kind {
            0..3 => Vec::new(),
            3 => {
                let mut places = self.places(is_plain);
                places.retain(|(_, hops)| hops.is_empty());
                places
            }
            4 => self.places(|_| true),
            _ => self.places(|ty| ty.element().is_some()),
        };
        let first = if places.is_empty() {
            let n = self.below(100) as i64;
            S::Log(Ty::Int, node(Ty::Int, Kind::Int(n)))
        } else {
            let place = self.place(&places, 0);
            match place.ty().element() {
                Some(element) if kind == 5 => {
                    let value = self.leaf(element, Slot::Known);
                    S::Push(place, value)
                }
                _ => {
                    let value = self.leaf(place.ty(), Slot::Known);
                    S::Assign(place, None, value)
                }
            }
        };
        let value = Some(boxed(self.leaf(ty, slot)));
        Block {
            stmts: vec![stmt(first)],
            value,
        }
    }

    fn stmts(&mut self, most: usize, depth: u32) -> Vec<Stmt> {
        let count = self.below(most + 1);
        let mut stmts = Vec::new();
        for _ in 0..count {
            self.statements -= 1;
            if self.statements < 0 || self.unit.may != May::All {
                break;
            }
            if self.chance(10) {
                self.begun(&mut stmts);
            } else {
                stmts.push(self.stmt(depth));
            }
        }
        stmts
    }

    /// A variable that begins with what a name holds and is changed. Then the
    /// name is told, which nothing has changed.
    fn begun(&mut self, stmts: &mut Vec<Stmt>) {
        let names = self.visible();
        let names: Vec<Local> = names.into_iter().filter(|x| x.ty != Ty::Fun).collect();
        if names.is_empty() {
            return;
        }
        let Local { name, ty, .. } = names[self.below(names.len())];
        let root = self.declare(ty, true);
        let place = Place {
            root,
            root_ty: ty,
            steps: Vec::new(),
        };
        let other = self.leaf(ty, Slot::Known);
        let begins = node(ty, Kind::Local(name));
        stmts.push(stmt(S::Var(root, ty, begins)));
        stmts.push(stmt(S::Assign(place, None, other)));
        stmts.push(stmt(S::Log(ty, node(ty, Kind::Local(name)))));
    }

    fn variable(&mut self, is_var: bool) -> Stmt {
        let ty = self.kind_of_variable();
        let value = self.expr(ty, Slot::Known, 2);
        let name = self.declare(ty, is_var);
        stmt(if is_var {
            S::Var(name, ty, value)
        } else {
            S::Let(name, ty, value)
        })
    }

    /// Writes down what a name holds.
    fn log(&mut self, depth: u32) -> Stmt {
        let locals = self.visible();
        let told: Vec<Local> = locals.into_iter().filter(|x| x.ty != Ty::Fun).collect();
        if told.is_empty() || self.chance(4) {
            // Who tells it takes any of the base.
            let ty = self.of(&DATA).base();
            let value = self.expr(ty, Slot::Known, depth);
            return stmt(S::Log(ty, value));
        }
        let local = told[told.len() - 1 - self.below(told.len())];
        stmt(S::Log(local.ty, node(local.ty, Kind::Local(local.name))))
    }

    // ── Failures ───────────────────────────────────────────────────────────

    /// Throws an error, where something of this type stands.
    fn throw(&mut self, ty: Ty, depth: u32) -> Expr {
        let known = self.reads(Ty::Error);
        let thrown = if !known.is_empty() && self.chance(2) {
            self.read(&known)
        } else {
            let depth = depth.min(1);
            match self.of_type(Ty::Error, Slot::Known, depth) {
                Some(error) if depth > 0 => error,
                _ => self.literal(Ty::Error),
            }
        };
        node(ty, Kind::Throw(boxed(thrown)))
    }

    fn send(&mut self, depth: u32) -> Kind {
        let what = self.below(SENDERS.len());
        let text = self.expr(Ty::Str, Slot::Known, depth.min(1));
        Kind::Send(what, boxed(text))
    }

    /// Something that may well fail, and has often done something before.
    fn risky(&mut self, ty: Ty, slot: Slot, depth: u32) -> Expr {
        let before = self.scope.len();
        let mut stmts = match self.below(3) {
            0 => return self.expr(ty, slot, depth),
            1 => Vec::new(),
            _ => self.stmts(3, depth),
        };
        if self.unit.may == May::All && self.chance(3) {
            stmts.push(self.log(0));
        }
        let cond = self.expr(Ty::Bool, Slot::Exact, depth.min(1));
        let thrown = self.throw(ty, depth);
        let (then, otherwise) = (
            Block {
                stmts: Vec::new(),
                value: Some(boxed(thrown)),
            },
            self.block(ty, slot, 1, depth),
        );
        let value = node(ty, Kind::If(boxed(cond), then, otherwise));
        self.scope.truncate(before);
        let value = Some(boxed(value));
        node(ty, Kind::Block(Block { stmts, value }))
    }

    /// Takes what the operand throws, or some of it. The names of each arm are in
    /// reach in its guard and in its body.
    fn caught(
        &mut self,
        operand: Expr,
        depth: u32,
        mut body: impl FnMut(&mut Self, u32) -> Expr,
    ) -> Kind {
        let depth = depth.min(2);
        let before = self.scope.len();
        let handler = match self.below(5) {
            0 => Handler::All(None, boxed(body(self, depth))),
            1 | 2 => {
                let name = self.declare(Ty::Error, false);
                Handler::All(Some(name), boxed(body(self, depth)))
            }
            _ => {
                let mut arms = Vec::new();
                for _ in 0..1 + self.below(4) {
                    let pat = self.thrown_pattern();
                    let guard = self.chance(4).then(|| self.cond(depth));
                    let body = body(self, depth);
                    self.scope.truncate(before);
                    arms.push(Arm { pat, guard, body });
                }
                Handler::Arms(arms)
            }
        };
        self.scope.truncate(before);
        Kind::Catch(boxed(operand), handler)
    }

    /// The body of an arm of a statement, or its operand. Without anything in it,
    /// it would be a record.
    fn lines(&mut self, depth: u32) -> Expr {
        let mut body = self.body(depth);
        if body.stmts.is_empty() {
            let one = node(Ty::Int, Kind::Int(1));
            body.stmts.push(stmt(S::Log(Ty::Int, one)));
        }
        node(Ty::Int, Kind::Block(body))
    }

    /// What must hold. The statements behind it have the names of the condition,
    /// and what is thrown has not.
    fn require(&mut self, depth: u32) -> S {
        let otherwise = match self.below(5) {
            0 | 1 => Otherwise::Message(self.expr(Ty::Str, Slot::Exact, depth)),
            2 => Otherwise::Bare,
            _ => match self.throw(Ty::Error, depth).kind {
                Kind::Throw(error) => Otherwise::Error(*error),
                other => panic!("{other:?} is thrown"),
            },
        };
        if !matches!(otherwise, Otherwise::Bare) {
            return S::Require(self.cond(depth), otherwise);
        }
        // It has to ask a context.
        let cmp = self.of(&[Cmp::Ge, Cmp::Gt, Cmp::Ne]);
        let width = node(Ty::Int, Kind::Context(1));
        let low = node(Ty::Int, Kind::Int(self.of(&[1, 2, 3])));
        let asked = node(Ty::Bool, Kind::Compare(cmp, Box::new([width, low])));
        S::Require(asked, Otherwise::Bare)
    }

    /// Registers something for the end of the function. It can change what is in
    /// reach, and fail; nothing in it can leave the function or a loop.
    fn defer(&mut self, depth: u32) -> S {
        let unit = Unit {
            result: None,
            loops: 0,
            is_deferred: true,
            ..self.unit
        };
        let expr = self.within(unit, |draw| {
            if draw.chance(8) {
                return draw.expr(Ty::Int, Slot::Exact, depth);
            }
            let mut stmts = draw.stmts(3, depth);
            if stmts.is_empty() || draw.chance(2) {
                stmts.push(draw.log(depth.min(1)));
            }
            match draw.below(24) {
                20..23 => stmts.push(stmt(S::Unused(draw.throw(Ty::Int, depth)))),
                23 => stmts.push(stmt(S::Stall)),
                _ => {}
            }
            node(Ty::Int, Kind::Block(Block { stmts, value: None }))
        });
        for local in &mut self.scope {
            local.is_held |= self.held.contains(&local.name);
        }
        S::Defer(expr)
    }

    /// Leaves the loop or the function, where that can be.
    fn way_out(&mut self) -> Option<Stmt> {
        if self.unit.may != May::All {
            return None;
        }
        Some(stmt(match (self.below(4), self.unit.result) {
            (3, _) => S::Unused(self.throw(Ty::Int, 1)),
            (1, _) if self.unit.loops > 0 => S::Continue,
            (2, _) if self.unit.loops > 0 => S::Break,
            (_, Some((ty, slot))) if self.can(ty, slot) => S::Return(self.expr(ty, slot, 1)),
            _ => return None,
        }))
    }

    /// Something that is true or not. The names that it binds are in reach.
    fn cond(&mut self, depth: u32) -> Expr {
        match self.subject(depth) {
            Some(subject) if self.chance(2) => {
                let pat = self.pattern(subject.ty, 3, true);
                let is = node(Ty::Bool, Kind::Is(boxed(subject), pat));
                if self.chance(2) {
                    return is;
                }
                let more = self.expr(Ty::Bool, Slot::Exact, depth);
                let both = node(Ty::Bool, Kind::And(Box::new([is, more])));
                match self.subject(depth) {
                    Some(subject) if self.chance(3) => {
                        let pat = self.pattern(subject.ty, 2, true);
                        let last = node(Ty::Bool, Kind::Is(boxed(subject), pat));
                        node(Ty::Bool, Kind::And(Box::new([both, last])))
                    }
                    _ => both,
                }
            }
            _ => self.expr(Ty::Bool, Slot::Exact, depth),
        }
    }

    /// A function of the program, or a lambda whose parameter is written with
    /// its type and whose value stands in such a slot.
    fn function(&mut self, slot: Slot, depth: u32) -> Expr {
        let is_one = |(params, result): &(Vec<(Ty, bool)>, Ty)| {
            *result == Ty::Int && matches!(params[..], [(Ty::Int, _)])
        };
        let func = self.funcs.iter().position(is_one);
        if let Some(func) = func.filter(|_| self.chance(2)) {
            return node(Ty::Fun, Kind::Func(func));
        }
        let (param, body) = self.lambda(Some((Ty::Int, slot)), |draw| {
            let param = draw.declare(Ty::Int, false);
            (param, draw.expr(Ty::Int, slot, depth.min(2)))
        });
        node(Ty::Fun, Kind::Lambda(param, boxed(body)))
    }

    /// Draws the body of a loop.
    fn looped<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> T {
        let can_be_left = u32::from(!self.unit.is_deferred);
        self.loops += 1;
        self.unit.loops += can_be_left;
        let body = body(self);
        self.loops -= 1;
        self.unit.loops -= can_be_left;
        body
    }

    /// A loop with a variable that deferred code tells, and may change, and that is
    /// changed behind that. Then something may leave the loop or the function, out
    /// of a `catch` too that has sent something.
    fn kept(&mut self, depth: u32) -> S {
        let before = self.scope.len();
        let int = |n| node(Ty::Int, Kind::Int(n));
        let ends = Box::new([int(0), int(self.of(&[2, 1, 3]))]);
        let pass = self.declare(Ty::Int, false);
        let stmts = self.looped(|draw| {
            let ty = draw.of(&[Ty::Int, Ty::Ints, Ty::Str, Ty::Item, Ty::MaybeInt]);
            let value = draw.leaf(ty, Slot::Known);
            let root = draw.declare(ty, true);
            let mut stmts = vec![stmt(S::Var(root, ty, value))];
            let told = S::Log(ty, node(ty, Kind::Local(root)));
            let told = Block {
                stmts: vec![stmt(told)],
                value: None,
            };
            stmts.push(stmt(S::Defer(node(Ty::Int, Kind::Block(told)))));
            if draw.chance(2) {
                stmts.push(stmt(draw.defer(depth)));
            }
            let value = draw.leaf(ty, Slot::Known);
            let place = Place {
                root,
                root_ty: ty,
                steps: Vec::new(),
            };
            stmts.push(stmt(S::Assign(place, None, value)));
            let last = int(draw.below(3) as i64);
            let is_last = [node(Ty::Int, Kind::Local(pass)), last];
            let is_last = node(Ty::Bool, Kind::Compare(Cmp::Eq, Box::new(is_last)));
            let mut leaves = Block::default();
            leaves.stmts.push(draw.log(0));
            leaves.stmts.extend(draw.way_out());
            let leaves = stmt(S::If(is_last, leaves, None));
            if draw.chance(2) {
                stmts.push(leaves);
            } else {
                let sent = node(Ty::Int, draw.send(0));
                let operand = Block {
                    stmts: vec![stmt(S::Unused(sent)), leaves],
                    value: None,
                };
                let operand = node(Ty::Int, Kind::Block(operand));
                let caught = draw.caught(operand, depth, Self::lines);
                stmts.push(stmt(S::Unused(node(Ty::Int, caught))));
            }
            stmts.append(&mut draw.stmts(2, depth));
            stmts
        });
        self.scope.truncate(before);
        S::Range(pass, ends, false, Block { stmts, value: None })
    }

    fn stmt(&mut self, depth: u32) -> Stmt {
        let inner = depth.saturating_sub(1);
        let kind = match self.below(32) {
            0 | 1 => return self.log(depth),
            2 | 3 => return self.variable(true),
            4 => return self.variable(false),
            5..8 => {
                // Any place, an optional field and an entry too.
                let places = self.places(|_| true);
                if places.is_empty() {
                    return self.variable(true);
                }
                let mut place = self.place(&places, inner);
                if place.ty() == Ty::Ages && self.chance(2) {
                    place.steps.push(Step::Entry(self.key(inner)));
                }
                let value = self.expr(place.ty(), Slot::Known, depth);
                S::Assign(place, None, value)
            }
            8 | 9 => {
                let is_number = |ty| matches!(ty, Ty::Int | Ty::Small | Ty::Str);
                let places = self.places(is_number);
                if places.is_empty() {
                    return self.variable(true);
                }
                let place = self.place(&places, inner);
                let ops = [Op::Add, Op::Add, Op::Sub, Op::Mul, Op::Rem];
                let op = self.of(&ops);
                if place.ty() == Ty::Str {
                    let value = self.expr(Ty::Str, Slot::Exact, depth);
                    S::Assign(place, Some(Op::Add), value)
                } else {
                    let value = self.expr(Ty::Int, Slot::Exact, depth);
                    S::Assign(place, Some(op), value)
                }
            }
            10 | 11 => {
                let places = self.places(|ty| ty.element().is_some());
                if places.is_empty() {
                    return self.log(depth);
                }
                let place = self.place(&places, inner);
                let element = place.ty().element().expect("a list");
                S::Push(place, self.expr(element, Slot::Known, depth))
            }
            12 => {
                let before = self.scope.len();
                let cond = self.cond(inner);
                let then = self.body(inner);
                self.scope.truncate(before);
                let otherwise = self.chance(2).then(|| self.body(inner));
                S::If(cond, then, otherwise)
            }
            13 => match self.subject(inner) {
                Some(subject) => {
                    let arms = self.arms(subject.ty, inner, Self::lines);
                    S::Match(subject, arms)
                }
                None => return self.log(depth),
            },
            14 if depth > 0 => {
                let before = self.scope.len();
                let count = self.name();
                // It is evaluated again and again, so it stands in the loop.
                self.loops += 1;
                let cond = self.cond(inner);
                self.loops -= 1;
                let most = 1 + self.below(6) as i64;
                let body = self.looped(|draw| draw.body(inner));
                self.scope.truncate(before);
                // It is not assigned by anyone else, and read by no one.
                S::While(count, most, cond, body)
            }
            15 | 16 if depth > 0 => {
                let before = self.scope.len();
                let mut kind = self.head(inner);
                let own = self.looped(|draw| draw.body(inner));
                match &mut kind {
                    S::Each(.., body) | S::Entries(.., body) | S::Range(.., body) => *body = own,
                    other => panic!("{other:?} is no loop"),
                }
                self.scope.truncate(before);
                kind
            }
            17 => return self.take(inner),
            18 => {
                let value = self.function(Slot::Known, depth);
                S::Let(self.declare(Ty::Fun, false), Ty::Fun, value)
            }
            19 | 22 | 23 => self.defer(inner),
            27 | 28 if depth > 0 => self.kept(inner),
            21 => self.require(inner),
            24..26 if depth > 0 => {
                let operand = self.lines(inner);
                S::Unused(node(Ty::Int, self.caught(operand, inner, Self::lines)))
            }
            // One branch can do everything: there is no other whose turn it could be.
            26 => {
                let ty = self.of(&[Ty::Int, Ty::Str, Ty::Ints]);
                let depth = depth.min(2);
                let value = self.lambda(None, |draw| {
                    node(ty, Kind::Block(draw.block(ty, Slot::Exact, 3, depth)))
                });
                S::Parallel(vec![(self.declare(ty, false), value)])
            }
            20 => {
                let count = 1 + self.below(3);
                let mut branches = Vec::new();
                for _ in 0..count {
                    let ty = self.of(&[Ty::Int, Ty::Str, Ty::Ints, Ty::Shape, Ty::Ages]);
                    let value = self.lambda(None, |draw| {
                        draw.unit.may = May::Give;
                        draw.expr(ty, Slot::Exact, depth.min(2))
                    });
                    branches.push((self.name(), value));
                }
                for (name, value) in &branches {
                    let (loops, ty) = (self.loops, value.ty);
                    self.scope.push(Local {
                        name: *name,
                        ty,
                        is_var: false,
                        is_held: false,
                        loops,
                    });
                }
                S::Parallel(branches)
            }
            30 if self.chance(4) => S::Stall,
            31 => self.race(depth.min(2)),
            _ => {
                let ty = self.of(&[Ty::MaybeInt, Ty::Int, Ty::Str, Ty::Ints]);
                S::Unused(self.expr(ty, Slot::Exact, depth))
            }
        };
        stmt(kind)
    }

    /// Two branches, of which the first one waits until the other one is done.
    fn race(&mut self, depth: u32) -> S {
        let first = self.lambda(None, |draw| {
            // Nothing else in front may wait.
            let mut stmts = Vec::new();
            for _ in 0..1 + draw.below(3) {
                stmts.push(match draw.below(4) {
                    0 | 1 => stmt(draw.defer(depth)),
                    2 => draw.log(0),
                    _ => {
                        let ty = draw.kind_of_variable();
                        let value = draw.leaf(ty, Slot::Known);
                        stmt(S::Var(draw.declare(ty, true), ty, value))
                    }
                });
            }
            stmts.push(stmt(S::Stall));
            stmts.append(&mut draw.stmts(1, depth));
            let value = Some(boxed(draw.leaf(Ty::Int, Slot::Exact)));
            node(Ty::Int, Kind::Block(Block { stmts, value }))
        });
        let ty = self.of(&[Ty::Int, Ty::Str, Ty::Ints]);
        let second = self.lambda(None, |draw| draw.risky(ty, Slot::Exact, depth));
        let first = (self.declare(Ty::Int, false), first);
        S::Race(Box::new([first, (self.declare(ty, false), second)]))
    }

    /// The head of a `for`, with its names in reach.
    fn head(&mut self, depth: u32) -> S {
        match self.below(4) {
            0 => {
                let low = node(Ty::Int, Kind::Int(self.of(&[0, 1, 3])));
                let high = if self.chance(3) {
                    self.expr(Ty::Int, Slot::Known, depth)
                } else {
                    node(Ty::Int, Kind::Int(self.of(&[2, 4, 1, 40, 2, 4, 1, 900])))
                };
                let ends = Box::new([low, high]);
                let name = self.declare(Ty::Int, false);
                S::Range(name, ends, self.chance(2), Block::default())
            }
            1 => {
                let over = self.expr(Ty::Ages, Slot::Exact, depth);
                let key = self.declare(Ty::Str, false);
                let value = self.declare(Ty::Int, false);
                S::Entries(key, value, over, Block::default())
            }
            _ => {
                let mut ty = self.of(&[Ty::Ints, Ty::Texts, Ty::Rows, Ty::Items]);
                if !self.can(ty, Slot::Exact) {
                    ty = Ty::Ints;
                }
                let over = self.expr(ty, Slot::Exact, depth);
                let at = self.chance(2).then(|| self.declare(Ty::Int, false));
                let name = self.declare(ty.element().expect("a list"), false);
                S::Each(at, name, over, Block::default())
            }
        }
    }

    /// A `let` with a pattern that always matches, but for the length of a list.
    fn take(&mut self, depth: u32) -> Stmt {
        let mut ty = self.of(&[Ty::Ints, Ty::Item, Ty::Texts, Ty::Span]);
        if !self.can(ty, Slot::Exact) {
            ty = Ty::Ints;
        }
        let value = self.expr(ty, Slot::Exact, depth);
        let bind = |draw: &mut Self, ty| match draw.below(3) {
            2 => Pat::Any,
            _ => Pat::Bind(draw.declare(ty, false)),
        };
        let pat = match ty.element() {
            None => {
                let fields = ty.fields().iter();
                let fields = fields.map(|(name, own)| (*name, bind(self, *own)));
                Pat::Record(ty, fields.collect())
            }
            Some(element) => {
                let count = if self.chance(6) { 2 } else { 1 };
                let items = (0..count).map(|_| bind(self, element)).collect();
                let rest = match self.below(8) {
                    0..3 => Some(Some(self.declare(ty, false))),
                    3..7 => Some(None),
                    _ => None,
                };
                Pat::List(items, rest)
            }
        };
        stmt(S::Take(pat, value, Cell::new((0, 0))))
    }
}

#[derive(Clone, Copy)]
enum Hop {
    Field(Ty, (&'static str, Ty)),
    Element(Ty),
}

/// Whether what is written says the type.
fn has_literal(ty: Ty) -> bool {
    matches!(
        ty,
        Ty::Int
            | Ty::Str
            | Ty::Bool
            | Ty::Ints
            | Ty::Texts
            | Ty::Rows
            | Ty::Ages
            | Ty::Shape
            | Ty::MaybeInt
            | Ty::Fun
    )
}
