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
    forced: Option<Forced>,
}

/// A pair that is broken because the call that it ends stays closed around it.
#[derive(Clone, Copy, Debug)]
struct Forced {
    group: u32,
    /// The width of what follows it on its line.
    rest: u32,
}

/// How a call stays closed around the pair its last argument ends with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Closed {
    /// That pair is broken because the call is not.
    Breaking,
    /// That pair, or one that it ends with, is broken by its author.
    Broken,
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
    /// The next pair to be broken for the call around it.
    forced: Option<Forced>,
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

    /// Whether the line has room for the return type behind `group`, which
    /// begins here, if that is the parameters of a function: they are broken
    /// before the brackets in the type are. That does not help a type which is
    /// too wide on the line of their closing token as well. Then, as for one
    /// that is broken whatever fits, it is enough that they fit themselves, with
    /// what is before its first bracket: so a second run, which takes a pair
    /// that was too wide for one that its author broke, measures the same.
    fn has_room_for_type(&self, group: &Group) -> bool {
        let closer = self.level.min(self.line) * LEVEL + 1;
        let fits = |rest| group.size.fits(self.col, self.level, self.line, rest);
        group.returns == 0 || closer + group.returns > WIDTH || fits(group.returns)
    }

    /// Whether the call whose arguments are `group`, which cannot stand on
    /// one line, stays closed around the pair its last argument ends with:
    /// when that is broken there, all that is before it is on the line, and no
    /// operators around it would break instead of it. A width of `rest`
    /// follows the call.
    fn stays_closed(&self, doc: &Doc, group: &Group, rest: u32) -> Option<Closed> {
        if group.tail == NONE {
            return None;
        }
        let tail = doc.group(group.tail);
        let before = tail.start;
        if !tail.breaks
            || before.fixed != group.start.fixed
            || self.col + (tail.body - group.start.pos) > WIDTH
        {
            return None;
        }
        // What closes the call follows the pair.
        let rest = 1 + rest;
        if group.tail_ops != NONE {
            let ops = doc.group(group.tail_ops);
            let col = self.col + (ops.start.pos - group.start.pos);
            if !ops.size.fits(col, self.level, self.line, rest) {
                return None;
            }
        }
        if group.sure || before.any == group.start.any {
            // The pair holds what breaks it, or it stands where it would if the
            // call were on one line, and that is too long.
            return Some(Closed::Breaking);
        }
        // Braces before it are broken only because their author broke them. So
        // it stands behind the last of their closing tokens, where it may fit.
        let line = self.level.min(self.line);
        let col = line * LEVEL + (before.pos - before.closer);
        if !tail.size.fits(col, self.level, line, rest) {
            return Some(Closed::Breaking);
        }
        if tail.ends_broken {
            return Some(Closed::Broken);
        }
        // The call is opened to leave it whole. In the last argument, behind
        // braces in the same, it is a level deeper then, and must fit there too:
        // else it would be broken, and a second run would take that for its
        // author's doing.
        let inner = self.level + 1;
        let col = inner * LEVEL + (before.pos - before.closer.max(group.entry));
        let whole = tail.size.fits(col, inner, inner, tail.rest);
        (!whole).then_some(Closed::Breaking)
    }

    /// Begins the group `g`.
    fn open(&mut self, doc: &Doc, g: u32) {
        let group = doc.group(g);
        let forced = self.forced.take_if(|f| f.group == g);
        let rest = forced.map_or(group.rest, |f| f.rest);
        let forced = forced.is_some();
        let after = self.forced;
        let broken = group.breaks
            && match group.shape {
                Shape::Brace => forced || group.must || !self.fits(group),
                Shape::Hole => group.must,
                Shape::Tag => group.sure || !self.fits(group),
                Shape::Operators => group.must || !self.fits(group),
                Shape::Bracket { call } => {
                    let whole =
                        !forced && !group.sure && self.fits(group) && self.has_room_for_type(group);
                    let closed = if whole || !call {
                        None
                    } else {
                        self.stays_closed(doc, group, rest)
                    };
                    if closed == Some(Closed::Breaking) {
                        self.forced = Some(Forced {
                            group: group.tail,
                            rest: 1 + rest,
                        });
                    }
                    !whole && closed.is_none()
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
        self.forced = None;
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
                Op::Apart | Op::Returns { .. } => {}
            }
        }
    }
}
