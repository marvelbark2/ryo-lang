//! What an editor can fold away: brackets, elements, comments and the list of
//! what is used.
//!
//! No rule says what folds, so all of it is an interim reading. The kinds of
//! folds are the three of [`folds`]. What is folded ends on the line before the
//! closing bracket, so that this stays to be seen.
//!
//! A broken text has brackets without their partner. A closing one belongs to
//! the last one of its kind that is open in the same node, and what was opened
//! in between has none. To find it, every open bracket knows the one of its
//! kind before it, so that a million of them cost a million steps.
//!
//! Rejected: *a fold for each node*, by its first and last line: a chain of a
//! thousand calls is a thousand nodes, all of which begin on one line.

use super::message::json;
use super::position::Lines;
use ryo_base::TextRange;
use ryo_syntax::ast::{AstNode, Declaration, Item};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{SyntaxNode, TriviaKind, WalkEvent, trivia_pieces};
use serde::Serialize;

/// Lines that can be folded away, counted from 0. The first stays to be seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fold {
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<Kind>,
}

/// What is folded, if it is something special.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
    Comment,
    Imports,
}

/// The answer to a client.
pub(crate) fn answer(root: &SyntaxNode, lines: &Lines<'_>) -> String {
    json(&folds(root, lines))
}

/// The folds of a file with this tree, by their first lines, one for each.
pub(crate) fn folds(root: &SyntaxNode, lines: &Lines<'_>) -> Vec<Fold> {
    let mut found = brackets(root, lines);
    found.extend(comments(root, lines));
    found.extend(uses(root, lines));
    found.retain(|fold| fold.end_line > fold.start_line);
    // Of those that begin on one line the longest is first, and stays.
    found.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(b.cmp(a)));
    found.dedup_by_key(|fold| fold.start_line);
    found
}

/// The pairs of brackets that fold, with what opens an element or a fragment
/// and what begins its end tag. A bracket has the place of its pair here.
fn pair(kind: SyntaxKind) -> Option<(usize, bool)> {
    Some(match kind {
        SyntaxKind::L_BRACE | SyntaxKind::DOT_L_BRACE => (0, true),
        SyntaxKind::R_BRACE => (0, false),
        SyntaxKind::L_PAREN => (1, true),
        SyntaxKind::R_PAREN => (1, false),
        SyntaxKind::L_BRACK => (2, true),
        SyntaxKind::R_BRACK => (2, false),
        SyntaxKind::TAG_START => (3, true),
        SyntaxKind::END_TAG_START => (3, false),
        SyntaxKind::FRAGMENT_START => (4, true),
        SyntaxKind::FRAGMENT_END => (4, false),
        _ => return None,
    })
}

/// A bracket that is not closed yet.
struct Open {
    pair: usize,
    /// How many nodes it is in.
    depth: usize,
    start: u32,
    /// The place in the stack of the one before it with the same pair.
    before: Option<usize>,
}

/// The open brackets, those of the innermost node last.
#[derive(Default)]
struct Stack {
    open: Vec<Open>,
    /// The place of the last one of each pair.
    last: [Option<usize>; 5],
}

impl Stack {
    fn push(&mut self, pair: usize, depth: usize, start: u32) {
        let before = self.last[pair].replace(self.open.len());
        self.open.push(Open {
            pair,
            depth,
            start,
            before,
        });
    }

    fn pop(&mut self) -> Option<Open> {
        let open = self.open.pop()?;
        self.last[open.pair] = open.before;
        Some(open)
    }

    /// Takes the last one of a pair away, and those that were opened after it.
    /// Gives where it is, if it is as many nodes deep as what closes it.
    fn close(&mut self, pair: usize, depth: usize) -> Option<u32> {
        let place = self.last[pair]?;
        if self.open[place].depth != depth {
            return None;
        }
        while self.open.len() > place + 1 {
            self.pop();
        }
        self.pop().map(|open| open.start)
    }

