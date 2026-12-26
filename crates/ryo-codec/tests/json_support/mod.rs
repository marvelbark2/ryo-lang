//! What the tests of `ryo_codec::json` share: types as an author writes them,
//! with the descriptors and codec programs that lowering would make; values
//! written out as a tree, which can be made in a region and be told from what
//! stands in one; and functions whose answers are scripted.

#![allow(dead_code)]

pub mod random;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_codec::json::{self, ImagePrograms, JSON_HOOKS, Lend, NotJson, Programs, Refused};
use ryo_codec::text::location::{CLASS, Location, PATH_HOOKS, URL_HOOKS, text_of};
use ryo_codec::text::{Findings, Finished, Image, Problems, Program, Step};
use ryo_plan::codec::{
    Boundary, Case, Check, CodecPlan, Field, Limit, Node, Number, Presence, Shape,
};
use ryo_plan::common::{DefaultValue, Place, Ty};
use ryo_plan::id::{CodecId, ConstId, FuncId, PatternId, TableId, TypeId};
use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Failure, Fault, FaultKind, Item, Native, NativeCx,
    NewBody, NewObj, Output, Owned, PendingWrite, SignalKind, Val, Value, WriteNext, WriteStep,
};
use ryo_rt::cmp::MapCursor;
use ryo_rt::coll::{MAP_HOOKS, map_entry_owned, map_from_entries};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, Direction, FieldDecl, Format, IdKey, Kind, OpaqueClass,
    OwnerHooks, Ret, TyRef, TypeDesc,
};
use ryo_rt::layout::{Decimal, Scalar, Word};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::form;
use ryo_rt::text::literal::Patterns;
use ryo_rt::text::{Pattern, TextBuilder, value};

/// A type as the author of a program writes it.
#[derive(Clone, PartialEq, Debug)]
pub enum T {
    Bool,
    Int,
    Decimal,
    Float,
    Str,
    Secret,
    Date,
    Time,
    Duration,
    Bytes,
    Json,
    Html,
    /// `Error`, whatever it is.
    AnyError,
    /// The plain enum [`SIZES`].
    Size,
    /// An `id` of the table `shop.Order`, whose key is generated.
    Id,
    /// One whose key is a `str`, and one whose key is an `int`.
    IdStr,
    IdInt,
    Path,
    Url,
    /// An opaque type that [`write_slow`] writes.
    Slow,
    /// An opaque type that nobody writes.
    Mute,
    List(Box<T>),
    Map(Box<T>, Box<T>),
    /// What is declared under this name: a record, an enum, an error.
    Named(String),
    Null(Box<T>),
    With(Box<T>, Vec<Check>),
}

/// The cases of the plain enum.
pub const SIZES: [&str; 3] = ["small", "large", "extra_large"];

pub fn list(t: T) -> T {
    T::List(Box::new(t))
}

pub fn map(k: T, v: T) -> T {
    T::Map(Box::new(k), Box::new(v))
}

pub fn named(name: impl Into<String>) -> T {
    T::Named(name.into())
}

pub fn null(t: T) -> T {
    T::Null(Box::new(t))
}

impl T {
    pub fn with(self, checks: impl Into<Vec<Check>>) -> T {
        T::With(Box::new(self), checks.into())
    }

    /// The type without question marks and refinements around it, whether it
    /// may be `null`, and its checks.
    pub fn parts(&self) -> (&T, bool, Vec<Check>) {
        match self {
            T::Null(t) => {
                let (t, _, checks) = t.parts();
                (t, true, checks)
            }
            T::With(t, more) => {
                let (t, nullable, mut checks) = t.parts();
                checks.extend(more.iter().cloned());
                (t, nullable, checks)
            }
            t => (t, false, Vec::new()),
        }
    }
}

pub fn within(low: i64, high: i64) -> Check {
    Check::Limit(Limit::Range {
        low: Some(Number::Int(low)),
        high: Some(Number::Int(high)),
        below: false,
    })
}

pub fn count(low: u64, high: impl Into<Option<u64>>) -> Check {
    let high = high.into();
    Check::Limit(Limit::Count { low, high })
}

pub fn scale(digits: u8) -> Check {
    Check::Limit(Limit::Scale(digits))
}

pub fn pattern(n: u32) -> Check {
    Check::Pattern(PatternId(n))
}

/// A field of something declared.
#[derive(Clone, PartialEq, Debug)]
pub struct F {
    pub name: String,
    pub ty: T,
    pub presence: Presence,
}

pub fn req(name: impl Into<String>, ty: T) -> F {
    F {
        name: name.into(),
        ty,
        presence: Presence::Required,
    }
}

pub fn opt(name: impl Into<String>, ty: T) -> F {
    F {
        presence: Presence::Optional,
        ..req(name, ty)
    }
}

/// With the constant number `n` for a default.
pub fn constant(name: impl Into<String>, ty: T, n: u32) -> F {
    F {
        presence: Presence::Default(DefaultValue::Constant(ConstId(n))),
        ..req(name, ty)
    }
}

/// With the function number `n` for a default.
pub fn computed(name: impl Into<String>, ty: T, n: u32) -> F {
    F {
        presence: Presence::Default(DefaultValue::Computed(FuncId(n))),
        ..req(name, ty)
    }
}

