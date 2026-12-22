//! Markup (§3.7). Owned by T-FE-05 (Parser: markup).
//!
//! The functions here keep the laws of [`super::recover`].
//!
//! # End tags
//!
//! An end tag, and `</>`, closes the innermost open element or fragment,
//! whatever its name, in the lexer and in the parser core alike. So the
//! element ends there even if the name is another's, and what follows is its
//! parent's. One end tag closes nothing, that of a void element: it is an
//! error among the children, which go on after it.
//!
//! The rules: another name breaks §3.7(2), the end tag of a void element
//! breaks §2.10, and an element with no end tag when the file ends breaks
//! §3.7(1). Where there is no name to compare (`</>` for an element, `</ >`,
//! any end tag for a fragment) the text fits no production.
//!
//! An end tag that does not fit but has the name of an element further out,
//! as in `<ul><li>a</ul>`, shows that one before it was forgotten.
//! [`super::recover::outer_end_tag`] knows the open elements, those outside a
//! hole too, and then takes the rest of the file, so that one mistake stays
//! one. Call it for each end tag that has a name and does not fit, where a
//! fragment is open too, once the mistake is reported and the name consumed.
//!
//! To compare names, take the range of a name from its own tokens: white
//! space may stand after the `</`. Two names are the same only if they are
//! written alike, capitals included; only the tables of void and raw-text
//! elements ignore case. A token that the lexer rejects after it, as in
//! `<p 1a="b">`, is consumed by the first look past the name.
//!
//! # Design note
//!
//! The lexer drives its modes and this module follows it: whether a tag has
//! content is the flag [`TokenFlags::OPENS_CONTENT`] of its last token, and
//! where the content is raw text it is one token. So no name of an element is
//! written here, and no token is looked at in two contexts.
//!
//! **Where it ends.** `element` and `fragment` say whether they were closed.
//! If not, the mistake is reported already, where they stopped: at the end of
//! the file, or at the closing token of a bracket around the markup, which a
//! hole that is not closed leaves for its owner. Nothing around them then
//! looks for an end tag, so a hundred open elements at the end of a file are
//! one report and one message, that of the innermost.
//!
//! **What is wrong in an end tag.** A tag with a name closes an element also
//! if the name is wrong, so it stays among the children of the element, where
//! `end_name` finds it. What a fragment cannot have (a tag with a name), what
//! an element cannot have (`</>`) and what closes nothing (`</br>`) is put in
//! an `ERROR` node. While that holds tokens alone, [`super::recover`] is
//! silent directly after it, so `<p>a</br>` is one report, not two. One tag of
//! a void element does close something, `</br/>`, for the lexer ends an
//! element with each `/>` of an end tag: it is reported like `</br>`, and the
//! element around it ends there.
//!
//! **Names.** A dotted name is judged as a whole: if it does not end in an
//! `UPPER`, that is its one mistake, whatever is wrong before its last dot.
//! It is judged in the start tag alone. In the end tag it is only compared,
//! so that `<ui.card></ui.card>` is reported once. If the lexer rejects any
//! part of a name in an end tag, that is the one mistake of the name: it is
//! not reported too that the name is another's, or that `</>` belongs there.
//! What is wrong in the tag after its name is a mistake of its own.
//!
//! **Cost.** Each token is consumed once, and read again only where a probe
//! looks at it first: the `</` and the name of an end tag, and the name of a
//! component. For an end tag that does not fit its name is read again, once
//! or twice (`is_rejected`), and the lines before an element are counted only
//! if the file ends in it. Nothing is allocated for well-formed markup but
//! what the core allocates: its buffers as they grow, and a copy of its
//! brackets for a probe where more than 24 are open. Messages are allocated,
//! also one that turns out not to be needed because an error stands already.
//!
//! ## Rejected alternatives
//!
//! - **Text rebuilt from the tokens of code**, as 0.1 did: it needs a text
//!   for every token there is, loses white space, and breaks on an apostrophe.
//!   `TEXT` is one token of the lexer.
//! - **Closing every element up to the one that an end tag names**, as a
//!   browser does. The lexer has left one element, not several, so the
//!   parser would read on in a mode that the lexer is not in.
//! - **A list of the open names kept here.** The markup in a hole is another
//!   call, which would not see the list of the one around it; the core's
//!   open markers show both.
//! - **A report at the start tag that is not closed.** It is where the
//!   mistake is, but the caller's own bracket is then missing at the end of
//!   the file, where nothing would keep it silent. The message names the
//!   line instead.
//! - **One loop with a stack of elements** instead of a recursion. It would
//!   save native stack, which [`super::recover::nested`] bounds anyway, and
//!   have to count the levels of §1.4 beside it.
//! - **An end tag's `</` consumed before its name is known**, to save the
//!   probe. A void element's tag would then have to be taken back out of the
//!   element, and a fragment's report made at a token already consumed.

