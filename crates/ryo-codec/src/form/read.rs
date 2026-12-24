//! From pairs to a [`Draft`]: the second half of [`read()`], which goes
//! through the program in the order of the declaration.

use std::fmt;
use std::ops::Range;

use ryo_plan::codec::Boundary;
use ryo_rt::abi::{Fault, FaultKind, NativeCx, Owned};
use ryo_rt::desc::DescId;
use ryo_rt::layout::Scalar;

use super::pairs::{BadRequest, Given, MAX_PAIRS, Pairs};
use super::tree::{Carried, MAX_DEPTH, Slot, Tree, carried};
use crate::text::{
    Budget, Code, Detail, Draft, FieldsId, Findings, Leaf, Node, NodeId, PartId, PathLen, Position,
    Presence, Problem, Program, Shape, Subject, Unit, check, expected, leaf,
};

/// Which input is read, and where from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place<'n> {
    /// The number of the input among those of its request, which orders its
    /// problems.
    pub input: u32,
    /// [`Boundary::Query`] for a query string, [`Boundary::Form`] for a body.
    pub boundary: Boundary,
    /// Which keys are its own.
    pub keys: Keys<'n>,
}

/// Which keys fill an input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Keys<'n> {
    /// The input is a record, and its fields are the keys.
    Fields,
    /// The input has a key of its own.
    Named {
        /// The key.
        name: &'n str,
        /// Whether the input has a default. Whoever asks computes it.
        default: bool,
    },
}

/// Why pairs were not read.
#[derive(Clone, Debug)]
pub enum Refused {
    /// The request cannot be read: the answer is `BadRequest`.
    BadRequest(BadRequest),
    /// Something of the image or of the caller does not fit.
    Fault(Fault),
}

impl From<BadRequest> for Refused {
    fn from(reason: BadRequest) -> Self {
        Refused::BadRequest(reason)
    }
}

impl From<Fault> for Refused {
    fn from(fault: Fault) -> Self {
        Refused::Fault(fault)
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::BadRequest(reason) => reason.fmt(f),
            Refused::Fault(fault) => f.write_str(&fault.message),
        }
    }
}

impl std::error::Error for Refused {}

fn internal(message: &'static str) -> Refused {
    Refused::Fault(Fault::new(FaultKind::Internal, message))
}

/// Gives the value of the file with a number ([`Given::File`]): an object of
/// the type that the program names for it. It is asked at most once for each
/// pair that counts, and `None` is the fault `internal`.
pub type Files<'f, 'r> = &'f mut dyn FnMut(u32) -> Option<Owned<'r>>;

/// Reads one input from `pairs` by `program` ([this module's parent](super)
/// has the notes).
///
/// Everything is read, and all that is wrong is told in `findings`, with every
/// `id`. The answer is the draft of the value, to be finished once all inputs
/// were read ([`Draft::finish`]), or `None` if the input is absent and has a
/// default.
pub fn read<'r>(
    cx: &mut NativeCx<'_, 'r>,
    program: &'r Program,
    place: Place<'r>,
    pairs: &Pairs<'_>,
    files: Files<'_, 'r>,
    findings: &mut Findings<'r>,
) -> Result<Option<Draft<'r>>, Refused> {
    if !matches!(place.boundary, Boundary::Query | Boundary::Form) {
        return Err(internal("a form is read at no other boundary"));
    }
    if pairs.len() > MAX_PAIRS {
        return Err(BadRequest::TooManyPairs.into());
    }
    let name = match place.keys {
        Keys::Fields => None,
        Keys::Named { name, .. } => Some(name),
    };
    let tree = Tree::of(program, name, pairs)?;
    let top = tree.top;
    let mut reader = Reader {
        cx,
        program,
        body: place.boundary == Boundary::Form,
        boundary: place.boundary,
        pairs,
        tree,
        files,
        findings,
        draft: Draft::new(program, place.boundary),
        way: Way {
            input: place.input,
            name,
            whole: None,
            frames: Vec::new(),
        },
        parts: Vec::new(),
        budget: Budget::new(),
    };
    let root = program.root();
    match place.keys {
        Keys::Fields => {
            let Shape::Record(fields) = program[root].shape else {
                return Err(internal("only a record has fields for keys"));
            };
            reader.parts.reserve(program[fields].list.len());
            // It is there, whatever the keys are.
            reader.enter_record(root, Step::Whole, fields, top)?;
        }
        Keys::Named { default, .. } => {
            let absence = match default {
                true => Absence::Default,
                false => Absence::Problem,
            };
            if let Made::Default = reader.value(root, Step::Whole, absence, top)? {
                return Ok(None);
            }
        }
    }
    reader.walk()?;
    Ok(Some(reader.draft))
}

