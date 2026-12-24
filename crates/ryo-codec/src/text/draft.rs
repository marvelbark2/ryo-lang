//! From the parts of a value to the value: the second step of reading, which
//! may run Ryo code.
//!
//! A decoder reads and checks everything first. What it finds it puts into a
//! [`Draft`], part by part, each after those that lie in it, so the last part
//! is the whole value. Then [`Draft::finish`] makes the objects. It knows
//! nothing of where the parts come from, so the decoders of forms and of JSON
//! share it.
//!
//! # The order of things
//!
//! Records are finished one after the other, inner before outer and in the
//! order of the declaration, however the parts were put in. For each one:
//! the constants of its defaults, then its computed defaults in the order of
//! the fields, then the object, then every invariant of it, with that object.
//! A default is not checked again.
//!
//! # When something is wrong
//!
//! *Interim*, all of it:
//!
//! - Once there is a problem, no value will come out, and no Ryo code runs
//!   for one. Only a record that has an invariant and no problem inside is
//!   still finished, with the records in it, and tested, so that its problem
//!   is told together with the others.
//! - It makes no difference when the problem was found. A record whose
//!   invariant fails is a problem itself: those around it are neither
//!   finished nor tested, and of what comes after only records with an
//!   invariant are.
//! - A default or an invariant that fails itself, by an error, a fault or a
//!   signal, ends everything with that [`Failure`].
//!
//! # Waiting
//!
//! Both a default and an invariant can wait. No future may hold a context, so
//! finishing goes step by step, as writing does ([`ryo_rt::abi::WriteStep`]):
//!
//! ```text
//! draft.finish(cx, image, problems)   ->  Done(finished)
//!                                         Failed(failure)
//!                                         Waiting(pending)
//! let next = pending.wait().await;        // neither context nor image is borrowed
//! next.go_on(cx, image)               ->  the same three answers
//! ```
//!
//! What waits owns the parts, the objects made so far and the problems.
//! Dropping it gives all of them back. A panic in a callee's future goes on to
//! whoever polls, as from [`PendingCall::wait`].
//!
//! # Cost
//!
//! Every part is touched once, but for the search for invariants that a
//! problem makes necessary, which goes over them once more. What is absent,
//! `null`, `false`, a default or a problem takes four bytes in its record, so
//! that a long list of records with many fields and little in them stays
//! small. There is no recursion: a value may be nested as deeply as its
//! decoder lets it.
//!
//! # Alternatives rejected
//!
//! - **Building objects while reading**: a computed default would run although
//!   a later field has a problem, and an inner invariant before an outer
//!   field is even read.
//! - **An `async` function**: its future would hold the context while it waits.
//! - **A closure for the rest**, as [`ryo_rt::abi::WriteNext`] has: writing
//!   ends in the hands of whoever owns the type, and this ends in one state
//!   that is known, so nothing has to be boxed.
//! - **Parts that are a tree of boxes**: an allocation for each, and a value
//!   nested deeply enough would exhaust the stack of whoever drops it.

use std::fmt;
use std::mem;
use std::ops::Range;

use ryo_plan::codec::Boundary;
use ryo_plan::common::DefaultValue;
use ryo_rt::abi::{
    CallArg, Called, Failure, Fault, FaultKind, NativeCx, NewObj, Owned, PendingCall, Resumed,
    Value, WriteError,
};
use ryo_rt::coll;
use ryo_rt::layout::Scalar;

use super::position::Position;
use super::problems::{Code, Detail, Problem, Problems};
use super::program::{Fields, FieldsId, Image, NodeId, Program, Shape};

/// A part of a [`Draft`], by its number.
///
/// Parts that say the same single word can have the same number: every `null`,
/// `false`, absence, default and problem. Any other part is given to one group
/// only, and once: an object in it goes to the first that takes it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct PartId(u32);

/// A value that was read and checked and is not made yet (this module's
/// notes).
pub struct Draft<'r> {
    program: &'r Program,
    /// Whether invariants are tested.
    tests: bool,
    parts: Vec<Part<'r>>,
    /// The part that was added last.
    last: Option<PartId>,
    /// The parts that say nothing but one word, once each was added. A record
    /// with many fields has most of them absent, and they need no more room
    /// than their number.
    words: [Option<PartId>; 5],
    /// The parts of parts: each has a run of them.
    inner: Vec<PartId>,
    /// Where the records with invariants stand.
    positions: Vec<Position<'r>>,
}

