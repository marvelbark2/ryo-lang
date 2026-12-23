//! LIR as text: a printer, and a parser that takes what it prints.
//!
//! [`print()`] writes the functions of an image, [`parse()`] reads them back.
//! Golden files compare the text, tests of the verifier, the interpreter and
//! the compilers write their functions in it. [`assemble`] reads code that is
//! written by hand, without the maps, which it computes.
//!
//! Functions are all that is written. The tables of the image, such as those
//! of types and constants, are not: an entry is named by its index, as in the
//! code. What an index stands for is in a comment, which the parser skips.
//!
//! # The grammar
//!
//! A line is one function's first line, a declaration, a block or an
//! instruction. Blanks (spaces, tabs and carriage returns) between two things
//! mean nothing, and neither does the indentation. A word goes on as long as
//! small letters, digits and `_` follow, so there has to be a blank between
//! it and a word or an index behind it. An index, a type with its `?`, a
//! position and a part of a text with its places are one thing each, with no
//! blank in them. Lines without anything are skipped. A comment goes from `;`
//! to the end of its line. In what follows, `[ … ]` may be left out, `{ … }`
//! stands any number of times, `|` separates alternatives, and what is in
//! quotes stands as it is.
//!
//! ```text
//! text      = { function }
//! function  = head { register } { call } { handler } block { block }
//!
//! head      = "fn" fN name kind pos ( "direct" | "suspending" )
//!             "(" [ param { "," param } ] ")" "->" "(" [ type { "," type } ] ")"
//! kind      = "function" | "lambda" | "let" | "context" | "entry" | "added"
//! param     = type ( "borrow" | "move" )
//! type      = tN [ "?" ]
//!
//! register  = rN ":" [ "own" | "ref" [ "(" rN ")" ] ] held
//! held      = type | "failure" | "mark" | "cursor" | "reader" "(" tN ")"
//! call      = iN ":" fN "@" pos
//! handler   = hN ":" ( "catch" [ "faults" ] | "cleanup" ) bN rN
//!             [ "outer" hN ] [ "keeps" set ]
//!
//! block     = bN ":" { inst }
//! inst      = [ rN { "," rN } "=" ] name [ operand { "," operand } ]
//!             [ "@" pos [ hN ] [ "owned" set ] [ "live" set ] ]
//! set       = "(" [ rN { "," rN } ] ")"
//! pos       = srcN ":" number ":" number [ "@" iN ]
//! ```
//!
//! `rN`, `bN` and the like are a prefix and a number in decimal digits,
//! without a zero that it does not need: `r0`, `b12`. The prefixes are those
//! of [`crate::lir::id`]: `r` a register, `b` a block, `h` a handler, `i` an
//! inlined call, `t` a type, `k` a constant, `f` a function, `n` a native,
//! `let` a top-level `let`, `ctx` a context, `re` a pattern, `p` a plan, `src`
//! a file.
//!
//! - *The first line* states the id, the name, the kind and the place of the
//!   function, whether it can wait, its parameters and its results. That is
//!   the signature that `env` declares.
//! - *The registers* come first, and among them those of the parameters. `own`
//!   holds a count; `ref(r3)` borrows from the owned register `r3`, and `ref`
//!   alone from what outlives the frame; one without either holds no count.
//! - *An inlined call* is the function whose body stands in this one, and
//!   where it was called.
//! - *A handler* has a kind, the block where it begins, the register that it
//!   finds the failure in, the handler around it, and the registers that it
//!   finds as they were (`keeps`).
//! - Registers, inlined calls, handlers and blocks have the numbers 0, 1 and
//!   so on, in this order. A block ends with the first instruction that ends
//!   one, and has no other. Nothing falls through to the next.
//! - *A site* ([`OpInfo::is_site`]) has a position, and no other instruction
//!   has one. After it stand the handler it fails to, unless that is the
//!   caller, and its maps: the owned registers that are full (`owned`), and,
//!   where it waits ([`OpInfo::waits_in`]), those that are read later
//!   (`live`).
//! - *A set* has its registers in ascending order. It is written whole, or
//!   left out if it is empty.
//! - *A name* is in double quotes. In it, `\"`, `\\`, `\n`, `\r`, `\t` and
//!   `\u{…}`, with one to six hexadecimal digits, stand for one character.
//!   What a reader would not see has to be escaped: control characters, those
//!   that turn the direction of a text or end a line, and those that are not
//!   shown: U+00AD, U+034F, U+061C, U+115F, U+1160, U+17B4, U+17B5, U+180B to
//!   U+180F, U+200B to U+200F, U+2028 to U+202E, U+2060 to U+206F, U+3164,
//!   U+FE00 to U+FE0F, U+FEFF, U+FFA0, U+FFF0 to U+FFFB, U+1BCA0 to U+1BCA3,
//!   U+1D173 to U+1D17A and U+E0000 to U+E0FFF.
//!
//! ## Operands
//!
//! The registers that an instruction writes stand before `=`, in the order of
//! the table ([`crate::lir::inst`]); the results of `parallel`, which belong
//! to its branches, stand in them. All other operands follow the name, each
//! of them, in the order of the table:
//!
//! ```text
//! a register            r3
//! one that may move     r3 | move r3
//! registers             (r3, r4)      (r3, move r4)     ()
//! parts of a text       [k1, r2, r2:3]      with r2 in three places
//! fields                {r1, absent, r3.2}      .2 is a field of r3
//! entries of a map      {r1: r2, r3: r4}
//! branches              [r1, r2 = r3]      r2 receives the result of r3
//! a path                .0[r1][proved r1] as t4.2[key r3]      []: no step
//! a block, blocks       b3     [b1, b2]
//! an index              t4  k1  f0  n0  let0  ctx0  re0  p0     .2, a field
//! types of a native     <t1, t2? -> t5 & void>      type arguments, the
//!                       type of the result, the type of the value or `void`
//!                       or `never`; each part may be missing
//! a kind of fault       overflow, and the other names of `FaultKind`
//! the mode of a check   deliver | hold
//! yes or no             proved=true, inclusive=false
//! ```
//!
//! # An example
//!
//! ```
//! use ryo_ir::image::ImageBuilder;
//! use ryo_ir::lir::func::{Param, Signature};
//! use ryo_ir::lir::id::TypeId;
//! use ryo_ir::lir::ty::TyRef;
//! use ryo_ir::text::{assemble, parse, print};
//!
//! let mut b = ImageBuilder::new([0; 32]);
//! b.add_file("count.ryo");
//! let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
//! let id = b.declare(Signature::direct([Param::borrowed(str)], [int]));
//!
//! // Twice the length of a text, or the length if that is too large.
//! let code = r#"
//! fn f0 "count" function src0:0:0 direct (t4 borrow) -> (t1)
//!   r0: ref t4          ; the parameter
//!   r1: t1
//!   r2: own t4          ; held while the site can fail
//!   r3: own failure
//!   h0: catch faults b1 r3
//! b0:
//!   r2 = retain r0
//!   r1 = len r2
//!   r1 = int_add r1, r1 @ src0:1:4 h0
//!   release r2
//!   return (r1)
//! b1:
//!   release r3
//!   r1 = len r0
//!   return (r1)
//! "#;
//! for (id, f) in assemble(code, &b).unwrap() {
//!     b.define(id, f);
//! }
//! let image = b.finish().unwrap();
//!
//! let mut text = String::new();
//! print(&mut text, &image).unwrap();
//! // The site has its map now: `r2` is full there. The handler does not
//! // keep it, so the unwinding releases it.
//! assert!(text.contains("\n  r1 = int_add r1, r1 @ src0:1:4 h0 owned (r2)\n"));
//! assert!(text.contains("\n  r2: own t4 ; \"str\"\n"));
//!
//! // What is printed can be read, and is the same function.
//! let env = image.clone().into_builder();
//! assert_eq!(parse(&text, &env).unwrap(), [(id, image.functions()[0].clone())]);
//! ```
//!
//! # What the parser refuses
//!
//! [`parse()`] refuses what is not this grammar, what
//! [`Image::read`](crate::image::Image::read) would refuse, and a signature
//! that is not the declared one: the kinds of [`ParseErrorKind`]. It takes
//! what only [`crate::verify`] refuses, so that a malformed function can be
//! written down. Each index, number, type and map is compared where it is
//! read, and the error stands there. The check of a function that is read
//! from an image runs last; what it alone would find is reported at `fn`.
//!
//! # What is stable
//!
//! A function has one text. Nothing is aligned to another line, so a change
//! of a function changes only the lines it touches; the sets on the lines
//! after it are whole and do not depend on each other. The names of
//! instructions never change. What is escaped is a fixed list, and not a
//! property of the version of Unicode.
//!
//! A comment has the names of the types, functions, natives, `let`s,
//! contexts and patterns that its line names, and the values of its
//! constants, in the order in which they stand there: 48 characters of each
//! at most, then `...`. Whatever is in a name, it is quoted there too, so no
//! name can end the comment. The parts of a constant that have parts are
//! shown by their ids: parts are shared, and the text of all could grow
//! without bound.
//!
//! # Time and memory
//!
//! Both directions take time in proportion to the length of the text. The
//! length itself can be the square of that of the code: the sets are written
//! whole, so *n* sites with *n* registers full have *n*² of them, where the
//! image has *n*. The parser makes each set from the one before, so what it
//! keeps in memory is in proportion to the code again. A block that is named
//! before it stands in the text is looked at when the function ends; only
//! the largest so far is kept for that. Of what a comment names only as much
//! is looked at as is written, so a long text costs its length once and not on
//! each line that names it. Nothing here recurses.
//!
//! The printer allocates room for the longest set and the longest comment,
//! the parser what the function needs and a few lists for each instruction.
//!
//! # Alternatives rejected
//!
//! - **The operands written as the table declares them, with their names**
//!   (`list_get list=r1, index=r2`): it reads well and is twice as long. Who
//!   reads LIR knows the order after the first of each kind.
//! - **A list of how each instruction is written** beside the table: it
//!   could make some read better, and it would have to be kept equal with
//!   the table for as long as both live. The printer asks the table which
//!   operands are written, and the parser finds the cases of the operands
//!   from an instruction whose operands are all zero, so a new instruction
//!   has its text when it has its line in the table.
//! - **The maps as differences from the site before**, as they are packed:
//!   the text would grow with the code alone. But a reader wants to know what
//!   is full at a site and not what changed since the last, and one more
//!   register at one site would change what all lines after it mean.
//! - **Leaving the maps out and computing them again**: the text would then
//!   show what the builder thinks and not what the function has, and a
//!   function with a wrong map could not be written at all.
//! - **Names in place of indices** (`call "first"`): nothing says that the
//!   names of an image are different from each other, and types have none
//!   that a person would write.
//! - **Labels for blocks, in any order**: a function that is printed has
//!   numbers, and the order of the blocks is part of it. A parser that took
//!   any order would have to say which one is meant.
//! - **Every wrong thing in a text reported**, not the first: these texts
//!   are written by programs or for tests, and the second error is most
//!   often a consequence of the first.

mod error;
mod parse;
mod print;
mod quote;
mod scan;

pub use error::{ParseError, ParseErrorKind};
pub use parse::{assemble, parse};
pub use print::{print, print_function};

#[cfg(doc)]
use crate::lir::table::OpInfo;
