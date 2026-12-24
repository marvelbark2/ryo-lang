//! A syntax tree as one array, with the text that it is of.

use crate::ty::{Name, Types};
use rustc_hash::FxHashMap;
use ryo_base::{FileId, Span, TextRange};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{GreenTree, NodeId, SyntaxNode, WalkEvent};

/// The place of an element in a [`Tree`]. Places follow the order of the
/// text, a node standing before what is in it.
pub(super) type At = u32;

#[derive(Debug, Clone, Copy)]
struct Elem {
    kind: SyntaxKind,
    /// Where its text begins and ends, the space around it left out. A node
    /// without tokens is empty.
    start: u32,
    end: u32,
    /// The place after everything that is in it.
    next: At,
}

/// A parsed text, ready to be read for the types in it.
///
/// Steps to a child or a sibling cost nothing in it, and a place is a number
/// that can wait on a stack: nothing that reads it recurses.
#[derive(Debug)]
pub struct Tree<'a> {
    elems: Vec<Elem>,
    /// The nodes that declare something, by their ids.
    declaring: FxHashMap<NodeId, At>,
    text: &'a str,
    file: FileId,
    /// Where the text begins in the file.
    shift: u32,
}

impl<'a> Tree<'a> {
    /// Takes in a tree. `text` is what was parsed, and `begins` is where it
    /// begins in `file`: 0 for a file of the program, and more for a part of
    /// a manifest that was parsed alone. Every offset that is given out or
    /// asked for is one of the file.
    #[must_use]
    pub fn new(tree: &GreenTree, text: &'a str, file: FileId, begins: u32) -> Tree<'a> {
        let mut elems: Vec<Elem> = Vec::with_capacity(tree.element_count() as usize);
        let mut declaring = FxHashMap::default();
        let root = SyntaxNode::new_root(tree.clone());
        let mut open: Vec<At> = Vec::new();
        // The end of the last token so far, and how many nodes wait for the
        // beginning of their first.
        let mut last = 0;
        let mut waiting = 0;
        for event in root.preorder() {
            let at = elems.len() as At;
            let elem = |kind, start, end| Elem {
                kind,
                start,
                end,
                next: at + 1,
            };
            match event {
                WalkEvent::Enter { id, kind, .. } => {
                    if declares(kind) {
                        declaring.insert(id, at);
                    }
                    open.push(at);
                    waiting += 1;
                    elems.push(elem(kind, last, last));
                }
                WalkEvent::Token { kind, range, .. } => {
                    for &node in &open[open.len() - waiting..] {
                        elems[node as usize].start = range.start();
                    }
                    waiting = 0;
                    last = range.end();
                    elems.push(elem(kind, range.start(), last));
                }
                WalkEvent::Leave { .. } => {
                    let node = open.pop().expect("a node is left after it was entered");
                    // If any wait, the innermost does.
                    waiting = usize::saturating_sub(waiting, 1);
                    let node = &mut elems[node as usize];
                    node.next = at;
                    // One without tokens stays where it began.
                    node.end = last.max(node.start);
                }
            }
        }
        Tree {
            elems,
            declaring,
            text,
            file,
            shift: begins,
        }
    }

    /// The file.
    #[must_use]
    pub const fn file(&self) -> FileId {
        self.file
    }

    /// How many elements there are.
    pub(super) fn len(&self) -> At {
        self.elems.len() as At
    }

    pub(super) fn kind(&self, at: At) -> SyntaxKind {
        self.elems[at as usize].kind
    }

    /// The place after everything that is in an element.
    pub(super) fn next(&self, at: At) -> At {
        self.elems[at as usize].next
    }

    /// Where an element begins in the file.
    pub(super) fn start(&self, at: At) -> u32 {
        self.elems[at as usize].start + self.shift
    }

    pub(super) fn span(&self, at: At) -> Span {
        let Elem { start, end, .. } = self.elems[at as usize];
        Span::new(
            self.file,
            TextRange::new(start + self.shift, end + self.shift),
        )
    }

    /// The text of an element.
    pub(super) fn word(&self, at: At) -> &'a str {
        let Elem { start, end, .. } = self.elems[at as usize];
        &self.text[start as usize..end as usize]
    }

