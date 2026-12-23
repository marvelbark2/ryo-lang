//! A syntax tree as one array.

use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{GreenTree, NodeId, SyntaxNode, WalkEvent};

/// The place of an element in a [`Flat`] tree. Places follow the order of
/// the text, a node standing before what is in it.
pub(super) type At = u32;

/// A node or a token.
#[derive(Debug, Clone, Copy)]
pub(super) struct Elem {
    pub(super) kind: SyntaxKind,
    /// Where its text begins and ends, the space around it left out. A node
    /// without tokens is empty.
    pub(super) start: u32,
    pub(super) end: u32,
    /// The place after everything that is in it: that of its next sibling,
    /// if it has one.
    next: At,
}

/// A tree in the order of its text. A place in it is a number, so a step to a
/// child or a sibling costs nothing, and what is still to be done can be kept
/// on a stack of small values: no walk over it recurses.
#[derive(Debug, Default)]
pub(super) struct Flat {
    elems: Vec<Elem>,
    /// The nodes that declare something, by their places, with the ids that
    /// they have in their tree.
    declaring: Vec<(At, NodeId)>,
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

impl Flat {
    /// Reads a tree in place of the one that is there.
    pub(super) fn read(&mut self, tree: &GreenTree) {
        self.elems.clear();
        self.declaring.clear();
        self.elems.reserve(tree.element_count() as usize);
        let root = SyntaxNode::new_root(tree.clone());
        let mut open: Vec<At> = Vec::new();
        // The end of the last token so far, and how many nodes wait for the
        // beginning of their first.
        let mut last = 0;
        let mut waiting = 0;
        for event in root.preorder() {
            let at = self.elems.len() as At;
            match event {
                WalkEvent::Enter { id, kind, .. } => {
                    if declares(kind) {
                        self.declaring.push((at, id));
                    }
                    open.push(at);
                    waiting += 1;
                    self.elems.push(Elem {
                        kind,
                        start: last,
                        end: last,
                        next: at + 1,
                    });
                }
                WalkEvent::Token { kind, range, .. } => {
                    let (start, end) = (range.start(), range.end());
                    for &node in &open[open.len() - waiting..] {
                        self.elems[node as usize].start = start;
                    }
                    waiting = 0;
                    last = end;
                    self.elems.push(Elem {
                        kind,
                        start,
                        end,
                        next: at + 1,
                    });
                }
                WalkEvent::Leave { .. } => {
                    let node = open.pop().expect("a node is left after it was entered");
                    // If any wait, the innermost does.
                    waiting = usize::saturating_sub(waiting, 1);
                    let node = &mut self.elems[node as usize];
                    node.next = at;
                    // One without tokens stays where it began.
                    node.end = last.max(node.start);
                }
            }
        }
    }

    pub(super) fn get(&self, at: At) -> Elem {
        self.elems[at as usize]
    }

    /// How many elements there are.
    pub(super) fn len(&self) -> At {
        self.elems.len() as At
    }

    /// The text of an element, `text` being that of the file.
    pub(super) fn text<'a>(&self, at: At, text: &'a str) -> &'a str {
        let elem = self.get(at);
        &text[elem.start as usize..elem.end as usize]
    }

    pub(super) fn kind(&self, at: At) -> SyntaxKind {
        self.elems[at as usize].kind
    }

    /// The place after everything that is in an element.
    pub(super) fn next(&self, at: At) -> At {
        self.elems[at as usize].next
    }

    /// The children of a node.
    pub(super) fn children(&self, at: At) -> Children<'_> {
        Children {
            flat: self,
            at: at + 1,
            end: self.next(at),
        }
    }

    /// The first child of a kind.
    pub(super) fn child(&self, at: At, kind: SyntaxKind) -> Option<At> {
        self.children(at).find(|&one| self.kind(one) == kind)
    }

    /// The child after the first one of a kind, whatever it is.
    pub(super) fn after(&self, at: At, kind: SyntaxKind) -> Option<At> {
        let mut children = self.children(at);
        children.find(|&one| self.kind(one) == kind)?;
        children.next()
    }

    /// The type of a parameter, a field, a column or a context, whose name
    /// stands before it. If only the `:` between them is missing, which has
    /// its report, the parser still reads the type.
    pub(super) fn written_type(&self, at: At) -> Option<At> {
        use SyntaxKind::{FN_TYPE, LIST_TYPE, LOWER, NAMED_TYPE, QUAL_UPPER, RECORD_TYPE, UPPER};
        self.after(at, SyntaxKind::COLON).or_else(|| {
            // A field can have any word as its name.
            let has_keyword = self.kind(at) == SyntaxKind::CONTEXT_DECL;
            let mut from_name = self.children(at).skip(usize::from(has_keyword));
            let name = self.kind(from_name.next()?);
            let is_name = matches!(name, LOWER | UPPER) || name.word_class().is_some();
            from_name.next().filter(|_| is_name).filter(|&one| {
                matches!(
                    self.kind(one),
                    LOWER
                        | UPPER
                        | QUAL_UPPER
                        | NAMED_TYPE
                        | LIST_TYPE
                        | FN_TYPE
                        | RECORD_TYPE
                        | SyntaxKind::TYPE
                )
            })
        })
    }

    /// The id that a declaring node has in its tree.
    pub(super) fn node_id(&self, at: At) -> Option<NodeId> {
        let found = self.declaring.binary_search_by_key(&at, |one| one.0);
        found.ok().map(|place| self.declaring[place].1)
    }
}

/// The children of a node, in order.
#[derive(Clone)]
pub(super) struct Children<'a> {
    flat: &'a Flat,
    at: At,
    end: At,
}

impl Iterator for Children<'_> {
    type Item = At;

    fn next(&mut self) -> Option<At> {
        let at = self.at;
        (at < self.end).then(|| {
            self.at = self.flat.next(at);
            at
        })
    }
}
