//! From a value to its JSON: goes through the program, and through the value
//! beside it.
//!
//! A record that holds only scalars and texts is written without a list of
//! anything: what is being written is one frame, and only what lies in it
//! makes more of them. A value whose type is written by a function of another
//! module can make it wait; then all of this moves into the future of that
//! wait, which owns a count of everything it still needs.

use std::fmt::{self, NumBuffer, Write as _};
use std::rc::Rc;

use ryo_plan::codec::{Boundary, Format as Form, Presence};
use ryo_rt::abi::{
    Failure, Fault, FaultKind, Item, NativeCx, Output, Owned, PendingWrite, Val, Value, WriteNext,
    WriteStep,
};
use ryo_rt::bytes::base64;
use ryo_rt::cmp::MapCursor;
use ryo_rt::coll::{MapRef, map_entry_owned};
use ryo_rt::desc::{DescId, DescTable, Direction, Format, IdKey, Kind, TypeDesc};
use ryo_rt::layout::{Decimal, Scalar};
use ryo_rt::text::{FloatText, TextBuilder, form};

use super::scan::put_text;
use super::value::Json;
use super::way::TAG;
use super::{Programs, internal};
use crate::text::{Fields, Node, Program, Shape, location};

/// The largest `int` that is written as a number: 2⁵³ − 1. Beyond it many
/// readers of JSON do not tell a number from the next one.
const MAX_INT: u64 = (1 << 53) - 1;

/// Appends the JSON (§24.3) of `value`, which is of the type of `program`, to
/// `out`.
///
/// It goes as a write hook does ([`ryo_rt::desc::WriteHook`]), only that it
/// never answers [`WriteStep::NoForm`]: if a part of the value is written by a
/// function that waits, the answer is [`WriteStep::Waiting`], and
/// [`NativeCx::go_on`] goes on after [`PendingWrite::wait`]. What waits owns
/// the output and all it needs, so dropping it gives everything back.
///
/// The fault `encoding` for a number that JSON cannot carry, and `internal`
/// for a value that is not of its type, or of one that has no JSON, and if a
/// function that writes a part of it writes nothing. Then the output is lost.
pub fn write<'r>(
    cx: &mut NativeCx<'_, 'r>,
    programs: &Rc<dyn Programs<'r> + 'r>,
    program: &'r Program,
    boundary: Boundary,
    value: Value<'r>,
    out: Output,
) -> WriteStep<'r> {
    if boundary.format() == Form::Text {
        return failed(internal("JSON is not written at a boundary of texts"));
    }
    let mut writer = Writer::new(programs, boundary, out);
    let node = &program[program.root()];
    let begun = match &value {
        Value::Void => Err(internal("there is no value to write").into()),
        Value::Null => writer
            .leaf(cx.descs(), node, Item::Null)
            .map_err(Stop::from),
        Value::Scalar(s) => writer
            .leaf(cx.descs(), node, Item::Scalar(*s))
            .map_err(Stop::from),
        Value::Obj(o) => match writer.leaf(cx.descs(), node, Item::Obj(o.val())) {
            Ok(false) => writer.enter(cx, program, node, o.clone()).map(|()| true),
            written => written.map_err(Stop::from),
        },
    };
    match begun {
        Ok(_) => writer.go(cx),
        Err(stop) => writer.stopped(stop),
    }
}

/// Appends the problem document (§13.6) of `error`, a value of any declared
/// error type, to `out`: by the program that `programs` has for that type.
/// `instance` is the text of the member of that name, which a response has.
///
/// It goes as [`write()`] does.
pub fn write_error<'r>(
    cx: &mut NativeCx<'_, 'r>,
    programs: &Rc<dyn Programs<'r> + 'r>,
    error: Owned<'r>,
    instance: Option<&str>,
    out: Output,
) -> WriteStep<'r> {
    let mut writer = Writer::new(programs, Boundary::Response, out);
    match writer.any_error(cx, error, instance) {
        Ok(()) => writer.go(cx),
        Err(fault) => failed(fault),
    }
}

