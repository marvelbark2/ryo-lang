//! A program that is loaded: its `let`s, and what goes before what when it is
//! dropped, or when a turn ends that was the last to hold it.

use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{NativeDecl, ResultShape};
use ryo_ir::lir::func::Signature;
use ryo_ir::lir::id::{ConstId, LetId, TypeId};
use ryo_ir::lir::ty::OpaqueClass;
use ryo_ir::text::parse;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{NativeCx, NewObj, Owned, Value, WriteError};
use ryo_rt::desc::DescId;
use ryo_rt::handle::{self, Resource};
use ryo_rt::layout::Scalar;
use ryo_rt::rc::CopyError;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::task::testing::Sim;
use ryo_rt::task::{Task, TurnEnd, TurnFailure, TurnKind};
use ryo_vm::backend::{Listener, Loaded, SetLetError, Vm, testing};
use ryo_vm::interp::Frozen;
use ryo_vm::interp::testing::{OpaqueType, constants, descs};
use ryo_vm::native::Natives;

use crate::interp_cost::{Counting, held};
use crate::on_task::{RECORDS, begin, kit, load, of_turns};

// ---- what is freed, in order ----

/// The allocator of the other tests, which also notes the blocks that a thread
/// frees while it is asked to.
pub struct Noting;

const NOTES: usize = 256;

thread_local! {
    /// The number of the next note, if one is to be made.
    static NEXT: Cell<Option<usize>> = const { Cell::new(None) };
    static FREED: [Cell<(usize, usize)>; NOTES] = const { [const { Cell::new((0, 0)) }; NOTES] };
}

// SAFETY: every call goes on unchanged. The notes are plain cells of the thread,
// without a destructor.
unsafe impl GlobalAlloc for Noting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's promise.
        unsafe { Counting.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if let Some(n) = NEXT.get() {
            FREED.with(|freed| {
                if let Some(note) = freed.get(n) {
                    note.set((block.addr(), layout.size()));
                }
            });
            NEXT.set(Some(n + 1));
        }
        // SAFETY: the caller's promise.
        unsafe { Counting.dealloc(block, layout) }
    }
}

/// The blocks that `f` frees, in order: the address and the size of each.
fn freed(f: impl FnOnce()) -> Vec<(usize, usize)> {
    NEXT.set(Some(0));
    f();
    let n = NEXT.take().expect("the number of the notes");
    assert!(n <= NOTES, "{n} blocks are too many");
    FREED.with(|freed| freed[..n].iter().map(Cell::get).collect())
}

/// The place of the one block with this address inside.
fn place(blocks: &[(usize, usize)], address: usize) -> usize {
    let has = |(start, size): &(usize, usize)| (*start..start + size).contains(&address);
    let mut found = blocks.iter().enumerate().filter(|(_, block)| has(block));
    let first = found.next().expect("it is freed").0;
    assert!(found.next().is_none(), "an address in two blocks");
    first
}

/// So many constants that no other block has the size of their list.
const CONSTANTS: usize = 41;

fn image_of_texts() -> Image {
    let mut image = ImageBuilder::new([0; 32]);
    for n in 0..CONSTANTS {
        let text = ConstValue::Str(format!("the text {n}").into());
        image.add_constant(Constant::new(TypeId::STR, text));
    }
    image.finish().expect("an image")
}

/// Nothing goes before what borrows it: the values, the heap in which they lie,
/// the descriptors of its objects, and the image.
#[test]
fn a_program_goes_before_what_it_borrows() {
    let loaded = load(image_of_texts(), &[]);
    let Some(Frozen::Obj(text)) = loaded.constant(ConstId(0)) else {
        panic!("a text");
    };
    let text = text.val().as_ptr().addr().get();
    let desc = (&raw const loaded.descs()[DescId::STR]).addr();
    let constant = loaded.image().constants().as_ptr().addr();
    let blocks = freed(|| drop(loaded));
    // The list has two counts in front.
    let size = CONSTANTS * size_of::<Frozen<'_>>() + 2 * size_of::<usize>();
    let values = blocks
        .iter()
        .position(|(_, n)| *n == size)
        .expect("the list of the values");
    let places = [
        values,
        place(&blocks, text),
        place(&blocks, desc),
        place(&blocks, constant),
    ];
    assert!(places.is_sorted(), "{places:?}");
}

