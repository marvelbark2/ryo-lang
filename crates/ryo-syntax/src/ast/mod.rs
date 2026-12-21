//! Typed accessors over the syntax tree (task T-FE-01; contract).
//!
//! Every production of §3 has a type here, generated from the children
//! description in `kinds/syntax.desc` into `generated.rs`:
//!
//! - a production that is always a node (`fn_decl`) is a struct of that
//!   name (`FnDecl`) wrapping a [`SyntaxNode`];
//! - a production realised as a `wrap` has a struct for its node form
//!   (`QualUpperNode`) and, where it is used as a field's type, an enum of
//!   every element that can stand for it (`QualUpper`);
//! - a choice is an enum of its alternatives (`Declaration`, `Statement`);
//!   choices between tokens only are wrappers of one [`SyntaxToken`]
//!   (`Label`, `AssignOp`, and the separators `Sep` and `Isep`, which every
//!   node that holds separators returns from its `separators` field);
//! - the three inline productions have no type of their own and are read
//!   through the nodes that hold their elements: `seps` through those
//!   `separators` fields, `suffix` through [`Suffix`] and `content` through
//!   `Element`. They are named as exempt in the description, and a test
//!   checks that nothing else lacks a type.
//!
//! Enums nest only at the categories `Expr`, `Type`, `Statement`,
//! `Declaration`, `Literal` and `Markup`; other choices are flattened into
//! them. So `Expr` has a variant for each kind of expression node and for
//! the tokens that stand for an expression (`Lower`, `Upper`, `It`), and a
//! variant `Literal` for every literal.
//!
//! Accessors never fail: a child that is missing (in a tree with syntax
//! errors) is `None`, or absent from an iterator. An element that a field's
//! type does not accept is skipped the same way, which is why the parser
//! puts such an element inside an `ERROR` node (see [`crate::parse`]): a
//! `LOWER` that is not a built-in type word, for example, is not a
//! [`Type`], so `Map<str, foo>` would otherwise show one type argument. A field finds its child
//! by kind, within a region of the node's children bounded by punctuation
//! (for example the value of a `let` is the expression after its `=`), so
//! that two fields never return the same child; the generator checks this.

#[rustfmt::skip]
mod generated;

pub use generated::*;

use std::fmt;
use std::marker::PhantomData;

use crate::kinds::{SyntaxKind, TokenSet};
use crate::tree::{Children, SyntaxElement, SyntaxNode, SyntaxToken};

/// A typed view of an element (node or token) of one or more kinds.
pub trait AstElement: Sized {
    /// Whether an element of `kind` may be viewed as `Self`. A few types
    /// also look at the text (a built-in type word is a `LOWER` with one of
    /// the texts of §3.4), so `cast_element` can still return `None`.
    fn can_cast_kind(kind: SyntaxKind) -> bool;
    /// The view of `element`, if it is of a kind `Self` covers.
    fn cast_element(element: SyntaxElement) -> Option<Self>;
    /// The element viewed.
    fn syntax_element(&self) -> SyntaxElement;
}

/// A typed view of a node of one or more kinds.
pub trait AstNode: AstElement {
    /// Whether a node of `kind` may be viewed as `Self`.
    fn can_cast(kind: SyntaxKind) -> bool;
    /// The view of `node`, if it is of a kind `Self` covers.
    fn cast(node: SyntaxNode) -> Option<Self>;
    /// The node viewed.
    fn syntax(&self) -> &SyntaxNode;
}

/// A typed view of a token of one or more kinds.
pub trait AstToken: AstElement {
    /// Whether a token of `kind` may be viewed as `Self`.
    fn can_cast(kind: SyntaxKind) -> bool;
    /// The view of `token`, if it is of a kind (and text) `Self` covers.
    fn cast(token: SyntaxToken) -> Option<Self>;
    /// The token viewed.
    fn syntax(&self) -> &SyntaxToken;
    /// The token's text.
    fn text(&self) -> &str {
        self.syntax().text()
    }
}

