//! Markup that is generated with its tree, each of its end tags forgotten or
//! wrong in turn, and arbitrary text. Everything generated is the same in
//! every run; nothing is persisted on failure.

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::is_void_element;
use ryo_syntax::token::LexContext;
use ryo_syntax::tree::{SyntaxElement, SyntaxNode};

use crate::common::check::{assert_trees, errors, parse_as, rules as rules_of};
use crate::common::shape_of;
use crate::{MARKUP, parse, rules};

/// A sequence of numbers that look random, the same in every run.
struct Dice(u64);

impl Dice {
    /// A number below `n`.
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as usize % n
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.roll(from.len())]
    }
}

/// What a part of a document is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The end tag of an element, or of a fragment.
    End { fragment: bool },
    /// Anything else, whole.
    Other,
}

/// A document in parts, between any two of which a child can stand, and its
/// shape.
#[derive(Default)]
struct Document {
    parts: Vec<(Part, String)>,
    shape: String,
}

impl Document {
    fn text(&self) -> String {
        self.parts.iter().map(|(_, text)| text.as_str()).collect()
    }

    fn add(&mut self, part: Part, text: impl Into<String>, shape: &str) {
        self.parts.push((part, text.into()));
        self.shape.push_str(shape);
        self.shape.push(' ');
    }

    /// The index and kind of each end tag.
    fn ends(&self) -> impl Iterator<Item = (usize, bool)> + '_ {
        let parts = self.parts.iter().enumerate();
        parts.filter_map(|(i, (part, _))| match part {
            Part::End { fragment } => Some((i, *fragment)),
            Part::Other => None,
        })
    }
}

const NAMES: [(&str, &str); 6] = [
    ("p", "HTML_NAME"),
    ("div", "HTML_NAME"),
    ("svgIcon", "HTML_NAME"),
    ("Card", "UPPER"),
    ("ui.Card", "TAG_NAME[LOWER DOT UPPER]"),
    ("a.b.C", "TAG_NAME[LOWER DOT LOWER DOT UPPER]"),
];

const ATTRIBUTES: [(&str, &str); 6] = [
    ("", ""),
    ("", ""),
    (" a", "ATTR_NAME "),
    (" a.b = \"it's\"", "ATTRIBUTE[ATTR_NAME EQ STRING] "),
    ("\n@c='<p>'", "ATTRIBUTE[ATTR_NAME EQ RAW_STRING] "),
    (
        " d={e}",
        "ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE LOWER R_BRACE]] ",
    ),
];

const TEXTS: [&str; 5] = ["it's", " ", "\n  if } a \\{ > b\n", "&lt; \"é\"", "// 世界"];

/// Adds an element or a fragment to `doc`, with at most `levels` inside.
fn grow(doc: &mut Document, dice: &mut Dice, levels: usize) {
    let (attribute, attribute_shape) = ATTRIBUTES[dice.roll(ATTRIBUTES.len())];
    let leaf = levels == 0 || dice.roll(5) == 0;
    match if leaf { dice.roll(3) } else { 3 + dice.roll(6) } {
        0 => doc.add(
            Part::Other,
            format!("<{}{attribute}>", dice.pick(&["br", "hr", "input"])),
            &format!("ELEMENT[TAG_START HTML_NAME {attribute_shape}TAG_END]"),
        ),
        1 => {
            let (name, shape) = NAMES[dice.roll(NAMES.len())];
            doc.add(
                Part::Other,
                format!("<{name}{attribute}/>"),
                &format!("ELEMENT[TAG_START {shape} {attribute_shape}TAG_SELF_CLOSE]"),
            );
        }
        2 => {
            let name = dice.pick(&["script", "style"]);
            doc.add(
                Part::Other,
                format!("<{name}{attribute}>a < b {{ \"it's\" }}</{name}>"),
                &format!(
                    "ELEMENT[TAG_START HTML_NAME {attribute_shape}TAG_END RAW_TEXT \
                     END_TAG_START HTML_NAME TAG_END]"
                ),
            );
        }
        3 | 4 => {
            doc.add(Part::Other, "<>", "FRAGMENT[FRAGMENT_START");
            children(doc, dice, levels - 1);
            doc.add(Part::End { fragment: true }, "</>", "FRAGMENT_END]");
        }
        _ => {
            let (name, shape) = NAMES[dice.roll(NAMES.len())];
            let start = format!("<{name}{attribute}>");
            let start_shape = format!("ELEMENT[TAG_START {shape} {attribute_shape}TAG_END");
            doc.add(Part::Other, start, &start_shape);
            children(doc, dice, levels - 1);
            let end = format!(
                "<{}{name}{}>",
                dice.pick(&["/", "/", "/ "]),
                dice.pick(&["", "\n"])
            );
            let end_shape = format!("END_TAG_START {shape} TAG_END]");
            doc.add(Part::End { fragment: false }, end, &end_shape);
        }
    }
}

