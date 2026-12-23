//! What is wrong with the inputs of a request: the errors of fields that
//! `Invalid` carries (§24.6).
//!
//! Every reader adds its [`Problem`]s to one [`Problems`], in whatever order
//! it meets them. The list comes out in the order of §24.6(4), so inputs that
//! are read one after the other, members of a JSON object that stand in any
//! order, and an `id` that is looked up long after need no care.
//!
//! # Order
//!
//! First come those that belong to a field, by their [`Position`]; those that
//! belong to none follow, by the position of the record or the input that they
//! speak of. At one place they are ordered by [`Code`]; those of one code,
//! *interim*, begin with that of the place itself, then those of the values
//! given there follow in the order of the values, and those of one value in
//! the order of its checks. The problems of a list itself come before those of
//! elements that have paths of their own, *interim*, as those of a record do.
//!
//! # Texts
//!
//! A problem is small and holds no text of its own unless the program gave
//! one. [`Problem::field`] and [`Problem::message`] write theirs when they are
//! asked. Messages are for whoever filled in the form: one short sentence that
//! may name a bound. None names the field, which whoever shows it knows, nor
//! what was submitted, which can be a secret, nor a pattern, which is no
//! help.
//!
//! # Alternatives rejected
//!
//! - **Finished texts**: a form of ten thousand lines without their amounts
//!   would write ten thousand paths and sentences, for an answer that shows a
//!   page of them, or for a caller that asks only whether there are any.
//! - **A list that keeps itself in order**: every insertion in the middle
//!   moves the rest. Readers add nearly in order, which is what sorting once
//!   is fastest at.
//! - **An `Invalid` value from the start**: its strings need a context, and
//!   problems are found where there is none, such as in the environment at
//!   the start of a program.

use std::borrow::Cow;
use std::cmp::Ordering;

use ryo_plan::codec::{Limit, Number};
use ryo_rt::abi::{Fault, FaultKind, NativeCx, NewObj, Owned, WriteError};
use ryo_rt::desc::{DescId, Kind, TypeDesc};
use ryo_rt::layout::{Decimal, Duration};
use ryo_rt::text::{FloatText, value};

use super::position::Position;

/// The code of a problem, in the order of §24.6(2), which is that of the
/// problems at one place.
///
/// Exhaustive: the table is closed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Code {
    /// `required`.
    Required,
    /// `type`.
    Type,
    /// `range`.
    Range,
    /// `length`.
    Length,
    /// `pattern`.
    Pattern,
    /// `unknown`.
    Unknown,
    /// `not_found`.
    NotFound,
    /// `unique`.
    Unique,
    /// `require`.
    Require,
    /// `custom`.
    Custom,
}

impl Code {
    /// All of them, in order.
    pub const ALL: [Code; 10] = [
        Code::Required,
        Code::Type,
        Code::Range,
        Code::Length,
        Code::Pattern,
        Code::Unknown,
        Code::NotFound,
        Code::Unique,
        Code::Require,
        Code::Custom,
    ];

    /// The code as a program sees it.
    pub const fn name(self) -> &'static str {
        match self {
            Code::Required => "required",
            Code::Type => "type",
            Code::Range => "range",
            Code::Length => "length",
            Code::Pattern => "pattern",
            Code::Unknown => "unknown",
            Code::NotFound => "not_found",
            Code::Unique => "unique",
            Code::Require => "require",
            Code::Custom => "custom",
        }
    }
}

/// What an input should have been, for the message of a problem of the code
/// `type`, or of `range` where the value is outside of its type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Expected {
    /// A `bool`.
    Bool,
    /// An `int`.
    Int,
    /// A `decimal`.
    Decimal,
    /// A `float`.
    Float,
    /// A `date`.
    Date,
    /// A `time`.
    Time,
    /// A `duration`.
    Duration,
    /// An `id`.
    Id,
    /// One of the cases of an enum.
    Choice,
    /// A `Path`.
    Path,
    /// A `Url`.
    Url,
    /// A `str`, or another text.
    Text,
    /// A file.
    File,
    /// `bytes`.
    Bytes,
    /// A list.
    List,
    /// A record or a map.
    Object,
}

/// What a length counts.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Unit {
    /// The characters of a text.
    Characters,
    /// The bytes of a `bytes`.
    Bytes,
    /// The elements of a list.
    Items,
    /// The entries of a map.
    Entries,
}

/// What the message of a problem is made of, beside its code.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Detail<'n> {
    /// Nothing: the code says it all.
    None,
    /// What the input should have been.
    Expected(Expected),
    /// The limit that the value does not keep, and what it counts, if it
    /// counts.
    Limit(&'n Limit, Unit),
    /// The program's text, which its plan holds.
    Message(&'n str),
    /// The program's text, made while it ran.
    Made(Box<str>),
}

/// One thing that is wrong with one input (this module's notes).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Problem<'n> {
    position: Position<'n>,
    code: Code,
    /// The place of the check among those of its value.
    check: u32,
    detail: Detail<'n>,
}