/// Implements the traits of a node struct of one kind.
macro_rules! ast_node {
    ($name:ident, $kind:ident) => {
        impl $crate::ast::AstNode for $name {
            fn can_cast(kind: $crate::kinds::SyntaxKind) -> bool {
                kind == $crate::kinds::SyntaxKind::$kind
            }
            fn cast(node: $crate::tree::SyntaxNode) -> Option<Self> {
                (node.kind() == $crate::kinds::SyntaxKind::$kind).then(|| $name(node))
            }
            fn syntax(&self) -> &$crate::tree::SyntaxNode {
                &self.0
            }
        }
        impl $crate::ast::AstElement for $name {
            fn can_cast_kind(kind: $crate::kinds::SyntaxKind) -> bool {
                kind == $crate::kinds::SyntaxKind::$kind
            }
            fn cast_element(element: $crate::tree::SyntaxElement) -> Option<Self> {
                element
                    .into_node()
                    .and_then(<$name as $crate::ast::AstNode>::cast)
            }
            fn syntax_element(&self) -> $crate::tree::SyntaxElement {
                $crate::tree::SyntaxElement::Node(self.0.clone())
            }
        }
        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                ::std::fmt::Display::fmt(&self.0, f)
            }
        }
    };
}
pub(crate) use ast_node;

/// Implements the traits of a token wrapper.
macro_rules! ast_token {
    ($name:ident, [$($kind:ident),*]) => {
        $crate::ast::ast_token!(@impl $name, [$($kind),*], |_text: &str| true);
    };
    ($name:ident, [$($kind:ident),*], texts [$($text:literal),*]) => {
        $crate::ast::ast_token!(@impl $name, [$($kind),*], |text: &str| matches!(text, $($text)|*));
    };
    (@impl $name:ident, [$($kind:ident),*], $accept:expr) => {
        impl $crate::ast::AstToken for $name {
            fn can_cast(kind: $crate::kinds::SyntaxKind) -> bool {
                matches!(kind, $($crate::kinds::SyntaxKind::$kind)|*)
            }
            fn cast(token: $crate::tree::SyntaxToken) -> Option<Self> {
                let accept = $accept;
                (<$name as $crate::ast::AstToken>::can_cast(token.kind()) && accept(token.text())).then(|| $name(token))
            }
            fn syntax(&self) -> &$crate::tree::SyntaxToken {
                &self.0
            }
        }
        impl $crate::ast::AstElement for $name {
            fn can_cast_kind(kind: $crate::kinds::SyntaxKind) -> bool {
                <$name as $crate::ast::AstToken>::can_cast(kind)
            }
            fn cast_element(element: $crate::tree::SyntaxElement) -> Option<Self> {
                element.into_token().and_then(<$name as $crate::ast::AstToken>::cast)
            }
            fn syntax_element(&self) -> $crate::tree::SyntaxElement {
                $crate::tree::SyntaxElement::Token(self.0.clone())
            }
        }
        impl $name {
            /// The token's kind.
            #[must_use]
            pub fn kind(&self) -> $crate::kinds::SyntaxKind {
                self.0.kind()
            }
        }
        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.0.text())
            }
        }
    };
}
pub(crate) use ast_token;

/// Viewing a bare token as an element: every token is one.
impl AstElement for SyntaxToken {
    fn can_cast_kind(kind: SyntaxKind) -> bool {
        kind.is_token()
    }
    fn cast_element(element: SyntaxElement) -> Option<Self> {
        element.into_token()
    }
    fn syntax_element(&self) -> SyntaxElement {
        SyntaxElement::Token(self.clone())
    }
}

/// The typed children of a node that a field returns, in order.
pub struct AstChildren<T> {
    inner: support::RegionIter,
    _t: PhantomData<fn() -> T>,
}

impl<T: AstElement> Iterator for AstChildren<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.inner.by_ref().find_map(T::cast_element)
    }
}

impl<T> fmt::Debug for AstChildren<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AstChildren")
            .field("inner", &self.inner)
            .finish()
    }
}