/// What it means that a value is absent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Absence {
    /// It has its default.
    Default,
    /// It stays absent.
    Optional,
    /// It is `null` if the type is nullable, or else a problem.
    Problem,
}

impl From<Presence> for Absence {
    fn from(presence: Presence) -> Self {
        match presence {
            Presence::Required => Absence::Problem,
            Presence::Optional => Absence::Optional,
            Presence::Default(_) => Absence::Default,
        }
    }
}

impl Absence {
    /// Whether a value of `node` may be absent, so that an empty one is.
    fn allowed(self, node: &Node) -> bool {
        self != Absence::Problem || node.nullable
    }
}

/// What became of a value.
enum Made {
    /// A part of the draft.
    Part(PartId),
    /// Its default stands for it.
    Default,
    /// It is a record or a list of records, which is read next.
    Entered,
}

/// How a value is reached from the one that it lies in.
#[derive(Clone, Copy)]
enum Step<'r, 'a> {
    /// It is the whole input.
    Whole,
    /// It is the field of this place and name.
    Field(u32, &'r str),
    /// It is the element of this index.
    Element(&'a str),
}

/// What was submitted for a value without parts, once blanks are removed.
#[derive(Clone, Copy)]
enum Submitted<'p> {
    Empty,
    Text(&'p str),
    File(u32),
}

/// A record or a list of records that is being read.
struct Frame<'r, 'a> {
    node: NodeId,
    step: Step<'r, 'a>,
    /// Where it stands, once it was asked for.
    position: Option<Position<'r>>,
    /// How long the path to it is.
    len: PathLen,
    of: Of,
    /// Where its parts begin in [`Reader::parts`].
    parts: usize,
}

#[derive(Clone, Copy)]
enum Of {
    Record {
        fields: FieldsId,
        /// Where its slots begin, if a key leads into it.
        slots: Option<usize>,
        /// The next field.
        next: usize,
    },
    List {
        /// The node of the records, and their fields.
        elem: NodeId,
        fields: FieldsId,
        /// The next element, and the one after the last ([`Tree::element`]).
        next: usize,
        end: usize,
    },
}

/// The records and lists from the whole input down to what is being read.
struct Way<'r, 'a> {
    /// The number of the input, and its name if it has one.
    input: u32,
    name: Option<&'r str>,
    /// The position of the whole input, once it was asked for.
    whole: Option<Position<'r>>,
    frames: Vec<Frame<'r, 'a>>,
}

impl<'r> Way<'r, '_> {
    /// How long the path is of what `step` leads to from the last frame.
    fn len(&self, step: Step<'r, '_>) -> PathLen {
        let at = match (self.frames.last(), self.name) {
            (Some(frame), _) => frame.len,
            (None, Some(name)) => PathLen::named(name),
            (None, None) => PathLen::whole(),
        };
        match step {
            Step::Whole => at,
            Step::Field(_, name) => at.step(name),
            Step::Element(index) => at.step(index),
        }
    }

    /// The position of what `step` leads to from the last frame. Those of the
    /// frames are made when they are first needed, and are shared by all that
    /// lies in them.
    fn position(&mut self, step: Step<'r, '_>) -> Position<'r> {
        let whole = self.whole.get_or_insert_with(|| match self.name {
            None => Position::whole(self.input),
            Some(name) => Position::named(self.input, name),
        });
        let made = (0..self.frames.len()).rev().find_map(|i| {
            let position = self.frames[i].position.clone();
            Some((position?, i + 1))
        });
        let (mut at, unmade) = made.unwrap_or_else(|| (whole.clone(), 0));
        for frame in &mut self.frames[unmade..] {
            at = take(at, frame.step);
            frame.position = Some(at.clone());
        }
        take(at, step)
    }
}

/// The position that `step` leads to from `at`. The whole input is no step.
fn take<'r>(at: Position<'r>, step: Step<'r, '_>) -> Position<'r> {
    match step {
        Step::Whole => at,
        Step::Field(place, name) => at.field(place, name),
        Step::Element(index) => at.element(index),
    }
}

struct Reader<'x, 'c, 'r, 'a> {
    cx: &'x mut NativeCx<'c, 'r>,
    program: &'r Program,
    boundary: Boundary,
    /// Whether it is a form in a body, and no query string.
    body: bool,
    pairs: &'a Pairs<'a>,
    tree: Tree<'a>,
    files: Files<'x, 'r>,
    findings: &'x mut Findings<'r>,
    draft: Draft<'r>,
    way: Way<'r, 'a>,
    /// The parts of the frames so far.
    parts: Vec<PartId>,
    /// What the records may still have.
    budget: Budget,
}

