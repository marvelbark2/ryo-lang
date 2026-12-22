//! What is to be printed of one item: a flat list of steps, and the groups
//! that are each printed whole or broken.
//!
//! [`super::build`] writes a [`Doc`] from the tree, [`super::print`] reads it.
//!
//! # Measuring
//!
//! While a document is written, [`Doc::pos`] is the width it would have on one
//! line. Line ends are of three sorts, and a group is told what it needs of
//! each when it closes:
//!
//! - *fixed*: those that the tokens and comments of the text decide: inside a
//!   literal or markup, after a comment, and in a brace pair that holds one of
//!   these or two statements. They cut a group into lines, which are measured
//!   one by one ([`Size`]).
//! - *hard*: those that a bracket around them cannot be printed whole with:
//!   after a comment and in a brace pair that must break, for whatever reason.
//!   The lines that belong to a literal or to markup are not.
//! - *any* of them, which keep a brace pair from standing on one line.
//!
//! A brace pair that is broken only because its author broke it is not fixed:
//! its width counts as if it were whole. The printer breaks a pair that is too
//! wide, and so makes it such a pair; if that changed how the operators or the
//! chain around it are measured, a second formatting could decide otherwise
//! than the first.

/// No group.
pub(super) const NONE: u32 = u32::MAX;

/// The widest line, in scalar values.
pub(super) const WIDTH: u32 = 100;

/// What is broken or not as one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shape {
    /// `( )`, or `[ ]`; `call` for the arguments of a call.
    Bracket { call: bool },
    /// `{ }` or `.{ }` of code.
    Brace,
    /// The `{ }` of a hole in markup.
    Hole,
    /// A start tag.
    Tag,
    /// Operators of one level, the suffixes of one operand, or a `require`
    /// with its `else`.
    Operators,
}

/// A place in the text of a [`Doc`]: the width before it on its line, and how
/// many line ends of each sort are before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Mark {
    pub(super) pos: u32,
    pub(super) fixed: u32,
    pub(super) hard: u32,
    pub(super) any: u32,
}

/// The size of a group: its width, or that of its lines if fixed line ends cut
/// it. A line begins at a column of its own (`abs`) after a line end inside a
/// literal, and else at the indentation of the group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Size {
    /// The width of the first line, or of all if `cut` is false.
    first: u32,
    /// The widest of the lines between, from the indentation and from the
    /// margin.
    mid: u32,
    mid_abs: u32,
    /// The width of the last line.
    last: u32,
    last_abs: bool,
    /// Whether there is more than one line.
    pub(super) cut: bool,
}

/// A part of the text that is printed on one line, or broken at every step of
/// its own.
#[derive(Clone, Copy, Debug)]
pub(super) struct Group {
    pub(super) shape: Shape,
    /// Where it begins.
    pub(super) start: Mark,
    /// Of a pair: after its opening token, or the parameters of a block.
    pub(super) body: Mark,
    pub(super) size: Size,
    /// The width of what follows it on its line, up to the first place where
    /// a line can end.
    pub(super) rest: u32,
    /// Of a pair: the pair that closes just before it does, and the outermost
    /// operators that end there.
    pub(super) tail: u32,
    pub(super) tail_ops: u32,
    /// Whether a line can end at a step of its own.
    pub(super) breaks: bool,
    /// Whether it is broken even if it fits.
    pub(super) must: bool,
    /// Whether it holds a hard line end.
    pub(super) hard: bool,
    /// The [`Doc::lines`] before it.
    lines: u32,
}

/// Where a line begins, which gives its indentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum To {
    /// At an entry of the pair, or an attribute of the tag, that is open.
    Inner,
    /// At the closing token of that pair or tag.
    Outer,
    /// At an operand or a suffix of the operators that are open.
    Operand,
    /// Where only a comment ended the line, in the middle of an entry.
    Rest,
    /// There too, before a token that stands where the entry does.
    Same,
    /// At an item.
    Top,
}

/// What stands for a possible line end in a group that is not broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flat {
    Nothing,
    Space,
    CommaSpace,
    SemicolonSpace,
}

impl Flat {
    /// Its text.
    pub(super) fn text(self) -> &'static str {
        match self {
            Flat::Nothing => "",
            Flat::Space => " ",
            Flat::CommaSpace => ", ",
            Flat::SemicolonSpace => "; ",
        }
    }

    fn width(self) -> u32 {
        self.text().len() as u32
    }
}

