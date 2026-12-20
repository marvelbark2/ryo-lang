//! The source database: every file of a check, with its text and lines.

use crate::{
    Diagnostic, Edit, Encoding, FileEditError, LineIndex, Position, PositionError, Span, TextRange,
    codes,
};
use rustc_hash::FxHashMap;
use std::fmt;
use std::num::NonZeroU32;

/// The longest text, in bytes, a source file may hold: 4 GiB − 1, the most
/// a `u32` offset can address. §1.4 requires at least 4 MiB; a longer file is
/// rejected with [`codes::SRC0002`]. This is the documented limit of §1.4.
pub const MAX_FILE_LEN: u32 = u32::MAX;

const BOM: &str = "\u{FEFF}";

/// The identity of a file within one [`SourceDb`].
///
/// **Why an index.** Identity is the position at which the file was added,
/// so a `FileId` is 4 bytes, compares in one instruction, and indexes side
/// tables directly ([`FileId::index`]). It stays the same when the file's
/// text is replaced ([`SourceDb::set_text`]), which is what the editor server
/// needs between keystrokes. A `FileId` means nothing outside the database
/// that issued it. Inside it is never zero, so `Option<FileId>` and
/// `Option<Span>` cost nothing extra.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(NonZeroU32);

impl FileId {
    /// The file's position in its database, from 0, for indexing side tables.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }

    fn from_index(index: usize) -> Option<FileId> {
        let raw = u32::try_from(index.checked_add(1)?).ok()?;
        NonZeroU32::new(raw).map(FileId)
    }
}

impl fmt::Debug for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FileId({})", self.index())
    }
}

/// Why the database refused a request.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceError {
    /// A file with this name is already in the database.
    DuplicateName {
        /// The name.
        name: String,
        /// The file that has it.
        existing: FileId,
    },
    /// The text is longer than [`MAX_FILE_LEN`].
    TooLarge {
        /// The file's name.
        name: String,
        /// The text's length in bytes.
        len: usize,
    },
    /// The file is not in this database.
    UnknownFile {
        /// The file.
        file: FileId,
    },
    /// The database already holds `u32::MAX` files.
    TooManyFiles,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SourceError::DuplicateName { name, .. } => {
                write!(f, "a file named {name:?} is already in the source database")
            }
            SourceError::TooLarge { name, len } => write!(
                f,
                "{name}: the text holds {len} bytes, more than the limit of {MAX_FILE_LEN}"
            ),
            SourceError::UnknownFile { file } => {
                write!(f, "{file:?} is not in this source database")
            }
            SourceError::TooManyFiles => write!(f, "the source database is full"),
        }
    }
}

impl std::error::Error for SourceError {}

/// The result of [`SourceDb::load`]: the file, always added, and the
/// diagnostics its bytes produced (none for a valid UTF-8 file).
#[derive(Debug)]
#[non_exhaustive]
pub struct Loaded {
    /// The file.
    pub file: FileId,
    /// [`codes::SRC0001`] for each run of invalid UTF-8, or one
    /// [`codes::SRC0002`] for a file longer than [`MAX_FILE_LEN`].
    pub diagnostics: Vec<Diagnostic>,
}

/// One file: its name, its text and its lines.
///
/// **Text and the bytes on disk.** The text is what every tool sees, and
/// every offset counts in it. It differs from the file's bytes in two
/// documented ways, both from §2.1(1):
///
/// - A leading byte order mark is removed ([`SourceFile::has_bom`]), so
///   offset `o` of the text is byte `o + 3` of the file, and lines and
///   columns agree with an editor, which hides the mark too. A tool that
///   writes the file back (`ryo fmt`, `ryo fix`) writes the mark first.
/// - Each run of invalid UTF-8 (consecutive invalid sequences with no valid
///   character between them) is replaced by one U+FFFD
///   ([`SourceFile::had_invalid_utf8`]) so that the rest of the file can be
///   checked (§29.1(3)). Such a text no longer maps onto the file's bytes,
///   and no tool may write the file back from it.
///
/// The name is the file's identity for people and for ordering output: a
/// path relative to the package root, `ryo.toml`, or a name for a virtual
/// file (an editor buffer, a documentation block). Names are unique within a
/// database.
#[derive(Clone)]
pub struct SourceFile {
    id: FileId,
    name: Box<str>,
    text: String,
    has_bom: bool,
    had_invalid_utf8: bool,
    lines: LineIndex,
}

