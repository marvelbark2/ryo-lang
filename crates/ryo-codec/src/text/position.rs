//! Where in the inputs of a request a value stands: what orders the problems
//! (§24.6(4)) and what their `field` is made of (§24.6(1)).
//!
//! A [`Position`] is a way from an input down to a value: the number of the
//! input, then for each step the declared index of a field, the index of an
//! element as it was submitted, or the place of a member that no field has.
//! The names go along, so that a path can be written later, when no program
//! and no input is at hand.
//!
//! # Order
//!
//! Positions are ordered as the errors of §24.6(4) are: by the declared index
//! at each step from the input down, elements by their index as a number,
//! and a value before what lies in it. Members that no field has follow the
//! fields of their record, in the order in which they are given a number. The
//! order knows nothing of when a position was made.
//!
//! The values of a list of scalars in a form have no positions of their own:
//! all stand under the one key that they repeat. [`Position::value`] tells
//! them apart, and counts last ([`super::Problems`]).
//!
//! # Cost
//!
//! A position is made only for a value that has a problem, that is an `id`,
//! or that is a record with an invariant. It shares the way with all that
//! begin with it, so its size does not depend on its depth. Comparing two
//! goes up both ways to where they meet, so it takes as long as the longer
//! one is.
//!
//! # Alternatives rejected
//!
//! - **The path as a text, and the order beside it**: ten missing fields of an
//!   element with an index of a megabyte would be ten megabytes, before
//!   anyone asks for a message.
//! - **The way as bytes that order like positions**: one comparison instead
//!   of a walk, for the same megabytes.
//! - **An index into a table that the problems own**: two lists of problems
//!   could not be joined without renumbering, and an `id` that was read well
//!   would need the table too.

use std::cmp::Ordering;
use std::fmt;
use std::rc::Rc;

/// The position of a value in the inputs (this module's notes). A copy costs
/// a count.
#[derive(Clone)]
pub struct Position<'n> {
    way: Rc<Way<'n>>,
    /// 0 for the place itself, and `n` for the `n`th value given there.
    value: u32,
}

/// The last step of a way, and the way to it.
struct Way<'n> {
    before: Option<Rc<Way<'n>>>,
    step: Step<'n>,
    /// The number of steps before this one.
    depth: u32,
}

