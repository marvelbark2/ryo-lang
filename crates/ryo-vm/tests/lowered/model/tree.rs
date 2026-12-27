//! The programs of the model: a small part of the language with types.

use std::cell::Cell;
use std::time::Duration;

/// The line and the column at which something begins, from 0, in characters.
pub type At = (u32, u32);

/// The types. [`TYPES`] declares those that have a name.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ty {
    Int,
    Str,
    Bool,
    /// `int(0..99)`
    Small,
    /// `[int]`
    Ints,
    /// `[int](..4)`
    Few,
    /// `[str]`
    Texts,
    /// `[[int]]`
    Rows,
    /// `[Item]`
    Items,
    /// `map<str, int>`
    Ages,
    Item,
    Span,
    /// What a `Span` becomes.
    Wide,
    Crate,
    Shape,
    /// `int?`
    MaybeInt,
    /// `str?`
    MaybeStr,
    /// `Item?`
    MaybeItem,
    /// `(int) -> int`
    Fun,
    /// Any error. A fault is none.
    Error,
}

/// The declarations, and for each type a function that tells a value.
pub const TYPES: &str = r#"error Gone -> 410
error Refused(message: str, by: int) -> 409
type Small = int(0..99)
type Few = [int](..4)
type Item { name: str, size: Small, xs: [int], note?: str }
type Span {
  low: int
  high: int
  require low <= high else "low above high"
}
type Wide {
  low: int
  high: int
  by: int = noted(7)
  note?: str
  require by < 50 else "too far"
}
type Crate {
  item: Item
  items: [Item]
  span: Span
  few: Few
  require span.high < 50 else "too high"
}
enum Shape { dot, circle(radius: int), box(item: Item, high: int), owned(shape: Shape, by: str?) }

context title: str { log.info("title") write_row("t") "An" + "n" }
context width: int { log.info("width") emit_event("w") title.len() }

fn noted(x: int) -> int { log.info("default {x}") enqueue_job("d") x }
fn tell_int(x: int) -> str { "{x}" }
fn tell_str(x: str) -> str { x }
fn tell_bool(x: bool) -> str { if x { "yes" } else { "no" } }
fn tell_ints(xs: [int]) -> str {
  var out = "["
  for x in xs { out += "{x}," }
  out + "]"
}
fn tell_texts(xs: [str]) -> str {
  var out = "["
  for x in xs { out += "{x}," }
  out + "]"
}
fn tell_rows(xs: [[int]]) -> str {
  var out = "["
  for x in xs { out += "{tell_ints(x)}," }
  out + "]"
}
fn tell_items(xs: [Item]) -> str {
  var out = "["
  for x in xs { out += "{tell_item(x)}," }
  out + "]"
}
fn tell_ages(ages: map<str, int>) -> str {
  var out = "["
  for name, age in ages { out += "{name}={age}," }
  out + "]"
}
fn tell_item(x: Item) -> str { "({x.name} {x.size} {tell_ints(x.xs)} {tell_maybe_str(x.note)})" }
fn tell_span(x: Span) -> str { "({x.low} {x.high})" }
fn tell_wide(x: Wide) -> str { "({x.low} {x.high} {x.by} {tell_maybe_str(x.note)})" }
fn tell_crate(x: Crate) -> str {
  "({tell_item(x.item)} {tell_items(x.items)} {tell_span(x.span)} {tell_ints(x.few)})"
}
fn tell_shape(x: Shape) -> str {
  match x {
    .dot => "dot"
    .circle(radius) => "circle {radius}"
    .box(item, high) => "box {tell_item(item)} {high}"
    .owned(shape, by) => "owned ({tell_shape(shape)}) {tell_maybe_str(by)}"
  }
}
fn tell_maybe_int(x: int?) -> str { if x == null { "null" } else { "some {x!}" } }
fn tell_maybe_str(x: str?) -> str { if x == null { "null" } else { "some {x!}" } }
fn tell_maybe_item(x: Item?) -> str { if x == null { "null" } else { "some {tell_item(x!)}" } }
fn tell_error(x: Error) -> str {
  match x {
    Gone => "gone"
    Refused(message, by) => "refused ({message}) {by}"
    Invalid(errors) => "invalid {errors.len()} ({errors[0].code}) ({errors[0].message})"
    Forbidden(message) => "forbidden ({message})"
    _ => "another"
  }
}
"#;

