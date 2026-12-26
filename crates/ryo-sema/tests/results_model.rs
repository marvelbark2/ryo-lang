//! Random bodies against a second reading of the rules (§13.1, §13.2, §6.1).
//!
//! A body is drawn as a tree and written as source text, which gives each node
//! its place. The model answers from the tree and from types of its own, by
//! plain recursion: what the result positions are, which row takes each value,
//! and what is refused. It knows nothing of the code but its public types.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_sema::hir::{Body, BodyOwner, DefKind, ExprKind, ResultRow, Verb};
use ryo_sig::Effect;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};
use support::{World, walked, world};

/// What stands in front of the bodies of every program.
const HEAD: &str = "\
use std.log
table Shelf { room: str, floor: int }
type Wish { title: str }
type Run = () -> int
type Blob = bytes
type Tree { name: str, inner: [Tree] }
type Box<T> { it: T }
error Closed(day: str) -> 409
fn say(n: int) -> void { log.info(\"n\") }
fn each(f: (int) -> str) -> int { 1 }
fn open(f: (int) -> Response) -> int { 1 }
";

/// How many programs are drawn, and how many bodies each has.
const PROGRAMS: usize = 300;
const BODIES: usize = 12;
/// How many nodes a body has at most.
const NODES: usize = 60;
/// How often each kind of outcome comes in all of them, at least.
const LEAST: usize = 40;
/// How long all may take. A machine that is too slow for them has tried fewer,
/// which is no mistake of the code.
const LIMIT: Duration = Duration::from_secs(40);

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

    /// True this many times in a hundred.
    fn often(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

// ── Types ──────────────────────────────────────────────────────────────────

/// A type as the model sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum T {
    /// `str`, `int` and others that are data: the text.
    Plain(&'static str),
    Html,
    Bytes,
    Secret,
    Password,
    Row,
    Response,
    Function,
    Form,
    Never,
    Void,
    Maybe(Box<T>),
    List(Box<T>),
    ByName(Box<T>),
    ByAmount(Box<T>),
    Record(Vec<T>),
    Boxed(Box<T>),
    Stream(Box<T>),
    Query(Box<T>),
}

impl T {
    fn draw(dice: &mut Dice, depth: usize) -> T {
        let plain = [
            "str",
            "int",
            "bool",
            "json",
            "Path",
            "Tree",
            "id<Shelf>",
            "Wish",
            "Error",
        ];
        if depth == 0 || dice.often(35) {
            return match dice.below(20) {
                0..=8 => T::Plain(plain[dice.below(plain.len())]),
                9..=11 => T::Html,
                12 => T::Bytes,
                13 => T::Secret,
                14 => T::Password,
                15 => T::Row,
                16 => T::Response,
                17 => T::Function,
                18 => T::Form,
                _ => T::Bytes,
            };
        }
        let inner = Box::new(T::draw(dice, depth - 1));
        match dice.below(9) {
            0 if matches!(*inner, T::Maybe(_)) => *inner,
            0 => T::Maybe(inner),
            1 => T::List(inner),
            2 => T::ByName(inner),
            3 => T::ByAmount(inner),
            4 => T::Record(vec![*inner, T::draw(dice, depth - 1)]),
            5 => T::Boxed(inner),
            6 => T::Stream(inner),
            7 => T::Query(inner),
            _ => T::Record(vec![T::draw(dice, depth - 1), *inner]),
        }
    }

    fn text(&self) -> String {
        match self {
            T::Plain(text) => (*text).to_owned(),
            T::Html => "html".to_owned(),
            T::Bytes => "Blob".to_owned(),
            T::Secret => "secret".to_owned(),
            T::Password => "Password".to_owned(),
            T::Row => "Shelf".to_owned(),
            T::Response => "Response".to_owned(),
            T::Function => "Run".to_owned(),
            T::Form => "Form<Wish>".to_owned(),
            T::Never | T::Void => panic!("nothing is declared with it"),
            T::Maybe(inner) => format!("{}?", inner.text()),
            T::List(inner) => format!("[{}]", inner.text()),
            T::ByName(inner) => format!("map<str, {}>", inner.text()),
            T::ByAmount(inner) => format!("map<decimal, {}>", inner.text()),
            T::Record(all) => {
                let fields = all.iter().zip('a'..);
                let fields: Vec<String> = fields
                    .map(|(ty, name)| format!("{name}: {}", ty.text()))
                    .collect();
                format!("{{ {} }}", fields.join(", "))
            }
            T::Boxed(inner) => format!("Box<{}>", inner.text()),
            T::Stream(inner) => format!("stream<{}>", inner.text()),
            T::Query(inner) => format!("query<{}>", inner.text()),
        }
    }

    fn row(&self) -> ResultRow {
        match self {
            T::Response => ResultRow::Response,
            T::Void => ResultRow::Void,
            T::Html => ResultRow::Html,
            T::Stream(_) => ResultRow::Stream,
            T::Query(_) => ResultRow::Query,
            _ => ResultRow::Data,
        }
    }

    fn waits(&self) -> bool {
        match self.row() {
            ResultRow::Html | ResultRow::Query => true,
            ResultRow::Data => self.holds_markup(),
            _ => false,
        }
    }

    fn holds_markup(&self) -> bool {
        match self {
            T::Html => true,
            T::Maybe(inner)
            | T::List(inner)
            | T::ByName(inner)
            | T::ByAmount(inner)
            | T::Boxed(inner)
            | T::Stream(inner)
            | T::Query(inner) => inner.holds_markup(),
            T::Record(all) => all.iter().any(T::holds_markup),
            _ => false,
        }
    }

    /// The code and the rule by which a value is refused.
    fn refused(&self) -> Option<(&'static str, &'static str)> {
        match self {
            T::Maybe(_) => Some(("RSP0001", "R-13.1-1")),
            T::Bytes => Some(("RSP0002", "R-13.1-2")),
            T::Response | T::Html | T::Void => None,
            T::Stream(inner) | T::Query(inner) => inner.unencoded(),
            _ => self.unencoded(),
        }
    }

    fn unencoded(&self) -> Option<(&'static str, &'static str)> {
        let form = self.holds_a_form().then_some(("RSP0007", "R-13.1-2"));
        self.first().or(form)
    }

    /// The first part, in the order written, that has no form anywhere.
    fn first(&self) -> Option<(&'static str, &'static str)> {
        match self {
            T::Secret | T::Password => Some(("RSP0003", "R-6.1-3")),
            T::Row => Some(("RSP0004", "R-6.1-3")),
            T::Response | T::Function | T::Stream(_) | T::Query(_) => Some(("RSP0005", "R-13.1-2")),
            T::ByAmount(_) => Some(("RSP0006", "R-13.1-2")),
            T::Maybe(inner) | T::List(inner) | T::ByName(inner) | T::Boxed(inner) => inner.first(),
            T::Record(all) => all.iter().find_map(T::first),
            _ => None,
        }
    }

    fn holds_a_form(&self) -> bool {
        match self {
            T::Form => true,
            T::Maybe(inner) | T::List(inner) | T::ByName(inner) | T::Boxed(inner) => {
                inner.holds_a_form()
            }
            T::Record(all) => all.iter().any(T::holds_a_form),
            _ => false,
        }
    }
}

// ── Bodies ─────────────────────────────────────────────────────────────────

/// A place in the text.
type At = (u32, u32);

#[derive(Debug)]
struct Tree {
    at: At,
    is: Is,
}

#[derive(Debug)]
enum Is {
    /// The parameter of the type at this place.
    Value(usize),
    Say,
    Throw,
    /// Its statements, and its value.
    Block(Vec<Stmt>, Option<Box<Tree>>),
    If(Box<Tree>, Option<Box<Tree>>),
    Match(Vec<Tree>),
    /// The operand, and what the handler or each of its arms does.
    Catch(Box<Tree>, Vec<Tree>, bool),
    /// What is given, whether it is `created`, and whether it stands behind
    /// another argument.
    Respond(Box<Tree>, bool, bool),
    /// A lambda whose block has these statements, and what it gives to
    /// `respond` at its end, if it is one that answers.
    Lambda(Vec<Stmt>, Option<Box<Tree>>),
}

#[derive(Debug)]
struct Stmt {
    at: At,
    does: Does,
}

#[derive(Debug)]
enum Does {
    /// An `if` around a `return`, so that what follows is reached.
    MayReturn(Option<Box<Tree>>),
    /// A `return` that is the last statement.
    Return(Option<Box<Tree>>),
    Let(Box<Tree>),
    Expr(Box<Tree>),
}

/// What a tree has to give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    /// Anything: it is the result of a route.
    Results,
    /// A value of the type at this place.
    Of(usize),
}

/// Whether and what a `return` may give where the tree stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Returns {
    /// The result of a route.
    Results,
    /// Nothing, as in a test.
    Nothing,
    /// What a lambda gives back: a value of the type at this place.
    Lambda(usize),
}

/// The place of `str`, which is what one kind of lambda gives back.
const TEXT: usize = 0;
/// The place of `Response`, which is what the other gives back.
const ANSWER: usize = 2;

struct Draw<'d> {
    dice: &'d mut Dice,
    types: &'d [T],
    left: usize,
    /// Whether the body is that of a route. The verifier takes a `return` in a
    /// lambda for one of the body around it, so in others there is none.
    is_route: bool,
}

