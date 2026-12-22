//! Tests of the grammar of markup (task T-FE-05), derived from §3.7 and §2.10
//! and from the notes of `ryo_syntax::parse::markup`.
//!
//! | Module | What it checks |
//! |---|---|
//! | `trees` | the tree of every form of each production and rule, each test naming its rules |
//! | `mistakes` | the rule, the place and the tree of every mistake, and that parsing goes on after it |
//! | `ends` | where markup ends, what it leaves of the parser's state, and what it counts of the nesting |
//! | `random` | generated markup against the tree it was generated with, and arbitrary text |
//! | `speed` | linear time on 1 MiB for each loop |
//! | `coverage` | every production and rule of §3.7 is named by a test |
//!
//! What stands in a hole is another task's. Its trees are written here as
//! they are in the end; `common::check` says how they are compared until
//! then.

#![forbid(unsafe_code)]

#[path = "../common/mod.rs"]
mod common;

mod coverage;
mod ends;
mod mistakes;
mod random;
mod speed;
mod trees;

use common::check::{Rule, parse_as};
use ryo_syntax::parse::{Parse, markup};

/// The function under test.
const MARKUP: Rule = |p| markup::markup(p);

/// Parses `text` as markup.
fn parse(text: &str) -> Parse {
    parse_as(text, MARKUP)
}

/// Names the rules a test covers; `coverage` reads the names from the test's
/// source and compares them with `spec/rules.json`.
fn rules(ids: &[&str]) {
    assert!(!ids.is_empty());
}