/// The name of a field, and its type. That of an optional one is the nullable
/// type that reading it gives.
pub type Field = (&'static str, Ty);

pub const NOTE: &str = "note";
/// A field with a default, and that.
pub const BY: &str = "by";
pub const BY_DEFAULT: i64 = 7;

impl Ty {
    /// Its fields, if it is a record.
    pub fn fields(self) -> &'static [Field] {
        match self {
            Ty::Item => &[
                ("name", Ty::Str),
                ("size", Ty::Small),
                ("xs", Ty::Ints),
                (NOTE, Ty::MaybeStr),
            ],
            Ty::Span => &[("low", Ty::Int), ("high", Ty::Int)],
            Ty::Wide => &[
                ("low", Ty::Int),
                ("high", Ty::Int),
                (BY, Ty::Int),
                (NOTE, Ty::MaybeStr),
            ],
            Ty::Crate => &[
                ("item", Ty::Item),
                ("items", Ty::Items),
                ("span", Ty::Span),
                ("few", Ty::Few),
            ],
            _ => &[],
        }
    }

    /// The type of its elements, if it is a list.
    pub fn element(self) -> Option<Ty> {
        Some(match self {
            Ty::Ints | Ty::Few => Ty::Int,
            Ty::Texts => Ty::Str,
            Ty::Rows => Ty::Ints,
            Ty::Items => Ty::Item,
            _ => return None,
        })
    }

    /// Without its condition.
    pub fn base(self) -> Ty {
        match self {
            Ty::Small => Ty::Int,
            Ty::Few => Ty::Ints,
            other => other,
        }
    }

    /// Without its condition or its `null`.
    pub fn simple(self) -> Ty {
        match self {
            Ty::MaybeInt => Ty::Int,
            Ty::MaybeStr => Ty::Str,
            Ty::MaybeItem => Ty::Item,
            other => other.base(),
        }
    }

    pub fn written(self) -> &'static str {
        match self {
            Ty::Int => "int",
            Ty::Str => "str",
            Ty::Bool => "bool",
            Ty::Small => "Small",
            Ty::Ints => "[int]",
            Ty::Few => "Few",
            Ty::Texts => "[str]",
            Ty::Rows => "[[int]]",
            Ty::Items => "[Item]",
            Ty::Ages => "map<str, int>",
            Ty::Item => "Item",
            Ty::Span => "Span",
            Ty::Wide => "Wide",
            Ty::Crate => "Crate",
            Ty::Shape => "Shape",
            Ty::MaybeInt => "int?",
            Ty::MaybeStr => "str?",
            Ty::MaybeItem => "Item?",
            Ty::Fun => "(int) -> int",
            Ty::Error => "Error",
        }
    }

    /// The function of [`TYPES`] that tells a value of it.
    pub fn teller(self) -> &'static str {
        match self {
            Ty::Int | Ty::Small => "tell_int",
            Ty::Str => "tell_str",
            Ty::Bool => "tell_bool",
            Ty::Ints | Ty::Few => "tell_ints",
            Ty::Texts => "tell_texts",
            Ty::Rows => "tell_rows",
            Ty::Items => "tell_items",
            Ty::Ages => "tell_ages",
            Ty::Item => "tell_item",
            Ty::Span => "tell_span",
            Ty::Wide => "tell_wide",
            Ty::Crate => "tell_crate",
            Ty::Shape => "tell_shape",
            Ty::MaybeInt => "tell_maybe_int",
            Ty::MaybeStr => "tell_maybe_str",
            Ty::MaybeItem => "tell_maybe_item",
            Ty::Error => "tell_error",
            Ty::Fun => panic!("a function is not told"),
        }
    }
}

/// The payloads of the cases of `Shape`.
pub const CASES: [(&str, &[Field]); 4] = [
    ("dot", &[]),
    ("circle", &[("radius", Ty::Int)]),
    ("box", &[("item", Ty::Item), ("high", Ty::Int)]),
    ("owned", &[("shape", Ty::Shape), ("by", Ty::MaybeStr)]),
];

