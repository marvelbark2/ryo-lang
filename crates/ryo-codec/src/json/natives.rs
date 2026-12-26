//! The functions of `json` values (§26.7), and their records.
//!
//! Three of them ask the image for its programs, by the service
//! [`ImagePrograms`] of the turn: [`Decode`] and [`ToJson`] for that of their
//! type argument, and [`ParseJson`] for the type of what it throws. The others
//! need nothing but the value.
//!
//! *Interim:* a text that [`ParseJson`] or [`Decode`] cannot read at all is an
//! `Invalid` with one error, whose code is `type` and whose field is empty.
//! [`AsInt`] and [`AsDecimal`] give what a field of the type would take.

use std::rc::Rc;

use ryo_plan::codec::Boundary;
use ryo_rt::abi::{
    Args, Completion, Failure, Fault, Native, NativeCx, NativeFn, NativeSig, NewObj, OpaqueType,
    Output, Owned, Param, ResultShape, Results, Status, TypeArg, Value, WriteError, WriteStep,
};
use ryo_rt::coll::map_from_entries;
use ryo_rt::desc::{Direction, Ret, TyRef, TypeDesc};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::text::value::new_str;

use super::canon::{Refusal, canonical};
use super::number;
use super::scan::{Scanner, Text, Token};
use super::value::{self, Json};
use super::{
    ImagePrograms, NotJson, Programs, Refused, internal, invalid, read, read_value, write,
};
use crate::text::{Code, Detail, Findings, Position, Problem, Problems, Step};

/// The records of the natives, by the symbols that the signatures of the
/// standard library give them.
pub static FUNCTIONS: &[NativeFn] = &[
    NativeFn::new::<ParseJson>("std_json_parse_json"),
    NativeFn::new::<ToJson>("std_json_to_json"),
    NativeFn::new::<Decode>("std_json_decode"),
    NativeFn::new::<JsonText>("std_json_text"),
    NativeFn::new::<Get>("std_json_get"),
    NativeFn::new::<At>("std_json_at"),
    NativeFn::new::<AsStr>("std_json_as_str"),
    NativeFn::new::<AsInt>("std_json_as_int"),
    NativeFn::new::<AsDecimal>("std_json_as_decimal"),
    NativeFn::new::<AsBool>("std_json_as_bool"),
    NativeFn::new::<AsList>("std_json_as_list"),
    NativeFn::new::<AsMap>("std_json_as_map"),
];

/// There is none: `json` is a type of the language, whose functions are
/// [`JSON_HOOKS`](super::JSON_HOOKS).
pub static TYPES: &[OpaqueType] = &[];

/// The type that is written, or read.
const T: TypeArg = TypeArg::new(0);

const REF: Param = Param::new(Slot::REF);

const NULLABLE: ResultShape = ResultShape::Value(Slot::NULLABLE_REF);

const fn nullable(kind: ScalarKind) -> ResultShape {
    ResultShape::Value(Slot {
        nullable: true,
        ..Slot::scalar(kind)
    })
}

/// How a native ends that gives no value.
enum Stop<'r> {
    Fault(Fault),
    /// It throws an `Invalid` of these.
    Invalid(Problems<'r>),
}

impl From<Fault> for Stop<'_> {
    fn from(fault: Fault) -> Self {
        Stop::Fault(fault)
    }
}

impl From<Refused> for Stop<'_> {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Fault(fault) => Stop::Fault(fault),
            Refused::NotJson(reason) => {
                let mut problems = Problems::new();
                let detail = Detail::Made(reason.to_string().into());
                problems.add(Problem::new(Position::whole(0), Code::Type).with(detail));
                Stop::Invalid(problems)
            }
        }
    }
}

/// Ends a native with what `made` gives.
fn put<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    made: Result<Value<'r>, Stop<'r>>,
) -> Status {
    let no_fit = |e: WriteError| internal(format!("a result does not fit its type: {e}"));
    let failure = match made {
        Ok(value) => match out.put_value(value).map_err(no_fit) {
            Ok(()) => return Status::Done,
            Err(fault) => Failure::Fault(fault),
        },
        Err(Stop::Fault(fault)) => Failure::Fault(fault),
        Err(Stop::Invalid(mut problems)) => {
            let thrown = lent(cx).and_then(|image| invalid(cx, &*image, &mut problems));
            thrown.map_or_else(Failure::Fault, Failure::Error)
        }
    };
    cx.fail(failure)
}

