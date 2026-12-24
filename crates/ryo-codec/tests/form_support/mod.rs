//! What the tests of `ryo_codec::text` and `ryo_codec::form` share: a world of
//! types with the codec programs that lowering would make for them, functions
//! whose answers are scripted, and values written out for comparison.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_codec::form::{self, Keys, Pairs, Place, Refused};
use ryo_codec::text::location::{CLASS, PATH_HOOKS, URL_HOOKS, text_of};
use ryo_codec::text::{Draft, Findings, Finished, Image, Problems, Program, ReadId, Step};
use ryo_plan::codec::{
    Boundary, Case, Check, CodecPlan, Field, Limit, Node, Number, Presence, Shape,
};
use ryo_plan::common::{DefaultValue, Place as At, Ty};
use ryo_plan::id::{CodecId, ConstId, FuncId, TableId, TypeId};
use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    Completion, Failure, Fault, FaultKind, Item, NativeCx, NewObj, Owned, SignalKind, Val, Value,
};
use ryo_rt::coll::{MAP_HOOKS, MapRef};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, OpaqueClass, OwnerHooks, Ret, TyRef,
};
use ryo_rt::handle::{Resource, new_object, with_resource};
use ryo_rt::layout::{Decimal, Scalar, Word};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::literal::Patterns;
use ryo_rt::text::{Pattern, TextBuilder, value};

pub mod random;

