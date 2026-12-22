//! Markup: tags, text and raw text (§2.10, §3.7).

use ryo_base::codes;

use super::Lexer;
use super::bytes::{
    self, ATTRIBUTE, DIGIT, HYPHEN, LETTER, LOWER, UNDERSCORE, UPPER, WIDE, WORD, char_at, class,
    class_at, is_lone_return, plain, run, wide_run,
};
use super::errors::{self, error, range};
use super::modes::{Content, Mode};
use super::strings::Raw;
use crate::kinds::SyntaxKind as K;
use crate::token::{Token, TokenFlags};

/// What a tag's name can be made of, well formed or not. A `.` ends a part.
const NAME: u8 = WORD | HYPHEN;
/// What an attribute's name is made of after its first character.
const ATTRIBUTE_NAME: u8 = WORD | HYPHEN | ATTRIBUTE;

/// What the `>` that ends a start tag named `name` opens (§2.10). HTML
/// compares the names of elements without regard to case, so this does too:
/// a browser reads the body of `<sCRIPT>` as a script. The one table of void
/// and raw-text elements: [`is_void_element`] and [`is_raw_text_element`]
/// read it too.
pub(super) fn content_of(name: &[u8]) -> Content {
    let mut lower = [0u8; 8];
    let Some(buffer) = lower.get_mut(..name.len()) else {
        return Content::Text;
    };
    buffer.copy_from_slice(name);
    buffer.make_ascii_lowercase();
    match &*buffer {
        b"script" | b"style" => Content::Raw,
        b"area" | b"base" | b"br" | b"col" | b"embed" | b"hr" | b"img" | b"input" | b"link"
        | b"meta" | b"source" | b"track" | b"wbr" => Content::None,
        _ => Content::Text,
    }
}

/// Whether a tag named `name` is an element's and not a component's, whose
/// name begins with a capital (§2.10(1)): `br` and `bR` are, `Br` is not.
pub(super) fn is_element(name: &str) -> bool {
    class_at(name.as_bytes(), 0) & LOWER != 0
}

/// Whether `name` is a void element (§2.10), whose start tag is all of it:
/// `br`, `img` and the others. Like every comparison of element names here,
/// it does not regard case after the first letter; a component is none.
/// `name` is all of the tag's name as written: `<a.br>` is not `br`.
///
/// It is public, as are [`is_raw_text_element`] and
/// [`keeps_space`](super::keeps_space), so that the grammar, the checker and
/// the serialiser take the same elements for these as the lexer does.
#[must_use]
pub fn is_void_element(name: &str) -> bool {
    is_element(name) && content_of(name.as_bytes()) == Content::None
}

/// Whether the content of the element `name` is raw text (§2.10): `script`
/// and `style`. Names are compared as in [`is_void_element`].
#[must_use]
pub fn is_raw_text_element(name: &str) -> bool {
    is_element(name) && content_of(name.as_bytes()) == Content::Raw
}

/// The kind of the part `name` of a tag's name, of the classes `found`, and
/// whether it is well formed. `path` says that it is a part of a dotted name:
/// that a `.` is before it or after it.
#[inline]
fn tag_name_kind(name: &str, found: u8, path: bool) -> (K, bool) {
    if class_at(name.as_bytes(), 0) & UPPER != 0 {
        return (K::UPPER, found & !(LETTER | DIGIT) == 0);
    }
    if !path {
        let lower = class_at(name.as_bytes(), 0) & LOWER != 0;
        return (
            K::HTML_NAME,
            lower && found & !(LETTER | DIGIT | HYPHEN) == 0,
        );
    }
    match super::code::name_kind(name) {
        Some(K::UNDERSCORE) | None => (K::LOWER, false),
        Some(kind) => (kind, true),
    }
}