/// Something declared.
#[derive(Clone, PartialEq, Debug)]
pub struct Decl {
    pub name: String,
    pub of: Of,
    /// Its invariants: a function and the message.
    pub requires: Vec<(u32, String)>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Of {
    Record(Vec<F>),
    Cases(Vec<(String, Vec<F>)>),
    Error(u16, Vec<F>),
}

pub fn record(name: impl Into<String>, fields: impl Into<Vec<F>>) -> Decl {
    Decl {
        name: name.into(),
        of: Of::Record(fields.into()),
        requires: Vec::new(),
    }
}

pub fn cases<const N: usize>(name: impl Into<String>, cases: [(&str, Vec<F>); N]) -> Decl {
    let cases = cases.map(|(name, fields)| (name.to_owned(), fields));
    Decl {
        name: name.into(),
        of: Of::Cases(cases.into()),
        requires: Vec::new(),
    }
}

pub fn error(name: impl Into<String>, status: u16, fields: impl Into<Vec<F>>) -> Decl {
    Decl {
        name: name.into(),
        of: Of::Error(status, fields.into()),
        requires: Vec::new(),
    }
}

impl Decl {
    pub fn require(mut self, function: u32, message: &str) -> Decl {
        self.requires.push((function, message.to_owned()));
        self
    }
}

/// What a function answers.
#[derive(Clone, PartialEq, Debug)]
pub enum Answer {
    Value(V),
    Fault(&'static str),
    Signal,
    /// The answer after the task has waited so many times.
    After(u32, Box<Answer>),
}

pub fn after(n: u32, answer: Answer) -> Answer {
    Answer::After(n, Box::new(answer))
}

pub fn yes() -> Answer {
    Answer::Value(V::Bool(true))
}

pub fn no() -> Answer {
    Answer::Value(V::Bool(false))
}

/// A function: the type of its parameter, if it has one, that of its result,
/// and its answers, the last of which is given again.
#[derive(Clone, Debug)]
pub struct Function {
    pub param: Option<T>,
    pub result: T,
    pub answers: Vec<Answer>,
}

/// A value, written out.
#[derive(Clone, PartialEq, Debug)]
pub enum V {
    Null,
    /// No value: only for a field.
    Absent,
    Bool(bool),
    Int(i64),
    /// In units of 10⁻¹⁸.
    Decimal(i128),
    /// By its bits.
    Float(u64),
    /// Of any type with a text form, that form.
    Text(String),
    Bytes(Vec<u8>),
    /// Its encoding.
    Json(String),
    /// Of [`T::Slow`] or `html`: how often writing it waits, and how it ends.
    Slow(u8, End),
    List(Vec<V>),
    Map(Vec<(V, V)>),
    /// A record.
    Fields(Vec<V>),
    /// A case with its payload.
    Case(usize, Vec<V>),
    /// An error of this name.
    Error(String, Vec<V>),
}

pub fn text(s: impl Into<String>) -> V {
    V::Text(s.into())
}

pub fn float(x: f64) -> V {
    V::Float(x.to_bits())
}

pub fn js(s: impl Into<String>) -> V {
    V::Json(s.into())
}

/// A decimal by its text.
pub fn dec(s: &str) -> V {
    let Decimal(n) = s.parse().unwrap();
    V::Decimal(n)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum End {
    /// It writes a string.
    Text,
    Fault,
    NoForm,
    /// It writes something that is no JSON.
    Garbage,
    /// It writes two values, one after the other.
    Two,
    /// It writes an object with two members of one name.
    Again,
    /// It writes nothing, and says that it is done.
    Nothing,
}

/// Types with their codec programs, and what the programs need.
pub struct World {
    pub descs: DescTable,
    pub codecs: Vec<CodecPlan>,
    decls: Vec<Decl>,
    types: BTreeMap<String, DescId>,
    /// The program of each type that is named to [`World::new`], by its
    /// descriptor, and the types with refinements around them.
    programs: Vec<(T, DescId, Program)>,
    pub constants: Vec<(T, V)>,
    functions: Vec<(DescId, Function)>,
    patterns: Vec<Pattern>,
}

struct Builder {
    b: DescBuilder,
    types: BTreeMap<String, DescId>,
}

/// The name under which the descriptor of a type is kept.
fn key(ty: &T) -> String {
    match ty {
        T::With(t, _) => key(t),
        T::List(t) => format!("[{}]", key(t)),
        T::Map(k, v) => format!("map<{}, {}>", key(k), key(v)),
        T::Null(t) => format!("{}?", key(t)),
        T::Named(name) => name.clone(),
        ty => format!("{ty:?}"),
    }
}

/// The class of the opaque types here.
const OPAQUE: OpaqueClass = OpaqueClass::Data {
    encodable: true,
    constant_time: false,
};

impl Builder {
    fn known(&mut self, ty: &T, make: impl FnOnce(&mut Builder) -> DescId) -> DescId {
        let key = key(ty);
        if let Some(id) = self.types.get(&key) {
            return *id;
        }
        let id = make(self);
        self.types.insert(key, id);
        id
    }

    fn desc(&mut self, ty: &T) -> TyRef {
        let id = match ty {
            T::Null(t) => return TyRef::nullable(self.desc(t).desc),
            T::With(t, _) => return self.desc(t),
            T::Size => self.known(ty, |b| {
                let cases = SIZES.map(Box::from).into();
                b.b.add("Size", Kind::PlainEnum { cases })
            }),
            T::Id => self.id(ty, IdKey::Generated),
            T::IdStr => self.id(ty, IdKey::Declared(DescId::STR)),
            T::IdInt => self.id(ty, IdKey::Declared(DescId::INT)),
            T::Path => self.opaque(ty, CLASS, Some(&PATH_HOOKS)),
            T::Url => self.opaque(ty, CLASS, Some(&URL_HOOKS)),
            T::Slow => self.opaque(ty, OPAQUE, Some(&SLOW_HOOKS)),
            T::Mute => self.opaque(ty, OPAQUE, Some(&MUTE_HOOKS)),
            T::List(t) => {
                let elem = self.desc(t);
                self.known(ty, |b| b.b.add(key(ty), Kind::List { elem }))
            }
            T::Map(k, v) => {
                let (k, v) = (self.desc(k), self.desc(v));
                self.known(ty, |b| {
                    let id = b.b.add(key(ty), Kind::Map { key: k, value: v });
                    b.b.set_hooks(id, &MAP_HOOKS).unwrap();
                    id
                })
            }
            T::Named(name) => self.types[name],
            ty => built_in(ty).unwrap(),
        };
        TyRef::of(id)
    }

    fn id(&mut self, ty: &T, key: IdKey) -> DescId {
        self.known(ty, |b| {
            let table = "shop.Order".into();
            b.b.add("id<Order>", Kind::Id { table, key })
        })
    }

    fn opaque(&mut self, ty: &T, class: OpaqueClass, hooks: Option<&'static OwnerHooks>) -> DescId {
        self.known(ty, |b| {
            let id = b.b.add(key(ty), Kind::Opaque { class });
            if let Some(hooks) = hooks {
                b.b.set_hooks(id, hooks).unwrap();
            }
            id
        })
    }

    fn fields(&mut self, fields: &[F]) -> Box<[FieldDecl]> {
        let decl = |f: &F| match f.presence {
            Presence::Optional => FieldDecl::optional(&*f.name, self.desc(&f.ty)),
            _ => FieldDecl::new(&*f.name, self.desc(&f.ty)),
        };
        fields.iter().map(decl).collect()
    }
}

fn built_in(ty: &T) -> Option<DescId> {
    Some(match ty {
        T::Bool => DescId::BOOL,
        T::Int => DescId::INT,
        T::Decimal => DescId::DECIMAL,
        T::Float => DescId::FLOAT,
        T::Str => DescId::STR,
        T::Secret => DescId::SECRET,
        T::Date => DescId::DATE,
        T::Time => DescId::TIME,
        T::Duration => DescId::DURATION,
        T::Bytes => DescId::BYTES,
        T::Json => DescId::JSON,
        T::Html => DescId::HTML,
        T::AnyError => DescId::ERROR,
        _ => return None,
    })
}

fn plan(nodes: Vec<Node>) -> CodecPlan {
    CodecPlan {
        nodes: nodes.into(),
        place: Place::new("test.ryo", 0, 0),
    }
}

impl World {
    /// A world with these declarations, and a program for each of them and
    /// for each of `roots`.
    pub fn new(decls: impl Into<Vec<Decl>>, roots: impl Into<Vec<T>>) -> World {
        World::with(decls, roots, [], [], &[])
    }

    /// The same with constants, functions and patterns.
    pub fn with(
        decls: impl Into<Vec<Decl>>,
        roots: impl Into<Vec<T>>,
        constants: impl Into<Vec<(T, V)>>,
        functions: impl Into<Vec<Function>>,
        patterns: &[&str],
    ) -> World {
        let (decls, roots, constants) = (decls.into(), roots.into(), constants.into());
        let mut b = Builder {
            b: DescBuilder::new(),
            types: BTreeMap::new(),
        };
        b.b.set_hooks(DescId::JSON, &JSON_HOOKS).unwrap();
        b.b.set_hooks(DescId::HTML, &SLOW_HOOKS).unwrap();
        for d in &decls {
            let id = b.b.reserve(&*d.name);
            b.types.insert(d.name.clone(), id);
        }
        for d in &decls {
            let id = b.types[&d.name];
            let kind = match &d.of {
                Of::Record(fields) => Kind::Record {
                    fields: b.fields(fields),
                    row_of: None,
                },
                Of::Cases(cases) => {
                    let mut ids = Vec::new();
                    for (index, (name, fields)) in (0..).zip(cases) {
                        let kind = Kind::Case {
                            parent: id,
                            index,
                            fields: b.fields(fields),
                        };
                        ids.push(b.b.add(&**name, kind));
                    }
                    Kind::Enum { cases: ids.into() }
                }
                Of::Error(status, fields) => Kind::Error {
                    status: *status,
                    fields: b.fields(fields),
                    default_message: "It went wrong.".into(),
                },
            };
            b.b.define(id, kind).unwrap();
        }
        roots
            .iter()
            .chain(constants.iter().map(|c| &c.0))
            .for_each(|t| {
                b.desc(t);
            });
        let functions = functions.into().into_iter().map(|f| {
            let function = Kind::Function {
                params: f.param.iter().map(|p| b.desc(p)).collect(),
                result: Ret::Value(b.desc(&f.result)),
            };
            let function = b.b.add("function", function);
            let captures = [].into();
            let closure = b.b.add("closure", Kind::Closure { function, captures });
            (closure, f)
        });
        let functions = functions.collect();
        let mut world = World {
            descs: b.b.build().unwrap(),
            codecs: Vec::new(),
            decls,
            types: b.types,
            programs: Vec::new(),
            constants,
            functions,
            patterns: patterns.iter().map(|p| Pattern::new(p).unwrap()).collect(),
        };
        let declared: Vec<T> = world.decls.iter().map(|d| named(&d.name)).collect();
        world.codecs = world
            .decls
            .iter()
            .map(|d| plan(world.declared(d)))
            .collect();
        for root in &roots {
            let mut nodes = Vec::new();
            world.node(&mut nodes, root);
            world.codecs.push(plan(nodes));
        }
        for (i, ty) in (0..).zip(declared.into_iter().chain(roots)) {
            let program = Program::prepare(&Plans(&world), &world.descs, CodecId(i));
            let program = program.unwrap_or_else(|f| panic!("{ty:?}: {}", f.message));
            let desc = world.desc(&ty);
            world.programs.push((ty, desc, program));
        }
        world
    }

    fn ty(&self, ty: &T) -> Ty {
        let (inner, nullable, _) = ty.parts();
        let id = built_in(inner).unwrap_or_else(|| self.types[&key(inner)]);
        Ty {
            id: TypeId(id.0),
            nullable,
        }
    }

    /// The descriptor of a type.
    pub fn desc(&self, ty: &T) -> DescId {
        DescId(self.ty(ty).id.0)
    }

    /// The program of a type that was named to [`World::new`].
    pub fn program(&self, ty: &T) -> &Program {
        let found = self.programs.iter().find(|p| p.0 == *ty);
        &found.unwrap_or_else(|| panic!("{ty:?} has no program")).2
    }

    /// What is declared under this name.
    pub fn declaration(&self, name: &str) -> &Of {
        &self.decls.iter().find(|d| d.name == name).unwrap().of
    }

    /// Adds the nodes of a use of a type, and gives the number of the last.
    fn node(&self, nodes: &mut Vec<Node>, ty: &T) -> u32 {
        let (inner, _, checks) = ty.parts();
        let shape = match inner {
            T::List(t) => Shape::List(self.node(nodes, t)),
            T::Map(k, v) => Shape::Map {
                key: self.node(nodes, k),
                value: self.node(nodes, v),
            },
            T::Id | T::IdStr | T::IdInt => Shape::Id(TableId(7)),
            T::Named(name) => {
                let i = self.decls.iter().position(|d| d.name == *name).unwrap();
                Shape::Program(CodecId(i as u32))
            }
            _ => Shape::Leaf,
        };
        nodes.push(Node {
            ty: self.ty(ty),
            shape,
            checks: checks.into(),
        });
        nodes.len() as u32 - 1
    }

    fn declared(&self, d: &Decl) -> Vec<Node> {
        let mut nodes = Vec::new();
        let mut fields = |fields: &[F]| -> Box<[Field]> {
            let field = |(field, f): (u32, &F)| Field {
                name: (*f.name).into(),
                field,
                node: self.node(&mut nodes, &f.ty),
                presence: f.presence,
            };
            (0..).zip(fields).map(field).collect()
        };
        let shape = match &d.of {
            Of::Record(of) => Shape::Record(fields(of)),
            Of::Cases(cases) => {
                let case = |(name, of): &(String, Vec<F>)| Case {
                    name: (**name).into(),
                    fields: fields(of),
                };
                Shape::Enum(cases.iter().map(case).collect())
            }
            Of::Error(status, of) => Shape::Error {
                name: (*d.name).into(),
                status: *status,
                fields: fields(of),
            },
        };
        let require = |(test, message): &(u32, String)| Check::Require {
            test: FuncId(*test),
            message: (**message).into(),
        };
        let node = Node::new(self.ty(&named(&d.name)), shape);
        nodes.push(node.with(d.requires.iter().map(require).collect::<Vec<_>>()));
        nodes
    }
}

/// The plans alone, to prepare a program without a region.
struct Plans<'w>(&'w World);

impl<'r> Image<'r> for Plans<'_> {
    fn codec(&self, id: CodecId) -> Option<&CodecPlan> {
        self.0.codecs.get(id.0 as usize)
    }

