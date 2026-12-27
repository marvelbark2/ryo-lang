//! What the tests of `ryo_web::markup` share: types and values written out, the
//! descriptors that lowering would make for them, pages as an author writes them
//! with the plans and the operands that they become, and a region that has to be
//! empty in the end.

#![allow(dead_code)]

pub mod codec;

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::{Pin, pin};
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll, Waker};

use ryo_codec::json::{self, JSON_HOOKS};
use ryo_codec::text::Findings;
use ryo_codec::text::location::{CLASS, Location, PATH_HOOKS, URL_HOOKS};
use ryo_plan::common::{Place, Signature, Ty};
use ryo_plan::id::{FuncId, TypeId};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use ryo_rt::abi::{
    Failure, Fault, FaultKind, Item, NewBody, NewObj, Output, Owned, Value, WriteNext, WriteStep,
};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, OpaqueClass, OwnerHooks, TyRef,
    TypeDesc,
};
use ryo_rt::handle::{self, Resource};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::{form, value};
use ryo_web::markup::{HTML_HOOKS, Html, Markup, Operands, natives, new_raw};

/// A type as the author of a program writes it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum T {
    Bool,
    Int,
    Decimal,
    Float,
    Str,
    Date,
    Time,
    Duration,
    Json,
    Html,
    /// The plain enum [`SIZES`].
    Size,
    /// An `id` of the table `park.Tree`, whose key is generated, and two whose
    /// keys are declared.
    Id,
    IdStr,
    IdInt,
    Path,
    Url,
    Raw,
    /// The record `{ species: str, height: int }`.
    Tree,
    /// The record `{ title: str, body: html }`.
    Card,
    /// An opaque type that waits when it is written.
    Slow,
    /// An opaque type whose values are handles.
    Door,
    /// An opaque type that is as `Raw` in all but whose hooks it has.
    Twin,
    List(Box<T>),
    Null(Box<T>),
}

pub fn list(t: T) -> T {
    T::List(Box::new(t))
}

pub fn null(t: T) -> T {
    T::Null(Box::new(t))
}

/// The cases of the plain enum.
pub const SIZES: [&str; 3] = ["small", "large", "extra_large"];

/// The types that are written as texts (§14.3).
pub const TEXTS: [T; 12] = [
    T::Str,
    T::Int,
    T::Decimal,
    T::Float,
    T::Date,
    T::Time,
    T::Id,
    T::IdStr,
    T::IdInt,
    T::Size,
    T::Path,
    T::Url,
];

/// The other types without parts that are named here.
pub const OTHERS: [T; 10] = [
    T::Bool,
    T::Duration,
    T::Json,
    T::Html,
    T::Raw,
    T::Tree,
    T::Card,
    T::Slow,
    T::Door,
    T::Twin,
];

/// A value, written out.
#[derive(Clone, PartialEq, Debug)]
pub enum V {
    Null,
    Bool(bool),
    /// Of any type with a text form, that form; of `Json`, a document other than
    /// `null`; of `Raw` and `Twin`, the text.
    Text(String),
    List(Vec<V>),
    /// The two fields.
    Tree(String, i64),
    Card(String, Page),
    /// It waits so many times, and then writes `"<slow>"`, or fails.
    Slow(u8, bool),
    Door,
    Html(Box<Page>),
    /// The markup that `Json` makes for this `id` and this value of a type that
    /// [`codec::CODECS`] has a program for.
    Script(String, T, Box<V>),
}

pub fn text(s: impl Into<String>) -> V {
    V::Text(s.into())
}

pub fn texts<const N: usize>(all: [&str; N]) -> V {
    V::List(all.map(text).into())
}

pub fn html(page: Page) -> V {
    V::Html(Box::new(page))
}

/// A piece of a page, with the values of its holes.
#[derive(Clone, PartialEq, Debug)]
pub enum Piece {
    /// Markup of the source, as the compiler escapes it.
    Constant(String),
    Content(Escape, Option<u8>, T, V),
    Attribute(String, AttributeKind, Option<u8>, T, V),
    /// An attribute whose value is a file.
    Asset(String, AttributeKind, String),
    Deferred(Part),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    pub component: u32,
    pub name: String,
    pub arguments: Vec<(T, V)>,
    pub fallback: Option<Page>,
}

