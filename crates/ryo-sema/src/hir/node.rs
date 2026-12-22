//! The nodes of a body: expressions, statements and patterns.

use super::body::ContextRef;
use super::{ExprId, LambdaId, LocalId, PatId, StmtId};
use crate::ty::{DefId, EntryRef, FloatBits, Name, Ty, TypeRef};
use ryo_base::{Span, Symbol};
use ryo_sig::Effects;

/// An expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    /// Its type, as written.
    pub ty: Ty,
    /// Where it stands. A node that the checker inserts takes the span of its
    /// operand, or of the source in whose place it stands.
    pub span: Span,
    /// What it is.
    pub kind: ExprKind,
}

/// What an expression is.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    /// A literal without holes.
    Literal(Literal),
    /// A literal with holes.
    Template(Template),
    /// A local.
    Local(LocalId),
    /// A name that stands for something outside of the body, used as a value.
    Name(NameRef),
    /// In an invariant: the field with this name of the value it is about.
    OwnField(Symbol),
    /// `-x` or `!x`.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// The operand.
        operand: ExprId,
    },
    /// An operator that evaluates both sides.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left side.
        left: ExprId,
        /// The right side.
        right: ExprId,
    },
    /// An operator that evaluates its right side only when it is needed.
    Logic {
        /// The operator.
        op: LogicOp,
        /// The left side.
        left: ExprId,
        /// The right side.
        right: ExprId,
    },
    /// `x in c`. What is converted there is said with the
    /// [comparisons](super#conversions-and-what-later-passes-insert).
    In {
        /// The value looked for.
        value: ExprId,
        /// Where.
        within: Within,
    },
    /// `x is p`.
    Is {
        /// The value.
        value: ExprId,
        /// The pattern. Its bindings are locals of the body.
        pat: PatId,
    },
    /// `throw e`; its type is `never`.
    Throw(ExprId),
    /// A field of a record, a row or an error.
    ///
    /// Where the subject is a [`Relation`](ExprKind::Relation) that may lead
    /// nowhere, the field is `null` there, and the node's type is nullable
    /// (§18.4). No other value that may be `null` has fields: for one there is
    /// a [`Safe`](ExprKind::Safe) or a [`Narrow`](ExprKind::Narrow).
    Field {
        /// The value that has it.
        subject: ExprId,
        /// The name.
        name: Symbol,
    },
    /// `x?.…`: `null` if `x` is, else `access`, in which `receiver` stands for
    /// `x`. `access` is everything that the `?.` guards.
    Safe {
        /// The value before `?.`.
        subject: ExprId,
        /// That value without `null`.
        receiver: LocalId,
        /// What is read from it.
        access: ExprId,
    },
    /// `x[i]` or `x[a..b]`.
    Index {
        /// The list, map or bytes.
        subject: ExprId,
        /// The place in it.
        at: At,
    },
    /// A call.
    Call(Call),
    /// A call of a library entry of form 6, whose first parameter is a place:
    /// the place is evaluated once, changed and assigned. The new value is
    /// checked as after an [assignment](StmtKind::Assign).
    Update {
        /// The place.
        place: Place,
        /// The call. The parameter of the place has no argument.
        call: Call,
    },
    /// A member of a table, a row or a query, what an `sql` literal offers, or
    /// `Deferred`: an open family of names.
    ///
    /// The defaults that run in an `insert` or `upsert` are not listed: they
    /// are those of the [columns](crate::ty::TableDecl::columns) that have one
    /// and that the record given lacks.
    ///
    /// Its arguments are converted like those of every call:
    ///
    /// - `limit`, `offset`, `batches` and the `size` of `page` take an `int`,
    ///   so a refined number stands in a [`Conversion::Unrefine`];
    /// - `where(f: v)` compares `f` with `v`, and `v` is converted like a side
    ///   of [`==`](super#conversions-and-what-later-passes-insert); the field,
    ///   which has no node, has the type of the converted `v`;
    /// - `find` and `get` with a key take an `id`, so a row stands in a
    ///   [`Conversion::RowToId`];
    /// - `T.id(v)` takes a value of the type of a declared key, refinement
    ///   included, and so checks it where it has to be checked (§5.5(4)). For
    ///   a generated key it takes a `str`.
    Operation {
        /// What it belongs to.
        subject: Subject,
        /// The name.
        name: Name,
        /// The arguments.
        args: Vec<Arg>,
        /// `it` in the arguments of an `update` (§18.9): the stored row. An
        /// `update` always declares it, named or not, and no other operation
        /// does: the `it` of a trailing block is a parameter of its lambda.
        it: Option<LocalId>,
    },
    /// A relation that is followed: to one, it yields the row; to many, a
    /// query (§17.2, §17.3).
    ///
    /// The row is nullable if the column is, or if the subject is itself a
    /// relation that may lead nowhere. So `r.a.b.f` with a nullable `a` is a
    /// `Field` over two of these, all three nullable, with nothing between
    /// them. A relation to many has no nullable subject.
    ///
    /// A relation to one is followed in four places: in the lambdas of a query
    /// (§18.4), in a projection (§18.6), in the changes of an `update`
    /// (§18.9(2)) and in the condition of a policy (§21.1(1)). A row in the
    /// program has the key of the other one, as a [`Field`](ExprKind::Field)
    /// (§17.3(1)).
    Relation {
        /// The row.
        subject: ExprId,
        /// The name of the relation.
        name: Symbol,
    },
    /// `x.{ … }`.
    Project {
        /// The record, row, list, query or nullable form of one.
        subject: ExprId,
        /// The value that the entries are read from.
        it: LocalId,
        /// The entries, in order, with short forms written out over `it`.
        entries: Vec<ProjectEntry>,
    },
    /// A record literal.
    Record {
        /// The entries, in order. Of two for one field the later wins.
        entries: Vec<RecordEntry>,
        /// The fields left out whose defaults run, in the order declared: the
        /// places among [`Types::constructor_fields`](crate::ty::Types::constructor_fields)
        /// of the type.
        defaults: Vec<u32>,
    },
    /// A list literal.
    List(Vec<ExprId>),
    /// A map literal.
    Map(Vec<(ExprId, ExprId)>),
    /// A block. Its type is that of its value; `never` if it ends in
    /// `return`, `break` or `continue`; else `void`. Where nothing uses the
    /// value, see [there](super#values-that-are-not-used).
    Block(Block),
    /// `if`. Without `else` it has type `void` if its branch yields nothing,
    /// else `T?` for a branch of type `T`, and is `null` if the condition
    /// does not hold (§7.5); the branch then has type `T?`, too. Where nothing
    /// uses the value, see [there](super#values-that-are-not-used).
    If {
        /// The condition.
        cond: ExprId,
        /// The branch taken if it holds.
        then: ExprId,
        /// The other branch: a block, or the next `if`.
        otherwise: Option<ExprId>,
    },
    /// `match`. For the types of its arms see
    /// [there](super#values-that-are-not-used).
    Match {
        /// The value.
        subject: ExprId,
        /// The arms, in order.
        arms: Vec<Arm>,
    },
    /// `e catch …`. For the types of `e` and the arms see
    /// [there](super#values-that-are-not-used).
    Catch {
        /// What may throw.
        operand: ExprId,
        /// What happens then.
        handler: Handler,
    },
    /// `for`. It has type `void`, or a list type where it yields one.
    For {
        /// What it runs over.
        over: Over,
        /// The names: the element; an index and the element; or a key and
        /// its value.
        names: Vec<LocalId>,
        /// The body, run once for each step.
        body: ExprId,
        /// Whether the values of the body are collected, as in markup
        /// (§14.4).
        yields: bool,
    },
    /// A lambda, also one that is written as a trailing block.
    Lambda(LambdaId),
    /// An element of HTML.
    Element(Element),
    /// `<>…</>`.
    Fragment(Vec<Child>),
    /// An implicit conversion of §5.11. From one nullable type to another it
    /// converts the value and leaves `null` as it is. The operand is no block,
    /// `if`, `match` or `catch`: what these yield is converted
    /// [in them](super#values-that-are-not-used).
    Convert {
        /// The value.
        operand: ExprId,
        /// How it becomes a value of this node's type.
        conversion: Conversion,
    },
    /// A stable path whose test for `null` has succeeded (§5.12): a local that
    /// is no `var`, a top-level `let`, a context or a field that an invariant
    /// names, and the fields and relations read from it.
    Narrow(ExprId),
    /// The conversion of a result to a response (§13.1), at a result position
    /// of a route or the first argument of `respond` and `created`. A later
    /// task inserts it: in the first place in each branch, in the second around
    /// the whole, and [nowhere else](super#values-that-are-not-used). The type
    /// argument of those two stays the type of the value.
    ResultConversion(ResultConversion),
    /// A link or an asset path that was checked against the program (§13.5, §14.9).
    /// A later task inserts it around the literal.
    Link {
        /// The literal.
        literal: ExprId,
        /// What it leads to.
        target: LinkTarget,
    },
    /// Something an error was reported for. Its type is the error type.
    Error(Vec<ExprId>),
}

