//! What the parts of the grammar share: the laws of a call from one part to
//! another, and the functions that report, skip, and read names, lists and
//! nesting (task T-FE-06; T-FE-03 to T-FE-05 call it and do not change it).
//!
//! # The laws of a grammar function
//!
//! Every function that one part of the grammar calls in another
//! ([`super::types::ty`], [`super::expr::expr`], [`super::stmt::block`], …)
//! keeps these; `tests/seams` checks them.
//!
//! 1. **Entry.** The caller has consumed everything before the construct. It
//!    may be in any [`LexContext`] and need not have looked at the token. It
//!    holds no checkpoint.
//! 2. **Result.** `true`: something was consumed, and the production stands
//!    in the tree, perhaps with errors inside it. `false`: nothing was
//!    consumed, and an error stands at the current token. A name that the
//!    lexer rejected counts as consumed: see [`stood_in`].
//! 3. **End.** It stops before the first token that cannot continue the
//!    production and says nothing about it: a `NEWLINE`, `;`, `,`, a closing
//!    token it did not open, the word or operator the caller expects next.
//!    Where it cannot go on it reports there and returns; it does not skip
//!    to a place where its caller could go on, because only the caller knows
//!    that place ([`list`] and [`close`] find it). A part that is one fixed
//!    token (a name, a `:`, a closing token) may be missing: the function
//!    reports it and reads what comes after it.
//! 4. **State.** The context, the innermost bracket and the depth are the
//!    caller's again on every way out. A closing token is consumed only by
//!    the function that consumed the opening one.
//! 5. **Markers.** Every marker opened is closed, innermost first, and no
//!    [`super::CompletedMarker`] is returned: many productions are one token
//!    with no node, and a node can be preceded only until a later one
//!    completes, an `ERROR` node included. To wrap what a call reads, open a
//!    marker before the call, and abandon it if it is not needed.
//! 6. **Lookahead.** A probe looks at tokens and calls no grammar function,
//!    so nothing is parsed twice.
//! 7. **Depth.** A production that can hold itself counts one level with
//!    [`nested`], once; each function says whether it counts.
//! 8. **Reports** go through [`report`], [`expected`], [`expect`], [`name`],
//!    [`label`], [`apart`] and [`close`], never through [`Parser::error`],
//!    [`Parser::error_with`], [`Parser::expect`], [`Parser::recover`],
//!    [`Parser::err_and_bump`] or [`Parser::enter`]: those report a second time what the lexer or a
//!    callee has reported, or under the general code. Only an error about
//!    tokens already consumed uses [`Parser::error_at`]. Nor does the grammar
//!    use [`Parser::push_recovery`]: the sets are one flat stack, so a set
//!    meant for an outer construct would stop an inner one short.
//!
//! # One mistake, one report
//!
//! A program is rejected by a *set* of rules (§1.3(1)), so a second report
//! of one mistake under another rule is wrong, not only noisy. [`report`]
//! therefore stays silent where an error stands already: at the token the
//! last report was made at, at a token that carries an error of the lexer,
//! and directly after an `ERROR_TOKEN`, after a literal that is not closed,
//! or after text that was skipped. So a caller may go on with [`expect`]
//! after a call that failed, without asking whether it did.
//!
//! Silence ends with the next token consumed, so what a rejected token stood
//! for must not be read again as something else: where a construct can begin
//! with a name, ask [`stood_in`] before looking at the token that is there.

pub mod unlanded;

use ryo_base::{Code, codes};

use super::{Bracket, Event, OpenMarker, ParseConfig, Parser, View, is_rejected_name};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet, WordClass};
use crate::token::{LexContext, TokenSource};

/// The configuration of every parse of a source text.
pub const CONFIG: ParseConfig = ParseConfig::new(codes::PAR0001);

