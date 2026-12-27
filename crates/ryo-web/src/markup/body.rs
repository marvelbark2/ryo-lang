//! The body of an `html`: how it is laid out, and who reads it.
//!
//! In the order of the bytes, all numbers little-endian:
//!
//! | Part | Holds |
//! |---|---|
//! | the head | whether it is a document, how many records, the length of the text |
//! | the text | everything that is written, escaped, without the deferred parts |
//! | the records | one [`Record`] for each deferred part, in the order of the page |
//! | the rest | for each part its arguments, one [`ARGUMENT`] each, and then its name |
//!
//! Each part has its slots in one row: that of the fallback first, if it has
//! one, then those of the arguments that are references. An argument names its
//! slot by its place in that row. So markup that goes into other markup has only
//! three numbers of each record changed, and the rest is copied as it is.
//!
//! Most values have no parts: such a one is twelve bytes and its text. The two
//! numbers before the text go into the hash with it, in one piece, so that the
//! hash of a value says where the value ends.
//!
//! Anybody can make a body for the descriptor of `html`, so nothing here trusts
//! what it reads: a body that does not fit together gives `None`, or an error
//! of the comparison, and never a panic.

use std::fmt;
use std::hash::Hasher;

use ryo_plan::id::FuncId;
use ryo_rt::abi::{Item, Owned, Val, Value};
use ryo_rt::cmp::{CmpError, EqStep, HashStep, MapCursor};
use ryo_rt::layout::{Scalar, ScalarKind, Word};

use super::HTML_HOOKS;

/// The bytes at the beginning of a body.
pub(super) const HEAD: usize = 12;

/// Of these, the ones that equality does not see.
const UNSEEN: usize = 4;

/// The bytes of an argument: what it is, a number that goes with that, and the
/// two words that a scalar has at most.
pub(super) const ARGUMENT: usize = 24;

/// What the head of a body says.
pub(super) fn head(document: bool, parts: u32, text: u32) -> [u8; HEAD] {
    numbers([document.into(), parts, text])
}

/// `N` numbers of four bytes in `M` bytes.
fn numbers<const N: usize, const M: usize>(of: [u32; N]) -> [u8; M] {
    const { assert!(M == 4 * N) }
    let mut bytes = [0; M];
    for (to, n) in bytes.as_chunks_mut().0.iter_mut().zip(of) {
        *to = n.to_le_bytes();
    }
    bytes
}

/// Number `i` of these bytes, or 0 if they have none.
fn number(bytes: &[u8], i: usize) -> u32 {
    let four = bytes.get(4 * i..).and_then(|b| b.first_chunk());
    four.map_or(0, |b| u32::from_le_bytes(*b))
}

/// A deferred part, as it is stored.
#[derive(Clone, Copy, Debug)]
pub(super) struct Record {
    /// Where it stands: so many bytes of the text are before it.
    pub(super) place: u32,
    pub(super) component: u32,
    /// Where its arguments begin, in the rest.
    pub(super) rest: u32,
    pub(super) arguments: u32,
    /// The length of the name, which follows the arguments.
    pub(super) name: u32,
    /// Its first slot.
    pub(super) slots: u32,
    /// Whether that is the fallback.
    pub(super) fallback: bool,
}

impl Record {
    /// The bytes of a record.
    pub(super) const SIZE: usize = 28;

    pub(super) fn bytes(self) -> [u8; Record::SIZE] {
        numbers([
            self.place,
            self.component,
            self.rest,
            self.arguments,
            self.name,
            self.slots,
            self.fallback.into(),
        ])
    }

    fn read(bytes: &[u8]) -> Record {
        Record {
            place: number(bytes, 0),
            component: number(bytes, 1),
            rest: number(bytes, 2),
            arguments: number(bytes, 3),
            name: number(bytes, 4),
            slots: number(bytes, 5),
            fallback: number(bytes, 6) != 0,
        }
    }
}

/// An argument, as it is stored.
#[derive(Clone, Copy, Debug)]
pub(super) enum Stored {
    Null,
    /// The value in this slot of the part's row.
    Slot(u32),
    Scalar(Scalar, ScalarKind),
}