/// A name of something outside of the body, as a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameRef {
    /// A function or a component.
    Function {
        /// The declaration.
        def: DefId,
        /// Its type arguments.
        type_args: Vec<Ty>,
    },
    /// A function of the library.
    Entry {
        /// The entry.
        entry: EntryRef,
        /// Its type arguments.
        type_args: Vec<Ty>,
    },
    /// A client function.
    ClientFn(DefId),
    /// A top-level `let`.
    Let(DefId),
    /// A context.
    Context(ContextRef),
    /// A table: all its rows, as a query.
    Table(DefId),
    /// A case of an enum without a payload; the enum is the node's type.
    Case(u32),
}

/// A literal without holes: a number, a text, `true`, `false` or `null`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Literal {
    /// How it is written.
    pub kind: LiteralKind,
    /// Its source text, delimiters included.
    pub text: Box<str>,
    /// Its value, once a later task has read it.
    pub value: Option<Value>,
}

/// How a literal is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LiteralKind {
    /// `INT`; its type may be another numeric type.
    Int,
    /// `DECIMAL`.
    Decimal,
    /// `FLOAT`.
    Float,
    /// `DURATION`.
    Duration,
    /// `SIZE`.
    Size,
    /// `STRING`.
    Str,
    /// `RAW_STRING`.
    RawStr,
    /// `SQL`.
    Sql,
    /// `SH`.
    Sh,
    /// `REGEX`.
    Regex,
    /// `CRON`.
    Cron,
    /// `true`.
    True,
    /// `false`.
    False,
    /// `null`.
    Null,
}

