//! Markup (§3.7). Owned by T-FE-05 (Parser: markup).
//!
//! The functions here keep the laws of [`super::recover`].
//!
//! # End tags
//!
//! An end tag, and `</>`, closes the innermost open element or fragment,
//! whatever its name, in the lexer and in the parser core alike. So the
//! element ends there even if the name is another's, and what follows is its
//! parent's. One end tag closes nothing, that of a void element: it is an
//! error among the children, which go on after it.
//!
//! The rules: another name breaks §3.7(2), the end tag of a void element
//! breaks §2.10, and an element with no end tag when the file ends breaks
//! §3.7(1). Where there is no name to compare (`</>` for an element, `</ >`,
//! any end tag for a fragment) the text fits no production.
//!
//! An end tag that does not fit but has the name of an element further out,
//! as in `<ul><li>a</ul>`, shows that one before it was forgotten.
//! [`super::recover::outer_end_tag`] knows the open elements, those outside a
//! hole too, and then takes the rest of the file, so that one mistake stays
//! one. Call it for each end tag that has a name and does not fit, where a
//! fragment is open too, once the mistake is reported and the name consumed.
//!
//! To compare names, take the range of a name from its own tokens: white
//! space may stand after the `</`. Two names are the same only if they are
//! written alike, capitals included; only the tables of void and raw-text
//! elements ignore case. A token
//! that the lexer rejects after it, as in `<p 1a="b">`, is consumed by the
//! first look past the name.

use super::Parser;
use super::recover::unlanded::{Missing, unlanded};
use crate::token::TokenSource;

/// `markup` (§3.7), at its `TAG_START` or `FRAGMENT_START`, which the lexer
/// makes only in [`crate::token::LexContext::Operand`]; to the end of its end
/// tag, or of its one tag when it has no content. What follows is the
/// caller's, a suffix included.
///
/// Counts no level of nesting for itself, since the [`super::expr`] around
/// it has counted, and one for each element or fragment inside another.
pub fn markup<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Markup)
}