impl SourceFile {
    /// The file's identity in its database.
    #[inline]
    #[must_use]
    pub fn id(&self) -> FileId {
        self.id
    }

    /// The file's name.
    #[inline]
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The file's text, without a leading byte order mark.
    #[inline]
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The length of the text in bytes.
    #[inline]
    #[must_use]
    pub fn len(&self) -> u32 {
        self.lines.len()
    }

    /// Whether the text is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether the file began with a byte order mark, which the text omits.
    #[inline]
    #[must_use]
    pub fn has_bom(&self) -> bool {
        self.has_bom
    }

    /// Whether the file's bytes were not valid UTF-8, so that the text holds
    /// one U+FFFD in place of each invalid run (or, for a file over the limit
    /// of [`SourceDb::load`], is empty) and must not be written back.
    #[inline]
    #[must_use]
    pub fn had_invalid_utf8(&self) -> bool {
        self.had_invalid_utf8
    }

    /// The index of the text's lines.
    #[inline]
    #[must_use]
    pub fn line_index(&self) -> &LineIndex {
        &self.lines
    }

    /// The number of lines; at least 1.
    #[inline]
    #[must_use]
    pub fn line_count(&self) -> u32 {
        self.lines.line_count()
    }

    /// The content of `line` (from 0), without its terminator.
    #[must_use]
    pub fn line_text(&self, line: u32) -> Option<&str> {
        let range = self.lines.line_range(line)?;
        Some(&self.text[range.to_usize()])
    }

    /// The text of `range`, if it lies within the text on character boundaries.
    #[must_use]
    pub fn slice(&self, range: TextRange) -> Option<&str> {
        self.text.get(range.to_usize())
    }

    /// The span of `range` in this file.
    #[inline]
    #[must_use]
    pub fn span(&self, range: TextRange) -> Span {
        Span::new(self.id, range)
    }

    /// The span of the whole text.
    #[inline]
    #[must_use]
    pub fn full_span(&self) -> Span {
        Span::new(self.id, TextRange::new(0, self.len()))
    }

    /// The position of `offset`; see [`LineIndex::position`].
    ///
    /// # Errors
    ///
    /// As [`LineIndex::position`].
    pub fn position(&self, offset: u32, encoding: Encoding) -> Result<Position, PositionError> {
        self.lines.position(offset, encoding)
    }

    /// The offset of `position`; see [`LineIndex::offset`].
    ///
    /// # Errors
    ///
    /// As [`LineIndex::offset`].
    pub fn offset(&self, position: Position, encoding: Encoding) -> Result<u32, PositionError> {
        self.lines.offset(position, encoding)
    }
}

impl fmt::Debug for SourceFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceFile")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("len", &self.text.len())
            .field("lines", &self.lines.line_count())
            .field("has_bom", &self.has_bom)
            .field("had_invalid_utf8", &self.had_invalid_utf8)
            .finish()
    }
}