impl Draw<'_> {
    fn node(&mut self, is: Is) -> Tree {
        self.left = self.left.saturating_sub(1);
        Tree { at: (0, 0), is }
    }

    fn tree(&mut self, wanted: Wanted, returns: Returns, depth: usize) -> Tree {
        if depth == 0 || self.left < 6 || self.dice.often(20) {
            return self.leaf(wanted, returns, depth);
        }
        let below = depth - 1;
        let is = match self.dice.below(10) {
            0..=2 => {
                let stmts = self.stmts(returns, below, 1);
                let value = self.tree(wanted, returns, below);
                Is::Block(stmts, Some(Box::new(value)))
            }
            3..=5 => {
                let then = self.braces(wanted, returns, below);
                let otherwise = self.braces(wanted, returns, below);
                Is::If(Box::new(then), Some(Box::new(otherwise)))
            }
            6 | 7 => {
                let count = 1 + self.dice.below(3);
                Is::Match(
                    (0..count)
                        .map(|_| self.tree(wanted, returns, below))
                        .collect(),
                )
            }
            _ => {
                let operand = self.tree(wanted, returns, below);
                let is_whole = self.dice.often(50);
                let count = if is_whole { 1 } else { 2 };
                let arms = (0..count)
                    .map(|_| self.tree(wanted, returns, below))
                    .collect();
                Is::Catch(Box::new(operand), arms, is_whole)
            }
        };
        self.node(is)
    }

    /// The block of an `if`, which may have no statement, or no value at a
    /// place where that is a result.
    fn braces(&mut self, wanted: Wanted, returns: Returns, depth: usize) -> Tree {
        let ends = self.dice.often(20);
        if ends && (wanted == Wanted::Results || returns == Returns::Results) {
            let mut stmts = self.stmts(returns, depth, 0);
            if wanted == Wanted::Results && self.dice.often(50) {
                stmts.push(self.a_let(returns, depth));
            } else {
                let value = self.returned(returns, depth);
                stmts.push(self.stmt(Does::Return(value)));
            }
            return self.node(Is::Block(stmts, None));
        }
        let stmts = self.stmts(returns, depth, 0);
        let value = self.tree(wanted, returns, depth);
        self.node(Is::Block(stmts, Some(Box::new(value))))
    }

    fn leaf(&mut self, wanted: Wanted, returns: Returns, depth: usize) -> Tree {
        let of = match wanted {
            Wanted::Of(of) => of,
            Wanted::Results => self.dice.below(self.types.len()),
        };
        let is = match self.dice.below(12) {
            0 | 1 => Is::Throw,
            2 | 3 if wanted == Wanted::Results => Is::Say,
            4..=6 if wanted == Wanted::Results && depth > 0 && self.left > 8 => {
                return self.respond(returns, depth - 1);
            }
            7 if wanted == Wanted::Results && depth > 0 && self.left > 8 => {
                return self.half(returns, depth - 1);
            }
            _ => Is::Value(of),
        };
        self.node(is)
    }

    /// An `if` without `else`: of nothing, of a value, or one that throws.
    fn half(&mut self, returns: Returns, depth: usize) -> Tree {
        let stmts = self.stmts(returns, depth, 0);
        let value = if self.dice.often(30) {
            self.node(Is::Say)
        } else {
            let of = self.dice.below(self.types.len());
            self.tree(Wanted::Of(of), returns, depth)
        };
        let then = self.node(Is::Block(stmts, Some(Box::new(value))));
        self.node(Is::If(Box::new(then), None))
    }

    fn respond(&mut self, returns: Returns, depth: usize) -> Tree {
        let given = if self.dice.often(15) {
            self.half(returns, depth)
        } else if self.dice.often(10) {
            self.respond(returns, depth.saturating_sub(1))
        } else {
            let of = self.dice.below(self.types.len());
            self.tree(Wanted::Of(of), returns, depth)
        };
        let (created, later) = (self.dice.often(40), self.dice.often(40));
        self.node(Is::Respond(Box::new(given), created, later))
    }

    fn stmts(&mut self, returns: Returns, depth: usize, least: usize) -> Vec<Stmt> {
        let count = least + usize::from(self.left > 10 && self.dice.often(40));
        (0..count).map(|_| self.a_stmt(returns, depth)).collect()
    }

    fn stmt(&mut self, does: Does) -> Stmt {
        self.left = self.left.saturating_sub(1);
        Stmt { at: (0, 0), does }
    }

    fn a_stmt(&mut self, returns: Returns, depth: usize) -> Stmt {
        let may_return = self.is_route || !matches!(returns, Returns::Lambda(_));
        if may_return && self.dice.often(35) {
            let value = self.returned(returns, depth);
            return self.stmt(Does::MayReturn(value));
        }
        if depth > 0 && self.left > 10 && self.dice.often(40) {
            let does = self.respond(returns, depth - 1);
            return self.stmt(Does::Expr(Box::new(does)));
        }
        let is_out = !matches!(returns, Returns::Lambda(_));
        if depth > 0 && self.left > 10 && is_out && self.dice.often(50) {
            let answers = self.dice.often(50);
            let own = Returns::Lambda(if answers { ANSWER } else { TEXT });
            let stmts = self.stmts(own, depth - 1, 1);
            let given = answers.then(|| {
                let of = self.dice.below(self.types.len());
                Box::new(self.tree(Wanted::Of(of), own, depth - 1))
            });
            let does = self.node(Is::Lambda(stmts, given));
            return self.stmt(Does::Expr(Box::new(does)));
        }
        self.a_let(returns, depth)
    }

    fn a_let(&mut self, returns: Returns, depth: usize) -> Stmt {
        let of = self.dice.below(self.types.len());
        let mut value = self.tree(Wanted::Of(of), returns, depth.min(2));
        if value.ty(self.types) == T::Never {
            value = self.node(Is::Value(of));
        }
        self.stmt(Does::Let(Box::new(value)))
    }

    fn returned(&mut self, returns: Returns, depth: usize) -> Option<Box<Tree>> {
        match returns {
            Returns::Results if self.dice.often(80) => {
                Some(Box::new(self.tree(Wanted::Results, returns, depth)))
            }
            Returns::Lambda(of) => Some(Box::new(self.node(Is::Value(of)))),
            _ => None,
        }
    }
}