/// What a load has made is given back when it fails in the middle, by an error
/// or by a panic.
#[test]
fn a_load_fails() {
    let load = |how: &dyn Fn() -> Result<(), String>| {
        let image = image_of_texts();
        let descs = Arc::new(descs(&image, &[]));
        // SAFETY: the builder has made the image, which has no function, and the
        // descriptors and the values are made of it.
        let loaded = unsafe {
            Loaded::new(
                Arc::new(image),
                descs,
                Natives::default(),
                |image, descs, heap| {
                    let made = constants(image, descs, heap, &[]);
                    how().map(|()| made)
                },
            )
        };
        loaded.map(|_| ())
    };
    let fails = || Err("no more".to_string());
    // Without a message, which would be kept for the test.
    let panics = || std::panic::resume_unwind(Box::new("no more"));
    // The first round is for what stays for good.
    for round in 0..2 {
        let before = held();
        assert_eq!(load(&|| Ok(())), Ok(()));
        assert_eq!(load(&fails), Err("no more".into()));
        let caught = std::panic::catch_unwind(|| load(&panics));
        assert!(caught.is_err());
        drop(caught);
        assert!(round == 0 || held() == before, "{} bytes", held() - before);
    }
}

/// What a test loads without `unsafe` is looked at in every build: code that the
/// verifier refuses, a native that is not there, and a constant whose maker
/// gives an object of another type.
#[test]
fn a_test_loads_nothing_that_is_wrong() {
    let refused = |image: ImageBuilder, opaque: &[OpaqueType]| {
        let image = image.finish().expect("an image");
        let loaded = std::panic::catch_unwind(AssertUnwindSafe(|| {
            testing::load(image, opaque, &[&RECORDS]);
        }));
        let what = loaded.expect_err("it is refused").downcast::<String>();
        *what.expect("a message")
    };

    let mut leaks = ImageBuilder::new([0; 32]);
    leaks.add_file("leaks.ryo");
    let text = leaks.add_constant(Constant::new(TypeId::STR, ConstValue::Str("a".into())));
    leaks.declare(Signature::direct([], []));
    let str = TypeId::STR;
    let code = format!(
        "fn f0 \"leaks\" function src0:1:0 direct () -> ()
           r0: ref {str}
           r1: own {str}
         b0:
           r0 = const {text}
           r1 = retain r0
           return ()"
    );
    // `assemble` would refuse it already.
    for (id, f) in parse(&code, &leaks).expect("a function") {
        leaks.define(id, f);
    }
    let what = refused(leaks, &[]);
    assert!(what.contains("verifier refuses"), "{what}");

    let mut calls = ImageBuilder::new([0; 32]);
    calls.add_native(NativeDecl {
        symbol: "t_nobody".into(),
        params: [].into(),
        result: ResultShape::Void,
        waits: false,
    });
    let what = refused(calls, &[]);
    assert!(what.contains("no native `t_nobody`"), "{what}");

    let mut odd = ImageBuilder::new([0; 32]);
    let class = OpaqueClass::Function;
    let ty = odd.add_type("counter", ryo_ir::lir::ty::Kind::Opaque { class });
    odd.add_constant(Constant::new(ty, ConstValue::FromNumber(1)));
    let what = refused(
        odd,
        &[OpaqueType {
            ty,
            hooks: &ryo_rt::atom::HOOKS,
            constant: |cx, _, _| {
                let text = NewObj::byte_string(cx, &cx.descs()[DescId::STR], b"1");
                Ok(text.expect("a text"))
            },
        }],
    );
    assert!(
        what.contains("`counter` was made as one of `str`"),
        "{what}"
    );
}