fn failed<'r>(fault: Fault) -> WriteStep<'r> {
    WriteStep::Failed(Failure::Fault(fault))
}

/// The value is none of the program.
fn unfit() -> Fault {
    internal("a value is not of its type")
}

fn encoding(message: &'static str) -> Fault {
    Fault::new(FaultKind::Encoding, message)
}

/// Why writing stops before its end.
enum Stop<'r> {
    Failed(Failure<'r>),
    Waiting(PendingWrite<'r>),
}

impl From<Fault> for Stop<'_> {
    fn from(fault: Fault) -> Self {
        Stop::Failed(Failure::Fault(fault))
    }
}

/// An array or an object that is being written.
struct Frame<'r> {
    /// The program that its nodes are of: an error can bring its own.
    program: &'r Program,
    value: Owned<'r>,
    of: Of<'r>,
    /// Whether nothing stands in it yet.
    first: bool,
}

enum Of<'r> {
    Fields(OfFields<'r>),
    List {
        elem: &'r Node,
        next: usize,
    },
    Map {
        key: &'r Node,
        value: &'r Node,
        at: MapCursor,
    },
}

/// A record, a case or an error.
struct OfFields<'r> {
    fields: &'r Fields,
    /// The next field.
    next: usize,
    /// Whether the descriptor of the value numbers its fields as the program
    /// does.
    as_declared: bool,
    /// Whether it is an error: `message` was written, and what has no value is
    /// left out.
    error: bool,
}

/// A part of a value that has parts itself, or that another module writes.
type Inner<'r> = (&'r Node, Owned<'r>);

impl<'r> OfFields<'r> {
    /// Where field `i` stands in the object.
    #[inline]
    fn slot(&self, descs: &DescTable, i: usize, desc: &TypeDesc) -> Result<usize, Fault> {
        let slot = self.fields.list[i].slot as usize;
        if self.as_declared {
            return Ok(slot);
        }
        let name = &descs[self.fields.desc].field_decls()[slot].name;
        desc.field_index(name).ok_or_else(unfit)
    }

    /// Writes the fields up to one with parts, or to the end.
    fn up_to_parts(
        &mut self,
        to: &mut To<'_, 'r>,
        program: &'r Program,
        first: &mut bool,
        value: &Owned<'r>,
    ) -> Result<Option<Inner<'r>>, Fault> {
        let v = value.val();
        let fields: &'r Fields = self.fields;
        while let Some(field) = fields.list.get(self.next) {
            let slot = self.slot(to.descs, self.next, v.desc())?;
            self.next += 1;
            let item = v.field(slot).ok_or_else(unfit)?;
            let left_out = match (&item, self.error) {
                (Item::Null, true) => true,
                (_, true) => *field.name == *MESSAGE,
                (Item::Null, false) => {
                    field.presence == Presence::Optional && v.field_present(slot) == Some(false)
                }
                (_, false) => false,
            };
            if left_out {
                continue;
            }
            put_name(to.out, first, &field.name);
            let node = &program[field.node];
            if !to.leaf(node, item)? {
                return Ok(Some((node, value.own_field(slot).ok_or_else(unfit)?)));
            }
        }
        to.out.push(b'}');
        Ok(None)
    }
}

/// Writes the elements of a list up to one with parts, or to the end.
fn elements<'r>(
    to: &mut To<'_, 'r>,
    elem: &'r Node,
    next: &mut usize,
    first: &mut bool,
    value: &Owned<'r>,
) -> Result<Option<Inner<'r>>, Fault> {
    while let Some(item) = value.val().list_get(*next) {
        *next += 1;
        if !std::mem::take(first) {
            to.out.push(b',');
        }
        if !to.leaf(elem, item)? {
            let value = value.own_elem(*next - 1);
            return Ok(Some((elem, value.ok_or_else(unfit)?)));
        }
    }
    to.out.push(b']');
    Ok(None)
}