impl Tree {
    /// The type of a value: that of its ends, which have one, or `never`.
    fn ty(&self, types: &[T]) -> T {
        let first = |ends: &mut dyn Iterator<Item = &Tree>| {
            let mut ends = ends.map(|end| end.ty(types));
            ends.find(|ty| *ty != T::Never).unwrap_or(T::Never)
        };
        match &self.is {
            Is::Value(of) => types[*of].clone(),
            Is::Say => T::Void,
            Is::Throw => T::Never,
            Is::Block(_, Some(value)) => value.ty(types),
            Is::Block(stmts, None) => match stmts.last().map(|last| &last.does) {
                Some(Does::Return(_)) => T::Never,
                _ => T::Void,
            },
            Is::If(then, Some(otherwise)) => first(&mut [&**then, &**otherwise].into_iter()),
            Is::If(then, None) => match then.ty(types) {
                T::Void | T::Never => T::Void,
                T::Maybe(inner) => T::Maybe(inner),
                ty => T::Maybe(Box::new(ty)),
            },
            Is::Match(arms) => first(&mut arms.iter()),
            Is::Catch(operand, arms, _) => {
                first(&mut std::iter::once(&**operand).chain(arms.iter()))
            }
            Is::Respond(..) => T::Response,
            Is::Lambda(..) => T::Plain("int"),
        }
    }
}