/// A program with natives that is loaded with those of an image without any: its
/// call is a fault, which its caller sees.
#[test]
fn a_program_is_loaded_without_its_natives() {
    let mut k = kit("unlinked");
    begin(
        &mut k,
        "",
        "r1: ref $str",
        "b0:
           r1 = const $\"a\"
           call_native $say, <>, (r1) @2:1
           return ()",
    );
    let env = DescId(k.ty_ref("$gives_none.env").ty.0);
    let it = k.func("it").0;
    let image = k.finish().image;
    ryo_ir::verify::verify(&image).expect("the verifier takes it");
    let table = Arc::new(descs(&image, &[]));
    // SAFETY: the verifier has passed the image, the descriptors and the
    // constants are made of it, and the natives are the default ones.
    let loaded = unsafe {
        Loaded::new(
            Arc::new(image),
            table.clone(),
            Natives::default(),
            |image, descs, heap| Ok::<_, Infallible>(constants(image, descs, heap, &[])),
        )
    };
    let Ok(loaded) = loaded;
    let sim = Sim::builder(table, Rc::new(Vm::new(Arc::new(loaded)))).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    let end = sim.block_on(turn.run([], async move |task: Task<'_>, []| {
        let f: Owned<'_> = task.with_cx(|cx| {
            let new = NewObj::closure(cx, &cx.descs()[env], it).expect("an environment");
            new.finish().expect("it captures nothing")
        });
        task.call(&f, Vec::new()).await.map(|_| ())
    }));
    let TurnEnd::Failed(TurnFailure::Fault(fault)) = end else {
        panic!("{end:?}");
    };
    assert_eq!(fault.kind.name(), "internal");
    assert!(fault.message.contains("`t_say`"), "{}", fault.message);
}

// ---- lets ----

struct Open;

impl Resource for Open {
    fn close(self: Box<Self>) {}
}

/// Whether an object can be a `let`'s value is looked at when it is given.
#[test]
fn a_let_is_set() {
    let mut k = kit("lets");
    k.ty(
        "stream",
        ryo_ir::lir::ty::Kind::Stream {
            item: TypeId::STR.into(),
        },
    );
    let env = k.env("holds", "$gives_int", &[("s", "$stream")]);
    let stream = k.ty_ref("$stream").ty;
    let strs = k.ty_ref("$strs").ty;
    begin(
        &mut k,
        "$int",
        "r1: $int",
        "b0:\n r1 = const $1\n return (r1)",
    );
    for (name, ty) in [
        ("n", "$int"),
        ("s", "$str"),
        ("maybe", "$str?"),
        ("maybe_n", "$int?"),
        ("f", "$gives_int"),
    ] {
        // Nobody evaluates them here.
        k.code(&format!(
            "fn $init_{name} let @9:0 direct () -> ({ty})
               r0: ref $str
             b0:
               r0 = const $\"no\"
               fault internal, r0 @9:1"
        ));
        k.top_let(name, ty, &format!("init_{name}"));
    }
    let [n, s, maybe, maybe_n, f] = [0, 1, 2, 3, 4].map(LetId);
    let loaded = load(k.finish().image, &[&RECORDS, &of_turns()]);
    let descs = loaded.descs();
    {
        let region = Region::new();
        let mut host = TestHost::over(&region, descs);
        let mut cx = NativeCx::new(&mut host);
        let texts = ["one", "two"].map(|s| {
            let text = NewObj::byte_string(&mut cx, &descs[DescId::STR], s.as_bytes());
            Value::Obj(text.expect("a text"))
        });
        let list = NewObj::list(&mut cx, &descs[DescId(strs.0)], 0).expect("a list");
        let list = Value::Obj(list.finish().expect("no element"));
        // A function value that holds a handle is of the type of the `let`, and
        // cannot outlive its turn.
        let handles = RegionHost::new(&region, descs);
        let open = handle::new_object(&handles, &descs[DescId(stream.0)], Box::new(Open));
        let mut holds = NewObj::closure(&mut cx, &descs[DescId(env.0)], 0).expect("a value");
        holds.set(0, open.expect("a stream")).expect("a capture");
        let holds = Value::Obj(holds.finish().expect("a value"));

        let int = |n| Value::Scalar(Scalar::Int(n));
        let ty = |e| Err(SetLetError::Type(e));
        let handle = CopyError::Handle("stream".into());
        for (id, value, end) in [
            (LetId(5), &int(1), Err(SetLetError::Unknown)),
            (n, &Value::Null, ty(WriteError::NotNullable)),
            (n, &Value::Void, ty(WriteError::WrongKind)),
            (
                n,
                &Value::Scalar(Scalar::Bool(true)),
                ty(WriteError::WrongKind),
            ),
            (n, &texts[0], ty(WriteError::WrongKind)),
            (s, &int(1), ty(WriteError::WrongKind)),
            (s, &Value::Null, ty(WriteError::NotNullable)),
            (s, &list, ty(WriteError::WrongType)),
            (f, &texts[0], ty(WriteError::WrongType)),
            (f, &holds, Err(SetLetError::Copy(handle))),
            (n, &int(7), Ok(())),
            (n, &int(8), Err(SetLetError::AlreadySet)),
            (s, &texts[0], Ok(())),
            (s, &texts[1], Err(SetLetError::AlreadySet)),
            (maybe, &Value::Null, Ok(())),
            (maybe, &texts[1], Err(SetLetError::AlreadySet)),
            (maybe_n, &int(9), Ok(())),
        ] {
            let was = format!("{:?}", loaded.let_value(id));
            let set = loaded.set_let(id, value);
            assert_eq!(set, end, "{id:?} = {value:?}");
            if let Err(e) = set {
                assert!(!e.to_string().is_empty());
                assert_eq!(format!("{:?}", loaded.let_value(id)), was);
            }
        }
    }
    // The region is gone, and the values are not.
    assert!(matches!(
        loaded.let_value(n),
        Some(Frozen::Scalar(Scalar::Int(7)))
    ));
    assert!(matches!(loaded.let_value(maybe), Some(Frozen::Null)));
    assert!(matches!(
        loaded.let_value(maybe_n),
        Some(Frozen::Scalar(Scalar::Int(9)))
    ));
    let Some(Frozen::Obj(text)) = loaded.let_value(s) else {
        panic!("a text");
    };
    assert_eq!(text.val().str(), Some("one"));
    assert!(loaded.let_value(f).is_none());
    // The program that is lent out has them too.
    assert!(
        loaded.lend(|program| program.let_value(n).is_some() && program.let_value(f).is_none())
    );
}

