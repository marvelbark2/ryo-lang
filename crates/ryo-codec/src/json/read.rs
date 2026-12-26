//! From JSON to a [`Draft`]: goes over the text once and through the program
//! beside it.
//!
//! The members of an object come in any order, so the parts of a record have
//! their places from the start, and each is filled when its member comes. The
//! only thing that is looked for ahead is the name of a case, since nothing in
//! the payload can be read without it.

use std::borrow::Cow;

use ryo_plan::codec::{Boundary, Format, Limit, Presence};
use ryo_rt::abi::{Fault, NativeCx, NewObj, Owned, WriteError};
use ryo_rt::bytes::from_base64;
use ryo_rt::desc::{DescId, IdKey, Kind as Type};
use ryo_rt::layout::Scalar;

use super::canon::{Refusal, canonical};
use super::names::{Names, Seen};
use super::number::{self, Misfit, Written};
use super::scan::{Scanner, Text, Token};
use super::way::{Kind, Level, Of, OfFields, OfMap, Step, TAG, Tag, Way};
use super::{NotJson, Refused, internal, value};
use crate::text::{
    Code, Condition, Detail, Draft, Expected, FieldsId, Findings, Leaf, Limited, Node, NodeId,
    PartId, Position, Problem, Program, Shape, Subject, Unit, check, expected, leaf,
};

/// Reads `json` by `program`, the first of the two steps of reading: what
/// comes out is a draft, which [`Draft::finish`] makes a value once all inputs
/// of the request were read. `input` is the number of this one among them
/// ([`Position::whole`]).
///
/// Everything that is wrong is told in `findings`, with every `id`, and the
/// draft then says so. If the text is refused, or something does not fit, then
/// `findings` is as it was.
///
/// [`Position::whole`]: crate::text::Position::whole
pub fn read<'r>(
    cx: &mut NativeCx<'_, 'r>,
    program: &'r Program,
    boundary: Boundary,
    input: u32,
    json: &[u8],
    findings: &mut Findings<'r>,
) -> Result<Draft<'r>, Refused> {
    if boundary.format() == Format::Text {
        return Err(internal("JSON is not read at a boundary of texts").into());
    }
    let mut reader = Reader {
        cx,
        program,
        boundary,
        scan: Scanner::new(text(json)?),
        found: Findings::new(),
        absent: None,
        draft: Draft::new(program, boundary),
        way: Way::new(input, limited(boundary)),
        parts: Vec::new(),
        tags: Tags::default(),
    };
    if reader.value(program.root(), Step::Whole)?.is_none() {
        reader.walk()?;
    }
    reader.way.check()?;
    reader.scan.end()?;
    let Reader { draft, found, .. } = reader;
    findings.problems.append(found.problems);
    if findings.ids.is_empty() {
        findings.ids = found.ids;
    } else {
        findings.ids.extend(found.ids);
    }
    Ok(draft)
}

/// Reads any JSON as a value of the type `json`. `input` is as for [`read()`].
///
/// A member that comes twice is a problem of the code `type`, told in
/// `findings` at each such name, and then there is no value.
pub fn read_value<'r>(
    cx: &mut NativeCx<'_, 'r>,
    input: u32,
    json: &[u8],
    findings: &mut Findings<'r>,
) -> Result<Option<Owned<'r>>, Refused> {
    let mut scan = Scanner::new(text(json)?);
    let mut found = Findings::new();
    let mut way = Way::new(input, true);
    let token = scan.value()?;
    let room = json.len();
    let read = any(
        cx,
        &mut scan,
        token,
        room,
        &Step::Whole,
        &mut way,
        &mut found,
    )?;
    scan.end()?;
    findings.problems.append(found.problems);
    Ok(read)
}

/// The input as text. All of it is looked at, so no part that is passed over
/// can be anything else.
fn text(json: &[u8]) -> Result<&str, NotJson> {
    std::str::from_utf8(json).map_err(|_| NotJson::Malformed)
}

