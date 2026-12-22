//! What only the whole grammar shows.

use ryo_base::SourceDb;
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::{Parser, decl, recover};

use crate::common::check::{
    assert_depth, assert_files, assert_rules, assert_trees, errors, parse_file, rules,
};
use crate::common::{self, decls, texts};

#[test]
fn every_form_of_a_declaration_has_its_tree() {
    let table: Vec<_> = decls::DECLS.iter().map(|d| (d.text, d.shape)).collect();
    assert_files(&table);
}

#[test]
fn each_part_calls_the_function_that_its_place_needs() {
    assert_files(texts::JOINT_FILES);
}

#[test]
fn one_mistake_names_one_rule() {
    assert_rules(texts::JOINT_MISTAKES);
}

/// The tables above name rules only. These say what the tree keeps, and
/// where: a production that is read but does not belong there, and a tag
/// that closes nothing.
#[test]
fn a_mistake_is_kept_in_an_error_node() {
    for (read, text, shape) in texts::JOINT_SHAPES {
        let parse = read(text);
        assert_eq!(common::shape_of(&parse.syntax()), *shape, "{text}");
        assert_eq!(parse.syntax().full_text(), *text);
    }
}

/// `state` is reserved in the body of a component alone, so this shows that
/// a function's name chooses the function that reads its body.
#[test]
fn the_body_of_a_function_follows_its_name() {
    assert_eq!(errors(&parse_file("fn f() {\n  state = 1\n}\n")), []);
    let component = parse_file("fn F() {\n  state = 1\n}\n");
    assert_eq!(Vec::from_iter(rules(&component)), ["R-2.5-P2"]);
}

#[test]
fn what_follows_markup_is_read_as_code_again() {
    let text = "fn F() {\n  <p>{for a in b { <i>it's</i> }} it's</p>\n}\nlet a = 'b'\n";
    assert_eq!(errors(&parse_file(text)), []);
}

#[test]
fn forms_of_two_parts_nest_in_each_other() {
    assert_depth(texts::JOINT_NESTS);
}

#[test]
fn a_less_than_sign_is_an_operator_or_begins_markup() {
    assert_trees(texts::LESS_OR_MARKUP);
    texts::assert_markup_beside_operators();
}

/// The parser at its peak, with the lexer's own memory, needs at most three
/// times the text of the corpus (as in `tests/memory.rs`, there without a
/// grammar).
#[test]
fn a_parse_of_the_corpus_stays_within_three_times_its_text() {
    let (text, _) = common::corpus(64);
    let file = SourceDb::new().add("a.ryo", text.as_str()).unwrap();
    let mut p = Parser::new(Lexer::new(&text), file, recover::CONFIG);
    decl::program(&mut p);
    let lexer = p.source().heap_bytes();
    let (parse, peak) = p.finish_with_peak();
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    let used = peak + lexer;
    println!("{used} bytes for {}, the lexer's {lexer}", text.len());
    assert!(used <= 3 * text.len());
}
