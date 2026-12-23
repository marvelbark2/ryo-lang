//! What the reader returns: a signature, and a definition, as trees, with the
//! place in the manifest of everything in them.

use ryo_base::TextRange;
use ryo_sig::ParamForm;
use ryo_syntax::ast;
use ryo_syntax::tree::GreenTree;
use std::fmt;

/// How a position of a parsed text maps to the manifest. The text is a piece
/// of the manifest, some of it blanked, with a wrapper around it; the
/// piece's length is its own, so one offset serves every tree of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Origin {
    /// Where the piece begins in the manifest.
    pub base: u32,
    /// Where it begins in the parsed text.
    pub lead: u32,
    /// Its length.
    pub len: u32,
}

impl Origin {
    /// The place in the manifest of `range` in the parsed text. A position in
    /// the wrapper is that end of the piece which is nearer.
    pub(super) fn to_manifest(self, range: TextRange) -> TextRange {
        let map = |at: u32| at.clamp(self.lead, self.lead + self.len) - self.lead + self.base;
        TextRange::new(map(range.start()), map(range.end()))
    }

    /// The place in the parsed text of `range`, which lies in the piece.
    pub(super) fn to_tree(self, range: TextRange) -> TextRange {
        let map = |at: u32| at - self.base + self.lead;
        TextRange::new(map(range.start()), map(range.end()))
    }

    /// The end of the piece in the parsed text.
    pub(super) fn tree_end(self) -> u32 {
        self.lead + self.len
    }
}

/// What a type parameter of the library may ask of its type argument
/// (`std/sig/README.md`, section 5.1, form 5, which says what each word
/// means).
///
/// It is exhaustive: whoever checks bounds handles every one (D-20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BoundWord {
    /// `number`
    Number,
    /// `ordered`
    Ordered,
    /// `encodable`
    Encodable,
    /// `data`
    Data,
    /// `record`
    Record,
    /// `table`
    Table,
    /// `error`
    Error,
}

impl BoundWord {
    /// Every word, in the order of the README's table.
    pub const ALL: [BoundWord; 7] = [
        BoundWord::Number,
        BoundWord::Ordered,
        BoundWord::Encodable,
        BoundWord::Data,
        BoundWord::Record,
        BoundWord::Table,
        BoundWord::Error,
    ];

    /// The word as a signature writes it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            BoundWord::Number => "number",
            BoundWord::Ordered => "ordered",
            BoundWord::Encodable => "encodable",
            BoundWord::Data => "data",
            BoundWord::Record => "record",
            BoundWord::Table => "table",
            BoundWord::Error => "error",
        }
    }

    /// The word written `name`, if it is one of the seven.
    #[must_use]
    pub fn from_name(name: &str) -> Option<BoundWord> {
        BoundWord::ALL.into_iter().find(|word| word.name() == name)
    }
}

impl fmt::Display for BoundWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The bound of a type parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Bound {
    /// Which word it is.
    pub word: BoundWord,
    /// The word's place in the manifest.
    pub range: TextRange,
}

/// A type parameter of a signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TypeParam<'l> {
    /// Its name.
    pub name: &'l str,
    /// The name's place in the manifest.
    pub range: TextRange,
    /// Its bound, if it has one. The tree does not show it.
    pub bound: Option<Bound>,
}

/// One of the types that a choice allows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Member {
    /// The type. Only the first member's is of the signature's own
    /// [tree](Signature::tree); every other one is of a tree of its own, in
    /// which it stands at the same place. So [`Signature::manifest_range`]
    /// maps its ranges too, but a
    /// [`NodeId`](ryo_syntax::tree::NodeId) of it means nothing for the
    /// signature's tree: key no table by it.
    pub ty: ast::Type,
    /// The type's place in the manifest.
    pub range: TextRange,
}

