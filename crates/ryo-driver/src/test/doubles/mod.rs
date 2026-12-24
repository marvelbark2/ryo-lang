//! Owned by T-TL-09 (Test doubles).

pub mod natives;

use crate::check::View;
use ryo_base::Diagnostic;

/// The pass over the test doubles of a program (§29.6(4)). Nothing is looked at yet.
pub fn check(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