/// The errors that are thrown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum E {
    Gone,
    Refused,
    /// Of the library. Only `parse` and `require` make it.
    Invalid,
    /// Of the library.
    Forbidden,
}

impl E {
    pub fn name(self) -> &'static str {
        match self {
            E::Gone => "Gone",
            E::Refused => "Refused",
            E::Invalid => "Invalid",
            E::Forbidden => "Forbidden",
        }
    }

    /// The fields that patterns name.
    pub fn fields(self) -> &'static [Field] {
        match self {
            E::Gone => &[],
            E::Refused => &[("message", Ty::Str), ("by", Ty::Int)],
            E::Invalid => &[("status", Ty::Int)],
            E::Forbidden => &[("message", Ty::Str)],
        }
    }
}

/// The functions of the library that send something, each of them something else.
/// They give the length of the text.
pub const SENDERS: [&str; 4] = ["write_row", "emit_event", "enqueue_job", "publish_text"];

pub const CONTEXTS: [(&str, Ty); 2] = [("title", Ty::Str), ("width", Ty::Int)];

/// The time that a turn has. No program waits for so long without a stall.
pub const TIMEOUT: Duration = Duration::from_secs(100);
/// How long [`S::Stall`] waits.
pub const STALL: Duration = Duration::from_secs(200);

/// A name: a number of its own in the function.
pub type Name = u32;

#[derive(Debug)]
pub struct Expr {
    /// Its own type, before it becomes what its place wants.
    pub ty: Ty,
    pub kind: Kind,
    /// Written by the printer.
    pub at: Cell<At>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Add,
    Sub,
    Mul,
    /// `int(a / b)`
    Div,
    Rem,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug)]
