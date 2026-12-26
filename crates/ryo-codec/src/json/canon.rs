//! From any JSON to the one text that stands for its value: members in the
//! order of their names, no blanks, the shortest escapes, and every number as
//! it came.
//!
//! One pass writes the text while the input is checked. An object whose
//! members came out of order is noted, with where each of them stands, and a
//! second pass moves the members of all such objects at once. So it costs two
//! copies at most, and not one for each level that an object lies in.

use std::ops::Range;

use super::NotJson;
use super::scan::{Scanner, Token, put_text, text_order};

/// A value written in its one form.
pub(super) struct Canonical {
    pub(super) text: Vec<u8>,
    /// Where the elements of an array begin, or the members of an object.
    pub(super) children: Vec<u32>,
}

/// Why there is no such text.
pub(super) enum Refusal {
    NotJson(NotJson),
    /// An object has two members of one name. The input was checked to the end
    /// of the value all the same.
    Repeated,
    /// It is longer than four gigabytes.
    TooLong,
}

impl From<NotJson> for Refusal {
    fn from(reason: NotJson) -> Refusal {
        Refusal::NotJson(reason)
    }
}

/// A member in the text: from the first quote of its name on.
#[derive(Clone, Copy)]
struct Member {
    start: u32,
    /// The other quote of its name.
    name_end: u32,
    end: u32,
}

/// An array or an object that is being written.
struct Open {
    object: bool,
    first: bool,
    /// Whether the names came in ascending order so far, none of them twice.
    ascending: bool,
    start: u32,
    /// Where its members begin in [`Writer::members`].
    members: usize,
}

/// An object whose members have to change places.
struct Unsorted {
    span: Range<u32>,
    /// Its members in [`Writer::moved`], in the order that they should have.
    members: Range<usize>,
}

#[derive(Default)]
struct Writer {
    text: Vec<u8>,
    children: Vec<u32>,
    open: Vec<Open>,
    /// The members of the open objects.
    members: Vec<Member>,
    unsorted: Vec<Unsorted>,
    moved: Vec<Member>,
    repeated: bool,
}

/// Reads the value that `token` begins. `room` is a guess of its size.
pub(super) fn canonical(
    scan: &mut Scanner<'_>,
    token: Token<'_>,
    room: usize,
) -> Result<Canonical, Refusal> {
    let mut writer = Writer {
        text: Vec::with_capacity(room),
        ..Writer::default()
    };
    writer.value(token)?;
    while let Some(open) = writer.open.last_mut() {
        let first = std::mem::replace(&mut open.first, false);
        if open.object {
            let Some(name) = scan.member(first)? else {
                writer.close_object()?;
                continue;
            };
            let start = writer.next_child(first)?;
            match name.plain() {
                Some(name) => {
                    writer.text.push(b'"');
                    writer.text.extend_from_slice(name.as_bytes());
                    writer.text.push(b'"');
                }
                None => put_text(&mut writer.text, &name.read()),
            }
            let name_end = writer.here()? - 1;
            writer.text.push(b':');
            writer.member(first, start, name_end);
        } else {
            if !scan.element(first)? {
                writer.text.push(b']');
                writer.open.pop();
                continue;
            }
            writer.next_child(first)?;
        }
        writer.value(scan.value()?)?;
    }
    // Every place that is kept lies before this one.
    writer.here()?;
    if writer.repeated {
        return Err(Refusal::Repeated);
    }
    Ok(writer.in_order())
}

/// The name of `member` in `text`, as it is written.
fn name(text: &[u8], member: Member) -> &[u8] {
    &text[member.start as usize + 1..member.name_end as usize]
}

impl Writer {
    fn here(&self) -> Result<u32, Refusal> {
        u32::try_from(self.text.len()).map_err(|_| Refusal::TooLong)
    }

    /// Writes a scalar, or opens an array or an object.
    fn value(&mut self, token: Token<'_>) -> Result<(), Refusal> {
        let object = match token {
            Token::Array => false,
            Token::Object => true,
            Token::Null => return self.put(b"null"),
            Token::Bool(true) => return self.put(b"true"),
            Token::Bool(false) => return self.put(b"false"),
            Token::Number(n) => return self.put(n.text().as_bytes()),
            Token::Text(t) => {
                match t.plain() {
                    Some(text) => {
                        self.text.push(b'"');
                        self.text.extend_from_slice(text.as_bytes());
                        self.text.push(b'"');
                    }
                    None => put_text(&mut self.text, &t.read()),
                }
                return Ok(());
            }
        };
        self.open.push(Open {
            object,
            first: true,
            ascending: true,
            start: self.here()?,
            members: self.members.len(),
        });
        self.put(if object { b"{" } else { b"[" })
    }