/// Whether an error stands at the current token already (see the module's
/// documentation, "One mistake, one report").
fn stands<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let at = p.current_range().start();
    if p.diagnostics.last().is_some_and(|d| d.span().start() == at) {
        return true;
    }
    if let Some(peeked) = &p.peeked
        && matches!(peeked.view, View::Plain)
        && peeked.token.errors.iter().any(|e| e.range.start() >= at)
    {
        return true;
    }
    after_error(&p.events) || after_unclosed(p)
}

/// The codes of the lexer for a literal, a path or a comment that is not
/// closed.
const UNCLOSED: [Code; 6] = [
    codes::LEX0020,
    codes::LEX0024,
    codes::LEX0025,
    codes::LEX0026,
    codes::LEX0030,
    codes::LEX0042,
];

/// Whether the token consumed last is a literal, a path or a comment that the
/// lexer reported as not closed. It holds the rest of the file or of its
/// line, and with it whatever is missing now.
fn after_unclosed<S: TokenSource>(p: &Parser<S>) -> bool {
    let last = p.events.iter().rev().find_map(|e| match e {
        Event::Token { start, .. } => Some(*start),
        _ => None,
    });
    p.diagnostics.last().is_some_and(|d| {
        UNCLOSED.contains(&d.code()) && last.is_some_and(|start| d.span().start() >= start)
    })
}

/// Whether the token consumed last is an `ERROR_TOKEN`, or ends text that
/// [`skip_while`] or [`bump_error`] put aside: an `ERROR` node of tokens
/// alone, which is complete.
fn after_error(events: &[Event]) -> bool {
    let mut back = events.iter().rev().peekable();
    let complete = matches!(back.peek(), Some(Event::Finish));
    match back.find(|e| matches!(e, Event::Token { .. })) {
        Some(Event::Token { kind, .. }) if *kind == K::ERROR_TOKEN => true,
        Some(_) if complete => matches!(
            back.find(|e| !matches!(e, Event::Token { .. })),
            Some(Event::Start {
                kind: Some(K::ERROR),
                ..
            })
        ),
        _ => false,
    }
}

/// Whether a name that the lexer rejected stands where a construct is to
/// begin: `myVar` in `a + myVar * 2`, `getUser` in `getUser()`. The core has
/// consumed it (the grammar never sees an `ERROR_TOKEN`), so the current
/// token is the one after it.
///
/// The construct is then read as if a `LOWER` had just been consumed: in
/// [`LexContext::Code`] for an operand, it goes on with its suffixes, its
/// operators, its type arguments, and has begun even if none follows. Without
/// this, `(` after `getUser` would begin an operand of its own, and one
/// mistake would name two rules.
///
/// Ask before anything else looks at the current token: at an operand (before
/// the tests for a prefix operator and for a lambda), at a statement (before
/// the test for an assignment), at a pattern, and at a type or its name.
/// [`name`] and [`label`] need no such question. A character that begins no
/// token stands for nothing, nor does a wrong tag directly before a string:
/// what follows it is read.
pub fn stood_in<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let next = p.current();
    let last = p.events.iter().rev().find_map(|e| match e {
        Event::Start { .. } => None,
        Event::Token {
            kind: K::ERROR_TOKEN,
            start,
            ..
        } => Some(Some(*start as usize)),
        _ => Some(None),
    });
    let Some(start) = last.flatten() else {
        return false;
    };
    let name = is_rejected_name(&p.src.text()[start..]);
    let tag = matches!(next, K::STRING | K::STRING_START) && p.current_gap().is_empty();
    name && !tag
}

/// Reports `message` with `code` at the current token, unless an error
/// stands there already. It consumes nothing.
pub fn report<S: TokenSource>(p: &mut Parser<S>, code: Code, message: impl Into<String>) {
    if !stands(p) {
        p.error_with(code, message);
    }
}

/// Reports that `what` was expected at the current token: the text fits no
/// production, and no other rule says why. (If a string stands here only
/// because it touches the word before it, that rule does: see [`apart`].)
pub fn expected<S: TokenSource>(p: &mut Parser<S>, what: &str) {
    apart(p);
    let found = p.current();
    report(p, codes::PAR0001, format!("expected {what}, found {found}"));
}