/// The child tokens of a node that a field returns, in order.
#[derive(Debug)]
pub struct TokenChildren {
    inner: support::RegionIter,
    set: TokenSet,
}

impl Iterator for TokenChildren {
    type Item = SyntaxToken;

    fn next(&mut self) -> Option<SyntaxToken> {
        let set = self.set;
        self.inner
            .by_ref()
            .filter_map(SyntaxElement::into_token)
            .find(|t| set.contains(t.kind()))
    }
}

/// The search behind the generated accessors.
pub(crate) mod support {
    use super::{
        AstChildren, AstElement, Children, PhantomData, SyntaxElement, SyntaxNode, SyntaxToken,
    };
    use super::{TokenChildren, TokenSet};

    /// Which children a field searches.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Region {
        /// All of them.
        Any,
        /// Region `n`: region 0 runs up to the first anchor; region `k`
        /// begins at the first child token that matches anchor `k - 1`
        /// (the anchor belongs to the region it begins) and runs up to the
        /// next anchor that matches. An anchor matches only when it comes
        /// after the anchors before it, and regions skipped because their
        /// anchor is absent are empty.
        Index(usize),
    }

    /// The children of a node within one region.
    #[derive(Clone, Debug)]
    pub(crate) struct RegionIter {
        children: Children,
        anchors: &'static [TokenSet],
        current: usize,
        want: Region,
    }

    impl Iterator for RegionIter {
        type Item = SyntaxElement;

        fn next(&mut self) -> Option<SyntaxElement> {
            loop {
                let e = self.children.next()?;
                let Region::Index(want) = self.want else {
                    return Some(e);
                };
                if let Some(t) = e.as_token() {
                    let kind = t.kind();
                    if let Some(j) =
                        (self.current..self.anchors.len()).find(|j| self.anchors[*j].contains(kind))
                    {
                        self.current = j + 1;
                    }
                }
                if self.current == want {
                    return Some(e);
                }
                if self.current > want {
                    return None;
                }
            }
        }
    }

    pub(crate) fn region(
        node: &SyntaxNode,
        anchors: &'static [TokenSet],
        want: Region,
    ) -> RegionIter {
        RegionIter {
            children: node.children_with_tokens(),
            anchors,
            current: 0,
            want,
        }
    }

    /// The `nth` child token of a kind in `set`, within the region.
    pub(crate) fn token(
        node: &SyntaxNode,
        anchors: &'static [TokenSet],
        set: TokenSet,
        want: Region,
        nth: usize,
    ) -> Option<SyntaxToken> {
        tokens(node, anchors, set, want).nth(nth)
    }

    /// Every child token of a kind in `set`, within the region.
    pub(crate) fn tokens(
        node: &SyntaxNode,
        anchors: &'static [TokenSet],
        set: TokenSet,
        want: Region,
    ) -> TokenChildren {
        TokenChildren {
            inner: region(node, anchors, want),
            set,
        }
    }

    /// The `nth` child that can be viewed as `T`, within the region.
    pub(crate) fn element<T: AstElement>(
        node: &SyntaxNode,
        anchors: &'static [TokenSet],
        want: Region,
        nth: usize,
    ) -> Option<T> {
        elements::<T>(node, anchors, want).nth(nth)
    }

    /// Every child that can be viewed as `T`, within the region.
    pub(crate) fn elements<T: AstElement>(
        node: &SyntaxNode,
        anchors: &'static [TokenSet],
        want: Region,
    ) -> AstChildren<T> {
        AstChildren {
            inner: region(node, anchors, want),
            _t: PhantomData,
        }
    }
}

// ── Accessors written by hand ───────────────────────────────────────────────

/// A piece of a string, `sql` or `sh` literal with holes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TemplatePart {
    /// A run of characters and escapes (`STRING_PART`), as written.
    Text(SyntaxToken),
    /// A hole.
    Hole(TemplateHole),
}

