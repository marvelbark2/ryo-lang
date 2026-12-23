//! What is to be printed of one item: a flat list of steps, and the groups
//! that are each printed whole or broken.
//!
//! [`super::build`] writes a [`Doc`] from the tree, [`super::print`] reads it.
//!
//! # Measuring
//!
//! While a document is written, [`Mark::pos`] is the width it would have on one
//! line. Line ends are of these sorts, and a group is told what it needs of
//! each when it closes:
//!
//! - *fixed*: those that the tokens and comments of the text decide: inside a
//!   literal or markup, after a comment, and in a brace pair that holds one of
//!   these or two statements. They cut a group into lines, which are measured
//!   one by one ([`Size`]).
//! - *sure*: those of them that a bracket or a tag around them cannot be
//!   printed whole with: after a comment, and in such a brace pair. The lines
//!   that belong to a literal or to markup are not.
//! - *any* of these, and those in a brace pair that only its author broke. They
//!   keep a brace pair around them from standing on one line.
//!
//! A pair that holds a sure line end is broken whatever fits, unless a call
//! stays closed around its last argument. Its lines are its own then: what is
//! around it is measured up to what opens it, and on from what closes it. The
//! same goes for operators with a comment at a place where they can break, for
//! they break together: they are measured up to the first such place, and on
//! from the last.
//!
//! # Levels
//!
//! A line counts with its indentation. A [`Doc`] counts the levels as the
//! printer does, for the case that nothing is broken but what must be. When
//! the printer comes to a group it may have broken more, and then all lines of
//! the group are deeper by as much; so a [`Size`] counts from the level of the
//! group. Two kinds of lines stand elsewhere ([`Begin`]): those that begin
//! behind a line end in a literal, and in markup, where a hole is a level that
//! no line end begins, those of a closing token.
//!
//! # What a group cannot see
//!
//! A brace pair that is broken only because its author broke it is not fixed:
//! its width counts as if it were whole, and what is around it can be printed
//! whole with it. The printer breaks a pair that is too wide, and so makes it
//! such a pair; if that changed how the brackets, the operators or the chain
//! around it are measured, a second formatting could decide otherwise than the
//! first.
//!
//! On a line that begins behind a literal this is not enough. If the pair is
//! broken there, its closing token begins a line of its own at its level,
//! which can be further to the right than where the literal ended. So such a
//! line has two widths, as if the pair were whole and as if it were broken
//! ([`Doc::other`]), and fits only if both do. The same goes for what is broken
//! for a line in the content of an element, which nothing around the element
//! measures: a pair, a tag, or operators, whose last operand begins a line then
//! ([`Doc::hidden`]). Whether that is broken depends on how deep it stands, so
//! the second width counts from a level on only.

/// No group.
pub(super) const NONE: u32 = u32::MAX;

/// The widest line, in scalar values.
pub(super) const WIDTH: u32 = 100;

/// The spaces of one level.
pub(super) const LEVEL: u32 = 2;

/// Where the lines of the entry that is open begin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Level {
    /// The level at which one begins.
    at: u32,
    /// Whether it is one more because a comment ended a line in the middle of
    /// the entry.
    continued: bool,
}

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
    pub(super) sure: u32,
    pub(super) any: u32,
    /// The width before the closing token of the last pair that is broken only
    /// because its author broke it, if there is one on the line: where that
    /// begins a line of its own, so does what follows it.
    pub(super) closer: u32,
}

/// Where a line of a group begins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Begin {
    /// At the level of the group, or a deeper one.
    #[default]
    Level,
    /// At that of the line that the group begins on, which is less.
    Line,
    /// At the margin, after a line end inside a literal.
    Margin,
}

/// The size of a group: its width, or that of its lines if fixed line ends cut
/// it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Size {
    /// The width of the first line, or of all if `cut` is false.
    first: u32,
    /// The widest of the lines between, by where they begin.
    mid: u32,
    mid_near: u32,
    mid_abs: u32,
    /// The width of the last line, and where it begins.
    last: u32,
    last_at: Begin,
    /// The width that the last line may have too ([`Doc::other`]), or 0, where
    /// it begins then, and the level of the group from which on it counts.
    other: u32,
    other_at: Begin,
    other_from: i32,
    /// Whether there is more than one line.
    cut: bool,
}