/// A value that needs no more work, or what stands in for one.
enum Piece<'r> {
    Scalar(Scalar),
    Object(Owned<'r>),
    Null,
    Absent,
    /// The default of the field that it is given to.
    Default,
}

impl<'r> Piece<'r> {
    /// Takes the piece out of its part. An object is moved, since it is needed
    /// once; anything else can stand in many places.
    fn take(&mut self) -> Piece<'r> {
        match self {
            Piece::Scalar(s) => Piece::Scalar(*s),
            Piece::Object(_) => mem::replace(self, Piece::Absent),
            Piece::Null => Piece::Null,
            Piece::Absent => Piece::Absent,
            Piece::Default => Piece::Default,
        }
    }
}

enum Part<'r> {
    Piece(Piece<'r>),
    /// A value with a problem.
    Bad,
    Group(Group),
}

/// The places in [`Draft::words`].
const NULL: usize = 0;
const ABSENT: usize = 1;
const DEFAULT: usize = 2;
const BAD: usize = 3;
const FALSE: usize = 4;

/// A part that is made of others.
#[derive(Clone)]
struct Group {
    node: NodeId,
    of: Of,
    /// Its parts, in [`Draft::inner`].
    parts: Range<u32>,
    /// Whether it has a problem, or something in it does.
    bad: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    List,
    /// The key and the value of each entry in turn.
    Map,
    /// A record or a case. For a record with invariants, the number of its
    /// position.
    Fields(FieldsId, Option<u32>),
}