// ── Text ───────────────────────────────────────────────────────────────────

struct Print {
    text: String,
    names: usize,
}

impl Print {
    fn here(&self) -> u32 {
        u32::try_from(self.text.len()).expect("the text is short")
    }

    fn tree(&mut self, tree: &mut Tree) {
        let start = self.here();
        match &mut tree.is {
            Is::Value(of) => write!(self.text, "v{of}").expect("it has room"),
            Is::Say => self.text.push_str("say(1)"),
            Is::Throw => self.text.push_str("throw NotFound(\"n\")"),
            Is::Block(stmts, value) => {
                self.text.push_str("{ ");
                self.stmts(stmts);
                if let Some(value) = value {
                    self.tree(value);
                }
                self.text.push_str(" }");
            }
            Is::If(then, otherwise) => {
                self.text.push_str("if true ");
                self.tree(then);
                if let Some(otherwise) = otherwise {
                    self.text.push_str(" else ");
                    self.tree(otherwise);
                }
            }
            Is::Match(arms) => {
                self.text.push_str("match 1 { ");
                self.arms(arms, |n| n.to_string());
            }
            Is::Catch(operand, arms, is_whole) => {
                // The operand is one step of a postfix, so it is in brackets,
                // which are none of its place.
                self.text.push('(');
                self.tree(operand);
                self.text.push_str(") catch ");
                if *is_whole {
                    self.text.push_str("_ => ");
                    // What follows is a value: a catch in it would be read as
                    // one of this.
                    self.text.push('(');
                    self.tree(&mut arms[0]);
                    self.text.push(')');
                } else {
                    self.text.push_str("{ ");
                    self.arms(arms, |_| "Closed".to_owned());
                }
            }
            Is::Respond(given, created, later) => {
                self.text
                    .push_str(if *created { "created(" } else { "respond(" });
                if *later {
                    self.text.push_str(if *created {
                        "location: \"/a\", value: "
                    } else {
                        "status: 201, value: "
                    });
                }
                self.tree(given);
                self.text.push(')');
            }
            Is::Lambda(stmts, given) => {
                self.names += 1;
                let name = self.names;
                let of = if given.is_some() { "open" } else { "each" };
                write!(self.text, "{of}(x{name} => {{ ").expect("it has room");
                self.stmts(stmts);
                match given {
                    Some(given) => {
                        self.text.push_str("respond(");
                        self.tree(given);
                        self.text.push(')');
                    }
                    None => write!(self.text, "v{TEXT}").expect("it has room"),
                }
                self.text.push_str(" })");
            }
        }
        tree.at = (start, self.here());
        if matches!(tree.is, Is::Catch(..)) {
            // It begins with a bracket that belongs to it.
            assert!(self.text[start as usize..].starts_with('('));
        }
    }

