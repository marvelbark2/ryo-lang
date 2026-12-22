//! Whether two trees differ in no more than formatting may change (§29.2).
//!
//! Both trees are walked side by side by their events. Each side gives only
//! what must stay ([`Fact`]); white space, line ends and separators that the
//! grammar lets a line end or nothing stand for are read over, and only where
//! one must be between two entries is it remembered that there was one.
//! Nothing is allocated but the stacks of the open nodes and of the start tags
//! among them that keep white space, and the value of a run of markup text
//! whose lines differ.

use std::fmt;
use std::iter::Peekable;

use ryo_base::TextRange;

use super::shapes;
use crate::kinds::SyntaxKind as K;
use crate::lex::{TextSpace, keeps_space, text_value};
use crate::tree::{Preorder, SyntaxNode, WalkEvent};

/// The first place where two trees differ in more than formatting may change:
/// what [`same`] returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Difference {
    /// What differs.
    pub kind: DifferenceKind,
    /// The place in the first tree's text; empty where something is missing.
    pub first: TextRange,
    /// The place in the second tree's text.
    pub second: TextRange,
}

/// What differs between two trees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DifferenceKind {
    /// A node: its kind, or where it begins or ends.
    Node,
    /// A token: its kind, its text, or whether it is there.
    Token,
    /// A comment: its text, whether it is there, or between which tokens.
    Comment,
    /// Two entries that only one of the trees separates.
    Separator,
    /// The value (§2.10) of a run of text in markup, or how it is written but
    /// for its white space.
    Text,
    /// The white space between two tokens where it stays as written: in the
    /// holes of a string literal, and in what is in a `pre` or a `textarea`.
    Space,
}

impl fmt::Display for DifferenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            DifferenceKind::Node => "node",
            DifferenceKind::Token => "token",
            DifferenceKind::Comment => "comment",
            DifferenceKind::Separator => "separator",
            DifferenceKind::Text => "markup text",
            DifferenceKind::Space => "run of white space",
        })
    }
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a {} differs: at byte {} of the first text, at byte {} of the second",
            self.kind,
            self.first.start(),
            self.second.start()
        )
    }
}

impl std::error::Error for Difference {}

/// Something of a tree that formatting must not change.
#[derive(Clone, Copy, Debug)]
enum Fact {
    /// A node of this kind begins.
    Enter(K),
    /// A token.
    Token(K, TextRange),
    /// The innermost node ends.
    Leave,
    /// The tree ends.
    End,
}

/// One of the trees.
struct Side<'a> {
    text: &'a str,
    events: Peekable<Preorder<'a>>,
    /// The kinds of the open nodes.
    nodes: Vec<K>,
    /// How many nodes were open in the outermost literal with holes, `pre` or
    /// `textarea`, itself included, or 0; and whether what is before the last
    /// token is in one.
    keeps: usize,
    kept: bool,
    /// Whether the last token begins a tag, whose name comes next.
    named: bool,
    /// How many nodes were open in each `pre` or `textarea` whose start tag
    /// has not ended: what stands in its attributes is not in it.
    tags: Vec<usize>,
    /// Whether an entry can have ended here, and whether a separator came
    /// after it.
    entry: bool,
    separated: bool,
    /// Where the last fact is, and where the last token ended.
    at: TextRange,
    end: u32,
}

impl<'a> Side<'a> {
    fn new(root: &'a SyntaxNode) -> Side<'a> {
        let start = root.full_range().start();
        Side {
            text: root.tree().text(),
            events: root.preorder().peekable(),
            nodes: Vec::new(),
            keeps: 0,
            kept: false,
            named: false,
            tags: Vec::new(),
            entry: false,
            separated: false,
            at: TextRange::empty(start),
            end: start,
        }
    }

    fn slice(&self, range: TextRange) -> &'a str {
        &self.text[range.to_usize()]
    }

