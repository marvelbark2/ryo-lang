//! A plan of markup, made ready once and then run with its operands.
//!
//! [`Markup::new`] looks at every type and asks for every address, so a plan
//! that cannot be run is refused when the image is loaded. [`Markup::build`]
//! looks again at each value, but only at what it reads anyway: a value of
//! another type has no text here, whatever it is.

use std::convert::Infallible;
use std::fmt;

use ryo_codec::text::location::{self, Location};
use ryo_plan::common::{Place, Ty, Verb};
use ryo_plan::id::FuncId;
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use ryo_rt::abi::{Fault, Item, NativeCx, Owned, Val};
use ryo_rt::desc::{DescId, DescTable, IdKey, Kind, OpaqueClass, TyRef, TypeDesc};
use ryo_rt::layout::Scalar;
use ryo_rt::text::{TextBuilder, form};

use super::body::Html;
use super::draft::{Argument, Draft};
use super::escape::{self, Position};
use super::{internal, raw};

/// The operands of one run, by the numbers that the plan has for them.
///
/// Both functions speak of the same value: [`Operands::item`] to read it, and
/// [`Operands::own`] where the page has to keep it.
pub trait Operands<'r> {
    /// Operand `i`, or `None` if there is none.
    fn item(&self, i: u32) -> Option<Item<'_>>;

    /// A count of what operand `i` refers to: `None` for a `null`, for a scalar,
    /// and if there is no such operand.
    fn own(&self, i: u32) -> Option<Owned<'r>>;
}

/// A plan made ready: once for each image, for all its workers.
pub struct Markup {
    steps: Box<[Step]>,
    /// The bytes that a page of it has at least, and some for each hole.
    room: usize,
    /// Whether a page that begins with a constant of it is a document.
    document: bool,
    /// Where it stands in the source, for messages.
    place: Box<str>,
}

/// What is done for one piece, or for constants that meet.
enum Step {
    /// This markup.
    Constant(Box<[u8]>),
    Content {
        hole: Hole,
        escape: Escape,
    },
    Attribute {
        hole: Hole,
        kind: AttributeKind,
        /// All that stands before the value; for a flag, all there is.
        opening: Box<str>,
    },
    Deferred {
        component: FuncId,
        name: Box<str>,
        arguments: Box<[Hole]>,
        fallback: Option<u32>,
    },
}

/// An operand and its type.
#[derive(Clone, Copy)]
struct Hole {
    operand: u32,
    ty: TyRef,
    scale: Option<u8>,
}

/// The most digits after the point that a `decimal` has.
const MAX_SCALE: u8 = 18;

/// The bytes that a hole is expected to write. A page with less grows its
/// buffer while it is made.
const ROOM: usize = 24;

impl Markup {
    /// Makes `plan` ready for an image whose types are `descs`. `asset` gives the
    /// address of a file, as it is in a URL and not yet escaped.
    ///
    /// A type that its hole does not take, an operand that the signature does not
    /// have and a file without an address are the fault `internal`. Its message
    /// tells which plan it is, by file and line, and then what is wrong.
    pub fn new(
        plan: &MarkupPlan,
        descs: &DescTable,
        asset: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Markup, Fault> {
        let place = place(&plan.place);
        let mut maker = Maker {
            params: &plan.signature.params,
            descs,
            asset,
            steps: Vec::with_capacity(plan.pieces.len()),
            constant: Vec::new(),
            room: 0,
        };
        for piece in &plan.pieces {
            let made = maker.piece(piece);
            made.map_err(|wrong| internal(format!("{place}: {wrong}")))?;
        }
        maker.end_constant();
        Ok(Markup {
            steps: maker.steps.into(),
            room: maker.room,
            document: plan.document,
            place: place.into(),
        })
    }

    /// The page: this plan with these operands in its holes. It runs no code of
    /// the program and never waits, since a deferred part is only kept.
    ///
    /// A value that is not of the type of its operand is the fault `internal`,
    /// and a page that is longer than a `str` can be is the fault `overflow`.
    pub fn build<'r>(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        operands: &dyn Operands<'r>,
    ) -> Result<Owned<'r>, Fault> {
        let mut run = Run {
            descs: cx.descs(),
            operands,
            draft: Draft::with_capacity(self.room),
            form: TextBuilder::new(),
        };
        for step in &self.steps {
            run.step(step, self.document).map_err(|stop| match stop {
                Stop::Fault(fault) => fault,
                Stop::Operand(i) => {
                    let place = &self.place;
                    internal(format!("{place}: operand {i} is not of its type"))
                }
            })?;
        }
        run.draft.finish(cx)
    }
}