    fn arms(&mut self, arms: &mut [Tree], name: fn(usize) -> String) {
        let last = arms.len() - 1;
        for (n, arm) in arms.iter_mut().enumerate() {
            let name = if n == last { "_".to_owned() } else { name(n) };
            write!(self.text, "{name} => ").expect("it has room");
            self.tree(arm);
            self.text.push('\n');
        }
        self.text.push('}');
    }

    fn stmts(&mut self, stmts: &mut [Stmt]) {
        for stmt in stmts {
            let mut start = self.here();
            let mut end = None;
            match &mut stmt.does {
                Does::MayReturn(value) => {
                    self.text.push_str("if true { ");
                    start = self.here();
                    self.returned(value);
                    end = Some(self.here());
                    self.text.push_str(" }");
                }
                Does::Return(value) => self.returned(value),
                Does::Let(value) => {
                    self.names += 1;
                    write!(self.text, "let n{} = ", self.names).expect("it has room");
                    self.tree(value);
                }
                Does::Expr(value) => self.tree(value),
            }
            stmt.at = (start, end.unwrap_or(self.here()));
            self.text.push('\n');
        }
    }

    fn returned(&mut self, value: &mut Option<Box<Tree>>) {
        self.text.push_str("return");
        if let Some(value) = value {
            self.text.push(' ');
            self.tree(value);
        }
    }
}

