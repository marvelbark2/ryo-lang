//! Writing diagnostics for people and for programs.
//!
//! **Why here.** Every command and the editor server show the same
//! diagnostics; rendering them in the crate that defines them keeps one
//! layout for the terminal and one schema for programs.
//!
//! - [`render_terminal`] writes the layout of Ryo 0.1, with or without
//!   colour ([`TerminalOptions`]).
//! - [`render_json`] writes a JSON document whose schema is versioned
//!   ([`JSON_VERSION`]) and documented in
//!   `crates/ryo-base/docs/diagnostics-json.md`.
//! - [`visible`] gives a text of another kind, such as a path, the form that
//!   texts have in the terminal layout.
//!
//! The first two write to any [`std::fmt::Write`], never touch the
//! environment, and give equal bytes for equal inputs. Lines and columns
//! shown to people count from 1, columns in characters; offsets count bytes
//! from 0 (see [`crate::SourceFile`] for how they relate to the bytes on
//! disk).
//! Wording and layout are implementation-defined (§1.3(1)): tests compare
//! codes and rules, not this text.

mod display;
mod json;
mod terminal;

pub use display::visible;
pub use json::{JSON_FORMAT, JSON_VERSION, json_string, render_json, render_json_diagnostic};
pub use terminal::{TerminalOptions, render_terminal, render_terminal_all, terminal_string};
