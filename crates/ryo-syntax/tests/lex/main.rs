//! Tests of the modal lexer (task T-FE-02), derived from §2.1 to §2.8,
//! §2.10 and §1.4 and from the protocol of `ryo_syntax::token`.
//!
//! | Module | What it checks |
//! |---|---|
//! | `source`, `names`, `numbers`, `strings`, `markup` | one or more tests for each rule of §2.1 to §2.8 and §2.10, each naming its rules |
//! | `values` | the values of literals and text runs (§2.7, §2.10) |
//! | `rewind` | going back, the independence of `ERROR_TOKEN` from the context, and the bound on the mode state |
//! | `depth` | nesting to depth 256 (§1.4), and to 100,000 for stack and time |
//! | `parser` | the committed parser core driven with this lexer |
//! | `properties` | the protocol over arbitrary text and generated programs |
//! | `coverage` | every rule of those sections is named by a test |

#![forbid(unsafe_code)]

mod coverage;
mod depth;
mod markup;
mod names;
mod numbers;
mod parser;
mod properties;
mod rewind;
mod source;
mod strings;
mod support;
mod values;