/// One step of printing.
#[derive(Clone, Copy, Debug)]
pub(super) enum Op {
    /// A range of the source without a line end.
    Text {
        at: u32,
        len: u32,
        width: u32,
    },
    /// A range of the source with line ends, printed as it is: `head` is the
    /// width of its first line and `tail` that of its last.
    Lines {
        at: u32,
        len: u32,
        head: u32,
        tail: u32,
    },
    /// A separator that need not be in the source.
    Mark(u8),
    /// One space.
    Space,
    /// A group begins, or ends.
    Open(u32),
    Close(u32),
    /// A line end if the innermost group is broken, else `flat`. `mark` is a
    /// separator printed before the line end, or 0.
    Soft {
        to: To,
        flat: Flat,
        mark: u8,
        blank: bool,
    },
    /// A line end, with a blank line before the next if `blank`.
    Hard {
        to: To,
        blank: bool,
    },
    /// A comment that begins its line, or stands after code.
    Comment {
        at: u32,
        len: u32,
        width: u32,
        own: bool,
    },
    /// The content of an element begins, or ends.
    In,
    Out,
    /// `count` line ends in the content of an element; `end` if its end tag
    /// comes next.
    Ends {
        count: u32,
        end: bool,
    },
    /// Between a tag, a hole and a text beside each other in markup: what
    /// follows is not measured with what is before.
    Apart,
}

/// A line that has ended: its width up to there, whether that counts from the
/// margin, and the widest of the lines after it that are measured no more.
#[derive(Clone, Copy, Debug)]
struct Line {
    end: u32,
    abs: bool,
    mid: u32,
    mid_abs: u32,
}

/// The steps of one item.
#[derive(Debug, Default)]
pub(super) struct Doc {
    pub(super) ops: Vec<Op>,
    pub(super) groups: Vec<Group>,
    lines: Vec<Line>,
    /// The mark of the end.
    pub(super) now: Mark,
    /// Whether [`Mark::pos`] counts from the margin.
    abs: bool,
}

/// The scalar values of `text`.
pub(super) fn width(text: &str) -> u32 {
    if text.is_ascii() {
        text.len() as u32
    } else {
        text.chars().count() as u32
    }
}

impl Size {
    /// Whether it fits when its first line begins at the column `col`, its
    /// other lines at `indent`, and a width of `rest` follows it.
    pub(super) fn fits(&self, col: u32, indent: u32, rest: u32) -> bool {
        if !self.cut {
            return col + self.first + rest <= WIDTH;
        }
        let last = if self.last_abs { 0 } else { indent } + self.last;
        col + self.first <= WIDTH
            && indent + self.mid <= WIDTH
            && self.mid_abs <= WIDTH
            && last + rest <= WIDTH
    }
}

impl Doc {
    pub(super) fn group(&self, g: u32) -> &Group {
        &self.groups[g as usize]
    }

    pub(super) fn group_mut(&mut self, g: u32) -> &mut Group {
        &mut self.groups[g as usize]
    }

    /// Begins a group.
    pub(super) fn open(&mut self, shape: Shape) -> u32 {
        let g = self.new_group(shape);
        self.begin(g);
        g
    }

    /// Makes a group that begins later.
    pub(super) fn new_group(&mut self, shape: Shape) -> u32 {
        self.groups.push(Group {
            shape,
            start: Mark::default(),
            body: Mark::default(),
            size: Size::default(),
            rest: 0,
            tail: NONE,
            tail_ops: NONE,
            breaks: false,
            must: false,
            hard: false,
            lines: 0,
        });
        self.groups.len() as u32 - 1
    }

    /// Begins the group `g`, made before.
    pub(super) fn begin(&mut self, g: u32) {
        let (now, lines) = (self.now, self.lines.len() as u32);
        let group = self.group_mut(g);
        (group.start, group.body, group.lines) = (now, now, lines);
        self.ops.push(Op::Open(g));
    }

    /// Ends the group `g` and measures it. A brace pair that holds a line end
    /// must break.
    pub(super) fn close(&mut self, g: u32) {
        let now = self.now;
        let group = self.group_mut(g);
        group.hard = now.hard != group.start.hard;
        let (shape, body) = (group.shape, group.body);
        let (from, start) = (group.lines as usize, group.start);
        if shape == Shape::Brace && now.any != start.any {
            group.must = true;
        }
        let must = group.must;
        let size = self.fold(from, start.pos);
        self.group_mut(g).size = size;
        self.ops.push(Op::Close(g));
        if shape == Shape::Brace && must {
            self.now.hard += 1;
            self.now.any += 1;
            if size.cut {
                // Its lines are its own: outside, it is one line end between
                // what opens it and what closes it.
                self.lines.truncate(from);
                self.lines.push(Line {
                    end: body.pos,
                    abs: false,
                    mid: 0,
                    mid_abs: 0,
                });
                (self.now.pos, self.abs) = (1, false);
            }
        } else if shape == Shape::Hole && must {
            self.now.hard += 1;
            self.now.any += 1;
        }
    }

    /// The size of what is after the first `from` lines and the width `pos`;
    /// the lines there become one.
    fn fold(&mut self, from: usize, pos: u32) -> Size {
        let Some((first, others)) = self.lines[from..].split_first() else {
            return Size {
                first: self.now.pos - pos,
                ..Size::default()
            };
        };
        let first = *first;
        let mut size = Size {
            first: first.end.saturating_sub(pos),
            mid: first.mid,
            mid_abs: first.mid_abs,
            last: self.now.pos,
            last_abs: self.abs,
            cut: true,
        };
        for line in others {
            size.mid = size.mid.max(line.mid);
            size.mid_abs = size.mid_abs.max(line.mid_abs);
            let widest = if line.abs {
                &mut size.mid_abs
            } else {
                &mut size.mid
            };
            *widest = line.end.max(*widest);
        }
        self.lines.truncate(from + 1);
        self.lines[from].mid = size.mid;
        self.lines[from].mid_abs = size.mid_abs;
        size
    }