// ── What is expected ───────────────────────────────────────────────────────

/// A node: its place, its row, whether it reads, whether it waits, and whether
/// something stands in it.
type Node = (At, String, bool, bool, bool);

#[derive(Default)]
struct Model {
    nodes: Vec<Node>,
    reports: Vec<(At, String, String)>,
    seen: BTreeMap<String, usize>,
}

impl Model {
    fn count(&mut self, what: impl Into<String>) {
        *self.seen.entry(what.into()).or_default() += 1;
    }

    /// A value that becomes a response.
    fn value(&mut self, value: &Tree, types: &[T], how: &str) {
        let ty = value.ty(types);
        if ty == T::Never {
            self.count(format!("never {how}"));
            return;
        }
        let row = ty.row();
        let reads = row == ResultRow::Query;
        self.nodes
            .push((value.at, format!("{row:?}"), reads, ty.waits(), true));
        self.count(format!("{row:?} {how}"));
        if row == ResultRow::Data {
            self.count(format!("data that waits {} {how}", ty.waits()));
        }
        if let Some((code, rule)) = ty.refused() {
            self.reports
                .push((value.at, code.to_owned(), rule.to_owned()));
            self.count(format!("{code} {how}"));
        }
        if matches!(value.is, Is::If(_, None)) {
            self.count(format!("if without else {row:?} {how}"));
        }
        if matches!(
            value.is,
            Is::Block(..) | Is::If(_, Some(_)) | Is::Match(_) | Is::Catch(..)
        ) {
            self.count(format!("a whole {how}"));
        }
    }

    fn nothing(&mut self, at: At, what: &str) {
        self.nodes
            .push((at, format!("{:?}", ResultRow::Void), false, false, false));
        self.count(what);
    }

    fn result(&mut self, tree: &Tree, types: &[T]) {
        if tree.ty(types) == T::Never {
            self.count("never as a result");
            return;
        }
        match &tree.is {
            Is::Block(_, None) => self.nothing(tree.at, "a block without a value"),
            Is::Block(_, Some(value)) => self.result(value, types),
            Is::If(then, Some(otherwise)) => {
                self.result(then, types);
                self.result(otherwise, types);
            }
            Is::Match(arms) => arms.iter().for_each(|arm| self.result(arm, types)),
            Is::Catch(operand, arms, _) => {
                self.result(operand, types);
                arms.iter().for_each(|arm| self.result(arm, types));
            }
            _ => self.value(tree, types, "as a result"),
        }
    }