/// Every source file of a check.
///
/// **Why one database.** Spans hold only a [`FileId`]; whoever renders or
/// converts a span asks the database for the file's name, text and lines.
/// The driver builds one database for a check and the editor server keeps
/// one per workspace, replacing a file's text as the user types
/// ([`SourceDb::set_text`]) under a stable `FileId`. Files are never
/// removed, so a `FileId` never dangles.
///
/// **A long-lived database** (the editor server's) has no way to drop or
/// rename a file, and a name is taken for good: [`SourceDb::add`] of a name
/// already present fails with [`SourceError::DuplicateName`]. The intended
/// pattern is:
///
/// - a file whose text changes, or that is deleted and created again under
///   the same name, keeps its entry: look it up with [`SourceDb::find`] and
///   replace its text with [`SourceDb::set_text`];
/// - a file that is deleted or renamed away keeps its stale entry; the
///   caller, which knows which names belong to the package, leaves it out of
///   the check (and may empty its text), and a new name is a new file;
/// - where stale entries matter, build a fresh database for each check, as
///   the driver does.
///
/// **Editor buffers and the byte order mark.** [`SourceDb::add`] and
/// [`SourceDb::set_text`] remove a leading U+FEFF too, so every offset,
/// line and column of the file counts from after it. A client whose buffer
/// does keep a leading U+FEFF counts it as one character of line 0: its
/// columns on line 0 are larger by 1 in UTF-16 and UTF-32 and by 3 in UTF-8.
/// Text given to `add` or `set_text` sets [`SourceFile::has_bom`] exactly
/// when it began with U+FEFF, so the editor server can tell such a buffer
/// apart and correct for it.
///
/// Lookup by id is an index; lookup by name is a hash probe. Iteration is in
/// the order files were added, which the caller makes deterministic.
#[derive(Default)]
pub struct SourceDb {
    files: Vec<SourceFile>,
    by_name: FxHashMap<Box<str>, FileId>,
}

impl SourceDb {
    /// An empty database.
    #[must_use]
    pub fn new() -> SourceDb {
        SourceDb::default()
    }