/// A value of `html`, as one plan makes it.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Page {
    pub pieces: Vec<Piece>,
    pub document: bool,
}

pub fn page(pieces: impl Into<Vec<Piece>>) -> Page {
    Page {
        pieces: pieces.into(),
        document: false,
    }
}

pub fn document(pieces: impl Into<Vec<Piece>>) -> Page {
    Page {
        document: true,
        ..page(pieces)
    }
}

pub fn constant(s: impl Into<String>) -> Piece {
    Piece::Constant(s.into())
}

/// A hole between tags whose value is written as a text.
pub fn hole(ty: T, v: V) -> Piece {
    Piece::Content(Escape::Text, None, ty, v)
}

pub fn nodes(ty: T, v: V) -> Piece {
    Piece::Content(Escape::Markup, None, ty, v)
}

pub fn raw(s: &str) -> Piece {
    Piece::Content(Escape::Raw, None, T::Raw, text(s))
}

pub fn attribute(name: &str, kind: AttributeKind, ty: T, v: V) -> Piece {
    Piece::Attribute(name.into(), kind, None, ty, v)
}

pub fn part(component: u32, name: &str, arguments: impl Into<Vec<(T, V)>>) -> Piece {
    Piece::Deferred(Part {
        component,
        name: name.into(),
        arguments: arguments.into(),
        fallback: None,
    })
}

pub fn part_or(component: u32, name: &str, fallback: Page) -> Piece {
    Piece::Deferred(Part {
        component,
        name: name.into(),
        arguments: Vec::new(),
        fallback: Some(fallback),
    })
}

/// The addresses of the files.
pub const ASSETS: [(&str, &str); 3] = [
    ("park.css", "/assets/park.31c.css"),
    ("odd.svg", "/assets/odd.svg?a=1&b=\"<2>\"#top"),
    ("elsewhere.js", "https://files.test/x.js?"),
];

pub fn asset(file: &str) -> Option<String> {
    let found = ASSETS.iter().find(|(name, _)| *name == file)?;
    Some(found.1.to_owned())
}

/// The descriptors of a program.
pub struct World {
    pub descs: Arc<DescTable>,
    ids: BTreeMap<T, DescId>,
}

impl World {
    /// With these types, and all that they are made of.
    pub fn new(types: impl IntoIterator<Item = T>) -> World {
        let mut b = DescBuilder::new();
        b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
        b.set_hooks(DescId::JSON, &JSON_HOOKS).unwrap();
        let mut ids = BTreeMap::new();
        for ty in types {
            add(&mut b, &mut ids, &ty);
        }
        let descs = Arc::new(b.build().unwrap());
        World { descs, ids }
    }

    pub fn ty(&self, ty: &T) -> TyRef {
        match ty {
            T::Null(t) => TyRef::nullable(self.ty(t).desc),
            ty => TyRef::of(self.ids[ty]),
        }
    }

    pub fn desc(&self, ty: &T) -> &TypeDesc {
        &self.descs[self.ty(ty).desc]
    }
}