/// Writes the entries of a map up to one whose value has parts, or to the end.
fn entries<'r>(
    to: &mut To<'_, 'r>,
    key: &Node,
    node: &'r Node,
    at: &mut MapCursor,
    first: &mut bool,
    value: &Owned<'r>,
) -> Result<Option<Inner<'r>>, Fault> {
    let map = MapRef::of(value.val()).map_err(|e| e.fault())?;
    let mut entry = *at;
    while let Some((k, item)) = map.entry(at) {
        if !std::mem::take(first) {
            to.out.push(b',');
        }
        to.text_form(key, k)?;
        to.out.push(b':');
        if !to.leaf(node, item)? {
            let owned = map_entry_owned(value, &mut entry);
            let Some((_, Value::Obj(value))) = owned else {
                return Err(unfit());
            };
            return Ok(Some((node, value)));
        }
        entry = *at;
    }
    to.out.push(b'}');
    Ok(None)
}

/// What is written so far, and what of it is still open.
struct Writer<'r> {
    programs: Rc<dyn Programs<'r> + 'r>,
    boundary: Boundary,
    out: Vec<u8>,
    /// How much of it there was when a hook got it last.
    before: usize,
    /// For text forms, one after the other.
    text: TextBuilder,
    /// The innermost array or object, and those around it.
    frame: Option<Frame<'r>>,
    around: Vec<Frame<'r>>,
}