    /// Adds a file whose text the caller already has, such as an editor
    /// buffer or a generated file. A leading U+FEFF is removed and recorded,
    /// as [`SourceDb::load`] does.
    ///
    /// # Errors
    ///
    /// [`SourceError::DuplicateName`], [`SourceError::TooLarge`],
    /// [`SourceError::TooManyFiles`].
    pub fn add(
        &mut self,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<FileId, SourceError> {
        let name = name.into();
        self.check_new_name(&name)?;
        let mut text = text.into();
        let has_bom = strip_bom(&mut text);
        if text.len() > MAX_FILE_LEN as usize {
            return Err(SourceError::TooLarge {
                name,
                len: text.len(),
            });
        }
        self.push(name, text, has_bom, false)
    }

    /// Adds a file from its bytes, as read from disk, enforcing §2.1(1).
    ///
    /// The file is always added, so its diagnostics have somewhere to point:
    ///
    /// - A leading byte order mark is removed and recorded.
    /// - Each run of invalid UTF-8 becomes one U+FFFD in the text and one
    ///   [`codes::SRC0001`] diagnostic on it, whose message gives the bytes
    ///   and their offset in the file.
    /// - A text longer than [`MAX_FILE_LEN`] (counted after the two steps
    ///   above) is replaced by an empty text and one [`codes::SRC0002`]
    ///   diagnostic at offset 0, and no [`codes::SRC0001`]: there is no text
    ///   left to point into. [`SourceFile::has_bom`] and
    ///   [`SourceFile::had_invalid_utf8`] still describe the bytes.
    ///
    /// The cost is one validation pass over the bytes, plus one copy if the
    /// bytes are invalid or begin with a byte order mark.
    ///
    /// # Errors
    ///
    /// [`SourceError::DuplicateName`], [`SourceError::TooManyFiles`].
    pub fn load(&mut self, name: impl Into<String>, bytes: Vec<u8>) -> Result<Loaded, SourceError> {
        self.load_with_limit(name.into(), bytes, MAX_FILE_LEN as usize)
    }

    /// [`SourceDb::load`] with the text limit as a parameter, so that the
    /// [`codes::SRC0002`] branch can be tested without a 4 GiB text. `load`
    /// passes [`MAX_FILE_LEN`]; `limit` must not exceed it.
    fn load_with_limit(
        &mut self,
        name: String,
        bytes: Vec<u8>,
        limit: usize,
    ) -> Result<Loaded, SourceError> {
        debug_assert!(limit <= MAX_FILE_LEN as usize);
        self.check_new_name(&name)?;
        let has_bom = bytes.starts_with(BOM.as_bytes());
        // Taken from validation, not from the recorded runs: `decode_lossy`
        // records a run only while its range fits in `u32`, so a text over
        // the limit may hold invalid bytes and no recorded run.
        let (text, runs, had_invalid_utf8) = match String::from_utf8(bytes) {
            Ok(mut text) => {
                strip_bom(&mut text);
                (text, Vec::new(), false)
            }
            Err(e) => {
                let bytes = e.into_bytes();
                let skip = if has_bom { BOM.len() } else { 0 };
                let (text, runs) = decode_lossy(&bytes[skip..], skip);
                (text, runs, true)
            }
        };
        if text.len() > limit {
            let len = text.len();
            let file = self.push(name, String::new(), has_bom, had_invalid_utf8)?;
            let message = format!(
                "this file holds {len} bytes of text, more than the limit of {limit} bytes"
            );
            let diagnostic = Diagnostic::new(codes::SRC0002, Span::empty(file, 0), message);
            return Ok(Loaded {
                file,
                diagnostics: vec![diagnostic],
            });
        }
        let file = self.push(name, text, has_bom, had_invalid_utf8)?;
        let diagnostics = runs.iter().map(|run| run.diagnostic(file)).collect();
        Ok(Loaded { file, diagnostics })
    }

    /// Replaces the text of `file`, keeping its id and name. A leading
    /// U+FEFF is removed and recorded. Spans into the old text are stale
    /// afterwards; the caller recomputes them.
    ///
    /// # Errors
    ///
    /// [`SourceError::UnknownFile`], [`SourceError::TooLarge`].
    pub fn set_text(&mut self, file: FileId, text: impl Into<String>) -> Result<(), SourceError> {
        let Some(entry) = self.files.get_mut(file.index()) else {
            return Err(SourceError::UnknownFile { file });
        };
        let mut text = text.into();
        let has_bom = strip_bom(&mut text);
        if text.len() > MAX_FILE_LEN as usize {
            return Err(SourceError::TooLarge {
                name: entry.name.to_string(),
                len: text.len(),
            });
        }
        entry.lines = LineIndex::new(&text);
        entry.text = text;
        entry.has_bom = has_bom;
        entry.had_invalid_utf8 = false;
        Ok(())
    }

    /// The file `file`.
    ///
    /// # Panics
    ///
    /// If `file` was not issued by this database.
    #[inline]
    #[must_use]
    pub fn file(&self, file: FileId) -> &SourceFile {
        match self.files.get(file.index()) {
            Some(f) => f,
            None => panic!("SourceDb::file: {file:?} is not in this database"),
        }
    }

    /// The file `file`, if it is in this database.
    #[inline]
    #[must_use]
    pub fn get(&self, file: FileId) -> Option<&SourceFile> {
        self.files.get(file.index())
    }

    /// The file named `name`, if any.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<FileId> {
        self.by_name.get(name).copied()
    }