impl fmt::Debug for Markup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Markup({}, {} steps)", self.place, self.steps.len())
    }
}

/// As the text form of a plan writes it.
fn place(place: &Place) -> String {
    let (line, column) = (u64::from(place.at.line), u64::from(place.at.column));
    let file = place.file.escape_debug();
    format!("{file}:{}:{}", line + 1, column + 1)
}

/// Makes the steps of a plan. An error says what is wrong with the piece.
struct Maker<'p> {
    params: &'p [Ty],
    descs: &'p DescTable,
    asset: &'p dyn Fn(&str) -> Option<String>,
    steps: Vec<Step>,
    /// Constant markup that is no step yet, because more can follow.
    constant: Vec<u8>,
    room: usize,
}

impl Maker<'_> {
    fn end_constant(&mut self) {
        if !self.constant.is_empty() {
            self.room += self.constant.len();
            let constant = std::mem::take(&mut self.constant);
            self.steps.push(Step::Constant(constant.into()));
        }
    }

    fn step(&mut self, step: Step, room: usize) {
        self.end_constant();
        self.room += room;
        self.steps.push(step);
    }

    fn piece(&mut self, piece: &MarkupPiece) -> Result<(), String> {
        match piece {
            MarkupPiece::Constant(text) => self.constant.extend_from_slice(text.as_bytes()),
            MarkupPiece::Content {
                operand,
                escape,
                scale,
            } => {
                let hole = self.hole(*operand, *scale)?;
                let leaf = self.leaf(hole.ty);
                let fits = match escape {
                    Escape::Text => has_text(leaf),
                    Escape::Markup => matches!(leaf.kind(), Kind::Html),
                    Escape::Raw => is_trusted(leaf),
                };
                self.check(fits, hole, "between tags")?;
                let escape = *escape;
                self.step(Step::Content { hole, escape }, ROOM);
            }
            MarkupPiece::Attribute {
                name,
                kind,
                value: HoleValue::Operand(operand),
                scale,
            } => {
                let hole = self.hole(*operand, *scale)?;
                let fits = self.fits(hole.ty, *kind);
                self.check(fits, hole, &format!("in the attribute {name:?}"))?;
                let opening = match kind {
                    AttributeKind::Flag => format!(" {name}"),
                    _ => opening(name),
                };
                let room = opening.len() + ROOM;
                let step = Step::Attribute {
                    hole,
                    kind: *kind,
                    opening: opening.into(),
                };
                self.step(step, room);
            }
            MarkupPiece::Attribute {
                name,
                kind,
                value: HoleValue::Asset(file),
                ..
            } => {
                let address = (self.asset)(file);
                let address = address.ok_or_else(|| format!("no address for the file {file:?}"))?;
                let address = match kind {
                    AttributeKind::Address => address,
                    AttributeKind::Action(verb) => with_method(&address, *verb).concat(),
                    _ => return Err(format!("a file in the attribute {name:?}")),
                };
                self.constant.extend_from_slice(opening(name).as_bytes());
                let Ok(()) =
                    escape::markup(address.as_bytes(), Position::Attribute, &mut |piece| {
                        self.constant.extend_from_slice(piece);
                        Ok::<_, Infallible>(())
                    });
                self.constant.push(b'"');
            }
            MarkupPiece::Deferred {
                component,
                name,
                arguments,
                fallback,
            } => {
                let arguments = arguments.iter().map(|&i| self.hole(i, None));
                let arguments = arguments.collect::<Result<_, _>>()?;
                if let Some(i) = *fallback {
                    let hole = self.hole(i, None)?;
                    let html = matches!(self.descs[hole.ty.desc].kind(), Kind::Html);
                    self.check(html && !hole.ty.nullable, hole, "for a deferred part")?;
                }
                let step = Step::Deferred {
                    component: *component,
                    name: name.clone(),
                    arguments,
                    fallback: *fallback,
                };
                self.step(step, 0);
            }
        }
        Ok(())
    }

    /// Operand `i` with its type, which has a descriptor.
    fn hole(&self, operand: u32, scale: Option<u8>) -> Result<Hole, String> {
        let ty = self.params.get(operand as usize);
        let Ty { id, nullable } = *ty.ok_or_else(|| format!("there is no operand {operand}"))?;
        let desc = DescId(id.0);
        if self.descs.get(desc).is_none() {
            return Err(format!("operand {operand} has a type without a descriptor"));
        }
        if scale.is_some_and(|digits| digits > MAX_SCALE) {
            return Err(format!("operand {operand} has too many digits"));
        }
        Ok(Hole {
            operand,
            ty: TyRef { desc, nullable },
            scale,
        })
    }

    /// What is in a list, and in a list in that, and so on.
    fn leaf(&self, mut ty: TyRef) -> &TypeDesc {
        loop {
            let desc = &self.descs[ty.desc];
            match desc.kind() {
                Kind::List { elem } => ty = *elem,
                _ => return desc,
            }
        }
    }

    /// Whether an attribute of this kind takes the type.
    fn fits(&self, ty: TyRef, kind: AttributeKind) -> bool {
        let desc = &self.descs[ty.desc];
        match kind {
            AttributeKind::Address => Location::of(desc).is_some(),
            AttributeKind::Action(_) => !ty.nullable && Location::of(desc).is_some(),
            AttributeKind::Flag => !ty.nullable && matches!(desc.kind(), Kind::Bool),
            AttributeKind::Class => match desc.kind() {
                Kind::Str => true,
                Kind::List { elem } => {
                    !elem.nullable && matches!(self.descs[elem.desc].kind(), Kind::Str)
                }
                _ => false,
            },
            AttributeKind::Plain => has_text(desc),
            AttributeKind::Raw => !ty.nullable && is_trusted(desc),
        }
    }

    /// Refuses the type of a hole if it does not fit.
    fn check(&self, fits: bool, hole: Hole, position: &str) -> Result<(), String> {
        if fits {
            return Ok(());
        }
        let Hole { operand, ty, .. } = hole;
        let name = self.descs[ty.desc].name();
        let null = if ty.nullable { "?" } else { "" };
        Err(format!(
            "operand {operand}, a `{name}{null}`, cannot stand {position}"
        ))
    }
}