    fn constant(&self, _: ConstId) -> Option<Value<'r>> {
        None
    }

    fn function(&self, _: FuncId) -> Option<Owned<'r>> {
        None
    }
}

/// The world as the image of one region.
pub struct Img<'r> {
    pub world: &'r World,
    constants: Vec<Value<'r>>,
    functions: Vec<Owned<'r>>,
}

impl<'r> Img<'r> {
    pub fn new(cx: &mut NativeCx<'_, 'r>, world: &'r World) -> Img<'r> {
        let constants = world.constants.iter().map(|(t, v)| make(cx, world, t, v));
        let constants = constants.collect();
        let closure = |(i, (closure, _)): (u32, &(DescId, Function))| {
            let closure = NewObj::closure(cx, &world.descs[*closure], i).unwrap();
            closure.finish().unwrap()
        };
        let functions = (0..).zip(&world.functions).map(closure).collect();
        Img {
            world,
            constants,
            functions,
        }
    }
}

/// One more of the same value.
pub fn again<'r>(v: &Value<'r>) -> Value<'r> {
    match v {
        Value::Void => Value::Void,
        Value::Null => Value::Null,
        Value::Scalar(s) => Value::Scalar(*s),
        Value::Obj(o) => Value::Obj(o.clone()),
    }
}