    /// Where markup begins, for [`Doc::end_markup`].
    pub(super) fn begin_markup(&self) -> (u32, u32) {
        (self.lines.len() as u32, self.now.hard)
    }

    /// Ends markup that began at `from`: its lines are its author's, so what
    /// is around it is measured by its first line and its last, and is not
    /// broken for what is between.
    pub(super) fn end_markup(&mut self, from: (u32, u32)) {
        self.lines.truncate(from.0 as usize + 1);
        if let Some(line) = self.lines.get_mut(from.0 as usize) {
            (line.mid, line.mid_abs) = (0, 0);
        }
        self.now.hard = from.1;
    }

    /// Ends the current line; the next begins at the margin if `abs`.
    fn cut(&mut self, abs: bool) {
        self.lines.push(Line {
            end: self.now.pos,
            abs: self.abs,
            mid: 0,
            mid_abs: 0,
        });
        self.now.fixed += 1;
        self.now.any += 1;
        (self.now.pos, self.abs) = (0, abs);
    }

    /// Adds `text`, which is at `at` in the source, as it is.
    pub(super) fn text(&mut self, at: u32, text: &str) {
        let len = text.len() as u32;
        let Some(first) = text.find('\n') else {
            let width = width(text);
            self.now.pos += width;
            if let Some(Op::Text {
                at: from,
                len: before,
                width: sum,
            }) = self.ops.last_mut()
                && *from + *before == at
            {
                *before += len;
                *sum += width;
            } else {
                self.ops.push(Op::Text { at, len, width });
            }
            return;
        };
        let last = text.rfind('\n').unwrap_or(first) + 1;
        let head = width(text[..first].trim_end_matches('\r'));
        let tail = width(&text[last..]);
        self.now.pos += head;
        self.cut(true);
        self.now.pos = tail;
        self.ops.push(Op::Lines {
            at,
            len,
            head,
            tail,
        });
    }

    /// Adds a step that has no width.
    pub(super) fn step(&mut self, op: Op) {
        self.ops.push(op);
    }

    /// Adds a separator, if `c` is not 0.
    pub(super) fn mark(&mut self, c: u8) {
        if c != 0 {
            self.now.pos += 1;
            self.ops.push(Op::Mark(c));
        }
    }

    /// Adds the space before the token at `next`; `text` is the source.
    pub(super) fn space(&mut self, next: u32, text: &str) {
        self.now.pos += 1;
        if let Some(Op::Text { at, len, width }) = self.ops.last_mut()
            && *at + *len + 1 == next
            && text.as_bytes()[next as usize - 1] == b' '
        {
            *len += 1;
            *width += 1;
        } else {
            self.ops.push(Op::Space);
        }
    }

    /// Adds a place where the innermost group, `g`, can break.
    pub(super) fn soft(&mut self, g: u32, to: To, flat: Flat, mark: u8, blank: bool) {
        self.now.pos += flat.width();
        self.group_mut(g).breaks = true;
        self.ops.push(Op::Soft {
            to,
            flat,
            mark,
            blank,
        });
    }

    /// Adds a line end.
    pub(super) fn line(&mut self, to: To, blank: bool) {
        self.cut(false);
        self.now.hard += 1;
        self.ops.push(Op::Hard { to, blank });
    }

    /// Adds a comment. A line end must follow it.
    pub(super) fn comment(&mut self, at: u32, text: &str, own: bool) {
        let width = width(text);
        self.now.pos += width + u32::from(!own);
        self.ops.push(Op::Comment {
            at,
            len: text.len() as u32,
            width,
            own,
        });
    }

    /// Adds `count` line ends in the content of an element.
    pub(super) fn ends(&mut self, count: u32, end: bool) {
        self.cut(false);
        self.ops.push(Op::Ends { count, end });
    }

    /// Gives each group its [`Group::rest`]: one pass over the steps, from
    /// the last to the first.
    pub(super) fn measure_rests(&mut self) {
        let mut rest = 0;
        for op in self.ops.iter().rev() {
            match *op {
                Op::Text { width, .. } => rest += width,
                Op::Lines { head, .. } => rest = head,
                Op::Mark(_) | Op::Space => rest += 1,
                Op::Close(g) => self.groups[g as usize].rest = rest,
                Op::Soft { mark, .. } => rest = u32::from(mark != 0),
                Op::Comment { width, own, .. } => rest = width + u32::from(!own),
                Op::Hard { .. } | Op::Ends { .. } | Op::Apart => rest = 0,
                Op::Open(_) | Op::In | Op::Out => {}
            }
        }
    }

    /// Forgets everything, keeping the memory.
    pub(super) fn clear(&mut self) {
        self.ops.clear();
        self.groups.clear();
        self.lines.clear();
        self.now = Mark::default();
        self.abs = false;
    }
}
