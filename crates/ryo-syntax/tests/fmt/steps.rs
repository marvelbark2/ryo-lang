//! What a tool does to a file that it formats, step by step as the
//! documentation of [`ryo_syntax::fmt`] has it, with the crate's own parser.
//! `corpus` does it to every program of the suite, and the layout cases of
//! `tests/conformance.rs` to each of their files.

use ryo_base::{FileId, SourceDb};
use ryo_syntax::fmt::{Refusal, format, same};
use ryo_syntax::parse::{Parse, decl};

/// The byte order mark, which is no part of the text of a file.
const MARK: &[u8] = "\u{feff}".as_bytes();

/// Why a file is not written.
#[derive(Debug)]
pub enum Kept {
    /// It is not to be formatted.
    Refused(Refusal),
    /// The formatter made something of it that it must not make.
    Wrong(String),
}

/// A file with these bytes, and its parse.
fn read(bytes: &[u8]) -> Result<(SourceDb, FileId, Parse), Kept> {
    let mut db = SourceDb::new();
    let loaded = db.load("a.ryo", bytes.to_vec());
    let id = loaded.map_err(|e| Kept::Wrong(e.to_string()))?.file;
    let parse = decl::parse(db.file(id).text(), id);
    Ok((db, id, parse))
}

/// What the file with these bytes holds once it is formatted. The result was
/// parsed, compared with the source, and formatted a second time.
pub fn rewrite(bytes: &[u8]) -> Result<Vec<u8>, Kept> {
    let (db, id, before) = read(bytes)?;
    let file = db.file(id);
    let text = format(file, &before).map_err(Kept::Refused)?;
    let wrong = |what: String| Err(Kept::Wrong(what));
    let after = decl::parse(&text, id);
    if let Some(error) = after.diagnostics.iter().find(|d| d.is_error()) {
        return wrong(format!("the result has an error: {error:?}\n{text}"));
    }
    if let Err(difference) = same(&before.syntax(), &after.syntax()) {
        return wrong(format!("{difference}\n{text}"));
    }
    let mark = if file.has_bom() { MARK } else { b"" };
    let written = [mark, text.as_bytes()].concat();
    let (db, id, parse) = read(&written)?;
    match format(db.file(id), &parse) {
        Ok(again) if again == text && db.file(id).has_bom() == file.has_bom() => Ok(written),
        Ok(again) => wrong(format!("it gives\n{text}\nand a second time\n{again}")),
        Err(refusal) => wrong(format!("the result is refused: {refusal}\n{text}")),
    }
}