impl<'r> Draft<'r> {
    /// An empty draft of a value of `program`, which was read at `boundary`:
    /// where nothing is checked, invariants are not tested.
    pub fn new(program: &'r Program, boundary: Boundary) -> Draft<'r> {
        // As many as a record without lists needs.
        let fields = match program[program.root()].shape {
            Shape::Record(fields) => program[fields].list.len(),
            _ => 0,
        };
        Draft {
            program,
            tests: boundary.runs_checks(),
            parts: Vec::with_capacity(fields + 1),
            last: None,
            words: [None; 5],
            inner: Vec::with_capacity(fields),
            positions: Vec::new(),
        }
    }

    fn add(&mut self, part: Part<'r>) -> PartId {
        self.parts.push(part);
        let id = PartId(self.parts.len() as u32 - 1);
        self.last = Some(id);
        id
    }

    /// Adds a part that says no more than its word, of which one is enough.
    fn word(&mut self, word: usize, part: Part<'r>) -> PartId {
        if let Some(id) = self.words[word] {
            self.last = Some(id);
            return id;
        }
        let id = self.add(part);
        self.words[word] = Some(id);
        id
    }

    /// Adds a scalar.
    pub fn scalar(&mut self, value: Scalar) -> PartId {
        let part = Part::Piece(Piece::Scalar(value));
        // Every box of a form that nobody ticked is one.
        match value {
            Scalar::Bool(false) => self.word(FALSE, part),
            _ => self.add(part),
        }
    }

    /// Adds an object that is made already: a text, a file.
    pub fn object(&mut self, value: Owned<'r>) -> PartId {
        self.add(Part::Piece(Piece::Object(value)))
    }

    /// Adds a `null`.
    pub fn null(&mut self) -> PartId {
        self.word(NULL, Part::Piece(Piece::Null))
    }

    /// Adds the absence of an optional field.
    pub fn absent(&mut self) -> PartId {
        self.word(ABSENT, Part::Piece(Piece::Absent))
    }

    /// Adds the default of the field that this part is given to.
    pub fn default(&mut self) -> PartId {
        self.word(DEFAULT, Part::Piece(Piece::Default))
    }

    /// Adds a value of which a problem was told: it is not made, nor is what
    /// it lies in.
    pub fn bad(&mut self) -> PartId {
        self.word(BAD, Part::Bad)
    }

    /// Adds a list of these elements. `node` is that of the list. `bad` says
    /// that a problem of the list itself was told; those of its elements are
    /// known.
    pub fn list(&mut self, node: NodeId, elements: &[PartId], bad: bool) -> PartId {
        self.group(node, Of::List, elements, bad)
    }

    /// Adds a map of these entries, the key and the value of each in turn. Of
    /// two with one key the later one counts. `bad` is as for
    /// [`Draft::list`].
    pub fn map(&mut self, node: NodeId, entries: &[PartId], bad: bool) -> PartId {
        self.group(node, Of::Map, entries, bad)
    }

    /// Adds a record with these fields, one for each that its node has, in the
    /// order of the declaration. `position` is asked for if the record has an
    /// invariant, whose problem will need it. `bad` is as for
    /// [`Draft::list`].
    pub fn record(
        &mut self,
        node: NodeId,
        fields: &[PartId],
        bad: bool,
        position: impl FnOnce() -> Position<'r>,
    ) -> PartId {
        let node_of = &self.program[node];
        let of = match node_of.shape {
            Shape::Record(of) => of,
            // `finish` finds that this does not fit.
            _ => return self.group(node, Of::List, fields, bad),
        };
        let position = (self.tests && !node_of.tests.is_empty()).then(|| {
            self.positions.push(position());
            self.positions.len() as u32 - 1
        });
        self.group(node, Of::Fields(of, position), fields, bad)
    }

    /// Adds the case number `case` of an enum with payloads, with these fields
    /// of its payload. `node` is that of the enum. `bad` is as for
    /// [`Draft::list`].
    ///
    /// # Panics
    ///
    /// If the enum has no such case.
    pub fn case(&mut self, node: NodeId, case: usize, fields: &[PartId], bad: bool) -> PartId {
        let of = match &self.program[node].shape {
            Shape::Enum(cases) => Of::Fields(cases[case].1, None),
            _ => Of::List,
        };
        self.group(node, of, fields, bad)
    }

    fn group(&mut self, node: NodeId, of: Of, parts: &[PartId], bad: bool) -> PartId {
        let from = self.inner.len() as u32;
        self.inner.extend_from_slice(parts);
        let bad = bad
            || parts.iter().any(|p| match &self.parts[p.0 as usize] {
                Part::Piece(_) => false,
                Part::Bad => true,
                Part::Group(g) => g.bad,
            });
        self.add(Part::Group(Group {
            node,
            of,
            parts: from..self.inner.len() as u32,
            bad,
        }))
    }

    /// Makes the value of the part that was added last, as far as `problems`
    /// allows: those of every input that belongs to the same answer
    /// (this module's notes). `image` is the one that the program came from.
    ///
    /// It looks no further than `problems` and this draft, so an input can also
    /// be finished by itself, with the problems that were told of it alone. If
    /// there are none it gets its value, whatever is wrong with other inputs:
    /// this is how a page that shows a rejected form gets the inputs that are
    /// sound. For that, each input is read into a [`Findings`] of its own, and
    /// [`Problems::append`] joins them for the answer, together with those that
    /// come back from here. Three things to know:
    ///
    /// - The defaults of such an input are computed and its invariants tested,
    ///   as if no other input were there. An invariant that fails is in
    ///   [`Finished::problems`], and then there is no value.
    /// - An `id` in the value was read, and nobody has looked it up
    ///   ([`Findings::ids`]).
    /// - A draft with a problem inside has no value, also if `problems` does not
    ///   tell of it.
    ///
    /// [`Findings`]: super::Findings
    /// [`Findings::ids`]: super::Findings::ids
    pub fn finish(
        mut self,
        cx: &mut NativeCx<'_, 'r>,
        image: &dyn Image<'r>,
        problems: Problems<'r>,
    ) -> Step<'r> {
        let root = self.last.and_then(|id| self.parts.get_mut(id.0 as usize));
        let root = root.map(|part| mem::replace(part, Part::Bad));
        let (fields, bad) = match &root {
            Some(Part::Group(root)) => (root.parts.len(), root.bad),
            Some(Part::Piece(_)) => (0, false),
            Some(Part::Bad) | None => (0, true),
        };
        let mut run = Run {
            frames: Vec::new(),
            // As many as a record without lists needs.
            values: Vec::with_capacity(fields),
            record: None,
            held: None,
            sound: problems.is_empty() && !bad,
            problems,
            result: None,
            draft: self,
        };
        match root {
            Some(Part::Group(root)) => run.enter(root),
            Some(Part::Piece(piece)) if run.sound => run.result = Some(piece),
            Some(Part::Piece(_) | Part::Bad) | None => {}
        }
        run.go(cx, image)
    }
}

impl fmt::Debug for Draft<'_> {
    /// The size only: a draft can hold what must not reach a log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Draft({} parts)", self.parts.len())
    }
}

