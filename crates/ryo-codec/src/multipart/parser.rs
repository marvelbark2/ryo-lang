//! Where the parts of a body are, found while it arrives.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use super::gathered::Gathered;
use super::head::{Head, Said};
use super::{BadRequest, Delimiter, MAX_TEXT, NO_MEDIA};
use crate::form::{Given, MAX_PAIRS, Pairs};

/// The parts of a form.
#[derive(Clone, PartialEq, Eq)]
pub struct Parts {
    /// The names, with their texts and the numbers of their files, in the
    /// order of the body.
    pub pairs: Pairs<'static>,
    /// The files. [`Given::File`] of `n` is the one at `n`.
    pub files: Vec<FilePart>,
}

/// With the numbers of names and files alone.
impl fmt::Debug for Parts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parts")
            .field("pairs", &self.pairs.len())
            .field("files", &self.files)
            .finish()
    }
}

/// A file of a form: what the client says of it, and where its content is.
#[derive(Clone, PartialEq, Eq)]
pub struct FilePart {
    /// The name that the client gives it. Nobody has looked at it: it can have
    /// separators and dots, and it is never a path here.
    pub filename: Arc<str>,
    /// The media type that the client gives it, unverified too.
    pub media: Arc<str>,
    /// Its bytes in the body.
    pub range: Range<u64>,
}

/// Without what the client says.
impl fmt::Debug for FilePart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FilePart")
            .field("range", &self.range)
            .finish_non_exhaustive()
    }
}

/// Where the next byte stands.
#[derive(Clone, Copy, Debug)]
enum State {
    /// In a content, or in what is passed over before the first part. The last
    /// `matched` bytes are those that a delimiter begins with.
    Content { matched: usize },
    /// Behind a delimiter.
    After(After),
    /// In the head of a part.
    Head,
    /// Behind the end of the form.
    Over,
    /// Nowhere: the body is refused.
    Refused(BadRequest),
}

/// How the line of a delimiter goes on.
#[derive(Clone, Copy, Debug)]
enum After {
    /// Nothing stands behind the boundary yet.
    Boundary,
    /// One hyphen does: the end of the form, if there is another.
    Hyphen,
    /// Blanks do.
    Blank,
    /// The CR of the line end does.
    Cr,
}

/// The part whose content is being read.
struct Part {
    name: String,
    kind: Kind,
    /// Where its content begins in the body.
    start: u64,
}

enum Kind {
    Text(Gathered),
    File { filename: String, media: String },
}

/// Cuts a body into its parts, while it arrives in chunks of any size. It does
/// no input and never waits.
///
/// It holds the texts, and what the heads say of the files; of a content that
/// is a file it only notes where it is. The [parent](super) has the rules.
///
/// ```
/// use ryo_codec::form::Given;
/// use ryo_codec::multipart::{Delimiter, Parser};
///
/// let delimiter = Delimiter::of("multipart/form-data; boundary=cut")?;
/// let mut parser = Parser::new(&delimiter);
/// let body = "--cut\r\n\
///             Content-Disposition: form-data; name=title\r\n\r\n\
///             Report\r\n--cut\r\n\
///             Content-Disposition: form-data; name=scan; filename=\"1.png\"\r\n\r\n\
///             PNG\r\n--cut--";
/// for chunk in body.as_bytes().chunks(7) {
///     parser.feed(chunk)?;
/// }
/// let parts = parser.finish()?;
/// assert_eq!(parts.pairs.first("title"), Some(&Given::from("Report")));
/// assert_eq!(parts.pairs.first("scan"), Some(&Given::File(0)));
/// let file = &parts.files[0];
/// assert_eq!(&*file.filename, "1.png");
/// assert_eq!(&body[file.range.start as usize..file.range.end as usize], "PNG");
/// # Ok::<(), ryo_codec::multipart::BadRequest>(())
/// ```
pub struct Parser {
    delimiter: Delimiter,
    state: State,
    /// How many bytes of the body were read.
    at: u64,
    head: Head,
    /// `None` before the first part.
    part: Option<Part>,
    parts: Parts,
    /// The bytes that [`MAX_TEXT`] counts, so far.
    held: usize,
}