/// The value of a literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `true` or `false`.
    Bool(bool),
    /// An `int`.
    Int(i64),
    /// A `decimal`, in units of 10⁻¹⁸.
    Decimal(i128),
    /// A `float`.
    Float(FloatBits),
    /// A `duration`, in microseconds.
    Duration(i64),
    /// A text, after escapes.
    Text(Box<str>),
    /// `null`.
    Null,
}

/// A literal with holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// What it is a literal of.
    pub kind: TemplateKind,
    /// Its texts and holes, in order.
    pub parts: Vec<TemplatePart>,
}

/// What a literal with holes is a literal of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TemplateKind {
    /// Text.
    Str,
    /// `sql"…"`: a hole is a parameter of the statement.
    Sql,
    /// `sh"…"`: a hole is one argument.
    Sh,
}

/// A part of a literal with holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplatePart {
    /// Text between holes.
    Text(Text),
    /// A hole.
    Hole(ExprId),
}

/// A piece of text in a template or in markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    /// The source text.
    pub text: Box<str>,
    /// The text it stands for, once a later task has read it.
    pub value: Option<Box<str>>,
    /// Where it stands.
    pub span: Span,
}

/// An operator with one operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UnaryOp {
    /// `-`.
    Neg,
    /// `!`.
    Not,
}

