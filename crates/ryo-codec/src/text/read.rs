//! One value read from one text (§24.2) by a codec program: a segment of a
//! path, the key of a row, a variable of the environment.
//!
//! The text is taken strictly, as [`ryo_rt::text::form`] does: no blanks are
//! removed, and an empty text is no missing value. Then the value is checked
//! ([`super::check`]). The form decoder reads each of its values by the same
//! function, after the more that §15.4 allows there.
//!
//! What is wrong, and every `id`, goes to a [`Findings`], which one request
//! has for all of its inputs. The caller makes of it what fits: a segment
//! that has a problem is `NotFound` (§12.2(10)), a query joins its problems
//! with those of the body, and the start of a program lists all of them.
//!
//! # Ids
//!
//! Nothing is looked up here. An `id` is read as the key it is, and is listed
//! with its table and its place in the inputs, so that whoever has the
//! database can ask for all rows of a table at once, and add
//! [`Code::NotFound`] at the place of each that is not there. That comes only
//! after everything was read and nothing was wrong (§12.5(7)): beside another
//! problem no row is asked for.
//!
//! # Alternatives rejected
//!
//! - **An object first, and the checks then**: see [`super::check`].
//! - **A result that is a value or problems**: the problems of all inputs are
//!   told in one list, and an input that is sound has a value beside it, which
//!   the page of a rejected form may show ([`super::Draft::finish`]).

use ryo_plan::codec::Boundary;
use ryo_plan::id::TableId;
use ryo_rt::abi::{Fault, FaultKind, NativeCx, Owned, StrBuilder, Value, WriteError};
use ryo_rt::desc::{Kind, TypeDesc};
use ryo_rt::layout::Scalar;
use ryo_rt::text::form::{self, Read, ReadError};
use ryo_rt::text::value;

use super::check::{Subject, check};
use super::position::Position;
use super::problems::{Code, Detail, Problem, Problems};
use super::program::{Node, Program, Shape, expected};

/// What reading the inputs of a request brings beside their values.
#[derive(Default, Debug)]
pub struct Findings<'r> {
    /// What is wrong with them.
    pub problems: Problems<'r>,
    /// Every `id` that was read from them, whatever is wrong elsewhere, in the
    /// order in which they were read: [`Findings::ids_in_order`] has that of
    /// the declaration. One that a default gives is not among them. They are
    /// to be looked up only if there is no problem (§12.5(7)).
    pub ids: Vec<ReadId<'r>>,
}

impl<'r> Findings<'r> {
    /// None yet.
    pub const fn new() -> Findings<'r> {
        Findings {
            problems: Problems::new(),
            ids: Vec::new(),
        }
    }

    /// Every `id`, in the order of the declaration, whatever the order in which
    /// the inputs, or the members of one, were read.
    pub fn ids_in_order(&mut self) -> &[ReadId<'r>] {
        // Those of one form are so already, and are only looked through.
        self.ids.sort_by(|a, b| a.position.cmp(&b.position));
        &self.ids
    }
}

/// An `id` that was read, and that nobody has looked up yet.
#[derive(Debug)]
pub struct ReadId<'r> {
    /// The table.
    pub table: TableId,
    /// The key: a [`Value::Scalar`] of a generated key or of an `int`, or a
    /// [`Value::Obj`] with a count of a `str`.
    pub key: Value<'r>,
    /// Where it stands, for a problem of the code `not_found`.
    pub position: Position<'r>,
}

/// Reads `text` as the value of `program`, at a boundary where it is one text
/// of its own. `None` if something is wrong with it, which `findings` then
/// tells at `position`.
///
/// The fault `internal` if the program reads no single text: a record, a
/// list, a type without a text form.
pub fn read<'r>(
    cx: &mut NativeCx<'_, 'r>,
    program: &'r Program,
    boundary: Boundary,
    text: &str,
    position: &Position<'r>,
    findings: &mut Findings<'r>,
) -> Result<Option<Value<'r>>, Fault> {
    let node = &program[program.root()];
    let read = leaf(cx, node, boundary, text, || position.clone(), findings)?;
    Ok(read.map(|leaf| match leaf {
        Leaf::Scalar(s) => Value::Scalar(s),
        Leaf::Object(o) => Value::Obj(o),
    }))
}

/// A value without parts.
pub(crate) enum Leaf<'r> {
    Scalar(Scalar),
    Object(Owned<'r>),
}

/// Reads `text` by `node`. `position` is asked for only if there is something
/// to say of the place.
pub(crate) fn leaf<'r>(
    cx: &mut NativeCx<'_, 'r>,
    node: &'r Node,
    boundary: Boundary,
    text: &str,
    mut position: impl FnMut() -> Position<'r>,
    findings: &mut Findings<'r>,
) -> Result<Option<Leaf<'r>>, Fault> {
    let desc = &cx.descs()[node.desc];
    let location = match &node.shape {
        Shape::Location(l) => Some(l.check(text)),
        _ => None,
    };
    let read = match (&node.shape, location) {
        (Shape::Text | Shape::Id(_), _) => form::read(desc, text),
        (_, Some(Ok(_))) => Ok(Read::Text(text)),
        (_, Some(Err(_))) => Err(ReadError::Type),
        _ => Err(ReadError::NoForm),
    };
    let code = match read {
        Ok(read) => {
            let subject = match read {
                Read::Scalar(s) => Subject::Scalar(s),
                Read::Text(t) => Subject::Text(t),
            };
            let mut holds = true;
            if boundary.runs_checks() {
                check(cx, node, subject, |(code, place, detail)| {
                    holds = false;
                    let problem = Problem::new(position(), code).of_check(place);
                    findings.problems.add(problem.with(detail));
                })?;
            }
            if !holds {
                return Ok(None);
            }
            let value = match (read, location) {
                (Read::Scalar(s), _) => Leaf::Scalar(s),
                (_, Some(Ok(checked))) => Leaf::Object(checked.make(cx, desc)?),
                (Read::Text(t), _) => Leaf::Object(object(cx, desc, t)?),
            };
            if let Shape::Id(table) = node.shape {
                findings.ids.push(ReadId {
                    table,
                    key: match &value {
                        Leaf::Scalar(s) => Value::Scalar(*s),
                        Leaf::Object(o) => Value::Obj(o.clone()),
                    },
                    position: position(),
                });
            }
            return Ok(Some(value));
        }
        Err(ReadError::Type) => Code::Type,
        Err(ReadError::Range) => Code::Range,
        Err(ReadError::NoForm) => {
            return Err(internal(format!("`{}` has no text form", desc.name())));
        }
    };
    let detail = Detail::Expected(expected(desc));
    let problem = Problem::new(position(), code).with(detail);
    findings.problems.add(problem);
    Ok(None)
}

/// The object for the text of a `str`, a `secret` or an `id` whose key is a
/// `str`, which is an object of the key.
fn object<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &'r TypeDesc,
    text: &str,
) -> Result<Owned<'r>, Fault> {
    if !matches!(desc.kind(), Kind::Secret) {
        return value::new_str(cx, text);
    }
    let refused = |e: WriteError| internal(e.to_string());
    let mut out = StrBuilder::new(cx, desc, text.len()).map_err(refused)?;
    out.push_str(cx, text).map_err(refused)?;
    Ok(out.finish(cx))
}

fn internal(message: String) -> Fault {
    Fault::new(FaultKind::Internal, message)
}