use ryo_base::{TextRange, codes};

use super::recover::{
    bump_error, close, expected, name, nested, outer_end_tag, report, skip, stood_in,
};
use super::{Parser, expr, stmt};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::lex::{Lexer, is_void_element};
use crate::token::{LexContext, TokenFlags, TokenSource};

/// `markup` (§3.7), at its `TAG_START` or `FRAGMENT_START`, which the lexer
/// makes only in [`crate::token::LexContext::Operand`]; to the end of its end
/// tag, or of its one tag when it has no content. What follows is the
/// caller's, a suffix included.
///
/// Counts no level of nesting for itself, since the [`super::expr`] around
/// it has counted, and one for each element or fragment inside another.
pub fn markup<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let outer = p.set_context(LexContext::Operand);
    let begins = matches!(p.current(), K::TAG_START | K::FRAGMENT_START);
    if begins {
        element_or_fragment(p);
    } else {
        expected(p, "markup");
    }
    p.set_context(outer);
    begins
}

/// An element or a fragment, at its first token; whether it was closed (see
/// the module's documentation, "Where it ends").
fn element_or_fragment<S: TokenSource>(p: &mut Parser<S>) -> bool {
    // Directly before the `<`, for `outer_end_tag`.
    let m = p.start();
    if p.at(K::FRAGMENT_START) {
        let closed = fragment(p);
        m.complete(p, K::FRAGMENT);
        closed
    } else {
        let closed = element(p);
        m.complete(p, K::ELEMENT);
        closed
    }
}

/// `element`, at its `<`.
fn element<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.bump();
    let name = tag_name(p, true);
    if !attributes(p) {
        return false;
    }
    let opens = p.current_flags().contains(TokenFlags::OPENS_CONTENT);
    p.bump();
    if !opens {
        return true;
    }
    match content(p) {
        Content::Ends => end_tag(p, name),
        Content::Closed => true,
        Content::Unclosed => false,
    }
}

/// `fragment`, at its `<>`.
fn fragment<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.bump();
    match content(p) {
        Content::Ends => fragment_end(p),
        Content::Closed => true,
        Content::Unclosed => false,
    }
}

/// Whether a token of `kind` can be a name in a tag, or a part of a dotted
/// one: a part is read as a word of code, so it can be a reserved one.
fn is_name(kind: K) -> bool {
    matches!(kind, K::HTML_NAME | K::UPPER) || Label::can_cast_kind(kind)
}

/// `tag_name`, whose first token is the current one; returns where it is.
/// If it is not `judged` (in an end tag) nothing is reported, and what is
/// wrong in it is still put into `ERROR` nodes.
fn tag_name<S: TokenSource>(p: &mut Parser<S>, judged: bool) -> TextRange {
    let first = p.current_range();
    if p.eat(K::HTML_NAME) {
        return first;
    }
    let (dots, component) = p.probe(dotted_name);
    if dots == 0 && component {
        p.bump();
        return first;
    }
    let m = p.start();
    let mut end = first.end();
    for _ in 0..dots {
        if judged && component {
            name(p, K::LOWER);
        } else if !p.eat(K::LOWER) {
            bump_error(p);
        }
        end = p.current_range().end();
        p.bump();
    }
    if judged && !component {
        let message = "after a `.` in a tag comes a component's name, with a capital letter";
        report(p, codes::PMK0004, message);
    }
    if is_name(p.current()) {
        end = p.current_range().end();
        if component {
            p.bump();
        } else {
            bump_error(p);
        }
    }
    m.complete(p, K::TAG_NAME);
    TextRange::new(first.start(), end)
}

/// For a probe: how many dots the name that begins here has, and whether an
/// `UPPER` ends it.
fn dotted_name<S: TokenSource>(p: &mut Parser<S>) -> (usize, bool) {
    let mut dots = 0;
    loop {
        let part = p.current();
        if !is_name(part) {
            return (dots, false);
        }
        p.bump();
        if !p.eat(K::DOT) {
            return (dots, part == K::UPPER);
        }
        dots += 1;
    }
}