/// A blank, the name, and all up to the value.
fn opening(name: &str) -> String {
    format!(" {name}=\"")
}

/// An address with the method of a form at the end of its query (§14.8(8)), in
/// the pieces in which it is written. A fragment comes after the query.
fn with_method(address: &str, verb: Verb) -> [&str; 4] {
    let method = match verb {
        Verb::Get => "_method=get",
        Verb::Post => "_method=post",
        Verb::Put => "_method=put",
        Verb::Patch => "_method=patch",
        Verb::Delete => "_method=delete",
    };
    let end = address.find('#').unwrap_or(address.len());
    let (before, fragment) = address.split_at(end);
    let joint = match before.split_once('?') {
        None => "?",
        Some((_, "")) => "",
        Some(_) => "&",
    };
    [before, joint, method, fragment]
}

/// Whether a value of the type is written as a text (§14.3). To have a text form
/// is not enough: `"{true}"` is a string, but `true` is nothing for a page.
fn has_text(desc: &TypeDesc) -> bool {
    match desc.kind() {
        Kind::Str
        | Kind::Int
        | Kind::Decimal
        | Kind::Float
        | Kind::Date
        | Kind::Time
        | Kind::PlainEnum { .. } => true,
        Kind::Id { key, .. } => matches!(
            *key,
            IdKey::Generated | IdKey::Declared(DescId::INT | DescId::STR)
        ),
        _ => Location::of(desc).is_some(),
    }
}

/// Whether the type can be `Raw`. A descriptor says only that it is a handle;
/// whether the value is one shows when it is read (*interim*).
fn is_trusted(desc: &TypeDesc) -> bool {
    let handle = Kind::Opaque {
        class: OpaqueClass::Handle,
    };
    *desc.kind() == handle
}

/// One run of a plan.
struct Run<'a, 'r> {
    descs: &'r DescTable,
    operands: &'a dyn Operands<'r>,
    draft: Draft<'r>,
    /// The text form of one value.
    form: TextBuilder,
}

/// Why a run ends.
enum Stop {
    /// This operand is not there, or is not of its type.
    Operand(u32),
    Fault(Fault),
}

impl From<Fault> for Stop {
    fn from(fault: Fault) -> Stop {
        Stop::Fault(fault)
    }
}

/// A list that is being written.
struct List<'v> {
    list: Val<'v>,
    /// The next element.
    next: usize,
    elem: TyRef,
}