/// Reports a string that touches the word before it, as in `return"a"` or
/// `a is'b'`: a word there would be a literal's tag, and is none (§2.7). It
/// consumes nothing, and the string is read as if a space stood before it.
///
/// The lexer has reported a name before a `"`; it leaves to the grammar a
/// reserved word or `_` there, and any word before a `'`. [`expect`] and
/// [`expected`] call this themselves. What consumes a string in another way
/// calls it first: at every operand, and at every alternative of a pattern.
pub fn apart<S: TokenSource>(p: &mut Parser<S>) {
    let raw = match p.current() {
        K::RAW_STRING => true,
        K::STRING | K::STRING_START => false,
        _ => return,
    };
    let Some(before) = p.prev.map(|b| b.kind) else {
        return;
    };
    let word = match before {
        K::UNDERSCORE => true,
        K::LOWER | K::UPPER => raw,
        k => k
            .word_class()
            .is_some_and(|c| raw || c == WordClass::Reserved),
    };
    // In a tag the parts of a name are no words of code.
    if word && p.current_gap().is_empty() && p.innermost_bracket() != Some(Bracket::Tag) {
        let message = "a string must not touch the word before it: write a space between them";
        report(p, codes::PAR0010, message);
    }
}

/// Consumes the current token if it is of `kind`; otherwise reports that it
/// was expected, and consumes nothing.
pub fn expect<S: TokenSource>(p: &mut Parser<S>, kind: K) -> bool {
    apart(p);
    if p.eat(kind) {
        return true;
    }
    expected(p, &kind.to_string());
    false
}

/// Consumes the name that must stand here, where the grammar has a `LOWER`
/// or an `UPPER` and nothing else; `kind` says which.
///
/// A token that is a name by its look but cannot be this one (a reserved
/// word, §2.5(1); `_`, §2.4(1); a name of the other case, §2.4(3)) is
/// reported under that rule and consumed in its place, in an `ERROR` node.
/// After a `.` or `?.` §2.5(1) allows a reserved word, so one there breaks
/// only the grammar. Anything else is as in [`expect`].
///
/// Where the grammar has either, as after `fn` or in the braces of a `use`,
/// take the `UPPER` first and read anything else as a `LOWER`.
pub fn name<S: TokenSource>(p: &mut Parser<S>, kind: K) -> bool {
    debug_assert!(matches!(kind, K::LOWER | K::UPPER));
    let found = p.current();
    if found == kind {
        p.bump();
        return true;
    }
    let (code, message) = match found {
        K::UNDERSCORE => (codes::PAR0004, "`_` is not a name".to_owned()),
        K::LOWER => (
            codes::PAR0005,
            "a name here begins with a capital letter".to_owned(),
        ),
        K::UPPER => (
            codes::PAR0005,
            "a name here begins with a small letter".to_owned(),
        ),
        word if word.word_class() == Some(WordClass::Reserved) => {
            let member = p
                .prev
                .is_some_and(|b| matches!(b.kind, K::DOT | K::QUESTION_DOT));
            let code = if member {
                codes::PAR0001
            } else {
                codes::PAR0003
            };
            (code, format!("{word} is a reserved word, not a name"))
        }
        _ => return expect(p, kind),
    };
    report(p, code, message);
    bump_error(p);
    true
}

/// Consumes the `label` (§3.3) that must stand here: a `LOWER` or any
/// reserved word. Everything else is as in [`name`], so `_` breaks §2.4(1)
/// and a name with a capital §2.4(3).
///
/// Where a member may be an `UPPER` too, after `.` and `?.`, take that first.
/// Where only a `:` after it makes a word a label (an argument, an entry of
/// a record literal), look for the `:` first, whatever the word is; an entry
/// of a record without one is a [`name`].
pub fn label<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if Label::can_cast_kind(p.current()) {
        p.bump();
        return true;
    }
    name(p, K::LOWER)
}

