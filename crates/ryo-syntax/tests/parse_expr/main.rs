//! Statements, expressions and patterns (§2.9, §3.5, §3.6, §3.8 to §3.10;
//! task T-FE-04): the trees of right texts, and the rules that refuse wrong
//! ones.
//!
//! Each text is read by the function of the grammar that its test is about,
//! not as a file. The tables give the final trees. While the types or the
//! markup have not landed, the comparison leaves their nodes out and says so
//! (`common::check`).

#![forbid(unsafe_code)]

#[path = "../common/mod.rs"]
mod common;

mod errors;
mod expressions;
mod limits;
mod lines;
mod patterns;
mod precedence;
mod rules;
mod statements;

use common::check::{P, Read, Rule, assert_rules, assert_trees, parse_as};
use ryo_syntax::parse::{Parse, expr, stmt};

fn expr(p: &mut P<'_>) -> bool {
    expr::expr(p)
}

fn block(p: &mut P<'_>) -> bool {
    stmt::block(p)
}

fn coalesce(p: &mut P<'_>) -> bool {
    expr::coalesce(p)
}

fn record_lit(p: &mut P<'_>) -> bool {
    expr::record_lit(p)
}

fn component_body(p: &mut P<'_>) -> bool {
    stmt::component_body(p)
}

/// Reads a text as an expression.
fn as_expr(text: &str) -> Parse {
    parse_as(text, expr)
}

/// Reads a text as a block.
fn as_block(text: &str) -> Parse {
    parse_as(text, block)
}

/// Asserts the trees of texts that `rule` reads.
fn trees(rule: Rule, table: &[(&str, &str)]) {
    let table: Vec<(Rule, &str, &str)> = table.iter().map(|(t, s)| (rule, *t, *s)).collect();
    assert_trees(&table);
}

/// Asserts the trees of texts that are expressions.
fn exprs(table: &[(&str, &str)]) {
    trees(expr, table);
}

/// Asserts the trees of blocks, each given by what stands in its braces.
fn bodies(table: &[(&str, &str)]) {
    let table: Vec<(String, String)> = table
        .iter()
        .map(|(t, s)| (format!("{{ {t} }}"), format!("BLOCK[L_BRACE {s} R_BRACE]")))
        .collect();
    let table: Vec<(&str, &str)> = table.iter().map(|(t, s)| (&**t, &**s)).collect();
    trees(block, &table);
}

/// Asserts that each text is refused by `rule` and by no other.
fn refused(read: Read, rule: &str, texts: &[&str]) {
    let table: Vec<(Read, &str, &str)> = texts.iter().map(|t| (read, *t, rule)).collect();
    assert_rules(&table);
}

/// The general rule: the grammar does not derive the text.
const GRAMMAR: &str = "G-program";
