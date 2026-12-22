//! The second half of the formatter: writes the steps of a [`Doc`], deciding
//! at each group whether it is broken.
//!
//! A group is decided when it begins, from the column it begins at, its
//! [`Size`](super::doc::Size) and what follows it on its line; nothing is
//! printed twice and nothing is looked at again.

use super::doc::{Doc, Flat, Group, LEVEL, NONE, Op, Shape, To, WIDTH};

/// A group or an element that has begun.
#[derive(Clone, Copy, Debug)]
struct Frame {
    /// Whether its steps are line ends.
    broken: bool,
    /// The level of what stands beside it, which is that of its entries less
    /// one.
    level: u32,
    /// The level of its closing token on a line of its own: that of the line
    /// it begins on, if that is less.
    outer: u32,
    /// Whether it begins on a line that continues another.
    continued: bool,
    /// The [`Printer::forced`] that is still to come after it.
    forced: u32,
}

/// The text printed so far, and where it stands.
#[derive(Debug, Default)]
pub(super) struct Printer {
    pub(super) out: String,
    /// The width of the current line so far.
    col: u32,
    /// The level at which a line of the entry that is open begins.
    level: u32,
    /// The level at which the current line begins, but after a hole or an
    /// element that of the line where that began, and after operators none
    /// deeper than they are: so what is broken in one of them moves no closing
    /// token after it.
    line: u32,
    /// Whether [`Printer::level`] is one more because a comment ended a line
    /// in the middle of the entry.
    continued: bool,
    frames: Vec<Frame>,
    /// The level of the end tag of the element whose start tag was printed
    /// last.
    tag: u32,
    /// The next group that is broken because the call around it is not.
    forced: u32,
}

impl Printer {
    /// Ends the line and begins one at `level`; `blank` puts a blank line
    /// between.
    fn line(&mut self, level: u32, blank: bool) {
        self.out.push('\n');
        if blank {
            self.out.push('\n');
        }
        self.indent(level);
    }

    fn indent(&mut self, level: u32) {
        const SPACES: &str = "                                                                ";
        let mut n = (level * LEVEL) as usize;
        self.line = level;
        self.col = level * LEVEL;
        while n > SPACES.len() {
            self.out.push_str(SPACES);
            n -= SPACES.len();
        }
        self.out.push_str(&SPACES[..n]);
    }

    /// Ends the line and begins one where `to` says.
    fn line_to(&mut self, to: To, blank: bool) {
        let frame = self.frames.last().copied();
        let at = match (to, frame) {
            (To::Inner, Some(frame)) => {
                self.level = frame.level + 1;
                self.continued = false;
                self.level
            }
            (To::Operand, Some(frame)) => {
                self.level = frame.level + 1;
                self.level
            }
            (To::Outer, Some(frame)) => {
                self.level = frame.level;
                self.continued = frame.continued;
                frame.outer
            }
            (To::Rest, _) => {
                if !self.continued {
                    self.level += 1;
                    self.continued = true;
                }
                self.level
            }
            (To::Same, _) => self.level,
            (To::Top, _) | (To::Inner | To::Operand | To::Outer, None) => {
                self.level = 0;
                self.continued = false;
                0
            }
        };
        self.line(at, blank);
    }

    /// Whether `group`, which begins here, fits.
    fn fits(&self, group: &Group) -> bool {
        group.size.fits(self.col, self.level, self.line, group.rest)
    }

    /// Whether the call whose arguments are `group`, which cannot stand on
    /// one line, stays closed around the pair its last argument ends with,
    /// which is then broken: when all that is before that pair is on the line,
    /// and no operators around the pair would break instead of it.
    fn stays_closed(&self, doc: &Doc, group: &Group) -> bool {
        if group.tail == NONE {
            return false;
        }
        let tail = doc.group(group.tail);
        let before = tail.start;
        if !tail.breaks
            || before.hard != group.start.hard
            || before.fixed != group.start.fixed
            || self.col + (tail.body - group.start.pos) > WIDTH
        {
            return false;
        }
        group.tail_ops == NONE || {
            let ops = doc.group(group.tail_ops);
            let col = self.col + (ops.start.pos - group.start.pos);
            ops.size.fits(col, self.level, self.line, 1 + group.rest)
        }
    }