/// Consumes the current token in an `ERROR` node of its own, reporting
/// nothing. At the end of the file it does nothing.
pub fn bump_error<S: TokenSource>(p: &mut Parser<S>) {
    if !p.at_eof() {
        let m = p.start();
        p.bump();
        m.complete(p, K::ERROR);
    }
}

/// Consumes tokens into one `ERROR` node, reporting nothing, up to a
/// `NEWLINE`, a `;`, a token of `stops`, the closing token of a bracket that
/// was open before, or the end of the file. Brackets, elements and strings
/// opened on the way are skipped whole. Returns whether it consumed any.
///
/// Directly in the content of an element every end tag stops it, that of a
/// void element too, though that one closes nothing: the caller reports it
/// and goes on.
pub fn skip<S: TokenSource>(p: &mut Parser<S>, stops: TokenSet) -> bool {
    let base = p.brackets.len();
    skip_while(p, |p, k| {
        let stop = matches!(k, K::NEWLINE | K::SEMICOLON) || stops.contains(k);
        !(stop && p.brackets.len() <= base) && !closes_below(p, k, base)
    })
}

/// Consumes the token of `kind` that closes the innermost bracket, which the
/// caller opened. If something else stands before it, that is reported and
/// skipped into an `ERROR` node. `false`, with nothing consumed after the
/// skipped tokens, when the bracket is not closed before an outer one is.
///
/// For the brackets of [`super::Bracket`] only: the `>` of a list of types
/// is not one, so it is read with [`expect`].
pub fn close<S: TokenSource>(p: &mut Parser<S>, kind: K) -> bool {
    let depth = p.brackets.len();
    if expect(p, kind) {
        return true;
    }
    skip_while(p, |p, k| !closes_below(p, k, depth));
    if p.at(kind) && p.closed_by(kind).is_some_and(|i| i + 1 == depth) {
        p.bump();
        return true;
    }
    false
}

/// For an end tag that does not fit the innermost element or fragment, once
/// that is reported and the name in the tag is consumed. If an element of
/// that name is open further out, in this call of the markup or outside the
/// hole it stands in, the result is `true`: an end tag before this one is
/// missing. The lexer closes one element with each end tag, whatever its
/// name, so it stays one behind and reads all that follows in the wrong mode.
/// The rest of the file is therefore put into one `ERROR` node and nothing in
/// it is reported. The element is complete as it is, and whoever opened
/// something around it finds the end of the file, where every report is
/// silent. Otherwise the result is `false`, and nothing is consumed.
///
/// It is `false` too where no name has just been read: after a `</>`, and
/// once the `>` of the tag is consumed.
///
/// An element counts as open from the marker of its node, which is opened
/// directly before its `<`.
pub fn outer_end_tag<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let is_end = |e: &Event| {
        matches!(
            e,
            Event::Token {
                kind: K::END_TAG_START,
                ..
            }
        )
    };
    let in_name = |e: &Event| match e {
        Event::Token { kind, .. } => in_tag_name(*kind) || *kind == K::ERROR_TOKEN,
        _ => true,
    };
    // No further back than the name: a tag before that is an earlier one.
    let last = p.events.iter().rposition(|e| !in_name(e));
    let Some(at) = last.filter(|&at| is_end(&p.events[at])) else {
        return false;
    };
    let name = tag_name(p.src.text(), &p.events[at..]);
    // A complete element has a kind. One whose own marker is open has none
    // yet, nor has a marker opened around it.
    let open = |m: &OpenMarker| {
        let from = m.pos.checked_sub(p.base)? as usize;
        let own = p.events[from..]
            .iter()
            .position(|e| !matches!(e, Event::Start { kind: None, .. }))?;
        let events = &p.events[from + own..];
        let begins = matches!(
            events[0],
            Event::Token {
                kind: K::TAG_START,
                ..
            }
        );
        begins.then(|| tag_name(p.src.text(), events))
    };
    if name.is_empty() || !p.open.iter().any(|m| open(m) == Some(name)) {
        return false;
    }
    let reported = p.diagnostics.len();
    skip_while(p, |_, _| true);
    p.diagnostics.truncate(reported);
    true
}

