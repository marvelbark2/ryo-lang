//! Building green trees by hand for the black-box cases.
//!
//! A [`Shape`] names the kinds of a tree and the text of each token; it is
//! resolved against a source text into an [`Elem`] tree, in which every token
//! carries its gap (the trivia before it) explicitly. The gap of an ordinary
//! token is the longest run of trivia before it (§2.1(4), §2.3); a `NEWLINE`
//! takes the first line terminator of that run (§2.9), a `DOC` the first
//! `///` comment in it (§2.3(2)), `EOF` the trivia left at the end, and a
//! token of markup text, string content or raw text takes no gap at all
//! ([`r`], [`rk`]). Resolution fails loudly when the shape and the text
//! disagree, so a fixture can never silently drop or invent a byte.
//!
//! The trivia scanner here is written from §2.1 and §2.3 and does not use
//! the crate's own `is_trivia`, so the cases check the crate against an
//! independent reading.

#![allow(dead_code)]

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::tree::{GreenBuilder, GreenTree, SyntaxNode};

/// A tree as written in a case: kinds, and the text of each token.
#[derive(Clone, Debug)]
pub enum Shape {
    /// A node and its children.
    Node(K, Vec<Shape>),
    /// A token. `text` is `None` for a kind with fixed text and for
    /// `NEWLINE`, `DOC` and `EOF`, whose text is found in the source.
    Tok {
        kind: K,
        text: Option<String>,
        gap: bool,
    },
}

/// A node.
pub fn n(kind: K, children: Vec<Shape>) -> Shape {
    assert!(kind.is_node(), "{kind:?} is not a node kind");
    Shape::Node(kind, children)
}

/// A token with fixed text, after trivia.
pub fn k(kind: K) -> Shape {
    assert!(
        kind.fixed_text().is_some(),
        "{kind:?} has no fixed text; use t()"
    );
    Shape::Tok {
        kind,
        text: None,
        gap: true,
    }
}

/// A token with the given text, after trivia.
pub fn t(kind: K, text: &str) -> Shape {
    Shape::Tok {
        kind,
        text: Some(text.to_owned()),
        gap: true,
    }
}

/// A token with the given text and no gap (markup text, string content,
/// raw text, and every token read in text mode).
pub fn r(kind: K, text: &str) -> Shape {
    Shape::Tok {
        kind,
        text: Some(text.to_owned()),
        gap: false,
    }
}

/// A token with fixed text and no gap.
pub fn rk(kind: K) -> Shape {
    assert!(kind.fixed_text().is_some(), "{kind:?} has no fixed text");
    Shape::Tok {
        kind,
        text: None,
        gap: false,
    }
}

/// A `NEWLINE`: the first line terminator after the trivia before it.
pub fn nl() -> Shape {
    Shape::Tok {
        kind: K::NEWLINE,
        text: None,
        gap: true,
    }
}

/// A `DOC`: the first `///` comment in the trivia before it.
pub fn doc() -> Shape {
    Shape::Tok {
        kind: K::DOC,
        text: None,
        gap: true,
    }
}

/// `EOF`: the trivia left at the end of the text.
pub fn eof() -> Shape {
    Shape::Tok {
        kind: K::EOF,
        text: None,
        gap: true,
    }
}

/// A resolved tree: every token with its gap and text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Elem {
    /// A node and its children.
    Node(K, Vec<Elem>),
    /// A token.
    Tok { kind: K, gap: String, text: String },
}

impl Elem {
    /// The text the tree stands for: every gap and token text in order.
    pub fn print(&self) -> String {
        let mut out = String::new();
        self.print_into(&mut out);
        out
    }

    fn print_into(&self, out: &mut String) {
        match self {
            Elem::Node(_, cs) => cs.iter().for_each(|c| c.print_into(out)),
            Elem::Tok { gap, text, .. } => {
                out.push_str(gap);
                out.push_str(text);
            }
        }
    }

    /// The number of elements (nodes and tokens).
    pub fn count(&self) -> usize {
        match self {
            Elem::Node(_, cs) => 1 + cs.iter().map(Elem::count).sum::<usize>(),
            Elem::Tok { .. } => 1,
        }
    }

    /// The elements in pre-order: kind, and for a token its gap and text.
    pub fn preorder(&self) -> Vec<(K, Option<(String, String)>)> {
        let mut out = Vec::new();
        self.preorder_into(&mut out);
        out
    }

    fn preorder_into(&self, out: &mut Vec<(K, Option<(String, String)>)>) {
        match self {
            Elem::Node(kind, cs) => {
                out.push((*kind, None));
                cs.iter().for_each(|c| c.preorder_into(out));
            }
            Elem::Tok { kind, gap, text } => out.push((*kind, Some((gap.clone(), text.clone())))),
        }
    }
}

/// The length of the run of trivia at the start of `s`, by §2.1(2) and (4)
/// and §2.3(1): spaces, tabs, `\n`, `\r\n`, and `//` comments up to the line
/// terminator. A lone `\r` is not trivia (§2.1(2)).
pub fn trivia_len(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    loop {
        match b.get(i) {
            Some(b' ' | b'\t' | b'\n') => i += 1,
            Some(b'\r') if b.get(i + 1) == Some(&b'\n') => i += 2,
            Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
            }
            _ => return i,
        }
    }
}

