//! The type model (§3.4, §5.1 to §5.9, §6.1).
//!
//! # One type, several writings
//!
//! §5.4(1) makes two record types one type whatever their names, the order
//! of their fields and their defaults. Yet the order decides the JSON, the
//! defaults fill fields, and a message names what the program wrote. So
//! there are two ids:
//!
//! - [`Ty`] is a type **as written**. [`Types`] interns it by its writing, so
//!   one writing has one id.
//! - [`TypeId`] is its **identity**. Two types are one type exactly if their
//!   identities are equal.
//!
//! [`Types::identity`] is one read of an array, and [`Types::same`] is two
//! reads and a comparison. The identity of `[A]` is built from the identity
//! of `A`, so a difference in writing vanishes at any depth. Either id is a
//! key: a body of a generic function is keyed by `Ty`, since the order of
//! fields can show in what it does; a codec that depends on the order too;
//! a conversion by `TypeId`.
//!
//! An identity is itself a type of the table ([`TypeId::as_ty`]): records
//! have their fields in the order of their names and no defaults, no alias
//! or declared record name is left, `T??` is `T?`, and a refinement is one
//! base with one set of conditions in an order that follows from what they
//! say. A type written like that shares its entry with its identity.
//!
//! # Declared types, and when identity is known
//!
//! [`Types::declare`] makes a [`DefId`] a declared type of a [`DeclKind`]
//! before its contents are known, and [`Types::set_contents`] sets them once.
//!
//! - An **enum**, an **error**, a **row** and an **opaque type** are
//!   identified by the declaration and the identities of the type arguments.
//!   That needs no contents.
//! - A **record type or an alias** stands for its contents. Its identity, and
//!   that of every type it is a part of, is known after [`Types::settle`],
//!   which takes in all contents set since the last call.
//!   [`Types::try_identity`] tells whether an identity is known;
//!   [`Types::identity`] panics if it is not, since a wrong answer would
//!   stay unnoticed.
//!
//! A record type that reaches itself has no finite structure to compare. It
//! is identified like an enum, by [`TyKind::Recursive`] and its invariants
//! (SFI-58, interim). To reach itself, it is enough that the name occurs in
//! the type arguments of what it names. That may call a type recursive that
//! is not, if a type parameter is unused; it never misses one. An alias that
//! leads to nothing but aliases has no meaning; `settle` returns such cycles.
//!
//! # Contents
//!
//! [`Contents`] says what each kind holds. Conditions and defaults are
//! expressions, so a type holds a [`SiteId`] for each: the place in the
//! header, whose checked form is a body of the program. A default of a
//! generic record type is one site, which has a body for every list of type
//! arguments that is used; [`SiteUse`] is the pair, and substitution goes into
//! it.
//!
//! [`Types::fields`], [`Types::cases`] and [`Types::payload`] read through
//! aliases and refinements with type arguments put in. They take the table by
//! shared reference: what they read was made when the type was, for its
//! identity as well. What stands behind the name of an alias is found once,
//! when the name gets its identity, from what is behind the alias that it
//! names. From then on [`Types::resolve`], [`Types::is_nullable`] and
//! [`Types::without_null`] are lookups, however many aliases are behind it.
//!
//! The one type that is not prepared is one read out of the contents of a
//! declaration that names itself with ever larger arguments, as
//! `type Nest<T> { below: Nest<[T]>? }` does: there is no last one, and
//! [`Types::expand`] prepares the next. [`Types::grows`] tells such
//! declarations, so a checker can refuse them and forget about `expand`. A
//! `?` around a parameter is no growth: a second one changes nothing.
//!
//! # The number of instances
//!
//! An *instance* is a declared type with type arguments. Preparing all of
//! them is what makes reading a type a lookup, and there can be far more of
//! them than the program is long: `type B<T> { x: A<[T]>, y: A<T?> }`, and so
//! on with `C` over `B`, has twice as many with each line. So there is a limit
//! (§1.4), [`INSTANCE_LIMIT`]. Up to it, time and memory are linear in the
//! contents and in the instances, but for what [cost](#cost) names. A type
//! beyond it stands for the error type:
//! [`Types::has_error`] is true of it, [`Types::resolve`] gives
//! [`Ty::ERROR`], and it has neither fields nor cases. The table does not
//! report that. [`Types::is_over_limit`] tells it, for types made after
//! `settle` too, and [`Types::instances`] tells how many each declaration has.
//!
//! # Refinements
//!
//! [`Condition`]s are kept as written, and a refinement of a refinement has
//! those of both. Two conditions are one if they are written with the same
//! bounds after their literals are read, an invariant if its line and type
//! arguments are the same. Nothing is computed about them here.
//!
//! # Questions
//!
//! [`Types::value_kind`] and [`Types::encoding`] answer §6.1 and name the
//! part that decides. [`Types::has_error`] and [`Types::has_param`] are one
//! read each.
//!
//! # Threads
//!
//! Threads that check bodies in parallel each get a copy of the table from
//! [`Types::fork`]. Afterwards [`Merge`] takes in, body by body in the order
//! of the bodies, the types and names each body uses. The table that results
//! does not depend on which thread checked which body, and no lock is on the
//! path of a lookup. Each copy counts instances on its own, beginning with
//! those of the table, so one that passes the limit holds the error type for
//! what another copy may have prepared. The table knows of it from then on.
//!
//! # Cost
//!
//! An entry is 12 bytes, its identity 4, a field of a record 12, and a hash
//! slot 4. `benches/types.rs` holds interning and comparison to a constant
//! factor from 1,000 to 1,000,000 types, and `tests/type_memory.rs` holds
//! the table to the memory of the plan. No function here recurses.
//!
//! Taking in contents is linear in them and in the instances that they lead
//! to, whatever the order of the declarations, with three exceptions:
//!
//! - A type that refines another keeps the conditions of both, so a chain of
//!   refinements takes time and memory by the square of its length, and
//!   finding the base of the last one is a step for each.
//! - A type that is made before a declared type in it is settled is searched
//!   down to that one.
//! - [`Types::settle`] searches the contents of each declaration for names in
//!   their full depth, also a part that many declarations share.
//!
//! [`INSTANCE_LIMIT`] was chosen by measuring programs that lead to as many
//! instances as they can: chains, rings and orders of type arguments, and
//! declarations with hundreds of fields, defaults, invariants, cases and type
//! parameters. The most costly of them reach the limit in about a second and
//! with some 300 MB in an optimized build. Real programs have tens of
//! instances, not thousands.
//!
//! # Rejected
//!
//! - **One id, with names and order as decoration.** Every consumer would
//!   have to carry the writing beside the type, and types inside types would
//!   lose it.
//! - **Structural comparison on demand.** It is not constant-time, and it
//!   needs a set of assumptions to end on recursive types.
//! - **Equating recursive record types by their graphs.** That follows
//!   §5.4(1) to the letter, but identity would then change when a declaration
//!   elsewhere is added to a cycle, and could not be known bottom-up.
//! - **An index per type to a boxed description.** It costs 40 bytes and more
//!   for a record type where 28 do.
//! - **One table behind a lock for all threads.** The numbers of types would
//!   depend on scheduling, and with them every order that uses them.
//! - **Merging conditions into intervals.** §5.5 speaks of a set of
//!   conditions, and a wrong merge accepts a program that must be refused.

#![deny(missing_docs)]

mod cycles;
mod id;
mod kind;
mod merge;
mod query;
mod show;
mod sig;
mod table;

pub(crate) use id::ids;
pub use id::{Cond, DefId, Id, IdMap, IdVec, SiteId, SiteUse};
pub use kind::{
    CaseDecl, Column, ColumnKind, Condition, Contents, Decided, DeclKind, Encoding, ErrorDecl,
    Field, FloatBits, Invariant, Kind, MapIds, Number, OpaqueDecl, ParamOwner, Policy,
    PolicyAction, Presence, RecordDecl, Scalar, TableDecl, TableKey, ToMany, Ty, TyKind, TypeId,
    TypeParam, Via,
};
pub use merge::{Fork, Merge};
pub use show::ShowType;
pub(crate) use show::decimal;
pub use sig::{
    Bound, EntryRef, LibraryPart, Name, Param, ParamDefault, ParamForm, ResultType, Signature,
    TypeParamDecl, TypeRef,
};
pub use table::{AliasCycle, INSTANCE_LIMIT, Types};
