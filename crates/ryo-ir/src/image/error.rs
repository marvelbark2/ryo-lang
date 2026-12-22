//! Why bytes are not an image, or parts do not make one.

use core::fmt;

use super::section::Section;
use crate::lir::wire::Malformed;

/// Why bytes were refused, and where.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct ImageError {
    /// The byte in the file at which reading stopped. For an entry that was
    /// read and is wrong in itself, where its section begins, or for a
    /// function where it begins.
    ///
    /// The bytes of a plan, and those of the sections that are bytes to this
    /// crate, are read by their owners, who are given these bytes and not
    /// the file. In an error of theirs this counts from the first byte that
    /// they were given: for a plan, from the start of the entry. For a value
    /// that they read and that is wrong in itself, it is where that value
    /// begins, or 0 if they do not know.
    pub at: u64,
    /// The section, if the fault is inside one.
    pub section: Option<Section>,
    /// The number of the entry in its section, where that is known.
    pub entry: Option<u32>,
    /// What is wrong.
    pub kind: ImageErrorKind,
}

/// What is wrong with an image.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum ImageErrorKind {
    /// The bytes do not begin as an image does.
    NotAnImage,
    /// An image of another version of the format.
    Version {
        /// The version that the file states.
        found: u32,
    },
    /// The hash is not that of the bytes: the file is damaged.
    Hash,
    /// The bytes end before the image does.
    Ends,
    /// There are bytes after the end of the image, or after the last entry of
    /// a section.
    Trailing,
    /// A section that this version does not have.
    UnknownSection(u32),
    /// A section that is not there.
    MissingSection(Section),
    /// A section that is there twice.
    RepeatedSection(Section),
    /// A section that stands after one that it comes before.
    SectionOrder(Section),
    /// A value that is not written as the format says.
    Malformed(Malformed),
    /// An index that names nothing.
    Index {
        /// What it should name.
        what: &'static str,
        /// The index.
        found: u64,
    },
    /// Entries that do not fit together.
    Structure(&'static str),
}

impl From<Malformed> for ImageErrorKind {
    fn from(m: Malformed) -> ImageErrorKind {
        ImageErrorKind::Malformed(m)
    }
}

impl fmt::Display for ImageErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageErrorKind::NotAnImage => f.write_str("not a program image"),
            ImageErrorKind::Version { found } => write!(
                f,
                "an image of format {found}, where format {} is read",
                super::VERSION
            ),
            ImageErrorKind::Hash => f.write_str("the hash does not fit: the file is damaged"),
            ImageErrorKind::Ends => f.write_str("the file ends too soon"),
            ImageErrorKind::Trailing => f.write_str("bytes after the end"),
            ImageErrorKind::UnknownSection(n) => write!(f, "unknown section {n}"),
            ImageErrorKind::MissingSection(s) => write!(f, "no section `{s}`"),
            ImageErrorKind::RepeatedSection(s) => write!(f, "a second section `{s}`"),
            ImageErrorKind::SectionOrder(s) => write!(f, "section `{s}` out of its order"),
            ImageErrorKind::Malformed(m) => write!(f, "{m}"),
            ImageErrorKind::Index { what, found } => write!(f, "there is no {what} {found}"),
            ImageErrorKind::Structure(what) => f.write_str(what),
        }
    }
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}", self.at)?;
        if let Some(s) = self.section {
            write!(f, ", section `{s}`")?;
        }
        if let Some(n) = self.entry {
            write!(f, ", entry {n}")?;
        }
        write!(f, ": {}", self.kind)
    }
}

impl std::error::Error for ImageError {}

/// Which part of an image is wrong, and why.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct PartError {
    /// Where the part belongs.
    pub section: Section,
    /// Its number there.
    pub entry: u32,
    /// What is wrong with it.
    pub kind: ImageErrorKind,
}

impl fmt::Display for PartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "section `{}`, entry {}: {}",
            self.section, self.entry, self.kind
        )
    }
}

impl std::error::Error for PartError {}
