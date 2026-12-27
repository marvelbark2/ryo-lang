//! An `html` that is being made: on the heap of Rust, until its lengths are
//! known, and then in the region in one piece.

use std::fmt;

use ryo_plan::id::FuncId;
use ryo_rt::abi::{Fault, NativeCx, NewBody, Owned, WriteError};
use ryo_rt::desc::DescId;
use ryo_rt::layout::{MAX_LEN, Scalar, ScalarKind};
use ryo_rt::text::TextFault;

use super::body::{self, HEAD, Html, Record, Stored};
use super::escape::{self, Position};
use super::{HTML_HOOKS, internal};

/// An argument of a deferred part.
#[derive(Debug)]
pub(super) enum Argument<'r> {
    Null,
    Scalar(Scalar, ScalarKind),
    Object(Owned<'r>),
}

/// What is written so far. After an error it is of no use.
pub(super) struct Draft<'r> {
    text: Vec<u8>,
    /// Whether it is a document, once something is written.
    document: Option<bool>,
    records: Vec<Record>,
    /// The arguments and the names, as [`body`] has them.
    rest: Vec<u8>,
    slots: Vec<Owned<'r>>,
    /// The most bytes that the text can have.
    limit: usize,
}

impl<'r> Draft<'r> {
    /// Nothing yet, with room for a text of `bytes`.
    pub(super) fn with_capacity(bytes: usize) -> Draft<'r> {
        Draft {
            text: Vec::with_capacity(bytes),
            document: None,
            records: Vec::new(),
            rest: Vec::new(),
            slots: Vec::new(),
            limit: MAX_LEN as usize,
        }
    }

    /// The same with another limit, so that a test comes to it.
    #[cfg(test)]
    pub(super) fn within(limit: usize) -> Draft<'r> {
        Draft {
            limit,
            ..Draft::with_capacity(0)
        }
    }

    /// The text that is written so far.
    #[cfg(test)]
    pub(super) fn so_far(&self) -> String {
        String::from_utf8(self.text.clone()).unwrap()
    }

    /// Refuses `more` bytes of text if that is too much.
    pub(super) fn fits(&self, more: usize) -> Result<(), Fault> {
        if more > self.limit - self.text.len() {
            return Err(too_long());
        }
        Ok(())
    }

    /// Makes room for a text of at least `more` bytes, or refuses it before
    /// there is any memory for it.
    pub(super) fn room(&mut self, more: usize) -> Result<(), Fault> {
        self.fits(more)?;
        self.text.reserve(more);
        Ok(())
    }

    /// Something is written, and a page that begins with it is a document or not.
    fn begins(&mut self, document: bool) {
        self.document.get_or_insert(document);
    }

    /// Appends markup that is finished, and says what a page is that begins
    /// with it.
    pub(super) fn markup(&mut self, written: &[u8], document: bool) -> Result<(), Fault> {
        if written.is_empty() {
            return Ok(());
        }
        self.begins(document);
        append(&mut self.text, self.limit, written)
    }

    /// Appends a text, escaped for where it stands.
    pub(super) fn text(&mut self, text: &str, position: Position) -> Result<(), Fault> {
        if text.is_empty() {
            return Ok(());
        }
        self.begins(false);
        // No escape is shorter than what it stands for.
        self.room(text.len())?;
        let (to, limit) = (&mut self.text, self.limit);
        escape::markup(text.as_bytes(), position, &mut |piece| {
            append(to, limit, piece)
        })
    }

    /// Appends a whole JSON text, so that no script element ends in it.
    pub(super) fn script(&mut self, json: &[u8]) -> Result<(), Fault> {
        self.begins(false);
        self.room(json.len())?;
        let (to, limit) = (&mut self.text, self.limit);
        escape::script(json, &mut |piece| append(to, limit, piece))
    }

    /// Appends other markup, with its parts; `own` is a count of the same.
    pub(super) fn html(&mut self, html: Html<'_>, own: &Owned<'r>) -> Result<(), Fault> {
        let (text, parts) = (html.all_text(), html.parts());
        if text.is_empty() && parts == 0 {
            return Ok(());
        }
        self.begins(html.is_document());
        let place = length(self.text.len())?;
        append(&mut self.text, self.limit, text)?;
        if parts == 0 {
            return Ok(());
        }
        let (rest, slots) = (length(self.rest.len())?, length(self.slots.len())?);
        self.records.reserve(parts as usize);
        for i in 0..parts {
            let record = html.record(i).ok_or_else(no_html)?;
            self.records.push(Record {
                place: sum(record.place, place)?,
                rest: sum(record.rest, rest)?,
                slots: sum(record.slots, slots)?,
                ..record
            });
        }
        self.rest.extend_from_slice(html.rest());
        self.slots.reserve(html.slots());
        for i in 0..html.slots() {
            self.slots.push(own.own_body_slot(i).ok_or_else(no_html)?);
        }
        Ok(())
    }

    /// Appends a deferred part, which writes nothing.
    pub(super) fn part(
        &mut self,
        component: FuncId,
        name: &str,
        arguments: Vec<Argument<'r>>,
        fallback: Option<Owned<'r>>,
    ) -> Result<(), Fault> {
        self.begins(false);
        let mut record = Record {
            place: length(self.text.len())?,
            component: component.0,
            rest: length(self.rest.len())?,
            arguments: 0,
            name: length(name.len())?,
            slots: length(self.slots.len())?,
            fallback: fallback.is_some(),
        };
        self.slots.extend(fallback);
        for argument in arguments {
            let stored = match argument {
                Argument::Null => Stored::Null,
                Argument::Scalar(scalar, kind) => Stored::Scalar(scalar, kind),
                Argument::Object(v) => {
                    let slot = self.slots.len() - record.slots as usize;
                    self.slots.push(v);
                    Stored::Slot(length(slot)?)
                }
            };
            self.rest.extend_from_slice(&stored.bytes());
            record.arguments = sum(record.arguments, 1)?;
        }
        self.rest.extend_from_slice(name.as_bytes());
        self.records.push(record);
        Ok(())
    }

    /// The value.
    pub(super) fn finish(self, cx: &mut NativeCx<'_, 'r>) -> Result<Owned<'r>, Fault> {
        let desc = &cx.descs()[DescId::HTML];
        if !desc.hooks().is_some_and(|h| std::ptr::eq(h, &HTML_HOOKS)) {
            return Err(internal("`html` was not given its hooks"));
        }
        let head = body::head(
            self.document.unwrap_or(false),
            length(self.records.len())?,
            length(self.text.len())?,
        );
        let records = self.records.len() * Record::SIZE;
        let bytes = HEAD + self.text.len() + records + self.rest.len();
        let refused = |e| match e {
            WriteError::TooLong => too_long(),
            e => internal(format!("an `html` cannot be made: {e}")),
        };
        let mut body = NewBody::new(cx, desc, self.slots.len(), bytes).map_err(refused)?;
        let (to, more) = body.bytes_mut().split_at_mut(HEAD);
        to.copy_from_slice(&head);
        let (text, more) = more.split_at_mut(self.text.len());
        text.copy_from_slice(&self.text);
        let (to, rest) = more.split_at_mut(records);
        for (to, record) in to.as_chunks_mut().0.iter_mut().zip(&self.records) {
            *to = record.bytes();
        }
        rest.copy_from_slice(&self.rest);
        for (i, v) in self.slots.into_iter().enumerate() {
            body.set(i, v).map_err(refused)?;
        }
        Ok(body.finish())
    }
}