/// A part of the text that is printed on one line, or broken at every step of
/// its own.
#[derive(Clone, Copy, Debug)]
pub(super) struct Group {
    pub(super) shape: Shape,
    /// Where it begins.
    pub(super) start: Mark,
    /// The width of the line it begins on if it is broken: up to the end of
    /// what opens a pair, with the parameters of a block and a comment after
    /// it, or to that of the name of a tag.
    pub(super) body: u32,
    /// Of a block with a line end among its parameters: how many lines are
    /// before that of their `=>`, and the width up to there. Of operators the
    /// same of the last place where they can break.
    pub(super) split: Option<(u32, u32)>,
    pub(super) size: Size,
    /// The width of what follows it on its line, up to the first place where
    /// a line can end.
    pub(super) rest: u32,
    /// Of the parameters of a function: that of its whole return type and what
    /// follows, up to the first such place behind that or the first line end in
    /// a literal. It is 0 if there is no type, or if that is broken wherever it
    /// begins.
    pub(super) returns: u32,
    /// Of a pair: the pair that closes just before it does, and the outermost
    /// operators that end there.
    pub(super) tail: u32,
    pub(super) tail_ops: u32,
    /// Of a pair: the width before its last entry, where that begins on the
    /// line of the pair.
    pub(super) entry: u32,
    /// Of a pair: whether it is one of braces that are broken even if they
    /// fit, or a call that ends with such a pair.
    pub(super) ends_broken: bool,
    /// Whether a line can end at a step of its own.
    pub(super) breaks: bool,
    /// Whether it is broken even if it fits.
    pub(super) must: bool,
    /// Whether it holds a sure line end.
    pub(super) sure: bool,
    /// The [`Doc::lines`] before it.
    lines: u32,
    /// The level before it, and that of its closing token on a line of its
    /// own.
    level: Level,
    outer: u32,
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
    /// Between a tag, a hole and a text or a comment beside each other in
    /// markup: what follows is not measured with what is before.
    Apart,
    /// The end of the return type of the function whose parameters are the group
    /// `params`. Its first line is `width` wide, and `last` is the width of its
    /// last if a literal ends lines in it.
    Returns {
        params: u32,
        width: u32,
        last: Option<u32>,
    },
}

/// A width from the indentation of a level, or 0 if there is none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Span {
    level: u32,
    width: u32,
}

impl Span {
    /// The one that ends further to the right.
    fn max(self, other: Span) -> Span {
        let end = |span: Span| span.level * LEVEL + span.width;
        if end(other) > end(self) { other } else { self }
    }
}

/// How many levels deeper than counted a part with more than one line can
/// stand and is not broken: less than 0 if it is where it stands.
#[derive(Clone, Copy, Debug)]
struct Room {
    /// For the line that it begins on, and how many lines are before that.
    first: i32,
    lines: u32,
    /// For all others.
    others: i32,
}

impl Room {
    /// That of what is broken wherever it stands. A little can be taken from it
    /// and added.
    const NONE: i32 = i32::MIN / 2;

    /// That of what fits wherever it stands.
    const ANY: i32 = i32::MAX / 2;

    /// That of what is broken by its author: none wherever it stands.
    fn none(lines: u32) -> Room {
        Room {
            first: Room::NONE,
            lines,
            others: Room::NONE,
        }
    }

    /// For the lines that do not count for a part around it that begins after
    /// `lines` lines: the first of that is measured with it.
    fn within(self, lines: u32) -> i32 {
        if self.lines == lines {
            self.others
        } else {
            self.others.min(self.first)
        }
    }

    /// This one of a part, and `inner` of one in it.
    fn with(self, inner: Room) -> Room {
        let same = inner.lines == self.lines;
        Room {
            first: if same {
                self.first.min(inner.first)
            } else {
                self.first
            },
            others: self.others.min(inner.within(self.lines)),
            ..self
        }
    }
}

/// Another width that the current line has if a part that ended on it is
/// broken.
#[derive(Clone, Copy, Debug)]
struct Other {
    span: Span,
    /// The place up to which that is.
    pos: u32,
    /// The room of that part.
    room: Room,
    /// Whether it can be broken where what is around it fits, for its author
    /// broke it, or for a line in the content of an element.
    free: bool,
}

impl Other {
    /// The same up to `pos`.
    fn up_to(mut self, pos: u32) -> Other {
        self.span.width += pos - self.pos;
        self.pos = pos;
        self
    }
}

/// What was noted where a group began: [`Doc::other`] and [`Doc::hidden`].
#[derive(Clone, Copy, Debug, Default)]
struct Before {
    other: Option<Other>,
    hidden: Option<Other>,
    /// Of operators, the first place where they can break.
    place: Option<Place>,
}