/// An operator that evaluates both sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BinaryOp {
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `*`.
    Mul,
    /// `/`.
    Div,
    /// `%`.
    Rem,
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `<`.
    Lt,
    /// `<=`.
    Le,
    /// `>`.
    Gt,
    /// `>=`.
    Ge,
}

/// An operator that evaluates its right side only when it is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogicOp {
    /// `&&`.
    And,
    /// `||`.
    Or,
    /// `??`. The whole has the type in which its sides join (§5.12(1)), and
    /// the left side has that type or `null`: where the value in it is to be
    /// converted, a [`ExprKind::Convert`] from `T?` to `U?` stands around it.
    Coalesce,
}

/// Two ends of a range. A range is no value, so this is no expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    /// The lower end.
    pub low: ExprId,
    /// The upper end.
    pub high: ExprId,
    /// Whether the upper end belongs to it: `..`, not `..<`.
    pub inclusive: bool,
}

/// What `in` looks into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Within {
    /// A list, or the keys of a map.
    Values(ExprId),
    /// A range.
    Range(Range),
}

/// What stands in the brackets of an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// One place, or a key.
    One(ExprId),
    /// A range of places.
    Range(Range),
}

/// A call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// What is called.
    pub callee: Callee,
    /// The arguments as they are written, from left to right. The value before
    /// the dot of `x.f(y)` is the first.
    pub args: Vec<Arg>,
    /// The parameters that have no argument. Their defaults run after the
    /// arguments, in the order declared.
    pub defaults: Vec<u32>,
    /// How it is written.
    pub form: CallForm,
    /// Where the name of what is called stands, with the path before it if
    /// one is written. For a function value this is the place of the value,
    /// for [`Callee::Parse`] and [`Callee::Cases`] that of the type.
    pub name: Span,
}

/// How a call is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CallForm {
    /// `f(x)`.
    Plain,
    /// `x.f(y)`.
    Dot,
    /// `x.f`, without parentheses, as `req.path`.
    Bare,
    /// `<Name … />`: attributes are arguments with a label, and a name alone
    /// is `true`. A component that declares `children` always gets that
    /// argument, last: an [`ExprKind::Fragment`] with what stands between the
    /// tags, empty if the tag has no content. Its label has an empty span
    /// where the content ends.
    ///
    /// The attributes of `<Field>` that are no parameters of it (§15.3(5)) are
    /// one argument, `attributes`, in the place of the first of them: a list
    /// of records with `name` and `value`, in the order written. A record has
    /// the span of its attribute, the text `name` that of the attribute's
    /// name, and the list reaches from the first to the last. What stands
    /// nowhere, the label and the names of the fields, has an empty span where
    /// the attribute begins.
    Tag {
        /// Where the name stands in the closing tag, if there is one.
        close: Option<Span>,
    },
}

/// What is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callee {
    /// A function or a component.
    Function {
        /// The declaration.
        def: DefId,
        /// Its type arguments.
        type_args: Vec<Ty>,
    },
    /// A job, whose body runs at once.
    Job(DefId),
    /// A function of the library.
    Library {
        /// The entry.
        entry: EntryRef,
        /// Its type arguments. One that only omitted parameters mention may
        /// be the placeholder type (SFI-80).
        type_args: Vec<Ty>,
        /// The job given to a parameter of form 3.
        job: Option<GivenJob>,
        /// The member chosen at each parameter of form 7 that has an argument
        /// or a default: the parameter's place, and the type.
        choices: Vec<(u32, Ty)>,
    },
    /// A client function.
    ClientFn(DefId),
    /// A function value.
    Value(ExprId),
    /// The constructor of a record type, with the type as written.
    Record(Ty),
    /// The constructor of a case of an enum; the enum is the node's type.
    Case(u32),
    /// The constructor of an error.
    Error(DefId),
    /// `int(x)`, `decimal(x)`, `float(x)` or `str(x)`; the type is the
    /// node's.
    Convert,
    /// `T.parse(text)`.
    Parse(Ty),
    /// `E.cases()`.
    Cases(Ty),
}