fn add(b: &mut DescBuilder, ids: &mut BTreeMap<T, DescId>, ty: &T) -> TyRef {
    if let T::Null(t) = ty {
        return TyRef::nullable(add(b, ids, t).desc);
    }
    if let Some(id) = ids.get(ty) {
        return TyRef::of(*id);
    }
    let table = "park.Tree";
    let mut opaque = |name: &str, class, hooks| {
        let id = b.add(name, Kind::Opaque { class });
        if let Some(hooks) = hooks {
            b.set_hooks(id, hooks).unwrap();
        }
        id
    };
    let id = match ty {
        T::Bool => DescId::BOOL,
        T::Int => DescId::INT,
        T::Decimal => DescId::DECIMAL,
        T::Float => DescId::FLOAT,
        T::Str => DescId::STR,
        T::Date => DescId::DATE,
        T::Time => DescId::TIME,
        T::Duration => DescId::DURATION,
        T::Json => DescId::JSON,
        T::Html => DescId::HTML,
        T::Path => opaque("Path", CLASS, Some(&PATH_HOOKS)),
        T::Url => opaque("Url", CLASS, Some(&URL_HOOKS)),
        T::Raw => {
            let [raw] = natives::TYPES else {
                panic!("{} types", natives::TYPES.len())
            };
            opaque("Raw", raw.class(), raw.hooks())
        }
        T::Door => opaque("Door", OpaqueClass::Handle, None),
        T::Twin => opaque("Twin", OpaqueClass::Function, Some(&TWIN_HOOKS)),
        T::Slow => opaque("Slow", CLASS, Some(&SLOW_HOOKS)),
        T::Size => {
            let cases = SIZES.map(Box::from).into();
            b.add("Size", Kind::PlainEnum { cases })
        }
        T::Id | T::IdStr | T::IdInt => {
            let key = match ty {
                T::Id => IdKey::Generated,
                T::IdStr => IdKey::Declared(DescId::STR),
                _ => IdKey::Declared(DescId::INT),
            };
            let table = table.into();
            b.add("id<Tree>", Kind::Id { table, key })
        }
        T::Tree | T::Card => {
            let (name, fields) = match ty {
                T::Tree => ("Tree", [("species", DescId::STR), ("height", DescId::INT)]),
                _ => ("Card", [("title", DescId::STR), ("body", DescId::HTML)]),
            };
            let fields = fields.map(|(name, id)| FieldDecl::new(name, TyRef::of(id)));
            let kind = Kind::Record {
                fields: fields.into(),
                row_of: None,
            };
            b.add(name, kind)
        }
        T::List(t) => {
            let elem = add(b, ids, t);
            b.add(format!("{ty:?}"), Kind::List { elem })
        }
        T::Null(_) => unreachable!("answered above"),
    };
    ids.insert(ty.clone(), id);
    TyRef::of(id)
}

/// What a handle of the type `Door` is for.
struct Door;

impl Resource for Door {
    fn close(self: Box<Self>) {}
}

/// In a constant, which has no place of its own: an optimised build can put it
/// where something with the same content is already.
const TWIN_HOOKS: OwnerHooks = OwnerHooks::slots();

static SLOW_HOOKS: OwnerHooks = OwnerHooks::slots().with_write(|_, v, _, out| {
    let waits = v.val().body_bytes().unwrap()[0];
    write_slowly(v, out, waits)
});

fn write_slowly<'r>(v: Owned<'r>, mut out: Output, waits: u8) -> WriteStep<'r> {
    if waits > 0 {
        return WriteStep::wait(async move {
            Wait(1).await;
            WriteNext::new(move |_| write_slowly(v, out, waits - 1))
        });
    }
    if v.val().body_bytes().unwrap()[1] > 0 {
        let fault = Fault::new(FaultKind::Internal, "it cannot be written");
        return WriteStep::Failed(Failure::Fault(fault));
    }
    out.push_str("\"<slow>\"");
    WriteStep::Done(out)
}

/// Every type without parts, a list of each, of each that can be `null`, and
/// lists of these.
pub static WORLD: LazyLock<World> = LazyLock::new(|| World::new(every_type()));

pub fn every_type() -> impl Iterator<Item = T> {
    let leaves = TEXTS.into_iter().chain(OTHERS);
    leaves.flat_map(|t| {
        let lists = [list(t.clone()), list(null(t.clone()))];
        let deeper = lists.clone().map(|l| list(null(l)));
        let deep = [list(lists[0].clone()), list(list(lists[0].clone()))];
        [t].into_iter().chain(lists).chain(deeper).chain(deep)
    })
}

/// A region, and the types of the values in it.
#[derive(Clone, Copy)]
pub struct At<'r> {
    pub region: &'r Region,
    pub world: &'r World,
}

/// Runs `f` in a region of its own, which has to be empty afterwards.
pub fn inside<R>(f: impl for<'r> FnOnce(At<'r>) -> R) -> R {
    inside_of(&WORLD, f)
}

pub fn inside_of<R>(world: &World, f: impl for<'r> FnOnce(At<'r>) -> R) -> R {
    let region = Region::new();
    let result = f(At {
        region: &region,
        world,
    });
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    assert_eq!(region.open_handles(), 0, "a handle is open");
    result
}