/// A parameter of a signature: one for each of
/// [`Function::params`](ryo_sig::Function::params), in that order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SignatureParam<'l> {
    /// Its form.
    pub form: ParamForm,
    /// The whole parameter's place in the manifest, with its `var` and its
    /// default.
    pub range: TextRange,
    /// Its name; `None` for `...job` and `...context`.
    pub name: Option<&'l str>,
    /// The name's place in the manifest.
    pub name_range: Option<TextRange>,
    /// The parameter in the signature's tree, for the forms
    /// [`Ordinary`](ParamForm::Ordinary) and
    /// [`UpdatedReceiver`](ParamForm::UpdatedReceiver), and for no other. Its
    /// type and its default are the node's. Of a choice the node has the
    /// first member only, so where no default follows, it ends there, before
    /// [`range`](SignatureParam::range) does.
    pub node: Option<ast::Param>,
    /// If the type is a choice, its members in the order written, the first
    /// included, so two or more; otherwise empty.
    pub members: Vec<Member>,
    /// For the form [`TypeArgument`](ParamForm::TypeArgument), the index in
    /// [`Signature::type_params`] of the type parameter that the argument
    /// binds.
    pub type_argument: Option<usize>,
}

/// The signature of a function of the library, read by the language's
/// parser.
///
/// The tree is that of a function `f` with the signature and an empty body.
/// What only the manifest can write is not in it: a bound, a parameter with
/// no [node](SignatureParam::node), and the members of a choice after the
/// first. [`Signature::type_params`] and [`Signature::params`] give it.
///
/// `'l` is the lifetime of the manifest's text.
#[derive(Debug, Clone)]
pub struct Signature<'l> {
    pub(super) tree: GreenTree,
    pub(super) origin: Origin,
    pub(super) declaration: ast::FnDecl,
    pub(super) type_params: Vec<TypeParam<'l>>,
    pub(super) params: Vec<SignatureParam<'l>>,
    pub(super) result: ast::Type,
}

impl<'l> Signature<'l> {
    /// The tree of the declaration.
    #[must_use]
    pub fn tree(&self) -> &GreenTree {
        &self.tree
    }

    /// The declaration in [`Signature::tree`]. Its name is `f` whatever the
    /// entry's is, and its body is the wrapper's.
    #[must_use]
    pub fn declaration(&self) -> &ast::FnDecl {
        &self.declaration
    }

    /// The type parameters, in the order written.
    #[must_use]
    pub fn type_params(&self) -> &[TypeParam<'l>] {
        &self.type_params
    }

    /// The parameters, in the order written.
    #[must_use]
    pub fn params(&self) -> &[SignatureParam<'l>] {
        &self.params
    }

    /// The result type.
    #[must_use]
    pub fn result(&self) -> &ast::Type {
        &self.result
    }

    /// The place in the manifest of `range`, the range of any node or token
    /// of the signature's trees, those of a choice's members included. The
    /// parts of the wrapper map to an end of the signature: `f` to its start,
    /// the body to its end.
    #[must_use]
    pub fn manifest_range(&self, range: TextRange) -> TextRange {
        self.origin.to_manifest(range)
    }
}

/// The declaration of a [`TypeDefinition`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DefinitionNode {
    /// An alias, whose type is [`ast::TypeDecl::aliased`], or a record, whose
    /// body is [`ast::TypeDecl::body`].
    Type(ast::TypeDecl),
    /// An enum.
    Enum(ast::EnumDecl),
    /// An error.
    Error(ast::ErrorDecl),
}

/// A record, an alias, an error or an enum of the library, read by the
/// language's parser as it stands.
#[derive(Debug, Clone)]
pub struct TypeDefinition {
    pub(super) tree: GreenTree,
    pub(super) origin: Origin,
    pub(super) node: DefinitionNode,
}

impl TypeDefinition {
    /// The tree of the entry's line.
    #[must_use]
    pub fn tree(&self) -> &GreenTree {
        &self.tree
    }

    /// The declaration in [`TypeDefinition::tree`].
    #[must_use]
    pub fn node(&self) -> &DefinitionNode {
        &self.node
    }

    /// The place in the manifest of `range`, the range of any node or token
    /// of the tree.
    #[must_use]
    pub fn manifest_range(&self, range: TextRange) -> TextRange {
        self.origin.to_manifest(range)
    }
}