/// Appends `piece` to a text of at most `limit` bytes.
#[inline]
fn append(text: &mut Vec<u8>, limit: usize, piece: &[u8]) -> Result<(), Fault> {
    if piece.len() > limit - text.len() {
        return Err(too_long());
    }
    text.extend_from_slice(piece);
    Ok(())
}

/// The fault `overflow`, with the words of every text that is too long.
pub(super) fn too_long() -> Fault {
    TextFault::TooLong.fault()
}

/// A length or a number, as a body stores it.
fn length(n: usize) -> Result<u32, Fault> {
    u32::try_from(n).map_err(|_| too_long())
}

fn sum(a: u32, b: u32) -> Result<u32, Fault> {
    a.checked_add(b).ok_or_else(too_long)
}

fn no_html() -> Fault {
    internal("a value is no `html`")
}

impl fmt::Debug for Draft<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (bytes, parts) = (self.text.len(), self.records.len());
        write!(f, "Draft({bytes} bytes, {parts} parts)")
    }
}

/// Makes an `html` by hand, as a native does.
///
/// ```
/// use ryo_rt::abi::testing::TestArena;
/// use ryo_rt::abi::NativeCx;
/// use ryo_rt::desc::{DescBuilder, DescId};
/// use ryo_web::markup::{Builder, HTML_HOOKS, Html};
///
/// let mut descs = DescBuilder::new();
/// descs.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
/// let descs = descs.build().unwrap();
/// let arena = TestArena::new();
/// let mut host = arena.host(&descs);
/// let mut cx = NativeCx::new(&mut host);
///
/// let mut label = Builder::new();
/// label.markup("<label");
/// label.attribute("for", "\"size\"");
/// label.markup(">");
/// label.text("width < height");
/// label.markup("</label>");
/// let label = label.finish(&mut cx).unwrap();
/// let written = Html::of(label.val()).unwrap().whole();
/// assert_eq!(
///     written,
///     Some("<label for=\"&quot;size&quot;\">width &lt; height</label>")
/// );
/// ```
///
/// What goes wrong before [`Builder::finish`] is kept until then, and what was
/// written before it is given up at once.
#[derive(Debug)]
pub struct Builder<'r> {
    draft: Result<Draft<'r>, Fault>,
}

