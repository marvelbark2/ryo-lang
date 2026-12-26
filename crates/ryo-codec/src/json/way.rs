//! Where a reader stands: the values from the whole input down to the one that
//! is read next, each with how it was reached.
//!
//! A position is made only for what is told of, and shared by all that is told
//! below it. The budget of the input is kept here too, because a path is paid
//! for when it is made.

use std::borrow::Cow;
use std::fmt::NumBuffer;

use super::NotJson;
use super::names::Names;
use crate::text::{Budget, Exceeded, Fields, FieldsId, NodeId, PathLen, Position};

/// How a value is reached from the one that it lies in.
#[derive(Clone)]
pub(super) enum Step<'r, 't> {
    /// It is the whole input.
    Whole,
    /// It is the field of this place and name.
    Field(u32, &'r str),
    /// It is the element of this index.
    Element(usize),
    /// It is the member of this place and name, which is no field: an entry of
    /// a map, a member of a `json`, one that no field matches.
    Member(u32, Cow<'t, str>),
}

/// The member of an enum with payloads that names the case. It stands before
/// the fields of the payload.
pub(super) const TAG: &str = "type";

impl Step<'_, '_> {
    /// The number of the element or member that it leads to. The path of
    /// anything else is paid for with what it lies in.
    fn place(&self) -> Option<usize> {
        match self {
            Step::Whole | Step::Field(..) => None,
            Step::Element(i) => Some(*i),
            Step::Member(place, _) => Some(*place as usize),
        }
    }

    /// How long the path is of what this leads to from `at`.
    fn len(&self, at: PathLen) -> PathLen {
        match self {
            Step::Whole => at,
            Step::Field(_, name) => at.step(name),
            Step::Element(i) => at.step(i.format_into(&mut NumBuffer::new())),
            Step::Member(_, name) => at.step(name),
        }
    }
}

/// The position that `step` leads to from `at`. The whole input is no step.
fn take<'r>(at: &Position<'r>, step: &Step<'r, '_>) -> Position<'r> {
    match step {
        Step::Whole => at.clone(),
        Step::Field(place, name) => at.field(*place, name),
        Step::Element(i) => at.element(i.format_into(&mut NumBuffer::new())),
        Step::Member(place, name) => at.member(*place, name),
    }
}

/// A value with parts that is being read.
pub(super) struct Level<'r, 't> {
    pub(super) step: Step<'r, 't>,
    pub(super) of: Of<'t>,
    /// Where its parts begin among those of the reader.
    pub(super) parts: usize,
    /// Where it stands, once that was asked for.
    position: Option<Position<'r>>,
    /// Whether its path was paid for before it was entered: for what was told
    /// of its key.
    paid: bool,
    len: PathLen,
}

/// What a value is made of, and how much of that was read.
pub(super) enum Of<'t> {
    Fields(OfFields<'t>),
    List {
        node: NodeId,
        elem: NodeId,
        /// How many elements were read.
        count: usize,
    },
    Map(Box<OfMap<'t>>),
    /// An array or an object in a `json` that is told of: the names of an
    /// object, and how many elements or members were read.
    Json {
        names: Option<Box<Names<'t>>>,
        count: usize,
    },
}

/// A map.
pub(super) struct OfMap<'t> {
    pub(super) node: NodeId,
    pub(super) key: NodeId,
    pub(super) value: NodeId,
    pub(super) names: Names<'t>,
    /// How many members were read.
    pub(super) count: u32,
    /// Whether a key came twice.
    pub(super) bad: bool,
}

/// A record, or the payload of a case.
pub(super) struct OfFields<'t> {
    pub(super) node: NodeId,
    pub(super) fields: FieldsId,
    pub(super) kind: Kind,
    /// Whether no member was read yet.
    pub(super) first: bool,
    /// The field that is being read, or was last.
    pub(super) at: usize,
    /// Whether it has a problem of its own.
    pub(super) bad: bool,
    /// What only some objects need.
    pub(super) odd: Option<Box<Odd<'t>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Record,
    /// The case of this number, and how often the member that names it was met.
    Case(usize, Tag),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tag {
    /// It still comes among the members.
    Ahead,
    Read,
    /// It came again, which was told.
    Twice,
}

impl Kind {
    /// The place of the first field: a case has its name before them.
    pub(super) fn places_before(self) -> u32 {
        match self {
            Kind::Record => 0,
            Kind::Case(..) => 1,
        }
    }
}

