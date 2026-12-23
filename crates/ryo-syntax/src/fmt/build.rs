//! The first half of the formatter: reads the tree and writes a [`Doc`] of
//! each item, which [`super::print`] prints before the next is read.
//!
//! The tree is walked once, by its events. What is between two tokens is
//! collected ([`Trivia`]) and dealt with when the second one comes: only then
//! is it known whether it begins an entry, closes a pair, follows a separator
//! that is needed or none at all.

use ryo_base::TextRange;

use super::doc::{Doc, Flat, Markup, NONE, Op, Returns, Shape, To};
use super::print::Printer;
use super::shapes::{self, Sep};
use crate::kinds::SyntaxKind as K;
use crate::lex::{is_void_element, keeps_space};
use crate::parse::{Before, Bracket, ends_statement};
use crate::token::LexContext;
use crate::tree::{SyntaxNode, TriviaKind, WalkEvent, trivia_pieces};

/// A node that is open.
#[derive(Clone, Copy, Debug)]
struct Node {
    kind: K,
    /// The group its operators or suffixes break, or a tag's; [`NONE`] for
    /// the others.
    group: u32,
    /// Whether the group ends with it.
    owns: bool,
    /// Whether a child was seen.
    begun: bool,
}

/// Where in a pair the walk is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum At {
    /// After what opens it.
    Start,
    /// In the parameters of a block.
    Params,
    /// In an entry, or after one.
    Entry,
}

/// A bracket pair that is open. The first, whose group is [`NONE`], is the
/// file.
#[derive(Clone, Copy, Debug)]
struct Pair {
    group: u32,
    shape: Shape,
    sep: Sep,
    /// How many nodes are open in it, that of the pair included.
    depth: usize,
    arms: bool,
    at: At,
    /// Whether the parameters of a block were read.
    params: bool,
    /// Whether it could be a block or a record by where it stands.
    either: bool,
    /// Whether it is that, and all it holds so far is one name.
    bare: bool,
    /// Whether nothing but brackets and braces of code is open around it: no
    /// operators, no element, and no call that may stay closed around it. Once
    /// it is known to be broken all of them are, and what was read of them
    /// depends on nothing that comes.
    settles: bool,
    /// Whether what opens it was printed.
    printed: bool,
}

/// An element or a fragment that is open.
#[derive(Clone, Copy, Debug)]
struct Element {
    /// How many nodes are open in it, itself included.
    depth: usize,
    markup: Markup,
    /// Whether its start tag has ended, and its content begun.
    content: bool,
    /// Whether its end tag has begun.
    ending: bool,
    void: bool,
    keeps: bool,
    /// Whether no child was seen yet.
    empty: bool,
}

/// A comment between two tokens.
#[derive(Clone, Copy, Debug)]
struct Comment {
    range: TextRange,
    /// Whether it begins its line. One before the first token does, whatever
    /// this says.
    own: bool,
    /// Whether a blank line is before it.
    blank: bool,
    doc: bool,
}

/// The line ends since the last comment, or the last token that is kept.
#[derive(Clone, Copy, Debug, Default)]
struct Lines {
    count: u32,
    /// How many of them are after the last separator.
    run: u32,
    /// Whether two of them are a blank line: nothing stands between them. A
    /// line that holds a separator is none, though that may be dropped.
    blank: bool,
}

impl Lines {
    fn end(&mut self) {
        self.count += 1;
        self.run += 1;
        self.blank |= self.run > 1;
    }
}

/// What was read since the last token that is kept.
#[derive(Debug, Default)]
struct Trivia {
    comments: Vec<Comment>,
    lines: Lines,
    /// Whether a separator was among it.
    sep: bool,
    /// Whether a line end was before the first separator.
    ended: bool,
    /// How many of the comments are before the first `,`.
    comma: usize,
}

/// What stands between two tokens of one entry.
#[derive(Clone, Copy, Debug)]
enum Between {
    /// Nothing or a space, always on one line.
    Tight,
    Space,
    /// A place where a group can break.
    Break(u32, Flat),
}

/// The line ends that a run of white space in markup holds.
#[derive(Clone, Copy, Debug)]
struct Ends {
    count: u32,
    /// Whether the run holds words too: then all are kept.
    text: bool,
}

/// A part of the source that is kept as it is.
#[derive(Clone, Copy, Debug)]
enum Verbatim {
    /// A literal with holes, whose node was entered when so many were open.
    Literal(usize),
    /// The same, once its first token has come: it begins there.
    LiteralFrom(usize, u32),
    /// The content of an element that keeps its white space, up to the end
    /// tag that comes when so many nodes are open; it begins there.
    Content(usize, u32),
}