    /// Begins the group `g`.
    fn open(&mut self, doc: &Doc, g: u32) {
        let group = doc.group(g);
        let forced = self.forced == g;
        if forced {
            self.forced = NONE;
        }
        let after = self.forced;
        let broken = group.breaks
            && match group.shape {
                Shape::Brace => forced || group.must || !self.fits(group),
                Shape::Hole => group.must,
                Shape::Tag => group.hard || !self.fits(group),
                Shape::Operators => !self.fits(group),
                Shape::Bracket { call } => {
                    let whole = !forced && !group.hard && self.fits(group);
                    let closed = !whole && call && self.stays_closed(doc, group);
                    if closed {
                        self.forced = group.tail;
                    }
                    !whole && !closed
                }
            };
        self.frames.push(Frame {
            broken,
            level: self.level,
            outer: self.level.min(self.line),
            continued: self.continued,
            forced: after,
        });
        if group.shape == Shape::Hole {
            // What is in it is an entry of its own.
            self.level += 1;
            self.continued = false;
        }
    }

    /// Ends what began last.
    fn close(&mut self) -> Option<Frame> {
        let frame = self.frames.pop()?;
        self.level = frame.level;
        self.continued = frame.continued;
        self.forced = frame.forced;
        Some(frame)
    }

    /// Prints the steps of `doc`, whose source is `text`.
    pub(super) fn print(&mut self, doc: &Doc, text: &str) {
        self.forced = NONE;
        let slice = |at: u32, len: u32| &text[at as usize..(at + len) as usize];
        for op in &doc.ops {
            match *op {
                Op::Text { at, len, width } => {
                    self.out.push_str(slice(at, len));
                    self.col += width;
                }
                Op::Lines { at, len, tail, .. } => {
                    self.out.push_str(slice(at, len));
                    self.col = tail;
                }
                Op::Mark(c) => {
                    self.out.push(char::from(c));
                    self.col += 1;
                }
                Op::Space => {
                    self.out.push(' ');
                    self.col += 1;
                }
                Op::Open(g) => self.open(doc, g),
                Op::Close(g) => {
                    if let Some(frame) = self.close() {
                        match doc.group(g).shape {
                            Shape::Tag => self.tag = frame.outer,
                            Shape::Hole => self.line = frame.outer,
                            // What follows them on their last line belongs to
                            // the entry again.
                            Shape::Operators => self.line = self.line.min(self.level),
                            _ => {}
                        }
                    }
                }
                Op::Soft {
                    to,
                    flat,
                    mark,
                    blank,
                } => {
                    if self.frames.last().is_some_and(|f| f.broken) {
                        if mark != 0 {
                            self.out.push(char::from(mark));
                        }
                        self.line_to(to, blank);
                    } else if flat != Flat::Nothing {
                        self.out.push_str(flat.text());
                        self.col += flat.text().len() as u32;
                    }
                }
                Op::Hard { to, blank } => self.line_to(to, blank),
                Op::Comment {
                    at,
                    len,
                    width,
                    own,
                } => {
                    if !own {
                        self.out.push(' ');
                    }
                    self.out.push_str(slice(at, len));
                    self.col += width + u32::from(!own);
                }
                Op::In => {
                    self.frames.push(Frame {
                        broken: true,
                        level: self.level,
                        outer: self.tag,
                        continued: self.continued,
                        forced: self.forced,
                    });
                    self.level += 1;
                }
                Op::Out => {
                    if let Some(frame) = self.close() {
                        self.line = frame.outer;
                    }
                }
                Op::Ends { count, end } => {
                    for _ in 1..count {
                        self.out.push('\n');
                    }
                    let level = match self.frames.last() {
                        Some(frame) if end => frame.outer,
                        _ => self.level,
                    };
                    self.line(level, false);
                }
                Op::Apart => {}
            }
        }
    }
}