impl Template {
    /// The pieces between the opening and the closing quote, in order.
    pub fn parts(&self) -> impl Iterator<Item = TemplatePart> + use<> {
        self.0.children_with_tokens().filter_map(|e| match e {
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::STRING_PART => {
                Some(TemplatePart::Text(t))
            }
            SyntaxElement::Node(n) => TemplateHole::cast(n).map(TemplatePart::Hole),
            SyntaxElement::Token(_) => None,
        })
    }
}

/// A step of a `place` after its first name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PlaceSegment {
    /// `.label`; the label is `None` when it is missing.
    Field(Option<Label>),
    /// `[expr]`; the expression is `None` when it is missing.
    Index(Option<Expr>),
}

impl PlaceNode {
    /// The name the place begins with.
    #[must_use]
    pub fn root(&self) -> Option<SyntaxToken> {
        self.0
            .first_child_or_token()?
            .into_token()
            .filter(|t| t.kind() == SyntaxKind::LOWER)
    }

    /// The fields and indexes after the first name, in order.
    #[must_use]
    pub fn segments(&self) -> Vec<PlaceSegment> {
        let mut out = Vec::new();
        let mut it = self.0.children_with_tokens().skip(1).peekable();
        while let Some(e) = it.next() {
            match e.kind() {
                SyntaxKind::DOT => {
                    let label = it
                        .next_if(|e| Label::can_cast_kind(e.kind()))
                        .and_then(Label::cast_element);
                    out.push(PlaceSegment::Field(label));
                }
                SyntaxKind::L_BRACK => {
                    let expr = it
                        .next_if(|e| Expr::can_cast_kind(e.kind()))
                        .and_then(Expr::cast_element);
                    out.push(PlaceSegment::Index(expr));
                }
                _ => {}
            }
        }
        out
    }
}

impl Place {
    /// The name the place begins with.
    #[must_use]
    pub fn root(&self) -> Option<SyntaxToken> {
        match self {
            Place::Node(n) => n.root(),
            Place::Lower(t) => Some(t.clone()),
        }
    }
}

/// A suffix of §3.6 (`suffix`), as read from the node that holds it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Suffix {
    /// `.member`, or `?.member` when `safe`; the member is `None` when missing.
    Member {
        /// The `.` or `?.` token.
        dot: SyntaxToken,
        /// Whether it is `?.`.
        safe: bool,
        /// The member named.
        member: Option<Member>,
    },
    /// Call arguments.
    Call(CallArgs),
    /// A trailing block.
    TrailingBlock(TrailingBlock),
    /// `[expr]`; the expression is `None` when missing.
    Index(Option<Expr>),
    /// A projection.
    Projection(Projection),
}

/// Reads the suffixes among `children`, in order.
fn read_suffixes(children: impl Iterator<Item = SyntaxElement>) -> Vec<Suffix> {
    let mut out = Vec::new();
    let mut it = children.peekable();
    while let Some(e) = it.next() {
        match e {
            SyntaxElement::Token(t)
                if matches!(t.kind(), SyntaxKind::DOT | SyntaxKind::QUESTION_DOT) =>
            {
                let member = it
                    .next_if(|e| Member::can_cast_kind(e.kind()))
                    .and_then(Member::cast_element);
                out.push(Suffix::Member {
                    safe: t.kind() == SyntaxKind::QUESTION_DOT,
                    dot: t,
                    member,
                });
            }
            SyntaxElement::Token(t) if t.kind() == SyntaxKind::L_BRACK => {
                let expr = it
                    .next_if(|e| Expr::can_cast_kind(e.kind()))
                    .and_then(Expr::cast_element);
                out.push(Suffix::Index(expr));
            }
            SyntaxElement::Node(n) => {
                if let Some(c) = CallArgs::cast(n.clone()) {
                    out.push(Suffix::Call(c));
                } else if let Some(b) = TrailingBlock::cast(n.clone()) {
                    out.push(Suffix::TrailingBlock(b));
                } else if let Some(p) = Projection::cast(n) {
                    out.push(Suffix::Projection(p));
                }
            }
            SyntaxElement::Token(_) => {}
        }
    }
    out
}

