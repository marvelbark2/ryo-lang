//! What the tests here share.

// As in `common::texts`: a closure holds for a text of any lifetime, and the
// bare function does not.
#![allow(clippy::redundant_closure)]

use crate::common::check::{Read, Rule, errors, parse_as, parse_file};
use crate::common::shape_of;
use ryo_syntax::parse::types;

/// A text read as a file.
pub const FILE: Read = parse_file;

/// A text read as one type.
pub const TYPE: Read = |t| parse_as(t, |p| types::ty(p));

/// `type` (§3.4).
pub const TY: Rule = |p| types::ty(p);

/// Asserts that the whole text gives one report: `rule`, at the text `at`.
#[track_caller]
pub fn one_report(read: Read, text: &str, rule: &str, at: &str) {
    let parse = read(text);
    assert_eq!(parse.syntax().full_text(), text, "the text is kept");
    assert_eq!(errors(&parse), [(rule, at.to_owned())], "{text:?}");
}

/// Asserts the tree of a file that is wrong, with its `ERROR` nodes. The text
/// needs no other part of the grammar.
#[track_caller]
pub fn wrong_tree(text: &str, shape: &str) {
    let parse = parse_file(text);
    assert_eq!(parse.syntax().full_text(), text, "the text is kept");
    assert_ne!(errors(&parse), [], "{text:?} is wrong");
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        shape_of(&parse.syntax()),
        words(&format!("PROGRAM[{shape} EOF]")),
        "{text:?}"
    );
}
