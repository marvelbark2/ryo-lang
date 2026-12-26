//! The body of a `json`: the text that §24.3 gives for it, and an index of what
//! lies directly in it.
//!
//! ```text
//! text                  the value in its one form (`canon`)
//! one u32 a child       where each element, or each member's name, begins
//! u32                   the length of the text
//! ```
//!
//! The numbers are little-endian and lie anywhere, since nothing is read but
//! through slices of bytes. There are no slots: a body refers to nothing, so
//! releasing, copying and freezing one is the same for `1` and for a hundred
//! thousand arrays in one another.
//!
//! **Size.** A child takes two bytes of the text at least, and four of the
//! index: three bytes for each byte of the text at most, and the length.
//!
//! **Cost.** The text is there whenever it is asked for. An element is found
//! at once and a member by halves, looking at names only. What is found is
//! copied into a `json` of its own and gone over once, for its own index. So a
//! loop over all elements takes time in the size of the array.
//!
//! # Alternatives rejected
//!
//! - **A tree of objects**, one for each value, as the interface suggests: a
//!   part is then shared and not copied, but an integer of one digit takes an
//!   object of 32 bytes and a slot of eight, and to write, compare, hash,
//!   release or freeze a value is a walk from object to object. Most of what
//!   is parsed is passed on, written or decoded as a whole.
//! - **A part that refers to the whole**, instead of a copy: the smallest part
//!   that a program keeps would keep a document of megabytes alive.
//! - **An index of all levels**: three times as much memory for every `json`,
//!   to spare a second look at the few that are asked for more than one level.
//! - **The text as it came**: two texts of one value would have to be brought
//!   into order for each comparison, which may not allocate.

use std::cmp::Ordering;
use std::hash::Hasher;
use std::ops::Range;

use ryo_rt::abi::{Fault, FaultKind, NativeCx, NewBody, Output, Owned, Val, WriteError, WriteStep};
use ryo_rt::cmp::{CmpError, EqStep, HashStep, MapCursor};
use ryo_rt::desc::{DescId, Format, OwnerHooks};

use super::canon::Canonical;
use super::scan::{Scanner, Token, decoded, number, string};
use super::{NotJson, internal};

/// The functions of the bodies of `json` values: whoever builds the table of
/// descriptors gives them to [`DescId::JSON`].
pub static JSON_HOOKS: OwnerHooks = OwnerHooks::slots()
    .with_equality(equal, hash)
    .with_write(write);

/// The bytes of a number of the index.
const WORD: usize = 4;

/// A `json`, read.
#[derive(Clone, Copy)]
pub(super) struct Json<'v> {
    text: &'v [u8],
    index: &'v [u8],
}

fn damaged() -> Fault {
    internal("a `json` has another body than it should")
}

impl<'v> Json<'v> {
    /// The body of `v`. The fault `internal` for a value of another type.
    pub(super) fn of(v: Val<'v>) -> Result<Json<'v>, Fault> {
        Json::read(v).ok_or_else(damaged)
    }

    fn read(v: Val<'v>) -> Option<Json<'v>> {
        if v.desc().id() != DescId::JSON {
            return None;
        }
        let (rest, len) = v.body_bytes()?.split_last_chunk::<WORD>()?;
        let (text, index) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        Some(Json { text, index })
    }

    /// The text (§24.3).
    pub(super) fn text(self) -> Result<&'v str, Fault> {
        std::str::from_utf8(self.text).map_err(|_| damaged())
    }

    pub(super) fn bytes(self) -> &'v [u8] {
        self.text
    }

    pub(super) fn is_array(self) -> bool {
        self.text.first() == Some(&b'[')
    }

    pub(super) fn is_object(self) -> bool {
        self.text.first() == Some(&b'{')
    }

    /// How many elements or members there are.
    pub(super) fn len(self) -> usize {
        self.index.len() / WORD
    }