/// The job given to a library entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GivenJob {
    /// The job.
    pub def: DefId,
    /// Its parameters that the call leaves out and whose defaults run, in the
    /// order declared.
    pub defaults: Vec<u32>,
}

/// An argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arg {
    /// What it is for.
    pub param: ArgParam,
    /// The label, if one is written.
    pub label: Option<Name>,
    /// What is given.
    pub value: ArgValue,
}

/// What an argument is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArgParam {
    /// The parameter of the callee at this place, or the field of the record
    /// type, case or error that it constructs.
    Param(u32),
    /// The parameter at this place of the job that is given with it
    /// (`...job` of form 3).
    JobParam(u32),
    /// The context that gets the value (`...context` of form 4).
    Context(ContextRef),
    /// The argument at this place of a function value or an operation: they
    /// have no named parameters here.
    Position(u32),
    /// The argument with this label of an operation.
    Label(Symbol),
}

/// What is given as an argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgValue {
    /// A value.
    Expr(ExprId),
    /// The name of a type (form 2). A table's name written as the type of a
    /// key stands for the table's id (§5.13(5)): for `key: Berth` this holds
    /// `id<Berth>`, at the span of the name, and so does the type argument
    /// that it decides. What is given for a key is then an `id<Berth>`, and a
    /// row stands in a [`Conversion::RowToId`].
    Type(TypeRef),
    /// The name of a job (form 3).
    Job {
        /// The job.
        def: DefId,
        /// Where its name stands.
        span: Span,
    },
}

/// What an operation belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// A table, by its name.
    Table {
        /// The table.
        def: DefId,
        /// Where its name stands.
        span: Span,
    },
    /// A row, a query, an `sql` literal or another value.
    Value(ExprId),
    /// Nothing: a construct of markup that is no function of the library.
    /// `Deferred` is one (§14.7); `Field` and `Json` are calls.
    Markup,
}

/// An entry of a projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectEntry {
    /// A field of the result.
    Field {
        /// Its name.
        name: Name,
        /// Its value. A query here fills a field that is a list.
        value: ExprId,
    },
    /// `...T`: every field of `T`.
    Spread(TypeRef),
}

/// An entry of a record literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordEntry {
    /// A field.
    Field {
        /// Its name.
        name: Name,
        /// Its value.
        value: ExprId,
    },
    /// `...x`: every field of `x`.
    Spread(ExprId),
}

/// The statements and the value of a block.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Block {
    /// The statements, in order.
    pub stmts: Vec<StmtId>,
    /// The expression at its end, whose value is the block's. If a block ends
    /// with an expression it is this one and no statement, whatever its type.
    /// If the value has to be converted, the conversion stands here.
    pub value: Option<ExprId>,
}

/// An arm of a `match` or a `catch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arm {
    /// The pattern.
    pub pat: PatId,
    /// The condition after `if`.
    pub guard: Option<ExprId>,
    /// What it yields. Where the value of the whole is used, this has its type
    /// or `never`; elsewhere it has a type of its own.
    pub body: ExprId,
    /// Where it stands.
    pub span: Span,
}

/// What follows `catch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handler {
    /// `e => …` or `_ => …`: every error.
    All {
        /// The error.
        error: Option<LocalId>,
        /// What it yields.
        body: ExprId,
    },
    /// Arms. An error that no arm matches is thrown on.
    Arms(Vec<Arm>),
}

/// What a `for` runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    /// A list.
    List(ExprId),
    /// A map, in the order of its keys.
    Map(ExprId),
    /// A range of `int`.
    Range(Range),
    /// A stream.
    Stream(ExprId),
    /// A query, whose rows arrive in batches.
    Query(ExprId),
}