/// A result that may be `null`.
fn some_or_null(v: Option<Owned<'_>>) -> Value<'_> {
    v.map_or(Value::Null, Value::Obj)
}

/// The programs of the image.
fn lent<'r>(cx: &mut NativeCx<'_, 'r>) -> Result<Rc<dyn Programs<'r> + 'r>, Fault> {
    let service = cx.service::<ImagePrograms>().cloned();
    let service = service.ok_or_else(|| internal("the turn has no codec programs"))?;
    service.0.lend(cx)
}

/// The type argument, with its descriptor.
fn argument<'r>(cx: &NativeCx<'_, 'r>) -> Result<(TyRef, &'r TypeDesc), Fault> {
    let ty = match cx.type_args() {
        [Ret::Value(ty), ..] => *ty,
        _ => return Err(internal("a function for JSON is called without its type")),
    };
    let desc = cx.descs().get(ty.desc);
    Ok((
        ty,
        desc.ok_or_else(|| internal("a type has no descriptor"))?,
    ))
}

fn no_program(desc: &TypeDesc) -> Fault {
    internal(format!(
        "the image has no codec program for `{}`",
        desc.name()
    ))
}

/// The `str` that argument `i` is.
fn text<'x>(args: &Args<'x, '_>, i: usize) -> Result<&'x str, Fault> {
    let text = args.val(i).and_then(|v| v.str());
    text.ok_or_else(|| internal("an argument is no `str`"))
}

/// The `json` that a function is called on.
fn json<'x>(args: &Args<'x, '_>) -> Result<Json<'x>, Fault> {
    let v = args.val(0);
    Json::of(v.ok_or_else(|| internal("an argument is no `json`"))?)
}

/// What a `json` is, if it has no parts.
fn scalar<'x>(json: Json<'x>) -> Result<Option<Token<'x>>, Fault> {
    if json.is_array() || json.is_object() {
        return Ok(None);
    }
    let token = Scanner::unlimited(json.text()?).value();
    token.map(Some).map_err(|e| internal(e.to_string()))
}

/// `parse_json(text)`.
#[derive(Debug)]
pub struct ParseJson;

impl Native for ParseJson {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let read = text(args, 0).map_err(Stop::from).and_then(|text| {
            let mut findings = Findings::new();
            let read = read_value(cx, 0, text.as_bytes(), &mut findings)?;
            read.map(Value::Obj).ok_or(Stop::Invalid(findings.problems))
        });
        put(cx, out, read)
    }
}

/// `x.to_json()`. It waits if something in `x` is written by a hook that does.
#[derive(Debug)]
pub struct ToJson;

impl Native for ToJson {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::of(T)], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let value = args.value(0);
        if let Value::Null = value {
            let null = value::null(cx).map(Value::Obj).map_err(Stop::from);
            return put(cx, out, null);
        }
        let ready = argument(cx).and_then(|(_, desc)| {
            let image = lent(cx)?;
            let program = image.program(desc, Direction::Encode);
            Ok((program.ok_or_else(|| no_program(desc))?, image))
        });
        let (program, image) = match ready {
            Ok(ready) => ready,
            Err(fault) => return cx.fail(Failure::Fault(fault)),
        };
        let step = write(
            cx,
            &image,
            program,
            Boundary::Response,
            value,
            Output::new(),
        );
        written(cx, out, step)
    }
}

/// Goes on with what a [`ToJson`] has written.
fn written<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    step: WriteStep<'r>,
) -> Status {
    match step {
        WriteStep::Done(json) => {
            let made = again(cx, json.as_bytes());
            put(cx, out, made.map(Value::Obj).map_err(Stop::from))
        }
        WriteStep::NoForm(_) => {
            let fault = internal("a value was written by nobody");
            cx.fail(Failure::Fault(fault))
        }
        WriteStep::Failed(failure) => cx.fail(failure),
        WriteStep::Waiting(pending) => cx.wait(Box::pin(async move {
            let next = pending.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let step = cx.go_on(next);
                written(cx, out, step)
            }))
        })),
    }
}