    fn start(self, i: usize) -> Option<usize> {
        let word = self
            .index
            .get(i.checked_mul(WORD)?..)?
            .first_chunk::<WORD>()?;
        Some(u32::from_le_bytes(*word) as usize)
    }

    /// The text of element `i`, or of member `i` with its name.
    fn child(self, i: usize) -> Option<&'v [u8]> {
        // A comma follows, or the bracket.
        let end = self.start(i + 1).unwrap_or(self.text.len());
        self.text.get(self.start(i)?..end.checked_sub(1)?)
    }

    /// The text of element `i` of an array.
    pub(super) fn element(self, i: usize) -> Option<&'v [u8]> {
        if self.is_array() { self.child(i) } else { None }
    }

    /// Member `i` of an object: its name as it is written, without quotes, and
    /// the text of its value.
    pub(super) fn member(self, i: usize) -> Option<(&'v [u8], &'v [u8])> {
        let from = self.is_object().then(|| self.start(i))??;
        // The name only: this is asked for while one is searched.
        let (end, _) = string(self.text, from + 1)?;
        let name = &self.text[from + 1..end];
        let value = self.child(i)?.get(end - from + 2..)?;
        Some((name, value))
    }

    /// The text of the member of this name.
    pub(super) fn get(self, name: &str) -> Option<&'v [u8]> {
        let Range { mut start, mut end } = 0..self.len();
        while start < end {
            let middle = start.midpoint(end);
            let (written, value) = self.member(middle)?;
            match name_order(written, name) {
                Ordering::Less => start = middle + 1,
                Ordering::Greater => end = middle,
                Ordering::Equal => return Some(value),
            }
        }
        None
    }
}

/// The order of a name as it is written in a `json` and one in plain
/// characters.
fn name_order(written: &[u8], name: &str) -> Ordering {
    let name = name.as_bytes();
    let same = written.iter().zip(name).take_while(|(a, b)| a == b);
    let same = same.count();
    // What was the same is only then the same characters if none is escaped.
    if written.iter().take(same + 1).any(|b| *b == b'\\') {
        decoded(written).cmp(name.iter().copied())
    } else {
        written.get(same).cmp(&name.get(same))
    }
}

/// The fault for a value that is longer than an object may be.
pub(super) fn too_long() -> Fault {
    Fault::new(FaultKind::Overflow, "a `json` is longer than it may be")
}

/// A `json` of a text in its one form, with where its children begin.
fn make<'r>(cx: &mut NativeCx<'_, 'r>, text: &[u8], children: &[u32]) -> Result<Owned<'r>, Fault> {
    let desc = &cx.descs()[DescId::JSON];
    let index = children.len() * WORD;
    let refused = |e| match e {
        WriteError::TooLong => too_long(),
        _ => internal("the type `json` was not given its functions"),
    };
    let size = text.len().saturating_add(index).saturating_add(WORD);
    let mut body = NewBody::new(cx, desc, 0, size).map_err(refused)?;
    let bytes = body.bytes_mut();
    bytes[..text.len()].copy_from_slice(text);
    let (words, _) = bytes[text.len()..].as_chunks_mut::<WORD>();
    for (word, child) in words.iter_mut().zip(children) {
        *word = child.to_le_bytes();
    }
    // It fits, since the whole does.
    let len = text.len() as u32;
    bytes[size - WORD..].copy_from_slice(&len.to_le_bytes());
    Ok(body.finish())
}

/// A `json` of what was read.
pub(super) fn new<'r>(cx: &mut NativeCx<'_, 'r>, read: &Canonical) -> Result<Owned<'r>, Fault> {
    make(cx, &read.text, &read.children)
}

/// JSON null as a value.
pub(super) fn null<'r>(cx: &mut NativeCx<'_, 'r>) -> Result<Owned<'r>, Fault> {
    make(cx, b"null", &[])
}

