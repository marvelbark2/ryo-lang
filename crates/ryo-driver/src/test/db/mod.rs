//! Owned by T-TL-07 (`ryo test` with a database).

use crate::check::View;
use ryo_base::Diagnostic;

/// The pass over what tests do with the database (§29.6). Nothing is looked at yet.
pub fn check(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
