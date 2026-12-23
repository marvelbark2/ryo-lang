//! The signature reader (task T-SL-07): the signatures and the definitions of
//! the library's manifest, as syntax trees.
//!
//! A call of a library function is checked like any other call, so the checker
//! wants the library's declarations as it has a program's: as trees. But
//! [`ryo_sig`] keeps a signature as text. This module has it read by the
//! language's own parser ([`ryo_syntax::parse::decl::parse`]). A few things a
//! signature can say no declaration of a program can (`std/sig/README.md`,
//! section 5.1, whose numbers the forms have here). The reader takes them
//! out, checks them, and returns them beside the tree.
//!
//! # Using it
//!
//! [`std_signatures`] is the standard library; [`Signatures::new`] takes any
//! other. Both read nothing yet. [`Signatures::signature`] gives a function,
//! by the [`EntryId`](ryo_sig::EntryId) that names it everywhere:
//!
//! ```
//! use ryo_sema::sig::{BoundWord, Signatures};
//! use ryo_sig::Library;
//! use ryo_syntax::ast::AstElement;
//!
//! let text = "\
//! prelude parcels
//!
//! fn stamp<T: record>(p: T, mark: bytes | str) -> T
//!     effects none
//!     errors none
//!     native std_parcels_stamp
//! ";
//! let library = Library::parse([("parcels.sig", text)]).unwrap();
//! let signatures = Signatures::new(&library);
//! let (_, stamp) = signatures.signatures().next().unwrap();
//! let stamp = stamp.unwrap();
//!
//! // The text of the manifest at a node or a token of the signature's trees.
//! let written = |of: &dyn Fn() -> ryo_base::TextRange| {
//!     &text[stamp.manifest_range(of()).to_usize()]
//! };
//!
//! let t = stamp.type_params()[0];
//! assert_eq!((t.name, t.bound.unwrap().word), ("T", BoundWord::Record));
//!
//! let [p, mark] = stamp.params() else { panic!() };
//! // One type, that of the node.
//! let ty = p.node.as_ref().and_then(|node| node.ty()).unwrap();
//! assert_eq!(written(&|| ty.syntax_element().text_range()), "T");
//! // A choice: every type that it allows, the first included.
//! let types: Vec<_> = mark.members.iter().map(|m| &text[m.range.to_usize()]).collect();
//! assert_eq!(types, ["bytes", "str"]);
//! for member in &mark.members {
//!     assert_eq!(stamp.manifest_range(member.ty.syntax_element().text_range()), member.range);
//! }
//! assert_eq!(written(&|| stamp.result().syntax_element().text_range()), "T");
//! ```
//!
//! [`Signatures::definition`] gives the declaration of a record, an alias, an
//! error or an enum, and `None` for an opaque type, whose line is no
//! declaration of the language.
//!
//! What the reader refuses is a [`SignatureError`]: a fault of the library's
//! authors, which the library's tests find. No program causes one.
//! [`check_overloads`] is the rule on overloads (§4.6(4)), which needs all
//! signatures of a name.
//!
//! # How an entry is read
//!
//! 1. The function's name is judged: the parser never sees it.
//! 2. The parameters that are no declaration's are taken from
//!    [`ParamForm`](ryo_sig::ParamForm) (forms 2, 3, 4 and 6), and the reader
//!    finds the bounds (5) and the choices (7) in the text of the type
//!    parameters and of the types.
//! 3. They are **blanked**: spaces take the place of a `var`, of a parameter
//!    with one comma beside it, of a bound with its `:`, and of all of a
//!    choice but its first member. The rest, with `fn f` before it and ` {}`
//!    after it, is parsed. Nothing moves, so one offset maps every position
//!    back ([`Signature::manifest_range`]).
//! 4. The tree is compared with what `ryo-sig` found: the same parameters,
//!    types and result, and nothing after them. `ryo-sig` knows a
//!    signature by its brackets alone, so a text exists that the two read
//!    differently, and one that closes the wrapper and goes on.
//!
//!    A `|` in brackets is left to the parser: it may stand in the default
//!    of a record type's field. Where the parser refuses one beside a type,
//!    it is a choice inside that type.
//! 5. Each further member of a choice is parsed in the place of the choice,
//!    and every member is judged by the types of the library.
//!
//! An entry may have several faults. The one that stands first in its line is
//! returned, whichever step found it.
//!
//! # Cost
//!
//! An entry costs one parse of its line, and one more for each member of a
//! choice after the first. Reading it allocates its tree, the text given to
//! the parser and the vectors returned; a fault allocates its message. After
//! that [`Signatures::signature`] is a hash probe and allocates nothing.
//! [`Signatures::new`] indexes the entries: one vector and two maps. The
//! members of a choice and the overloads of a name are compared as terms,
//! each type once; a declaration is looked into only where a comparison needs
//! what it holds. Each walk over declarations ends, and a long chain of them
//! needs no stack. A comparison that has found no difference after a fixed
//! number of steps is given up, and the entry is refused with a kind that
//! says so (see `types.rs`). The bench `sig_read` measures one entry,
//! one with a choice, and the whole library.
//!
//! # Rejected alternatives
//!
//! - **A parser for signatures**, with the special forms in its grammar. It
//!   would be a second reading of §3.3 and §3.4 to keep equal to the first,
//!   and the library would be typed from other trees than programs are.
//! - **The special forms in the language's grammar**, refused later in a
//!   program. Every reader of a program's tree would meet nodes that no
//!   program can have, and the parser's messages would offer them.
//! - **Cutting the special forms out** in place of blanking them. The text
//!   would be shorter and every position after a cut would need a table of
//!   the cuts; with blanks one offset is enough.
//! - **A stand-in for a choice**, such as a type name that no one declares.
//!   Whoever lowers the tree would have to know the name, and a member's own
//!   syntax would go unchecked. The first member in its own place is a type
//!   like any other.
//! - **One parse of a choice as several parameters**, `x: A, x: B`. It saves
//!   parses, but the pieces have other lengths, so positions need a table
//!   again. The library has a handful of choices.
//! - **Reading the whole library at once.** The checker of a small program
//!   would wait for some hundred trees that it does not look at, and hold
//!   them. The library's test reads all.
//! - **A lock around a map of what was read.** Every lookup would take it. A
//!   cell for each entry is read without one, and gives out references that
//!   live as long as the value.
//! - **Trees compared node by node** for the overloads and for a choice with
//!   one member twice. Each step would follow aliases and put in arguments
//!   again, in two trees of any number of declarations. A term does so once.
//! - **One text for each type**, equal for equal types. A record type that
//!   holds itself has no finite text. How far out the type is that it holds
//!   can stand for it, but then a type and the same one written out by a
//!   round have two texts, and arguments that hold arguments are written
//!   again and again.
//! - **A comparison without a limit**, or one that answers when it is given
//!   up. A type may name itself with ever larger arguments, so the first may
//!   not end; the second reports two types as one that may well differ.
//! - **Two declarations taken as one while that is being shown**, which would
//!   find even two types the same that grow alike without end. Each such
//!   answer rests on others that may fall later, and has to be withdrawn with
//!   them. No type that a signature needs is of this sort.
//! - **Types told apart by their declarations** where they hold themselves.
//!   It is simpler, and it allows overloads whose types have the same fields
//!   all the way down. The reader takes the stricter reading of §5.4(1), which
//!   allows none that the other refuses.

#![warn(missing_docs)]

mod error;
mod library;
mod read;
mod scan;
mod signature;
mod types;

pub use error::{AliasEnd, Place, SignatureError, SignatureErrorKind, TypeForm};
pub use library::{Signatures, check_overloads, std_signatures};
pub use signature::{
    Bound, BoundWord, DefinitionNode, Member, Signature, SignatureParam, TypeDefinition, TypeParam,
};
