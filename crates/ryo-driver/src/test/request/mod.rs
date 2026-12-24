//! Owned by T-CF-04 (Request harness and the web suite).

pub mod natives;

use crate::check::View;
use ryo_base::Diagnostic;

/// The pass over the simulated requests of tests (§29.6(4)). Nothing is looked at yet.
pub fn check(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
