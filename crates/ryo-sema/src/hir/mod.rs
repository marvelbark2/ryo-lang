//! The checked program: a typed tree in which every name is resolved (§5.10,
//! §29.3).
//!
//! The checker builds a [`Program`]; effect inference, the web and data rules,
//! lowering, the editor server and the surface read it. Later tasks fill the
//! slots it leaves open. It is owned, `Send` and `Sync`, and holds no
//! reference to a source or a syntax tree.
//!
//! # What is where
//!
//! - [`Package`], [`Module`] and [`Def`] hold the headers, with a span on
//!   every name and type in them. The contents of declared types are in the
//!   [type table](crate::ty::Types), which owns the names, too.
//! - A [`Site`] is a place in a header where an expression stands: a default,
//!   a condition, an option. Its value is a body.
//! - A [`Body`] is one unit of checked code: of a function for one
//!   combination of type arguments, of a route, a job, a site and so on.
//! - A [`LibraryEntry`] is what the program knows of a function of the
//!   library that it uses, under an owned [`EntryRef`](crate::ty::EntryRef).
//!
//! # A body is a tree in vectors
//!
//! Expressions, statements, patterns, locals and lambdas lie in one vector
//! each, and name each other by dense ids. A node is added after what is in
//! it. This makes a body one unit to copy, compare, cache and move between
//! threads, makes dropping it independent of its depth, and lets any fact be
//! kept beside it in an [`IdMap`], such as the plan of a
//! query or whether one call can wait.
//!
//! **No body names a local of another one.** A lambda is a part of the body it
//! is written in: it shares the vectors, so a captured variable is the same
//! [`LocalId`] inside and outside, and [`Lambda::captures`] lists them. A
//! default and an `in` scope are bodies of their own; the parameters before
//! theirs are parameters of that body, marked [`LocalOrigin::Earlier`], and
//! whoever runs it passes them.
//!
//! # Ids and order
//!
//! Definitions are numbered in the order of the source: the library, then
//! packages, both as the caller gives them, then module path, file name and
//! position. Sites follow their declarations. The verifier refuses any other
//! order. [`ProgramBuilder::finish`] puts the bodies in the order of their
//! owners. Several of one function are sorted by how their type arguments are
//! printed. The ids inside a body depend on nothing outside of it.
//!
//! [`Body::map_ids`] maps every definition, site, type, name and span of a
//! body to another. It serves two callers:
//!
//! - **The cache.** A body checked before a declaration was added keeps its
//!   nodes; its definitions have moved, and the walk follows them.
//! - **Threads.** Each thread that checks bodies interns into a copy of the
//!   type table, [`Types::fork`](crate::ty::Types::fork). Bodies are taken
//!   back in the order of their owners with [`Merge`](crate::ty::Merge) as
//!   the map. So neither ids nor printing depend on which thread did what.
//!
//! # Conversions and what later passes insert
//!
//! A conversion of §5.11 is a node, [`ExprKind::Convert`], with its row. The
//! same holds for narrowing (§5.12) and for the conversion of a result to a
//! response (§13.1). Rows 1 and 2 change nothing and have no node.
//!
//! This holds wherever a value has to have a type: for what is assigned,
//! given to a call or an [operation](ExprKind::Operation), returned, put into
//! a record, list or map, and for operands. In particular, the two sides of a
//! comparison have one type (§6.3). Where they come with two, one side is
//! converted:
//!
//! - a refined value beside its base becomes the base (row 6), and so do both
//!   where they are refined in two ways. The same is true of each place inside
//!   a type, and what both have there stays: a `[int(0..9)](..3)` beside an
//!   `[int](..3)` becomes an `[int](..3)`, and two records with a field
//!   `y: int(1..3)` keep it, whatever they lose in another field;
//! - a `T` beside a `T?` becomes a `T?` (row 3), an `int` beside a `decimal` a
//!   `decimal` (row 4), a row beside its key the key (row 5);
//! - the literal `null` beside a `T?` stays as it is, with the type of
//!   `null`;
//! - a literal beside a refined value has the base type, and the other side
//!   is converted to it. That the literal has to fit the refinement (§5.10(2),
//!   §5.5(4)) is looked at when the program is checked and leaves no trace;
//! - a numeric literal beside an operand that is none is read as what that one
//!   is (§5.10(2)). So the `1` beside a `decimal` is a literal of that type,
//!   and row 4 is for an `int` that is no literal, or for one beside another
//!   literal: `1 + 2.5` has it around the `1`.
//!   This holds behind a prefix `-` as well: the literal has the type that its
//!   negative has, and no conversion stands between the two. The other operand
//!   of `a ?? 1` is `a` without its `null`. In `x in a..b` each of the three
//!   has two others, and a literal is a `decimal` if one of these is a
//!   `decimal` and no literal. In `1 in c` the other is an element or a key.
//!
//! A side is converted only where the other one asks for it. Two values of one
//! type stay as they are, and none is checked against the refinement of the
//! other (row 7), which would throw where the comparison yields `false`. The
//! same holds for `a ?? b`, whose type is the join of the two without the
//! `null` of `a` (§5.12(1)), and for the operands of `+`, `-`, `*`, `/` and
//! `%`, which lose every refinement of their own (§6.10). The elements of two
//! lists that are added keep what they have in common.
//!
//! In `x in a..b` the three are converted like the sides of an order. In
//! `x in c` the value `x` is converted like a side of `==`, by what is in `c`.
//! `c` is converted as a whole, and only so that its elements or keys lose a
//! refinement that `x` lacks: its own conditions stay, and what a map has as
//! values loses nothing. No node can stand around one element: if they are
//! `T`, `int` or rows, and `x` is a `T?`, a `decimal` or a key, nothing is
//! converted, and each element is looked at as what `x` is.
//!
//! [`Body::edit`] is how a later pass changes a body. [`Edit::wrap`] puts a
//! node around another, which keeps its id; the new one gets the next. So
//! facts noted under ids survive every pass. What a replacement cuts off keeps
//! its id and is walked no more, and so does a local that only the replaced
//! node declared.
//!
//! The values of literals are the task of a later pass as well.
//! [`Edit::each_value`] hands it every literal and every piece of text, with
//! what it has to know to read them.
//!
//! # What row 6 reaches
//!
//! A refinement may be dropped inside a type as well, and what counts as
//! inside is decided here for every place that asks: the conversion itself,
//! the fields that a [`Record`](Conversion::Record) or a spread takes over, and
//! the values that meet in an operator.
//!
//! - Row 6 reaches into the elements of a list, the keys and values of a map,
//!   what a nullable type, a stream or a query holds, the fields of a record,
//!   and the type arguments and payloads of an enum.
//! - The type around a part that loses a refinement keeps all conditions of its
//!   own, or loses them all. A list with looser elements is as long as before,
//!   so one [`Unrefine`](Conversion::Unrefine) leads from `[int(0..9)](..3)` to
//!   `[int](..3)`, and nothing is checked. If the conditions around it are
//!   others, or some of several, that is row 7, even if the check cannot fail.
//!   It is for a whole value and not for a part of one: an `[int](..3)` becomes
//!   an `[int](..5)` by a [`Refine`](Conversion::Refine), but a record with a
//!   field of the first type is none with a field of the second.
//! - A `require` line of a generic record is another condition for each type
//!   argument, since what it says may differ: the text of a `decimal(scale: 2)`
//!   is not that of the equal `decimal` (§24.2). With
//!   `type Span<T> { x: T, require … }`, a list of `Span<int(1..9)>` may be used
//!   as one of `{ x: int }`, and not as one of `Span<int>`. A single
//!   `Span<int(1..9)>` becomes a `Span<int>` by an `Unrefine` to that record and
//!   a `Refine`, which checks the line. There is no such way if a record with a
//!   line also reaches itself: the line is met again inside, where nothing
//!   would check it.
//! - Two record types are compared by their fields, under whatever name: the
//!   same names, optional in both or in neither.
//! - It stops at an opaque type of the library: an `Atom<A>` is an `Atom<B>`
//!   only if `A` and `B` are one type. Whoever has a handle can write
//!   through it: a counter kept as an `Atom<int(0..)>` would take a negative
//!   number from a function that knows it as an `Atom<int>`. It does not reach
//!   into a function type either, nor into an `id`. A row and an error are what
//!   their declaration says, and nothing inside them can differ.
//! - A **record that reaches itself** is a type of its own, known by its
//!   declaration and type arguments. It still loses refinements. What decides
//!   is each pair of types that the two lead to, looked at once: coming back to
//!   one adds nothing. So `type A { n: int(1..5), next: A? }` may be used
//!   where `type B { n: int, next: B? }` is expected, and not the reverse. If
//!   the two differ in nothing but their names, each may be used as the other;
//!   they are two types all the same, so an [`Unrefine`](Conversion::Unrefine)
//!   stands there, which drops nothing. Where two such values meet in an
//!   operator, the one that is written later is converted, and in `x in c` it
//!   is `x`. If each of the two has a refinement that the other lacks, both
//!   are converted to a declared type without these, and where several types
//!   have that form, any of them may be the one.
//! - A **declaration that grows**, such as `type Nest<T> { below: Nest<[T]>? }`,
//!   leads to types without end ([`Types::grows`](crate::ty::Types::grows)),
//!   and no comparison of what is in it would come to one. Its types are known
//!   by the declaration and the identities of the type arguments, and that is
//!   all that is asked here, too: neither a `Nest<int(1..5)>` nor a type of
//!   another declaration of the same form becomes a `Nest<int>`.
//!
//! # Values that are not used
//!
//! One source has one tree, so the tree does not leave open what §7.1, §7.2
//! and §7.5 say about a value that nothing uses:
//!
//! - An expression at the end of a block is its [`Block::value`], whatever
//!   type it has, `void` included, and whether or not anything uses it.
//!   [`StmtKind::Expr`] stands only before the end.
//! - The value is not used of a [`StmtKind::Expr`], of what a `defer` runs, of
//!   what a `while` repeats, or a `for` that is not in markup, of a body whose
//!   [result](Body::result) is `void`, and of a lambda whose result is `void`.
//!   Where the value of a block, `if`, `match` or `catch` is not used, neither
//!   are those of its last expression, its branches and its arms.
//! - A block, `if`, `match` or `catch` whose value is not used has type
//!   `never` if none of its ends is reached, and `void` otherwise. What is in
//!   it keeps its own type and gets no conversion, so the arms of such a
//!   `match` may differ (§7.2(5)).
//! - Where the value is used, a block has the type of its last expression.
//!   The branches of the other three are converted to one type, the join or
//!   the one expected (§5.11); one of type `never` stays as it is. If that
//!   type is `void`, the value is not used. The branches of a `catch` are its
//!   operand and what its handler yields.
//! - A value is converted where it comes from. What is expected of a block,
//!   `if`, `match` or `catch` is expected of the last expression in it and of
//!   each branch (§5.10(1)), so the conversion stands around that expression,
//!   and where this one is a block or a branching again, further inside. The
//!   four never are the operand of an [`ExprKind::Convert`], whatever asks for
//!   the other type, an operand beside them included. A value that is
//!   discarded gets no conversion here, and a [`Narrow`](ExprKind::Narrow)
//!   stands around a path, which none of the four is.
//!   At the operand of a `catch` the place can be noticed. That operand is the
//!   first of the branches (§5.10(5), §9.4(4)), so its conversion is a part of
//!   what may throw: a refinement that does not hold there is a fault that an
//!   arm for `Fault` gets, and so are the errors of a default that a
//!   [`Record`](Conversion::Record) fills in there for the handler.
//! - The *result positions* of a route (§13.1) are used, but not joined: each
//!   becomes a response for itself. An `if`, `match` or `catch` there has the
//!   type of its branches if they have one, and otherwise `Response`.
//!   Once the [conversions](ExprKind::ResultConversion) are in, it is
//!   `Response` everywhere.
//! - Only an [`ExprKind::ResultConversion`] can stand outside, which a later
//!   pass puts in. It has two places and no others:
//!   - The first argument of `respond` and `created` is one value with one
//!     type, which the call has as its type argument, and one row converts it
//!     (§13.2). So the node stands around the whole of it, a block or a
//!     branching included, and what is in there is converted to that type.
//!   - At a result position of a route it stands in each branch, for the
//!     branches are positions themselves and may convert by different rows
//!     (§13.1(5)). Where a statement ends a block, it is the value of that
//!     block, without an operand. An `if` without `else` is the exception that
//!     it stands around: that `if` is `void`, and nothing in it runs where its
//!     condition is `false`.
//!
//!   An expression of type `never` gets none, as nothing comes of it.
//! - A lambda whose result is `void` may have another expression as its body,
//!   one that yields a value. It stands in a [`Conversion::Discard`]
//!   (§5.11, row 10), and so does the call that is the body of `on E => f`.
//!   There is no other place for that conversion.
//!
//! # Bodies that nobody wrote as such
//!
//! - A route or an `on` with the name of a function has a body: one call of
//!   that function, with parameters like the function's. So what makes a
//!   response of its result can stand there (§13.1(4)), and the slots have an
//!   owner. The header keeps the name.
//! - A guard is a block with its `require` as the one statement, so the error
//!   after `else` is where every other one is.
//! - The body of an invariant names the fields as [`ExprKind::OwnField`],
//!   that of a policy has the row as its parameter `it`.
//!
//! # Slots
//!
//! `None` in a slot says "not computed", which is not "empty". The printed
//! form shows every slot that is filled. [`Slots`] has one for the effects of
//! a body and one each for those of the blocks it gives to `after_commit` and
//! `after_response`, which do not count as its own (D-57).
//!
//! # Positions
//!
//! Every node, local and name in a header has a span. [`Program::at`] finds
//! what stands at a byte of a file, and [`Program::declaration`] where that is
//! declared. A node that the checker inserts takes its span from the one that
//! it stands for, and yields to what was written there.
//!
//! A written type is one [`TypeRef`](crate::ty::TypeRef) with the span of the
//! whole, which names nothing by itself. The names in it, such as `Row` in
//! `[Row]?`, are [mentions](Mention), kept beside the header or the body that
//! they stand in. Whoever builds a program adds them; a type whose names were
//! not added is found as a type without a meaning, never with that of a part.
//! [`Meaning`] says which words have none.
//!
//! Mentions are for the editor: no pass needs them, and the printed form shows
//! neither them nor any span.
//!
//! # Depth
//!
//! §1.4 allows 256 nested levels, and a chain of operators may be as long as
//! the source. Nothing here recurses: [`Walk`] keeps its path in a vector and
//! knows the ancestors, [`Edit::post_order`] lists the nodes for a pass that
//! rewrites them, and the printer prints a depth as a number.
//!
//! Types are deep in the same way, may reach themselves, and may name one part
//! twice at each level, so that they are a text without end or of 2^256 parts
//! when written out. What follows types looks at each of them, or at each pair,
//! once, and the printed form numbers what it repeats
//! ([`Types::show`](crate::ty::Types::show)). [`ProgramBuilder::finish`] and
//! [`Program::edit`] leave every type of the program ready to be read, also one
//! that somebody took out of a declaration that grows
//! ([`Types::expand`](crate::ty::Types::expand)). Whoever puts such a type into
//! a header with [`Program::def_mut`] does the same for it.
//!
//! # Errors
//!
//! Where the source is wrong stands an error node, around the parts that were
//! checked all the same:
//! [`ExprKind::Error`], [`PatKind::Error`], [`PlaceRoot::Error`],
//! [`StepKind::Error`], or [`Target::Error`] in a header. Its type is the
//! error type. Passes skip it and report nothing.
//!
//! A mistake of whoever builds a program is something else.
//! [`BodyBuilder::finish`] refuses nodes that are no tree.
//! [`Program::verify`] looks at each node with what is directly in it, and at
//! nothing that needs more than that. It checks:
//!
//! - that the type table has the definitions of the program and no others. If
//!   not, it looks at nothing else;
//! - that every id of a definition, module, site and type is one of the
//!   program, in headers, sites, library entries, bodies and mentions, and
//!   that definitions, sites and bodies have the kinds and the order they
//!   need;
//! - that the parts of a declared type and its contents say the same: type
//!   parameters, fields, cases with their payloads, columns, relations and
//!   stored names, with one name, one type and one order; indexes and unique
//!   constraints with their columns; policies by their action; and the number
//!   of invariants. Also that a relation to many has one that leads back. What
//!   only the contents say is not noticed if it is wrong: a status, a default,
//!   `unique` and `key` at a column, and a `via` that is not written;
//! - that a name in a header stands for something of the right kind: an
//!   imported name for a definition of that module or an entry of it that the
//!   program knows, where [`std`](UseModule::Library) has what the prelude
//!   has, and [each](UseDecl::names) `pub` function of the module with that
//!   name; an event for a `type` or an `enum`, a handler for a function, a
//!   mention for a type, a field of its type or a client; and that the
//!   function behind a `prelude` entry has the entry's parameters;
//! - that everything with a block or an expression has a body: a declaration
//!   without type parameters and each of its sites, and, of what has type
//!   parameters, every instance that a body calls, names or evaluates as a
//!   default. A generic default may have one body for all. A function of the
//!   library has a body only if the program holds one: then the entry names
//!   the function, and every call needs its instance;
//! - that the parameters and the result of a body are those its owner
//!   declares, with the type arguments put in. A function that states no
//!   result has, for each instance, the one of that body;
//! - that each argument of a call has a parameter, that no parameter goes
//!   without a value, and that the callee, the place of an updating call, a
//!   chosen member type, a field, a case and a relation exist;
//! - the type of every node but `req` and the operations below, from what the
//!   node is and from the types in it: a value that something takes has the
//!   type asked for or `never`, and for each other one there is a conversion, a
//!   [`Narrow`](ExprKind::Narrow) or a missing node; a conversion leads from
//!   its operand's type to its own, by row 6 only into what this
//!   [reaches](#what-row-6-reaches), is not between a type and itself, stands
//!   in its place among [several](Conversion) and
//!   [inside](#values-that-are-not-used) of what only hands a value on, and, on
//!   an operand, is one that another operand
//!   [asks for](#conversions-and-what-later-passes-insert), which drops nothing
//!   that all of them have; the one that makes a
//!   response stands in one of its [two places](#values-that-are-not-used), by
//!   the rule for that place; a `Narrow` is around a stable path; a step of a
//!   [place](Place) has the type of what it goes to; a pattern has the type of
//!   what it is matched with, and its names that of what they stand for;
//! - that a block ends in its value, by the rules
//!   [above](#values-that-are-not-used).
//!
//! It does not check, and leaves to the checker:
//!
//! - the type of an [`Operation`](ExprKind::Operation) on a table, a query or
//!   another value, and what its arguments have to be, conversions included;
//! - whether a type meets a bound, can be compared, encoded, given to `str(x)`
//!   or written into a hole of a template, an attribute or markup, and which
//!   type an option of a declaration takes;
//! - whether a row of §5.11 may be used where a conversion stands that is not
//!   on an operand, whether a refinement was proved, and whether a path that is
//!   known not to be `null` is marked so where a nullable value would do as
//!   well;
//! - what depends on more than a node and its parts: whether a `match` is
//!   exhaustive and the pattern of a `let` always matches, whether a name is
//!   visible, whether a local is used before its declaration, where `return`,
//!   `break` and `it` may stand, whether a field, a key or a case is given
//!   twice or a name bound twice in a pattern, and whether the sides of
//!   `p | q` bind the same names;
//! - whether each parameter in the path of a route is declared, and the
//!   reverse (§12.2(3)), and whether a [link](ExprKind::Link) leads to the
//!   right one;
//! - whether every written name has its mention;
//! - the slots, and everything that only later tasks fill in.
//!
//! The error type fits everywhere.
//!
//! # Rejected
//!
//! - **Boxed nodes.** Dropping, comparing and copying them recurses, and a
//!   later pass has nothing to note a fact under.
//! - **One vector of nodes for the whole program.** Ids would move with every
//!   declaration, and no body could be cached or checked by a thread alone.
//! - **Lambdas as bodies.** Every capture would need a pair of locals and a
//!   map between them, and flow facts would stop at the border.
//! - **Conversions as a list beside an expression.** Each consumer would have
//!   to remember to look; a node cannot be missed by an exhaustive match.
//! - **An enum of the members of tables and queries.** They are listed in the
//!   library's part of the specification, which grows; one node,
//!   [`ExprKind::Operation`], carries the name.
//! - **`?.` written out as a `match`.** The diagnostics and the surface need
//!   to know what was written, and the generated code can be the same.
//! - **A visitor trait with a method for each kind.** Its default methods
//!   hide a kind that a consumer forgot. A walk with an exhaustive match does
//!   not.