impl<'r> Image<'r> for Img<'r> {
    fn codec(&self, id: CodecId) -> Option<&CodecPlan> {
        self.world.codecs.get(id.0 as usize)
    }

    fn constant(&self, id: ConstId) -> Option<Value<'r>> {
        self.constants.get(id.0 as usize).map(again)
    }

    fn function(&self, id: FuncId) -> Option<Owned<'r>> {
        self.functions.get(id.0 as usize).cloned()
    }
}

impl<'r> Programs<'r> for Img<'r> {
    fn program(&self, desc: &'r TypeDesc, _: Direction) -> Option<&'r Program> {
        let world: &'r World = self.world;
        let mut programs = world.programs.iter();
        Some(&programs.find(|p| p.1 == desc.id())?.2)
    }

    fn invalid(&self) -> Option<&'r TypeDesc> {
        Some(&self.world.descs[*self.world.types.get("Invalid")?])
    }
}

/// The type of what `Invalid` lists, and `Invalid`.
pub fn invalid_and_its_list() -> [Decl; 2] {
    let fields = ["field", "code", "message"].map(|name| req(name, T::Str));
    [
        record("FieldError", fields),
        error("Invalid", 422, [req("errors", list(named("FieldError")))]),
    ]
}

/// A world that stands as long as the test runs, as an image does.
#[derive(Clone, Copy)]
pub struct Lasting(pub &'static World);

impl Lend for Lasting {
    fn lend<'r>(&self, cx: &mut NativeCx<'_, 'r>) -> Result<Rc<dyn Programs<'r> + 'r>, Fault> {
        Ok(Rc::new(Img::new(cx, self.0)))
    }
}