/// A `json` of what this program wrote, however deep it is.
fn again<'r>(cx: &mut NativeCx<'_, 'r>, json: &[u8]) -> Result<Owned<'r>, Fault> {
    let wrong = |_| internal("a hook has written what is no JSON");
    let text = std::str::from_utf8(json).map_err(|_| wrong(NotJson::Malformed))?;
    let mut scan = Scanner::unlimited(text);
    let token = scan.value().map_err(wrong)?;
    let read = canonical(&mut scan, token, text.len()).map_err(|e| match e {
        Refusal::NotJson(reason) => wrong(reason),
        Refusal::Repeated => internal("an object was written with two members of one name"),
        Refusal::TooLong => value::too_long(),
    })?;
    scan.end().map_err(wrong)?;
    value::new(cx, &read)
}

/// `j.decode(T)`. It waits if a default or an invariant of `T` does.
#[derive(Debug)]
pub struct Decode;

impl Native for Decode {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], ResultShape::Arg(T));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        match Decode::begin(cx, args) {
            Ok(Some((step, image))) => finished(cx, out, step, image),
            Ok(None) => put(cx, out, Ok(Value::Null)),
            Err(stop) => put(cx, out, Err(stop)),
        }
    }
}

type Begun<'r> = (Step<'r>, Rc<dyn Programs<'r> + 'r>);

impl Decode {
    /// Reads all, and begins to make the value. `None` for a `null`.
    fn begin<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
    ) -> Result<Option<Begun<'r>>, Stop<'r>> {
        let json = json(args)?.bytes();
        let (ty, desc) = argument(cx)?;
        if ty.nullable && json == b"null" {
            return Ok(None);
        }
        let image = lent(cx)?;
        let program = image.program(desc, Direction::Decode);
        let program = program.ok_or_else(|| no_program(desc))?;
        let mut findings = Findings::new();
        let draft = read(cx, program, Boundary::Client, 0, json, &mut findings)?;
        let step = draft.finish(cx, &*image, findings.problems);
        Ok(Some((step, image)))
    }
}

/// Goes on with the value that a [`Decode`] makes.
fn finished<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    step: Step<'r>,
    image: Rc<dyn Programs<'r> + 'r>,
) -> Status {
    match step {
        Step::Done(done) => {
            let made = done.value.ok_or(Stop::Invalid(done.problems));
            put(cx, out, made)
        }
        Step::Failed(failure) => cx.fail(failure),
        Step::Waiting(pending) => cx.wait(Box::pin(async move {
            let next = pending.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let step = next.go_on(cx, &*image);
                finished(cx, out, step, image)
            }))
        })),
    }
}

/// `j.text()`.
#[derive(Debug)]
pub struct JsonText;

impl Native for JsonText {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let text = json(args).and_then(|json| new_str(cx, json.text()?));
        put(cx, out, text.map(Value::Obj).map_err(Stop::from))
    }
}

/// `j.get(key)`. JSON's null is a member like any other.
#[derive(Debug)]
pub struct Get;

impl Native for Get {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF, REF], NULLABLE);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let found = json(args).and_then(|json| {
            let found = json.get(text(args, 1)?);
            found.map(|part| value::part(cx, part)).transpose()
        });
        put(cx, out, found.map(some_or_null).map_err(Stop::from))
    }
}

/// `j.at(index)`.
#[derive(Debug)]
pub struct At;

impl Native for At {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[REF, Param::new(Slot::scalar(ScalarKind::Int))], NULLABLE);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let found = json(args).and_then(|json| {
            let i = usize::try_from(args.int(1)).ok();
            let found = i.and_then(|i| json.element(i));
            found.map(|part| value::part(cx, part)).transpose()
        });
        put(cx, out, found.map(some_or_null).map_err(Stop::from))
    }
}

/// `j.as_str()`.
#[derive(Debug)]
pub struct AsStr;

impl Native for AsStr {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], NULLABLE);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let text = json(args).and_then(scalar).and_then(|token| match token {
            Some(Token::Text(text)) => new_str(cx, &text.read()).map(Some),
            _ => Ok(None),
        });
        put(cx, out, text.map(some_or_null).map_err(Stop::from))
    }
}