/// An element of HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// Its name.
    pub name: Name,
    /// Its attributes, in order.
    pub attrs: Vec<Attr>,
    /// Its content.
    pub children: Vec<Child>,
}

/// An attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// Its name.
    pub name: Name,
    /// Its value; `None` for a name alone.
    pub value: Option<ExprId>,
}

/// A part of the content of markup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Child {
    /// A run of text (§2.10): [`Text::text`] is the whole run as written, and
    /// its value what the rule for white space leaves of it. A run of which
    /// that leaves nothing, such as the line break between two tags, has no
    /// child.
    Text(Text),
    /// The content of `script` or `style`, which is not escaped.
    Raw(Text),
    /// A comment.
    Comment(Text),
    /// A hole.
    Hole(ExprId),
    /// An element, a component, a fragment or a construct.
    Markup(ExprId),
}

/// The implicit conversions of §5.11, by row.
///
/// Where one value takes several, they stand in one order, from the inside
/// out: `Unrefine`; one of `IntToDecimal`, `RowToId`, `Record` and `ToError`;
/// `Refine`; `Nullable`. There is none between a type and itself, and an
/// `Unrefine` only where what is around it does not take the refined value. A
/// `Record` always does, and a `Refine` unless something inside loses a
/// refinement as well. A block and a branching have none around them: it is
/// [further inside](super#values-that-are-not-used).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conversion {
    /// Row 3: to a nullable type.
    Nullable,
    /// Row 4: an `int` to a `decimal`.
    IntToDecimal,
    /// Row 5: a row to its key.
    RowToId,
    /// Row 6: a refinement is dropped, here or inside the type, as far as this
    /// row [reaches](super#what-row-6-reaches). A type around that one may keep
    /// its own conditions, as from `[int(0..9)](..3)` to `[int](..3)`.
    Unrefine,
    /// Row 7: to a refinement, from the base or from another refinement of it.
    /// All conditions of this node's type are checked. If a refinement inside
    /// the type goes at the same time, as from `[int(1..5)]` to `[int](..3)`,
    /// that is an `Unrefine` before, to the type without conditions of its own.
    /// Where an `Unrefine` leads to this node's type, nothing is checked.
    Refine {
        /// Whether the check was made when the program was compiled, so that
        /// none runs (§5.5(4)). It is for a [`Literal`](ExprKind::Literal) and
        /// for `-` before one, and for nothing else: not for a string with
        /// holes, a list or a map, `[]` and `[:]` included, a record or a
        /// value whose refinement is narrower.
        proved: bool,
    },
    /// Row 8: from a record type or a row to a record type with other fields,
    /// or with the same of which some may now be absent. A refinement that a
    /// field loses goes with it; if that is all that changes, it is an
    /// `Unrefine`. From a row it is always this one, with no field dropped if
    /// the record has them all.
    Record {
        /// The fields that are dropped, in the order of the operand's type.
        dropped: Vec<Symbol>,
        /// The fields that defaults fill, in the order of this node's type. A
        /// field `f?: T` that the operand lacks stays absent and is not one.
        filled: Vec<Symbol>,
    },
    /// Row 9: an error type to `Error`.
    ToError,
    /// Row 10: the value of a lambda's body, or of the call that `on E => f`
    /// stands for, is discarded. A block, `if`, `match` or `catch` there
    /// needs none.
    Discard,
}

/// The conversion of a result to a response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultConversion {
    /// The value; `None` where a position without one ends in 204.
    pub operand: Option<ExprId>,
    /// The row of the table in §13.1.
    pub row: ResultRow,
    /// Its effects: a projected query reads the database here.
    pub effects: Option<Effects>,
    /// Whether it can wait.
    pub can_wait: Option<bool>,
}

/// The rows of the table in §13.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ResultRow {
    /// A `Response`.
    Response,
    /// `void`.
    Void,
    /// `html`.
    Html,
    /// `stream<T>`.
    Stream,
    /// A projected query.
    Query,
    /// Any other data that can be encoded.
    Data,
}