fn in_tag_name(kind: K) -> bool {
    matches!(kind, K::HTML_NAME | K::LOWER | K::UPPER | K::DOT)
}

/// The name in the tag whose `<` or `</` is the first of `events`, without
/// the white space that may stand before it in an end tag.
fn tag_name<'a>(text: &'a str, events: &[Event]) -> &'a str {
    let mut name = events
        .iter()
        .filter_map(|e| match e {
            Event::Token { kind, start, end } => Some((*kind, *start as usize, *end as usize)),
            _ => None,
        })
        .skip(1)
        .take_while(|(kind, ..)| in_tag_name(*kind));
    let Some((_, from, first)) = name.next() else {
        return "";
    };
    &text[from..name.last().map_or(first, |(.., end)| end)]
}

/// Whether a token of `kind` closes one of the `n` outermost open brackets.
fn closes_below<S: TokenSource>(p: &Parser<S>, kind: K, n: usize) -> bool {
    p.closed_by(kind).is_some_and(|i| i < n)
}

/// Consumes tokens into one `ERROR` node while `go` says so of the current
/// token, up to the end of the file; returns whether it consumed any. Each
/// token is read as the grammar would read it there, so that the quote in
/// `<p>it's</p>` opens no string and the `>=` in `map<int>= 1` closes a type.
fn skip_while<S: TokenSource>(
    p: &mut Parser<S>,
    mut go: impl FnMut(&mut Parser<S>, K) -> bool,
) -> bool {
    let outer = p.context();
    let base = p.brackets.len();
    let mut node = None;
    loop {
        let k = p.current();
        if k == K::EOF || !go(p, k) {
            break;
        }
        if node.is_none() {
            node = Some(p.start());
        }
        p.bump();
        let in_type = outer == LexContext::Type && p.brackets.len() <= base;
        p.set_context(if in_type { outer } else { context_after(k) });
    }
    p.set_context(outer);
    match node {
        Some(m) => {
            m.complete(p, K::ERROR);
            true
        }
        None => false,
    }
}

/// The tokens that end an operand: a `<` after one is a comparison, and
/// anywhere else in an expression it begins markup (§3.9(6)).
const ENDS_OPERAND: TokenSet = TokenSet::new(&[
    K::LOWER,
    K::UPPER,
    K::UNDERSCORE,
    K::IT_KW,
    K::TRUE_KW,
    K::FALSE_KW,
    K::NULL_KW,
    K::INT,
    K::DECIMAL,
    K::FLOAT,
    K::DURATION,
    K::SIZE,
    K::STRING,
    K::RAW_STRING,
    K::SQL,
    K::SH,
    K::REGEX,
    K::CRON,
    K::STRING_END,
    K::R_PAREN,
    K::R_BRACK,
    K::R_BRACE,
    K::TAG_END,
    K::TAG_SELF_CLOSE,
    K::FRAGMENT_END,
]);

/// The context in which the token after one of kind `k` is read when no
/// grammar function reads it.
fn context_after(k: K) -> LexContext {
    if ENDS_OPERAND.contains(k) {
        LexContext::Code
    } else {
        LexContext::Operand
    }
}

/// What stands between the elements of a [`List`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sep {
    /// One `,`. A `NEWLINE` is none, not even before the closing token: in
    /// `{ }` and `.{ }`, whose lines end (§2.9), the last element has a `,`
    /// after it or the closing token on its line.
    Comma,
    /// One `isep` (§3.3): a `,` or a `NEWLINE`.
    Isep,
    /// `seps` (§3.2): any number of `NEWLINE` and `;`, which may also stand
    /// before the first element.
    Seps,
}

/// A list of elements with separators between them; see [`list`].
#[derive(Clone, Copy, Debug)]
pub struct List {
    /// What stands between two elements.
    pub sep: Sep,
    /// The token after the list; `EOF` for the items of a file.
    pub close: K,
    /// Whether there may be no element.
    pub empty: bool,
    /// Whether a separator may stand after the last element.
    pub trailing: bool,
}