    /// Takes away what a node that ends has left open.
    fn leave(&mut self, depth: usize) {
        while self.open.last().is_some_and(|open| open.depth >= depth) {
            self.pop();
        }
    }
}

fn brackets(root: &SyntaxNode, lines: &Lines<'_>) -> Vec<Fold> {
    let mut found = Vec::new();
    let mut stack = Stack::default();
    let mut depth = 0;
    for step in root.preorder() {
        match step {
            WalkEvent::Enter { .. } => depth += 1,
            WalkEvent::Leave { .. } => {
                stack.leave(depth);
                depth -= 1;
            }
            WalkEvent::Token { kind, range, .. } => match pair(kind) {
                None => {}
                Some((pair, true)) => stack.push(pair, depth, range.start()),
                Some((pair, false)) => {
                    let Some(start) = stack.close(pair, depth) else {
                        continue;
                    };
                    let (first, closing) = (lines.line(start), lines.line(range.start()));
                    if closing > first + 1 {
                        found.push(Fold {
                            start_line: first,
                            end_line: closing - 1,
                            kind: None,
                        });
                    }
                }
            },
        }
    }
    found
}

/// The comments that have a line of their own, as runs of lines.
fn comments(root: &SyntaxNode, lines: &Lines<'_>) -> Vec<Fold> {
    let text = root.tree().text();
    let mut runs: Vec<Fold> = Vec::new();
    let mut add = |comment: TextRange| {
        let before = lines.start_of_line(comment.start())..comment.start();
        let before = &text[before.start as usize..before.end as usize];
        if !before.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
            return;
        }
        // A comment goes on to the end of its line.
        let line = lines.line(comment.start());
        match runs.last_mut() {
            Some(run) if run.end_line + 1 == line => run.end_line = line,
            _ => runs.push(Fold {
                start_line: line,
                end_line: line,
                kind: Some(Kind::Comment),
            }),
        }
    };
    for step in root.preorder() {
        if let WalkEvent::Token {
            kind, gap, range, ..
        } = step
        {
            for piece in trivia_pieces(&text[gap.to_usize()], gap.start()) {
                if matches!(piece.kind, TriviaKind::Comment | TriviaKind::DocComment) {
                    add(piece.range);
                }
            }
            if kind == SyntaxKind::DOC {
                add(range);
            }
        }
    }
    runs
}

/// The runs of `use` declarations. Text that is no declaration does not end
/// one, nor does a `pub` that stands alone. A declaration that the parser knows
/// and refuses does: that is an item too, and has something in it.
fn uses(root: &SyntaxNode, lines: &Lines<'_>) -> Vec<Fold> {
    let mut runs = Vec::new();
    let mut run: Option<(usize, TextRange)> = None;
    let mut end = |run: &mut Option<(usize, TextRange)>| {
        if let Some((2.., range)) = run.take() {
            runs.push(Fold {
                start_line: lines.line(range.start()),
                end_line: lines.line(range.end()),
                kind: Some(Kind::Imports),
            });
        }
    };
    for item in root.children().filter_map(Item::cast) {
        match item.declaration() {
            Some(Declaration::UseDecl(one)) => {
                let range = one.syntax().text_range();
                run = Some(match run {
                    None => (1, range),
                    Some((many, all)) => (many + 1, TextRange::new(all.start(), range.end())),
                });
            }
            None if item.syntax().children().next().is_none() => {}
            _ => end(&mut run),
        }
    }
    end(&mut run);
    runs
}

#[cfg(test)]
mod tests {
    use super::super::sample::{PROGRAM, Parsed, damaged};
    use super::{Fold, Kind, answer, folds};
    use proptest::prelude::*;
    use ryo_syntax::kinds::SyntaxKind as K;
    use ryo_syntax::tree::{GreenBuilder, SyntaxElement, SyntaxNode, SyntaxToken};

