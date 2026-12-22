//! The tables that the parts of the grammar share.

use crate::common::check::{assert_depth, assert_files, assert_rules};
use crate::common::{decls, texts};

/// Each mistake of the shared table breaks the one rule it names.
#[test]
fn each_mistake_names_one_rule() {
    assert_rules(texts::DECL_MISTAKES);
}

/// §2.5: words that are names where they stand.
#[test]
fn words_are_names_by_position() {
    assert_files(texts::DECL_WORDS);
}

/// §3.3: one declaration of each of the fourteen kinds.
#[test]
fn each_kind_of_declaration_has_its_tree() {
    assert_files(&decls::DECLS.map(|d| (d.text, d.shape)));
}

/// §1.4: 256 levels are read, and too many are one report.
#[test]
fn nesting_has_a_limit() {
    assert_depth(texts::DECL_NESTS);
}