impl Parser {
    /// A parser for a body whose parts `delimiter` separates.
    pub fn new(delimiter: &Delimiter) -> Parser {
        Parser {
            delimiter: delimiter.clone(),
            // As if a line had ended before the first byte.
            state: State::Content { matched: 2 },
            at: 0,
            head: Head::default(),
            part: None,
            parts: Parts {
                pairs: Pairs::new(),
                files: Vec::new(),
            },
            held: 0,
        }
    }

    /// Reads the next bytes of the body.
    ///
    /// The error is that of the first byte which shows one, whatever the
    /// chunks are. The parser gives it again from then on.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), BadRequest> {
        if let State::Refused(reason) = self.state {
            return Err(reason);
        }
        let read = self.cut(chunk);
        if let Err(reason) = read {
            self.state = State::Refused(reason);
        }
        read
    }

    /// The parts, after the last byte of the body. [`BadRequest::Malformed`]
    /// if it stops before the form does.
    pub fn finish(self) -> Result<Parts, BadRequest> {
        match self.state {
            State::Over => Ok(self.parts),
            State::Refused(reason) => Err(reason),
            _ => Err(BadRequest::Malformed),
        }
    }

    fn cut(&mut self, chunk: &[u8]) -> Result<(), BadRequest> {
        let mut rest = chunk;
        while let Some(&b) = rest.first() {
            let taken = match self.state {
                State::Content { matched: 0 } => self.content(rest)?,
                State::Content { matched } => self.goes_on(matched, rest)?,
                State::After(after) => {
                    self.state = self.after(after, b)?;
                    1
                }
                State::Head => self.head(rest)?,
                State::Over => rest.len(),
                State::Refused(reason) => return Err(reason),
            };
            self.at += taken as u64;
            rest = &rest[taken..];
        }
        Ok(())
    }

    /// Reads content up to the next delimiter, or what may become one, and
    /// says how many bytes that are.
    fn content(&mut self, bytes: &[u8]) -> Result<usize, BadRequest> {
        let Some((at, matched)) = self.delimiter.find(bytes) else {
            self.keep(bytes)?;
            return Ok(bytes.len());
        };
        self.keep(&bytes[..at])?;
        // A CR stands there, which no character has inside.
        self.whole()?;
        self.matched(matched, self.at + (at + matched) as u64)?;
        Ok(at + matched)
    }

    /// Reads on after the first `matched` bytes of a delimiter, which stand in
    /// the chunks before or in the end of a head.
    fn goes_on(&mut self, matched: usize, bytes: &[u8]) -> Result<usize, BadRequest> {
        let more = self.delimiter.goes_on(matched, bytes);
        let matched = matched + more;
        if matched == self.delimiter.bytes().len() || more == bytes.len() {
            self.matched(matched, self.at + more as u64)?;
            return Ok(more);
        }
        // It is none, so that all of it is content, save the line end that the
        // part's head has.
        if let Some(part) = &self.part {
            let own = (self.at + more as u64 - part.start).min(matched as u64) as usize;
            let delimiter = self.delimiter.clone();
            self.keep(&delimiter.bytes()[matched - own..matched])?;
        }
        self.state = State::Content { matched: 0 };
        Ok(more)
    }

    /// The bytes up to `end` are the first `matched` of a delimiter. Ends the
    /// part if that is all of it.
    fn matched(&mut self, matched: usize, end: u64) -> Result<(), BadRequest> {
        if matched < self.delimiter.bytes().len() {
            self.state = State::Content { matched };
            return Ok(());
        }
        self.state = State::After(After::Boundary);
        match self.part.take() {
            Some(part) => self.close(part, end.saturating_sub(matched as u64)),
            None => Ok(()),
        }
    }

    /// The content of `part` ends at `end`, or has no byte.
    fn close(&mut self, part: Part, end: u64) -> Result<(), BadRequest> {
        let given = match part.kind {
            Kind::Text(text) => Given::from(text.into_text()),
            Kind::File { filename, .. } if filename.is_empty() && end <= part.start => {
                Given::from("")
            }
            Kind::File { filename, media } => {
                // There are fewer of them than MAX_PAIRS.
                let given = Given::File(self.parts.files.len() as u32);
                self.parts.files.push(FilePart {
                    filename: filename.into(),
                    media: media.into(),
                    range: part.start..end.max(part.start),
                });
                given
            }
        };
        let pushed = self.parts.pairs.push(part.name, given);
        pushed.map_err(|_| BadRequest::TooManyParts)
    }

    /// The byte `b` on the line of a delimiter.
    fn after(&self, after: After, b: u8) -> Result<State, BadRequest> {
        Ok(match (after, b) {
            (After::Boundary, b'-') => State::After(After::Hyphen),
            (After::Hyphen, b'-') => State::Over,
            (After::Boundary | After::Blank, b' ' | b'\t') => State::After(After::Blank),
            (After::Boundary | After::Blank, b'\r') => State::After(After::Cr),
            (After::Cr, b'\n') if self.parts.pairs.len() == MAX_PAIRS => {
                return Err(BadRequest::TooManyParts);
            }
            (After::Cr, b'\n') => State::Head,
            _ => return Err(BadRequest::Malformed),
        })
    }

    /// Reads the head of a part, and begins the part when it has ended.
    fn head(&mut self, bytes: &[u8]) -> Result<usize, BadRequest> {
        let (taken, said) = self.head.feed(bytes, &self.delimiter)?;
        let Some(said) = said else {
            return Ok(taken);
        };
        let lens = [said.name.len()]
            .into_iter()
            .chain(said.filename.as_ref().map(String::len))
            .chain(said.media.as_ref().map(String::len));
        self.count(lens.sum())?;
        let Said {
            name,
            filename,
            media,
        } = said;
        let kind = match filename {
            None => Kind::Text(Gathered::default()),
            Some(filename) => Kind::File {
                filename,
                media: media.unwrap_or_else(|| NO_MEDIA.to_owned()),
            },
        };
        self.part = Some(Part {
            name,
            kind,
            start: self.at + taken as u64,
        });
        // The line end of the empty line can be that of a delimiter.
        self.state = State::Content { matched: 2 };
        Ok(taken)
    }

    /// Adds `bytes` to the content of the part, if that is a text.
    fn keep(&mut self, bytes: &[u8]) -> Result<(), BadRequest> {
        let room = MAX_TEXT - self.held;
        let Some(text) = self.text() else {
            return Ok(());
        };
        let fits = &bytes[..bytes.len().min(room)];
        text.reserve(fits.len(), room);
        text.push(fits)?;
        match bytes.get(room) {
            None => {
                self.held += fits.len();
                Ok(())
            }
            // It breaks a character before anyone knows that it is no
            // delimiter, and so that it is a byte too many.
            Some(b'\r') => self.whole().and(Err(BadRequest::TextTooLong)),
            Some(_) => Err(BadRequest::TextTooLong),
        }
    }

    /// No character of a text goes on behind this place.
    fn whole(&mut self) -> Result<(), BadRequest> {
        self.text().map_or(Ok(()), |text| text.whole())
    }

    /// The content so far, if the part is a text.
    fn text(&mut self) -> Option<&mut Gathered> {
        match &mut self.part {
            Some(Part {
                kind: Kind::Text(text),
                ..
            }) => Some(text),
            _ => None,
        }
    }

    /// Counts `len` bytes that stay in memory.
    fn count(&mut self, len: usize) -> Result<(), BadRequest> {
        self.held += len;
        match self.held <= MAX_TEXT {
            true => Ok(()),
            false => Err(BadRequest::TextTooLong),
        }
    }
}