fn children(doc: &mut Document, dice: &mut Dice, levels: usize) {
    let mut after_text = false;
    for _ in 0..dice.roll(6) {
        match dice.roll(6) {
            // Two texts would be one.
            0 | 1 if !after_text => {
                doc.add(Part::Other, dice.pick(&TEXTS), "TEXT");
                after_text = true;
                continue;
            }
            2 => doc.add(Part::Other, "<!-- </p> { -->", "COMMENT"),
            3 => doc.add(Part::Other, "{a}", "HOLE[L_BRACE LOWER R_BRACE]"),
            _ => grow(doc, dice, levels),
        }
        after_text = false;
    }
}

fn documents(n: usize) -> impl Iterator<Item = Document> {
    let mut dice = Dice(0x9E37_79B9_7F4A_7C15);
    (0..n).map(move |i| {
        let mut doc = Document::default();
        grow(&mut doc, &mut dice, i % 6);
        doc
    })
}

#[test]
fn generated_markup_has_the_tree_it_was_generated_with() {
    rules(&[
        "G-markup",
        "G-element",
        "G-fragment",
        "G-content",
        "G-child",
    ]);
    let documents: Vec<_> = documents(600).map(|d| (d.text(), d.shape)).collect();
    assert!(documents.iter().any(|(text, _)| text.len() > 500));
    let table: Vec<_> = documents
        .iter()
        .map(|(text, shape)| (MARKUP, &**text, &**shape))
        .collect();
    assert_trees(&table);
}

/// An end tag with a name that no open element has is one report, and
/// everything around it is as before.
#[test]
fn a_wrong_end_tag_is_one_report_wherever_it_stands() {
    rules(&["R-3.7-2", "G-fragment"]);
    for mut doc in documents(300) {
        let ends: Vec<_> = doc.ends().collect();
        for (i, fragment) in ends {
            let right = std::mem::replace(&mut doc.parts[i].1, "</x-y>".to_owned());
            let text = doc.text();
            let error = if fragment {
                ("G-program", "</".to_owned())
            } else {
                ("R-3.7-2", "x-y".to_owned())
            };
            assert_eq!(errors(&parse(&text)), [error], "{text}");
            doc.parts[i].1 = right;
        }
    }
}

/// The end tag of a void element is one report, between any two children.
#[test]
fn the_end_tag_of_a_void_element_is_one_report_wherever_it_stands() {
    rules(&["R-2.10-P8"]);
    for mut doc in documents(300) {
        for i in 1..doc.parts.len() {
            doc.parts.insert(i, (Part::Other, "</wbr>".to_owned()));
            let text = doc.text();
            let found = errors(&parse(&text));
            assert_eq!(found, [("R-2.10-P8", "wbr".to_owned())], "{text}");
            doc.parts.remove(i);
        }
    }
}

/// An end tag that is forgotten breaks one rule, whatever stands around it
/// and after it.
#[test]
fn a_forgotten_end_tag_breaks_one_rule_wherever_it_belongs() {
    rules(&["R-3.7-1", "R-3.7-2", "G-fragment"]);
    let mut seen = std::collections::BTreeSet::new();
    for doc in documents(300) {
        for (i, _) in doc.ends() {
            let mut parts = doc.parts.clone();
            parts.remove(i);
            let text: String = parts.into_iter().map(|(_, text)| text).collect();
            let found = rules_of(&parse(&text));
            assert_eq!(found.len(), 1, "{found:?} in {text}");
            seen.extend(found);
        }
    }
    assert_eq!(Vec::from_iter(seen), ["G-program", "R-3.7-1", "R-3.7-2"]);
}