/// The return type of a function that is being read, with the `->` before it.
#[derive(Clone, Copy, Debug)]
struct ReturnType {
    /// The parentheses of the parameters.
    params: u32,
    /// How many nodes are open around it.
    depth: usize,
    returns: Returns,
}

pub(super) struct Builder<'a> {
    text: &'a str,
    doc: Doc,
    printer: Printer,
    nodes: Vec<Node>,
    pairs: Vec<Pair>,
    elements: Vec<Element>,
    trivia: Trivia,
    /// Groups that begin with the next token.
    waiting: Vec<u32>,
    /// The last token that was kept, and whether nothing may follow it at
    /// once.
    before: K,
    tight: bool,
    angle: bool,
    /// Whether it closed a call or a projection.
    called: bool,
    /// The pair it closed, and the outermost operators that ended after it.
    closed: u32,
    ended: u32,
    /// The operators it is one of, if a line can end after it.
    operator: u32,
    result: Option<ReturnType>,
    /// The line ends at the end of the last text.
    ends: Option<Ends>,
    /// Where the token that is read begins.
    at: u32,
    verbatim: Option<Verbatim>,
}

/// Formats the tree of `root`, whose text is `text`. `Err` is the range of the
/// first error in it.
pub(super) fn run(root: &SyntaxNode) -> Result<String, TextRange> {
    let mut b = Builder::new(root.tree().text());
    b.printer.out.reserve(root.full_range().len() as usize);
    for event in root.preorder() {
        match event {
            WalkEvent::Enter { id, kind, offset } => {
                if kind == K::ERROR {
                    let range = root.tree().node_range(id);
                    return Err(range.unwrap_or(TextRange::empty(offset)));
                }
                b.enter(kind);
            }
            WalkEvent::Token {
                kind, gap, range, ..
            } => {
                if kind == K::ERROR_TOKEN {
                    return Err(range);
                }
                b.token(kind, gap, range);
            }
            WalkEvent::Leave { end, .. } => b.leave(end),
        }
    }
    Ok(b.finish())
}