/// Whether the field whose part is number `at` was given; `absent` stands for
/// one that was not.
#[inline]
fn given(parts: &[PartId], absent: Option<PartId>, at: usize) -> bool {
    parts.get(at).is_some_and(|p| Some(*p) != absent)
}

/// Whether it is counted what an input opens. What the program wrote itself
/// it can read again, however much it is (*interim*).
fn limited(boundary: Boundary) -> bool {
    !matches!(boundary, Boundary::Row | Boundary::Work | Boundary::Topic)
}

/// Reads the value that `token` begins as a `json`, or tells what comes twice
/// in it.
fn any<'r, 't>(
    cx: &mut NativeCx<'_, 'r>,
    scan: &mut Scanner<'t>,
    token: Token<'t>,
    room: usize,
    step: &Step<'r, 't>,
    way: &mut Way<'r, 't>,
    found: &mut Findings<'r>,
) -> Result<Option<Owned<'r>>, Refused> {
    let mut again = scan.clone();
    match canonical(scan, token, room) {
        Ok(read) => Ok(Some(value::new(cx, &read)?)),
        Err(Refusal::NotJson(reason)) => Err(reason.into()),
        Err(Refusal::TooLong) => Err(value::too_long().into()),
        Err(Refusal::Repeated) => {
            tell_repeated(&mut again, token, step.clone(), way, found)?;
            Ok(None)
        }
    }
}

/// Goes over a value a second time, which is known to have an object with two
/// members of one name, and tells of each such name. What a repeated member
/// has is not looked into.
fn tell_repeated<'r, 't>(
    scan: &mut Scanner<'t>,
    token: Token<'t>,
    step: Step<'r, 't>,
    way: &mut Way<'r, 't>,
    found: &mut Findings<'r>,
) -> Result<(), NotJson> {
    let outside = way.levels.len();
    let mut next = Some((token, step));
    loop {
        let names = match next.take() {
            Some((Token::Array, step)) => Some((None, step)),
            Some((Token::Object, step)) => Some((Some(Box::default()), step)),
            _ => None,
        };
        if let Some((names, step)) = names {
            way.enter(step, Of::Json { names, count: 0 }, 0);
        }
        if way.levels.len() == outside {
            return Ok(());
        }
        let Some(Of::Json { names, count }) = way.levels.last_mut().map(|l| &mut l.of) else {
            return Ok(());
        };
        let place = *count;
        *count += 1;
        let step = match names {
            None if scan.element(place == 0)? => Step::Element(place),
            None => {
                way.leave();
                continue;
            }
            Some(names) => {
                let Some(name) = scan.member(place == 0)? else {
                    way.leave();
                    continue;
                };
                let name = name.read();
                match names.add(&name, place as u32) {
                    Seen::New => Step::Member(place as u32, name),
                    seen => {
                        if let Seen::Twice(first) = seen {
                            let position = way.told(&Step::Member(first, name));
                            found.problems.add(Problem::new(position, Code::Type));
                            way.check()?;
                        }
                        let token = scan.value()?;
                        scan.pass(token)?;
                        continue;
                    }
                }
            }
        };
        next = Some((scan.value()?, step));
    }
}

struct Reader<'x, 'c, 'r, 't> {
    cx: &'x mut NativeCx<'c, 'r>,
    program: &'r Program,
    boundary: Boundary,
    scan: Scanner<'t>,
    found: Findings<'r>,
    draft: Draft<'r>,
    way: Way<'r, 't>,
    /// The parts of the levels so far.
    parts: Vec<PartId>,
    /// What stands before the last field that was met, in the place of each
    /// that was not: a part that no member can give.
    absent: Option<PartId>,
    tags: Tags,
}

/// Where the case is named in the objects that were looked at ahead.
#[derive(Default)]
struct Tags {
    /// For each object, where its members begin and where the value of its
    /// first member `type` stands.
    list: Vec<(usize, Option<usize>)>,
    /// They are all that begin before this place.
    until: usize,
}

