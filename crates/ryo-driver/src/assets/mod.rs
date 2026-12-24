//! Owned by T-HT-05 (Assets).

pub mod natives;

use crate::check::View;
use ryo_base::Diagnostic;

/// The pass over the names of assets (§14.9). Nothing is looked at yet.
pub fn check(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