impl Lexer<'_> {
    /// Reads the `<` at `start`, which a letter follows: an element opens.
    pub(super) fn open_tag(&mut self, gap: u32, start: usize) -> Token {
        let mode = Mode::TagName {
            end: false,
            dotted: false,
        };
        self.frames.enter(&mut self.state, start as u32, mode);
        self.token(K::TAG_START, gap, start, start + 1)
    }

    /// Reads the `<>` at `start`: a fragment opens.
    pub(super) fn open_fragment(&mut self, gap: u32, start: usize) -> Token {
        self.frames.enter(&mut self.state, start as u32, Mode::Text);
        self.token(K::FRAGMENT_START, gap, start, start + 2)
    }

    /// Reads the `</` at `start`: the end tag of the innermost element, or
    /// one that closes nothing (see [`Lexer::tag_name`]).
    fn open_end_tag(&mut self, start: usize) -> Token {
        self.state.mode = Mode::TagName {
            end: true,
            dotted: false,
        };
        self.token(K::END_TAG_START, start as u32, start, start + 2)
    }

    /// The end of the white space and line terminators at `i`, which
    /// separate the tokens of a tag; there are no comments in one (§2.3(1)).
    #[inline]
    fn tag_trivia(&self, mut i: usize) -> usize {
        let b = self.text.as_bytes();
        loop {
            match b.get(i) {
                Some(b' ' | b'\t' | b'\n') => i += 1,
                Some(b'\r') if b.get(i + 1) == Some(&b'\n') => i += 2,
                _ => return i,
            }
        }
    }

    /// Reads a tag's name, or the part of a dotted one after a `.`.
    pub(super) fn tag_name(&mut self, end: bool, dotted: bool) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        let gap = self.state.pos;
        let start = self.tag_trivia(gap as usize);
        let first = class_at(b, start);
        // The parts of a dotted name touch: after white space comes an
        // attribute.
        let apart = dotted && start > gap as usize;
        if first & (LETTER | UNDERSCORE) == 0 || apart {
            let content = if end { Content::None } else { Content::Text };
            self.state.mode = Mode::Attributes(content);
            return self.attributes(content);
        }
        let (mut stop, found) = run(b, start, NAME);
        let mut formed = true;
        if class_at(b, stop) & WIDE != 0 {
            let wide = wide_run(text, stop, NAME);
            formed = wide == stop;
            stop = wide;
        }
        let name = &text[start..stop];
        let more = b.get(stop) == Some(&b'.');
        let (kind, well) = tag_name_kind(name, found, dotted || more);
        self.state.mode = if more {
            Mode::TagDot { end }
        } else if end {
            // A void element opened nothing, so its end tag closes nothing:
            // after its `>` the text around it goes on.
            let void = kind == K::HTML_NAME && content_of(name.as_bytes()) == Content::None;
            Mode::Attributes(if void { Content::Text } else { Content::None })
        } else if kind == K::HTML_NAME {
            Mode::Attributes(content_of(name.as_bytes()))
        } else {
            Mode::Attributes(Content::Text)
        };
        let mut token = self.token(kind, gap, start, stop);
        if !(formed && well) {
            token.errors.push(error(
                codes::LEX0043,
                token.range,
                format!(
                    "`{}` is not the name of a tag: an element's holds letters, digits and \
                     `-`, a component's letters and digits, after names and `.` if it is in a \
                     module",
                    errors::echo(name)
                ),
            ));
        }
        token
    }

    /// Reads the `.` right after a part of a dotted name.
    pub(super) fn tag_dot(&mut self, end: bool) -> Token {
        let gap = self.state.pos;
        self.state.mode = Mode::TagName { end, dotted: true };
        self.token(K::DOT, gap, gap as usize, gap as usize + 1)
    }

    /// Reads the next token of a tag after its name (§2.10, Tags).
    pub(super) fn attributes(&mut self, content: Content) -> Token {
        let b = self.text.as_bytes();
        let gap = self.state.pos;
        let start = self.tag_trivia(gap as usize);
        let Some(&first) = b.get(start) else {
            return self.token(K::EOF, gap, start, start);
        };
        match first {
            b'>' => {
                let mode = match content {
                    Content::None => {
                        self.frames.leave(&mut self.state);
                        return self.token(K::TAG_END, gap, start, start + 1);
                    }
                    Content::Text => Mode::Text,
                    Content::Raw => Mode::RawText,
                };
                self.state.mode = mode;
                let mut token = self.token(K::TAG_END, gap, start, start + 1);
                token.flags = TokenFlags::OPENS_CONTENT;
                token
            }
            b'/' if b.get(start + 1) == Some(&b'>') => {
                self.frames.leave(&mut self.state);
                self.token(K::TAG_SELF_CLOSE, gap, start, start + 2)
            }
            b'=' => self.token(K::EQ, gap, start, start + 1),
            b'"' => self.string(gap, start, 1, [K::STRING, K::STRING_START]),
            b'\'' => self.raw(gap, start, 1, Raw::String),
            b'{' => self.hole(gap, start),
            _ => self.attribute_name(gap, start, first),
        }
    }

    /// Reads an attribute's name, or what stands where one is expected.
    fn attribute_name(&mut self, gap: u32, start: usize, first: u8) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        let (mut end, _) = run(b, start, ATTRIBUTE_NAME);
        let mut formed = true;
        if class_at(b, end) & WIDE != 0 {
            let wide = wide_run(text, end, ATTRIBUTE_NAME);
            formed = wide == end;
            end = wide;
        }
        let begins = class(first) & (LETTER | UNDERSCORE) != 0 || matches!(first, b':' | b'@');
        if !begins {
            return self.no_tag_token(gap, start, end);
        }
        // What stands right before it, when nothing separates the two.
        let touching = start == gap as usize
            && (class(b[start - 1]) & NAME != 0 || matches!(b[start - 1], b'"' | b'\'' | b'}'));
        let mut token = self.token(K::ATTR_NAME, gap, start, end);
        let r = token.range;
        if touching {
            token.errors.push(error(
                codes::LEX0045,
                r,
                format!(
                    "white space separates attributes: write a space before `{}`",
                    errors::echo(&text[start..end])
                ),
            ));
        }
        if !formed {
            token.errors.push(error(
                codes::LEX0044,
                r,
                format!(
                    "`{}` is not an attribute's name: it holds a character outside ASCII",
                    errors::echo(&text[start..end])
                ),
            ));
        }
        token
    }

    /// Characters that begin no token of a tag: a run shaped like a name,
    /// `start..end`, or one character when the run is empty.
    #[cold]
    fn no_tag_token(&mut self, gap: u32, start: usize, end: usize) -> Token {
        let b = self.text.as_bytes();
        let c = char_at(self.text, start).unwrap_or('\0');
        let end = end.max(start + c.len_utf8());
        let mut token = self.token(K::ERROR_TOKEN, gap, start, end);
        token.errors.push(if bytes::is_control(b[start]) {
            errors::control(start, b[start])
        } else if c == '\r' {
            errors::lone_return(token.range)
        } else if c.is_ascii() || end == start + c.len_utf8() && !c.is_alphanumeric() {
            errors::no_tag_token(token.range, c)
        } else {
            errors::wide_name(token.range, &self.text[start..end])
        });
        token
    }

    /// Reads the next token of an element's or a fragment's content (§2.10,
    /// Text).
    pub(super) fn markup_text(&mut self) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        let gap = self.state.pos;
        let start = gap as usize;
        match b.get(start) {
            None => return self.token(K::EOF, gap, start, start),
            Some(b'{') => return self.hole(gap, start),
            Some(b'<') => return self.markup_opening(gap, start),
            Some(_) => {}
        }
        let mut i = start;
        let mut clean = true;
        loop {
            i = plain(b, i, bytes::IN_TEXT);
            match b.get(i) {
                None | Some(b'<' | b'{') => break,
                // `\{` opens no hole; a `}` ends nothing, escaped or not.
                Some(b'\\') => i += if b.get(i + 1) == Some(&b'{') { 2 } else { 1 },
                Some(_) => {
                    clean &= b[i] == b'\r' && !is_lone_return(b, i);
                    i += 1;
                }
            }
        }
        let mut token = self.token(K::TEXT, gap, start, i);
        if !clean {
            errors::bad_characters(b, start, i, &mut token.errors);
        }
        token
    }

    /// Reads the token that the `<` at `start`, in text, begins.
    fn markup_opening(&mut self, gap: u32, start: usize) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        match b.get(start + 1) {
            Some(b'/') if b.get(start + 2) == Some(&b'>') => {
                self.frames.leave(&mut self.state);
                self.token(K::FRAGMENT_END, gap, start, start + 3)
            }
            Some(b'/') => self.open_end_tag(start),
            Some(b'>') => self.open_fragment(gap, start),
            Some(c) if class(*c) & LETTER != 0 => self.open_tag(gap, start),
            Some(b'!') if b[start..].starts_with(b"<!--") => self.markup_comment(gap, start),
            next => {
                let mut token = self.token(K::ERROR_TOKEN, gap, start, start + 1);
                let r = token.range;
                let doctype = next == Some(&b'!')
                    && b.get(start + 2..start + 9)
                        .is_some_and(|word| word.eq_ignore_ascii_case(b"doctype"));
                token.errors.push(if doctype {
                    error(
                        codes::LEX0041,
                        r,
                        "a document type is not written: every page gets one",
                    )
                } else {
                    error(
                        codes::LEX0040,
                        r,
                        "this `<` begins no tag and no comment: write `{'<'}` for the character",
                    )
                });
                token
            }
        }
    }

    /// Reads the comment at `start` (§2.10, Text).
    fn markup_comment(&mut self, gap: u32, start: usize) -> Token {
        let b = self.text.as_bytes();
        let from = start + 4;
        let mut i = from;
        let mut clean = true;
        let closed = loop {
            i = plain(b, i, bytes::IN_COMMENT);
            match b.get(i) {
                None => break false,
                Some(b'-') if b[i..].starts_with(b"-->") => break true,
                Some(b'-') => i += 1,
                Some(_) => {
                    clean &= b[i] == b'\r' && !is_lone_return(b, i);
                    i += 1;
                }
            }
        };
        let mut token = self.token(K::COMMENT, gap, start, if closed { i + 3 } else { i });
        if !closed {
            token.errors.push(error(
                codes::LEX0042,
                range(start, from),
                "this comment is not closed: write `-->`",
            ));
        }
        if !clean {
            errors::bad_characters(b, from, i, &mut token.errors);
        }
        token
    }

    /// Reads the body of a `script` or `style` element, or the end tag after
    /// it (§2.10, Raw text).
    pub(super) fn raw_text(&mut self) -> Token {
        let b = self.text.as_bytes();
        let gap = self.state.pos;
        let start = gap as usize;
        let mut i = start;
        let mut clean = true;
        loop {
            i = plain(b, i, bytes::IN_RAW_TEXT);
            match b.get(i) {
                None => break,
                Some(b'<') if ends_raw_text(&b[i..]) => break,
                Some(b'<') => i += 1,
                Some(_) => {
                    clean &= b[i] == b'\r' && !is_lone_return(b, i);
                    i += 1;
                }
            }
        }
        if i == start {
            return match b.get(i) {
                None => self.token(K::EOF, gap, start, start),
                Some(_) => self.open_end_tag(start),
            };
        }
        let mut token = self.token(K::RAW_TEXT, gap, start, i);
        if !clean {
            errors::bad_characters(b, start, i, &mut token.errors);
        }
        token
    }
}

/// Whether `rest` begins with `</script` or `</style`, in any case. Either
/// ends the body of either element, as §2.10 is written.
fn ends_raw_text(rest: &[u8]) -> bool {
    let is = |end: &[u8]| {
        rest.get(..end.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(end))
    };
    is(b"</script") || is(b"</style")
}