    /// The folds of a text: first and last line, `c` for comments and `i` for
    /// imports.
    fn of(text: &str) -> Vec<String> {
        let parsed = Parsed::new(text);
        let one = |fold: &Fold| {
            let kind = match fold.kind {
                None => "",
                Some(Kind::Comment) => " c",
                Some(Kind::Imports) => " i",
            };
            format!("{}-{}{kind}", fold.start_line, fold.end_line)
        };
        folds(&parsed.root, &parsed.lines())
            .iter()
            .map(one)
            .collect()
    }

    #[test]
    fn a_program_folds_where_its_brackets_are() {
        let expected = [
            "0-1 c", "2-8 i", "3-5", "14-15 c", "16-20", "23-25", "28-34", "37-49", "41-42",
            "44-48", "45-46", "51-59", "52-58", "53-56", "54-55", "63-69", "66-68", "72-73",
            "75-76", "78-79",
        ];
        assert_eq!(of(PROGRAM), expected);
    }

    #[test]
    fn a_bracket_folds_up_to_the_line_before_its_partner() {
        assert_eq!(of("fn a() {\n  1\n}\n"), ["0-1"]);
        assert_eq!(of("fn a() {\n  1\n\n}\n"), ["0-2"]);
        // One line is left then, which is nothing to fold.
        assert!(of("fn a() {\n}\n").is_empty());
        assert!(of("fn a() { 1 }\n").is_empty());
        assert_eq!(of("fn a(\n  b: int,\n) {}\n"), ["0-1"]);
        assert_eq!(of("let a = [\n  1,\n  2,\n]\n"), ["0-2"]);
        assert_eq!(of("use a.{\n  b,\n}\n"), ["0-1"]);
        assert_eq!(of("fn a() { b(\n  1,\n) }\n"), ["0-1"]);
        // A hole in a string, and one in markup.
        assert_eq!(of("fn a() { \"{b(\n  1,\n)}\" }\n"), ["0-1"]);
        assert_eq!(of("fn A() { <a>{\n  1\n}</a> }\n"), ["0-1"]);
    }

    #[test]
    fn an_element_folds_up_to_the_line_before_its_end_tag() {
        assert_eq!(of("let a = <a>\n  b\n</a>\n"), ["0-1"]);
        assert_eq!(of("let a = <a\n  b>\n</a>\n"), ["0-1"]);
        assert_eq!(of("let a = <>\n  b\n</>\n"), ["0-1"]);
        assert_eq!(of("let a = <a>\n<b>\n\n</b></a>\n"), ["0-2", "1-2"]);
        assert!(of("let a = <a>\n</a>\n").is_empty());
        assert!(of("let a = <a\n\n\n/>\n").is_empty());
    }

    #[test]
    fn of_the_folds_that_begin_on_a_line_the_longest_stays() {
        assert_eq!(
            of("fn a(\n  b: int,\n) { c(\n 1,\n); d(\n  1,\n 2, 3)\n}\n"),
            ["0-1", "2-6", "4-5"]
        );
        assert_eq!(of("let a = [[\n 1,\n], [\n 2,\n]]\n"), ["0-3", "2-3"]);
        assert_eq!(of("use a.{\n b\n}\nuse c\n"), ["0-3 i"]);
    }

    #[test]
    fn comments_fold_if_they_have_their_lines_for_themselves() {
        assert_eq!(of("// a\n// b\n"), ["0-1 c"]);
        assert_eq!(of("// a\n\t // b\n  /// c\nlet d = 1\n"), ["0-2 c"]);
        assert_eq!(of("/// a\n/// b\n/// c\nlet d = 1\n"), ["0-2 c"]);
        assert!(of("// a\n\n// b\n").is_empty());
        assert!(of("// a\nlet b = 1\n// c\n").is_empty());
        assert!(of("let a = 1 // b\n// c\nlet d = 1 // e\n").is_empty());
        assert_eq!(of("let a = 1 // b\n// c\n// d"), ["1-2 c"]);
        assert_eq!(of("// a\r\n// b\r\n\r\n// c\r\n// d"), ["0-1 c", "3-4 c"]);
        // This is a text in markup, not a comment.
        assert_eq!(of("fn A() { <a>\n// b\n// c\n</a> }\n"), ["0-2"]);
        // For the editor a line ends at a lone CR.
        assert_eq!(of("// a\r// b\n"), Vec::<String>::new());
        assert_eq!(of("let a = 1\r// b\n// c\n"), ["1-2 c"]);
    }