/// A place where a line can end: how many lines are before its own, the width
/// up to there, and the other width.
#[derive(Clone, Copy, Debug)]
struct Place {
    lines: u32,
    pos: u32,
    other: Option<Other>,
}

/// A line that has ended.
#[derive(Clone, Copy, Debug)]
struct Line {
    /// Its width, from the margin if `abs`, and the level it begins at.
    end: u32,
    level: u32,
    abs: bool,
    /// The other width that it may have ([`Doc::other`]).
    other: Option<Other>,
    /// The widest of the lines after it that are measured no more: of those
    /// at the level at which this one begins, of the others from the level 0,
    /// and from the margin.
    near: Span,
    mid: u32,
    mid_abs: u32,
}

/// Where markup begins.
#[derive(Clone, Copy, Debug)]
pub(super) struct Markup {
    lines: u32,
    sure: u32,
    level: Level,
    outer: u32,
}

/// Where the return type of a function begins, with the space before its `->`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Returns {
    lines: u32,
    start: Mark,
}

/// The steps of one item.
#[derive(Debug, Default)]
pub(super) struct Doc {
    pub(super) ops: Vec<Op>,
    pub(super) groups: Vec<Group>,
    lines: Vec<Line>,
    /// Of each group that has begun and not ended, the innermost last.
    before: Vec<Before>,
    /// How many of them are operators.
    operators: u32,
    /// The mark of the end.
    pub(super) now: Mark,
    /// Whether [`Mark::pos`] counts from the margin.
    abs: bool,
    /// Of a line that begins behind a literal: the width that it has if a pair
    /// or tag that ended on it is broken, so that its closing token begins a
    /// line.
    other: Option<Other>,
    /// The same for a part that is not broken for all that is seen around it,
    /// or for the last operand of such operators: it counts from the end of
    /// the element on that it is in.
    hidden: Option<Other>,
    /// The width that the line has only because the author broke the last pair
    /// that ended on it: for a group that begins on it too.
    author: Option<Other>,
    /// Where a line of the entry that is open begins, and the level at which
    /// the current line does: both as if nothing were broken that need not be.
    level: Level,
    line: u32,
    /// The level at which the current line does if the brackets around it are
    /// broken, but after a hole or an element that of the line where that
    /// began, and after operators none deeper than they are: a closing token
    /// stands no deeper.
    begun: u32,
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
    /// Whether it fits when its first line begins at the column `col`, the
    /// level is `level`, that of the line `line`, and a width of `rest`
    /// follows it.
    pub(super) fn fits(&self, col: u32, level: u32, line: u32, rest: u32) -> bool {
        let from = |at: Begin| match at {
            Begin::Level => level * LEVEL,
            Begin::Line => level.min(line) * LEVEL,
            Begin::Margin => 0,
        };
        let fits = |width: u32, at: Begin| width == 0 || from(at) + width <= WIDTH;
        let other = self.other == 0
            || (level as i32) < self.other_from
            || from(self.other_at) + self.other + rest <= WIDTH;
        if !self.cut {
            return other && col + self.first + rest <= WIDTH;
        }
        col + self.first <= WIDTH
            && fits(self.mid, Begin::Level)
            && fits(self.mid_near, Begin::Line)
            && self.mid_abs <= WIDTH
            && from(self.last_at) + self.last + rest <= WIDTH
            && other
    }

    /// The room of `group`, which has this size, nothing following it; `line`
    /// is the line it begins on, and `before` what was noted there.
    fn room(&self, group: &Group, line: &Line, before: Before) -> Room {
        let (level, pos) = (group.level.at, group.start.pos);
        let at = |width: u32, moves: bool| match WIDTH as i32 - width as i32 {
            left if moves => left.div_euclid(LEVEL as i32),
            0.. => Room::ANY,
            _ => Room::NONE,
        };
        let from = |begin: Begin, width: u32| match begin {
            _ if width == 0 => Room::ANY,
            Begin::Level => at(level * LEVEL + width, true),
            Begin::Line => at(group.outer * LEVEL + width, true),
            Begin::Margin => at(width, false),
        };
        let begin = if line.abs { 0 } else { line.level * LEVEL };
        let other = from(self.other_at, self.other);
        let behind = |other: Option<Other>| match other {
            None => Room::ANY,
            Some(other) => {
                let Span { level, width } = other.up_to(pos).span;
                at(level * LEVEL + width + self.first, true).max(other.room.within(group.lines))
            }
        };
        let alone = match group.outer {
            outer if outer == level => at(level * LEVEL + self.first, true),
            _ => Room::ANY,
        };
        Room {
            // It begins that line if what is around it is broken, but not after
            // something in the content of an element; and the line can have
            // another width.
            first: at(begin + pos + self.first, !line.abs)
                .min(alone)
                .min(behind(before.other))
                .min(behind(before.hidden)),
            lines: group.lines,
            others: from(Begin::Level, self.mid)
                .min(from(Begin::Line, self.mid_near))
                .min(from(Begin::Margin, self.mid_abs))
                .min(from(self.last_at, self.last))
                .min(other.max(self.other_from - 1 - level as i32)),
        }
    }
}