/// Whether `s` is all trivia.
pub fn is_all_trivia(s: &str) -> bool {
    trivia_len(s) == s.len()
}

/// The position and length of the first line terminator in the trivia at
/// the start of `s`, if the trivia holds one.
fn first_line_end(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    loop {
        match b.get(i) {
            Some(b' ' | b'\t') => i += 1,
            Some(b'\n') => return Some((i, 1)),
            Some(b'\r') if b.get(i + 1) == Some(&b'\n') => return Some((i, 2)),
            Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
            }
            _ => return None,
        }
    }
}

/// The position and length of the first `///` comment in the trivia at the
/// start of `s`.
fn first_doc(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let end = trivia_len(s);
    let mut i = 0;
    while i < end {
        match b[i] {
            b'/' => {
                let start = i;
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
                if s[start..].starts_with("///") {
                    return Some((start, i - start));
                }
            }
            _ => i += 1,
        }
    }
    None
}

/// Resolves `shape` against all of `src`.
///
/// # Panics
///
/// When the shape does not cover the text exactly.
pub fn resolve(src: &str, shape: &Shape) -> Elem {
    let mut pos = 0;
    let e = resolve_at(src, &mut pos, shape);
    assert_eq!(
        pos,
        src.len(),
        "the shape stops before the end of the text; left: {:?}",
        &src[pos..]
    );
    e
}

fn resolve_at(src: &str, pos: &mut usize, shape: &Shape) -> Elem {
    match shape {
        Shape::Node(kind, cs) => {
            Elem::Node(*kind, cs.iter().map(|c| resolve_at(src, pos, c)).collect())
        }
        Shape::Tok { kind, text, gap } => {
            let rest = &src[*pos..];
            let (gap_len, text_len) = match *kind {
                K::EOF => {
                    assert!(
                        is_all_trivia(rest),
                        "text before EOF is not trivia: {rest:?}"
                    );
                    (rest.len(), 0)
                }
                K::NEWLINE => first_line_end(rest).unwrap_or_else(|| {
                    panic!("no line terminator for NEWLINE at {:?}", head(rest))
                }),
                K::DOC => first_doc(rest)
                    .unwrap_or_else(|| panic!("no `///` comment for DOC at {:?}", head(rest))),
                _ => {
                    let want = match text {
                        Some(t) => t.as_str(),
                        None => kind.fixed_text().expect("fixed text"),
                    };
                    let g = if *gap { trivia_len(rest) } else { 0 };
                    assert!(
                        rest[g..].starts_with(want),
                        "expected {kind:?} {want:?} at {:?}",
                        head(&rest[g..])
                    );
                    (g, want.len())
                }
            };
            let e = Elem::Tok {
                kind: *kind,
                gap: rest[..gap_len].to_owned(),
                text: rest[gap_len..gap_len + text_len].to_owned(),
            };
            *pos += gap_len + text_len;
            e
        }
    }
}

fn head(s: &str) -> &str {
    let mut end = s.len().min(40);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Builds the green tree of `e`, reserving exactly its size when `reserve`.
pub fn build(e: &Elem, reserve: bool) -> GreenTree {
    let mut b = builder_for(e, reserve);
    feed(&mut b, e);
    b.finish()
}

/// A builder for `e`, with its exact size reserved when `reserve`.
pub fn builder_for(e: &Elem, reserve: bool) -> GreenBuilder {
    if reserve {
        GreenBuilder::with_capacity(e.print().len(), e.count())
    } else {
        GreenBuilder::new()
    }
}

/// Feeds the elements of `e` to a builder, in pre-order.
pub fn feed(b: &mut GreenBuilder, e: &Elem) {
    match e {
        Elem::Node(kind, cs) => {
            b.start_node(*kind);
            for c in cs {
                feed(b, c);
            }
            b.finish_node();
        }
        Elem::Tok { kind, gap, text } => b.token(*kind, gap, text),
    }
}

/// A source text and the shape of its tree, written by hand.
#[derive(Clone, Debug)]
pub struct Fixture {
    /// A short name, for messages.
    pub name: &'static str,
    /// The source text.
    pub src: String,
    /// The shape of the whole file: a `PROGRAM` node.
    pub shape: Shape,
}

impl Fixture {
    /// A fixture whose root is a `PROGRAM` holding `children` and then
    /// `EOF`.
    pub fn program(name: &'static str, src: &str, mut children: Vec<Shape>) -> Fixture {
        children.push(eof());
        Fixture {
            name,
            src: src.to_owned(),
            shape: n(K::PROGRAM, children),
        }
    }

    /// The resolved tree.
    pub fn elem(&self) -> Elem {
        resolve(&self.src, &self.shape)
    }

    /// The green tree.
    pub fn tree(&self) -> GreenTree {
        let tree = build(&self.elem(), true);
        assert_eq!(
            tree.text(),
            self.src,
            "{}: the tree's text is the source",
            self.name
        );
        tree
    }

    /// The root cursor.
    pub fn root(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.tree())
    }
}