    #[test]
    fn uses_fold_from_the_first_to_the_last() {
        assert_eq!(of("use a\nuse b\n"), ["0-1 i"]);
        assert_eq!(
            of("use a\n\n// c\nuse b.{ c }\n\nuse d.{\n  e }"),
            ["0-6 i"]
        );
        assert!(of("use a\n").is_empty());
        assert!(of("use a; use b\n").is_empty());
        assert_eq!(
            of("use a\nuse b\nlet c = 1\nuse d\nuse e\n"),
            ["0-1 i", "3-4 i"]
        );
        assert!(of("use a\nlet c = 1\nuse b\n").is_empty());
        for text in ["cached fn a() {}", "pub cached type A = int"] {
            assert!(of(&format!("use a\n{text}\nuse b\n")).is_empty(), "{text}");
        }
        // What is no declaration does not come between them.
        for text in ["nonsense", "pub"] {
            let folds = of(&format!("use a\n{text}\nuse b\n"));
            assert_eq!(folds, ["0-2 i"], "{text}");
        }
    }

    #[test]
    fn a_text_with_errors_folds_as_far_as_its_brackets_go() {
        assert_eq!(
            of("fn a() {\n  let = \n}\nfn b( {\n  1\n}\n"),
            ["0-1", "3-4"]
        );
        assert_eq!(of("fn a() {\n  [\n  1\n}\nfn b() {\n"), ["0-2"]);
    }

    #[test]
    fn only_three_members_are_sent() {
        let parsed = Parsed::new("// a\n// b\nuse a\nuse b\nfn c() {\n 1\n}\n");
        assert_eq!(
            answer(&parsed.root, &parsed.lines()),
            r#"[{"startLine":0,"endLine":1,"kind":"comment"},{"startLine":2,"endLine":3,"kind":"imports"},{"startLine":4,"endLine":5}]"#
        );
        let parsed = Parsed::new("");
        assert_eq!(answer(&parsed.root, &parsed.lines()), "[]");
    }

    #[test]
    fn a_tree_of_nothing_but_open_brackets_takes_one_step_for_each() {
        // The parser would wrap them into nodes. All in one is the worst there
        // is: every closing one looks for a partner among all of them.
        const MANY: usize = 200_000;
        let mut tree = GreenBuilder::new();
        tree.start_node(K::ERROR);
        for _ in 0..MANY {
            tree.token(K::L_BRACK, "", "[");
            tree.token(K::L_PAREN, "\n", "(");
        }
        for _ in 0..MANY {
            tree.token(K::R_BRACE, "", "}");
            tree.token(K::R_PAREN, "\n", ")");
        }
        tree.finish_node();
        let root = SyntaxNode::new_root(tree.finish());
        let text = root.tree().text().to_owned();
        let mut sources = ryo_base::SourceDb::new();
        let file = sources.add("a.ryo", text).unwrap();
        let lines = super::Lines::new(sources.file(file), true, ryo_base::Encoding::Utf8);
        // The two in the middle are on lines that follow each other.
        assert_eq!(folds(&root, &lines).len(), MANY - 1);
    }

