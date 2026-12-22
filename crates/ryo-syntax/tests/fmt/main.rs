//! Tests of the formatter (task T-FE-07), derived from §29.2, from ruling D-78
//! and from §2.9, which says where a line end ends a statement.
//!
//! | Module | What it checks |
//! |---|---|
//! | `layout` | the layout of each production by its text: the shortest form, one that does not fit, and what the rules say of it alone |
//! | `productions` | every production with a comment and with a line end in every gap, and with names so long that nothing fits |
//! | `properties` | generated programs of every production |
//! | `same` | that every planted change is found, and nothing that formatting may change |
//! | `files` | what is refused, byte order marks and line ends, and trees by hand |
//! | `limits` | trees a million nodes deep, linear time and the speed |
//!
//! `check` holds what every formatted text must be, and every test but those of
//! `same` and `limits` goes through it: the result is lexed and parsed again,
//! compared with the source, formatted a second time, and its lines are looked
//! at. `arbitrary` makes the programs, and `dense` statements in which literals
//! of several lines stand in brackets and markup.
//!
//! `grammar` parses them. It is a grammar of §3 written for these tests alone,
//! which accepts nothing but what the productions say, over the crate's lexer
//! and parser core: so a `NEWLINE` stands where §2.9 puts one, and not where a
//! test expects it. What a `{` begins it decides by §3.9(1), and by nothing
//! that the formatter knows. `productions` compares its trees with those of the
//! crate's own grammar, where that one reads a text without an error.

#![forbid(unsafe_code)]

#[path = "../common/mod.rs"]
mod common;

mod arbitrary;
mod check;
mod dense;
mod files;
mod grammar;
mod layout;
mod limits;
mod productions;
mod properties;
mod same;
