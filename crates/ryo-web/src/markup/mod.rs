//! Values of `html`: how they are made, read, compared and written (§14.3,
//! §14.6, §14.8).
//!
//! | Who | Uses |
//! |---|---|
//! | a back end | [`Markup`], a plan of the image that is run with [`Operands`] |
//! | a native that makes markup | [`Builder`] |
//! | a response | [`Html`], and [`DOCTYPE`] before a document |
//! | whoever needs the text with its parts in it | [`write()`] |
//! | whoever sends a page piece by piece | [`Html::part`], [`argument`], [`fallback`] |
//! | the table of types | [`HTML_HOOKS`], and what [`natives`] has |
//!
//! # A value is its text
//!
//! An `html` is written while it is made. Its body holds one text, in which
//! everything is escaped already, and a list of the deferred parts, each with
//! the place in the text where it belongs. So a page without parts is sent as it
//! lies there, two pages are compared as two texts, and nothing about escapes is
//! left for later, when nobody knows any more where a text came from.
//!
//! The price is paid by level. An `html` that is inserted has its bytes copied
//! to where it goes, and once more by each component around that one. A loop
//! that wraps what it had before is therefore quadratic (*interim*); one that
//! makes a list, and inserts the list, is not.
//!
//! The buffer of [`Markup::build`] is on the heap of Rust, because an object of
//! a region says how long it is before it is filled. A run takes: the buffer,
//! which begins at the length of the constants and some more for each hole; the
//! object; and, if a value is neither a text nor an address, one more buffer
//! for the digits of all such values. Lists in lists need a list of those that
//! are open, and each deferred part a few small ones. Nothing else allocates:
//! escapes go straight from the value into the buffer.
//!
//! A hole that takes a list first adds up what its elements say of their
//! lengths, and takes that much room at once. So a list that refers to one long
//! text again and again is refused before any of it is copied, and as soon as
//! the sum is too much.
//!
//! # Safety from what a program inserts
//!
//! [`Markup::new`] decides by the types which holes there are, and refuses a
//! plan in which a type stands where it must not. [`Markup::build`] asks again:
//! a value that is not of the type in its plan ends the run with the fault
//! `internal`, and nothing of that page is left. There is one table of escapes
//! for all of it, which only a constant and a `Raw` between tags pass by. The
//! types `html` and `Raw` are known by their hooks, [`HTML_HOOKS`] and
//! [`RAW_HOOKS`], and nothing else is taken for one of them.
//!
//! One thing is believed: that the text of an `html` is UTF-8. It is, unless a
//! native made the body by hand. To ask at each level would cost a walk over all
//! of the page. So [`Html`] asks before it gives a `str`, while [`write()`] and
//! markup around it copy the bytes that are there.
//!
//! # What a plan has to promise
//!
//! Neither function reads HTML. A constant and the name of an attribute are
//! written as they stand in the plan, and a plan in which one of them is wrong
//! is not refused: it gives a page that is broken, or one that a visitor can
//! write scripts into. So whoever makes a plan answers for the following.
//!
//! - **Tags are whole.** What a constant begins (a tag, a value in quotes, a
//!   comment, a reference such as `&copy;`) ends in the same constant, except for
//!   a start tag with holes for attributes. An element that a plan opens is
//!   closed by that plan.
//! - **An attribute stands in a start tag**, right behind the name of the element
//!   or another attribute, and a blank or a `>` comes after it.
//! - **Everything else stands between tags**: a hole of content, markup, a
//!   deferred part. Behind `<p ` a text would become attributes, for a blank and a
//!   `=` have no escape. In a comment, in `script`, in `style` and wherever else a
//!   browser does not read `&lt;` as a character, the escapes are the wrong ones.
//!   In `title` and `textarea` it does, but tags are text there: they take texts
//!   and no markup.
//! - **The name of an attribute** is a name: not empty, in lower case, without
//!   blanks, control characters, quotes, `=`, `/`, `<` and `>`. No tag has a
//!   name twice, whether from constants or from holes. A browser would keep the
//!   first and drop the other.
//! - **The kind of an attribute fits its name.** The kinds decide which types are
//!   taken, and nobody looks at the name again. A `str` as
//!   [`Plain`](ryo_plan::markup::AttributeKind::Plain) in `onclick` runs as a
//!   script, however well it is escaped, and in `href` it can be a `javascript:`
//!   address.
//! - **A form with an [`Action`](ryo_plan::markup::AttributeKind::Action)** has
//!   `method="post"` among its constants.
//! - **[`document`](ryo_plan::markup::MarkupPlan::document)** is true for a page
//!   that begins with the tag `html`, and for no other.
//!
//! # Deferred parts
//!
//! A part keeps counts of its arguments and of its fallback, and is evaluated by
//! [`crate::deferred::in_place`] when somebody writes the value: [`write()`] and
//! the hook for JSON. What a part gives is written where it stands and can have
//! parts again; those that are open are a list, so no page is too deep for the
//! native stack. While a write waits it holds counts, the output and numbers,
//! and whoever drops it gives all of them back.
//!
//! Two parts are equal if they stand at the same place, are of the same
//! component by its name and its function, and have equal arguments
//! (§14.8(9)). The function is asked because the instances of one component
//! with type parameters share the name; their arguments have other types, and to
//! compare those is an error (*interim*). What stands in for a part that fails
//! is not looked at (*interim*).
//!
//! # Interim readings
//!
//! Where the specification says nothing yet, this module does as follows.
//!
//! - Whether a value is a document is a mark on it that comes from the plan and
//!   goes along with the first thing that is written. It is never read out of
//!   the text, so a page that begins with a `Raw` is none. Equality does
//!   not see it.
//! - A text without characters is a value: `title=""`, and `class=""` for a list
//!   without classes. Classes that are empty are joined as others are.
//! - The address of a form is never `null`, nor is a fallback. An address that
//!   ends with its `?` gets no `&` before the method.
//! - Lists between tags can be in lists, with `null` anywhere.
//! - No character but the four is changed, though a parser of HTML reads some of
//!   the others as something else, such as CR and NUL.
//! - Markup that would be longer than a `str` can be is the fault `overflow`.
//!
//! # Alternatives rejected
//!
//! - **A tree of nodes**, written at the end: an object or more for each
//!   element, all of them walked again by every hook, and the escapes made
//!   where the types are gone.
//! - **References to the constants of the plan** in place of copies. A hook has
//!   no context to look them up in, a value would not leave its image, and
//!   equality would have to compare pieces that are cut in different places.
//! - **References to the markup inside**, so that wrapping costs the same at any
//!   length. A page would be a graph of objects, and to compare two of
//!   them, or to send one, would be a walk again. Pages are sent more often than
//!   they are wrapped.
//! - **The text as a `str` in a slot of the body.** That is one object more for
//!   each value, and one more step to its bytes.
//! - **A first pass that measures**, to write into the object at once. It reads
//!   every value and finds every escape twice, to save one copy of the result,
//!   which is the cheapest step of all.
//! - **A buffer that a worker keeps** between runs. It saves an allocation, and
//!   has to be found, given back after a panic, and shrunk after one large page.
//! - **`Raw` as a handle**, with its text on the heap of Rust. A handle belongs
//!   to a task, so a module could not make one at its top, nor keep it.
//! - **`Html` as an enum**, of a value with parts and one without: whoever does
//!   not care would have to match all the same. [`Html::whole`] answers it.
//! - **Parts evaluated by the hooks of the runtime**, with a context for each
//!   hook. Only writing needs one, and has it.

mod body;
mod draft;
mod escape;
pub mod natives;
mod plan;
mod raw;
#[cfg(test)]
mod tests;
mod write;

use ryo_rt::abi::{Fault, FaultKind};
use ryo_rt::desc::OwnerHooks;

pub use body::{Html, Part, argument, fallback};
pub use draft::Builder;
pub use plan::{Markup, Operands};
pub use raw::{RAW_HOOKS, new_raw};
pub use write::write;

/// The hooks of the type `html`: give them to its descriptor, and to no other.
pub static HTML_HOOKS: OwnerHooks = OwnerHooks::slots()
    .with_equality(body::equal, body::hash)
    .with_write(write::hook);

/// What a response writes before markup that is a document (§14.8(7)), with its
/// line feed.
pub const DOCTYPE: &str = "<!doctype html>\n";

/// The fault for what the checker, the compiler or a host should have prevented.
fn internal(message: impl Into<std::borrow::Cow<'static, str>>) -> Fault {
    Fault::new(FaultKind::Internal, message)
}