/// The attributes of a start tag, up to the `>` or `/>` that ends it. If the
/// tag is not ended the result is `false`, and an error stands.
fn attributes<S: TokenSource>(p: &mut Parser<S>) -> bool {
    loop {
        match p.current() {
            K::TAG_END | K::TAG_SELF_CLOSE => return true,
            K::ATTR_NAME => attribute(p),
            _ => {
                expected(p, "an attribute or the end of the tag");
                if !skip(p, TokenSet::new(&[K::ATTR_NAME])) {
                    return false;
                }
            }
        }
    }
}

/// `attribute`, at its name.
fn attribute<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    if !p.eat(K::EQ) {
        m.abandon(p);
        return;
    }
    match p.current() {
        K::STRING | K::RAW_STRING => p.bump(),
        K::STRING_START => {
            expr::template(p);
        }
        K::L_BRACE => {
            hole(p);
        }
        found => {
            expected(p, "a value in quotes or braces");
            // `a=b`: the value, without its quotes. After white space it is
            // the next attribute.
            if found == K::ATTR_NAME && p.current_gap().is_empty() {
                bump_error(p);
            }
        }
    }
    m.complete(p, K::ATTRIBUTE);
}

/// `hole`, at its `{`; whether it was closed.
fn hole<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    // A rejected name stands for an operand, also with a `for` after it. An
    // empty hole is an expression that is missing.
    if !stood_in(p) && p.at(K::FOR_KW) {
        stmt::for_stmt(p);
    } else {
        expr::expr(p);
    }
    let closed = close(p, K::R_BRACE);
    m.complete(p, K::HOLE);
    closed
}

/// How [`content`] came to its end.
enum Content {
    /// Before the tag that ends it, or where one is missing.
    Ends,
    /// With the tag that ends it, which is consumed and was reported.
    Closed,
    /// In something that was not closed, where an error stands.
    Unclosed,
}

/// The content of an element or a fragment, after the token that opened it.
fn content<S: TokenSource>(p: &mut Parser<S>) -> Content {
    loop {
        match p.current() {
            K::TEXT | K::RAW_TEXT | K::COMMENT => p.bump(),
            K::L_BRACE => {
                if !hole(p) {
                    return Content::Unclosed;
                }
            }
            K::TAG_START | K::FRAGMENT_START => {
                let mut closed = true;
                nested(p, |p| {
                    closed = element_or_fragment(p);
                    true
                });
                if !closed {
                    return Content::Unclosed;
                }
            }
            K::END_TAG_START if p.probe(names_void_element) => {
                if void_end_tag(p) == K::TAG_SELF_CLOSE {
                    return Content::Closed;
                }
            }
            _ => return Content::Ends,
        }
    }
}

/// For a probe at a `</`: whether a void element's name follows it.
fn names_void_element<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.bump();
    p.at(K::HTML_NAME) && is_void_element(p.current_text())
}

/// The end tag of a void element (§2.10), at its `</`. Returns the kind of
/// the token that ends it, as [`rest_of_tag`] does: after a `/>` the content
/// around it is closed, else it goes on.
fn void_end_tag<S: TokenSource>(p: &mut Parser<S>) -> K {
    let m = p.start();
    p.bump();
    let br = p.current_range();
    let message = format!(
        "`<{0}>` is all there is of the element: remove this `</{0}>`",
        echo(p, br)
    );
    report(p, codes::PMK0003, message);
    p.bump();
    let end = rest_of_tag(p);
    m.complete(p, K::ERROR);
    end
}

/// Consumes what is left of an end tag that was reported, and returns the
/// kind of the token that ends it, `TAG_END` or `TAG_SELF_CLOSE`. Any other
/// kind is that of the current token, for the tag is not ended.
fn rest_of_tag<S: TokenSource>(p: &mut Parser<S>) -> K {
    skip(p, TokenSet::default());
    let end = p.current();
    if matches!(end, K::TAG_END | K::TAG_SELF_CLOSE) {
        p.bump();
    }
    end
}

/// The end tag of the element whose name is at `start`; whether there is one.
fn end_tag<S: TokenSource>(p: &mut Parser<S>, start: TextRange) -> bool {
    match p.current() {
        K::END_TAG_START => p.bump(),
        K::FRAGMENT_END => {
            let end = format!("`</{}>`", echo(p, start));
            expected(p, &end);
            bump_error(p);
            return true;
        }
        K::EOF => {
            // This reads the text from its start. It is done once at most,
            // for a file ends in one innermost element.
            let before = &p.text().as_bytes()[..start.start() as usize];
            let line = 1 + before.iter().filter(|b| **b == b'\n').count();
            let name = echo(p, start);
            let message =
                format!("the file ends in `<{name}>`, open since line {line}: write `</{name}>`");
            report(p, codes::PMK0001, message);
            return false;
        }
        _ => {
            // The closing token of a bracket around the markup. What stopped
            // before it has reported that, so this is silent: it only makes
            // sure that an error stands.
            let end = format!("`</{}>`", echo(p, start));
            expected(p, &end);
            return false;
        }
    }
    if !is_name(p.current()) {
        let name = format!("`{}`", echo(p, start));
        expected(p, &name);
    } else if !end_name(p, start) && outer_end_tag(p) {
        return false;
    }
    if close(p, K::TAG_END) {
        return true;
    }
    let ended = p.at(K::TAG_SELF_CLOSE);
    if ended {
        bump_error(p);
    }
    ended
}