fn refused(e: WriteError) -> Fault {
    match e {
        WriteError::TooLong => value::too_long(),
        e => internal(e.to_string()),
    }
}

impl<'r, 't> Reader<'_, '_, 'r, 't> {
    /// Reads what was entered, to its end.
    fn walk(&mut self) -> Result<(), Refused> {
        while let Some(level) = self.way.levels.last() {
            match level.of {
                Of::Fields(_) => self.members()?,
                Of::List { .. } => self.elements()?,
                Of::Map(_) => self.entries()?,
                Of::Json { .. } => return Err(internal("a `json` was not left").into()),
            }
            self.way.check()?;
        }
        Ok(())
    }

    /// Reads the next value as one of the node `id`. `None` if it has parts:
    /// then it was entered, and these are read next.
    fn value(&mut self, id: NodeId, step: Step<'r, 't>) -> Result<Option<PartId>, Refused> {
        let node = &self.program[id];
        let token = self.scan.value()?;
        if matches!(token, Token::Null) && node.nullable {
            return Ok(Some(self.draft.null()));
        }
        let parts = self.parts.len();
        let scalar = match (&node.shape, token) {
            (Shape::Text, token) => match (node.desc, token) {
                (DescId::BOOL, Token::Bool(b)) => Ok(Scalar::Bool(b)),
                (DescId::INT, Token::Number(n)) => n.int().map(Scalar::Int),
                (DescId::FLOAT, Token::Number(n)) => n.float().map(Scalar::Float),
                (DescId::DECIMAL, Token::Number(n)) => {
                    return self.decimal(node, n.decimal(), &step).map(Some);
                }
                (DescId::DECIMAL, Token::Text(t)) => {
                    let read = number::decimal(&t.read());
                    return self.decimal(node, read, &step).map(Some);
                }
                (DescId::BOOL | DescId::INT | DescId::FLOAT, _) => Err(Misfit::Type),
                (_, Token::Text(t)) => return self.text(node, t, &step).map(Some),
                _ => Err(Misfit::Type),
            },
            (Shape::Id(_) | Shape::Location(_), Token::Text(t)) => {
                return self.text(node, t, &step).map(Some);
            }
            (&Shape::List(elem), Token::Array) => {
                let count = 0;
                let node = id;
                self.way.enter(step, Of::List { node, elem, count }, parts);
                return Ok(None);
            }
            (&Shape::Map { key, value }, Token::Object) => {
                self.key(key)?;
                let of = OfMap {
                    node: id,
                    key,
                    value,
                    names: Names::default(),
                    count: 0,
                    bad: false,
                };
                self.way.enter(step, Of::Map(Box::new(of)), parts);
                return Ok(None);
            }
            (&Shape::Record(fields), Token::Object) => {
                self.fields(id, fields, Kind::Record, true, step)?;
                return Ok(None);
            }
            (Shape::Enum(cases), Token::Object) => return self.case(id, cases, step),
            (Shape::Other, token) => match (node.desc, token) {
                (DescId::JSON, token) => {
                    let Reader {
                        cx,
                        scan,
                        way,
                        found,
                        ..
                    } = self;
                    let read = any(cx, scan, token, 0, &step, way, found)?;
                    return Ok(Some(match read {
                        Some(json) => self.draft.object(json),
                        None => self.draft.bad(),
                    }));
                }
                (DescId::BYTES, Token::Text(t)) => {
                    return self.bytes(node, t, &step).map(Some);
                }
                (DescId::BYTES, _) => Err(Misfit::Type),
                _ => return Err(self.unreadable(node).into()),
            },
            (Shape::File | Shape::Error { .. }, _) => return Err(self.unreadable(node).into()),
            (
                Shape::Id(_)
                | Shape::Location(_)
                | Shape::List(_)
                | Shape::Map { .. }
                | Shape::Record(_)
                | Shape::Enum(_),
                _,
            ) => Err(Misfit::Type),
        };
        let scalar = match scalar {
            Ok(scalar) => scalar,
            Err(misfit) => {
                self.scan.pass(token)?;
                return Ok(Some(self.misfit(node, misfit, &step)));
            }
        };
        let subject = Subject::Scalar(scalar);
        let holds = self.checked(node, subject, |way| way.told(&step), |_| true)?;
        Ok(Some(match holds {
            true => self.draft.scalar(scalar),
            false => self.draft.bad(),
        }))
    }