#![deny(missing_docs)]

#[cfg(test)]
mod answered;
mod body;
mod build;
mod decl;
mod edit;
#[cfg(test)]
mod endless;
mod find;
#[doc(hidden)]
pub mod fixtures;
#[cfg(test)]
mod loosened;
mod map;
#[cfg(test)]
mod misheaded;
#[cfg(test)]
mod mistyped;
mod node;
mod parts;
mod print;
mod program;
#[cfg(test)]
mod refused;
mod tree;
mod typed;
mod verify;
mod walk;

use crate::ty::ids;

pub use crate::ty::{Id, IdMap, IdVec};
pub use body::*;
pub use build::BodyBuilder;
pub use decl::*;
pub use edit::{Edit, TextIn, ValueSlot};
pub use find::{Found, Meaning};
pub use node::*;
pub use program::{Program, ProgramBuilder};
pub use tree::TreeError;
pub use verify::{ForeignId, HirError, NodeAt};
pub use walk::{Node, Walk, WalkEvent};

ids! {
    /// A package.
    PackageId;
    /// A module.
    ModuleId;
    /// A body.
    BodyId;
    /// An expression of a body.
    ExprId;
    /// A statement of a body.
    StmtId;
    /// A pattern of a body.
    PatId;
    /// A variable of a body.
    LocalId;
    /// A lambda of a body.
    LambdaId;
}