impl<'r> At<'r> {
    pub fn host(self) -> RegionHost<'r> {
        RegionHost::new(self.region, &self.world.descs)
    }

    /// Makes a value.
    pub fn make(self, ty: &T, v: &V) -> Value<'r> {
        let ty = match ty {
            T::Null(t) => t,
            ty => ty,
        };
        let mut host = self.host();
        let desc = self.world.desc(ty);
        let object = match (ty, v) {
            (_, V::Null) => return Value::Null,
            (_, V::Bool(b)) => return Value::Scalar(Scalar::Bool(*b)),
            (T::Raw, V::Text(s)) => new_raw(&host, desc, s).unwrap(),
            (T::Twin, V::Text(s)) => {
                let mut body = NewBody::new(&mut host.cx(), desc, 0, s.len()).unwrap();
                body.bytes_mut().copy_from_slice(s.as_bytes());
                body.finish()
            }
            (T::Json, V::Text(s)) => {
                let mut findings = Findings::new();
                let read = json::read_value(&mut host.cx(), 0, s.as_bytes(), &mut findings);
                read.unwrap_or_else(|e| panic!("{s}: {e:?}")).unwrap()
            }
            (T::Path | T::Url, V::Text(s)) => {
                let location = Location::of(desc).unwrap();
                let checked = location.check(s).unwrap_or_else(|e| panic!("{s}: {e}"));
                checked.make(&mut host.cx(), desc).unwrap()
            }
            (_, V::Text(s)) => match form::read(desc, s) {
                Ok(form::Read::Scalar(s)) => return Value::Scalar(s),
                Ok(form::Read::Text(s)) => value::new_str(&mut host.cx(), s).unwrap(),
                Err(e) => panic!("{s} is no {ty:?}: {e}"),
            },
            (T::List(t), V::List(items)) => {
                let items = items.iter().map(|v| self.make(t, v)).collect();
                self.list(desc, items)
            }
            (T::Tree, V::Tree(species, height)) => {
                let mut cx = host.cx();
                let species = value::new_str(&mut cx, species).unwrap();
                let mut tree = NewObj::fields(&mut cx, desc).unwrap();
                tree.set(0, species).unwrap();
                tree.set_scalar(1, Scalar::Int(*height)).unwrap();
                tree.finish().unwrap()
            }
            (T::Card, V::Card(title, body)) => {
                let body = self.page(body);
                let mut cx = host.cx();
                let title = value::new_str(&mut cx, title).unwrap();
                let mut card = NewObj::fields(&mut cx, desc).unwrap();
                card.set(0, title).unwrap();
                card.set(1, body).unwrap();
                card.finish().unwrap()
            }
            (T::Slow, V::Slow(waits, fails)) => {
                let mut body = NewBody::new(&mut host.cx(), desc, 0, 2).unwrap();
                body.bytes_mut().copy_from_slice(&[*waits, (*fails).into()]);
                body.finish()
            }
            (T::Door, V::Door) => handle::new_object(&host, desc, Box::new(Door)).unwrap(),
            (T::Html, V::Html(page)) => self.page(page),
            (T::Html, V::Script(id, ty, v)) => codec::script(self, id, ty, v),
            _ => panic!("{v:?} is no {ty:?}"),
        };
        Value::Obj(object)
    }

    pub fn list(self, desc: &'r TypeDesc, items: Vec<Value<'r>>) -> Owned<'r> {
        let mut host = self.host();
        let mut out = NewObj::list(&mut host.cx(), desc, items.len()).unwrap();
        for item in items {
            match item {
                Value::Null => out.push_null().unwrap(),
                Value::Scalar(s) => out.push_scalar(s).unwrap(),
                Value::Obj(v) => out.push(v).unwrap(),
                Value::Void => panic!("no value"),
            }
        }
        out.finish().unwrap()
    }

    /// Runs `plan` with `operands`.
    pub fn run(self, plan: &MarkupPlan, operands: &Ops<'r>) -> Result<Owned<'r>, Fault> {
        let markup = Markup::new(plan, &self.world.descs, &asset)?;
        markup.build(&mut self.host().cx(), operands)
    }

    /// The value that a page is.
    pub fn page(self, page: &Page) -> Owned<'r> {
        let (plan, values) = lowered(self.world, page);
        let values = values.iter().map(|(t, v)| self.make(t, v)).collect();
        let made = self.run(&plan, &Ops(values));
        made.unwrap_or_else(|fault| panic!("{fault:?} for {page:?}"))
    }
}