// ---- the last holder ----

/// Says its name when it goes.
struct Says(Rc<RefCell<Vec<&'static str>>>, &'static str);

impl Drop for Says {
    fn drop(&mut self) {
        self.0.borrow_mut().push(self.1);
    }
}

impl Resource for Says {
    fn close(self: Box<Self>) {}
}

impl Listener for Says {}

/// A turn that outlives everything else has its own region go before the back
/// end, whose program has the types of the objects that lie there.
#[test]
fn a_turn_holds_the_program_last() {
    let mut k = kit("last");
    begin(
        &mut k,
        "",
        "r1: ref $str
         r2: own $str
         r3: $duration",
        "b0:
           r1 = const $\"a\"
           r2 = text_build [r1, r1] @2:1
           r3 = const $ms10
           call_native_wait $sleep, <>, (r3) @2:2
           release r2
           return ()",
    );
    let env = DescId(k.ty_ref("$gives_none.env").ty.0);
    let it = k.func("it").0;
    let image = k.finish().image;
    for ends in [false, true] {
        let log = Rc::default();
        let says = |name| Says(Rc::clone(&log), name);
        let loaded = Arc::new(load(image.clone(), &[&RECORDS, &of_turns()]));
        let gone = Arc::downgrade(&loaded);
        let table = loaded.descs().clone();
        let vm = Rc::new(Vm::new(loaded).with_listener(Rc::new(says("back end"))));
        let sim = Sim::builder(table, vm).build();
        let region = says("region");
        let turn = sim.runtime().turn(TurnKind::Test);
        let mut turn = Box::pin(turn.run([], async move |task: Task<'_>, []| {
            task.region().open(Box::new(region));
            let f: Owned<'_> = task.with_cx(|cx| {
                let desc = &cx.descs()[env];
                let new = NewObj::closure(cx, desc, it).expect("an environment");
                new.finish().expect("it captures nothing")
            });
            task.call(&f, Vec::new()).await.map(|_| ())
        }));
        if ends {
            assert!(matches!(sim.block_on(&mut turn), TurnEnd::Value(())));
        } else {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(matches!(turn.as_mut().poll(&mut cx), Poll::Pending));
        }
        drop(sim);
        if !ends {
            assert!(log.borrow().is_empty() && gone.strong_count() == 1);
        }
        drop(turn);
        assert_eq!(*log.borrow(), ["region", "back end"], "{ends}");
        assert_eq!(gone.strong_count(), 0);
    }
}