    /// Looks for each `return` of a route, and for what is given.
    fn look(&mut self, tree: &Tree, types: &[T], answers: bool) {
        match &tree.is {
            Is::Value(_) | Is::Say | Is::Throw => {}
            Is::Block(stmts, value) => {
                self.look_at(stmts, types, answers);
                if let Some(value) = value {
                    self.look(value, types, answers);
                }
            }
            Is::If(then, otherwise) => {
                self.look(then, types, answers);
                if let Some(otherwise) = otherwise {
                    self.look(otherwise, types, answers);
                }
            }
            Is::Match(arms) => arms.iter().for_each(|arm| self.look(arm, types, answers)),
            Is::Catch(operand, arms, _) => {
                self.look(operand, types, answers);
                arms.iter().for_each(|arm| self.look(arm, types, answers));
            }
            Is::Respond(given, _, later) => {
                self.value(given, types, "given");
                self.count(format!("given behind another {later}"));
                self.look(given, types, answers);
            }
            Is::Lambda(stmts, given) => {
                self.look_at(stmts, types, false);
                if let Some(given) = given {
                    self.value(given, types, "given");
                    self.count("given in a lambda");
                    self.look(given, types, false);
                }
            }
        }
    }

    fn look_at(&mut self, stmts: &[Stmt], types: &[T], answers: bool) {
        for stmt in stmts {
            match &stmt.does {
                Does::MayReturn(value) | Does::Return(value) => {
                    match value {
                        Some(value) if answers => self.result(value, types),
                        None if answers => self.nothing(stmt.at, "a return without a value"),
                        Some(_) => self.count("a return in a lambda"),
                        None => self.count("a return that is no result"),
                    }
                    if let Some(value) = value {
                        self.look(value, types, answers);
                    }
                }
                Does::Let(value) | Does::Expr(value) => self.look(value, types, answers),
            }
        }
    }
}

/// The nodes of a body, as the model writes them.
fn found(body: &Body) -> Vec<Node> {
    let mut all = Vec::new();
    for (_, expr) in walked(body) {
        let ExprKind::ResultConversion(own) = &expr.kind else {
            continue;
        };
        let effects = own.effects.expect("it is known");
        let place = (expr.span.start(), expr.span.end());
        let reads = effects.contains(Effect::DbRead);
        let waits = own.can_wait.expect("it is known");
        all.push((
            place,
            format!("{:?}", own.row),
            reads,
            waits,
            own.operand.is_some(),
        ));
    }
    all.sort();
    all
}

/// What stood in the program is still there, under its number and with its
/// type.
fn is_kept(before: &World, after: &World) {
    for (id, body) in before.program.bodies().iter() {
        let new = after.program.body(id);
        for (id, expr) in body.exprs().iter() {
            let own = new.expr(id);
            assert_eq!(own.span, expr.span);
            assert!(!matches!(own.kind, ExprKind::ResultConversion(_)));
        }
        for (_, expr) in walked(new) {
            if let ExprKind::ResultConversion(own) = &expr.kind
                && let Some(value) = own.operand
            {
                assert_eq!(new.expr(value).ty, body.expr(value).ty);
            }
        }
    }
}

#[test]
fn random_bodies_agree_with_the_model() {
    let start = Instant::now();
    let mut all = Model::default();
    let mut done = 0;
    for seed in 0..PROGRAMS as u64 {
        if start.elapsed() > LIMIT {
            break;
        }
        done += 1;
        let run = std::panic::catch_unwind(|| one(seed));
        match run {
            Ok(seen) => {
                for (what, count) in seen {
                    *all.seen.entry(what).or_default() += count;
                }
            }
            Err(why) => {
                eprintln!("the program of the seed {seed} differs");
                std::panic::resume_unwind(why);
            }
        }
    }
    if done < PROGRAMS {
        eprintln!("only {done} programs in {LIMIT:?}");
        return;
    }
    let mut expected: Vec<String> = Vec::new();
    for how in ["as a result", "given"] {
        for row in ["Response", "Html", "Stream", "Query", "Data"] {
            expected.push(format!("{row} {how}"));
        }
        for code in 1..=7 {
            expected.push(format!("RSP000{code} {how}"));
        }
        expected.push(format!("data that waits true {how}"));
        expected.push(format!("data that waits false {how}"));
        expected.push(format!("if without else Data {how}"));
        expected.push(format!("if without else Void {how}"));
    }
    let others = [
        "Void as a result",
        "never as a result",
        "never given",
        "a block without a value",
        "a return without a value",
        "a return in a lambda",
        "a return that is no result",
        "given in a lambda",
        "given behind another true",
        "given behind another false",
        "a whole given",
    ];
    expected.extend(others.map(str::to_owned));
    let rare: Vec<_> = expected
        .iter()
        .map(|what| (what, all.seen.get(what).copied().unwrap_or(0)))
        .filter(|&(_, count)| count < LEAST)
        .collect();
    assert!(
        rare.is_empty(),
        "these hardly occur: {rare:?}\n{:#?}",
        all.seen
    );
}