impl<'r> Writer<'r> {
    fn new(programs: &Rc<dyn Programs<'r> + 'r>, boundary: Boundary, out: Output) -> Writer<'r> {
        Writer {
            programs: programs.clone(),
            boundary,
            out: out.into_bytes(),
            before: 0,
            text: TextBuilder::new(),
            frame: None,
            around: Vec::new(),
        }
    }

    /// Writes what is left.
    fn go(mut self, cx: &mut NativeCx<'_, 'r>) -> WriteStep<'r> {
        match self.walk(cx) {
            Ok(()) => WriteStep::Done(Output::from(self.out)),
            Err(stop) => self.stopped(stop),
        }
    }

    fn stopped(self, stop: Stop<'r>) -> WriteStep<'r> {
        match stop {
            Stop::Failed(failure) => WriteStep::Failed(failure),
            Stop::Waiting(pending) => self.wait(pending),
        }
    }

    /// The rest of the writing, once `pending` is over.
    fn wait(mut self, pending: PendingWrite<'r>) -> WriteStep<'r> {
        WriteStep::wait(async move {
            let next = pending.wait().await;
            WriteNext::new(move |cx| match cx.go_on(next) {
                WriteStep::Done(out) => match self.hooked(out) {
                    Ok(()) => self.go(cx),
                    Err(fault) => failed(fault),
                },
                WriteStep::NoForm(_) => failed(no_form()),
                WriteStep::Failed(failure) => WriteStep::Failed(failure),
                WriteStep::Waiting(pending) => self.wait(pending),
            })
        })
    }

    /// Writes all that is left, into and out of whatever lies in it.
    fn walk(&mut self, cx: &mut NativeCx<'_, 'r>) -> Result<(), Stop<'r>> {
        let descs = cx.descs();
        while let Some(frame) = &mut self.frame {
            let program = frame.program;
            let to = &mut To {
                out: &mut self.out,
                text: &mut self.text,
                boundary: self.boundary,
                descs,
            };
            let (first, value) = (&mut frame.first, &frame.value);
            let inner = match &mut frame.of {
                Of::Fields(of) => of.up_to_parts(to, program, first, value)?,
                Of::List { elem, next } => elements(to, elem, next, first, value)?,
                Of::Map { key, value: of, at } => entries(to, key, of, at, first, value)?,
            };
            match inner {
                Some((node, value)) => self.enter(cx, program, node, value)?,
                None => self.frame = self.around.pop(),
            }
        }
        Ok(())
    }

    /// Writes a value that has no parts, as [`To::leaf`] does.
    fn leaf(&mut self, descs: &DescTable, node: &Node, item: Item<'_>) -> Result<bool, Fault> {
        let mut to = To {
            out: &mut self.out,
            text: &mut self.text,
            boundary: self.boundary,
            descs,
        };
        to.leaf(node, item)
    }

    fn begin(&mut self, frame: Frame<'r>) {
        self.around.extend(self.frame.replace(frame));
    }

    /// Goes into a value with parts, or has the module write it that owns its
    /// type.
    fn enter(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        program: &'r Program,
        node: &'r Node,
        value: Owned<'r>,
    ) -> Result<(), Stop<'r>> {
        let descs = cx.descs();
        let desc = value.val().desc();
        if !descs.accepts(node.desc, desc) {
            return Err(unfit().into());
        }
        let mut first = true;
        let of = match &node.shape {
            &Shape::List(elem) => {
                self.out.push(b'[');
                let elem = &program[elem];
                Of::List { elem, next: 0 }
            }
            &Shape::Map { key, value } => {
                self.out.push(b'{');
                let key = &program[key];
                if !is_key(descs, key) {
                    let name = descs[key.desc].name();
                    let message = format!("`{name}` is no key of an object of JSON");
                    return Err(internal(message).into());
                }
                Of::Map {
                    key,
                    value: &program[value],
                    at: MapCursor::START,
                }
            }
            &Shape::Record(fields) => {
                self.out.push(b'{');
                let fields = &program[fields];
                Of::Fields(OfFields {
                    fields,
                    next: 0,
                    as_declared: desc.id() == fields.desc,
                    error: false,
                })
            }
            Shape::Enum(cases) => {
                let Kind::Case { index, .. } = desc.kind() else {
                    return Err(unfit().into());
                };
                let (name, fields) = cases.get(*index as usize).ok_or_else(unfit)?;
                let fields = &program[*fields];
                self.out.push(b'{');
                put_name(&mut self.out, &mut first, TAG);
                put_text(&mut self.out, name);
                Of::Fields(OfFields {
                    fields,
                    next: 0,
                    as_declared: desc.id() == fields.desc,
                    error: false,
                })
            }
            Shape::Error { .. } => return Ok(self.error(descs, program, node, value, None)?),
            Shape::Other if node.desc == DescId::ERROR => {
                return Ok(self.any_error(cx, value, None)?);
            }
            Shape::Other if node.desc != DescId::BYTES => return self.hook(cx, value),
            _ => {
                let name = descs[node.desc].name();
                return Err(internal(format!("`{name}` is not written as JSON")).into());
            }
        };
        self.begin(Frame {
            program,
            value,
            of,
            first,
        });
        Ok(())
    }

    /// Has the owner of its type write a value.
    fn hook(&mut self, cx: &mut NativeCx<'_, 'r>, value: Owned<'r>) -> Result<(), Stop<'r>> {
        let format = match self.boundary.format() {
            Form::Column => Format::Column,
            _ => Format::Json,
        };
        self.before = self.out.len();
        let out = Output::from(std::mem::take(&mut self.out));
        match cx.write_owned(value, format, out) {
            WriteStep::Done(out) => Ok(self.hooked(out)?),
            WriteStep::NoForm(_) => Err(no_form().into()),
            WriteStep::Failed(failure) => Err(Stop::Failed(failure)),
            WriteStep::Waiting(pending) => Err(Stop::Waiting(pending)),
        }
    }

    /// Takes the output back from a hook that is done with it. Nothing at all
    /// is no JSON, and would leave a member without a value.
    fn hooked(&mut self, out: Output) -> Result<(), Fault> {
        self.out = out.into_bytes();
        match self.out.len() > self.before {
            true => Ok(()),
            false => Err(internal("a value was written as nothing")),
        }
    }

    /// Begins with an error of a type that only the value knows.
    fn any_error(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        value: Owned<'r>,
        instance: Option<&str>,
    ) -> Result<(), Fault> {
        let descs = cx.descs();
        // The value's own reference lives only as long as this count of it.
        let desc = descs.get(value.val().desc().id()).ok_or_else(unfit)?;
        let program = self.programs.program(desc, Direction::Encode);
        let program = program.ok_or_else(|| {
            internal(format!(
                "the image does not say how `{}` is written",
                desc.name()
            ))
        })?;
        let node = &program[program.root()];
        self.error(descs, program, node, value, instance)
    }

    /// Begins with an error: all of its problem document up to the declared
    /// fields.
    fn error(
        &mut self,
        descs: &DescTable,
        program: &'r Program,
        node: &'r Node,
        value: Owned<'r>,
        instance: Option<&str>,
    ) -> Result<(), Fault> {
        let desc = value.val().desc();
        let Shape::Error {
            name,
            status,
            fields,
        } = &node.shape
        else {
            return Err(internal(format!("`{}` is not an error", desc.name())));
        };
        if !descs.accepts(node.desc, desc) {
            return Err(unfit());
        }
        let fields = &program[*fields];
        let of = OfFields {
            fields,
            next: 0,
            as_declared: desc.id() == fields.desc,
            error: true,
        };
        let mut first = true;
        let out = &mut self.out;
        out.push(b'{');
        put_name(out, &mut first, "type");
        let snake: String = form::snake_case(name).collect();
        put_text(out, &format!("urn:ryo:error:{snake}"));
        put_name(out, &mut first, "title");
        put_text(out, &snake.replace('_', " "));
        put_name(out, &mut first, "status");
        put_int(out, i64::from(*status));
        if let Some(i) = fields.find(MESSAGE) {
            let slot = of.slot(descs, i, desc)?;
            let message = match value.val().field(slot).ok_or_else(unfit)? {
                Item::Null => "",
                Item::Obj(text) => text.str().ok_or_else(unfit)?,
                Item::Scalar(_) => return Err(unfit()),
            };
            if !message.is_empty() {
                put_name(out, &mut first, "detail");
                put_text(out, message);
            }
        }
        if let Some(instance) = instance {
            put_name(out, &mut first, "instance");
            put_text(out, instance);
        }
        self.begin(Frame {
            program,
            value,
            of: Of::Fields(of),
            first,
        });
        Ok(())
    }
}

