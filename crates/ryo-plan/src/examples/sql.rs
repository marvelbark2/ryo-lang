//! A notation for the texts of statements, since in Rust they come apart into
//! more pieces than anybody wants to read.
//!
//! It is that of the text form without its escapes: `$1` is the first
//! parameter, `{a0}` alias 0, and `{%0 where}` the clause `where` of the query
//! that is operand 0. What is none of these stays as it is.

use crate::statement::{Clause, Fragment, Piece, When};

const CLAUSES: [(&str, Clause); 9] = [
    ("select", Clause::Select),
    ("from", Clause::From),
    ("where", Clause::Where),
    ("past", Clause::Past),
    ("order", Clause::Order),
    ("limit", Clause::Limit),
    ("offset", Clause::Offset),
    ("needs", Clause::Needs),
    ("unlimited", Clause::Unlimited),
];

/// What stands at the beginning of `text` if it is not plain text, and what
/// comes after it.
fn piece(text: &str) -> Option<(Piece, &str)> {
    if let Some(after) = text.strip_prefix('$') {
        let end = after.find(|c: char| !c.is_ascii_digit());
        let (number, rest) = after.split_at(end.unwrap_or(after.len()));
        let number: u32 = number.parse().ok()?;
        return Some((Piece::Parameter(number.checked_sub(1)?), rest));
    }
    let (hole, rest) = text.strip_prefix('{')?.split_once('}')?;
    if let Some(number) = hole.strip_prefix('a') {
        return Some((Piece::Alias(number.parse().ok()?), rest));
    }
    let (operand, clause) = hole.strip_prefix('%')?.split_once(' ')?;
    let (_, clause) = CLAUSES.iter().find(|(name, _)| *name == clause)?;
    let splice = Piece::Splice {
        operand: operand.parse().ok()?,
        clause: *clause,
    };
    Some((splice, rest))
}

/// The pieces of a text in this notation.
pub(super) fn pieces(text: &str) -> Box<[Piece]> {
    let mut all = Vec::new();
    let (mut from, mut at) = (0, 0);
    while let Some(c) = text[at..].chars().next() {
        match piece(&text[at..]) {
            Some((p, rest)) => {
                if from < at {
                    all.push(Piece::from(&text[from..at]));
                }
                all.push(p);
                at = text.len() - rest.len();
                from = at;
            }
            None => at += c.len_utf8(),
        }
    }
    if from < at {
        all.push(Piece::from(&text[from..]));
    }
    all.into()
}

pub(super) fn always(text: &str) -> Fragment {
    Fragment::always(pieces(text))
}

pub(super) fn enforced(text: &str) -> Fragment {
    Fragment::new(When::Enforced, pieces(text))
}

pub(super) fn past(text: &str) -> Fragment {
    Fragment::new(When::Past, pieces(text))
}

/// A fragment for when this operand is true.
pub(super) fn given(operand: u32, text: &str) -> Fragment {
    Fragment::new(When::If { operand, is: true }, pieces(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_comes_apart_at_its_holes() {
        let all = pieces("{a0}.id = $12 and {%3 needs}");
        let needs = Piece::Splice {
            operand: 3,
            clause: Clause::Needs,
        };
        let expected = [
            Piece::Alias(0),
            ".id = ".into(),
            Piece::Parameter(11),
            " and ".into(),
            needs,
        ];
        assert_eq!(*all, expected);
    }

    #[test]
    fn what_is_no_hole_is_text() {
        for text in ["", "$", "$0", "{", "{b}", "{%1}", "{%1 having}", "'é$'"] {
            let all: Vec<Piece> = Vec::from(pieces(text));
            let expected: Vec<Piece> = [text]
                .into_iter()
                .filter(|t| !t.is_empty())
                .map(Piece::from)
                .collect();
            assert_eq!(all, expected, "{text}");
        }
    }
}