    /// The folds by a model that goes to every node, and looks for the partner
    /// of each closing bracket from the end.
    fn modelled(parsed: &Parsed) -> Vec<(u32, u32, Option<Kind>)> {
        let text = parsed.text();
        // The line of a place, counted from the beginning.
        let line = |at: u32| {
            let before = text[..at as usize].replace("\r\n", " \n");
            let ends = before.matches(['\n', '\r']).count() as u32;
            // Between the two characters of one end nothing has ended yet.
            let inside = before.ends_with('\r') && text[at as usize..].starts_with('\n');
            ends - u32::from(inside)
        };
        let mut found = Vec::new();
        let nodes = std::iter::once(parsed.root.clone()).chain(parsed.root.descendants());
        for node in nodes {
            let mut open: Vec<SyntaxToken> = Vec::new();
            let children = node.children_with_tokens();
            for token in children.filter_map(SyntaxElement::into_token) {
                let partners: &[K] = match token.kind() {
                    K::R_BRACE => &[K::L_BRACE, K::DOT_L_BRACE],
                    K::R_PAREN => &[K::L_PAREN],
                    K::R_BRACK => &[K::L_BRACK],
                    K::END_TAG_START => &[K::TAG_START],
                    K::FRAGMENT_END => &[K::FRAGMENT_START],
                    _ => {
                        open.push(token);
                        continue;
                    }
                };
                let partner = open.iter().rposition(|one| partners.contains(&one.kind()));
                if let Some(partner) = partner {
                    let first = line(open[partner].text_range().start());
                    let last = line(token.text_range().start());
                    found.push((first, last.saturating_sub(1), None));
                    open.truncate(partner);
                }
            }
        }
        let mut start = 0;
        let mut comments: Vec<u32> = Vec::new();
        for (number, one) in text.replace("\r\n", " \n").split(['\n', '\r']).enumerate() {
            let blanks = one.len() - one.trim_start_matches([' ', '\t']).len();
            let at = (start + blanks) as u32;
            if one[blanks..].starts_with("//") {
                let token = parsed.root.token_at_offset(at);
                let within = |token: &SyntaxToken| {
                    let range = token.text_range();
                    range.start() <= at && at < range.end() && token.kind() != K::DOC
                };
                if !token.as_ref().is_some_and(within) {
                    comments.push(number as u32);
                }
            }
            start += one.len() + 1;
        }
        for run in comments.chunk_by(|a, b| a + 1 == *b) {
            found.push((run[0], run[run.len() - 1], Some(Kind::Comment)));
        }
        // An item without a node in it is a word that declares nothing.
        let items = parsed.root.children().filter(|one| one.kind() == K::ITEM);
        let items: Vec<Option<SyntaxNode>> = items
            .filter(|one| one.children().next().is_some())
            .map(|one| one.child_of_kind(K::USE_DECL))
            .collect();
        for run in items.split(Option::is_none).filter(|run| run.len() > 1) {
            let [Some(first), .., Some(last)] = run else {
                continue;
            };
            let (first, last) = (first.text_range().start(), last.text_range().end());
            found.push((line(first), line(last), Some(Kind::Imports)));
        }
        found.retain(|(first, last, _)| last > first);
        let mut firsts: Vec<u32> = found.iter().map(|one| one.0).collect();
        firsts.sort_unstable();
        firsts.dedup();
        let longest = |first: &u32| {
            let beginning = found.iter().filter(|one| one.0 == *first);
            *beginning.max_by_key(|one| (one.1, one.2)).unwrap()
        };
        firsts.iter().map(longest).collect()
    }

    fn compare(text: &str) {
        let parsed = Parsed::new(text);
        let found = folds(&parsed.root, &parsed.lines());
        let found: Vec<_> = found
            .iter()
            .map(|one| (one.start_line, one.end_line, one.kind))
            .collect();
        assert_eq!(found, modelled(&parsed), "{text}");
    }

    #[test]
    fn the_program_folds_as_the_model_does() {
        compare(PROGRAM);
        compare(&PROGRAM.replace('\n', "\r\n"));
        compare(&PROGRAM.replace('\n', "\r"));
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2 * ProptestConfig::default().cases,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_damaged_program_folds_as_the_model_does(text in damaged()) {
            compare(&text);
        }
    }
}