impl Stored {
    pub(super) fn bytes(self) -> [u8; ARGUMENT] {
        let mut words = [Word::ZERO; 2];
        let (tag, with) = match self {
            Stored::Null => (0, 0),
            Stored::Slot(i) => (1, i),
            Stored::Scalar(scalar, kind) => {
                scalar.write_words(&mut words);
                match kind {
                    ScalarKind::Bool => (2, 0),
                    ScalarKind::Int => (3, 0),
                    ScalarKind::Float => (4, 0),
                    ScalarKind::Time => (5, 0),
                    ScalarKind::Date => (6, 0),
                    ScalarKind::Duration => (7, 0),
                    ScalarKind::Enum { cases } => (8, cases),
                    ScalarKind::Decimal => (9, 0),
                    ScalarKind::Uuid => (10, 0),
                }
            }
        };
        let [low, high] = words.map(|word| word.bits().to_le_bytes());
        let mut bytes = [0; ARGUMENT];
        let to = bytes.as_chunks_mut().0;
        to.copy_from_slice(&[numbers([tag, with]), low, high]);
        bytes
    }

    fn read(bytes: &[u8]) -> Option<Stored> {
        let [head, low, high] = bytes.as_chunks().0 else {
            return None;
        };
        let with = number(head, 1);
        let kind = match number(head, 0) {
            0 => return Some(Stored::Null),
            1 => return Some(Stored::Slot(with)),
            2 => ScalarKind::Bool,
            3 => ScalarKind::Int,
            4 => ScalarKind::Float,
            5 => ScalarKind::Time,
            6 => ScalarKind::Date,
            7 => ScalarKind::Duration,
            8 => ScalarKind::Enum { cases: with },
            9 => ScalarKind::Decimal,
            10 => ScalarKind::Uuid,
            _ => return None,
        };
        let words = [low, high].map(|b| Word::from_bits(u64::from_le_bytes(*b)));
        Some(Stored::Scalar(Scalar::read_words(kind, &words)?, kind))
    }
}

/// An `html`, to read.
#[derive(Clone, Copy)]
pub struct Html<'v> {
    value: Val<'v>,
    text: &'v [u8],
    records: &'v [u8],
    rest: &'v [u8],
    document: bool,
}

/// A deferred part of an `html`. What it is given comes from [`argument`], and
/// what stands for it if it fails from [`fallback`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Part<'v> {
    /// The component that makes it.
    pub component: FuncId,
    /// The qualified name of the component.
    pub name: &'v str,
    /// How many arguments it has.
    pub arguments: u32,
}

impl<'v> Html<'v> {
    /// The markup that `v` is, or `None` for a value of another type.
    pub fn of(v: Val<'v>) -> Option<Html<'v>> {
        if !v
            .desc()
            .hooks()
            .is_some_and(|h| std::ptr::eq(h, &HTML_HOOKS))
        {
            return None;
        }
        let (head, bytes) = v.body_bytes()?.split_first_chunk::<HEAD>()?;
        let (text, more) = bytes.split_at_checked(number(head, 2) as usize)?;
        let records = (number(head, 1) as usize).checked_mul(Record::SIZE)?;
        let (records, rest) = more.split_at_checked(records)?;
        Some(Html {
            value: v,
            text,
            records,
            rest,
            document: number(head, 0) != 0,
        })
    }

    /// Whether a response that is this markup begins with a
    /// [`DOCTYPE`](super::DOCTYPE).
    pub fn is_document(self) -> bool {
        self.document
    }

    /// All of it, or `None` if it has deferred parts. It is `None` too for a body
    /// that is made by hand and is not UTF-8.
    pub fn whole(self) -> Option<&'v str> {
        if self.records.is_empty() {
            std::str::from_utf8(self.text).ok()
        } else {
            None
        }
    }

    /// How many deferred parts it has.
    pub fn parts(self) -> u32 {
        // It came from a number of four bytes.
        (self.records.len() / Record::SIZE) as u32
    }