impl Doc {
    pub(super) fn group(&self, g: u32) -> &Group {
        &self.groups[g as usize]
    }

    pub(super) fn group_mut(&mut self, g: u32) -> &mut Group {
        &mut self.groups[g as usize]
    }

    /// How many groups have begun and not ended.
    pub(super) fn depth(&self) -> usize {
        self.before.len()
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
            body: 0,
            split: None,
            size: Size::default(),
            rest: 0,
            returns: 0,
            tail: NONE,
            tail_ops: NONE,
            entry: 0,
            ends_broken: false,
            breaks: false,
            must: false,
            sure: false,
            lines: 0,
            level: Level::default(),
            outer: 0,
        });
        self.groups.len() as u32 - 1
    }

    /// Begins the group `g`, made before.
    pub(super) fn begin(&mut self, g: u32) {
        let (now, lines) = (self.now, self.lines.len() as u32);
        let (level, outer) = (self.level, self.outer());
        let (other, hidden) = (self.other, self.hidden);
        self.before.push(Before {
            other,
            hidden,
            place: None,
        });
        let group = self.group_mut(g);
        (group.start, group.body) = (now, now.pos);
        (group.lines, group.level, group.outer) = (lines, level, outer);
        let shape = group.shape;
        if shape == Shape::Hole {
            self.level = Level {
                at: level.at + 1,
                continued: false,
            };
        }
        self.operators += u32::from(shape == Shape::Operators);
        self.ops.push(Op::Open(g));
    }

    /// Ends the group `g` and measures it. A brace pair that holds a line end
    /// must break.
    pub(super) fn close(&mut self, g: u32) {
        let now = self.now;
        let group = self.group_mut(g);
        let (shape, start) = (group.shape, group.start);
        group.sure = now.sure != start.sure;
        if shape == Shape::Brace && now.any != start.any {
            group.must = true;
        }
        let tail = group.tail;
        let ends_broken = match shape {
            Shape::Brace => group.must,
            Shape::Bracket { call: true } if tail != NONE => self.group(tail).ends_broken,
            _ => false,
        };
        let group = self.group_mut(g);
        group.ends_broken = ends_broken;
        let group = *group;
        let before = self.before.pop().unwrap_or_default();
        let outer = group.outer;
        self.level = group.level;
        // Whether it is broken for sure, and whether it may be where nothing
        // around it shows that: because its author broke it, or a pair in it,
        // and all of it is on one line else.
        let cut = self.lines.len() > group.lines as usize;
        // A call may stay closed around the pair at its end, if all before that
        // is on one line.
        let closes = shape == Shape::Bracket { call: true }
            && group.tail != NONE
            && self.group(group.tail).start.fixed == start.fixed;
        let closed = closes && self.group(group.tail).start.sure == start.sure;
        let (broken, may) = match shape {
            Shape::Brace => (group.must && cut, group.must),
            Shape::Bracket { .. } => (group.sure && !closed, false),
            Shape::Tag => (group.sure, false),
            Shape::Hole | Shape::Operators => (false, false),
        };
        // The width of its closing token: that of a tag is the last step.
        let closer = Span {
            level: outer,
            width: match self.ops.last() {
                Some(Op::Text { width, .. }) if shape == Shape::Tag => *width,
                _ => 1,
            },
        };
        self.operators -= u32::from(shape == Shape::Operators);
        self.ops.push(Op::Close(g));
        if broken {
            // Outside, it is one line end between what opens it and what
            // closes it.
            let (at, end) = group.split.unwrap_or((group.lines, group.body));
            if self.lines.len() == at as usize {
                self.cut(false);
            }
            self.lines.truncate(at as usize + 1);
            let line = &mut self.lines[at as usize];
            (line.end, line.mid, line.mid_abs) = (end, 0, 0);
            line.near = Span::default();
            if at == group.lines {
                line.other = before.other.map(|other| other.up_to(end));
            }
            (self.now.pos, self.abs) = (closer.width, false);
            self.note_nothing();
            self.begins(outer);
        } else if group.must
            && let Some(place) = before.place
        {
            // A comment ended a line at one of their places, and from there on
            // each is a line end already.
            self.lines.truncate(place.lines as usize + 1);
            if let Some(line) = self.lines.last_mut() {
                (line.end, line.mid, line.mid_abs) = (place.pos, 0, 0);
                line.near = Span::default();
                line.other = place.other.map(|other| other.up_to(place.pos));
            }
        } else {
            let own = matches!(shape, Shape::Operators | Shape::Hole);
            if group.breaks && !own {
                // What is in it was measured as if it were broken.
                self.nearer(&group);
            }
            // Where operators can break last, if that is on the last line.
            let lines = self.lines.len() as u32;
            let operand = group.split.filter(|(at, _)| *at == lines);
            let size = self.fold(&group);
            self.group_mut(g).size = size;
            let mut closer = closer;
            if closes {
                // It ends on the line of the closing token of that pair then.
                closer = closer.max(self.since(self.inside(&group)));
                if cut {
                    closer = closer.max(self.since(self.hidden));
                }
            }
            if !group.breaks || shape == Shape::Hole {
                // Nothing in it changes the line that it ends on.
            } else if shape != Shape::Operators && !self.abs {
                // Nor does its closing token, which would begin that line no
                // deeper.
            } else if may {
                // Its closing token begins the line whatever is in it. What was
                // noted before it began counts on, for the printer can break
                // this pair where its author did not.
                let room = Room::none(group.lines);
                self.author = Some(self.wider(None, closer, room, true));
                self.other = Some(self.wider(before.other, closer, room, true));
            } else if cut {
                let first = &self.lines[group.lines as usize];
                let room = size.room(&group, first, before);
                self.may_break(&group, room, operand, closer);
            }
        }
        match shape {
            Shape::Operators => self.begun = self.begun.min(self.level.at),
            // A line that a comment ended in it is deeper than what follows.
            Shape::Hole => self.begun = outer,
            _ => {}
        }
        if group.must && matches!(shape, Shape::Brace | Shape::Hole) {
            self.now.sure += u32::from(cut);
            self.now.any += 1;
            self.now.closer = self.now.pos - 1;
        }
    }

    /// Notes the width of the current line for the case that `group` is broken
    /// because it does not fit: it ends here and has more than one line.
    fn may_break(&mut self, group: &Group, room: Room, operand: Option<(u32, u32)>, closer: Span) {
        match (group.shape, operand) {
            (Shape::Tag, _) => {
                self.other = Some(self.wider(self.other, closer, room, false));
                // What is in it is broken only where it is.
                self.hidden = self.hidden.filter(|other| other.free);
            }
            (Shape::Operators, Some((_, pos))) => {
                let level = group.level.at + 1;
                let width = self.now.pos - pos;
                self.hidden = Some(self.wider(self.hidden, Span { level, width }, room, false));
            }
            (Shape::Operators, None) => {
                // The last operand begins a line then, a level deeper, and so
                // does what is in it.
                let deeper = |level: u32| match level {
                    level if level <= group.outer => group.level.at + 1,
                    level => level + 1,
                };
                for other in self.hidden.iter_mut().chain(&mut self.other) {
                    other.span.level = deeper(other.span.level);
                    other.room.others -= 1;
                }
                if !self.abs {
                    let (level, width) = (deeper(self.line), self.now.pos);
                    let span = Span { level, width }.max(self.since(self.hidden));
                    self.hidden = Some(self.wider(self.hidden, span, room, false));
                }
            }
            _ => self.hidden = Some(self.wider(self.hidden, closer, room, false)),
        }
    }

    /// The level of the closing token of what begins here, on a line of its
    /// own: that of the line it begins on, if that is less.
    fn outer(&self) -> u32 {
        self.level.at.min(self.begun)
    }

    /// Of two widths that the current line may have the one that counts: that
    /// `noted` before, of a part of what ends here, and `span`, which it has if
    /// all of that is broken; `free` as in [`Other`].
    fn wider(&self, noted: Option<Other>, span: Span, room: Room, free: bool) -> Other {
        let other = Other {
            span,
            pos: self.now.pos,
            room,
            free,
        };
        // Only operators around a part can put it deeper than it is counted.
        let most = self.operators as i32;
        match noted {
            Some(noted) if noted.free && noted.room.first.min(noted.room.others) <= most => Other {
                span: span.max(self.since(Some(noted))),
                room: room.with(noted.room),
                free: true,
                ..other
            },
            // The part is not broken, or only where the whole is.
            _ => other,
        }
    }

    /// The width that was noted, up to here.
    fn since(&self, noted: Option<Other>) -> Span {
        noted.map_or(Span::default(), |other| other.up_to(self.now.pos).span)
    }

    /// The other width of the current line for a part of `group`, and not for
    /// what ended before that began.
    fn inside(&self, group: &Group) -> Option<Other> {
        if self.lines.len() > group.lines as usize {
            self.other
        } else {
            self.author.filter(|other| other.pos > group.start.pos)
        }
    }

    /// Measures the lines in `group` as they are if it is not broken: a level
    /// less deep, and those that a closing token begins at its own level.
    fn nearer(&mut self, group: &Group) {
        let lines = &mut self.lines[group.lines as usize..];
        let inner = group.level.at + 1;
        let level = |at: u32| match at {
            at if at == inner => group.outer,
            at => at.saturating_sub(1),
        };
        let nearer = |other: &mut Other| {
            other.span.level = level(other.span.level);
            other.room.others += 1;
            other.room.first += i32::from(other.room.lines > group.lines);
        };
        let noted = [&mut self.other, &mut self.hidden, &mut self.author];
        for other in noted.into_iter().flatten() {
            if !lines.is_empty() || other.pos > group.start.pos {
                nearer(other);
            }
        }
        if lines.is_empty() {
            return;
        }
        self.line = level(self.line);
        for (i, line) in lines.iter_mut().enumerate() {
            line.mid = line.mid.saturating_sub(LEVEL);
            line.near.level = level(line.near.level);
            if i > 0 {
                line.level = level(line.level);
                line.other.as_mut().map(nearer);
            }
        }
    }

    /// The size of what is in `group`, which ends here; its lines become one.
    fn fold(&mut self, group: &Group) -> Size {
        let from = group.lines as usize;
        let pos = group.start.pos;
        // Its closing tokens begin where the line does on which it begins, if
        // that is less deep than the group is: only the printer knows, which may
        // have broken more, so they are kept apart. Another line in it is at that
        // level only after a comment, and then all around it is broken, so that
        // the two are the same.
        let is_near = |level: u32| level == group.outer;
        // Where a line at `level` begins, and how much deeper than there.
        let at = |level: u32| match level {
            level if is_near(level) => (Begin::Line, 0),
            level => (Begin::Level, level.saturating_sub(group.level.at) * LEVEL),
        };
        let mut size = Size {
            first: self.now.pos.saturating_sub(pos),
            ..Size::default()
        };
        if let Some(other) = self.inside(group) {
            let (other_at, more) = at(other.span.level);
            size.other = self.since(Some(other)).width + more;
            size.other_at = other_at;
            size.other_from = group.level.at as i32 + other.room.within(group.lines) + 1;
        }
        let Some((first, others)) = self.lines[from..].split_first() else {
            return size;
        };
        let first = *first;
        let (mut near, mut mid) = (0, first.mid);
        let mut add = |span: Span, more: u32| {
            mid = mid.max(more);
            if is_near(span.level) {
                near = near.max(span.width);
            } else if span.width > 0 {
                mid = mid.max(span.level * LEVEL + span.width);
            }
        };
        let mut mid_abs = first.mid_abs;
        add(first.near, 0);
        for line in others {
            mid_abs = mid_abs.max(line.mid_abs);
            add(line.near, line.mid);
            // Only operators around it can put it deeper than it is counted.
            if let Some(other) = line.other
                && other.room.within(group.lines) < self.operators as i32
            {
                add(other.span, 0);
            }
            if line.abs {
                mid_abs = mid_abs.max(line.end);
            } else {
                let (level, width) = (line.level, line.end);
                add(Span { level, width }, 0);
            }
        }
        self.lines.truncate(from + 1);
        let line = &mut self.lines[from];
        (line.mid, line.mid_abs) = (mid, mid_abs);
        line.near = Span {
            level: group.outer,
            width: near,
        };
        size = Size {
            first: first.end.saturating_sub(pos),
            mid: mid.saturating_sub(group.level.at * LEVEL),
            mid_near: near,
            mid_abs,
            last: self.now.pos,
            last_at: Begin::Margin,
            cut: true,
            ..size
        };
        if !self.abs {
            let (last_at, more) = at(self.line);
            size.last_at = last_at;
            size.last += more;
        }
        size
    }

    /// Where markup begins, for [`Doc::end_markup`].
    pub(super) fn begin_markup(&self) -> Markup {
        Markup {
            lines: self.lines.len() as u32,
            sure: self.now.sure,
            level: self.level,
            outer: self.outer(),
        }
    }

    /// Ends markup that began at `from`: its lines are its author's, so what
    /// is around it is measured by its first line and its last, and is not
    /// broken for what is between.
    pub(super) fn end_markup(&mut self, from: Markup) {
        let cut = self.lines.len() > from.lines as usize;
        self.lines.truncate(from.lines as usize + 1);
        if let Some(line) = self.lines.get_mut(from.lines as usize) {
            (line.mid, line.mid_abs) = (0, 0);
            line.near = Span::default();
        }
        self.now.sure = from.sure;
        (self.level, self.begun) = (from.level, from.outer);
        if !cut {
            return;
        }
        // What is broken in it for a line that is not measured above may end on
        // this one. What ended last is around the other.
        for other in self.other.iter_mut().chain(&mut self.hidden) {
            other.free = true;
        }
        self.other = match (self.other, self.hidden) {
            (Some(one), Some(two)) => {
                let (inner, outer) = if one.pos > two.pos {
                    (two, one)
                } else {
                    (one, two)
                };
                Some(self.wider(Some(inner), self.since(Some(outer)), outer.room, true))
            }
            (one, two) => one.or(two),
        };
    }

    /// Where a return type begins, for [`Doc::end_returns`].
    pub(super) fn begin_returns(&self) -> Returns {
        Returns {
            lines: self.lines.len() as u32,
            start: self.now,
        }
    }

    /// Ends the return type that began at `from`. The parameters before it, the
    /// group `params`, are measured with all of it ([`Group::returns`]), unless
    /// it is broken wherever it begins: for a comment, for a pair in it that is,
    /// or for a line behind a literal. If a pair in it was printed in part
    /// already, it is so or is wider than a line, and the parameters are printed.
    pub(super) fn end_returns(&mut self, params: u32, from: Returns) {
        let (start, now) = (from.start, self.now);
        // The lines of a literal count for both of them, a pair for one.
        let pairs = now.any - start.any != now.fixed - start.fixed;
        if pairs || now.sure != start.sure {
            return;
        }
        let (width, last) = match self.lines[from.lines as usize..].split_first() {
            None => (now.pos - start.pos, None),
            Some((first, others)) => {
                let between = others.iter().map(|line| line.end.max(line.mid_abs));
                if between.max().unwrap_or(0).max(first.mid_abs) > WIDTH {
                    return;
                }
                (first.end - start.pos, Some(now.pos))
            }
        };
        self.ops.push(Op::Returns {
            params,
            width,
            last,
        });
    }

    /// Notes that the current line begins at `level`.
    fn begins(&mut self, level: u32) {
        (self.line, self.begun) = (level, level);
    }

    /// Ends the current line; the next begins at the margin if `abs`.
    fn cut(&mut self, abs: bool) {
        self.lines.push(Line {
            end: self.now.pos,
            other: self.other.map(|other| other.up_to(self.now.pos)),
            level: self.line,
            abs: self.abs,
            near: Span::default(),
            mid: 0,
            mid_abs: 0,
        });
        self.now.fixed += 1;
        self.now.any += 1;
        (self.now.pos, self.abs) = (0, abs);
        self.note_nothing();
    }

    /// A line begins that has one width.
    fn note_nothing(&mut self) {
        (self.other, self.hidden, self.author) = (None, None, None);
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

    /// Notes that all that opens the pair `g`, the innermost, is added.
    pub(super) fn opened(&mut self, g: u32) {
        let (pos, lines) = (self.now.pos, self.lines.len() as u32);
        let group = &mut self.groups[g as usize];
        match self.lines.get(group.lines as usize) {
            None => group.body = pos,
            Some(first) => (group.body, group.split) = (first.end, Some((lines, pos))),
        }
    }

    /// Adds a place where the innermost group, `g`, can break.
    pub(super) fn soft(&mut self, g: u32, to: To, flat: Flat, mark: u8, blank: bool) {
        let pos = self.now.pos;
        let group = self.group_mut(g);
        if group.shape == Shape::Tag && !group.breaks {
            group.body = pos;
        }
        group.breaks = true;
        let operators = group.shape == Shape::Operators;
        self.place(g);
        self.now.pos += flat.width();
        if operators {
            let split = (self.lines.len() as u32, self.now.pos);
            self.group_mut(g).split = Some(split);
        }
        if to == To::Inner {
            let entry = self.now.pos;
            self.group_mut(g).entry = entry;
            let at = self.group(g).level.at + 1;
            self.level = Level {
                at,
                continued: false,
            };
            self.begun = at;
        } else if to == To::Outer {
            self.begun = self.group(g).outer;
        }
        self.ops.push(Op::Soft {
            to,
            flat,
            mark,
            blank,
        });
    }

    /// Notes the first place where the innermost group, `g`, can break, if
    /// that is operators.
    fn place(&mut self, g: u32) {
        let place = Place {
            lines: self.lines.len() as u32,
            pos: self.now.pos,
            other: self.other,
        };
        if self.group(g).shape == Shape::Operators
            && let Some(before) = self.before.last_mut()
        {
            before.place.get_or_insert(place);
        }
    }

    /// Adds a line end in the group `g`, or in none.
    pub(super) fn line(&mut self, g: u32, to: To, blank: bool) {
        if g != NONE {
            self.place(g);
        }
        self.cut(false);
        let group = self.groups.get(g as usize);
        let (group, outer) = group.map_or((Level::default(), 0), |g| (g.level, g.outer));
        let level = &mut self.level;
        match to {
            To::Inner => (level.at, level.continued) = (group.at + 1, false),
            To::Operand => level.at = group.at + 1,
            To::Rest if !level.continued => (level.at, level.continued) = (level.at + 1, true),
            To::Rest | To::Same => {}
            To::Outer => *level = group,
            To::Top => *level = Level::default(),
        }
        let at = if to == To::Outer { outer } else { level.at };
        self.begins(at);
        self.now.sure += 1;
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

    /// Begins the content of an element, whose start tag has ended.
    pub(super) fn begin_content(&mut self, from: Markup) {
        if self.lines.len() > from.lines as usize {
            // Nothing in the content shows that the start tag is broken.
            for other in self.other.iter_mut().chain(&mut self.hidden) {
                other.free = true;
            }
        }
        self.level.at += 1;
        self.ops.push(Op::In);
    }

    /// Adds `count` line ends in the content of an element; `end` is where
    /// that began if its end tag comes next.
    pub(super) fn ends(&mut self, count: u32, end: Option<Markup>) {
        self.cut(false);
        self.begins(end.map_or(self.level.at, |from| from.outer));
        let end = end.is_some();
        self.ops.push(Op::Ends { count, end });
    }

    /// Gives each group its [`Group::rest`], and its [`Group::returns`]: one
    /// pass over the steps, from the last to the first.
    pub(super) fn measure_rests(&mut self) {
        let mut rest = 0;
        for op in self.ops.iter().rev() {
            match *op {
                Op::Text { width, .. } => rest += width,
                Op::Lines { head, .. } => rest = head,
                Op::Mark(_) | Op::Space => rest += 1,
                Op::Close(g) => self.groups[g as usize].rest = rest,
                Op::Returns {
                    params,
                    width,
                    last,
                } => {
                    self.groups[params as usize].returns = match last {
                        None => width + rest,
                        Some(last) if last + rest <= WIDTH => width,
                        Some(_) => 0,
                    };
                }
                Op::Soft { mark, .. } => rest = u32::from(mark != 0),
                Op::Comment { width, own, .. } => rest = width + u32::from(!own),
                Op::Hard { .. } | Op::Ends { .. } | Op::Apart => rest = 0,
                Op::Open(_) | Op::In | Op::Out => {}
            }
        }
    }

    /// Whether the pair `g`, which is open and holds an entry, is broken
    /// whatever follows, wherever it begins, and with it every bracket around
    /// it. A call that could stay closed around its last argument would have to
    /// begin that on this line too.
    pub(super) fn is_broken(&self, g: u32) -> bool {
        let group = self.group(g);
        let end = match self.lines.get(group.lines as usize) {
            Some(first) => first.end,
            None => self.now.pos,
        };
        self.now.sure != group.start.sure || end > group.start.pos + WIDTH
    }

    /// Forgets the steps, and the groups after the pair `g` and before
    /// `next`: `g` is the innermost group that is open. Returns by how much
    /// the numbers of those after them are less.
    pub(super) fn forget(&mut self, g: u32, next: u32) -> u32 {
        self.ops.clear();
        self.groups.drain(g as usize + 1..next as usize);
        let group = self.group(g);
        let (at, _) = group.split.unwrap_or((group.lines, 0));
        self.lines.truncate(at as usize + 1);
        next - (g + 1)
    }

    /// Forgets everything, keeping the memory.
    pub(super) fn clear(&mut self) {
        self.ops.clear();
        self.groups.clear();
        self.lines.clear();
        self.before.clear();
        self.now = Mark::default();
        self.level = Level::default();
        self.begins(0);
        self.abs = false;
        self.note_nothing();
    }
}