enum Step<'n> {
    /// An input by its number, with the name that its path begins with.
    Input(u32, Option<&'n str>),
    /// A field by its place in the declaration.
    Field(u32, &'n str),
    /// An element by its index: decimal digits without a zero in front.
    Element(Box<str>),
    /// A member that no field has, by its place among them.
    Member(u32, Box<str>),
}

impl<'n> Step<'n> {
    fn name(&self) -> Option<&str> {
        match self {
            Step::Input(_, name) => *name,
            Step::Field(_, name) => Some(name),
            Step::Element(name) | Step::Member(_, name) => Some(name),
        }
    }

    fn order(&self, other: &Step<'n>) -> Ordering {
        fn rank(s: &Step<'_>) -> u8 {
            match s {
                Step::Input(..) => 0,
                Step::Field(..) => 1,
                Step::Element(_) => 2,
                Step::Member(..) => 3,
            }
        }
        match (self, other) {
            (Step::Input(a, _), Step::Input(b, _))
            | (Step::Field(a, _), Step::Field(b, _))
            | (Step::Member(a, _), Step::Member(b, _)) => a.cmp(b),
            (Step::Element(a), Step::Element(b)) => index_order(a, b),
            _ => rank(self).cmp(&rank(other)),
        }
    }
}

/// The order of two indices as numbers, whatever their size: more digits are
/// more, since none has a zero in front.
pub(crate) fn index_order(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

impl<'n> Position<'n> {
    fn first(step: Step<'n>) -> Position<'n> {
        Position {
            way: Rc::new(Way {
                before: None,
                step,
                depth: 0,
            }),
            value: 0,
        }
    }

    fn then(&self, step: Step<'n>) -> Position<'n> {
        Position {
            way: Rc::new(Way {
                before: Some(self.way.clone()),
                step,
                depth: self.way.depth + 1,
            }),
            value: 0,
        }
    }

    /// The whole of the input of this number, whose fields are not named
    /// after it: the body, or a query string that is one record. What it is
    /// itself has no path.
    pub fn whole(input: u32) -> Position<'n> {
        Position::first(Step::Input(input, None))
    }

    /// The input of this number, which has this name.
    pub fn named(input: u32, name: &'n str) -> Position<'n> {
        Position::first(Step::Input(input, Some(name)))
    }

    /// A field of the record that stands here: its place in the declaration,
    /// and its name.
    pub fn field(&self, declared: u32, name: &'n str) -> Position<'n> {
        self.then(Step::Field(declared, name))
    }

    /// An element of the list that stands here. `index` is as it was
    /// submitted: decimal digits, without a zero in front.
    pub fn element(&self, index: &str) -> Position<'n> {
        self.then(Step::Element(index.into()))
    }

    /// A member of what stands here that is no field: an unknown one, or an
    /// entry of a map. `place` is its place among them in the input.
    pub fn member(&self, place: u32, name: &str) -> Position<'n> {
        self.then(Step::Member(place, name.into()))
    }

    /// The value number `n`, from 0, of those that a form gives for the list
    /// of scalars that stands here. Its path is that of the list.
    pub fn value(&self, n: u32) -> Position<'n> {
        Position {
            way: self.way.clone(),
            value: n.saturating_add(1),
        }
    }

    /// Whether there is a path to write: the whole of an input has none.
    pub fn has_path(&self) -> bool {
        self.way.before.is_some() || self.way.step.name().is_some()
    }

    /// The path, in the notation of §15.4(1): `lines.0.sku`. Empty for the
    /// whole of an input. [`PathLen`](super::PathLen) counts how long it is.
    pub fn path(&self) -> String {
        let mut names = Vec::with_capacity(self.way.depth as usize + 1);
        let mut way = Some(&self.way);
        while let Some(w) = way {
            names.extend(w.step.name());
            way = w.before.as_ref();
        }
        names.reverse();
        names.join(".")
    }

    /// The order of the places, whatever values were given there.
    pub(crate) fn place_order(&self, other: &Position<'_>) -> Ordering {
        let (mut a, mut b) = (&self.way, &other.way);
        // The one that goes on where the other ends comes after it.
        let mut order = a.depth.cmp(&b.depth);
        let shorter = a.depth.min(b.depth);
        for way in [&mut a, &mut b] {
            while way.depth > shorter {
                let Some(before) = &way.before else { break };
                *way = before;
            }
        }
        // From here up to where the two ways part: the first step that
        // differs is the last one met.
        loop {
            if std::ptr::eq(Rc::as_ptr(a).cast::<u8>(), Rc::as_ptr(b).cast::<u8>()) {
                return order;
            }
            order = a.step.order(&b.step).then(order);
            match (&a.before, &b.before) {
                (Some(x), Some(y)) => (a, b) = (x, y),
                _ => return order,
            }
        }
    }

    /// The number of the value in its place, 0 for the place itself.
    pub(crate) fn value_order(&self, other: &Position<'_>) -> Ordering {
        self.value.cmp(&other.value)
    }
}

impl PartialEq for Position<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Position<'_> {}

impl PartialOrd for Position<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Position<'_> {
    /// The order of the declaration (this module's notes).
    fn cmp(&self, other: &Self) -> Ordering {
        self.place_order(other)
            .then_with(|| self.value_order(other))
    }
}

/// The path only: a position is about where, and never holds a value.
impl fmt::Debug for Position<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Position({:?})", self.path())
    }
}

impl Drop for Way<'_> {
    /// One after the other: a way can be longer than the native stack is deep.
    fn drop(&mut self) {
        let mut before = self.before.take();
        while let Some(mut way) = before.and_then(Rc::into_inner) {
            before = way.before.take();
        }
    }
}