/// How far it is, and what it holds, by numbers.
impl fmt::Debug for Parser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Parser")
            .field("state", &self.state)
            .field("at", &self.at)
            .field("parts", &self.parts)
            .field("held", &self.held)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a text has room for counts against the same limit as what it has.
    #[test]
    fn a_text_never_has_more_room_than_the_texts_may_take() {
        const CHUNK: usize = 60_000;
        let mut parser = Parser::new(&Delimiter::of("m/f; boundary=X").unwrap());
        let head = "--X\r\nContent-Disposition: form-data; name=";
        let first = format!("{head}a\r\n\r\n{}\r\n{head}bc\r\n\r\n", "x".repeat(1_000));
        parser.feed(first.as_bytes()).unwrap();
        let most = MAX_TEXT - 1_003;
        let (chunk, mut has) = ([b'x'; CHUNK], 0);
        while has < most {
            let next = CHUNK.min(most - has);
            parser.feed(&chunk[..next]).unwrap();
            has += next;
            let room = parser.text().unwrap().room();
            assert!((has..=most).contains(&room), "{room} for {has}");
        }
        assert_eq!(parser.held, MAX_TEXT);
        parser.feed(b"\r\n--X--").unwrap();
        assert_eq!(parser.finish().unwrap().pairs.len(), 2);
    }
}