/// A type as a program's author writes it.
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
    Html,
    Json,
    /// A plain enum with these cases.
    Choice(Vec<&'static str>),
    /// An `id` of this table, whose key is generated, a `str` or an `int`.
    Id(&'static str),
    IdStr(&'static str),
    IdInt(&'static str),
    Path,
    Url,
    File,
    List(Box<T>),
    /// A map with keys of the type `str`.
    Map(Box<T>),
    /// The record of this name.
    Rec(String),
    /// The enum with payloads of this name, which is declared as a record is:
    /// each field is a case with one value.
    Sum(String),
    Null(Box<T>),
    With(Box<T>, Vec<Check>),
}

impl T {
    pub fn list(self) -> T {
        T::List(Box::new(self))
    }

    pub fn null(self) -> T {
        T::Null(Box::new(self))
    }

    pub fn with(self, checks: impl Into<Vec<Check>>) -> T {
        T::With(Box::new(self), checks.into())
    }

    pub fn rec(name: impl Into<String>) -> T {
        T::Rec(name.into())
    }
}

/// `low..=high` of an `int`.
pub fn within(low: i64, high: i64) -> Check {
    Check::Limit(Limit::Range {
        low: Some(Number::Int(low)),
        high: Some(Number::Int(high)),
        below: false,
    })
}

/// A length from `low` up to `high`.
pub fn count(low: u64, high: Option<u64>) -> Check {
    Check::Limit(Limit::Count { low, high })
}

pub fn scale(digits: u8) -> Check {
    Check::Limit(Limit::Scale(digits))
}

/// A field of a declared record.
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

/// A declared record.
#[derive(Clone, PartialEq, Debug)]
pub struct Decl {
    pub name: String,
    pub fields: Vec<F>,
    /// Its invariants: a function and the message.
    pub requires: Vec<(u32, String)>,
    /// Whether its nodes stand where it is used, instead of in a program of
    /// its own. Not for one that contains itself.
    pub inline: bool,
    /// Whether it is an enum with payloads.
    pub sum: bool,
}

pub fn decl(name: impl Into<String>, fields: impl Into<Vec<F>>) -> Decl {
    Decl {
        name: name.into(),
        fields: fields.into(),
        requires: Vec::new(),
        inline: false,
        sum: false,
    }
}

impl Decl {
    pub fn require(mut self, function: u32, message: &str) -> Decl {
        self.requires.push((function, message.to_owned()));
        self
    }

    pub fn inline(mut self) -> Decl {
        self.inline = true;
        self
    }

    pub fn sum(mut self) -> Decl {
        self.sum = true;
        self
    }
}

/// What a constant is, or what a function answers.
#[derive(Clone, Debug)]
pub enum Answer {
    Scalar(Scalar),
    Str(&'static str),
    Null,
    Fault(&'static str),
    Signal,
    /// The answer after the task has waited so many times.
    After(u32, Box<Answer>),
}

pub fn yes() -> Answer {
    Answer::Scalar(Scalar::Bool(true))
}

pub fn no() -> Answer {
    Answer::Scalar(Scalar::Bool(false))
}

pub fn int(n: i64) -> Answer {
    Answer::Scalar(Scalar::Int(n))
}

/// What was uploaded, by its number.
struct Upload(u32);

impl Resource for Upload {
    fn close(self: Box<Self>) {}
}

/// Types, and the codec programs of all declared records and of the roots.
pub struct World {
    pub descs: DescTable,
    pub codecs: Vec<CodecPlan>,
    decls: Vec<Decl>,
    types: BTreeMap<String, DescId>,
    pub constants: Vec<Answer>,
    /// The closure descriptor and the answers of each function. The last
    /// answer is given again.
    functions: Vec<(DescId, Vec<Answer>)>,
    pub patterns: Vec<Pattern>,
}

struct Builder {
    b: DescBuilder,
    decls: Vec<Decl>,
    types: BTreeMap<String, DescId>,
}

impl Builder {
    fn known(&mut self, key: String, make: impl FnOnce(&mut Builder) -> DescId) -> DescId {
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
            T::Html => DescId::HTML,
            T::Json => DescId::JSON,
            T::Choice(cases) => {
                let cases: Box<[Box<str>]> = cases.iter().map(|c| (*c).into()).collect();
                self.known(key(ty), |b| b.b.add("Choice", Kind::PlainEnum { cases }))
            }
            T::Id(table) => self.id(table, IdKey::Generated),
            T::IdStr(table) => self.id(table, IdKey::Declared(DescId::STR)),
            T::IdInt(table) => self.id(table, IdKey::Declared(DescId::INT)),
            T::Path => self.opaque("Path", CLASS, &PATH_HOOKS),
            T::Url => self.opaque("Url", CLASS, &URL_HOOKS),
            T::File => self.known("Upload".to_owned(), |b| {
                let class = OpaqueClass::Handle;
                b.b.add("Upload", Kind::Opaque { class })
            }),
            T::List(t) => {
                let elem = self.desc(t);
                self.known(key(ty), |b| b.b.add("list", Kind::List { elem }))
            }
            T::Map(t) => {
                let value = self.desc(t);
                self.known(key(ty), |b| {
                    let key = TyRef::of(DescId::STR);
                    let id = b.b.add("map", Kind::Map { key, value });
                    b.b.set_hooks(id, &MAP_HOOKS).unwrap();
                    id
                })
            }
            T::Rec(name) | T::Sum(name) => self.types[name],
        };
        TyRef::of(id)
    }

    fn id(&mut self, table: &str, key: IdKey) -> DescId {
        self.known(format!("id {table} {key:?}"), |b| {
            let table = table.into();
            b.b.add("id", Kind::Id { table, key })
        })
    }

    fn opaque(&mut self, name: &str, class: OpaqueClass, hooks: &'static OwnerHooks) -> DescId {
        self.known(name.to_owned(), |b| {
            let id = b.b.add(name, Kind::Opaque { class });
            b.b.set_hooks(id, hooks).unwrap();
            id
        })
    }

    fn field(&mut self, f: &F) -> FieldDecl {
        let ty = self.desc(&f.ty);
        match f.presence {
            Presence::Optional => FieldDecl::optional(&*f.name, ty),
            _ => FieldDecl::new(&*f.name, ty),
        }
    }
}

/// The name under which the descriptor of a type is kept.
fn key(ty: &T) -> String {
    match ty {
        T::With(t, _) => key(t),
        T::List(t) => format!("[{}]", key(t)),
        T::Map(t) => format!("map {}", key(t)),
        T::Null(t) => format!("{}?", key(t)),
        ty => format!("{ty:?}"),
    }
}

impl World {
    /// A world with these records and a program for each of the roots, after
    /// those of the records. `functions` have a result each, and the type of
    /// their parameter if they have one.
    pub fn new(decls: Vec<Decl>, roots: &[T], functions: Vec<(Option<T>, T)>) -> World {
        let mut b = Builder {
            b: DescBuilder::new(),
            decls: decls.clone(),
            types: BTreeMap::new(),
        };
        for d in &decls {
            let id = b.b.reserve(&*d.name);
            b.types.insert(d.name.clone(), id);
        }
        for d in &decls {
            let id = b.types[&d.name];
            let kind = if d.sum {
                let mut cases = Vec::new();
                for (index, f) in (0..).zip(&d.fields) {
                    let ty = b.desc(&f.ty);
                    let kind = Kind::Case {
                        parent: id,
                        index,
                        fields: [FieldDecl::new("value", ty)].into(),
                    };
                    cases.push(b.b.add(&*f.name, kind));
                }
                Kind::Enum {
                    cases: cases.into(),
                }
            } else {
                Kind::Record {
                    fields: d.fields.iter().map(|f| b.field(f)).collect(),
                    row_of: None,
                }
            };
            b.b.define(id, kind).unwrap();
        }
        for r in roots {
            b.desc(r);
        }
        let functions = functions
            .into_iter()
            .map(|(param, result)| {
                let function = Kind::Function {
                    params: param.iter().map(|p| b.desc(p)).collect(),
                    result: Ret::Value(b.desc(&result)),
                };
                let function = b.b.add("function", function);
                let captures = [].into();
                let closure = b.b.add("closure", Kind::Closure { function, captures });
                (closure, Vec::new())
            })
            .collect();
        let types = b.types;
        let mut world = World {
            descs: b.b.build().unwrap(),
            codecs: Vec::new(),
            decls: b.decls,
            types,
            constants: Vec::new(),
            functions,
            patterns: Vec::new(),
        };
        for d in &decls {
            let mut nodes = Vec::new();
            world.record(&mut nodes, d);
            world.codecs.push(plan(nodes));
        }
        for r in roots {
            let mut nodes = Vec::new();
            world.node(&mut nodes, r);
            world.codecs.push(plan(nodes));
        }
        world
    }

    /// The program of the root number `n`.
    pub fn root(&self, n: usize) -> CodecId {
        CodecId((self.decls.len() + n) as u32)
    }

    /// The fields of a declared record.
    pub fn fields(&self, name: &str) -> &[F] {
        &self.decls.iter().find(|d| d.name == *name).unwrap().fields
    }

    pub fn answers(mut self, function: u32, answers: impl Into<Vec<Answer>>) -> World {
        self.functions[function as usize].1 = answers.into();
        self
    }

    pub fn constants(mut self, constants: impl Into<Vec<Answer>>) -> World {
        self.constants = constants.into();
        self
    }

    pub fn patterns(mut self, patterns: &[&str]) -> World {
        self.patterns = patterns.iter().map(|p| Pattern::new(p).unwrap()).collect();
        self
    }

    fn ty(&self, ty: &T) -> Ty {
        let id = match ty {
            T::Null(t) => {
                return Ty {
                    nullable: true,
                    ..self.ty(t)
                };
            }
            T::With(t, _) => return self.ty(t),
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
            T::Html => DescId::HTML,
            T::Json => DescId::JSON,
            T::Id(t) => self.types[&format!("id {t} {:?}", IdKey::Generated)],
            T::IdStr(t) => self.types[&format!("id {t} {:?}", IdKey::Declared(DescId::STR))],
            T::IdInt(t) => self.types[&format!("id {t} {:?}", IdKey::Declared(DescId::INT))],
            T::Path => self.types["Path"],
            T::Url => self.types["Url"],
            T::File => self.types["Upload"],
            T::Rec(name) | T::Sum(name) => self.types[name],
            ty => self.types[&key(ty)],
        };
        Ty {
            id: TypeId(id.0),
            nullable: false,
        }
    }

    pub fn desc(&self, ty: &T) -> DescId {
        DescId(self.ty(ty).id.0)
    }

    /// Adds the nodes of a use of a type, and gives the number of the last.
    fn node(&self, nodes: &mut Vec<Node>, ty: &T) -> u32 {
        let (inner, nullable, checks) = parts(ty);
        let shape = match &inner {
            T::List(t) => Shape::List(self.node(nodes, t)),
            T::Map(t) => Shape::Map {
                key: self.node(nodes, &T::Str),
                value: self.node(nodes, t),
            },
            T::Id(t) | T::IdStr(t) | T::IdInt(t) => Shape::Id(table(t)),
            T::Rec(name) | T::Sum(name) => {
                let i = self.decls.iter().position(|d| d.name == *name).unwrap();
                let d = &self.decls[i];
                if d.inline {
                    let last = self.record(nodes, d);
                    let node = &mut nodes[last as usize];
                    node.ty.nullable = nullable;
                    let mut all = node.checks.to_vec();
                    all.extend(checks);
                    node.checks = all.into();
                    return last;
                }
                Shape::Program(CodecId(i as u32))
            }
            _ => Shape::Leaf,
        };
        let ty = Ty {
            nullable,
            ..self.ty(&inner)
        };
        nodes.push(Node {
            ty,
            shape,
            checks: checks.into(),
        });
        nodes.len() as u32 - 1
    }

    fn record(&self, nodes: &mut Vec<Node>, d: &Decl) -> u32 {
        let children: Vec<u32> = d.fields.iter().map(|f| self.node(nodes, &f.ty)).collect();
        let fields = (0..).zip(d.fields.iter().zip(children));
        let shape = if d.sum {
            let case = |(_, (f, node)): (u32, (&F, u32))| Case {
                name: (*f.name).into(),
                fields: [Field::required("value", 0, node)].into(),
            };
            Shape::Enum(fields.map(case).collect())
        } else {
            let field = |(i, (f, node)): (u32, (&F, u32))| Field {
                name: (*f.name).into(),
                field: i,
                node,
                presence: f.presence,
            };
            Shape::Record(fields.map(field).collect())
        };
        let require = |(test, message): &(u32, String)| Check::Require {
            test: FuncId(*test),
            message: (**message).into(),
        };
        nodes.push(Node {
            ty: Ty {
                id: TypeId(self.types[&d.name].0),
                nullable: false,
            },
            shape,
            checks: d.requires.iter().map(require).collect(),
        });
        nodes.len() as u32 - 1
    }
}

/// A type without the question marks and refinements around it.
fn parts(ty: &T) -> (T, bool, Vec<Check>) {
    match ty {
        T::Null(t) => {
            let (t, _, checks) = parts(t);
            (t, true, checks)
        }
        T::With(t, more) => {
            let (t, nullable, mut checks) = parts(t);
            checks.extend(more.iter().cloned());
            (t, nullable, checks)
        }
        t => (t.clone(), false, Vec::new()),
    }
}

pub fn table(name: &str) -> TableId {
    TableId(name.len() as u32)
}

fn plan(nodes: Vec<Node>) -> CodecPlan {
    CodecPlan {
        nodes: nodes.into(),
        place: At::new("test.ryo", 0, 0),
    }
}

/// The world as an image, for one region.
pub struct Img<'w, 'r> {
    world: &'w World,
    constants: Vec<Value<'r>>,
    functions: Vec<Owned<'r>>,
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

fn made<'r>(cx: &mut NativeCx<'_, 'r>, answer: &Answer) -> Value<'r> {
    match answer {
        Answer::Scalar(s) => Value::Scalar(*s),
        Answer::Str(s) => Value::Obj(value::new_str(cx, s).unwrap()),
        Answer::Null => Value::Null,
        answer => panic!("{answer:?} is no value"),
    }
}

impl<'r> Image<'r> for Img<'_, 'r> {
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

/// The plans alone, to prepare a program without a region.
pub struct Plans<'w>(pub &'w World);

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

impl World {
    pub fn program(&self, id: CodecId) -> Result<Program, Fault> {
        Program::prepare(&Plans(self), &self.descs, id)
    }
}

/// A future that is ready when it is polled for the `n`th time after the
/// first.
struct Wait(u32);

impl Future for Wait {
    type Output = ();

    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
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

/// Which functions were called, in order, with the words of their arguments.
pub type Calls = Rc<RefCell<Vec<(u32, Vec<Word>)>>>;

/// Runs `f` with a context whose functions answer as scripted, and with what
/// is there before the region is. All that `f` made is gone afterwards.
pub fn within_region_of<P, R>(
    world: &World,
    program: &P,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &'r P) -> R,
) -> R {
    with_programs(world, program, |cx, _, _, program| f(cx, program))
}

/// The same, and with the image, in which every program finds what it takes.
pub fn with_programs<P, R>(
    world: &World,
    programs: &P,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &Img<'_, 'r>, &Calls, &'r P) -> R,
) -> R {
    let region = Region::new();
    let result = in_region(world, &region, |cx, image, calls| {
        f(cx, image, calls, programs)
    });
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    result
}

/// The same with the program `id`, made ready, and all that it takes.
pub fn with_program<R>(
    world: &World,
    id: CodecId,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &Img<'_, 'r>, &Calls, &'r Program) -> R,
) -> R {
    let program = world
        .program(id)
        .unwrap_or_else(|f| panic!("{}", f.message));
    with_programs(world, &program, f)
}

fn in_region<'r, R>(
    world: &'r World,
    region: &'r Region,
    f: impl FnOnce(&mut NativeCx<'_, 'r>, &Img<'_, 'r>, &Calls) -> R,
) -> R {
    let calls = Calls::default();
    let mut plain = TestHost::over(region, &world.descs);
    let mut cx = NativeCx::new(&mut plain);
    // What the functions answer has to be made before: a callee has no
    // context.
    let mut scripts = Vec::new();
    let mut functions = Vec::new();
    for (i, (closure, answers)) in (0..).zip(&world.functions) {
        let closure = NewObj::closure(&mut cx, &world.descs[*closure], i).unwrap();
        functions.push(closure.finish().unwrap());
        let mut script = Vec::new();
        for answer in answers {
            let (waits, answer) = match answer {
                Answer::After(n, answer) => (Some(*n), &**answer),
                answer => (None, answer),
            };
            let outcome = match answer {
                Answer::Fault(m) => Err(Some(*m)),
                Answer::Signal => Err(None),
                answer => Ok(made(&mut cx, answer)),
            };
            script.push((waits, outcome));
        }
        scripts.push((0, script));
    }
    let image = Img {
        world,
        constants: world.constants.iter().map(|a| made(&mut cx, a)).collect(),
        functions,
    };
    let log = calls.clone();
    let call = move |function: Val<'_>, args: &[Word]| {
        let i = function.closure_function().unwrap();
        log.borrow_mut().push((i, args.to_vec()));
        let (next, script) = &mut scripts[i as usize];
        assert!(!script.is_empty(), "function {i} was not to be called");
        let (waits, outcome) = &script[(*next).min(script.len() - 1)];
        *next += 1;
        let outcome = match outcome {
            Ok(v) => Ok(again(v)),
            Err(Some(m)) => Err(Failure::Fault(Fault::new(FaultKind::Internal, *m))),
            Err(None) => Err(Failure::Signal(SignalKind::Cancel)),
        };
        match (waits, outcome) {
            (None, Ok(v)) => TestReply::Done(v),
            (None, Err(f)) => TestReply::Failed(f),
            (Some(n), outcome) => {
                let n = *n;
                TestReply::Waiting(Box::pin(async move {
                    Wait(n).await;
                    match outcome {
                        Ok(v) => Completion::Ready(v),
                        Err(f) => Completion::Failed(f),
                    }
                }))
            }
        }
    };
    let mut host = TestHost::over(region, &world.descs)
        .with_service(Patterns::new(&world.patterns))
        .with_call(Box::new(call));
    let mut cx = NativeCx::new(&mut host);
    f(&mut cx, &image, &calls)
}

/// Finishes a draft to its end, however often it waits.
pub fn complete<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &dyn Image<'r>,
    draft: Draft<'r>,
    problems: Problems<'r>,
) -> Result<Finished<'r>, Failure<'r>> {
    let mut step = draft.finish(cx, image, problems);
    loop {
        step = match step {
            Step::Done(finished) => return Ok(finished),
            Step::Failed(failure) => return Err(failure),
            Step::Waiting(pending) => finish(pending.wait()).go_on(cx, image),
        }
    }
}

/// What came of reading a form.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Got {
    /// The value, written out, if there is one.
    pub value: Option<String>,
    /// Field, code and message of each problem.
    pub problems: Vec<(String, &'static str, String)>,
    /// The path and the key of each `id`, with the number of its table.
    pub ids: Vec<(String, String, u32)>,
    /// What went wrong as a whole.
    pub refused: Option<String>,
    /// Whether it is absent and has a default.
    pub absent: bool,
    /// The functions that were called.
    pub calls: Vec<u32>,
}

impl Got {
    /// The field and the code of each problem.
    pub fn codes(&self) -> Vec<(&str, &'static str)> {
        self.problems.iter().map(|p| (&*p.0, p.1)).collect()
    }

    /// The value of a reading without problems.
    pub fn good(&self) -> &str {
        assert!(self.refused.is_none(), "refused: {self:?}");
        assert!(self.problems.is_empty(), "problems: {self:?}");
        self.value.as_deref().expect("no value")
    }
}

/// The file number `n` of a test.
pub fn file<'r>(region: &'r Region, world: &'r World, n: u32) -> Option<Owned<'r>> {
    let desc = &world.descs[*world.types.get("Upload")?];
    let host = RegionHost::new(region, &world.descs);
    new_object(&host, desc, Box::new(Upload(n))).ok()
}

/// Reads `pairs` by the program `id` to the end.
pub fn read_pairs(world: &World, id: CodecId, place: Place<'_>, pairs: &Pairs<'_>) -> Got {
    read_and(world, id, place, pairs, |_, _| ())
}

/// The same; what is finished is shown to `f` before it goes.
pub fn read_and(
    world: &World,
    id: CodecId,
    place: Place<'_>,
    pairs: &Pairs<'_>,
    f: impl FnOnce(&Program, &Finished<'_>),
) -> Got {
    let program = match world.program(id) {
        Ok(program) => program,
        Err(fault) => {
            return Got {
                refused: Some(fault.message.to_string()),
                ..Got::default()
            };
        }
    };
    let name = match place.keys {
        Keys::Fields => String::new(),
        Keys::Named { name, .. } => name.to_owned(),
    };
    let region = Region::new();
    let got = in_region(world, &region, |cx, image, calls| {
        let files: Vec<_> = (0..4).map(|n| file(&region, world, n)).collect();
        let mut files = |n: u32| files.get(n as usize).cloned().flatten();
        let place = Place {
            input: place.input,
            boundary: place.boundary,
            keys: match place.keys {
                Keys::Fields => Keys::Fields,
                Keys::Named { default, .. } => Keys::Named {
                    name: &name,
                    default,
                },
            },
        };
        let mut findings = Findings::new();
        let refused = |e: String| Got {
            refused: Some(e),
            ..Got::default()
        };
        let draft = match form::read(cx, &program, place, pairs, &mut files, &mut findings) {
            Ok(Some(draft)) => draft,
            Ok(None) => {
                return Got {
                    absent: true,
                    ..Got::default()
                };
            }
            Err(Refused::BadRequest(e)) => return refused(format!("{e:?}")),
            Err(Refused::Fault(f)) => return refused(f.message.to_string()),
        };
        let Findings { problems, ids } = findings;
        let mut got = match complete(cx, image, draft, problems) {
            Ok(finished) => {
                f(&program, &finished);
                outcome(finished)
            }
            Err(Failure::Fault(f)) => refused(f.message.to_string()),
            Err(f) => refused(format!("{f:?}")),
        };
        got.ids = ids.iter().map(show_id).collect();
        got.calls = calls.borrow().iter().map(|c| c.0).collect();
        got
    });
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    got
}

pub fn outcome(mut finished: Finished<'_>) -> Got {
    Got {
        value: finished.value.as_ref().map(show_value),
        problems: told(&mut finished.problems),
        ..Got::default()
    }
}

/// Field, code and message of each problem.
pub fn told(problems: &mut Problems<'_>) -> Vec<(String, &'static str, String)> {
    let one =
        |p: &ryo_codec::text::Problem<'_>| (p.field(), p.code().name(), p.message().into_owned());
    problems.in_order().iter().map(one).collect()
}

pub fn show_id(id: &ReadId<'_>) -> (String, String, u32) {
    (id.position.path(), show_value(&id.key), id.table.0)
}

pub fn show_value(v: &Value<'_>) -> String {
    match v {
        Value::Void => "void".into(),
        Value::Null => "null".into(),
        Value::Scalar(s) => show(Item::Scalar(*s)),
        Value::Obj(o) => show(Item::Obj(o.val())),
    }
}

/// A value, written out in a way that keeps all differences.
pub fn show(item: Item<'_>) -> String {
    let v = match item {
        Item::Null => return "null".into(),
        Item::Scalar(Scalar::Decimal(Decimal(d))) => return format!("{d}e-18"),
        Item::Scalar(Scalar::Uuid(u)) => return format!("{u:?}"),
        Item::Scalar(s) => {
            let mut out = TextBuilder::new();
            match s {
                Scalar::Float(x) => out.float(x),
                Scalar::Int(n) => out.int(n),
                Scalar::Bool(b) => out.bool(b),
                Scalar::Enum(n) => return format!("case {n}"),
                s => return format!("{s:?}"),
            };
            return out.finish().unwrap().to_owned();
        }
        Item::Obj(v) => v,
    };
    if let Some(s) = v.str() {
        return format!("{s:?}");
    }
    if let Some(s) = v.reveal() {
        return format!("secret {s:?}");
    }
    if let Some(s) = text_of(v) {
        return format!("<{s}>");
    }
    match v.desc().kind() {
        Kind::Record { fields, .. } | Kind::Case { fields, .. } => {
            let mut out = String::from("{");
            for (i, f) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let shown = match v.field_present(i) {
                    Some(false) => "absent".into(),
                    _ => show(v.field(i).unwrap()),
                };
                out.push_str(&format!("{}: {shown}", f.name));
            }
            out + "}"
        }
        Kind::List { .. } => {
            let items = (0..v.list_len().unwrap()).map(|i| show(v.list_get(i).unwrap()));
            format!("[{}]", items.collect::<Vec<_>>().join(", "))
        }
        Kind::Map { .. } => {
            let map = MapRef::of(v).unwrap();
            let items = map.iter().map(|(k, v)| format!("{}: {}", show(k), show(v)));
            format!("map[{}]", items.collect::<Vec<_>>().join(", "))
        }
        Kind::Opaque { .. } => {
            let n = with_resource(v, |u: &mut Upload| u.0);
            format!("file {}", n.expect("a file"))
        }
        kind => format!("{kind:?}"),
    }
}

/// A body whose keys are the fields of the record.
pub const BODY: Place<'static> = Place {
    input: 0,
    boundary: Boundary::Form,
    keys: Keys::Fields,
};

/// A query string whose keys are the fields of the record.
pub const QUERY: Place<'static> = Place {
    input: 0,
    boundary: Boundary::Query,
    keys: Keys::Fields,
};

/// One input of a query string.
pub fn named(name: &str, default: bool) -> Place<'_> {
    Place {
        input: 0,
        boundary: Boundary::Query,
        keys: Keys::Named { name, default },
    }
}

/// Reads urlencoded text by the root number `n`.
pub fn read(world: &World, n: usize, place: Place<'_>, text: &str) -> Got {
    match Pairs::strict(text.as_bytes()) {
        Ok(pairs) => read_pairs(world, world.root(n), place, &pairs),
        Err(e) => Got {
            refused: Some(format!("{e:?}")),
            ..Got::default()
        },
    }
}

/// Reads the body of a form with these fields, without defaults and
/// invariants.
pub fn body(fields: impl Into<Vec<F>>, text: &str) -> Got {
    let world = World::new(vec![decl("R", fields)], &[T::rec("R")], vec![]);
    read(&world, 0, BODY, text)
}

/// Reads a query string with these fields, without defaults and invariants.
pub fn query(fields: impl Into<Vec<F>>, text: &str) -> Got {
    let world = World::new(vec![decl("R", fields)], &[T::rec("R")], vec![]);
    read(&world, 0, QUERY, text)
}
