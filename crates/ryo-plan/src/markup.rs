//! Markup: the constant text of a page and the holes in it.
//!
//! A [`MarkupPlan`] is one piece of markup of the source, elements and all.
//! What the source fixes is one [`MarkupPiece::Constant`] after the other,
//! escaped when the program is built, and between them stand the holes. So
//! whoever runs a plan appends texts, and knows nothing of elements.
//!
//! Whether the operand of a hole can be `null`, or is a list whose elements
//! are written one after the other, is said by its type in the
//! [`Signature`].
//!
//! # Escapes
//!
//! | Where | What is escaped |
//! |---|---|
//! | [`Escape::Text`] | `&`, `<`, `>` |
//! | an attribute | these and `"` |
//! | an attribute of the kind [`AttributeKind::Raw`] | `&` and `"` |
//! | [`Escape::Markup`], [`Escape::Raw`] | nothing |
//!
//! ## Alternatives rejected
//!
//! - **A tree of elements** that is walked for each response: most of a page
//!   is constant, and copying a text is the least that can be done for it.
//! - **Constants as indices** into the constants of the image: they are used
//!   once each, and a plan would not say what it writes.
//! - **Attributes as text holes**: an attribute that is `null` or `false` is
//!   not there at all, and then neither its name nor its quotes may be.

use crate::common::{Place, Signature, Verb};
use crate::id::FuncId;

/// Markup (this module's notes). Its result is the `html`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct MarkupPlan {
    /// What is written, in this order.
    pub pieces: Box<[MarkupPiece]>,
    /// Whether it begins with an `html` element. A response that is such a
    /// page has a doctype before it; what `render` gives has none.
    pub document: bool,
    /// What it takes and gives.
    pub signature: Signature,
    /// The element.
    pub place: Place,
}

/// A piece of markup.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum MarkupPiece {
    /// This text, which is escaped already. It is not empty, and the piece
    /// after it is a hole.
    Constant(Box<str>),
    /// A value between tags.
    Content {
        /// The operand.
        operand: u32,
        /// How it is written.
        escape: Escape,
        /// The digits after the point, for a `decimal` whose type states
        /// them.
        scale: Option<u8>,
    },
    /// An attribute: a blank, the name and the value in quotes, or nothing at
    /// all.
    Attribute {
        /// Its name.
        name: Box<str>,
        /// What kind of value it takes.
        kind: AttributeKind,
        /// The value.
        value: HoleValue,
        /// As for [`MarkupPiece::Content`].
        scale: Option<u8>,
    },
    /// A part that is made after the rest of the page is sent (§14.7).
    Deferred {
        /// The component that makes it.
        component: FuncId,
        /// The qualified name of the component, for logs.
        name: Box<str>,
        /// The operands that it is given.
        arguments: Box<[u32]>,
        /// The operand that stands there meanwhile, an `html`.
        fallback: Option<u32>,
    },
}

/// How a value between tags is written.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Escape {
    /// Its text form, escaped.
    Text,
    /// It is `html`.
    Markup,
    /// It is a `Raw`, whose text the program vouches for.
    Raw,
}

/// What kind of value an attribute takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AttributeKind {
    /// An address: a `Path` or a `Url`.
    Address,
    /// The `action` of a form that is sent with this method, which no browser
    /// sends by itself if it is neither `get` nor `post`. The address gets one
    /// more key in its query, `_method`, with the verb.
    Action(Verb),
    /// One that is there or not: its bare name, or nothing.
    Flag,
    /// `class`.
    Class,
    /// Any other text.
    Plain,
    /// One whose value is code or style, a `Raw`.
    Raw,
}

/// The value of an attribute.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum HoleValue {
    /// An operand.
    Operand(u32),
    /// The address of this file, which the table of assets has.
    Asset(Box<str>),
}