    /// The next fact, and whether a separator is between it and the entry
    /// before it.
    fn next(&mut self) -> (Fact, bool) {
        loop {
            let Some(event) = self.events.next() else {
                return (Fact::End, false);
            };
            match event {
                WalkEvent::Enter { kind, offset, .. } => {
                    self.nodes.push(kind);
                    self.at = TextRange::empty(offset);
                    self.entry = false;
                    return (Fact::Enter(kind), std::mem::take(&mut self.separated));
                }
                WalkEvent::Leave { end, .. } => {
                    if self.keeps == self.nodes.len() {
                        self.keeps = 0;
                    }
                    if self.tags.last() == Some(&self.nodes.len()) {
                        self.tags.pop();
                    }
                    self.nodes.pop();
                    self.at = TextRange::empty(end);
                    (self.entry, self.separated) = (true, false);
                    return (Fact::Leave, false);
                }
                WalkEvent::Token { kind, range, .. } => {
                    if self.reads_over(kind, range) {
                        continue;
                    }
                    let separated = std::mem::take(&mut self.separated) && !is_closer(kind);
                    self.entry = !is_opener(kind);
                    if self.named && kind == K::HTML_NAME && keeps_space(self.slice(range)) {
                        self.tags.push(self.nodes.len());
                    }
                    self.named = kind == K::TAG_START && self.keeps == 0;
                    self.kept = self.keeps != 0;
                    match kind {
                        K::STRING_START | K::SQL_START | K::SH_START if self.keeps == 0 => {
                            self.keeps = self.nodes.len();
                        }
                        K::STRING_END | K::END_TAG_START if self.keeps == self.nodes.len() => {
                            self.keeps = 0;
                        }
                        _ => {}
                    }
                    if kind == K::TAG_END && self.tags.last() == Some(&self.nodes.len()) {
                        self.keeps = self.nodes.len();
                        self.tags.pop();
                    }
                    self.at = range;
                    return (Fact::Token(kind, range), separated);
                }
            }
        }
    }

    /// Whether a token may be there or not. Remembers a separator.
    fn reads_over(&mut self, kind: K, range: TextRange) -> bool {
        let parent = self.nodes.last().copied().unwrap_or(K::PROGRAM);
        match kind {
            K::NEWLINE | K::SEMICOLON => {}
            K::COMMA if shapes::is_isep(parent) => {}
            K::COMMA => return shapes::may_end_with_comma(parent) && self.is_last(parent),
            // The value of a run of blanks with a line end.
            K::TEXT => {
                let text = self.slice(range);
                return self.keeps == 0
                    && text.trim_ascii().is_empty()
                    && text_value(text, TextSpace::Collapsed).is_empty();
            }
            _ => return false,
        }
        self.separated |= self.entry;
        true
    }

    /// Whether the token just read, a child of a node of kind `parent`, is
    /// the last of its list.
    fn is_last(&mut self, parent: K) -> bool {
        match self.events.peek() {
            Some(WalkEvent::Token { kind, .. }) => {
                // The names a `[ ]` binds end with none.
                is_closer(*kind) && (parent != K::BINDING || *kind == K::R_BRACE)
            }
            Some(WalkEvent::Leave { .. }) => true,
            _ => false,
        }
    }

    /// The next comment at or after `from` and before `to`, between which
    /// nothing else is but white space and separators.
    fn comment(&self, from: u32, to: u32) -> Option<TextRange> {
        let gap = &self.text.as_bytes()[from as usize..to as usize];
        let at = gap.iter().position(|b| *b == b'/')?;
        let len = gap[at..]
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
            .unwrap_or(gap.len() - at);
        Some(TextRange::at(from + at as u32, len as u32))
    }
}

/// A token after which no entry has ended.
fn is_opener(kind: K) -> bool {
    matches!(
        kind,
        K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE | K::FAT_ARROW
    )
}

/// A token that no entry begins with.
fn is_closer(kind: K) -> bool {
    matches!(kind, K::R_PAREN | K::R_BRACK | K::R_BRACE | K::EOF)
}

/// `text` without the blanks at its end.
fn trim(text: &str) -> &str {
    text.trim_end_matches([' ', '\t'])
}

