//! What the back end does not do yet: a program that asks for it fails, and
//! nothing else is lost.

use ryo_ir::lir::abi::{NativeDecl, ResultShape as Gives, SlotType};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::Kind;
use ryo_rt::abi::{Args, Native, NativeCx, NativeFn, NativeSig, ResultShape, Results, Status};
use ryo_rt::handle::{self, Resource};
use ryo_rt::layout::Slot;
use ryo_rt::region::RegionHost;
use ryo_vm::native::Record;

use crate::on_task::{RECORDS, World, begin, kit, of_turns, waits};

/// No plan runs: that is said where the program asks for one, in either form.
#[test]
fn plans() {
    for (call, waiting) in [("run_plan", false), ("run_plan_wait", true)] {
        let mut k = kit("plans");
        k.plan("one", 4, "$str", "$int", waiting);
        begin(
            &mut k,
            "$int",
            "r1: ref $str
             r2: own $str
             r3: $int",
            &format!(
                "b0:
                   r1 = const $\"a\"
                   r2 = text_build [r1, r1] @2:1
                   r3 = {call} $one, (r2) @2:2
                   release r2
                   return (r3)"
            ),
        );
        let w = World::new(k);
        let out = w.undisturbed();
        assert!(
            out.end.starts_with("fault internal") && out.end.contains("no plans"),
            "{out:?}"
        );
        assert!(out.traces[0].ends_with(" at it:2:2"), "{:?}", out.traces);
        assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (0, 0)));
    }
}

struct Nothing;

impl Resource for Nothing {
    fn close(self: Box<Self>) {}
}

/// Gives a stream, of the one stream type of the program.
struct Opens;

impl Native for Opens {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(Slot::REF));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let descs = cx.descs();
        let host = RegionHost::new(cx.task().unwrap().region(), descs);
        let desc = descs.iter().find(|d| d.name() == "stream").unwrap();
        let stream = handle::new_object(&host, desc, Box::new(Nothing)).unwrap();
        out.put(stream).unwrap();
        Status::Done
    }
}

static OPENS: [Record; 1] = [Record::new(NativeFn::new::<Opens>("a_opens"), false)];

/// A source can be opened and gives nothing.
#[test]
fn sources() {
    let mut k = kit("sources");
    let item = TypeId::STR.into();
    let stream = k.ty("stream", Kind::Stream { item });
    let decl = NativeDecl {
        symbol: "a_opens".into(),
        params: [].into(),
        result: Gives::Value(SlotType::Fixed(stream.into())),
        waits: false,
    };
    k.native("opens", decl);
    begin(
        &mut k,
        "",
        "r1: own $stream
         r2: own reader($stream)
         r3: $bool
         r4: own $str?",
        "b0:
           r1 = call_native $opens, <-> $stream>, () @2:1
           r2 = reader_open r1
           release r1
           r3, r4 = reader_next r2 @2:2
           release r4
           release r2
           return ()",
    );
    let w = World::with_records(k, &[&RECORDS, &of_turns(), &OPENS]);
    let out = w.undisturbed();
    assert!(
        out.end.starts_with("fault internal") && out.end.contains("no source"),
        "{out:?}"
    );
    assert!(out.traces[0].ends_with(" at it:2:2"), "{:?}", out.traces);
    assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (0, 0)));
}
