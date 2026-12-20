//! The editor server, answering from the checked program (§29.7).

#![forbid(unsafe_code)]

pub mod actions;
pub mod diagnostics;
pub mod protocol;
pub mod semantic;
