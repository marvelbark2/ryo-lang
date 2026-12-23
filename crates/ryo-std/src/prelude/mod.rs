//! Owned by T-SL-05 (The prelude).
//!
//! The files of the library that are written in Ryo, embedded by a fixed
//! list. The check adds them to every program (`ryo_driver::check`), and the
//! names in them become the bodies of the library's entries of kind
//! `prelude`.
//!
//! What stands directly in `std/prelude/` is the prelude's own. A directory
//! there is a module: a file in `std/prelude/mail/` is a part of `std.mail`.

/// A file of the prelude.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreludeFile {
    /// Its path from `std/prelude/`, with `/` between the parts, such as
    /// `mail/queue.ryo`.
    pub path: &'static str,
    /// Its text.
    pub text: &'static str,
}

/// The list. It is empty so far.
pub const FILES: &[PreludeFile] = &[];