    fn put(&mut self, text: &[u8]) -> Result<(), Refusal> {
        self.text.extend_from_slice(text);
        Ok(())
    }

    /// Begins with the next element or member, and says where.
    fn next_child(&mut self, first: bool) -> Result<u32, Refusal> {
        if !first {
            self.text.push(b',');
        }
        let start = self.here()?;
        if self.open.len() == 1 {
            self.children.push(start);
        }
        Ok(start)
    }

    /// Notes a member of the last object, whose name was written.
    fn member(&mut self, first: bool, start: u32, name_end: u32) {
        let member = Member {
            start,
            name_end,
            end: start,
        };
        if !first && let Some(before) = self.members.last_mut() {
            before.end = start - 1;
            let before = name(&self.text, *before);
            let ascends = text_order(before, name(&self.text, member)).is_lt();
            if let Some(open) = self.open.last_mut() {
                open.ascending &= ascends;
            }
        }
        self.members.push(member);
    }

    fn close_object(&mut self) -> Result<(), Refusal> {
        let end = self.here()?;
        self.text.push(b'}');
        let Some(open) = self.open.pop() else {
            return Ok(());
        };
        if open.ascending {
            self.members.truncate(open.members);
            return Ok(());
        }
        let members = &mut self.members[open.members..];
        if let Some(last) = members.last_mut() {
            last.end = end;
        }
        let order = |a: &Member, b: &Member| text_order(name(&self.text, *a), name(&self.text, *b));
        members.sort_by(order);
        self.repeated |= members.windows(2).any(|m| order(&m[0], &m[1]).is_eq());
        let from = self.moved.len();
        self.moved.extend(self.members.drain(open.members..));
        self.unsorted.push(Unsorted {
            span: open.start..end + 1,
            members: from..self.moved.len(),
        });
        Ok(())
    }

    /// The text with every member in its place. That moves a member only
    /// within its object, so whatever lies outside of those objects stays
    /// where it is.
    fn in_order(self) -> Canonical {
        let Writer {
            text,
            mut children,
            mut unsorted,
            moved,
            ..
        } = self;
        if unsorted.is_empty() {
            return Canonical { text, children };
        }
        enum Rest {
            /// This part of the text.
            Span(Range<u32>),
            /// These members, and the end of their object.
            Members(Range<usize>, bool),
        }
        unsorted.sort_by_key(|u| u.span.start);
        let whole = text.len() as u32;
        // Whether the members of the value itself change places.
        let mut outermost = unsorted[0].span == (0..whole);
        if outermost {
            children.clear();
        }
        let mut out = Vec::with_capacity(text.len());
        let mut rest = vec![Rest::Span(0..whole)];
        while let Some(next) = rest.pop() {
            match next {
                Rest::Span(span) => {
                    let i = unsorted.partition_point(|u| u.span.start < span.start);
                    let next = unsorted.get(i).filter(|u| u.span.start < span.end);
                    let to = next.map_or(span.end, |u| u.span.start);
                    out.extend_from_slice(&text[span.start as usize..to as usize]);
                    if let Some(object) = next {
                        out.push(b'{');
                        rest.push(Rest::Span(object.span.end..span.end));
                        rest.push(Rest::Members(object.members.clone(), outermost));
                        outermost = false;
                    }
                }
                Rest::Members(mut members, outermost) => {
                    let Some(member) = members.next().map(|i| moved[i]) else {
                        out.push(b'}');
                        continue;
                    };
                    if out.last() != Some(&b'{') {
                        out.push(b',');
                    }
                    if outermost {
                        children.push(out.len() as u32);
                    }
                    rest.push(Rest::Members(members, outermost));
                    rest.push(Rest::Span(member.start..member.end));
                }
            }
        }
        Canonical {
            text: out,
            children,
        }
    }
}