impl<'r> Builder<'r> {
    /// Nothing yet. A value that is finished so is an `html` without nodes.
    pub fn new() -> Builder<'r> {
        Builder {
            draft: Ok(Draft::with_capacity(0)),
        }
    }

    fn add(&mut self, more: impl FnOnce(&mut Draft<'r>) -> Result<(), Fault>) {
        if let Ok(draft) = &mut self.draft
            && let Err(fault) = more(draft)
        {
            self.draft = Err(fault);
        }
    }

    /// Appends markup as it stands. It must be the caller's own: nothing in it
    /// is escaped, and nothing is asked about it. It does not make the value a
    /// document, whatever it begins with (*interim*).
    pub fn markup(&mut self, written: &str) {
        self.add(|draft| draft.markup(written.as_bytes(), false));
    }

    /// Appends a text between tags, escaped.
    pub fn text(&mut self, text: &str) {
        self.add(|draft| draft.text(text, Position::Content));
    }

    /// Appends an attribute, with the blank before it. The value is escaped; the
    /// name is written as it stands, so it must be the caller's own.
    pub fn attribute(&mut self, name: &str, value: &str) {
        self.add(|draft| {
            draft.markup(b" ", false)?;
            draft.markup(name.as_bytes(), false)?;
            draft.markup(b"=\"", false)?;
            draft.text(value, Position::Attribute)?;
            draft.markup(b"\"", false)
        });
    }

    /// Appends a whole JSON text as the content of a `script` element.
    pub(super) fn script(&mut self, json: &[u8]) {
        self.add(|draft| draft.script(json));
    }

    /// Appends the nodes of `value`, deferred parts too. The fault is
    /// `internal` if it is no `html`, and `overflow` if both together are too
    /// long.
    pub fn html(&mut self, value: &Owned<'r>) -> Result<(), Fault> {
        self.add(|draft| {
            let html = Html::of(value.val()).ok_or_else(no_html)?;
            draft.html(html, value)
        });
        match &self.draft {
            Ok(_) => Ok(()),
            Err(fault) => Err(fault.clone()),
        }
    }

    /// The value, or the first thing that went wrong.
    pub fn finish(self, cx: &mut NativeCx<'_, 'r>) -> Result<Owned<'r>, Fault> {
        self.draft?.finish(cx)
    }
}

impl Default for Builder<'_> {
    fn default() -> Self {
        Builder::new()
    }
}