/// Ends a native that gives a scalar or `null`.
fn put_scalar<'r>(
    cx: &mut NativeCx<'_, 'r>,
    args: &Args<'_, 'r>,
    out: &mut Results<'_, 'r>,
    read: impl FnOnce(Token<'_>) -> Option<Scalar>,
) -> Status {
    let read = json(args)
        .and_then(scalar)
        .map(|token| token.and_then(read).map_or(Value::Null, Value::Scalar));
    put(cx, out, read.map_err(Stop::from))
}

/// `j.as_int()`.
#[derive(Debug)]
pub struct AsInt;

impl Native for AsInt {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], nullable(ScalarKind::Int));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        put_scalar(cx, args, out, |token| match token {
            Token::Number(n) => n.int().ok().map(Scalar::Int),
            _ => None,
        })
    }
}

/// `j.as_decimal()`.
#[derive(Debug)]
pub struct AsDecimal;

impl Native for AsDecimal {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], nullable(ScalarKind::Decimal));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        put_scalar(cx, args, out, |token| {
            let read = match token {
                Token::Number(n) => n.decimal(),
                Token::Text(text) => number::decimal(&text.read()),
                _ => return None,
            };
            read.ok().map(|read| Scalar::Decimal(read.value))
        })
    }
}

/// `j.as_bool()`.
#[derive(Debug)]
pub struct AsBool;

impl Native for AsBool {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], nullable(ScalarKind::Bool));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        put_scalar(cx, args, out, |token| match token {
            Token::Bool(b) => Some(Scalar::Bool(b)),
            _ => None,
        })
    }
}

/// The type of a result that is a list or a map.
fn result<'r>(cx: &NativeCx<'_, 'r>) -> Result<&'r TypeDesc, Fault> {
    let desc = cx.result_type();
    desc.ok_or_else(|| internal("a `json` is taken apart without the type for its parts"))
}

fn damaged() -> Fault {
    internal("a `json` has fewer parts than it should")
}

/// `j.as_list()`.
#[derive(Debug)]
pub struct AsList;

impl AsList {
    fn list<'r>(cx: &mut NativeCx<'_, 'r>, json: Json<'_>) -> Result<Option<Owned<'r>>, Fault> {
        if !json.is_array() {
            return Ok(None);
        }
        let refused = |e: WriteError| match e {
            WriteError::TooLong => value::too_long(),
            e => internal(e.to_string()),
        };
        let desc = result(cx)?;
        let mut list = NewObj::list(cx, desc, json.len()).map_err(refused)?;
        for i in 0..json.len() {
            let part = value::part(cx, json.element(i).ok_or_else(damaged)?)?;
            list.push(part).map_err(refused)?;
        }
        list.finish().map(Some).map_err(refused)
    }
}

impl Native for AsList {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], NULLABLE);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let list = json(args).and_then(|json| AsList::list(cx, json));
        put(cx, out, list.map(some_or_null).map_err(Stop::from))
    }
}

/// `j.as_map()`.
#[derive(Debug)]
pub struct AsMap;

impl AsMap {
    fn map<'r>(cx: &mut NativeCx<'_, 'r>, json: Json<'_>) -> Result<Option<Owned<'r>>, Fault> {
        if !json.is_object() {
            return Ok(None);
        }
        let mut entries = Vec::with_capacity(json.len());
        for i in 0..json.len() {
            let (name, part) = json.member(i).ok_or_else(damaged)?;
            let name = std::str::from_utf8(name).map_err(|_| damaged())?;
            let name = new_str(cx, &Text::new(name, name.contains('\\')).read())?;
            entries.push((Value::Obj(name), Value::Obj(value::part(cx, part)?)));
        }
        let desc = result(cx)?;
        let map = map_from_entries(cx, desc, entries);
        map.map(Some).map_err(|e| e.fault())
    }
}

impl Native for AsMap {
    const SIG: NativeSig<'static> = NativeSig::new(&[REF], NULLABLE);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let map = json(args).and_then(|json| AsMap::map(cx, json));
        put(cx, out, map.map(some_or_null).map_err(Stop::from))
    }
}