    /// The text between part `i - 1` and part `i`: before the first part for 0,
    /// after the last for [`Html::parts`], and nothing beyond that.
    pub fn text(self, i: u32) -> &'v str {
        std::str::from_utf8(self.between(i)).unwrap_or_default()
    }

    /// As [`Html::text`], for who copies bytes and need not ask whether they are
    /// a `str`.
    pub(super) fn between(self, i: u32) -> &'v [u8] {
        let from = match i.checked_sub(1) {
            None => Some(0),
            Some(before) => self.record(before).map(|r| r.place as usize),
        };
        let to = if i == self.parts() {
            Some(self.text.len())
        } else {
            self.record(i).map(|r| r.place as usize)
        };
        let range = from.zip(to).and_then(|(from, to)| self.text.get(from..to));
        range.unwrap_or_default()
    }

    /// Deferred part `i`.
    pub fn part(self, i: u32) -> Option<Part<'v>> {
        let record = self.record(i)?;
        Some(Part {
            component: FuncId(record.component),
            name: std::str::from_utf8(self.name(record)?).ok()?,
            arguments: record.arguments,
        })
    }

    /// Everything that is written, without the parts.
    pub(super) fn all_text(self) -> &'v [u8] {
        self.text
    }

    /// How many parts, the length of the text, and the text, as one piece.
    fn measured_text(self) -> Option<&'v [u8]> {
        let bytes = self.value.body_bytes()?;
        bytes.get(UNSEEN..)?.get(..HEAD - UNSEEN + self.text.len())
    }

    /// The bytes of the arguments and the names.
    pub(super) fn rest(self) -> &'v [u8] {
        self.rest
    }

    /// How many slots its parts have.
    pub(super) fn slots(self) -> usize {
        self.value.body_slots().unwrap_or(0)
    }

    pub(super) fn record(self, i: u32) -> Option<Record> {
        let from = (i as usize).checked_mul(Record::SIZE)?;
        let bytes = self.records.get(from..)?.get(..Record::SIZE)?;
        Some(Record::read(bytes))
    }

    /// The bytes of the name of a part.
    fn name(self, record: Record) -> Option<&'v [u8]> {
        let arguments = (record.arguments as usize).checked_mul(ARGUMENT)?;
        let rest = self.rest.get(record.rest as usize..)?;
        rest.get(arguments..)?.get(..record.name as usize)
    }

    /// Argument `i` of a part: as it is stored, with the slot counted in the
    /// whole body.
    fn stored(self, record: Record, i: u32) -> Option<Stored> {
        if i >= record.arguments {
            return None;
        }
        let from = (i as usize).checked_mul(ARGUMENT)?;
        let rest = self.rest.get(record.rest as usize..)?;
        match Stored::read(rest.get(from..)?.get(..ARGUMENT)?)? {
            Stored::Slot(slot) => Some(Stored::Slot(record.slots.checked_add(slot)?)),
            other => Some(other),
        }
    }

    /// Argument `i` of a part, borrowed.
    fn item(self, record: Record, i: u32) -> Option<Item<'v>> {
        match self.stored(record, i)? {
            Stored::Null => Some(Item::Null),
            Stored::Slot(slot) => self.value.body_slot(slot as usize),
            Stored::Scalar(scalar, _) => Some(Item::Scalar(scalar)),
        }
    }
}

/// The lengths only: a page can hold what must not reach a log.
impl fmt::Debug for Html<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Html({} bytes, {} parts)", self.text.len(), self.parts())
    }
}

/// Argument `i` of deferred part `part`, with a count of what it refers to.
/// `None` if there is no such argument, or if the value is no `html`.
pub fn argument<'r>(html: &Owned<'r>, part: u32, i: u32) -> Option<Value<'r>> {
    let read = Html::of(html.val())?;
    match read.stored(read.record(part)?, i)? {
        Stored::Null => Some(Value::Null),
        Stored::Slot(slot) => html.own_body_slot(slot as usize).map(Value::Obj),
        Stored::Scalar(scalar, _) => Some(Value::Scalar(scalar)),
    }
}

/// A count of the `html` that stands for deferred part `part` if it fails, or
/// `None` if it has none.
pub fn fallback<'r>(html: &Owned<'r>, part: u32) -> Option<Owned<'r>> {
    let record = Html::of(html.val())?.record(part)?;
    if !record.fallback {
        return None;
    }
    html.own_body_slot(record.slots as usize)
}