#[test]
fn every_beginning_of_a_document_is_rejected_and_kept() {
    rules(&["G-markup"]);
    for doc in documents(60) {
        let text = doc.text();
        for (end, _) in text.char_indices().take(400) {
            let parse = parse(&text[..end]);
            assert_ne!(errors(&parse), [], "{}", &text[..end]);
            assert_eq!(parse.syntax().full_text(), &text[..end]);
        }
    }
}

// ── Arbitrary text ──────────────────────────────────────────────────────────

const PIECES: [&str; 40] = [
    "<",
    ">",
    "/",
    "</",
    "/>",
    "<>",
    "</>",
    "</ ",
    "<p>",
    "</p>",
    "<p",
    "</p",
    "<b>",
    "</b>",
    "b",
    "<br>",
    "</br>",
    "</br/>",
    "<br/>",
    "<ui.Card>",
    "</ui.Card>",
    "<ui.",
    "Card",
    ".",
    "ui",
    "=",
    " a=",
    "\"",
    "'",
    "\"x\"",
    "'y'",
    " ",
    "\n",
    "<!--",
    "-->",
    "it's",
    "é",
    "^",
    "<script>",
    "</script>",
];

/// Asserts that every element of a tree without errors is one of §3.7.
fn check_elements(node: &SyntaxNode, text: &str) -> Result<(), TestCaseError> {
    let children: Vec<_> = node.children_with_tokens().collect();
    prop_assert!(node.kind() != K::ERROR, "{}", text);
    let name = |open: K| {
        let at = children.iter().rposition(|c| c.kind() == open)?;
        Some(&text[children.get(at + 1)?.text_range().to_usize()])
    };
    let last = children.last().map(SyntaxElement::kind);
    if node.kind() == K::ELEMENT {
        let start = name(K::TAG_START);
        prop_assert!(start.is_some());
        match name(K::END_TAG_START) {
            Some(end) => {
                prop_assert_eq!(start, Some(end), "{}", text);
                prop_assert!(!is_void_element(end), "{}", text);
                prop_assert_eq!(last, Some(K::TAG_END));
            }
            None if last == Some(K::TAG_END) => {
                prop_assert!(start.is_some_and(is_void_element), "{}", text);
            }
            None => prop_assert_eq!(last, Some(K::TAG_SELF_CLOSE), "{}", text),
        }
    } else if node.kind() == K::FRAGMENT {
        prop_assert_eq!(last, Some(K::FRAGMENT_END), "{}", text);
    }
    for child in children {
        match child {
            SyntaxElement::Node(child) => check_elements(&child, text)?,
            SyntaxElement::Token(token) => prop_assert!(token.kind() != K::ERROR_TOKEN),
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4_000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Any text ends, is kept, and leaves the context and the depth alone;
    /// what is accepted is markup, and no place has two reports.
    #[test]
    fn arbitrary_text(pieces in vec(select(&PIECES[..]), 0..30), root in select(vec!["", "<p>", "<>"])) {
        let text = format!("{root}{}", pieces.concat());
        let mut begins = false;
        let parse = parse_as(&text, |p| {
            begins = MARKUP(p);
            assert_eq!((p.context(), p.depth()), (LexContext::Code, 0));
            begins
        });
        let tree = parse.syntax();
        prop_assert_eq!(tree.full_text(), &*text);
        if errors(&parse).is_empty() {
            prop_assert!(begins, "{}", text);
            check_elements(&tree, &text)?;
        }
        // What the lexer reports twice at one place is its own.
        for d in &parse.diagnostics {
            let here = parse.diagnostics.iter().filter(|e| e.span().start() == d.span().start());
            let own = !d.code().id().starts_with("LEX");
            prop_assert!(!own || here.count() == 1, "{} {}", text, shape_of(&tree));
        }
    }
}