/// Draws a program, runs the pass, and compares.
fn one(seed: u64) -> BTreeMap<String, usize> {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9));
    let mut types = vec![T::Plain("str"), T::Html, T::Response, T::Plain("int")];
    for _ in 0..8 {
        types.push(T::draw(&mut dice, 3));
    }
    let params: Vec<String> = types
        .iter()
        .enumerate()
        .map(|(n, ty)| format!("v{n}: {}", ty.text()))
        .collect();
    let params = params.join(", ");
    let mut print = Print {
        text: HEAD.to_owned(),
        names: 0,
    };
    let mut bodies = Vec::new();
    for n in 0..BODIES {
        let answers = n % 4 != 3;
        let returns = if answers {
            Returns::Results
        } else {
            Returns::Nothing
        };
        let mut draw = Draw {
            dice: &mut dice,
            types: &types,
            left: NODES,
            is_route: answers,
        };
        // What stands at the end of a body that gives nothing is dropped.
        let mut root = if answers {
            draw.braces(Wanted::Results, returns, 7)
        } else {
            let mut stmts = draw.stmts(returns, 6, 1);
            let last = draw.respond(returns, 6);
            stmts.push(draw.stmt(Does::Expr(Box::new(last))));
            draw.node(Is::Block(stmts, None))
        };
        if answers {
            write!(print.text, "get \"/r{n}\" ({params}) ").expect("it has room");
        } else {
            write!(print.text, "fn f{n}({params}) -> void ").expect("it has room");
        }
        print.tree(&mut root);
        print.text.push('\n');
        bodies.push((root, answers));
    }
    let before = world(&print.text);
    let mut after = before.clone();
    let reports = after.convert();
    is_kept(&before, &after);

    let program = &after.program;
    let mut seen = BTreeMap::new();
    let mut all_reports = Vec::new();
    for (root, answers) in &bodies {
        let mut model = Model::default();
        if *answers {
            model.result(root, &types);
        }
        model.look(root, &types, *answers);
        model.nodes.sort();
        let body = program
            .bodies()
            .iter()
            .map(|(_, body)| body)
            .find(|body| body.expr(body.root).span.start() == root.at.0)
            .expect("each has its place");
        assert_eq!(
            found(body),
            model.nodes,
            "{}",
            after.at(body.expr(body.root).span)
        );
        if *answers {
            let BodyOwner::Def(def) = body.owner else {
                panic!("a route is a definition");
            };
            let is_route =
                |kind: &DefKind| matches!(kind, DefKind::Route(route) if route.verb == Verb::Get);
            assert!(is_route(&program.def(def).kind));
            assert_eq!(program.types.show(body.result).to_string(), "Response");
        }
        all_reports.extend(model.reports);
        for (what, count) in model.seen {
            *seen.entry(what).or_default() += count;
        }
    }
    all_reports.sort();
    let mut found: Vec<_> = reports
        .iter()
        .map(|one| {
            let place = (one.span().start(), one.span().end());
            (place, one.code().to_string(), one.rule().to_string())
        })
        .collect();
    // Within a body they are in order, and so are the bodies.
    let order = |at: u32| {
        let place = |(_, body): (_, &Body)| {
            let span = body.expr(body.root).span;
            span.start() <= at && at < span.end()
        };
        program
            .bodies()
            .iter()
            .position(place)
            .expect("it is in a body")
    };
    let places: Vec<_> = found
        .iter()
        .map(|&((from, _), ..)| (order(from), from))
        .collect();
    assert!(places.is_sorted(), "{places:?}");
    found.sort();
    assert_eq!(found, all_reports, "{}", after.text);
    seen
}