impl<'a> Builder<'a> {
    fn new(text: &'a str) -> Builder<'a> {
        Builder {
            text,
            doc: Doc::default(),
            printer: Printer::default(),
            nodes: Vec::new(),
            pairs: vec![Pair {
                group: NONE,
                shape: Shape::Brace,
                sep: Sep::Seps,
                depth: 0,
                arms: false,
                at: At::Start,
                params: false,
                either: false,
                bare: false,
                settles: true,
                printed: true,
            }],
            elements: Vec::new(),
            trivia: Trivia::default(),
            waiting: Vec::new(),
            before: K::EOF,
            tight: true,
            angle: false,
            called: false,
            closed: NONE,
            ended: NONE,
            operator: NONE,
            result: None,
            ends: None,
            at: 0,
            verbatim: None,
        }
    }

    /// Prints what was read. The groups that have not begun stay in the
    /// document, which then waits for them.
    fn flush(&mut self) {
        if self.waiting.is_empty() {
            self.doc.measure_rests();
            self.printer.print(&self.doc, self.text);
            self.doc.clear();
        }
    }

    /// Whether the pair `g`, the innermost, and all that is around it is known
    /// to be broken. That its author broke it says nothing of a bracket around
    /// it.
    fn is_broken(&self, g: u32) -> bool {
        let around = self.pairs.len().checked_sub(2).map(|i| &self.pairs[i]);
        self.doc.is_broken(g)
            || self.doc.group(g).must && around.is_none_or(|around| around.printed)
    }

    /// Prints what was read before an entry of the pair `g`, the innermost,
    /// which is known to be broken: so a long body needs no more memory than a
    /// short one.
    fn settle(&mut self, g: u32) {
        for pair in self.pairs.iter_mut().rev().take_while(|p| !p.printed) {
            pair.printed = true;
            let group = self.doc.group_mut(pair.group);
            (group.must, group.sure) = (true, true);
        }
        self.doc.measure_rests();
        self.printer.print(&self.doc, self.text);
        // The groups that wait for the next token are the last.
        let next = self.waiting.first().copied();
        let next = next.unwrap_or(self.doc.groups.len() as u32);
        let less = self.doc.forget(g, next);
        for g in &mut self.waiting {
            *g -= less;
        }
        let depth = self.pair().depth;
        for node in &mut self.nodes[depth..] {
            if node.group != NONE {
                node.group -= less;
            }
        }
    }

    fn finish(mut self) -> String {
        self.waiting.clear();
        self.flush();
        if !self.printer.out.is_empty() {
            self.printer.out.push('\n');
        }
        self.printer.out
    }

    fn pair(&mut self) -> &mut Pair {
        let last = self.pairs.len() - 1;
        &mut self.pairs[last]
    }

    fn enter(&mut self, kind: K) {
        let mut node = Node {
            kind,
            group: NONE,
            owns: false,
            begun: false,
        };
        let parent = self.nodes.last_mut();
        let first = parent.as_ref().is_none_or(|p| !p.begun);
        let above = parent.map(|p| {
            p.begun = true;
            (p.kind, p.group)
        });
        if self.verbatim.is_none() {
            match kind {
                K::POSTFIX | K::PROJ_ENTRY | K::REQUIRE_STMT | K::INVARIANT => {
                    node = self.operators(node, above.filter(|_| first && kind == K::POSTFIX));
                }
                _ if shapes::has_operators(kind) => node = self.operators(node, above),
                K::ELEMENT | K::FRAGMENT => {
                    node.group = self.doc.new_group(Shape::Tag);
                    self.waiting.push(node.group);
                }
                K::BLOCK_PARAMS => {
                    let pair = self.pair();
                    (pair.at, pair.params) = (At::Params, true);
                }
                K::TEMPLATE => self.verbatim = Some(Verbatim::Literal(self.nodes.len())),
                _ => {}
            }
        }
        self.nodes.push(node);
    }

    /// Gives `node` the group it breaks with: that of the node `above` it if
    /// that is of the same kind, else its own. A chain has none directly in the
    /// braces of arms, where a `.` that begins a line begins an arm (§2.9(3)).
    fn operators(&mut self, mut node: Node, above: Option<(K, u32)>) -> Node {
        if self.pair().arms && matches!(node.kind, K::POSTFIX | K::PROJ_ENTRY) {
            return node;
        }
        match above {
            Some((kind, group)) if kind == node.kind => node.group = group,
            _ => {
                node.group = self.doc.new_group(Shape::Operators);
                node.owns = true;
                self.waiting.push(node.group);
            }
        }
        node
    }

    fn leave(&mut self, end: u32) {
        let Some(node) = self.nodes.pop() else { return };
        match self.verbatim {
            Some(Verbatim::LiteralFrom(depth, from)) => {
                if depth == self.nodes.len() {
                    self.verbatim = None;
                    self.put(K::STRING_END, node.kind, TextRange::new(from, end));
                }
                return;
            }
            Some(Verbatim::Literal(_) | Verbatim::Content(..)) => return,
            None => {}
        }
        if node.owns {
            if self.waiting.last() == Some(&node.group) {
                // The node holds no token.
                self.waiting.pop();
            } else {
                self.doc.close(node.group);
                if self.doc.group(node.group).breaks {
                    self.ended = node.group;
                }
            }
        }
        // The first node that a function has after its `->` is the type. If the
        // function ends before one does, it has none.
        if let Some(result) = self.result.take_if(|r| r.depth >= self.nodes.len())
            && result.depth == self.nodes.len()
        {
            self.doc.end_returns(result.params, result.returns);
        }
        if matches!(node.kind, K::ELEMENT | K::FRAGMENT)
            && self
                .elements
                .last()
                .is_some_and(|e| e.depth > self.nodes.len())
            && let Some(element) = self.elements.pop()
        {
            if element.content {
                self.doc.step(Op::Out);
            }
            self.doc.end_markup(element.markup);
        }
    }

    fn token(&mut self, kind: K, gap: TextRange, range: TextRange) {
        let parent = match self.nodes.last_mut() {
            Some(node) => {
                node.begun = true;
                node.kind
            }
            None => K::PROGRAM,
        };
        self.at = range.start();
        match self.verbatim {
            Some(Verbatim::LiteralFrom(..)) => return,
            Some(Verbatim::Literal(depth)) => {
                self.gap(gap);
                self.separate(kind, parent);
                self.verbatim = Some(Verbatim::LiteralFrom(depth, range.start()));
                return;
            }
            Some(Verbatim::Content(depth, from)) => {
                if kind != K::END_TAG_START || depth != self.nodes.len() {
                    return;
                }
                self.verbatim = None;
                if from < range.start() {
                    let kept = TextRange::new(from, range.start());
                    self.doc.step(Op::Apart);
                    self.doc.text(from, &self.text[kept.to_usize()]);
                }
            }
            None => self.gap(gap),
        }
        match kind {
            K::NEWLINE => {
                self.trivia.lines.end();
                self.trivia.sep = true;
            }
            K::SEMICOLON => {
                if !self.trivia.sep {
                    self.trivia.ended = self.trivia.lines.count > 0;
                }
                self.trivia.sep = true;
                self.trivia.lines.run = 0;
            }
            K::COMMA if shapes::separates(parent) => self.comma(),
            K::EOF => self.eof(),
            K::TEXT => self.markup_text(range),
            K::RAW_TEXT => {
                self.doc.step(Op::Apart);
                self.put(kind, parent, range);
            }
            K::COMMENT => {
                self.child(false);
                self.doc.step(Op::Apart);
                self.put(kind, parent, range);
            }
            K::TAG_START | K::FRAGMENT_START => self.start_tag(kind, parent, range),
            K::HTML_NAME => self.tag_name(range),
            K::ATTR_NAME => {
                if let Some(tag) = self.tag() {
                    self.doc.soft(tag, To::Inner, Flat::Space, 0, false);
                }
                self.put(kind, parent, range);
            }
            K::TAG_END | K::TAG_SELF_CLOSE => self.end_of_tag(kind, parent, range),
            K::END_TAG_START | K::FRAGMENT_END => {
                self.child(true);
                if let Some(element) = self.elements.last_mut() {
                    element.ending = true;
                }
                self.put(kind, parent, range);
            }
            _ => self.code(kind, parent, range),
        }
    }

    /// Reads the trivia before a token.
    fn gap(&mut self, gap: TextRange) {
        let text = &self.text[gap.to_usize()];
        if text.is_empty() || text == " " {
            return;
        }
        for piece in trivia_pieces(text, gap.start()) {
            match piece.kind {
                TriviaKind::Whitespace => {}
                TriviaKind::LineEnd => self.trivia.lines.end(),
                TriviaKind::Comment | TriviaKind::DocComment => {
                    self.trivia.comments.push(Comment {
                        range: self.trim(piece.range),
                        own: self.trivia.lines.count > 0,
                        blank: self.trivia.lines.blank,
                        doc: piece.kind == TriviaKind::DocComment,
                    });
                    self.trivia.lines = Lines::default();
                }
            }
        }
    }

    /// `range` without the blanks at its end.
    fn trim(&self, range: TextRange) -> TextRange {
        let text = self.text[range.to_usize()].trim_end_matches([' ', '\t']);
        TextRange::at(range.start(), text.len() as u32)
    }

    /// Whether nothing was printed yet.
    fn is_first(&self) -> bool {
        self.pairs.len() == 1 && self.pairs[0].at == At::Start
    }

    /// Reads a `,` between entries. Where an entry must be followed by one, it
    /// is printed, so what follows it counts from there.
    fn comma(&mut self) {
        if !self.trivia.sep {
            self.trivia.comma = self.trivia.comments.len();
        }
        self.trivia.sep = true;
        self.trivia.lines.run = 0;
        if matches!(self.pair().sep, Sep::Comma { .. }) {
            self.trivia.lines = Lines::default();
        }
    }

    /// A token of code.
    fn code(&mut self, kind: K, parent: K, range: TextRange) {
        let closes = match kind {
            K::R_PAREN | K::R_BRACK | K::R_BRACE => self.pairs.len() > 1,
            _ => false,
        };
        if closes {
            return self.close(kind, parent, range);
        }
        // A type of one token is no node, and has no bracket to break.
        self.result.take_if(|r| r.depth == self.nodes.len());
        let is_function = matches!(parent, K::FN_DECL | K::CLIENT_FN);
        if kind == K::THIN_ARROW && is_function && self.closed != NONE {
            // The last token closed the parameters.
            self.result = Some(ReturnType {
                params: self.closed,
                depth: self.nodes.len(),
                returns: self.doc.begin_returns(),
            });
        }
        if kind == K::L_BRACE && parent == K::HOLE && self.is_child() {
            self.child(false);
        } else {
            self.separate(kind, parent);
        }
        let pair = shapes::opens(kind, parent);
        let group = pair.map(|p| self.doc.open(p.shape));
        let range = if kind == K::DOC {
            self.trim(range)
        } else {
            range
        };
        self.put(kind, parent, range);
        if let (Some(pair), Some(group)) = (pair, group) {
            self.doc.opened(group);
            let around = *self.pair();
            let settles = pair.shape != Shape::Hole
                && around.settles
                && (around.printed || around.shape != Shape::Bracket { call: true })
                && self.doc.depth() == self.pairs.len();
            self.pairs.push(Pair {
                group,
                shape: pair.shape,
                sep: pair.sep,
                depth: self.nodes.len(),
                arms: shapes::holds_arms(parent),
                at: At::Start,
                params: false,
                either: shapes::is_block_or_record(parent, self.owner()),
                bare: false,
                settles,
                printed: false,
            });
        } else if kind == K::FAT_ARROW && parent == K::TRAILING_BLOCK {
            let pair = self.pair();
            pair.at = At::Start;
            let group = pair.group;
            if group != NONE {
                self.doc.opened(group);
            }
        } else if kind == K::COLON && parent == K::MAP_LIT && self.pair().at == At::Start {
            // What opens the empty map is `[:`.
            let group = self.pair().group;
            self.doc.opened(group);
        }
    }

    /// Adds the text of a token that is kept.
    fn put(&mut self, kind: K, parent: K, range: TextRange) {
        self.doc.text(range.start(), &self.text[range.to_usize()]);
        self.trivia.lines = Lines::default();
        self.before = kind;
        self.tight = shapes::is_tight_after(kind, parent);
        self.angle = shapes::is_angle(kind, parent);
        self.called = false;
        (self.closed, self.ended) = (NONE, NONE);
        self.operator = match self.nodes.last() {
            Some(node) if shapes::breaks_after(kind, parent) => node.group,
            _ => NONE,
        };
    }

    /// The token that closes the innermost pair.
    fn close(&mut self, kind: K, parent: K, range: TextRange) {
        let pair = *self.pair();
        let trivia = std::mem::take(&mut self.trivia);
        let g = pair.group;
        // Directly after a first name a line end or a `;` makes a block, a `,`
        // or the `}` a record (§3.9(1)(f)). So the line end of a broken record
        // needs the `,` before it, and a block on one line its `;`.
        let last = match pair.sep {
            Sep::Comma { last: true } => b',',
            Sep::Isep if pair.bare => b',',
            _ => 0,
        };
        if pair.at == At::Entry {
            if pair.shape == Shape::Hole && trivia.comments.is_empty() {
                // Its author's line end stays, and one after what opens it asks
                // for one here.
                if trivia.lines.count > 0 || self.doc.group(g).must {
                    self.line(g, To::Outer, false);
                }
            } else if trivia.comments.is_empty() {
                let flat = match pair.sep {
                    Sep::Seps if pair.bare => Flat::SemicolonSpace,
                    _ if pair.shape == Shape::Brace => Flat::Space,
                    _ => Flat::Nothing,
                };
                self.doc.soft(g, To::Outer, flat, last, false);
            } else {
                self.doc.mark(last);
                self.comments(
                    &trivia.comments,
                    g,
                    To::Inner,
                    pair.shape == Shape::Brace,
                    false,
                );
                self.line(g, To::Outer, false);
            }
        } else if !trivia.comments.is_empty() {
            self.comments(
                &trivia.comments,
                g,
                To::Inner,
                pair.shape == Shape::Brace,
                true,
            );
            if pair.either && trivia.sep {
                self.line(g, To::Inner, false);
                self.doc.mark(b';');
            }
            self.line(g, To::Outer, false);
        } else if pair.either && trivia.sep {
            // So may empty braces without the `;` in them.
            self.doc.step(Op::Space);
            self.doc.mark(b';');
            self.doc.step(Op::Space);
            self.doc.now.pos += 2;
        } else if pair.params && self.doc.group(g).split.is_some() {
            // A comment among its parameters breaks the pair.
            self.line(g, To::Outer, false);
        } else if pair.params {
            self.doc.space(self.at, self.text);
        }
        self.pairs.pop();
        // A comment after the last entry stands on a line of the pair's own,
        // which so cannot stay closed around that entry.
        let (tail, tail_ops) = if trivia.comments.is_empty() {
            (self.closed, self.ended)
        } else {
            (NONE, NONE)
        };
        self.reuse(trivia);
        self.put(kind, parent, range);
        let group = self.doc.group_mut(g);
        (group.tail, group.tail_ops) = (tail, tail_ops);
        self.doc.close(g);
        self.closed = g;
        self.called = matches!(parent, K::CALL_ARGS | K::TRAILING_BLOCK | K::PROJECTION);
    }

    /// Keeps the memory of `trivia` for what is read next.
    fn reuse(&mut self, mut trivia: Trivia) {
        trivia.comments.clear();
        self.trivia = Trivia {
            comments: trivia.comments,
            ..Trivia::default()
        };
    }

    /// Adds a line end that is there whatever fits, directly in the group
    /// `g`.
    fn line(&mut self, g: u32, to: To, blank: bool) {
        self.doc.line(g, to, blank);
        if g != NONE {
            self.doc.group_mut(g).breaks = true;
        }
    }

    /// Adds `comments`, each on a line of its own beginning where `to` says
    /// but one that stands after code. `blanks` keeps the blank lines before
    /// them, but not after an opening bracket (`opened`).
    fn comments(&mut self, comments: &[Comment], g: u32, to: To, blanks: bool, opened: bool) {
        let pair = *self.pair();
        if pair.shape == Shape::Hole && opened {
            // A line ends after what opens it, so one does before its closer.
            self.doc.group_mut(pair.group).must = true;
        }
        let mut opened = opened;
        for (i, comment) in comments.iter().enumerate() {
            let own = comment.own || i > 0;
            if own {
                self.doc.line(g, to, comment.blank && blanks && !opened);
                opened = false;
            }
            let text = &self.text[comment.range.to_usize()];
            self.doc.comment(comment.range.start(), text, own);
            if !own && opened {
                // It is on the line of the opening token, so it counts there.
                self.doc.opened(g);
            }
        }
    }

    /// Adds what stands between the last token and one of `kind`, a child of
    /// a node of kind `parent`, and begins the groups that begin with it.
    fn separate(&mut self, kind: K, parent: K) {
        let trivia = std::mem::take(&mut self.trivia);
        let pair = *self.pair();
        if pair.group == NONE && (pair.at == At::Start || trivia.sep) {
            self.item(&trivia, kind);
        } else if pair.at == At::Start {
            if kind == K::COLON && parent == K::MAP_LIT {
                // The empty map holds no entry.
                self.pair().sep = Sep::None;
                if trivia.comments.is_empty() {
                    return self.reuse(trivia);
                }
            }
            // Without the `;` before it, a function of one parameter would be
            // read as the parameters of the block, and what it gives.
            let lambda = trivia.sep
                && matches!(kind, K::LOWER | K::UNDERSCORE)
                && parent == K::LAMBDA
                && self.owner() == K::TRAILING_BLOCK
                && !pair.params;
            let bare = pair.either && kind == K::LOWER && self.nodes.len() == pair.depth;
            let open = self.pair();
            (open.at, open.bare) = (At::Entry, bare);
            self.first_entry(&trivia, pair);
            if lambda {
                self.doc.mark(b';');
                self.doc.step(Op::Space);
                self.doc.now.pos += 1;
            }
        } else if trivia.sep && pair.at == At::Entry {
            self.next_entry(&trivia, pair, kind);
            if pair.settles && self.is_broken(pair.group) {
                self.settle(pair.group);
            }
        } else {
            self.inside(&trivia, kind, parent);
        }
        self.reuse(trivia);
        for g in self.waiting.drain(..) {
            self.doc.begin(g);
        }
    }

    /// Before the first entry of a pair.
    fn first_entry(&mut self, trivia: &Trivia, pair: Pair) {
        let g = pair.group;
        if !trivia.comments.is_empty() {
            let opened = !trivia.comments.iter().any(|c| c.own);
            let blanks = pair.shape == Shape::Brace;
            self.comments(&trivia.comments, g, To::Inner, blanks, true);
            self.line(g, To::Inner, trivia.lines.blank && blanks && !opened);
            return;
        }
        let broken = if trivia.sep {
            trivia.ended
        } else {
            trivia.lines.count > 0
        };
        match pair.shape {
            // Its author's line ends are never undone.
            Shape::Hole if broken => {
                self.doc.group_mut(g).must = true;
                self.line(g, To::Inner, false);
            }
            Shape::Brace => {
                self.doc.group_mut(g).must |= broken;
                self.doc.soft(g, To::Inner, Flat::Space, 0, false);
            }
            Shape::Hole => {}
            _ => self.doc.soft(g, To::Inner, Flat::Nothing, 0, false),
        }
    }

    /// Between two entries of a pair, before a token of `kind`.
    fn next_entry(&mut self, trivia: &Trivia, pair: Pair, kind: K) {
        let g = pair.group;
        let comments = &trivia.comments[..];
        self.pair().bare = false;
        match pair.sep {
            Sep::Comma { .. } => {
                if comments.is_empty() {
                    return self.doc.soft(g, To::Inner, Flat::CommaSpace, b',', false);
                }
                // The `,` stays among the comments where it was.
                let (before, after) = comments.split_at(trivia.comma);
                self.comments(before, g, To::Inner, false, false);
                if !before.is_empty() {
                    self.line(g, To::Inner, false);
                }
                self.doc.mark(b',');
                self.comments(after, g, To::Inner, false, false);
                self.line(g, To::Inner, false);
            }
            Sep::Isep | Sep::None if comments.is_empty() => {
                let mark = if pair.bare {
                    b','
                } else {
                    self.separator(pair, kind, b',')
                };
                let blank = trivia.lines.blank;
                self.doc.soft(g, To::Inner, Flat::CommaSpace, mark, blank);
            }
            Sep::Isep | Sep::None | Sep::Seps => {
                let c = if pair.sep == Sep::Seps { b';' } else { b',' };
                let mark = if pair.bare && c == b',' {
                    c
                } else {
                    self.separator(pair, kind, c)
                };
                self.doc.mark(mark);
                self.comments(comments, g, To::Inner, true, false);
                self.line(g, To::Inner, trivia.lines.blank);
            }
        }
    }

    /// The separator to print before a line end between two entries: `c` if a
    /// token of `kind` would continue the line (§2.9), or the last token
    /// leaves it unfinished, else none.
    fn separator(&self, pair: Pair, kind: K, c: u8) -> u8 {
        let innermost = match (pair.group, pair.arms) {
            (NONE, _) => None,
            (_, true) => Some(Bracket::ArmsBrace),
            (_, false) => Some(Bracket::Brace),
        };
        let before = Before {
            kind: self.before,
            context: if self.angle {
                LexContext::Type
            } else {
                LexContext::Code
            },
        };
        if ends_statement(innermost, before, kind) {
            0
        } else {
            c
        }
    }

    /// Before an item, which begins with a token of `kind`, or the end of the
    /// file (`EOF`). What is before it is printed.
    fn item(&mut self, trivia: &Trivia, kind: K) {
        let first = self.is_first();
        self.pair().at = At::Entry;
        let mut comments = &trivia.comments[..];
        if !first {
            if kind != K::EOF {
                self.doc.mark(self.separator(self.pairs[0], kind, b';'));
            }
            if let Some((comment, others)) = comments.split_first()
                && !comment.own
            {
                self.comments(&[*comment], NONE, To::Top, false, false);
                comments = others;
            }
        }
        self.flush();
        let mut opened = first;
        for comment in comments {
            if !opened {
                self.doc.line(NONE, To::Top, comment.blank);
            }
            opened = false;
            let text = &self.text[comment.range.to_usize()];
            self.doc.comment(comment.range.start(), text, true);
        }
        if kind == K::EOF || opened {
            return;
        }
        // A `///` that belonged to no item (§2.3) must not come to stand
        // directly before one, as it would where a `;` between them goes.
        let stray = comments.last().is_some_and(|c| c.doc);
        self.doc.line(NONE, To::Top, trivia.lines.blank || stray);
    }

    fn eof(&mut self) {
        let trivia = std::mem::take(&mut self.trivia);
        self.waiting.clear();
        self.item(&trivia, K::EOF);
    }

    /// Between two tokens of an entry, the second of `kind`, a child of a
    /// node of kind `parent`.
    fn inside(&mut self, trivia: &Trivia, kind: K, parent: K) {
        let between = self.between(kind, parent);
        if trivia.comments.is_empty() && self.before != K::DOC {
            match between {
                Between::Tight => {}
                Between::Space => self.doc.space(self.at, self.text),
                Between::Break(g, _) if self.doc.group(g).must => {
                    self.line(g, To::Operand, false);
                }
                Between::Break(g, flat) => self.doc.soft(g, To::Operand, flat, 0, false),
            }
            return;
        }
        let to = match between {
            Between::Break(..) => To::Operand,
            _ if self.before == K::DOC => To::Same,
            _ if shapes::stands_out(kind, parent, self.owner(), self.before) => To::Same,
            _ => To::Rest,
        };
        let g = match between {
            Between::Break(g, _) => {
                // Where a comment ends the line, they are broken, and so at
                // each of their places.
                self.doc.group_mut(g).must = true;
                g
            }
            _ => NONE,
        };
        self.comments(&trivia.comments, g, to, false, false);
        self.line(g, to, false);
    }

    /// The kind of the node that the innermost one is a child of.
    fn owner(&self) -> K {
        let n = self.nodes.len();
        n.checked_sub(2).map_or(K::PROGRAM, |i| self.nodes[i].kind)
    }

    fn between(&self, kind: K, parent: K) -> Between {
        let apart = shapes::would_join(self.before, kind);
        let tight = !apart && (self.tight || shapes::is_tight_before(kind, parent));
        let flat = if tight { Flat::Nothing } else { Flat::Space };
        if self.operator != NONE {
            return Between::Break(self.operator, flat);
        }
        let own = self.nodes.last().map_or(NONE, |n| n.group);
        if shapes::breaks_before(kind, parent) && own != NONE {
            return Between::Break(own, flat);
        }
        if self.called && shapes::is_suffix(kind, parent) {
            let chain = if parent == K::PROJECTION {
                let n = self.nodes.len();
                n.checked_sub(2).map_or(NONE, |i| self.nodes[i].group)
            } else {
                own
            };
            if chain != NONE {
                return Between::Break(chain, flat);
            }
        }
        if tight {
            Between::Tight
        } else {
            Between::Space
        }
    }

    /// The start tag that is open.
    fn tag(&self) -> Option<u32> {
        let element = self.elements.last()?;
        let node = self.nodes.get(element.depth - 1)?;
        (!element.content && !element.ending).then_some(node.group)
    }

    /// Whether the node whose first token this is stands in the content of an
    /// element.
    fn is_child(&self) -> bool {
        matches!(self.owner(), K::ELEMENT | K::FRAGMENT)
            && self.elements.last().is_some_and(|e| e.content)
    }

    /// Between two children of an element, or before its end tag (`end`).
    fn child(&mut self, end: bool) {
        let empty = self.elements.last().is_none_or(|e| e.empty);
        if let Some(ends) = self.ends.take() {
            let count = match ends.count {
                n if ends.text => n,
                _ if end || empty => 1,
                n => n.min(2),
            };
            let from = self.elements.last().filter(|_| end);
            self.doc.ends(count, from.map(|e| e.markup));
        }
        if let Some(element) = self.elements.last_mut() {
            element.empty = false;
        }
        for g in self.waiting.drain(..) {
            self.doc.begin(g);
        }
    }

    fn start_tag(&mut self, kind: K, parent: K, range: TextRange) {
        if self.is_child() {
            self.child(false);
        } else {
            self.separate(kind, parent);
        }
        self.elements.push(Element {
            depth: self.nodes.len(),
            markup: self.doc.begin_markup(),
            content: false,
            ending: false,
            void: false,
            keeps: false,
            empty: true,
        });
        self.put(kind, parent, range);
        if kind == K::FRAGMENT_START {
            self.begin_content(range.end());
        }
    }

    fn tag_name(&mut self, range: TextRange) {
        let name = &self.text[range.to_usize()];
        if let Some(element) = self.elements.last_mut()
            && !element.ending
        {
            element.void = is_void_element(name);
            element.keeps = keeps_space(name);
        }
        self.put(K::HTML_NAME, K::ELEMENT, range);
    }

    fn end_of_tag(&mut self, kind: K, parent: K, range: TextRange) {
        let Some(tag) = self.tag() else {
            return self.put(kind, parent, range);
        };
        let self_close = kind == K::TAG_SELF_CLOSE;
        if self.doc.group(tag).breaks {
            let flat = if self_close {
                Flat::Space
            } else {
                Flat::Nothing
            };
            self.doc.soft(tag, To::Outer, flat, 0, false);
        } else if self_close {
            self.doc.space(self.at, self.text);
        }
        self.put(kind, parent, range);
        if self_close || self.elements.last().is_some_and(|e| e.void) {
            self.doc.close(tag);
            if let Some(element) = self.elements.last_mut() {
                element.ending = true;
            }
        } else {
            self.begin_content(range.end());
        }
    }

    /// After the start tag of an element that is no void one, which ends at
    /// `end`.
    fn begin_content(&mut self, end: u32) {
        if let Some(tag) = self.tag() {
            self.doc.close(tag);
        }
        let Some(element) = self.elements.last_mut() else {
            return;
        };
        self.doc.begin_content(element.markup);
        element.content = true;
        if element.keeps {
            self.verbatim = Some(Verbatim::Content(self.nodes.len(), end));
        }
    }

    /// A run of text in the content of an element, which keeps its lines.
    fn markup_text(&mut self, range: TextRange) {
        let text = &self.text[range.to_usize()];
        let mut ends = 0;
        let mut words = false;
        let mut at = range.start();
        let blanks: &[char] = &[' ', '\t'];
        if text.contains('\n') {
            self.doc.step(Op::Apart);
        } else {
            self.child(false);
            self.doc.step(Op::Apart);
            self.doc.text(at, text);
            return;
        }
        for line in text.split_inclusive('\n') {
            let ended = line.ends_with('\n');
            let mut kept = line;
            if ended {
                let body = &line[..line.len() - 1];
                kept = body.strip_suffix('\r').unwrap_or(body);
                kept = kept.trim_end_matches(blanks);
            }
            if at != range.start() {
                kept = kept.trim_start_matches(blanks);
            }
            if !kept.is_empty() {
                if ends > 0 {
                    self.doc.ends(ends, None);
                    ends = 0;
                }
                let start = at + (kept.as_ptr() as usize - line.as_ptr() as usize) as u32;
                self.doc.text(start, kept);
                words = true;
            }
            ends += u32::from(ended);
            at += line.len() as u32;
        }
        if ends > 0 {
            self.ends = Some(Ends {
                count: ends,
                text: words,
            });
        }
        if words && let Some(element) = self.elements.last_mut() {
            element.empty = false;
        }
    }
}