/// The name in the end tag of the element whose name is at `start`; whether
/// it is the same, and if not, that is reported.
fn end_name<S: TokenSource>(p: &mut Parser<S>, start: TextRange) -> bool {
    let end = tag_name(p, false);
    let text = p.text();
    if text[start.to_usize()] == text[end.to_usize()] {
        return true;
    }
    if !is_rejected(p, end) {
        let (start, name) = (echo(p, start), echo(p, end));
        let message =
            format!("`<{start}>` is open here: it ends with `</{start}>`, not `</{name}>`");
        p.error_at(codes::PMK0002, end, message);
    }
    false
}

/// Whether the lexer rejects something in the name at `name` of an end tag,
/// whose tokens are consumed, and so has reported it.
///
/// The parser core keeps to itself what the lexer said of a token, and
/// [`report`] knows it of the current token alone, not of an earlier part of
/// a dotted name. So the lexer reads the name once more: once for each tag
/// that does not fit.
fn is_rejected<S: TokenSource>(p: &mut Parser<S>, name: TextRange) -> bool {
    let begun = &p.text()[name.to_usize()];
    let (empty, dot) = (begun.is_empty(), begun.ends_with('.'));
    let mut end = name.end();
    if empty || dot {
        // What the lexer rejects where a part of the name belongs, after the
        // `</` or directly after a dot, is an `ERROR_TOKEN`: it is consumed,
        // but it is in none of the tokens of the name.
        let to = p.current_gap().start();
        let rest = &p.text()[TextRange::new(end, to).to_usize()];
        if empty || !rest.starts_with([' ', '\t', '\r', '\n']) {
            end = to;
        }
    }
    let name = TextRange::new(name.start(), end);
    let tag = format!("<></{}", &p.text()[name.to_usize()]);
    let mut lexer = Lexer::new(&tag);
    loop {
        let token = lexer.next_token(LexContext::Operand);
        if !token.errors.is_empty() {
            return true;
        }
        if token.kind == K::EOF {
            return false;
        }
    }
}

/// For a probe at a `</`: whether the lexer rejects the name after it.
fn rejects_name<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let start = p.current_range().end();
    let mut end = start;
    p.bump();
    while is_name(p.current()) || p.at(K::DOT) {
        end = p.current_range().end();
        p.bump();
    }
    is_rejected(p, TextRange::new(start, end))
}

/// The `</>` of a fragment; whether there is one, or a tag in its place.
fn fragment_end<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if p.eat(K::FRAGMENT_END) {
        return true;
    }
    let is_tag = p.at(K::END_TAG_START);
    // The whole tag is one mistake. If the lexer has reported its name, only
    // what is wrong after that is left, as in the end tag of an element.
    let rejected = is_tag && p.probe(rejects_name);
    if !rejected {
        expected(p, &K::FRAGMENT_END.to_string());
    }
    if !is_tag {
        return false;
    }
    let m = p.start();
    p.bump();
    // Tokens alone, without the node of a dotted name.
    while is_name(p.current()) || p.at(K::DOT) {
        p.bump();
    }
    let closed = !outer_end_tag(p) && {
        if rejected && !p.at(K::TAG_END) {
            expected(p, &K::TAG_END.to_string());
        }
        matches!(rest_of_tag(p), K::TAG_END | K::TAG_SELF_CLOSE)
    };
    m.complete(p, K::ERROR);
    closed
}

/// The most characters of a name that a message repeats.
const ECHO: usize = 40;

/// The text at `name` as a message repeats it: its first [`ECHO`] characters.
fn echo<S: TokenSource>(p: &Parser<S>, name: TextRange) -> String {
    let text = &p.text()[name.to_usize()];
    match text.char_indices().nth(ECHO) {
        None => text.to_owned(),
        Some((end, _)) => format!("{}…", &text[..end]),
    }
}