/// The names of members that no field has, and which fields came twice.
#[derive(Default)]
pub(super) struct Odd<'t> {
    pub(super) unknown: Names<'t>,
    pub(super) unknown_count: u32,
    pub(super) twice: Vec<bool>,
}

/// The way from the whole input to what is being read.
pub(super) struct Way<'r, 't> {
    input: u32,
    whole: Option<Position<'r>>,
    pub(super) levels: Vec<Level<'r, 't>>,
    /// What the input may still open; `None` if nobody counts.
    budget: Option<Budget>,
    /// Set once a path was too much.
    exceeded: Option<Exceeded>,
    /// The position that was told of last in the last level, by the number of
    /// its element or member: what is told of a key and of its value has one
    /// position, and one path to pay for. A member that comes again has one
    /// more ([`Way::told_again`]).
    made: Option<(usize, Position<'r>)>,
}

impl<'r, 't> Way<'r, 't> {
    pub(super) fn new(input: u32, limited: bool) -> Way<'r, 't> {
        Way {
            input,
            whole: None,
            levels: Vec::new(),
            budget: limited.then(Budget::new),
            exceeded: None,
            made: None,
        }
    }

    fn len(&self, step: &Step<'r, '_>) -> PathLen {
        let at = self.levels.last().map_or(PathLen::whole(), |l| l.len);
        step.len(at)
    }

    /// The position of what `step` leads to from the last level.
    pub(super) fn position(&mut self, step: &Step<'r, '_>) -> Position<'r> {
        let made = self.levels.iter().rposition(|l| l.position.is_some());
        let from = made.map_or(0, |i| i + 1);
        let mut at = match made.and_then(|i| self.levels[i].position.clone()) {
            Some(position) => position,
            None => self
                .whole
                .get_or_insert_with(|| Position::whole(self.input))
                .clone(),
        };
        for level in &mut self.levels[from..] {
            at = take(&at, &level.step);
            level.position = Some(at.clone());
        }
        take(&at, step)
    }

    /// The same for something to tell, or for an `id`. The path of a field was
    /// paid for with its record; any other is now.
    pub(super) fn told(&mut self, step: &Step<'r, '_>) -> Position<'r> {
        let Some(place) = step.place() else {
            return self.position(step);
        };
        if let Some((made, position)) = &self.made
            && *made == place
        {
            return position.clone();
        }
        let position = self.told_again(step);
        self.made = Some((place, position.clone()));
        position
    }

    /// The same for a member that comes again, whatever it is. That makes a
    /// path of its own, also if there is one to the first of its name.
    pub(super) fn told_again(&mut self, step: &Step<'r, '_>) -> Position<'r> {
        if self.budget.is_some() {
            let len = self.len(step);
            if let Some(Err(e)) = self.budget.as_mut().map(|b| b.path(len)) {
                self.exceeded = Some(e);
            }
        }
        self.position(step)
    }

    /// Whether everything told so far was within the budget.
    #[inline]
    pub(super) fn check(&self) -> Result<(), NotJson> {
        match self.exceeded {
            None => Ok(()),
            Some(e) => Err(e.into()),
        }
    }

    /// Pays for a record with these fields.
    pub(super) fn pay(&mut self, step: &Step<'r, '_>, fields: &Fields) -> Result<(), NotJson> {
        if self.budget.is_some() {
            let len = self.len(step);
            if let Some(budget) = &mut self.budget {
                budget.record(len, fields)?;
            }
        }
        Ok(())
    }

    /// Goes into the value that `step` leads to.
    pub(super) fn enter(&mut self, step: Step<'r, 't>, of: Of<'t>, parts: usize) {
        let len = match self.budget {
            Some(_) => self.len(&step),
            None => PathLen::whole(),
        };
        let made = self.made.take();
        let made = made.filter(|(place, _)| step.place() == Some(*place));
        let position = made.map(|(_, position)| position);
        self.levels.push(Level {
            step,
            of,
            parts,
            paid: position.is_some(),
            position,
            len,
        });
    }

    /// Leaves the last level.
    pub(super) fn leave(&mut self) -> Option<Level<'r, 't>> {
        self.made = None;
        self.levels.pop()
    }

    /// The position of a level that was left.
    pub(super) fn of_level(&mut self, level: &Level<'r, 't>) -> Position<'r> {
        match &level.position {
            Some(position) => position.clone(),
            None => self.position(&level.step),
        }
    }

    /// The same for something to tell.
    pub(super) fn told_of_level(&mut self, level: &Level<'r, 't>) -> Position<'r> {
        match level.paid {
            true => self.of_level(level),
            false => self.told(&level.step),
        }
    }
}