/// The field of an error that `detail` has.
const MESSAGE: &str = "message";

fn no_form() -> Fault {
    internal("a type has no JSON, or nobody writes it")
}

/// Whether a type can be a key (§24.3).
fn is_key(descs: &DescTable, node: &Node) -> bool {
    match descs[node.desc].kind() {
        Kind::Str | Kind::Int | Kind::Date | Kind::PlainEnum { .. } => true,
        Kind::Id { key, .. } => matches!(
            key,
            IdKey::Generated | IdKey::Declared(DescId::STR | DescId::INT)
        ),
        _ => false,
    }
}

/// Writes the name of the next member, with what stands before and after it.
#[inline]
fn put_name(out: &mut Vec<u8>, first: &mut bool, name: &str) {
    if !std::mem::take(first) {
        out.push(b',');
    }
    put_text(out, name);
    out.push(b':');
}

#[inline]
fn put_int(out: &mut Vec<u8>, n: i64) {
    out.extend_from_slice(n.format_into(&mut NumBuffer::new()).as_bytes());
}

/// Where a leaf goes, and what writing one takes.
struct To<'o, 'r> {
    out: &'o mut Vec<u8>,
    text: &'o mut TextBuilder,
    boundary: Boundary,
    descs: &'r DescTable,
}

impl To<'_, '_> {
    /// Writes the text form of a value as a string.
    fn text_form(&mut self, node: &Node, item: Item<'_>) -> Result<(), Fault> {
        self.text.clear();
        if !form::write(&self.descs[node.desc], item, None, self.text) {
            return Err(unfit());
        }
        put_text(self.out, self.text.finish()?);
        Ok(())
    }

    /// Writes a value that has no parts. `false` if it has some, or if another
    /// module writes it: then nothing was written.
    #[inline]
    fn leaf(&mut self, node: &Node, item: Item<'_>) -> Result<bool, Fault> {
        match item {
            Item::Null => self.out.extend_from_slice(b"null"),
            Item::Scalar(s) => self.scalar(node, s)?,
            Item::Obj(v) => return self.object(node, v),
        }
        Ok(true)
    }

