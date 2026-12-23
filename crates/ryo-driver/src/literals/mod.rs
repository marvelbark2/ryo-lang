//! Owned by T-SE-08 (Literals, constants and top-level bindings).

use crate::check::View;
use ryo_base::Diagnostic;

/// The pass over literals that name a zone, a format or a pattern. Nothing is looked at yet.
pub fn check(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