    /// The number of files.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the database holds no file.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Every file, in the order they were added.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &SourceFile> {
        self.files.iter()
    }

    /// Applies `edits`, which may touch several files, and returns the new
    /// text of each file touched, ordered by [`FileId`]. The database is not
    /// changed; the caller writes the texts out or passes them to
    /// [`SourceDb::set_text`].
    ///
    /// Within one file the edits must not overlap; see [`crate::apply_edits`]
    /// for the exact rule and for the order of insertions at one offset.
    ///
    /// # Errors
    ///
    /// The first file whose edits cannot be applied, with the reason.
    pub fn apply_edits(&self, edits: &[Edit]) -> Result<Vec<(FileId, String)>, FileEditError> {
        let mut order: Vec<usize> = (0..edits.len()).collect();
        order.sort_by_key(|&i| edits[i].span.file);
        let mut out = Vec::new();
        let mut rest = &order[..];
        while let Some(&first) = rest.first() {
            let file = edits[first].span.file;
            let count = rest
                .iter()
                .take_while(|&&i| edits[i].span.file == file)
                .count();
            let (group, tail) = rest.split_at(count);
            rest = tail;
            let Some(source) = self.get(file) else {
                return Err(FileEditError {
                    file,
                    error: crate::EditError::UnknownFile,
                });
            };
            let pairs: Vec<(TextRange, &str)> = group
                .iter()
                .map(|&i| (edits[i].span.range, edits[i].replacement.as_str()))
                .collect();
            let text = crate::apply_edits(source.text(), &pairs)
                .map_err(|error| FileEditError { file, error })?;
            out.push((file, text));
        }
        Ok(out)
    }

    fn check_new_name(&self, name: &str) -> Result<(), SourceError> {
        match self.by_name.get(name) {
            Some(&existing) => Err(SourceError::DuplicateName {
                name: name.to_owned(),
                existing,
            }),
            None => Ok(()),
        }
    }

    fn push(
        &mut self,
        name: String,
        text: String,
        has_bom: bool,
        had_invalid_utf8: bool,
    ) -> Result<FileId, SourceError> {
        let id = FileId::from_index(self.files.len()).ok_or(SourceError::TooManyFiles)?;
        let name: Box<str> = name.into();
        self.by_name.insert(name.clone(), id);
        let lines = LineIndex::new(&text);
        self.files.push(SourceFile {
            id,
            name,
            text,
            has_bom,
            had_invalid_utf8,
            lines,
        });
        Ok(id)
    }
}

impl fmt::Debug for SourceDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.files.iter().map(|file| file.name()))
            .finish()
    }
}

/// Removes a leading U+FEFF; reports whether there was one.
fn strip_bom(text: &mut String) -> bool {
    if text.starts_with(BOM) {
        text.drain(..BOM.len());
        true
    } else {
        false
    }
}

/// A run of invalid UTF-8: consecutive invalid sequences with no valid
/// character between them.
struct InvalidRun {
    /// The one U+FFFD standing for the run, in the decoded text.
    range: TextRange,
    /// The offset of the run's first byte in the file, byte order mark included.
    file_offset: usize,
    /// The run's first bytes, for the message.
    shown: Vec<u8>,
    /// The number of bytes in the run.
    len: usize,
}

impl InvalidRun {
    const SHOWN: usize = 8;

    fn diagnostic(&self, file: FileId) -> Diagnostic {
        let mut bytes = String::new();
        for (i, b) in self.shown.iter().enumerate() {
            if i > 0 {
                bytes.push(' ');
            }
            bytes.push_str(&format!("0x{b:02X}"));
        }
        if self.len > self.shown.len() {
            bytes.push_str(" …");
        }
        let what = if self.len == 1 {
            "the byte".to_owned()
        } else {
            format!("the {} bytes", self.len)
        };
        Diagnostic::new(
            codes::SRC0001,
            Span::new(file, self.range),
            format!(
                "invalid UTF-8: {what} {bytes} at offset {} of the file",
                self.file_offset
            ),
        )
        .with_hint("a source file must be UTF-8 text; the invalid bytes are shown as U+FFFD")
    }
}

