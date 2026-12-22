//! 1 MiB of one repeated construct for each loop of the grammar of markup:
//! time linear in the text. The limit is generous, so that only a time per
//! token that grows with the text fails: that would take hours.

use std::time::{Duration, Instant};

use crate::common::check::{errors, parse_as};
use crate::{MARKUP, parse};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::parse::{Parse, recover};

const MIB: usize = 1 << 20;

/// Parses `before`, 1 MiB of `piece`, and `after`; asserts the time and how
/// many errors there are for `n` pieces.
#[track_caller]
fn linear(before: &str, piece: &str, after: &str, expected: impl Fn(usize) -> usize) {
    linear_as(parse, before, piece, after, expected);
}

/// As [`linear`], for a text that `read` parses.
#[track_caller]
fn linear_as(
    read: impl Fn(&str) -> Parse,
    before: &str,
    piece: &str,
    after: &str,
    expected: impl Fn(usize) -> usize,
) {
    let n = MIB.div_ceil(piece.len());
    let text = format!("{before}{}{after}", piece.repeat(n));
    let begun = Instant::now();
    let parse = read(&text);
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(20), "{piece:?}: {took:?}");
    assert_eq!(errors(&parse).len(), expected(n), "{piece:?}");
    assert_eq!(parse.syntax().full_text(), text);
}

#[test]
fn attributes() {
    linear("<p", " a", "/>", |_| 0);
    linear("<p", " a='b' c=\"d\"", "/>", |_| 0);
    linear("<p", " a={b}", "/>", |_| 0);
}

#[test]
fn children() {
    for piece in ["<br>", "<b/>a", "<b>a</b>", "<></>", "<!---->"] {
        linear("<p>", piece, "</p>", |_| 0);
    }
    linear("<>", "{a} ", "</>", |_| 0);
}

#[test]
fn one_long_token() {
    linear("<p>", "it's \n", "</p>", |_| 0);
    linear("<script>", "it's < {\n", "</script>", |_| 0);
    linear("<a", "b", "/>", |_| 0);
}

#[test]
fn dotted_names() {
    linear("<", "a.", "B/>", |_| 0);
    linear("<", "a.", "b/>", |_| 1);
    linear("<p></", "a.", "B>", |_| 1);
    linear("<></", "a.", "B>", |_| 1);
}

#[test]
fn mistakes_in_a_start_tag() {
    linear("<p ", "='a'", "/>", |_| 1);
    linear("<p", " a='b' ='c'", "/>", |n| n);
    linear("<p", " a=", "/>", |n| n);
}

#[test]
fn mistakes_in_end_tags() {
    linear("<p>", "</br>", "</p>", |n| n);
    linear("<p>", "<b></i>", "</p>", |n| n);
    linear("<p>", "<b></>", "</p>", |n| n);
    linear("<p>", "<></b>", "</p>", |n| n);
    linear("<p>", "<b></b a>", "</p>", |n| n);
}

/// Text that is not judged, and text that is never closed.
#[test]
fn the_rest_of_the_file() {
    linear("<ul><li></ul>", "<p>a</b>", "", |_| 1);
    linear("<p>", "<br>\n", "", |_| 1);
    linear("<p", " a", "", |_| 1);
}

/// Markup in brackets, one after another, each stopped by the bracket around
/// it: what is told of an open element must not cost the text before it.
#[test]
fn markup_that_a_bracket_around_it_stops() {
    let read = |text: &str| {
        parse_as(text, |p| {
            while p.eat(K::L_PAREN) {
                assert!(MARKUP(p));
                recover::close(p, K::R_PAREN);
            }
            true
        })
    };
    // As much text again before all of it, so that reading it once for each
    // piece is far beyond the limit.
    let before = " ".repeat(MIB);
    linear_as(read, &before, "(<p></br {)", "", |n| n);
    // The name is another, and the tag does not end.
    linear_as(read, "", "(<p></b {)", "", |n| 2 * n);
    linear_as(read, "", "(<></b {)", "", |n| n);
    linear_as(read, "", "(<p {)", "", |n| n);
}