impl List {
    /// What can stand after an element, for a message.
    fn after_element(self) -> String {
        let sep = match self.sep {
            Sep::Comma => "`,`",
            Sep::Isep => "`,`, a new line",
            Sep::Seps => "a new line, `;`",
        };
        match self.close {
            K::EOF => format!("{sep} or the end of the file"),
            close => format!("{sep} or {close}"),
        }
    }
}

/// Reads the elements of a list, each with `element`, up to the token after
/// the list, which it leaves (read it with [`close`]; the `>` of a list of
/// types with [`expect`]).
///
/// `element` keeps the laws of the module's documentation. It is also called
/// where an element must stand and none does, so it is what reports that.
/// What is left between an element and its separator is reported, unless the
/// element failed there, and skipped. The list always comes to an end,
/// whatever `element` does.
pub fn list<S: TokenSource>(
    p: &mut Parser<S>,
    list: List,
    mut element: impl FnMut(&mut Parser<S>) -> bool,
) {
    let mut stops = TokenSet::new(&[list.close]);
    if list.sep != Sep::Seps {
        stops = stops.with(K::COMMA);
    } else {
        separator(p, list.sep);
    }
    let mut needed = !list.empty;
    while !p.at_eof() && (needed || !p.at(list.close)) {
        if !element(p) {
            expected(p, "an element of the list");
        }
        while !separator(p, list.sep) {
            if p.at_eof() || p.at(list.close) {
                return;
            }
            expected(p, &list.after_element());
            if skip(p, stops) {
                continue;
            }
            // A separator of another kind stands for the right one. The
            // closing token of an outer bracket is left for that bracket;
            // around the items of a file there is none, so there it can
            // only be a bracket that was never closed.
            let other = matches!(p.current(), K::NEWLINE | K::SEMICOLON | K::COMMA);
            if !other && list.close != K::EOF {
                return;
            }
            bump_error(p);
            if other {
                break;
            }
        }
        needed = !list.trailing;
    }
}

/// Consumes a separator, if one stands here.
fn separator<S: TokenSource>(p: &mut Parser<S>, sep: Sep) -> bool {
    match sep {
        Sep::Comma => p.eat(K::COMMA),
        Sep::Isep => p.eat(K::COMMA) || p.eat(K::NEWLINE),
        Sep::Seps => {
            let mut any = false;
            while p.eat(K::NEWLINE) || p.eat(K::SEMICOLON) {
                any = true;
            }
            any
        }
    }
}

/// Runs `f` one level of nesting deeper. At the limit (§1.4) it reports that
/// instead, and skips the construct, up to a `,` at most. Its result is that
/// of a grammar function.
///
/// One construct beyond the limit is one report, however many elements of
/// it follow one another there: the next report comes after the nesting has
/// been below the limit again. The construct is skipped as an operand, so
/// that a `<` at its start opens markup, unless a type is being read.
///
/// Every recursion of the grammar passes through this function, so the depth
/// of the native stack is bounded; a chain that needs no recursion (`a ?? b
/// ?? c`, `- - a`, `else if`) may be a loop instead.
pub fn nested<S: TokenSource>(p: &mut Parser<S>, f: impl FnOnce(&mut Parser<S>) -> bool) -> bool {
    if p.depth() < p.config().max_depth {
        p.enter();
        let consumed = f(p);
        p.exit();
        p.depth_reported = false;
        return consumed;
    }
    let too_deep = "nesting is too deep";
    let outer = p.context();
    if outer != LexContext::Type {
        p.set_context(LexContext::Operand);
    }
    if !p.depth_reported {
        report(p, codes::PAR0002, too_deep);
        p.depth_reported = true;
    }
    let skipped = skip(p, TokenSet::new(&[K::COMMA]));
    if !skipped {
        // Law 2: where nothing is consumed an error stands.
        report(p, codes::PAR0002, too_deep);
    }
    p.set_context(outer);
    skipped
}
