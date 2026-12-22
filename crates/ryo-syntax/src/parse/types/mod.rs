//! Types (§3.4). Owned by T-FE-03 (Parser: programs and declarations).
//!
//! The functions here keep the laws of [`super::recover`]. Each asks
//! [`super::recover::stood_in`] first, before it chooses a form.
//!
//! # Lists
//!
//! At least one element: type arguments, the arguments of a refinement, the
//! entries of a type projection. No separator after the last element: type
//! arguments, a refinement, the types in the parentheses of a function type.
//! The members of a record type may be none.

use super::Parser;
use super::recover::unlanded::{Missing, unlanded};
use crate::token::TokenSource;

/// `type` (§3.4), read in [`crate::token::LexContext::Type`].
///
/// It ends before `=`, `in`, `{`, `,`, `)` and a word that follows the type
/// in a table. Counts one level of nesting, and one for each type projection
/// inside another. What begins no other form is read by [`type_name`].
pub fn ty<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Type)
}

/// `type_name` (§3.4): a built-in type's word, or [`qual_upper`]. It reads no
/// type arguments, refinement or `?` after the name.
///
/// A module may be called `id` or `time`: a `LOWER` with a `.` after it
/// begins a qualified name, a built-in type's word too, unless a `{` follows
/// the `.` (white space inside `.{`). A reserved word or `_` is reported by
/// [`super::recover::name`], as a name in the place of an `UPPER`.
pub fn type_name<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::TypeName)
}

/// `qual_upper` (§3.3): a name that begins with a capital letter, with the
/// module before it if there is one. A `(` after it is the caller's.
///
/// Where a `LOWER` may also be a name by itself, as in a pattern, the caller
/// looks ahead for the `.` after it before it calls this.
pub fn qual_upper<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::TypeName)
}