/// How far finishing a [`Draft`] has come.
#[derive(Debug)]
pub enum Step<'r> {
    /// It is finished.
    Done(Finished<'r>),
    /// A default or an invariant failed, or something does not fit.
    Failed(Failure<'r>),
    /// A default or an invariant would wait.
    Waiting(Pending<'r>),
}

/// What a [`Draft`] became.
#[derive(Debug)]
pub struct Finished<'r> {
    /// The value, if there is no problem.
    pub value: Option<Value<'r>>,
    /// The problems given to [`Draft::finish`], and those of invariants.
    pub problems: Problems<'r>,
}

/// A draft whose default or invariant would wait. Dropping it ends the
/// reading.
pub struct Pending<'r> {
    call: PendingCall<'r>,
    run: Box<Run<'r>>,
}

impl<'r> Pending<'r> {
    /// Waits; [`Next::go_on`] then goes on.
    pub async fn wait(self) -> Next<'r> {
        Next {
            resumed: self.call.wait().await,
            run: self.run,
        }
    }
}

impl fmt::Debug for Pending<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Pending(..)")
    }
}

/// The rest of a draft that waited.
pub struct Next<'r> {
    resumed: Resumed<'r>,
    run: Box<Run<'r>>,
}

impl<'r> Next<'r> {
    /// Goes on. It may wait again.
    pub fn go_on(self, cx: &mut NativeCx<'_, 'r>, image: &dyn Image<'r>) -> Step<'r> {
        let mut run = self.run;
        match cx.resume(self.resumed) {
            Called::Done(value) => match run.take_answer(value) {
                Ok(()) => run.go(cx, image),
                Err(fault) => Step::Failed(Failure::Fault(fault)),
            },
            Called::Failed(failure) => Step::Failed(failure),
            Called::Waiting(call) => Step::Waiting(Pending { call, run }),
        }
    }
}

impl fmt::Debug for Next<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Next(..)")
    }
}

/// A draft while it is finished: a walk over its parts from the root.
struct Run<'r> {
    draft: Draft<'r>,
    /// The groups that were entered and not left.
    frames: Vec<Frame>,
    /// The finished parts of those groups that are made.
    values: Vec<Piece<'r>>,
    /// The record that is being finished.
    record: Option<Record<'r>>,
    /// The function value of the call that waits.
    held: Option<Owned<'r>>,
    /// Whether nothing is wrong so far.
    sound: bool,
    problems: Problems<'r>,
    result: Option<Piece<'r>>,
}

struct Frame {
    group: Group,
    /// How many of its parts were entered.
    entered: u32,
    /// Where its values begin.
    values: usize,
    /// Whether it is made. If not, it is only searched for records that have
    /// an invariant to test.
    made: bool,
}

/// The record or case whose parts are all there.
struct Record<'r> {
    group: Group,
    /// Where the values of its fields begin.
    values: usize,
    /// The field whose default is asked for, or once there is an object, the
    /// invariant that is tested.
    next: usize,
    object: Option<Owned<'r>>,
    /// Whether an invariant failed.
    failed: bool,
}

/// Why the walk stops before its end.
enum Stop<'r> {
    Failure(Failure<'r>),
    Wait(PendingCall<'r>),
}

impl From<Fault> for Stop<'_> {
    fn from(fault: Fault) -> Self {
        Stop::Failure(Failure::Fault(fault))
    }
}

fn internal(message: impl Into<String>) -> Fault {
    Fault::new(FaultKind::Internal, message.into())
}

fn refused(e: WriteError) -> Fault {
    internal(format!("a value that was read does not fit its place: {e}"))
}