    /// The text at a place of the file, if it is one of this tree.
    pub(super) fn text_of(&self, span: Span) -> &'a str {
        let at = |offset: u32| offset.checked_sub(self.shift).map(|at| at as usize);
        let range = at(span.start()).zip(at(span.end()));
        let text = range.and_then(|(start, end)| self.text.get(start..end));
        text.unwrap_or_default()
    }

    /// The name that a token is.
    pub(super) fn name(&self, at: At, types: &mut Types) -> Name {
        Name {
            symbol: types.name(self.word(at)),
            span: self.span(at),
        }
    }

    /// The children of a node.
    pub(super) fn children(&self, at: At) -> Children<'_> {
        Children {
            elems: &self.elems,
            at: at + 1,
            end: self.next(at),
        }
    }

    /// The children of a kind.
    pub(super) fn of_kind(&self, at: At, kind: SyntaxKind) -> impl Iterator<Item = At> + '_ {
        self.children(at).filter(move |&one| self.kind(one) == kind)
    }

    /// The first child of a kind.
    pub(super) fn child(&self, at: At, kind: SyntaxKind) -> Option<At> {
        self.of_kind(at, kind).next()
    }

    /// The child after the first one of a kind, whatever it is.
    pub(super) fn after(&self, at: At, kind: SyntaxKind) -> Option<At> {
        let mut children = self.children(at);
        children.find(|&one| self.kind(one) == kind)?;
        children.next()
    }

    /// The first child of a node, if it can be the name of a field, a
    /// parameter, a case or an entry of a projection.
    pub(super) fn label(&self, at: At) -> Option<At> {
        self.children(at)
            .next()
            .filter(|&one| is_label(self.kind(one)))
    }

    /// The type of a parameter, a field, a column or a context, whose name
    /// stands before it. If only the `:` between them is missing, which has
    /// its report, the parser still reads the type.
    pub(super) fn written_type(&self, at: At) -> Option<At> {
        if let Some(ty) = self.after(at, SyntaxKind::COLON) {
            return Some(ty);
        }
        let has_keyword = self.kind(at) == SyntaxKind::CONTEXT_DECL;
        let mut children = self.children(at).skip(usize::from(has_keyword));
        children.next().filter(|&one| is_label(self.kind(one)))?;
        children.next().filter(|&one| is_type(self.kind(one)))
    }

    /// The default of a field, a parameter or a column.
    pub(super) fn default(&self, at: At) -> Option<At> {
        self.after(at, SyntaxKind::EQ)
            .filter(|&one| self.kind(one) != SyntaxKind::ERROR)
    }

    /// The names in the list of type parameters of a declaration, in order,
    /// one that is there twice too.
    pub(super) fn type_params(&self, decl: At) -> impl Iterator<Item = At> + '_ {
        let list = self.child(decl, SyntaxKind::TYPE_PARAMS);
        list.into_iter()
            .flat_map(|list| self.of_kind(list, SyntaxKind::UPPER))
    }

    /// The place of a node that declares something.
    pub(super) fn place_of(&self, node: NodeId) -> Option<At> {
        self.declaring.get(&node).copied()
    }

    /// The place of the first declaration.
    pub(super) fn first_declaration(&self) -> Option<At> {
        (0..self.len()).find(|&at| declares(self.kind(at)))
    }

    /// The place of the outermost written type that begins at an offset of
    /// the file.
    pub(super) fn type_from(&self, start: u32) -> Option<At> {
        let start = start.checked_sub(self.shift)?;
        let first = self.elems.partition_point(|one| one.start < start) as At;
        (first..self.len())
            .take_while(|&at| self.elems[at as usize].start == start)
            .find(|&at| is_type(self.kind(at)))
    }
}

/// Whether a token of this kind can name a field, or anything else with a
/// name: any word can.
pub(super) fn is_label(kind: SyntaxKind) -> bool {
    matches!(kind, SyntaxKind::LOWER | SyntaxKind::UPPER) || kind.word_class().is_some()
}

/// Whether an element of this kind is a type where one is written.
pub(super) const fn is_type(kind: SyntaxKind) -> bool {
    use SyntaxKind::{
        FN_TYPE, LIST_TYPE, LOWER, NAMED_TYPE, QUAL_UPPER, RECORD_TYPE, TYPE, TYPE_ATOM, UPPER,
    };
    matches!(
        kind,
        FN_TYPE
            | LIST_TYPE
            | LOWER
            | NAMED_TYPE
            | QUAL_UPPER
            | RECORD_TYPE
            | TYPE
            | TYPE_ATOM
            | UPPER
    )
}

/// Whether a node of this kind is a declaration.
pub(super) const fn declares(kind: SyntaxKind) -> bool {
    use SyntaxKind::{
        CLIENT_DECL, CLIENT_FN, CONTEXT_DECL, ENUM_DECL, ERROR_DECL, FN_DECL, GROUP_DECL, JOB_DECL,
        LET_DECL, ON_DECL, ROUTE_DECL, TABLE_DECL, TEST_DECL, TYPE_DECL, USE_DECL,
    };
    matches!(
        kind,
        CLIENT_DECL
            | CLIENT_FN
            | CONTEXT_DECL
            | ENUM_DECL
            | ERROR_DECL
            | FN_DECL
            | GROUP_DECL
            | JOB_DECL
            | LET_DECL
            | ON_DECL
            | ROUTE_DECL
            | TABLE_DECL
            | TEST_DECL
            | TYPE_DECL
            | USE_DECL
    )
}

/// The children of a node, in order.
#[derive(Clone)]
pub(super) struct Children<'t> {
    elems: &'t [Elem],
    at: At,
    end: At,
}

impl Iterator for Children<'_> {
    type Item = At;

    fn next(&mut self) -> Option<At> {
        let at = self.at;
        (at < self.end).then(|| {
            self.at = self.elems[at as usize].next;
            at
        })
    }
}