impl<'r, 'a> Reader<'_, '_, 'r, 'a> {
    /// Reads what was entered, to its end.
    fn walk(&mut self) -> Result<(), Refused> {
        while let Some(frame) = self.way.frames.last_mut() {
            match &mut frame.of {
                Of::Record {
                    fields,
                    slots,
                    next,
                } => {
                    let i = *next;
                    let fields = &self.program[*fields];
                    if let Some(field) = fields.list.get(i) {
                        *next += 1;
                        let slot = slots.map_or(Slot::Empty, |s| self.tree.field(s, i));
                        let step = Step::Field(i as u32, &field.name);
                        match self.value(field.node, step, field.presence.into(), slot)? {
                            Made::Part(part) => self.parts.push(part),
                            Made::Default => self.parts.push(self.draft.default()),
                            Made::Entered => {}
                        }
                        continue;
                    }
                }
                Of::List {
                    elem,
                    fields,
                    next,
                    end,
                } => {
                    if next < end {
                        let element = self.tree.element(*next);
                        *next += 1;
                        let (elem, fields) = (*elem, *fields);
                        let step = Step::Element(element.index);
                        self.enter_record(elem, step, fields, Slot::Record(element.slots))?;
                        continue;
                    }
                }
            }
            self.leave()?;
        }
        Ok(())
    }

    /// Ends the last frame, all of whose parts are there.
    fn leave(&mut self) -> Result<(), Refused> {
        let Some(frame) = self.way.frames.pop() else {
            return Ok(());
        };
        let position = |way: &mut Way<'r, 'a>| match &frame.position {
            Some(position) => position.clone(),
            None => way.position(frame.step),
        };
        let count = self.parts.len() - frame.parts;
        let part = match frame.of {
            Of::Record { .. } => {
                let (parts, way) = (&self.parts[frame.parts..], &mut self.way);
                self.draft
                    .record(frame.node, parts, false, || position(way))
            }
            Of::List { .. } => {
                let bad = self.count(&self.program[frame.node], count, position)?;
                self.draft.list(frame.node, &self.parts[frame.parts..], bad)
            }
        };
        self.parts.truncate(frame.parts);
        self.parts.push(part);
        Ok(())
    }

    /// Goes on with a record, whose fields a key leads into if `slot` says so.
    fn enter_record(
        &mut self,
        node: NodeId,
        step: Step<'r, 'a>,
        fields: FieldsId,
        slot: Slot,
    ) -> Result<(), Refused> {
        let slots = match slot {
            Slot::Record(slots) => Some(slots),
            _ => None,
        };
        // The fields of those that the keys open were counted before. This
        // counts the ones too that have to be there though no key leads into
        // them, and all paths.
        let record = self
            .budget
            .record(self.way.len(step), &self.program[fields]);
        record.map_err(BadRequest::from)?;
        let next = 0;
        self.enter(
            node,
            step,
            Of::Record {
                fields,
                slots,
                next,
            },
        )
    }

    fn enter(&mut self, node: NodeId, step: Step<'r, 'a>, of: Of) -> Result<(), Refused> {
        // The keys were looked at before. This is a type whose records have
        // to be there, one in the other.
        if self.way.frames.len() >= MAX_DEPTH {
            return Err(BadRequest::TooDeep.into());
        }
        self.way.frames.push(Frame {
            node,
            step,
            position: None,
            len: self.way.len(step),
            of,
            parts: self.parts.len(),
        });
        Ok(())
    }

    /// Reads the value of `node` that `step` leads to, for which the keys give
    /// `slot`.
    fn value(
        &mut self,
        node: NodeId,
        step: Step<'r, 'a>,
        absence: Absence,
        slot: Slot,
    ) -> Result<Made, Refused> {
        let of = &self.program[node];
        match (carried(self.program, node), slot) {
            (Carried::One, Slot::Pairs { last, .. }) => {
                let submitted = self.submitted(of, last);
                if matches!(submitted, Submitted::Empty) && absence.allowed(of) {
                    return Ok(self.absent(of, step, absence));
                }
                self.one(of, submitted, step, None).map(Made::Part)
            }
            (Carried::Many(elem), Slot::Pairs { first, last }) => {
                self.many(node, elem, step, absence, first, last)
            }
            (Carried::Record(fields), Slot::Record(_)) => {
                self.enter_record(node, step, fields, slot)?;
                Ok(Made::Entered)
            }
            (Carried::Record(fields), _) if !absence.allowed(of) => {
                self.enter_record(node, step, fields, Slot::Empty)?;
                Ok(Made::Entered)
            }
            (Carried::Records(elem, fields), Slot::List(list)) => {
                let Range { start: next, end } = self.tree.list(list);
                let of = Of::List {
                    elem,
                    fields,
                    next,
                    end,
                };
                self.enter(node, step, of)?;
                Ok(Made::Entered)
            }
            _ => Ok(self.absent(of, step, absence)),
        }
    }