    #[inline]
    fn object(&mut self, node: &Node, v: Val<'_>) -> Result<bool, Fault> {
        match node.desc {
            DescId::STR => put_text(self.out, v.str().ok_or_else(unfit)?),
            DescId::JSON => self.out.extend_from_slice(Json::of(v)?.bytes()),
            DescId::BYTES => {
                let bytes = v.bytes().filter(|_| v.desc().id() == DescId::BYTES);
                let text = base64(bytes.ok_or_else(unfit)?, false)?;
                put_text(self.out, &text);
            }
            DescId::SECRET => match self.boundary {
                Boundary::Row => put_text(self.out, v.reveal().ok_or_else(unfit)?),
                _ => return Err(internal("a `secret` is written nowhere but in its row")),
            },
            _ => match node.shape {
                Shape::Id(_) => self.text_form(node, Item::Obj(v))?,
                Shape::Location(_) => {
                    let own = self.descs.accepts(node.desc, v.desc()).then_some(v);
                    let text = own.and_then(location::text_of);
                    put_text(self.out, text.ok_or_else(unfit)?);
                }
                _ => return Ok(false),
            },
        }
        Ok(true)
    }

    fn scalar(&mut self, node: &Node, s: Scalar) -> Result<(), Fault> {
        let out = &mut *self.out;
        match (s, node.desc) {
            (Scalar::Bool(b), DescId::BOOL) => {
                out.extend_from_slice(if b { b"true" } else { b"false" });
            }
            (Scalar::Int(n), DescId::INT) => {
                if n.unsigned_abs() > MAX_INT {
                    return Err(encoding("an `int` is beyond what JSON can carry"));
                }
                put_int(out, n);
            }
            (Scalar::Float(x), DescId::FLOAT) => {
                if !x.is_finite() {
                    return Err(encoding("a `float` that is not finite has no JSON"));
                }
                out.extend_from_slice(FloatText::new(x).as_str().as_bytes());
            }
            // In the text of the next four stands nothing to escape.
            (Scalar::Decimal(d), DescId::DECIMAL) => {
                out.push(b'"');
                put_decimal(out, d, node.scale());
                out.push(b'"');
            }
            (Scalar::Date(d), DescId::DATE) => quoted(out, |to| d.write_text(to)),
            (Scalar::Time(t), DescId::TIME) => quoted(out, |to| t.write_text(to)),
            (Scalar::Duration(d), DescId::DURATION) => quoted(out, |to| d.write_text(to)),
            _ => match node.shape {
                Shape::Text | Shape::Id(_) => self.text_form(node, Item::Scalar(s))?,
                _ => return Err(unfit()),
            },
        }
        Ok(())
    }
}

/// Puts quotes around what `write` writes.
#[inline]
fn quoted(out: &mut Vec<u8>, write: impl FnOnce(&mut Append<'_>) -> fmt::Result) {
    out.push(b'"');
    // Only what is written to can fail, and this takes everything.
    let _ = write(&mut Append(out));
    out.push(b'"');
}

/// Writes a `decimal`, with as many digits after the point as its scale has.
fn put_decimal(out: &mut Vec<u8>, d: Decimal, scale: Option<u8>) {
    let mut buffer = [0; Decimal::TEXT_MAX];
    let text = d.write_text(&mut buffer);
    let Some(scale) = scale.map(usize::from) else {
        out.extend_from_slice(text.as_bytes());
        return;
    };
    let digits = text.bytes().rev().position(|b| b == b'.');
    if digits.unwrap_or(0) > scale {
        // It has more than its type lets it have, and is rounded.
        let _ = write!(Append(out), "{}", d.fixed(scale as u32));
        return;
    }
    out.extend_from_slice(text.as_bytes());
    if digits.is_none() && scale > 0 {
        out.push(b'.');
    }
    out.resize(out.len() + scale - digits.unwrap_or(0), b'0');
}

/// Lets a [`fmt::Display`] append to the output.
struct Append<'o>(&'o mut Vec<u8>);

impl fmt::Write for Append<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}
