//! Where markup ends, the state in which it leaves the parser, and the
//! levels of nesting it counts.

use crate::common::check::{P, assert_depth, errors, parse_as};
use crate::common::texts::{MARKUP_MISTAKES, MARKUP_NESTS};
use crate::{MARKUP, rules};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::parse::recover;
use ryo_syntax::token::LexContext::{self, Code, Operand, Path, Type};

const CONTEXTS: [LexContext; 4] = [Code, Operand, Type, Path];

/// Markup that ends in each way it can.
const WHOLE: &[&str] = &[
    "<p/>",
    "<br>",
    "<p>it's</p>",
    "<ui.Card a=\"b\">{c}</ui.Card>",
    "<></>",
    "<script>a < b</script>",
    "<b><br></b>",
];

/// What the parser's state is made of (law 4).
fn state(p: &P<'_>) -> (LexContext, u32, String) {
    let bracket = format!("{:?}", p.innermost_bracket());
    (p.context(), p.depth(), bracket)
}

/// Asserts that `text` is markup, that it ends before `after`, and that
/// nothing after it is reported or changes the parser's state.
#[track_caller]
fn ends_before(text: &str, after: &str) {
    for before in ["", "a ", "f("] {
        for ctx in CONTEXTS {
            let source = format!("{before}{text}{after}");
            let end = before.len() + text.len();
            let parse = parse_as(&source, |p| {
                while (p.current_range().start() as usize) < before.len() {
                    p.bump();
                }
                p.set_context(ctx);
                let outer = state(p);
                assert!(MARKUP(p), "{source:?}");
                assert_eq!(state(p), outer, "{source:?}");
                p.set_context(Code);
                assert_eq!(p.current_gap().start() as usize, end, "{source:?}");
                while !p.at_eof() {
                    p.bump();
                }
                true
            });
            assert_eq!(errors(&parse), [], "{source:?}");
        }
    }
}

#[test]
fn markup_ends_before_every_operator() {
    rules(&["G-markup", "R-3.9-6"]);
    let operators = [
        "??", "||", "&&", "==", "!=", "<", "<=", ">", ">=", "in", "is", "..", "..<", "+", "-", "*",
        "/", "%", "catch", "=", "+=", "=>",
    ];
    for text in WHOLE {
        for op in operators {
            ends_before(text, &format!(" {op} b"));
            // With nothing between, where the operator is no word.
            ends_before(text, &format!("{op}b"));
        }
    }
}

#[test]
fn markup_ends_before_every_suffix_and_separator() {
    rules(&["G-markup"]);
    let after = [
        ".b", "?.b", "?", "(b)", "[b]", " { b }", ".{ b }", ")", "]", "}", ",", ";", ":", "\nb",
        "\n<b/>", "<b/>", " it", " else",
    ];
    for text in WHOLE {
        for after in after {
            // A `<b/>` here is a comparison, which no `/` can follow: that
            // is for the caller to say.
            ends_before(text, after);
        }
    }
}

/// What is no markup is left where it stands (law 2), and so is the state.
#[test]
fn what_is_no_markup_is_not_consumed() {
    rules(&["G-markup"]);
    for text in ["a", "", "{a}", "\"a\"", ") <p/>"] {
        for ctx in CONTEXTS {
            parse_as(text, |p| {
                p.set_context(ctx);
                let outer = state(p);
                assert!(!MARKUP(p), "{text:?}");
                assert_eq!(state(p), outer, "{text:?}");
                p.set_context(Code);
                assert_eq!(p.current_range().start(), 0, "{text:?}");
                false
            });
        }
    }
}

/// Also with a mistake inside, the context and the depth are the caller's,
/// and so is the bracket unless one inside was never closed.
#[test]
fn the_state_is_the_callers_after_a_mistake() {
    rules(&["G-markup", "G-hole"]);
    for (_, text, _) in MARKUP_MISTAKES {
        for ctx in CONTEXTS {
            let source = format!("f({text}");
            parse_as(&source, |p| {
                p.bump();
                p.bump();
                p.set_context(ctx);
                let (context, depth, bracket) = state(p);
                assert!(MARKUP(p), "{source:?}");
                let left = state(p);
                assert_eq!((left.0, left.1), (context, depth), "{source:?}");
                p.set_context(Code);
                if !p.at_eof() {
                    assert_eq!(left.2, bracket, "{source:?}");
                }
                true
            });
        }
    }
}

/// A closing token that belongs to a bracket around the markup is left for
/// it, and what was open is not reported a second time.
#[test]
fn a_hole_that_is_not_closed_leaves_the_closing_token_of_the_caller() {
    rules(&["G-hole"]);
    for text in ["<p>{a", "<b><p a={b", "<><i>{a"] {
        let source = format!("({text}) + c");
        let parse = parse_as(&source, |p| {
            p.bump();
            assert!(MARKUP(p));
            assert!(recover::close(p, K::R_PAREN), "{source:?}");
            assert_eq!(p.innermost_bracket(), None);
            assert!(p.eat(K::PLUS) && p.eat(K::LOWER), "{source:?}");
            true
        });
        let found = errors(&parse);
        let found: Vec<_> = found.iter().map(|(rule, at)| (*rule, &**at)).collect();
        assert_eq!(found, [("G-program", ")")], "{source:?}");
    }
}

#[test]
fn nesting_is_read_to_the_limit_and_reported_once_beyond_it() {
    rules(&["G-element", "G-fragment", "R-1.4-P1"]);
    assert_depth(MARKUP_NESTS);
}

/// The outermost element or fragment counts no level, each one inside counts
/// one, and what follows one that is too deep is read.
#[test]
fn each_element_inside_another_counts_one_level() {
    rules(&["G-child", "R-1.4-P1"]);
    let limit = recover::CONFIG.max_depth;
    for (text, left, rules) in [
        ("<p>it's<br/></p>", 1, &[][..]),
        ("<p>it's</p>", 0, &[]),
        ("<></>", 0, &[]),
        ("<p><b/><b/></p>", 1, &[]),
        ("<p><><b/></></p>", 2, &[]),
        ("<p><b>it's</b> it's<b/></p>", 0, &["R-1.4-P1"]),
        ("<><><b/></>it's</>", 1, &["R-1.4-P1"]),
        ("<p><b><i></i></b></x>", 1, &["R-1.4-P1", "R-3.7-2"]),
    ] {
        let parse = parse_as(text, |p| {
            while p.depth() < limit - left {
                assert!(p.enter());
            }
            assert!(MARKUP(p));
            assert_eq!(p.depth(), limit - left);
            true
        });
        let found: Vec<_> = errors(&parse).into_iter().map(|(rule, _)| rule).collect();
        assert_eq!(found, rules, "{text}, {left} levels left");
    }
}