/// What a checked link leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// The route whose path matches best (§12.2(7)), of whatever verb
    /// (§13.5(3)); if several have that path, the first of them in the order
    /// of the ids. Whoever looks for one verb asks for the others with the
    /// same path.
    Route(DefId),
    /// A file among the assets, by its path there.
    Asset(Box<str>),
}

/// What can be assigned: a `var`, or a part of its value that fields and
/// indexes lead to.
///
/// Every step starts from what reading the place before it yields. So none
/// follows a field that may be absent, which reads as a `T?`: a test for `null`
/// does not narrow a `var` (§5.12). What an operator before `=` or an updating
/// call works on is read as well (§7.1(4), §6.2(3)), so neither is there for
/// such a field, nor for an entry of a map, which may be missing (§7.6(5)).
/// Whether a step may follow one to an entry, as in `m[k].f = e`, is for the
/// checker to say.
///
/// What a change of it has to check follows from the types in it:
///
/// - the conditions of the place's own type, but only for a new value that is
///   computed there: after `op=` and after an [updating
///   call](ExprKind::Update). For `=` the right side has the type of the place
///   already, with a [`Conversion::Refine`] where a check is due;
/// - the invariants of each record type that a step to a field leaves, the
///   innermost first (§5.5(6), §7.4(5)). A step to an element or an entry
///   leaves none.
///
/// These are [`Types::conditions`](crate::ty::Types::conditions) of
/// [`PlaceStep::ty`] and of [`Place::root_ty`]. No node stands for them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Where it starts.
    pub root: PlaceRoot,
    /// The type of the root: that of the local. A test for `null` does not
    /// narrow a `var` (§5.12).
    pub root_ty: Ty,
    /// The steps, in order.
    pub steps: Vec<PlaceStep>,
    /// Where the name that it starts with stands.
    pub root_span: Span,
    /// Where it stands.
    pub span: Span,
}

impl Place {
    /// The type of the place.
    #[must_use]
    pub fn ty(&self) -> Ty {
        self.steps.last().map_or(self.root_ty, |step| step.ty)
    }
}

/// Where a place starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaceRoot {
    /// At a local.
    Local(LocalId),
    /// At something an error was reported for.
    Error(Vec<ExprId>),
}

/// A step of a place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceStep {
    /// What it goes to.
    pub kind: StepKind,
    /// The type of the place after it: what an assignment takes (§7.4(4)).
    ///
    /// - Of a field it is the field's type, and `T?` for a field `f?: T` that
    ///   may be absent, which is what reading it yields (§5.4(3)).
    /// - Of an element it is the type of the list's elements.
    /// - Of an entry it is the type of the map's values, although reading the
    ///   entry yields a nullable.
    pub ty: Ty,
    /// Where it stands.
    pub span: Span,
}

/// What a step of a place goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepKind {
    /// A field.
    Field(Symbol),
    /// An element of a list, or the entry of a key.
    Index(ExprId),
    /// Something an error was reported for.
    Error(Vec<ExprId>),
}

/// A statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    /// Where it stands.
    pub span: Span,
    /// What it is.
    pub kind: StmtKind,
}

/// What a statement is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StmtKind {
    /// `let`. The binding is a pattern that always matches. A name in braces
    /// for a field that may be absent has a nullable type and is `null` then
    /// (§7.3(3)); in a `match`, `is` or `catch` such a pattern would not match
    /// (§7.9). The same holds for the names of a [`Branch`].
    Let {
        /// The binding.
        pat: PatId,
        /// The type, if one is written.
        ty: Option<TypeRef>,
        /// The value.
        value: ExprId,
    },
    /// `var`.
    Var {
        /// The variable.
        local: LocalId,
        /// The type, if one is written.
        ty: Option<TypeRef>,
        /// The first value.
        value: ExprId,
    },
    /// An assignment. For what is checked after it see [`Place`].
    Assign {
        /// The place.
        place: Place,
        /// The operator of `op=`; `None` for `=`.
        op: Option<BinaryOp>,
        /// The right side. For `=` it has the type of the place, so a `1` for
        /// a field `f?: int` stands in a [`Conversion::Nullable`], as `null`
        /// does there. For `op=` it has that of the operator's right operand
        /// (§6.10).
        value: ExprId,
    },
    /// `while`.
    While {
        /// The condition.
        cond: ExprId,
        /// The body.
        body: ExprId,
    },
    /// `return`.
    Return(Option<ExprId>),
    /// `break`.
    Break,
    /// `continue`.
    Continue,
    /// `require`.
    Require {
        /// The condition.
        cond: ExprId,
        /// What happens if it does not hold.
        otherwise: Otherwise,
    },
    /// `defer`.
    Defer(ExprId),
    /// `parallel`.
    Parallel(Vec<Branch>),
    /// An expression before the end of a block, whose value is not used.
    Expr(ExprId),
}