/// A future that is ready when it is polled for the `n`th time after the
/// first.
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

/// Polls a future `n` times, and drops it before its end.
pub fn drop_after<F: Future>(future: F, n: usize) {
    let mut future = Box::pin(future);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..n {
        assert!(future.as_mut().poll(&mut cx).is_pending());
    }
}

/// Which functions were called, in order.
pub type Calls = Rc<RefCell<Vec<u32>>>;

/// Runs `f` in a region of its own, where functions answer as they are
/// scripted. All that was made there has to be gone afterwards.
pub fn inside<R>(
    world: &World,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &'r World, &Rc<dyn Programs<'r> + 'r>) -> R,
) -> R {
    inside_and(world, None, |cx, world, programs, _| f(cx, world, programs))
}

/// The same with the calls of functions, and with a service for natives.
pub fn inside_and<R>(
    world: &World,
    service: Option<ImagePrograms>,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &'r World, &Rc<dyn Programs<'r> + 'r>, &Calls) -> R,
) -> R {
    let region = Region::new();
    let result = in_region(&region, world, service, f);
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    result
}

fn in_region<'r, R>(
    region: &'r Region,
    world: &'r World,
    service: Option<ImagePrograms>,
    f: impl FnOnce(&mut NativeCx<'_, 'r>, &'r World, &Rc<dyn Programs<'r> + 'r>, &Calls) -> R,
) -> R {
    let calls = Calls::default();
    let log = calls.clone();
    let mut next = vec![0; world.functions.len()];
    let call = move |function: Val<'_>, _: &[Word]| {
        let i = function.closure_function().unwrap();
        log.borrow_mut().push(i);
        let (_, function) = &world.functions[i as usize];
        let next = &mut next[i as usize];
        let answer = function.answers.get(*next).or(function.answers.last());
        *next += 1;
        let mut answer = answer.unwrap_or_else(|| panic!("function {i} was not to be called"));
        let mut waits = None;
        if let Answer::After(n, last) = answer {
            (waits, answer) = (Some(*n), last);
        }
        let mut host = RegionHost::new(region, &world.descs);
        let outcome = match answer {
            Answer::Value(v) => Ok(make(&mut host.cx(), world, &function.result, v)),
            Answer::Fault(m) => Err(Failure::Fault(Fault::new(FaultKind::Internal, *m))),
            Answer::Signal => Err(Failure::Signal(SignalKind::Cancel)),
            Answer::After(..) => panic!("an answer waits twice"),
        };
        match (waits, outcome) {
            (None, Ok(v)) => TestReply::Done(v),
            (None, Err(f)) => TestReply::Failed(f),
            (Some(n), outcome) => TestReply::Waiting(Box::pin(async move {
                Wait(n).await;
                outcome.map_or_else(Completion::Failed, Completion::Ready)
            })),
        }
    };
    let mut host = TestHost::over(region, &world.descs)
        .with_service(Patterns::new(&world.patterns))
        .with_call(Box::new(call));
    if let Some(service) = service {
        host = host.with_service(service);
    }
    let mut cx = NativeCx::new(&mut host);
    let programs: Rc<dyn Programs<'r> + 'r> = Rc::new(Img::new(&mut cx, world));
    f(&mut cx, world, &programs, &calls)
}