    /// What stands for a value that is absent.
    fn absent(&mut self, node: &'r Node, step: Step<'r, 'a>, absence: Absence) -> Made {
        // §15.4(4).
        let bool = node.desc == DescId::BOOL && !node.nullable;
        let unticked = match absence {
            Absence::Default => self.body,
            Absence::Optional => false,
            Absence::Problem => true,
        };
        if bool && unticked {
            return Made::Part(self.draft.scalar(Scalar::Bool(false)));
        }
        Made::Part(match absence {
            Absence::Default => return Made::Default,
            Absence::Optional => self.draft.absent(),
            Absence::Problem if node.nullable => self.draft.null(),
            Absence::Problem => {
                let position = self.way.position(step);
                self.required(position)
            }
        })
    }

    fn required(&mut self, position: Position<'r>) -> PartId {
        let problem = Problem::new(position, Code::Required);
        self.findings.problems.add(problem);
        self.draft.bad()
    }

    /// What pair number `pair` has for a value of `node`.
    fn submitted(&self, node: &Node, pair: u32) -> Submitted<'a> {
        let pairs: &'a Pairs<'a> = self.pairs;
        let text = match pairs.value(pair) {
            Given::File(n) => return Submitted::File(*n),
            Given::Text(text) if node.desc == DescId::STR => text,
            Given::Text(text) => text.trim_ascii(),
        };
        match text {
            "" => Submitted::Empty,
            text => Submitted::Text(text),
        }
    }

    /// Reads a value without parts that has to be there. For one of a list,
    /// `nth` is its number.
    fn one(
        &mut self,
        node: &'r Node,
        submitted: Submitted<'_>,
        step: Step<'r, 'a>,
        nth: Option<u32>,
    ) -> Result<PartId, Refused> {
        let Reader { way, .. } = self;
        let mut position = || {
            let place = way.position(step);
            match nth {
                None => place,
                Some(n) => place.value(n),
            }
        };
        let text = match submitted {
            Submitted::File(n) if node.shape == Shape::File => {
                let file = (self.files)(n).ok_or_else(|| internal("there is no such file"))?;
                return Ok(self.draft.object(file));
            }
            Submitted::Text(text) if node.shape != Shape::File => text,
            Submitted::Empty if node.desc == DescId::STR => "",
            Submitted::Empty => {
                let position = position();
                return Ok(self.required(position));
            }
            _ => {
                let expected = expected(&self.cx.descs()[node.desc]);
                let problem = Problem::new(position(), Code::Type);
                let problem = problem.with(Detail::Expected(expected));
                self.findings.problems.add(problem);
                return Ok(self.draft.bad());
            }
        };
        // §15.4(4).
        let text = match text {
            "on" | "1" if node.desc == DescId::BOOL => "true",
            "off" | "0" if node.desc == DescId::BOOL => "false",
            text => text,
        };
        let read = leaf(self.cx, node, self.boundary, text, position, self.findings)?;
        Ok(match read {
            Some(Leaf::Scalar(value)) => self.draft.scalar(value),
            Some(Leaf::Object(value)) => self.draft.object(value),
            None => self.draft.bad(),
        })
    }

    /// Reads a list of values that repeat one key.
    fn many(
        &mut self,
        node: NodeId,
        elem: NodeId,
        step: Step<'r, 'a>,
        absence: Absence,
        first: u32,
        last: u32,
    ) -> Result<Made, Refused> {
        let of = &self.program[node];
        let elem = &self.program[elem];
        // Where the list may be absent, so may each of its values (§15.4(3)).
        let left_out = absence.allowed(of);
        let from = self.parts.len();
        let mut next = Some(first);
        while let Some(pair) = next {
            next = self.tree.after(pair, last);
            let nth = (self.parts.len() - from) as u32;
            let part = match self.submitted(elem, pair) {
                Submitted::Empty if left_out => continue,
                Submitted::Empty if elem.nullable => self.draft.null(),
                submitted => self.one(elem, submitted, step, Some(nth))?,
            };
            self.parts.push(part);
        }
        let count = self.parts.len() - from;
        if count == 0 {
            return Ok(self.absent(of, step, absence));
        }
        let bad = self.count(of, count, |way| way.position(step))?;
        let list = self.draft.list(node, &self.parts[from..], bad);
        self.parts.truncate(from);
        Ok(Made::Part(list))
    }

    /// Checks the length of a list. Says whether there is a problem.
    fn count(
        &mut self,
        node: &'r Node,
        count: usize,
        position: impl Fn(&mut Way<'r, 'a>) -> Position<'r>,
    ) -> Result<bool, Fault> {
        let mut bad = false;
        let count = Subject::Count(count, Unit::Items);
        check(self.cx, node, count, |(code, n, detail)| {
            bad = true;
            let problem = Problem::new(position(&mut self.way), code).of_check(n);
            self.findings.problems.add(problem.with(detail));
        })?;
        Ok(bad)
    }
}