impl PostfixNode {
    /// The one suffix this node applies to its operand.
    #[must_use]
    pub fn suffix(&self) -> Option<Suffix> {
        let mut children = self.0.children_with_tokens();
        // Skip the operand: the first child that can be an expression.
        children.by_ref().find(|e| Expr::can_cast_kind(e.kind()))?;
        read_suffixes(children).into_iter().next()
    }
}

impl ProjEntryNode {
    /// The suffixes after the label, for an entry of the form `label { suffix }`.
    #[must_use]
    pub fn suffixes(&self) -> Vec<Suffix> {
        let mut children = self.0.children_with_tokens();
        if children
            .by_ref()
            .find(|e| Label::can_cast_kind(e.kind()))
            .is_none()
        {
            return Vec::new();
        }
        read_suffixes(children)
    }
}

impl IfExpr {
    /// The block of the final `else`, if there is one: the block that
    /// directly follows the last `else` (an `else` followed by `if` begins
    /// another branch instead). Found by position among the `else` words,
    /// not by counting, so a branch whose block is missing does not move
    /// the `else` block onto it.
    #[must_use]
    pub fn else_block(&self) -> Option<Block> {
        let mut after_else = None;
        for e in self.0.children_with_tokens() {
            if e.kind() == SyntaxKind::ELSE_KW {
                after_else = Some(None);
            } else if let Some(None) = after_else {
                after_else = Some(Some(e));
            }
        }
        after_else
            .flatten()
            .and_then(|e| e.into_node())
            .and_then(Block::cast)
    }

    /// The heads and blocks of the `if` and `else if` branches, in order.
    /// Each head is paired with the block that follows it before the next
    /// `else`, so a missing block is `None` for its own branch only.
    pub fn branches(&self) -> impl Iterator<Item = (HeadExpr, Option<Block>)> + use<> {
        let mut out = Vec::new();
        let mut head: Option<HeadExpr> = None;
        let mut block: Option<Block> = None;
        let mut in_else_block = false;
        for e in self.0.children_with_tokens() {
            match e.kind() {
                SyntaxKind::IF_KW => in_else_block = false,
                SyntaxKind::ELSE_KW => {
                    if let Some(h) = head.take() {
                        out.push((h, block.take()));
                    }
                    block = None;
                    in_else_block = true;
                }
                _ if in_else_block => {}
                _ if head.is_none() && HeadExpr::can_cast_kind(e.kind()) => {
                    head = HeadExpr::cast_element(e);
                }
                SyntaxKind::BLOCK if head.is_some() && block.is_none() => {
                    block = e.into_node().and_then(Block::cast);
                }
                _ => {}
            }
        }
        if let Some(h) = head {
            out.push((h, block));
        }
        out.into_iter()
    }
}

impl PolicyDecl {
    /// The policy's action: the `LOWER` before the `=` whose text is
    /// `read`, `write` or `create` (§3.3). These are not words of §2.5, so
    /// they reach the tree as `LOWER` tokens; a `LOWER` with any other text
    /// is not an action, and the accessor returns `None` for it.
    #[must_use]
    pub fn action(&self) -> Option<SyntaxToken> {
        self.0
            .children_with_tokens()
            .take_while(|e| e.kind() != SyntaxKind::EQ)
            .filter_map(SyntaxElement::into_token)
            .find(|t| {
                t.kind() == SyntaxKind::LOWER && matches!(t.text(), "read" | "write" | "create")
            })
    }
}

impl Arg {
    /// The argument's label, if it is labelled.
    #[must_use]
    pub fn label(&self) -> Option<Label> {
        match self {
            Arg::Node(n) => n.label(),
            Arg::Expr(_) => None,
        }
    }

    /// The argument's value.
    #[must_use]
    pub fn value(&self) -> Option<Expr> {
        match self {
            Arg::Node(n) => n.value(),
            Arg::Expr(e) => Some(e.clone()),
        }
    }
}

impl Program {
    /// The declarations of the file, in order.
    pub fn declarations(&self) -> impl Iterator<Item = Declaration> + use<> {
        self.items().filter_map(|i| i.declaration())
    }
}