/// Makes a value of the type `ty`.
pub fn make<'r>(cx: &mut NativeCx<'_, 'r>, world: &'r World, ty: &T, v: &V) -> Value<'r> {
    let (inner, _, _) = ty.parts();
    let desc = &world.descs[world.desc(inner)];
    let object = match (inner, v) {
        (_, V::Null) => return Value::Null,
        (_, V::Bool(b)) => return Value::Scalar(Scalar::Bool(*b)),
        (_, V::Int(n)) => return Value::Scalar(Scalar::Int(*n)),
        (_, V::Decimal(n)) => return Value::Scalar(Scalar::Decimal(Decimal(*n))),
        (_, V::Float(bits)) => return Value::Scalar(Scalar::Float(f64::from_bits(*bits))),
        (T::Str, V::Text(s)) => value::new_str(cx, s).unwrap(),
        (T::Secret, V::Text(s)) => NewObj::byte_string(cx, desc, s.as_bytes()).unwrap(),
        (T::Path | T::Url, V::Text(s)) => {
            let location = Location::of(desc).unwrap();
            let checked = location.check(s).unwrap();
            checked.make(cx, desc).unwrap()
        }
        (_, V::Text(s)) => match form::read(desc, s).unwrap() {
            form::Read::Scalar(s) => return Value::Scalar(s),
            // An `id` whose key is a `str` is an object of the key.
            form::Read::Text(s) => value::new_str(cx, s).unwrap(),
        },
        (_, V::Bytes(b)) => NewObj::byte_string(cx, desc, b).unwrap(),
        (_, V::Json(s)) => json_of(cx, s),
        (_, V::Slow(waits, end)) => {
            let mut body = NewBody::new(cx, desc, 0, 2).unwrap();
            body.bytes_mut().copy_from_slice(&[*waits, *end as u8]);
            body.finish()
        }
        (T::List(t), V::List(items)) => {
            let mut out = NewObj::list(cx, desc, items.len()).unwrap();
            for item in items {
                match make(cx, world, t, item) {
                    Value::Null => out.push_null().unwrap(),
                    Value::Scalar(s) => out.push_scalar(s).unwrap(),
                    Value::Obj(o) => out.push(o).unwrap(),
                    Value::Void => panic!("no value"),
                }
            }
            out.finish().unwrap()
        }
        (T::Map(k, t), V::Map(entries)) => {
            let entry = |(key, v): &(V, V)| (make(cx, world, k, key), make(cx, world, t, v));
            let entries: Vec<_> = entries.iter().map(entry).collect();
            map_from_entries(cx, desc, entries).unwrap()
        }
        (T::Named(name), v) => {
            let (desc, fields, values) = match (world.declaration(name), v) {
                (Of::Record(fields) | Of::Error(_, fields), V::Fields(values)) => {
                    (desc, fields, values)
                }
                (Of::Cases(cases), V::Case(i, values)) => {
                    let Kind::Enum { cases: ids } = desc.kind() else {
                        panic!("{name} is no enum")
                    };
                    (&world.descs[ids[*i]], &cases[*i].1, values)
                }
                _ => panic!("{v:?} is no {name}"),
            };
            fill(cx, world, desc, fields, values)
        }
        (T::AnyError, V::Error(name, values)) => {
            return make(cx, world, &named(name), &V::Fields(values.clone()));
        }
        _ => panic!("{v:?} is no {ty:?}"),
    };
    Value::Obj(object)
}

fn fill<'r>(
    cx: &mut NativeCx<'_, 'r>,
    world: &'r World,
    desc: &'r TypeDesc,
    fields: &[F],
    values: &[V],
) -> Owned<'r> {
    assert_eq!(fields.len(), values.len(), "{}", desc.name());
    let mut out = NewObj::fields(cx, desc).unwrap();
    for (i, (f, v)) in fields.iter().zip(values).enumerate() {
        match v {
            V::Absent => out.set_absent(i).unwrap(),
            v => match make(cx, world, &f.ty, v) {
                Value::Null => out.set_null(i).unwrap(),
                Value::Scalar(s) => out.set_scalar(i, s).unwrap(),
                Value::Obj(o) => out.set(i, o).unwrap(),
                Value::Void => panic!("no value"),
            },
        }
    }
    out.finish().unwrap()
}

/// A `json` from its text.
pub fn json_of<'r>(cx: &mut NativeCx<'_, 'r>, text: &str) -> Owned<'r> {
    let mut findings = Findings::new();
    let read = json::read_value(cx, 0, text.as_bytes(), &mut findings);
    let shown = text.get(..80).unwrap_or(text);
    let read = read.unwrap_or_else(|e| panic!("{shown}: {e:?}"));
    read.unwrap_or_else(|| panic!("{shown}: {:?}", told(&mut findings.problems)))
}

/// The encoding of a `json`, by its own hook.
pub fn text_of_json<'r>(cx: &mut NativeCx<'_, 'r>, v: Owned<'r>) -> String {
    match cx.write_owned(v, Format::Json, Output::new()) {
        WriteStep::Done(out) => String::from_utf8(out.into_bytes()).unwrap(),
        step => panic!("{step:?}"),
    }
}

/// Writes out a value of the type `ty`.
pub fn see<'r>(cx: &mut NativeCx<'_, 'r>, world: &'r World, ty: &T, v: &Value<'r>) -> V {
    let (inner, _, _) = ty.parts();
    let v = match v {
        Value::Void => panic!("no value"),
        Value::Null => return V::Null,
        Value::Obj(o) => o,
        Value::Scalar(s) => {
            return match (inner, *s) {
                (T::Bool, Scalar::Bool(b)) => V::Bool(b),
                (T::Int, Scalar::Int(n)) => V::Int(n),
                (T::Decimal, Scalar::Decimal(Decimal(n))) => V::Decimal(n),
                (T::Float, Scalar::Float(x)) => float(x),
                (_, s) => {
                    let mut out = TextBuilder::new();
                    let desc = &world.descs[world.desc(inner)];
                    assert!(form::write(desc, Item::Scalar(s), None, &mut out));
                    text(out.finish().unwrap())
                }
            };
        }
    };
    let val = v.val();
    match inner {
        T::Str | T::IdStr => text(val.str().or(val.bytes().map(utf8)).unwrap()),
        T::Secret => text(val.reveal().unwrap()),
        T::Path | T::Url => text(text_of(val).unwrap()),
        T::Bytes => V::Bytes(val.bytes().unwrap().to_vec()),
        T::Json => V::Json(text_of_json(cx, v.clone())),
        T::List(t) => {
            let one = |i| see(cx, world, t, &item(val.list_get(i).unwrap(), v.own_elem(i)));
            V::List((0..val.list_len().unwrap()).map(one).collect())
        }
        T::Map(k, t) => {
            let mut at = MapCursor::START;
            let mut entries = Vec::new();
            while let Some((key, value)) = map_entry_owned(v, &mut at) {
                entries.push((see(cx, world, k, &key), see(cx, world, t, &value)));
            }
            V::Map(entries)
        }
        T::Named(name) => {
            let mut all = |fields: &[F]| -> Vec<V> {
                let one = |(i, f): (usize, &F)| match val.field_present(i) {
                    Some(false) => V::Absent,
                    _ => see(
                        cx,
                        world,
                        &f.ty,
                        &item(val.field(i).unwrap(), v.own_field(i)),
                    ),
                };
                fields.iter().enumerate().map(one).collect()
            };
            match (world.declaration(name), val.desc().kind()) {
                (Of::Cases(cases), Kind::Case { index, .. }) => {
                    let index = *index as usize;
                    V::Case(index, all(&cases[index].1))
                }
                (Of::Record(fields) | Of::Error(_, fields), _) => V::Fields(all(fields)),
                _ => panic!("not a {name}"),
            }
        }
        ty => panic!("{ty:?} is not written out"),
    }
}

