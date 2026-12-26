//! The codec programs of some types, as an image lends them to `Json` and to
//! `to_json`.

use std::rc::Rc;
use std::sync::LazyLock;

use ryo_codec::json::{ImagePrograms, Lend, Programs};
use ryo_codec::text::{Image, Program};
use ryo_plan::codec::{CodecPlan, Field, Node, Shape};
use ryo_plan::common::{Place, Ty};
use ryo_plan::id::{CodecId, ConstId, FuncId, TableId, TypeId};
use ryo_rt::abi::{CallArg, CallTypes, Called, Failure, Fault, Native, NativeCx, Owned, Value};
use ryo_rt::desc::{DescId, Direction, Ret, TypeDesc};

use ryo_rt::abi::testing::TestHost;
use ryo_web::markup::natives::Json;

use super::{At, T, V, World, every_type, finish, list, text};

/// The table of all types of the tests, with programs for some of them.
pub static CODECS: LazyLock<Codecs> = LazyLock::new(|| {
    let encoded = [
        T::Str,
        T::Int,
        T::Float,
        T::Bool,
        T::Slow,
        T::Html,
        list(T::Str),
        list(T::Slow),
        list(T::Tree),
        list(T::Card),
    ];
    let world = World::new(every_type().chain(encoded.clone()));
    Codecs::new(world, encoded)
});

/// A context over the region of `at` that has the programs of [`CODECS`], whose
/// types `at` must have.
pub fn with_programs<'r, R>(at: At<'r>, f: impl FnOnce(&mut NativeCx<'_, 'r>) -> R) -> R {
    let host = TestHost::over(at.region, &at.world.descs);
    let mut host = host.with_service(CODECS.service());
    f(&mut NativeCx::new(&mut host))
}

/// What `Json` makes.
pub fn script<'r>(at: At<'r>, id: &str, ty: &T, v: &V) -> Owned<'r> {
    let args = [at.make(&T::Str, &text(id)), at.make(ty, v)];
    let called = with_programs(at, |cx| {
        call::<Json>(cx, at.world, ty, &args, DescId::HTML).0
    });
    match called {
        Ok(Value::Obj(v)) => v,
        other => panic!("{other:?}"),
    }
}

/// A table of types, and a program for each of some of them.
pub struct Codecs {
    pub world: World,
    plans: Vec<CodecPlan>,
    programs: Vec<(DescId, Program)>,
}

impl Codecs {
    pub fn new(world: World, types: impl IntoIterator<Item = T>) -> Codecs {
        let mut codecs = Codecs {
            world,
            plans: Vec::new(),
            programs: Vec::new(),
        };
        let types: Vec<_> = types.into_iter().collect();
        for ty in &types {
            let mut nodes = Vec::new();
            codecs.node(&mut nodes, ty);
            codecs.plans.push(CodecPlan {
                nodes: nodes.into(),
                place: Place::new("park.ryo", 1, 0),
            });
        }
        for (i, ty) in (0..).zip(&types) {
            let program = Program::prepare(&Plans(&codecs), &codecs.world.descs, CodecId(i));
            let program = program.unwrap_or_else(|f| panic!("{ty:?}: {}", f.message));
            codecs.programs.push((codecs.world.ty(ty).desc, program));
        }
        codecs
    }

    /// Adds the nodes of a type, and gives the number of the last.
    fn node(&self, nodes: &mut Vec<Node>, ty: &T) -> u32 {
        let inner = match ty {
            T::Null(t) => t,
            ty => ty,
        };
        let shape = match inner {
            T::List(t) => Shape::List(self.node(nodes, t)),
            T::Id | T::IdStr | T::IdInt => Shape::Id(TableId(0)),
            T::Tree | T::Card => {
                let fields = match inner {
                    T::Tree => [("species", T::Str), ("height", T::Int)],
                    _ => [("title", T::Str), ("body", T::Html)],
                };
                let fields = (0..).zip(fields).map(|(i, (name, ty))| {
                    let node = self.node(nodes, &ty);
                    Field::required(name, i, node)
                });
                Shape::Record(fields.collect())
            }
            _ => Shape::Leaf,
        };
        let of = self.world.ty(ty);
        let ty = Ty {
            id: TypeId(of.desc.0),
            nullable: of.nullable,
        };
        nodes.push(Node::new(ty, shape));
        nodes.len() as u32 - 1
    }

    /// The service by which a native finds these programs.
    pub fn service(&'static self) -> ImagePrograms {
        ImagePrograms(Rc::new(Lasting(self)))
    }
}

struct Plans<'w>(&'w Codecs);

impl<'r> Image<'r> for Plans<'_> {
    fn codec(&self, id: CodecId) -> Option<&CodecPlan> {
        self.0.plans.get(id.0 as usize)
    }

    fn constant(&self, _: ConstId) -> Option<Value<'r>> {
        None
    }

    fn function(&self, _: FuncId) -> Option<Owned<'r>> {
        None
    }
}

impl<'r> Programs<'r> for Plans<'static> {
    fn program(&self, desc: &'r TypeDesc, _: Direction) -> Option<&'r Program> {
        let codecs: &'static Codecs = self.0;
        let mut programs = codecs.programs.iter();
        Some(&programs.find(|p| p.0 == desc.id())?.1)
    }

    fn invalid(&self) -> Option<&'r TypeDesc> {
        None
    }
}

struct Lasting(&'static Codecs);

impl Lend for Lasting {
    fn lend<'r>(&self, _: &mut NativeCx<'_, 'r>) -> Result<Rc<dyn Programs<'r> + 'r>, Fault> {
        Ok(Rc::new(Plans(self.0)))
    }
}

/// Calls `N` with `T` as its type argument, to its end. Also gives how often it
/// waited.
pub fn call<'r, N: Native>(
    cx: &mut NativeCx<'_, 'r>,
    world: &World,
    ty: &T,
    args: &[Value<'r>],
    result: DescId,
) -> (Result<Value<'r>, Failure<'r>>, u32) {
    let of = [Ret::Value(world.ty(ty))];
    let args: Vec<_> = args.iter().map(CallArg::value).collect();
    let types = CallTypes::new(&of).with_result(result);
    let mut called = cx.call_native_with::<N>(&args, types).unwrap();
    let mut waits = 0;
    loop {
        match called {
            Called::Done(v) => return (Ok(v), waits),
            Called::Failed(failure) => return (Err(failure), waits),
            Called::Waiting(pending) => {
                waits += 1;
                called = cx.resume(finish(pending.wait()));
            }
        }
    }
}