/// What a `require` throws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Otherwise {
    /// `Forbidden()`, for a `require` that names no error. Its condition has to
    /// read a context (§9.5(3)).
    Bare,
    /// This error.
    Error(ExprId),
    /// `Invalid` with this message.
    Message(ExprId),
}

/// A branch of `parallel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// What its value is bound to: locals of the block around the
    /// `parallel`.
    pub pat: Option<PatId>,
    /// The type, if one is written.
    pub ty: Option<TypeRef>,
    /// What it does.
    pub lambda: LambdaId,
    /// Where it stands.
    pub span: Span,
}

/// A pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pat {
    /// The type of the values it is matched against. `null` is matched only by
    /// `null`, `_` and a name (§7.9(2)), so every other pattern has the type
    /// without it, whatever the subject's type is; `p | q` has the subject's.
    /// For a field `f?: T` that is `T`, because a test finds a field that is
    /// there, but `T?` in a [`let`](StmtKind::Let).
    pub ty: Ty,
    /// Where it stands.
    pub span: Span,
    /// What it is.
    pub kind: PatKind,
}

/// What a pattern is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatKind {
    /// `_`.
    Wildcard,
    /// A name.
    Bind(LocalId),
    /// A literal.
    Literal(PatLiteral),
    /// A range of numbers.
    Range {
        /// The lower end.
        low: PatLiteral,
        /// The upper end.
        high: PatLiteral,
        /// Whether the upper end belongs to it.
        inclusive: bool,
    },
    /// A case of an enum, written `.name` or with the enum's name.
    Case {
        /// Its place among the cases.
        case: u32,
        /// Where its name stands, with the path before it if one is written.
        name: Span,
        /// The fields matched.
        fields: Vec<FieldPat>,
    },
    /// An error type, or the library's `Fault`, which is no error but is
    /// matched like one (§7.9). `Error` is not among them: a pattern for
    /// every error is a name or `_`.
    ErrorType {
        /// The error, or `Fault`.
        error: DefId,
        /// Where its name stands, with the path before it if one is written.
        name: Span,
        /// The fields matched: those declared, and what every error has.
        fields: Vec<FieldPat>,
    },
    /// `{ a, b: p }`, or the binding of a `let` with braces.
    Record(Vec<FieldPat>),
    /// `[a, b, ...rest]`.
    List {
        /// The patterns of the first elements.
        items: Vec<PatId>,
        /// What the others are matched against; `None` if there may be none.
        rest: Option<Rest>,
    },
    /// `p | q`. A name bound by each of them is one local.
    Or(Vec<PatId>),
    /// Something an error was reported for.
    Error(Vec<PatId>),
}

/// A literal in a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatLiteral {
    /// Whether a `-` stands before it.
    pub negative: bool,
    /// The literal. Its value does not include the sign.
    pub literal: Literal,
}

/// A field in a pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldPat {
    /// Its name.
    pub name: Name,
    /// What its value is matched against.
    pub pat: PatId,
}

/// `...` or `...rest` in a list pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rest {
    /// The list of the other elements, if it has a name.
    pub local: Option<LocalId>,
    /// Where it stands.
    pub span: Span,
}