pub enum Kind {
    Int(i64),
    Str(&'static str),
    Bool(bool),
    Null,
    Local(Name),
    Arith(Op, Box<[Expr; 2]>),
    Concat(Box<[Expr; 2]>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Compare(Cmp, Box<[Expr; 2]>),
    IsNull(Box<Expr>, bool),
    And(Box<[Expr; 2]>),
    Or(Box<[Expr; 2]>),
    /// `x in xs`, for a list or a map.
    In(Box<[Expr; 2]>),
    /// `x in a..b`
    Between(Box<[Expr; 3]>, bool),
    Is(Box<Expr>, Pat),
    OrElse(Box<[Expr; 2]>),
    Field(Box<Expr>, &'static str),
    /// `x?.f`
    Safe(Box<Expr>, &'static str),
    Index(Box<[Expr; 2]>),
    Slice(Box<[Expr; 3]>, bool),
    List(Vec<Expr>),
    /// The keys are texts, each once.
    Map(Vec<(&'static str, Expr)>),
    /// The record whose fields are taken first, and those that are given.
    Record(Option<Box<Expr>>, Vec<(&'static str, Expr)>),
    Case(usize, Vec<Expr>),
    /// Texts and holes.
    Template(Vec<Result<&'static str, Expr>>),
    If(Box<Expr>, Block, Block),
    Block(Block),
    Match(Box<Expr>, Vec<Arm>),
    /// The arguments in the order written, each with the number of its
    /// parameter. What is left out has a default.
    Call(usize, Vec<(usize, Expr)>),
    /// A function value that has a name.
    CallLocal(Name, Box<Expr>),
    Lambda(Name, Box<Expr>),
    /// A function of the program as a value.
    Func(usize),
    /// `apply(() => { … })`
    Apply(Block),
    /// `twice_in_ryo(x, f)`
    Twice(Box<[Expr; 2]>),
    /// `xs.map(f)`
    Mapped(Box<[Expr; 2]>),
    /// `fetch(x)`, which gives `x` after a while.
    Fetch(Box<Expr>),
    /// `T.parse(x)`
    Parse(Ty, Box<Expr>),
    /// The one with this number.
    Context(usize),
    Len(Box<Expr>),
    /// `xs.pop()`
    Pop(Place),
    /// One of the errors with its fields. It has the type `Error` where it stands.
    Error(E, Vec<Expr>),
    /// It has the type of its place, and never a value.
    Throw(Box<Expr>),
    Catch(Box<Expr>, Handler),
    /// One of [`SENDERS`], with a text.
    Send(usize, Box<Expr>),
}

/// What takes a failure.
#[derive(Debug)]
pub enum Handler {
    /// `catch x => a`, or `_` for the name.
    All(Option<Name>, Box<Expr>),
    /// `catch { … }`
    Arms(Vec<Arm>),
}

#[derive(Debug, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// Its value; without one it is of a statement, or never comes to its end.
    pub value: Option<Box<Expr>>,
}

#[derive(Debug)]
pub struct Arm {
    pub pat: Pat,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug)]
pub enum Pat {
    Any,
    Bind(Name),
    Null,
    Int(i64),
    Str(&'static str),
    Range(i64, i64, bool),
    /// The fields that are written, each by its name.
    Case(usize, Vec<(&'static str, Pat)>),
    Record(Ty, Vec<(&'static str, Pat)>),
    /// The items, and `...` with or without a name.
    List(Vec<Pat>, Option<Option<Name>>),
    Or(Vec<Pat>),
    Error(E, Vec<(&'static str, Pat)>),
    /// Any fault, or one whose `name` matches.
    Fault(Option<Box<Pat>>),
}

#[derive(Debug)]
pub struct Place {
    pub root: Name,
    /// The type of the root.
    pub root_ty: Ty,
    pub steps: Vec<Step>,
}

#[derive(Debug)]
pub enum Step {
    /// To a field, of a record of this type.
    Field(Ty, Field),
    /// To an element, which has this type.
    Element(Expr, Ty),
    /// To an entry of a map.
    Entry(Expr),
}

impl Place {
    /// The type of what stands there.
    pub fn ty(&self) -> Ty {
        self.steps.last().map_or(self.root_ty, |step| match step {
            Step::Field(_, (_, ty)) | Step::Element(_, ty) => *ty,
            Step::Entry(_) => Ty::Int,
        })
    }
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: S,
    /// Written by the printer.
    pub at: Cell<At>,
}

#[derive(Debug)]
pub enum S {
    Let(Name, Ty, Expr),
    /// A pattern that takes a record or a list apart, and where it stands.
    Take(Pat, Expr, Cell<At>),
    Var(Name, Ty, Expr),
    Assign(Place, Option<Op>, Expr),
    Push(Place, Expr),
    /// An expression for when the function is left.
    Defer(Expr),
    Require(Expr, Otherwise),
    /// The names, and what each branch gives.
    Parallel(Vec<(Name, Expr)>),
    /// Two branches. The first one registers something, and then waits for longer
    /// than the turn has. All that the other one does is done meanwhile, and if it
    /// fails, the first one is cancelled.
    Race(Box<[(Name, Expr); 2]>),
    /// Waits for longer than the turn has.
    Stall,
    /// Writes a value of a type down.
    Log(Ty, Expr),
    /// An expression whose value is not used.
    Unused(Expr),
    If(Expr, Block, Option<Block>),
    Match(Expr, Vec<Arm>),
    /// Goes round while the counter is below the number, and the condition
    /// holds. The counter is a variable that only this statement writes.
    While(Name, i64, Expr, Block),
    /// The names, the sequence, the body.
    Each(Option<Name>, Name, Expr, Block),
    Entries(Name, Name, Expr, Block),
    Range(Name, Box<[Expr; 2]>, bool, Block),
    Return(Expr),
    Break,
    Continue,
}

/// What a `require` throws.
#[derive(Debug)]
pub enum Otherwise {
    /// Nothing is written: the library's `Forbidden`.
    Bare,
    /// A text: the library's `Invalid`.
    Message(Expr),
    Error(Expr),
}

#[derive(Debug)]
pub struct Param {
    pub name: Name,
    pub ty: Ty,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct Func {
    pub params: Vec<Param>,
    pub result: Ty,
    pub body: Block,
}

/// The functions; each calls only those before it. The last one is the
/// program.
#[derive(Debug)]
pub struct Program {
    pub funcs: Vec<Func>,
    /// Those of the last function, as in a call.
    pub args: Vec<(usize, Expr)>,
}