/// A value between tags that is written now, or a list to go through.
enum Content<'v> {
    Written,
    List(List<'v>),
    /// Markup with deferred parts, of which counts are needed.
    Parts(Val<'v>),
}

impl<'a, 'r> Run<'a, 'r> {
    fn step(&mut self, step: &Step, document: bool) -> Result<(), Stop> {
        match step {
            Step::Constant(text) => self.draft.markup(text, document)?,
            Step::Content { hole, escape } => self.content(*hole, *escape)?,
            Step::Attribute {
                hole,
                kind,
                opening,
            } => self.attribute(*hole, *kind, opening)?,
            Step::Deferred {
                component,
                name,
                arguments,
                fallback,
            } => {
                let html = |i| {
                    let own = self.operands.own(i);
                    let own = own.filter(|v| Html::of(v.val()).is_some());
                    own.ok_or(Stop::Operand(i))
                };
                let fallback = fallback.map(html).transpose()?;
                let arguments = arguments.iter().map(|&hole| self.argument(hole));
                let arguments = arguments.collect::<Result<Vec<_>, _>>()?;
                self.draft.part(*component, name, arguments, fallback)?;
            }
        }
        Ok(())
    }

    /// The value of an operand, as it is read.
    fn item(&self, hole: Hole) -> Result<Item<'a>, Stop> {
        let item = self.operands.item(hole.operand);
        item.ok_or(Stop::Operand(hole.operand))
    }

    /// The value of an operand, as a deferred part keeps it.
    fn argument(&self, hole: Hole) -> Result<Argument<'r>, Stop> {
        let Hole { operand, ty, .. } = hole;
        let desc = self.descs.get(ty.desc);
        let argument = match self.item(hole)? {
            Item::Null => ty.nullable.then_some(Argument::Null),
            Item::Scalar(scalar) => {
                let kind = desc.and_then(|d| d.scalar());
                let kind = kind.filter(|&kind| scalar.is_of(kind));
                kind.map(|kind| Argument::Scalar(scalar, kind))
            }
            Item::Obj(_) => {
                let own = self.operands.own(operand);
                let own = own.filter(|v| self.descs.accepts(ty.desc, v.val().desc()));
                own.map(Argument::Object)
            }
        };
        argument.ok_or(Stop::Operand(operand))
    }

    /// Writes a hole between tags.
    fn content(&mut self, hole: Hole, escape: Escape) -> Result<(), Stop> {
        let wrong = || Stop::Operand(hole.operand);
        // The lists around the one that is gone through, the outermost first. It
        // has room as soon as there is a list in a list.
        let mut outer: Vec<List<'a>> = Vec::new();
        let mut inner: Option<List<'a>> = None;
        let (mut item, mut ty) = (self.item(hole)?, hole.ty);
        loop {
            match self.value(item, ty, escape, hole)? {
                Content::Written => {}
                Content::List(list) => outer.extend(inner.replace(list)),
                Content::Parts(v) => {
                    // The way to it, once more, with counts.
                    let mut own = self.operands.own(hole.operand);
                    for list in outer.iter().chain(&inner) {
                        own = own.and_then(|v| v.own_elem(list.next - 1));
                    }
                    let own = own.filter(|own| own.val().ptr_eq(v)).ok_or_else(wrong)?;
                    self.draft.html(Html::of(v).ok_or_else(wrong)?, &own)?;
                }
            }
            (item, ty) = loop {
                let Some(list) = &mut inner else {
                    return Ok(());
                };
                let next = list.list.list_get(list.next);
                list.next += 1;
                match next {
                    Some(item) => break (item, list.elem),
                    None => inner = outer.pop(),
                }
            };
        }
    }

    /// Writes one value between tags, unless there is more to it.
    fn value(
        &mut self,
        item: Item<'a>,
        ty: TyRef,
        escape: Escape,
        hole: Hole,
    ) -> Result<Content<'a>, Stop> {
        let wrong = || Stop::Operand(hole.operand);
        if item.is_null() {
            return if ty.nullable {
                Ok(Content::Written)
            } else {
                Err(wrong())
            };
        }
        let desc = self.descs.get(ty.desc).ok_or_else(wrong)?;
        if let Kind::List { elem } = desc.kind() {
            let list = self.list(item, ty).ok_or_else(wrong)?;
            self.room(list, escape)?;
            return Ok(Content::List(List {
                list,
                next: 0,
                elem: *elem,
            }));
        }
        match escape {
            Escape::Text => self.text(item, desc, hole, Position::Content)?,
            Escape::Markup => {
                let v = item.as_obj().ok_or_else(wrong)?;
                let html = Html::of(v).ok_or_else(wrong)?;
                if html.parts() > 0 {
                    return Ok(Content::Parts(v));
                }
                self.draft.markup(html.all_text(), html.is_document())?;
            }
            Escape::Raw => {
                let v = item.as_obj().ok_or_else(wrong)?;
                let draft = &mut self.draft;
                let written = raw::with_text(v, |text| draft.markup(text.as_bytes(), false));
                written.ok_or_else(wrong)??;
            }
        }
        Ok(Content::Written)
    }

    /// A list of the type `ty`.
    fn list(&self, item: Item<'a>, ty: TyRef) -> Option<Val<'a>> {
        let list = item.as_obj()?;
        let is_one = list.list_len().is_some() && self.descs.accepts(ty.desc, list.desc());
        is_one.then_some(list)
    }

    /// Takes the room for what a list will write at least, all at once, or finds
    /// that it is too much.
    fn room(&mut self, list: Val<'a>, escape: Escape) -> Result<(), Stop> {
        let elements = (0..list.list_len().unwrap_or(0)).filter_map(|i| list.list_get(i));
        let bytes = elements.filter_map(|item| {
            let v = item.as_obj()?;
            match escape {
                Escape::Text => v.str().map(str::len),
                Escape::Markup => Html::of(v).map(|html| html.all_text().len()),
                Escape::Raw => None,
            }
        });
        let bytes = bytes.fold(0, usize::saturating_add);
        Ok(self.draft.room(bytes)?)
    }

    /// Writes the text form of a value that is not `null`, escaped.
    fn text(
        &mut self,
        item: Item<'_>,
        desc: &TypeDesc,
        hole: Hole,
        position: Position,
    ) -> Result<(), Stop> {
        let wrong = || Stop::Operand(hole.operand);
        if let Kind::Str = desc.kind() {
            let text = item.as_obj().and_then(|v| v.str()).ok_or_else(wrong)?;
            self.draft.text(text, position)?;
        } else if let Some(location) = Location::of(desc) {
            let text = address(item, location).ok_or_else(wrong)?;
            self.draft.text(text, position)?;
        } else {
            self.form.clear();
            let form = &mut self.form;
            if !has_text(desc) || !form::write(desc, item, hole.scale, form) {
                return Err(wrong());
            }
            let text = form.finish().map_err(Fault::from)?;
            self.draft.text(text, position)?;
        }
        Ok(())
    }

    /// Writes an attribute, or nothing for `null` and `false`.
    fn attribute(&mut self, hole: Hole, kind: AttributeKind, opening: &str) -> Result<(), Stop> {
        let wrong = || Stop::Operand(hole.operand);
        let item = self.item(hole)?;
        let desc = self.descs.get(hole.ty.desc).ok_or_else(wrong)?;
        if item.is_null() {
            return if hole.ty.nullable {
                Ok(())
            } else {
                Err(wrong())
            };
        }
        if let AttributeKind::Flag = kind {
            return match item {
                Item::Scalar(Scalar::Bool(true)) => {
                    Ok(self.draft.markup(opening.as_bytes(), false)?)
                }
                Item::Scalar(Scalar::Bool(false)) => Ok(()),
                _ => Err(wrong()),
            };
        }
        self.draft.markup(opening.as_bytes(), false)?;
        match kind {
            AttributeKind::Flag => {}
            AttributeKind::Address | AttributeKind::Plain => {
                self.text(item, desc, hole, Position::Attribute)?;
            }
            AttributeKind::Action(verb) => {
                let address = Location::of(desc).and_then(|location| address(item, location));
                for piece in with_method(address.ok_or_else(wrong)?, verb) {
                    self.draft.text(piece, Position::Attribute)?;
                }
            }
            AttributeKind::Class => match desc.kind() {
                Kind::List { elem } => {
                    let list = self.list(item, hole.ty).ok_or_else(wrong)?;
                    let elem = self.descs.get(elem.desc).ok_or_else(wrong)?;
                    for i in 0..list.list_len().unwrap_or(0) {
                        if i > 0 {
                            self.draft.markup(b" ", false)?;
                        }
                        let class = list.list_get(i).ok_or_else(wrong)?;
                        self.text(class, elem, hole, Position::Attribute)?;
                    }
                }
                _ => self.text(item, desc, hole, Position::Attribute)?,
            },
            AttributeKind::Raw => {
                let v = item.as_obj().ok_or_else(wrong)?;
                let draft = &mut self.draft;
                let position = Position::TrustedAttribute;
                let written = raw::with_text(v, |text| draft.text(text, position));
                written.ok_or_else(wrong)??;
            }
        }
        Ok(self.draft.markup(b"\"", false)?)
    }
}

/// The text of a value that has to be a `Path`, or a `Url`.
fn address(item: Item<'_>, location: Location) -> Option<&str> {
    let v = item.as_obj()?;
    if Location::of(v.desc()) != Some(location) {
        return None;
    }
    location::text_of(v)
}