/// Reads one of two values that are compared, or the one that is hashed.
fn read(v: Val<'_>) -> Result<Html<'_>, CmpError> {
    Html::of(v).ok_or(CmpError::Malformed {
        desc: v.desc().id(),
    })
}

/// The next step of the equality (§14.8(9)).
///
/// `at` has the number of the part that is being compared, counted from 1, so
/// that 0 is the start, and which of its arguments comes next.
pub(super) fn equal<'v>(
    a: Val<'v>,
    b: Val<'v>,
    at: &mut MapCursor,
) -> Result<EqStep<'v>, CmpError> {
    let (x, y) = (read(a)?, read(b)?);
    let malformed = CmpError::Malformed {
        desc: a.desc().id(),
    };
    if at.state == MapCursor::START.state {
        if x.text != y.text || x.records.len() != y.records.len() {
            return Ok(EqStep::Differ);
        }
    } else if let Some((part, i)) = next_argument(x, at).ok_or(malformed)? {
        let two = x.record(part).zip(y.record(part));
        let two = two.and_then(|(p, q)| x.item(p, i).zip(y.item(q, i)));
        let (p, q) = two.ok_or(malformed)?;
        return Ok(EqStep::Nested(p, q));
    }
    while let Some(part) = next_part(x, at) {
        let (Some(p), Some(q)) = (x.record(part), y.record(part)) else {
            return Err(malformed);
        };
        let same = p.place == q.place
            && p.component == q.component
            && x.name(p).ok_or(malformed)? == y.name(q).ok_or(malformed)?
            && p.arguments == q.arguments;
        if !same {
            return Ok(EqStep::Differ);
        }
        // Two components can take other types, whose values must not meet. So
        // no argument is given before the parts are known to be of one.
        if let Some((_, i)) = next_argument(x, at).ok_or(malformed)? {
            let (p, q) = x.item(p, i).zip(y.item(q, i)).ok_or(malformed)?;
            return Ok(EqStep::Nested(p, q));
        }
    }
    Ok(EqStep::Equal)
}

/// The next step of the hash, which reads what [`equal`] does, in its order.
/// Whatever has no fixed length is hashed behind its length, and an argument
/// behind whether it is `null`: so what a value gives says where it ends, also
/// when more follows. What an argument gives is for its own type to say.
pub(super) fn hash<'v>(
    v: Val<'v>,
    at: &mut MapCursor,
    hasher: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    let x = read(v)?;
    let malformed = CmpError::Malformed {
        desc: v.desc().id(),
    };
    let nested = |hasher: &mut dyn Hasher, (part, i)| {
        let item = x.record(part).and_then(|p| x.item(p, i));
        let item = item.ok_or(malformed)?;
        hasher.write_u8(item.is_null().into());
        Ok(HashStep::Nested(item))
    };
    if at.state == MapCursor::START.state {
        hasher.write(x.measured_text().ok_or(malformed)?);
    } else if let Some(next) = next_argument(x, at).ok_or(malformed)? {
        return nested(hasher, next);
    }
    while let Some(part) = next_part(x, at) {
        let p = x.record(part).ok_or(malformed)?;
        hasher.write_u32(p.place);
        hasher.write_u32(p.component);
        hasher.write_u32(p.name);
        hasher.write(x.name(p).ok_or(malformed)?);
        hasher.write_u32(p.arguments);
        if let Some(next) = next_argument(x, at).ok_or(malformed)? {
            return nested(hasher, next);
        }
    }
    Ok(HashStep::Done)
}

/// Goes on to the next part, and gives its number.
fn next_part(html: Html<'_>, at: &mut MapCursor) -> Option<u32> {
    let part = u32::try_from(at.state[0]).ok()?;
    if part >= html.parts() {
        return None;
    }
    at.state = [u64::from(part) + 1, 0];
    Some(part)
}

/// The next argument of the part that `at` is in, by the numbers of both, or
/// `Some(None)` if that has no more. `None` if `at` is nowhere.
fn next_argument(html: Html<'_>, at: &mut MapCursor) -> Option<Option<(u32, u32)>> {
    let part = u32::try_from(at.state[0].checked_sub(1)?).ok()?;
    let count = html.record(part)?.arguments;
    let i = u32::try_from(at.state[1]).ok()?;
    if i >= count {
        return Some(None);
    }
    at.state[1] += 1;
    Some(Some((part, i)))
}