impl<'r> Run<'r> {
    fn go(mut self, cx: &mut NativeCx<'_, 'r>, image: &dyn Image<'r>) -> Step<'r> {
        match self.walk(cx, image) {
            Ok(()) => {}
            Err(Stop::Failure(f)) => return Step::Failed(f),
            Err(Stop::Wait(call)) => {
                let run = Box::new(self);
                return Step::Waiting(Pending { call, run });
            }
        }
        let value = match self.result {
            Some(Piece::Scalar(s)) => Some(Value::Scalar(s)),
            Some(Piece::Object(o)) => Some(Value::Obj(o)),
            Some(Piece::Null) => Some(Value::Null),
            Some(Piece::Absent | Piece::Default) => {
                return Step::Failed(Failure::Fault(internal("a value is absent as a whole")));
            }
            None => None,
        };
        Step::Done(Finished {
            value,
            problems: self.problems,
        })
    }

    /// Begins with a group.
    fn enter(&mut self, group: Group) {
        let around = self.frames.last().is_some_and(|f| f.made);
        let tested = matches!(group.of, Of::Fields(_, Some(_)));
        self.frames.push(Frame {
            made: !group.bad && (self.sound || around || tested),
            values: self.values.len(),
            entered: 0,
            group,
        });
    }

    fn walk(&mut self, cx: &mut NativeCx<'_, 'r>, image: &dyn Image<'r>) -> Result<(), Stop<'r>> {
        loop {
            if self.record.is_some() {
                self.finish_record(cx, image)?;
            }
            let Some(frame) = self.frames.last_mut() else {
                return Ok(());
            };
            let at = frame.group.parts.start + frame.entered;
            if at < frame.group.parts.end {
                frame.entered += 1;
                let id = self.draft.inner[at as usize];
                let made = frame.made;
                match &mut self.draft.parts[id.0 as usize] {
                    Part::Group(g) => {
                        let g = g.clone();
                        self.enter(g);
                    }
                    Part::Piece(p) if made => self.values.push(p.take()),
                    Part::Piece(_) | Part::Bad => {}
                }
                continue;
            }
            let Some(frame) = self.frames.pop() else {
                return Ok(());
            };
            if !frame.made {
                continue;
            }
            match frame.group.of {
                Of::List => {
                    let list = self.make_list(cx, &frame)?;
                    self.leave(list);
                }
                Of::Map => {
                    let map = self.make_map(cx, &frame)?;
                    self.leave(map);
                }
                Of::Fields(of, _) => {
                    self.constants(image, &self.draft.program[of], frame.values)?;
                    self.record = Some(Record {
                        group: frame.group,
                        values: frame.values,
                        next: 0,
                        object: None,
                        failed: false,
                    });
                }
            }
        }
    }

    /// Gives a finished object to the group that it lies in.
    fn leave(&mut self, object: Owned<'r>) {
        match self.frames.last() {
            Some(around) if around.made => self.values.push(Piece::Object(object)),
            // It was made for its invariant only.
            Some(_) => {}
            None if self.sound => self.result = Some(Piece::Object(object)),
            None => {}
        }
    }

    fn make_list(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        frame: &Frame,
    ) -> Result<Owned<'r>, Stop<'r>> {
        let desc = &cx.descs()[self.draft.program[frame.group.node].desc];
        let elements = self.values.drain(frame.values..);
        let mut list = NewObj::list(cx, desc, elements.len()).map_err(refused)?;
        for element in elements {
            match element {
                Piece::Scalar(s) => list.push_scalar(s),
                Piece::Object(o) => list.push(o),
                Piece::Null => list.push_null(),
                Piece::Absent | Piece::Default => Err(WriteError::NotOptional),
            }
            .map_err(refused)?;
        }
        Ok(list.finish().map_err(refused)?)
    }

    fn make_map(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        frame: &Frame,
    ) -> Result<Owned<'r>, Stop<'r>> {
        let desc = &cx.descs()[self.draft.program[frame.group.node].desc];
        let mut values = Vec::with_capacity(self.values.len() - frame.values);
        for piece in self.values.drain(frame.values..) {
            values.push(match piece {
                Piece::Scalar(s) => Value::Scalar(s),
                Piece::Object(o) => Value::Obj(o),
                Piece::Null => Value::Null,
                Piece::Absent | Piece::Default => {
                    return Err(refused(WriteError::NotOptional).into());
                }
            });
        }
        let mut values = values.into_iter();
        let entries = std::iter::from_fn(|| Some((values.next()?, values.next()?)));
        let map = coll::map_from_entries(cx, desc, entries);
        Ok(map.map_err(|e| e.fault())?)
    }

    /// Puts the constants of the defaults into the fields of a record whose
    /// values begin at `values`.
    fn constants(
        &mut self,
        image: &dyn Image<'r>,
        fields: &Fields,
        values: usize,
    ) -> Result<(), Fault> {
        let given = &mut self.values[values..];
        if given.len() != fields.list.len() {
            return Err(internal("a record was read with other fields than it has"));
        }
        for (value, field) in given.iter_mut().zip(&fields.list) {
            if !matches!(value, Piece::Default) {
                continue;
            }
            match field.default() {
                Some(DefaultValue::Constant(id)) => {
                    let constant = image
                        .constant(id)
                        .ok_or_else(|| internal(format!("the image has no constant {}", id.0)))?;
                    *value = piece(constant)?;
                }
                Some(DefaultValue::Computed(_)) => {}
                None => return Err(internal("a field without a default was given it")),
            }
        }
        Ok(())
    }

    /// Goes on with the record whose parts are all there: its computed
    /// defaults, the object, its invariants.
    fn finish_record(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        image: &dyn Image<'r>,
    ) -> Result<(), Stop<'r>> {
        let program = self.draft.program;
        while let Some(record) = &mut self.record {
            let Of::Fields(of, tested) = record.group.of else {
                return Err(internal("a list has no fields").into());
            };
            let fields = &program[of];
            let function = match &record.object {
                None => {
                    let given = &self.values[record.values..];
                    let next = (record.next..given.len()).find_map(|i| {
                        let default = matches!(given[i], Piece::Default);
                        match fields.list[i].default() {
                            Some(DefaultValue::Computed(f)) if default => Some((i, f)),
                            _ => None,
                        }
                    });
                    let Some((i, function)) = next else {
                        let values = self.values.drain(record.values..);
                        record.object = Some(make_record(cx, fields, values)?);
                        record.next = 0;
                        continue;
                    };
                    record.next = i;
                    function
                }
                Some(_) => {
                    let tests = &program[record.group.node].tests;
                    match tests.get(record.next) {
                        Some(test) if tested.is_some() => test.function,
                        _ => {
                            self.end_record();
                            return Ok(());
                        }
                    }
                }
            };
            let closure = image
                .function(function)
                .ok_or_else(|| internal(format!("the image has no function {}", function.0)))?;
            let args: &[CallArg<'_, 'r>] = match &record.object {
                Some(object) => &[CallArg::owned(object)],
                None => &[],
            };
            let called = cx
                .call_fn(CallArg::owned(&closure), args)
                .map_err(|e| internal(format!("a default or an invariant: {e}")))?;
            match called {
                Called::Done(answer) => self.take_answer(answer)?,
                Called::Failed(failure) => return Err(Stop::Failure(failure)),
                Called::Waiting(call) => {
                    self.held = Some(closure);
                    return Err(Stop::Wait(call));
                }
            }
        }
        Ok(())
    }

    /// Takes what the function gave that the record asked last.
    fn take_answer(&mut self, answer: Value<'r>) -> Result<(), Fault> {
        self.held = None;
        let Some(record) = &mut self.record else {
            return Err(internal("nobody asked"));
        };
        if record.object.is_none() {
            self.values[record.values + record.next] = piece(answer)?;
        } else {
            let Value::Scalar(Scalar::Bool(holds)) = answer else {
                return Err(internal("an invariant gave no `bool`"));
            };
            if !holds && let Of::Fields(_, Some(position)) = record.group.of {
                let test = &self.draft.program[record.group.node].tests[record.next];
                let position = self.draft.positions[position as usize].clone();
                self.problems.add(
                    Problem::new(position, Code::Require)
                        .of_check(test.check)
                        .with(Detail::Message(&test.message)),
                );
                record.failed = true;
            }
        }
        record.next += 1;
        Ok(())
    }

    /// Leaves the record, all of whose invariants were tested.
    fn end_record(&mut self) {
        let Some(Record {
            object: Some(object),
            failed,
            ..
        }) = self.record.take()
        else {
            return;
        };
        if !failed {
            self.leave(object);
            return;
        }
        // It is a problem of all that it lies in, and no value will come out.
        self.sound = false;
        for frame in &mut self.frames {
            frame.made = false;
        }
        self.values.clear();
    }
}

/// What a constant or a function gives for a field.
fn piece(value: Value<'_>) -> Result<Piece<'_>, Fault> {
    Ok(match value {
        Value::Scalar(s) => Piece::Scalar(s),
        Value::Obj(o) => Piece::Object(o),
        Value::Null => Piece::Null,
        Value::Void => return Err(internal("a default gave no value")),
    })
}

/// The object of a record or a case, from the values of its fields.
fn make_record<'r>(
    cx: &mut NativeCx<'_, 'r>,
    fields: &Fields,
    values: impl Iterator<Item = Piece<'r>>,
) -> Result<Owned<'r>, Fault> {
    let desc = &cx.descs()[fields.desc];
    let mut object = NewObj::fields(cx, desc).map_err(refused)?;
    for (field, value) in fields.list.iter().zip(values) {
        let slot = field.slot as usize;
        match value {
            Piece::Scalar(s) => object.set_scalar(slot, s),
            Piece::Object(o) => object.set(slot, o),
            Piece::Null => object.set_null(slot),
            Piece::Absent => object.set_absent(slot),
            // Each was replaced before.
            Piece::Default => Err(WriteError::NotOptional),
        }
        .map_err(refused)?;
    }
    object.finish().map_err(refused)
}