/// A `json` of a part of another one. Goes over the part once.
pub(super) fn part<'r>(cx: &mut NativeCx<'_, 'r>, text: &[u8]) -> Result<Owned<'r>, Fault> {
    if !matches!(text.first(), Some(b'[' | b'{')) {
        return make(cx, text, &[]);
    }
    let whole = std::str::from_utf8(text).map_err(|_| damaged())?;
    let children = children(whole).map_err(|_| damaged())?;
    make(cx, text, &children)
}

/// Where the children begin of an array or an object in its one form.
fn children(text: &str) -> Result<Vec<u32>, NotJson> {
    let mut scan = Scanner::unlimited(text);
    let object = matches!(scan.value()?, Token::Object);
    let mut children = Vec::new();
    loop {
        let first = children.is_empty();
        // There are no blanks, so what follows a comma is a child.
        let at = scan.at() + usize::from(!first);
        let more = match object {
            true => scan.member(first)?.is_some(),
            false => scan.element(first)?,
        };
        if !more {
            return Ok(children);
        }
        // It fits: this text is a part of one that does.
        children.push(at as u32);
        let token = scan.value()?;
        scan.pass(token)?;
    }
}

/// What a walk over a text in its one form comes to.
enum Piece<'t> {
    /// A number.
    Number(super::number::Number<'t>),
    /// Anything else, as it is written.
    Bytes(&'t [u8]),
}

/// The piece at `at`: a number, or all up to the next one. Two texts of equal
/// values have as many pieces, and differ only in how their numbers are
/// written.
fn piece(text: &[u8], at: usize) -> Option<(Piece<'_>, usize)> {
    let mut end = at;
    loop {
        match text.get(end) {
            None if end == at => return None,
            Some(b'-' | b'0'..=b'9') if end == at => {
                let number = number(text, at)?;
                return Some((Piece::Number(number), at + number.len()));
            }
            None | Some(b'-' | b'0'..=b'9') => return Some((Piece::Bytes(&text[at..end]), end)),
            Some(b'"') => end = string(text, end + 1)?.0 + 1,
            Some(_) => end += 1,
        }
    }
}

/// §6.3: the same value. Two that are written alike are found equal by one
/// comparison of bytes, and others in one walk over both.
fn equal<'v>(a: Val<'v>, b: Val<'v>, _: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
    let (a, b) = (body(a)?, body(b)?);
    let same = a.text == b.text || same_value(a.text, b.text);
    Ok(if same { EqStep::Equal } else { EqStep::Differ })
}

fn same_value(a: &[u8], b: &[u8]) -> bool {
    let (mut i, mut j) = (0, 0);
    loop {
        let bytes = match piece(a, i) {
            None => return j == b.len(),
            Some((Piece::Bytes(bytes), end)) => {
                i = end;
                bytes
            }
            Some((Piece::Number(n), end)) => {
                i = end;
                match piece(b, j) {
                    Some((Piece::Number(m), end)) if n.equals(m) => j = end,
                    _ => return false,
                }
                continue;
            }
        };
        if !b[j..].starts_with(bytes) {
            return false;
        }
        j += bytes.len();
    }
}

/// Feeds the text, but of each number the value.
fn hash<'v>(
    v: Val<'v>,
    _: &mut MapCursor,
    hasher: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    let text = body(v)?.text;
    let mut at = 0;
    while let Some((piece, end)) = piece(text, at) {
        match piece {
            Piece::Number(n) => n.hash(hasher),
            Piece::Bytes(bytes) => hasher.write(bytes),
        }
        at = end;
    }
    // So that no value is the beginning of another.
    hasher.write_u8(0xFF);
    Ok(HashStep::Done)
}

fn body(v: Val<'_>) -> Result<Json<'_>, CmpError> {
    let desc = v.desc().id();
    Json::read(v).ok_or(CmpError::NoBody { desc })
}

/// The hook that writes a `json`: its text, for JSON and for a column.
fn write<'r>(
    _: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    match (format, Json::read(v.val())) {
        (Format::Json | Format::Column, Some(json)) => {
            out.push_bytes(json.text);
            WriteStep::Done(out)
        }
        _ => WriteStep::NoForm(out),
    }
}
