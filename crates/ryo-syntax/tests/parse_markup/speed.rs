//! 1 MiB of one repeated construct for each loop of the grammar of markup:
//! time linear in the text. The limit is generous, so that only a time per
//! token that grows with the text fails: that would take hours.

use std::time::{Duration, Instant};

use crate::common::check::errors;
use crate::parse;

const MIB: usize = 1 << 20;

/// Parses `before`, 1 MiB of `piece`, and `after`; asserts the time and how
/// many errors there are for `n` pieces.
#[track_caller]
fn linear(before: &str, piece: &str, after: &str, expected: impl Fn(usize) -> usize) {
    let n = MIB.div_ceil(piece.len());
    let text = format!("{before}{}{after}", piece.repeat(n));
    let begun = Instant::now();
    let parse = parse(&text);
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