fn utf8(b: &[u8]) -> &str {
    std::str::from_utf8(b).unwrap()
}

fn item<'r>(item: Item<'_>, owned: Option<Owned<'r>>) -> Value<'r> {
    match (item, owned) {
        (Item::Null, _) => Value::Null,
        (Item::Scalar(s), _) => Value::Scalar(s),
        (Item::Obj(_), Some(o)) => Value::Obj(o),
        (Item::Obj(_), None) => panic!("an object that nobody can keep"),
    }
}

/// What came of reading.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Got {
    /// The value, if there is one.
    pub value: Option<V>,
    /// Field, code and message of each problem.
    pub problems: Vec<(String, &'static str, String)>,
    /// The path, the key and the table of each `id`.
    pub ids: Vec<(String, String, u32)>,
    pub refused: Option<NotJson>,
    /// The kind and the message of a fault, or any other failure.
    pub failed: Option<String>,
    /// The functions that were called.
    pub calls: Vec<u32>,
}

impl Got {
    /// The field and the code of each problem.
    pub fn codes(&self) -> Vec<(&str, &str)> {
        assert_eq!((&self.refused, &self.failed), (&None, &None));
        if !self.problems.is_empty() {
            assert_eq!(self.value, None, "a value beside problems");
        }
        self.problems.iter().map(|p| (&*p.0, p.1)).collect()
    }

    /// The value of a reading without problems.
    pub fn good(self) -> V {
        let Some(value) = self.value else {
            panic!("no value: {self:?}")
        };
        value
    }
}

/// Field, code and message of each problem.
pub fn told(problems: &mut Problems<'_>) -> Vec<(String, &'static str, String)> {
    let all = problems.in_order().iter();
    let one =
        |p: &ryo_codec::text::Problem<'_>| (p.field(), p.code().name(), p.message().into_owned());
    all.map(one).collect()
}

pub fn show_failure(f: &Failure<'_>) -> String {
    match f {
        Failure::Fault(f) => format!("{:?}: {}", f.kind, f.message),
        Failure::Error(e) => format!("error {}", e.val().desc().name()),
        Failure::Signal(s) => format!("{s:?}"),
    }
}

/// Finishes a draft to its end, however often it waits.
pub fn complete<'r>(
    cx: &mut NativeCx<'_, 'r>,
    programs: &Rc<dyn Programs<'r> + 'r>,
    step: Step<'r>,
) -> Result<Finished<'r>, Failure<'r>> {
    let mut step = step;
    loop {
        step = match step {
            Step::Done(finished) => return Ok(finished),
            Step::Failed(failure) => return Err(failure),
            Step::Waiting(pending) => finish(pending.wait()).go_on(cx, &**programs),
        }
    }
}

/// Reads `json` as a `ty`, to the end.
pub fn read(world: &World, ty: &T, boundary: Boundary, json: impl AsRef<[u8]>) -> Got {
    inside_and(world, None, |cx, world, programs, calls| {
        let mut findings = Findings::new();
        let program = world.program(ty);
        let draft = json::read(cx, program, boundary, 0, json.as_ref(), &mut findings);
        let mut got = Got::default();
        let draft = match draft {
            Ok(draft) => draft,
            Err(refused) => {
                assert!(findings.problems.is_empty() && findings.ids.is_empty());
                match refused {
                    Refused::NotJson(reason) => got.refused = Some(reason),
                    Refused::Fault(f) => got.failed = Some(show_failure(&Failure::Fault(f))),
                }
                return got;
            }
        };
        for id in &findings.ids {
            let key = match &id.key {
                Value::Scalar(Scalar::Int(n)) => n.to_string(),
                Value::Scalar(s) => format!("{s:?}"),
                Value::Obj(o) => o.val().str().unwrap().to_owned(),
                key => panic!("{key:?}"),
            };
            got.ids.push((id.position.path(), key, id.table.0));
        }
        let step = draft.finish(cx, &**programs, findings.problems);
        match complete(cx, programs, step) {
            Ok(mut finished) => {
                got.value = finished.value.map(|v| see(cx, world, ty, &v));
                got.problems = told(&mut finished.problems);
            }
            Err(failure) => got.failed = Some(show_failure(&failure)),
        }
        got.calls = calls.borrow().clone();
        got
    })
}

/// Reads `json` as a `ty` of a world that has nothing else.
pub fn read_as(ty: T, boundary: Boundary, json: impl AsRef<[u8]>) -> Got {
    read(&World::new([], [ty.clone()]), &ty, boundary, json)
}

/// Reads a record with these fields.
pub fn read_fields(fields: impl Into<Vec<F>>, boundary: Boundary, json: &str) -> Got {
    let world = World::new([record("R", fields)], []);
    read(&world, &named("R"), boundary, json)
}

