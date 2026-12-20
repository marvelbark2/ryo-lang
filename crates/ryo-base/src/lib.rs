//! Source files and spans, the interner, diagnostics and the code registry
//! (plan ch. 4.2; task T-G-06).
//!
//! This crate is the one model of source positions and diagnostics that
//! every tool shares: the lexer and parser, the checker, the formatter,
//! `ryo fix`, the editor server and the conformance runner. It depends on
//! nothing else in the workspace. Its public API is a frozen contract
//! (plan ch. 7.2): changing it is a task of its own.
//!
//! # The model
//!
//! - A [`SourceDb`] owns every [`SourceFile`] of a check, each with a stable
//!   [`FileId`], its text and a [`LineIndex`]. Files read from disk go
//!   through [`SourceDb::load`], which enforces §2.1(1) (UTF-8, a leading
//!   byte order mark is ignored) and reports violations as diagnostics.
//! - Positions are byte offsets (`u32`) into a file's text. A [`TextRange`]
//!   is a pair of offsets; a [`Span`] is a range that names its file, 12
//!   bytes and `Copy`. Lines and columns ([`Position`]) are computed from
//!   offsets on demand, in UTF-8, UTF-16 or UTF-32 units ([`Encoding`]), so
//!   the editor server and the terminal agree with the parser.
//! - An [`Interner`] maps names to 4-byte [`Symbol`]s.
//! - A [`Diagnostic`] has a registered [`Code`] (which names the rule of the
//!   specification behind it and fixes its [`Severity`]), a primary span, a
//!   message, related spans with messages, hints, and [`Fix`]es made of
//!   [`Edit`]s, as §29.1(2) and plan ch. 4.3 require.
//! - [`render`] writes diagnostics for a terminal, in the layout of Ryo 0.1,
//!   and as JSON with a versioned schema (`docs/diagnostics-json.md`).
//! - [`codes`] holds one constant for each code of `codes/*.toml`, and
//!   [`registry`] checks those files against the specification's rule
//!   registry.
//!
//! # Example
//!
//! ```
//! use ryo_base::{codes, render, Diagnostic, SourceDb, TextRange};
//!
//! let mut db = SourceDb::new();
//! let file = db.add("src/main.ryo", "let s = 1\n").unwrap();
//! let span = db.file(file).span(TextRange::new(4, 5));
//! let d = Diagnostic::new(codes::SRC0001, span, "an example message");
//! assert_eq!(d.rule(), "R-2.1-1");
//! let text = render::terminal_string(&db, &d, render::TerminalOptions::plain());
//! assert!(text.starts_with("error[SRC0001]: an example message\n"));
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod code;
pub mod codes;
mod diagnostic;
mod edit;
mod interner;
mod line_index;
pub mod registry;
pub mod render;
mod source;
mod span;
mod text;

pub use code::{Code, Severity};
pub use diagnostic::{Diagnostic, Related, sort_diagnostics};
pub use edit::{Applicability, Edit, EditError, FileEditError, Fix, apply_edits};
pub use interner::{Interner, Symbol};
pub use line_index::{Encoding, LineIndex, Position, PositionError};
pub use source::{FileId, Loaded, MAX_FILE_LEN, SourceDb, SourceError, SourceFile};
pub use span::Span;
pub use text::TextRange;