/// Decodes `bytes` (which start at offset `base` of the file), replacing
/// each run of invalid UTF-8 by one U+FFFD, and records the runs. A run is a
/// maximal sequence of invalid chunks (as `<[u8]>::utf8_chunks` splits them)
/// with no valid character between them, so `a\xFF\xFEb` decodes to
/// `a\u{FFFD}b` with one run of two bytes. This differs from
/// `String::from_utf8_lossy`, which writes one U+FFFD per invalid chunk.
/// Ranges are recorded only while they fit in `u32`; a text that does not fit
/// is rejected by the caller.
///
/// One pass over the bytes. Each run of `k >= 1` bytes becomes 3 bytes and
/// runs are separated by valid text, so the text holds at most
/// `2 * bytes.len() + 1` bytes.
fn decode_lossy(bytes: &[u8], base: usize) -> (String, Vec<InvalidRun>) {
    let mut text = String::with_capacity(bytes.len() + 16);
    let mut runs: Vec<InvalidRun> = Vec::new();
    let mut file_offset = base;
    // Whether the last chunk ended inside a run, whose U+FFFD is in the text.
    let mut in_run = false;
    // Whether that run is recorded as the last element of `runs`.
    let mut recorded = false;
    for chunk in bytes.utf8_chunks() {
        let valid = chunk.valid();
        if !valid.is_empty() {
            text.push_str(valid);
            file_offset += valid.len();
            in_run = false;
        }
        let invalid = chunk.invalid();
        if invalid.is_empty() {
            continue;
        }
        if !in_run {
            let start = text.len();
            text.push('\u{FFFD}');
            in_run = true;
            recorded = false;
            if let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(text.len())) {
                runs.push(InvalidRun {
                    range: TextRange::new(start, end),
                    file_offset,
                    shown: Vec::with_capacity(InvalidRun::SHOWN.min(invalid.len())),
                    len: 0,
                });
                recorded = true;
            }
        }
        if recorded && let Some(run) = runs.last_mut() {
            let room = InvalidRun::SHOWN.saturating_sub(run.shown.len());
            run.shown.extend(invalid.iter().take(room));
            run.len += invalid.len();
        }
        file_offset += invalid.len();
    }
    (text, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_find_and_read() {
        let mut db = SourceDb::new();
        let a = db.add("src/a.ryo", "let x = 1\nlet y = 2\n").unwrap();
        let b = db.add("ryo.toml", "[package]\n").unwrap();
        assert_eq!((a.index(), b.index()), (0, 1));
        assert_eq!(db.find("ryo.toml"), Some(b));
        assert_eq!(db.find("nope"), None);
        assert_eq!(db.len(), 2);
        let f = db.file(a);
        assert_eq!(f.name(), "src/a.ryo");
        assert_eq!(f.line_count(), 3);
        assert_eq!(f.line_text(1), Some("let y = 2"));
        assert_eq!(f.slice(TextRange::new(4, 5)), Some("x"));
        assert_eq!(f.full_span(), Span::new(a, TextRange::new(0, 20)));
        assert_eq!(f.position(14, Encoding::Utf16), Ok(Position::new(1, 4)));
        assert_eq!(f.offset(Position::new(1, 4), Encoding::Utf16), Ok(14));
        assert_eq!(
            db.iter().map(SourceFile::name).collect::<Vec<_>>(),
            ["src/a.ryo", "ryo.toml"]
        );
        assert_eq!(format!("{db:?}"), r#"["src/a.ryo", "ryo.toml"]"#);
    }

    #[test]
    fn names_are_unique() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "").unwrap();
        assert_eq!(
            db.add("a.ryo", "x"),
            Err(SourceError::DuplicateName {
                name: "a.ryo".to_owned(),
                existing: a
            })
        );
        assert!(matches!(
            db.load("a.ryo", Vec::new()),
            Err(SourceError::DuplicateName { .. })
        ));
    }

    #[test]
    fn a_byte_order_mark_is_removed_and_remembered() {
        let mut db = SourceDb::new();
        let loaded = db.load("a.ryo", b"\xEF\xBB\xBFlet x".to_vec()).unwrap();
        let f = db.file(loaded.file);
        assert!(loaded.diagnostics.is_empty());
        assert!(f.has_bom());
        assert_eq!(f.text(), "let x");
        assert_eq!(f.position(4, Encoding::Utf16), Ok(Position::new(0, 4)));
        let b = db.add("b.ryo", "\u{FEFF}x").unwrap();
        assert!(db.file(b).has_bom());
        assert_eq!(db.file(b).text(), "x");
        // Only a leading mark is removed.
        let c = db.add("c.ryo", "x\u{FEFF}").unwrap();
        assert!(!db.file(c).has_bom());
        assert_eq!(db.file(c).len(), 4);
    }

    #[test]
    fn invalid_utf8_is_diagnosed_and_replaced() {
        let mut db = SourceDb::new();
        // "a", an invalid byte, "b", a truncated sequence then an invalid
        // byte (one run of two sequences, so one U+FFFD), "c".
        let bytes = b"\xEF\xBB\xBFa\xFFb\xE2\x82\xFEc".to_vec();
        let loaded = db.load("bad.ryo", bytes).unwrap();
        let f = db.file(loaded.file);
        assert!(f.had_invalid_utf8());
        assert!(f.has_bom());
        assert_eq!(f.text(), "a\u{FFFD}b\u{FFFD}c");
        let d = &loaded.diagnostics;
        assert_eq!(d.len(), 2);
        assert!(
            d.iter()
                .all(|d| d.code() == codes::SRC0001 && d.rule() == "R-2.1-1")
        );
        assert_eq!(d[0].span(), Span::new(loaded.file, TextRange::new(1, 4)));
        assert_eq!(
            d[0].message(),
            "invalid UTF-8: the byte 0xFF at offset 4 of the file"
        );
        assert_eq!(d[1].span(), Span::new(loaded.file, TextRange::new(5, 8)));
        assert_eq!(
            d[1].message(),
            "invalid UTF-8: the 3 bytes 0xE2 0x82 0xFE at offset 6 of the file"
        );
    }

    #[test]
    fn long_invalid_runs_show_their_first_bytes() {
        let mut db = SourceDb::new();
        let loaded = db.load("bin.ryo", vec![0xFF; 20]).unwrap();
        assert_eq!(loaded.diagnostics.len(), 1);
        assert_eq!(
            loaded.diagnostics[0].message(),
            "invalid UTF-8: the 20 bytes 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF 0xFF … at offset 0 of the file"
        );
        assert_eq!(db.file(loaded.file).text(), "\u{FFFD}");
        assert_eq!(
            loaded.diagnostics[0].span(),
            Span::new(loaded.file, TextRange::new(0, 3))
        );
    }

    /// Loads `bytes` with a text limit of `limit` bytes.
    fn load_limited(bytes: &[u8], limit: usize) -> (SourceDb, Loaded) {
        let mut db = SourceDb::new();
        let loaded = db
            .load_with_limit("big.ryo".to_owned(), bytes.to_vec(), limit)
            .unwrap();
        (db, loaded)
    }

    /// Asserts that `loaded` is the one SRC0002 of an over-limit file.
    fn assert_too_long(db: &SourceDb, loaded: &Loaded, len: usize, limit: usize) {
        let file = db.file(loaded.file);
        assert_eq!(file.name(), "big.ryo");
        assert_eq!(db.find("big.ryo"), Some(loaded.file));
        assert_eq!(file.text(), "");
        assert_eq!(file.line_count(), 1);
        assert_eq!(loaded.diagnostics.len(), 1, "{:?}", loaded.diagnostics);
        let d = &loaded.diagnostics[0];
        assert_eq!(d.code(), codes::SRC0002);
        assert_eq!(d.rule(), "R-1.4-P1");
        assert!(d.is_error());
        assert_eq!(d.span(), Span::empty(loaded.file, 0));
        assert_eq!(
            d.message(),
            format!("this file holds {len} bytes of text, more than the limit of {limit} bytes")
        );
    }

    #[test]
    fn a_text_at_the_limit_loads() {
        let (db, loaded) = load_limited(b"abcd", 4);
        assert!(loaded.diagnostics.is_empty());
        assert_eq!(db.file(loaded.file).text(), "abcd");
        // The limit counts the text, so a byte order mark is not counted.
        let (db, loaded) = load_limited(b"\xEF\xBB\xBFabcd", 4);
        assert!(loaded.diagnostics.is_empty());
        assert!(db.file(loaded.file).has_bom());
        assert_eq!(db.file(loaded.file).text(), "abcd");
    }

    #[test]
    fn a_text_over_the_limit_is_emptied_with_one_src0002() {
        let (db, loaded) = load_limited(b"abcde", 4);
        assert_too_long(&db, &loaded, 5, 4);
        let file = db.file(loaded.file);
        assert!(!file.has_bom());
        assert!(!file.had_invalid_utf8());
    }

    #[test]
    fn an_over_limit_file_keeps_its_byte_order_mark_flag() {
        let (db, loaded) = load_limited(b"\xEF\xBB\xBFabcde", 4);
        assert_too_long(&db, &loaded, 5, 4);
        let file = db.file(loaded.file);
        assert!(file.has_bom());
        assert!(!file.had_invalid_utf8());
    }

    #[test]
    fn an_over_limit_invalid_file_gets_only_src0002() {
        // "\u{FFFD}abcd" is 7 bytes of text: over the limit, so the runs are
        // not reported, but the file is still marked as invalid.
        let (db, loaded) = load_limited(b"\xEF\xBB\xBF\xFFabcd", 6);
        assert_too_long(&db, &loaded, 7, 6);
        let file = db.file(loaded.file);
        assert!(file.has_bom());
        assert!(file.had_invalid_utf8());
    }

    #[test]
    fn the_limit_applies_after_invalid_runs_collapse() {
        // 20 invalid bytes become one U+FFFD (3 bytes), within a limit of 4.
        let (db, loaded) = load_limited(&[0xFF; 20], 4);
        assert_eq!(loaded.diagnostics.len(), 1);
        assert_eq!(loaded.diagnostics[0].code(), codes::SRC0001);
        let file = db.file(loaded.file);
        assert_eq!(file.text(), "\u{FFFD}");
        assert!(file.had_invalid_utf8());
    }

    #[test]
    fn set_text_keeps_identity() {
        let mut db = SourceDb::new();
        let loaded = db.load("a.ryo", b"\xFF".to_vec()).unwrap();
        let a = loaded.file;
        db.set_text(a, "one\ntwo").unwrap();
        let f = db.file(a);
        assert_eq!(f.id(), a);
        assert_eq!(f.name(), "a.ryo");
        assert_eq!(f.line_count(), 2);
        assert!(!f.had_invalid_utf8());
        assert_eq!(db.find("a.ryo"), Some(a));
        let mut other = SourceDb::new();
        other.add("x", "").unwrap();
        other.add("y", "").unwrap();
        let foreign = other.find("y").unwrap();
        assert_eq!(
            db.set_text(foreign, ""),
            Err(SourceError::UnknownFile { file: foreign })
        );
        assert!(db.get(foreign).is_none());
    }

    #[test]
    fn file_ids_are_niche_optimised() {
        assert_eq!(std::mem::size_of::<Option<FileId>>(), 4);
        assert_eq!(FileId::from_index(0).map(FileId::index), Some(0));
        assert_eq!(FileId::from_index(u32::MAX as usize), None);
    }

    #[test]
    fn apply_edits_across_files() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "let x = 1").unwrap();
        let b = db.add("b.ryo", "x").unwrap();
        let edits = [
            Edit::replace(Span::new(b, TextRange::new(0, 1)), "y"),
            Edit::replace(Span::new(a, TextRange::new(4, 5)), "y"),
            Edit::insert(a, 9, "\n"),
        ];
        assert_eq!(
            db.apply_edits(&edits),
            Ok(vec![(a, "let y = 1\n".to_owned()), (b, "y".to_owned())])
        );
        let clash = [
            Edit::replace(Span::new(a, TextRange::new(0, 5)), ""),
            Edit::replace(Span::new(a, TextRange::new(4, 6)), ""),
        ];
        let err = db.apply_edits(&clash).unwrap_err();
        assert_eq!(err.file, a);
        assert!(matches!(err.error, crate::EditError::Overlap { .. }));
    }
}