/// Compares two trees and names the first difference that formatting must not
/// make.
///
/// Equal are trees of the same nodes and the same tokens with the same
/// comments between them, but for (§29.2)
///
/// - white space and line ends, the blanks at the end of a comment included;
/// - `;` and the `,` that a line end can stand for: that two entries are
///   separated counts, not by what;
/// - a `,` after the last entry of a list that may end with one;
/// - the lines of markup text, which is compared by its value (§2.10).
///
/// In a literal, in a `pre` and in a `textarea` nothing at all may differ, not
/// even the white space in the holes and the tags there: formatting leaves all
/// of it as it is written.
///
/// Whoever formats a file parses the result again and calls this with both
/// trees before the file is written. It takes linear time, and recurses at no
/// depth.
///
/// # Errors
///
/// The first difference, in the order of the texts.
pub fn same(first: &SyntaxNode, second: &SyntaxNode) -> Result<(), Difference> {
    let (mut a, mut b) = (Side::new(first), Side::new(second));
    loop {
        let (x, y) = (a.next(), b.next());
        let differ = |kind, first, second| {
            Err(Difference {
                kind,
                first,
                second,
            })
        };
        let kind = match (x.0, y.0) {
            (Fact::Token(k, at), Fact::Token(l, to)) => {
                // What is between the tokens comes before them.
                if let Some((first, second)) = comments(&a, at.start(), &b, to.start()) {
                    return differ(DifferenceKind::Comment, first, second);
                }
                let (from_a, from_b) = (a.end, b.end);
                (a.end, b.end) = (at.end(), to.end());
                if k != l {
                    Some(DifferenceKind::Token)
                } else if a.kept
                    && let first = TextRange::new(from_a, at.start())
                    && let second = TextRange::new(from_b, to.start())
                    && a.slice(first) != b.slice(second)
                {
                    return differ(DifferenceKind::Space, first, second);
                } else {
                    differ_in_text(k, a.slice(at), b.slice(to), a.keeps != 0)
                }
            }
            (Fact::Enter(k), Fact::Enter(l)) if k == l => None,
            (Fact::Leave, Fact::Leave) => None,
            (Fact::End, Fact::End) => return Ok(()),
            (Fact::Token(..), _) | (_, Fact::Token(..)) => Some(DifferenceKind::Token),
            _ => Some(DifferenceKind::Node),
        };
        if let Some(kind) = kind {
            return differ(kind, a.at, b.at);
        }
        if x.1 != y.1 {
            return differ(DifferenceKind::Separator, a.at, b.at);
        }
    }
}

/// The first two comments that differ between the last tokens of `a` and `b`
/// and the next ones, which begin at `to_a` and `to_b`.
fn comments(a: &Side<'_>, to_a: u32, b: &Side<'_>, to_b: u32) -> Option<(TextRange, TextRange)> {
    let (mut from_a, mut from_b) = (a.end, b.end);
    if from_a == to_a && from_b == to_b {
        return None;
    }
    loop {
        match (a.comment(from_a, to_a), b.comment(from_b, to_b)) {
            (None, None) => return None,
            (Some(x), Some(y)) if trim(a.slice(x)) == trim(b.slice(y)) => {
                (from_a, from_b) = (x.end(), y.end());
            }
            (x, y) => {
                return Some((
                    x.unwrap_or(TextRange::empty(to_a)),
                    y.unwrap_or(TextRange::empty(to_b)),
                ));
            }
        }
    }
}

/// How two tokens of `kind` with these texts differ; `keeps` if they are where
/// everything stays as it is written.
fn differ_in_text(kind: K, first: &str, second: &str, keeps: bool) -> Option<DifferenceKind> {
    if first == second {
        return None;
    }
    let (equal, difference) = match kind {
        K::DOC => (trim(first) == trim(second), DifferenceKind::Comment),
        K::TEXT => {
            // A brace may be written in two ways, and stays as it is.
            let words = |text| str::split_ascii_whitespace(text);
            let value = |text| text_value(text, TextSpace::Collapsed);
            let equal = !keeps && words(first).eq(words(second)) && value(first) == value(second);
            (equal, DifferenceKind::Text)
        }
        _ => (false, DifferenceKind::Token),
    };
    (!equal).then_some(difference)
}