impl<'n> Problem<'n> {
    /// A problem of what stands at `position`.
    pub fn new(position: Position<'n>, code: Code) -> Problem<'n> {
        Problem {
            position,
            code,
            check: 0,
            detail: Detail::None,
        }
    }

    /// The same problem with a detail for its message.
    pub fn with(self, detail: Detail<'n>) -> Problem<'n> {
        Problem { detail, ..self }
    }

    /// The same problem, found by the check number `check` of its value.
    pub fn of_check(self, check: u32) -> Problem<'n> {
        Problem { check, ..self }
    }

    /// Where it is.
    pub fn position(&self) -> &Position<'n> {
        &self.position
    }

    /// Its code.
    pub fn code(&self) -> Code {
        self.code
    }

    /// Its detail.
    pub fn detail(&self) -> &Detail<'n> {
        &self.detail
    }

    /// Whether it belongs to a field: an invariant's failure does not (§15.4(9)),
    /// nor does what concerns the whole of an input.
    pub fn has_field(&self) -> bool {
        self.code != Code::Require && self.position.has_path()
    }

    /// The path of the field, or nothing if it belongs to none.
    pub fn field(&self) -> String {
        if self.has_field() {
            self.position.path()
        } else {
            String::new()
        }
    }

    /// What it says: the program's text if there is one, or else an English
    /// sentence.
    pub fn message(&self) -> Cow<'_, str> {
        match (&self.detail, self.code) {
            (Detail::Message(m), _) => Cow::Borrowed(m),
            (Detail::Made(m), _) => Cow::Borrowed(m),
            (Detail::Limit(limit, unit), _) => Cow::Owned(limit_message(limit, *unit)),
            (Detail::Expected(e), Code::Range) => Cow::Borrowed(outside_message(*e)),
            (Detail::Expected(e), Code::Type) => Cow::Borrowed(expected_message(*e)),
            (_, code) => Cow::Borrowed(match code {
                Code::Required => "This is required.",
                Code::Type => "This is not a value of the right kind.",
                Code::Range => "This is out of range.",
                Code::Length => "This is too short or too long.",
                Code::Pattern => "This does not have the right form.",
                Code::Unknown => "This is not expected here.",
                Code::NotFound => "This does not exist.",
                Code::Unique => "This is already taken.",
                Code::Require => "These values do not fit together.",
                Code::Custom => "This is not valid.",
            }),
        }
    }

    /// The order of this module's notes. Equal ones say the same of the same
    /// value.
    fn order(&self, other: &Problem<'_>) -> Ordering {
        other
            .has_field()
            .cmp(&self.has_field())
            .then_with(|| self.position.place_order(&other.position))
            .then_with(|| self.code.cmp(&other.code))
            .then_with(|| self.position.value_order(&other.position))
            .then_with(|| self.check.cmp(&other.check))
    }
}

fn expected_message(e: Expected) -> &'static str {
    match e {
        Expected::Bool => "This must be true or false.",
        Expected::Int => "This must be a whole number.",
        Expected::Decimal | Expected::Float => "This must be a number.",
        Expected::Date => "This must be a date, such as 2024-05-31.",
        Expected::Time => "This must be a time, such as 2024-05-31T08:30:00Z.",
        Expected::Duration => "This must be a duration, such as PT1H30M.",
        Expected::Id => "This is not a valid id.",
        Expected::Choice => "This must be one of the given choices.",
        Expected::Path => "This must be a path that begins with a slash.",
        Expected::Url => "This must be a full web address, a mail address or a phone link.",
        Expected::Text => "This must be a text.",
        Expected::File => "This must be a file.",
        Expected::Bytes => "This must be base64 data.",
        Expected::List => "This must be a list.",
        Expected::Object => "This must be an object.",
    }
}

fn outside_message(e: Expected) -> &'static str {
    match e {
        Expected::Decimal => "This number is out of range or has more than 18 decimal places.",
        Expected::Duration => "This duration is out of range.",
        _ => "This number is out of range.",
    }
}

