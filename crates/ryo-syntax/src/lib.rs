//! The modal lexer, lossless syntax tree, parser, typed accessors and formatter (§2, §3; tasks T-FE-01 to T-FE-07).

#![forbid(unsafe_code)]

pub mod ast;
pub mod fmt;
pub mod r#gen;
pub mod kinds;
pub mod lex;
pub mod parse;
pub mod tree;