    /// The fault for a type that no JSON stands for.
    fn unreadable(&self, node: &Node) -> Fault {
        let name = self.cx.descs()[node.desc].name();
        internal(format!("`{name}` is not read from JSON"))
    }

    /// Tells that a value is none of its type.
    fn misfit(&mut self, node: &'r Node, misfit: Misfit, step: &Step<'r, 't>) -> PartId {
        let code = match misfit {
            Misfit::Type => Code::Type,
            Misfit::Range => Code::Range,
        };
        let detail = Detail::Expected(expected(&self.cx.descs()[node.desc]));
        let problem = Problem::new(self.way.told(step), code).with(detail);
        self.found.problems.add(problem);
        self.draft.bad()
    }

    /// Runs the checks of `node`, where the boundary has them run, and tells
    /// of those that fail, as far as `told` lets it. Says whether all hold.
    fn checked(
        &mut self,
        node: &'r Node,
        subject: Subject<'_>,
        mut position: impl FnMut(&mut Way<'r, 't>) -> Position<'r>,
        told: impl Fn(&Detail<'r>) -> bool,
    ) -> Result<bool, Fault> {
        let mut holds = true;
        if node.limits.is_empty() || !self.boundary.runs_checks() {
            return Ok(holds);
        }
        let Reader { way, found, .. } = self;
        check(self.cx, node, subject, |(code, n, detail)| {
            holds = false;
            if told(&detail) {
                let problem = Problem::new(position(way), code).of_check(n);
                found.problems.add(problem.with(detail));
            }
        })?;
        Ok(holds)
    }

    /// Takes a `decimal`. Its scale is a matter of what was written, so
    /// `1.50` has too many digits for a scale of 1; the check of the program
    /// would look at the value, and find none.
    fn decimal(
        &mut self,
        node: &'r Node,
        read: Result<Written, (Misfit, usize)>,
        step: &Step<'r, 't>,
    ) -> Result<PartId, Refused> {
        let digits = match read {
            Ok(Written { digits, .. }) | Err((_, digits)) => digits,
        };
        // Of two scales the later one counts, which is that of the use.
        let scale = node.limits.iter().rev().find_map(|l| match l {
            Limited {
                check,
                condition: Condition::Limit(limit @ Limit::Scale(n)),
            } => Some((*check, limit, usize::from(*n))),
            _ => None,
        });
        let scale = scale.filter(|(_, _, n)| self.boundary.runs_checks() && digits > *n);
        if let Some((n, limit, _)) = scale {
            let detail = Detail::Limit(limit, Unit::Characters);
            let problem = Problem::new(self.way.told(step), Code::Range).of_check(n);
            self.found.problems.add(problem.with(detail));
        }
        let value = match (read, scale) {
            (Ok(read), _) => Scalar::Decimal(read.value),
            // Told already, and there is no value to look at any further.
            (Err(_), Some(_)) => return Ok(self.draft.bad()),
            (Err((misfit, _)), None) => return Ok(self.misfit(node, misfit, step)),
        };
        let holds = self.checked(
            node,
            Subject::Scalar(value),
            |way| way.told(step),
            |detail| scale.is_none() || !matches!(detail, Detail::Limit(Limit::Scale(_), _)),
        )?;
        Ok(match holds && scale.is_none() {
            true => self.draft.scalar(value),
            false => self.draft.bad(),
        })
    }

    /// Reads a value with a text form.
    fn text(
        &mut self,
        node: &'r Node,
        text: Text<'t>,
        step: &Step<'r, 't>,
    ) -> Result<PartId, Refused> {
        self.leaf(node, &text.read(), step)
    }

    fn leaf(&mut self, node: &'r Node, text: &str, step: &Step<'r, 't>) -> Result<PartId, Refused> {
        let Reader { way, .. } = self;
        let mut made = None;
        let position = || made.get_or_insert_with(|| way.told(step)).clone();
        let read = leaf(
            self.cx,
            node,
            self.boundary,
            text,
            position,
            &mut self.found,
        )?;
        Ok(match read {
            Some(Leaf::Scalar(value)) => self.draft.scalar(value),
            Some(Leaf::Object(value)) => self.draft.object(value),
            None => self.draft.bad(),
        })
    }

    fn bytes(
        &mut self,
        node: &'r Node,
        text: Text<'t>,
        step: &Step<'r, 't>,
    ) -> Result<PartId, Refused> {
        let Ok(bytes) = from_base64(&text.read()) else {
            return Ok(self.misfit(node, Misfit::Type, step));
        };
        let count = Subject::Count(bytes.len(), Unit::Bytes);
        if !self.checked(node, count, |way| way.told(step), |_| true)? {
            return Ok(self.draft.bad());
        }
        let desc = &self.cx.descs()[node.desc];
        let object = NewObj::byte_string(self.cx, desc, &bytes).map_err(refused)?;
        Ok(self.draft.object(object))
    }

    /// Whether the node is one of the types that a key can have (§24.3).
    fn key(&self, key: NodeId) -> Result<(), Fault> {
        let node = &self.program[key];
        let desc = &self.cx.descs()[node.desc];
        match desc.kind() {
            Type::Str | Type::Int | Type::Date | Type::PlainEnum { .. } => Ok(()),
            Type::Id {
                key: IdKey::Generated | IdKey::Declared(DescId::STR | DescId::INT),
                ..
            } => Ok(()),
            _ => Err(internal(format!(
                "`{}` is no key of an object of JSON",
                desc.name()
            ))),
        }
    }

    /// Goes into a record or a case. `first` says whether no member of it was
    /// read yet.
    fn fields(
        &mut self,
        node: NodeId,
        fields: FieldsId,
        kind: Kind,
        first: bool,
        step: Step<'r, 't>,
    ) -> Result<(), Refused> {
        let of = &self.program[fields];
        self.way.pay(&step, of)?;
        self.parts.reserve(of.list.len());
        let of = OfFields {
            node,
            fields,
            kind,
            first,
            at: 0,
            bad: false,
            odd: None,
        };
        self.way.enter(step, Of::Fields(of), self.parts.len());
        Ok(())
    }

    /// Puts the part of a field in its place. Members mostly come in the order
    /// of the fields, and then nothing has to be put before it.
    #[inline]
    fn place(&mut self, at: usize, part: PartId) {
        if let Some(place) = self.parts.get_mut(at) {
            *place = part;
            return;
        }
        if self.parts.len() < at {
            let absent = *self.absent.get_or_insert_with(|| self.draft.absent());
            self.parts.resize(at, absent);
        }
        self.parts.push(part);
    }

    /// Reads the members of the record or case that was entered last, up to
    /// one with parts or to the end.
    fn members(&mut self) -> Result<(), Refused> {
        let program = self.program;
        loop {
            let Some(level) = self.way.levels.last_mut() else {
                return Ok(());
            };
            let parts = level.parts;
            let Of::Fields(of) = &mut level.of else {
                return Ok(());
            };
            // Most objects have their members in the order of the declaration.
            let fields = &program[of.fields];
            let next = of.at;
            let expected = fields.list.get(next);
            let first = std::mem::take(&mut of.first);
            let i = if !first && expected.is_some_and(|f| self.scan.member_is(&f.name)) {
                next
            } else {
                let Some(name) = self.scan.member(first)? else {
                    return self.leave_fields();
                };
                if let Kind::Case(case, tag) = of.kind
                    && name.is(TAG)
                {
                    let next = match tag {
                        Tag::Ahead => Tag::Read,
                        Tag::Read | Tag::Twice => Tag::Twice,
                    };
                    of.kind = Kind::Case(case, next);
                    if tag == Tag::Read {
                        of.bad = true;
                        self.twice(&Step::Field(0, TAG))?;
                    }
                    self.pass()?;
                    continue;
                }
                let i = match expected {
                    Some(field) if name.is(&field.name) => Some(next),
                    _ => fields.find(&name.read()),
                };
                let Some(i) = i else {
                    self.unknown(name)?;
                    continue;
                };
                i
            };
            let field = &fields.list[i];
            let step = Step::Field(i as u32 + of.kind.places_before(), &field.name);
            if given(&self.parts, self.absent, parts + i) {
                of.bad = true;
                let twice = &mut of.odd.get_or_insert_default().twice;
                twice.resize(fields.list.len(), false);
                if !std::mem::replace(&mut twice[i], true) {
                    self.twice(&step)?;
                }
                self.pass()?;
                continue;
            }
            of.at = i + 1;
            match self.value(field.node, step)? {
                Some(part) => self.place(parts + i, part),
                None => return Ok(()),
            }
            self.way.check()?;
        }
    }

    /// Tells of a member that no field has, where that is a problem, and passes
    /// over it.
    fn unknown(&mut self, name: Text<'t>) -> Result<(), NotJson> {
        if self.boundary.refuses_unknown()
            && let Some(Level {
                of: Of::Fields(of), ..
            }) = self.way.levels.last_mut()
        {
            of.bad = true;
            let odd = of.odd.get_or_insert_default();
            let name = name.read();
            let place = odd.unknown_count;
            odd.unknown_count += 1;
            if let Seen::New = odd.unknown.add(&name, place) {
                let position = self.way.told(&Step::Member(place, name));
                self.found
                    .problems
                    .add(Problem::new(position, Code::Unknown));
                self.way.check()?;
            }
        }
        self.pass()
    }

    /// Passes over the next value.
    fn pass(&mut self) -> Result<(), NotJson> {
        let token = self.scan.value()?;
        self.scan.pass(token)
    }

    /// Tells of a member that came again.
    fn twice(&mut self, step: &Step<'r, 't>) -> Result<(), NotJson> {
        let position = self.way.told_again(step);
        self.found.problems.add(Problem::new(position, Code::Type));
        self.way.check()
    }

    /// Ends the record or case that was entered last, with what is left of its
    /// fields.
    fn leave_fields(&mut self) -> Result<(), Refused> {
        let program = self.program;
        let Some(Level {
            of: Of::Fields(of),
            parts,
            ..
        }) = self.way.levels.last()
        else {
            return Ok(());
        };
        let (from, places_before) = (*parts, of.kind.places_before());
        for (i, field) in program[of.fields].list.iter().enumerate() {
            if given(&self.parts, self.absent, from + i) {
                continue;
            }
            let part = match field.presence {
                Presence::Default(_) => self.draft.default(),
                Presence::Optional => self.draft.absent(),
                Presence::Required if program[field.node].nullable => self.draft.null(),
                Presence::Required => {
                    let step = Step::Field(i as u32 + places_before, &field.name);
                    let problem = Problem::new(self.way.told(&step), Code::Required);
                    self.found.problems.add(problem);
                    self.draft.bad()
                }
            };
            self.place(from + i, part);
        }
        let Some(level) = self.way.leave() else {
            return Ok(());
        };
        let Of::Fields(of) = &level.of else {
            return Ok(());
        };
        let (parts, way) = (&self.parts[from..], &mut self.way);
        let part = match of.kind {
            Kind::Record => self
                .draft
                .record(of.node, parts, of.bad, || way.of_level(&level)),
            Kind::Case(case, _) => self.draft.case(of.node, case, parts, of.bad),
        };
        self.give(from, part);
        Ok(())
    }

    /// Gives a value that was finished to the one that it lies in. Its own
    /// parts, from `from` on, are not needed any more.
    fn give(&mut self, from: usize, part: PartId) {
        self.parts.truncate(from);
        match self.way.levels.last() {
            Some(Level {
                of: Of::Fields(of),
                parts,
                ..
            }) => {
                let at = parts + of.at - 1;
                self.place(at, part);
            }
            // The whole value is the part that was added last.
            None => {}
            Some(_) => self.parts.push(part),
        }
    }

    /// Reads the elements of the list that was entered last, up to one with
    /// parts or to the end.
    fn elements(&mut self) -> Result<(), Refused> {
        let Some(Level {
            of: Of::List { elem, count, .. },
            ..
        }) = self.way.levels.last()
        else {
            return Ok(());
        };
        let (elem, mut i) = (*elem, *count);
        while self.scan.element(i == 0)? {
            let part = self.value_of(elem, Step::Element(i), i + 1)?;
            i += 1;
            match part {
                Some(part) => self.parts.push(part),
                None => return Ok(()),
            }
            self.way.check()?;
        }
        self.leave(Unit::Items)
    }

    /// Reads the element that `step` leads to. If it is entered, the list has
    /// to know that `count` were read.
    fn value_of(
        &mut self,
        elem: NodeId,
        step: Step<'r, 't>,
        read: usize,
    ) -> Result<Option<PartId>, Refused> {
        let list = self.way.levels.len() - 1;
        let part = self.value(elem, step)?;
        if part.is_none()
            && let Of::List { count, .. } = &mut self.way.levels[list].of
        {
            *count = read;
        }
        Ok(part)
    }

    /// Reads the entries of the map that was entered last, up to one whose
    /// value has parts or to the end.
    fn entries(&mut self) -> Result<(), Refused> {
        let program = self.program;
        loop {
            let Some(Level { of, .. }) = self.way.levels.last_mut() else {
                return Ok(());
            };
            let Of::Map(of) = of else {
                return Ok(());
            };
            let place = of.count;
            let Some(name) = self.scan.member(place == 0)? else {
                return self.leave(Unit::Entries);
            };
            of.count += 1;
            let (key, value) = (of.key, of.value);
            let name: Cow<'t, str> = name.read();
            match of.names.add(&name, place) {
                Seen::New => {}
                seen => {
                    of.bad = true;
                    if let Seen::Twice(first) = seen {
                        self.twice(&Step::Member(first, name))?;
                    }
                    self.pass()?;
                    continue;
                }
            }
            let step = Step::Member(place, name);
            let Step::Member(_, name) = &step else {
                return Ok(());
            };
            let part = self.leaf(&program[key], name, &step)?;
            self.parts.push(part);
            match self.value(value, step)? {
                Some(part) => self.parts.push(part),
                None => return Ok(()),
            }
            self.way.check()?;
        }
    }

    /// Ends the list or the map that was entered last.
    fn leave(&mut self, unit: Unit) -> Result<(), Refused> {
        let Some(level) = self.way.leave() else {
            return Ok(());
        };
        let from = level.parts;
        let parts = self.parts.len() - from;
        let (node, count, bad) = match &level.of {
            Of::Map(of) => (of.node, parts / 2, of.bad),
            Of::List { node, .. } => (*node, parts, false),
            _ => return Ok(()),
        };
        let subject = Subject::Count(count, unit);
        let position = |way: &mut Way<'r, 't>| way.told_of_level(&level);
        let of = &self.program[node];
        let bad = !self.checked(of, subject, position, |_| true)? || bad;
        let parts = &self.parts[from..];
        let part = match level.of {
            Of::Map(_) => self.draft.map(node, parts, bad),
            _ => self.draft.list(node, parts, bad),
        };
        self.give(from, part);
        Ok(())
    }

    /// Reads which case an object is, and goes into it. The object is open.
    fn case(
        &mut self,
        id: NodeId,
        cases: &'r [(Box<str>, FieldsId)],
        step: Step<'r, 't>,
    ) -> Result<Option<PartId>, Refused> {
        let mut ahead = self.scan.clone();
        let mut read = Tag::Ahead;
        let token = match ahead.member(true)? {
            Some(name) if name.is(TAG) => {
                read = Tag::Read;
                let token = ahead.value()?;
                self.scan = ahead;
                Some(token)
            }
            Some(_) => match self.tag_ahead()? {
                Some(at) => Some(self.scan.moved(at).value()?),
                None => None,
            },
            None => {
                self.scan = ahead;
                let part = self.no_case(step, None);
                self.way.leave();
                return Ok(Some(part));
            }
        };
        let case = match token {
            Some(Token::Text(name)) => cases.iter().position(|(case, _)| name.is(case)),
            _ => None,
        };
        if let Some(case) = case {
            let kind = Kind::Case(case, read);
            let first = read == Tag::Ahead;
            self.fields(id, cases[case].1, kind, first, step)?;
            return Ok(None);
        }
        if let (Some(token), Tag::Read) = (token, read) {
            self.scan.pass(token)?;
        }
        let part = self.no_case(step, token);
        self.way.check()?;
        // The rest is passed over, but for a second name of the case.
        let mut first = read == Tag::Ahead;
        while let Some(name) = self.scan.member(first)? {
            first = false;
            if name.is(TAG) {
                read = match read {
                    Tag::Ahead => Tag::Read,
                    Tag::Read => {
                        self.twice(&Step::Field(0, TAG))?;
                        Tag::Twice
                    }
                    Tag::Twice => Tag::Twice,
                };
            }
            self.pass()?;
        }
        // It was entered only to tell of its members.
        self.way.leave();
        Ok(Some(part))
    }

    /// Tells that an object names no case, or none that there is, and enters
    /// it for whatever else is told of it.
    fn no_case(&mut self, step: Step<'r, 't>, named: Option<Token<'t>>) -> PartId {
        let of = Of::Json {
            names: None,
            count: 0,
        };
        self.way.enter(step, of, self.parts.len());
        let position = self.way.told_again(&Step::Field(0, TAG));
        self.found.problems.add(match named {
            None => Problem::new(position, Code::Required),
            Some(_) => Problem::new(position, Code::Type).with(Detail::Expected(Expected::Choice)),
        });
        self.draft.bad()
    }

    /// Where the value stands that names the case of the object that is open,
    /// none of whose members was read. The objects in it are looked at too, so
    /// that each part of the input is gone over once more at most, however
    /// many enums lie in one another.
    fn tag_ahead(&mut self) -> Result<Option<usize>, NotJson> {
        let start = self.scan.at();
        let Tags { list, until } = &mut self.tags;
        if start < *until
            && let Ok(i) = list.binary_search_by_key(&start, |(start, _)| *start)
        {
            return Ok(list[i].1);
        }
        list.clear();
        list.push((start, None));
        let mut scan = self.scan.clone();
        // The number of each object that is open, and nothing for an array.
        let mut open = vec![Some(0)];
        let mut first = true;
        while let Some(&last) = open.last() {
            let more = match last {
                None => scan.element(first)?,
                Some(i) => match scan.member(first)? {
                    None => false,
                    Some(name) => {
                        let (_, tag) = &mut list[i];
                        if tag.is_none() && name.is(TAG) {
                            *tag = Some(scan.at());
                        }
                        true
                    }
                },
            };
            first = false;
            if !more {
                open.pop();
                continue;
            }
            match scan.value()? {
                Token::Array => open.push(None),
                Token::Object => {
                    open.push(Some(list.len()));
                    list.push((scan.at(), None));
                }
                _ => continue,
            }
            first = true;
        }
        *until = scan.at();
        Ok(list[0].1)
    }
}