/// The operands of a run.
#[derive(Debug)]
pub struct Ops<'r>(pub Vec<Value<'r>>);

pub fn item<'a>(v: &'a Value<'_>) -> Item<'a> {
    match v {
        Value::Null | Value::Void => Item::Null,
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(v) => Item::Obj(v.val()),
    }
}

impl<'r> Operands<'r> for Ops<'r> {
    fn item(&self, i: u32) -> Option<Item<'_>> {
        self.0.get(i as usize).map(item)
    }

    fn own(&self, i: u32) -> Option<Owned<'r>> {
        match self.0.get(i as usize)? {
            Value::Obj(v) => Some(v.clone()),
            _ => None,
        }
    }
}

/// The plan of a page, as lowering makes it, and its operands.
pub fn lowered(world: &World, page: &Page) -> (MarkupPlan, Vec<(T, V)>) {
    let mut operands = Vec::new();
    let mut operand = |ty: &T, v: &V| {
        operands.push((ty.clone(), v.clone()));
        operands.len() as u32 - 1
    };
    let pieces = page.pieces.iter().map(|piece| match piece {
        Piece::Constant(s) => MarkupPiece::Constant(s.as_str().into()),
        Piece::Content(escape, scale, ty, v) => MarkupPiece::Content {
            operand: operand(ty, v),
            escape: *escape,
            scale: *scale,
        },
        Piece::Attribute(name, kind, scale, ty, v) => MarkupPiece::Attribute {
            name: name.as_str().into(),
            kind: *kind,
            value: HoleValue::Operand(operand(ty, v)),
            scale: *scale,
        },
        Piece::Asset(name, kind, file) => MarkupPiece::Attribute {
            name: name.as_str().into(),
            kind: *kind,
            value: HoleValue::Asset(file.as_str().into()),
            scale: None,
        },
        Piece::Deferred(part) => MarkupPiece::Deferred {
            component: FuncId(part.component),
            name: part.name.as_str().into(),
            arguments: part.arguments.iter().map(|(t, v)| operand(t, v)).collect(),
            fallback: part
                .fallback
                .as_ref()
                .map(|page| operand(&T::Html, &html(page.clone()))),
        },
    });
    let pieces: Vec<_> = pieces.collect();
    let types: Vec<_> = operands.iter().map(|(ty, _)| ty.clone()).collect();
    let plan = MarkupPlan {
        document: page.document,
        ..plan_of(world, &types, pieces)
    };
    (plan, operands)
}

/// A plan of `pieces`, whose operands have the types `types`.
pub fn plan_of(world: &World, types: &[T], pieces: Vec<MarkupPiece>) -> MarkupPlan {
    let ty = |ty: &T| {
        let TyRef { desc, nullable } = world.ty(ty);
        Ty {
            id: TypeId(desc.0),
            nullable,
        }
    };
    let types: Vec<_> = types.iter().map(ty).collect();
    MarkupPlan {
        pieces: pieces.into(),
        document: false,
        signature: Signature::direct(types, [Ty::of(TypeId(DescId::HTML.0))]),
        place: Place::new("park.ryo", 6, 2),
    }
}

/// The bytes of markup without deferred parts.
#[track_caller]
pub fn whole(v: &Owned<'_>) -> String {
    let html = Html::of(v.val()).expect("an `html`");
    html.whole().expect("no deferred parts").to_owned()
}

/// The fault `internal`, or whatever it is.
#[track_caller]
pub fn internal(fault: Result<impl Sized, Fault>) -> String {
    let fault = fault.err().expect("a fault");
    assert_eq!(fault.kind, FaultKind::Internal, "{fault:?}");
    fault.message.into_owned()
}

/// A future that is ready when it is polled for the `n`th time after the first.
pub struct Wait(pub u32);

impl Future for Wait {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Polls a future to its end, by hand.
pub fn finish<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..100_000 {
        if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
            return v;
        }
    }
    panic!("the future does not end");
}

/// Runs `f` on a thread with a stack of 256 KiB.
pub fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(256 * 1024).spawn(f);
    thread.unwrap().join().unwrap();
}