/// Goes on with a write until it ends. Says how often it waited.
pub fn written<'r>(
    cx: &mut NativeCx<'_, 'r>,
    step: WriteStep<'r>,
) -> (Result<String, String>, u32) {
    let (mut step, mut waits) = (step, 0);
    loop {
        step = match step {
            WriteStep::Done(out) => {
                return (Ok(String::from_utf8(out.into_bytes()).unwrap()), waits);
            }
            WriteStep::NoForm(_) => panic!("`write` never says this"),
            WriteStep::Failed(failure) => return (Err(show_failure(&failure)), waits),
            WriteStep::Waiting(pending) => {
                waits += 1;
                let next = finish(pending.wait());
                cx.go_on(next)
            }
        }
    }
}

/// The JSON of a value, or how writing it failed.
pub fn write(world: &World, ty: &T, boundary: Boundary, v: &V) -> Result<String, String> {
    inside(world, |cx, world, programs| {
        let v = make(cx, world, ty, v);
        let step = json::write(cx, programs, world.program(ty), boundary, v, Output::new());
        written(cx, step).0
    })
}

/// The JSON of a value of a world that has nothing else.
pub fn write_as(ty: T, v: V) -> Result<String, String> {
    write(&World::new([], [ty.clone()]), &ty, Boundary::Response, &v)
}

/// Bodies of two bytes: how often writing waits, and an [`End`].
static SLOW_HOOKS: OwnerHooks = OwnerHooks::slots().with_write(write_slow);

/// A type with a body that nobody writes.
static MUTE_HOOKS: OwnerHooks = OwnerHooks::slots();

/// Writes a string that says which format was asked for, after as many waits
/// as the value says. It keeps the value while it waits.
fn write_slow<'r>(
    _: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    format: Format,
    out: Output,
) -> WriteStep<'r> {
    let left = v.val().body_bytes().unwrap()[0];
    wait_and_write(v, format, out, left)
}

fn wait_and_write<'r>(v: Owned<'r>, format: Format, mut out: Output, left: u8) -> WriteStep<'r> {
    if left > 0 {
        return WriteStep::wait(async move {
            Wait(1).await;
            WriteNext::new(move |_| wait_and_write(v, format, out, left - 1))
        });
    }
    let end = v.val().body_bytes().unwrap()[1];
    if end == End::Text as u8 {
        out.push_str(match format {
            Format::Json => r#""for json""#,
            Format::Column => r#""for a column""#,
            _ => r#""for something else""#,
        });
    } else if end == End::Garbage as u8 {
        out.push_str("{no json");
    } else if end == End::Two as u8 {
        out.push_str("1 2");
    } else if end == End::Again as u8 {
        out.push_str(r#"{"a":1,"a":1}"#);
    } else if end == End::Nothing as u8 {
        // It says that it is done, and is not.
    } else if end == End::NoForm as u8 {
        return WriteStep::NoForm(out);
    } else {
        let fault = Fault::new(FaultKind::Internal, "the hook gave up");
        return WriteStep::Failed(Failure::Fault(fault));
    }
    WriteStep::Done(out)
}

/// The write that waits in `step`.
pub fn waiting(step: WriteStep<'_>) -> PendingWrite<'_> {
    match step {
        WriteStep::Waiting(pending) => pending,
        step => panic!("this waits: {step:?}"),
    }
}

/// Calls a native to its end. Says how often that waited.
pub fn call<'r, N: Native>(
    cx: &mut NativeCx<'_, 'r>,
    args: &[Value<'r>],
    types: CallTypes<'_>,
) -> (Result<Value<'r>, Failure<'r>>, u32) {
    let args: Vec<_> = args.iter().map(CallArg::value).collect();
    let mut called = cx.call_native_with::<N>(&args, types).unwrap();
    let mut waits = 0;
    loop {
        match called {
            Called::Done(v) => return (Ok(v), waits),
            Called::Failed(failure) => return (Err(failure), waits),
            Called::Waiting(call) => {
                waits += 1;
                let resumed = finish(call.wait());
                called = cx.resume(resumed);
            }
        }
    }
}

/// The service that lends the programs of a lasting world.
pub fn service(world: &'static World) -> Option<ImagePrograms> {
    Some(ImagePrograms(Rc::new(Lasting(world))))
}

/// A `Tree` of this depth, whose JSON is `{"sub":…{"sub":{}}…}`, of a world
/// that declares `Tree` as a record with an optional `sub`.
pub fn tree<'r>(cx: &mut NativeCx<'_, 'r>, world: &'r World, depth: usize) -> Value<'r> {
    let desc = &world.descs[world.desc(&named("Tree"))];
    let mut out = NewObj::fields(cx, desc).unwrap();
    out.set_absent(0).unwrap();
    let mut tree = out.finish().unwrap();
    for _ in 1..depth {
        let mut out = NewObj::fields(cx, desc).unwrap();
        out.set(0, tree).unwrap();
        tree = out.finish().unwrap();
    }
    Value::Obj(tree)
}

/// What [`tree`] is as JSON.
pub fn tree_json(depth: usize) -> String {
    [r#"{"sub":"#.repeat(depth - 1), "}".repeat(depth - 1)].join("{}")
}

/// The type of [`tree`].
pub fn tree_decl() -> Decl {
    record("Tree", [opt("sub", named("Tree"))])
}

/// Runs `f` on a thread with little stack. What recurses by the depth or the
/// length of its input ends there.
pub fn on_little_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(512 << 10);
    thread.spawn(f).unwrap().join().unwrap();
}