fn limit_message(limit: &Limit, unit: Unit) -> String {
    match *limit {
        Limit::Range { low, high, below } => match (low.map(number), high.map(number)) {
            (None, None) => "This is out of range.".into(),
            (Some(low), None) => format!("This must be at least {low}."),
            (None, Some(high)) if below => format!("This must be less than {high}."),
            (None, Some(high)) => format!("This must be at most {high}."),
            (Some(low), Some(high)) if below => {
                format!("This must be at least {low} and less than {high}.")
            }
            (Some(low), Some(high)) if low == high => format!("This must be {low}."),
            (Some(low), Some(high)) => format!("This must be between {low} and {high}."),
        },
        Limit::Scale(0) => "This must have no decimal places.".into(),
        Limit::Scale(1) => "This must have at most 1 decimal place.".into(),
        Limit::Scale(n) => format!("This must have at most {n} decimal places."),
        Limit::Count { low, high } => {
            let units = |n: u64| match (unit, n) {
                (Unit::Characters, 1) => "character",
                (Unit::Characters, _) => "characters",
                (Unit::Bytes, 1) => "byte",
                (Unit::Bytes, _) => "bytes",
                (Unit::Items, 1) => "item",
                (Unit::Items, _) => "items",
                (Unit::Entries, 1) => "entry",
                (Unit::Entries, _) => "entries",
            };
            match high {
                None => format!("This must have at least {low} {}.", units(low)),
                Some(high) if low == high => {
                    format!("This must have exactly {low} {}.", units(low))
                }
                Some(high) if low == 0 => {
                    format!("This must have at most {high} {}.", units(high))
                }
                Some(high) => format!("This must have {low} to {high} {}.", units(high)),
            }
        }
    }
}

/// A bound, in its text form.
fn number(n: Number) -> String {
    match n {
        Number::Int(n) => n.to_string(),
        Number::Decimal(n) => Decimal(n).to_string(),
        Number::Float(bits) => FloatText::new(f64::from_bits(bits)).as_str().to_owned(),
        Number::Duration(n) => Duration(n).to_string(),
    }
}

/// The problems of all the inputs of a request (this module's notes).
#[derive(Clone, Default, Debug)]
pub struct Problems<'n> {
    list: Vec<Problem<'n>>,
}

impl<'n> Problems<'n> {
    /// None yet.
    pub const fn new() -> Problems<'n> {
        Problems { list: Vec::new() }
    }

    /// Adds one.
    pub fn add(&mut self, problem: Problem<'n>) {
        self.list.push(problem);
    }

    /// Adds all of `others`.
    pub fn append(&mut self, mut others: Problems<'n>) {
        self.list.append(&mut others.list);
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// All of them, in the order of §24.6(4).
    pub fn in_order(&mut self) -> &[Problem<'n>] {
        // What was added in order is only looked through.
        self.list.sort_by(Problem::order);
        &self.list
    }

    /// The `[FieldError]` of an `Invalid`: all problems in order. `list` is
    /// the descriptor of the type, a list of a record with the fields
    /// `field`, `code` and `message` of the type `str`, in any order. Another
    /// one is the fault `internal`.
    pub fn field_errors<'r>(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        list: &'r TypeDesc,
    ) -> Result<Owned<'r>, Fault> {
        let internal = || {
            Fault::new(
                FaultKind::Internal,
                format!("`{}` holds no field errors", list.name()),
            )
        };
        let Kind::List { elem } = list.kind() else {
            return Err(internal());
        };
        let record = cx.descs().get(elem.desc).ok_or_else(internal)?;
        let place = |name: &str| {
            let i = record.field_index(name)?;
            (record.field_decls()[i].ty.desc == DescId::STR).then_some(i)
        };
        let places = [place("field"), place("code"), place("message")];
        let [Some(field), Some(code), Some(message)] = places else {
            return Err(internal());
        };
        if record.field_decls().len() != 3 {
            return Err(internal());
        }
        let refused = |e: WriteError| Fault::new(FaultKind::Internal, e.to_string());
        let mut out = NewObj::list(cx, list, self.len()).map_err(refused)?;
        // One object for each code, and for the empty path.
        let mut codes: [Option<Owned<'r>>; Code::ALL.len()] = Default::default();
        let mut nowhere: Option<Owned<'r>> = None;
        for problem in self.in_order() {
            let mut error = NewObj::fields(cx, record).map_err(refused)?;
            let path = match problem.has_field() {
                true => value::new_str(cx, &problem.field())?,
                false => again(&mut nowhere, || value::new_str(cx, ""))?,
            };
            error.set(field, path).map_err(refused)?;
            let name = again(&mut codes[problem.code as usize], || {
                value::new_str(cx, problem.code.name())
            })?;
            error.set(code, name).map_err(refused)?;
            let text = value::new_str(cx, &problem.message())?;
            error.set(message, text).map_err(refused)?;
            out.push(error.finish().map_err(refused)?)
                .map_err(refused)?;
        }
        out.finish().map_err(refused)
    }
}

/// What was made before, or what `make` makes now.
fn again<'r>(
    made: &mut Option<Owned<'r>>,
    make: impl FnOnce() -> Result<Owned<'r>, Fault>,
) -> Result<Owned<'r>, Fault> {
    match made {
        Some(v) => Ok(v.clone()),
        None => Ok(made.insert(make()?).clone()),
    }
}
