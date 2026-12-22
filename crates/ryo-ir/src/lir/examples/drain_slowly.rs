#![doc = include_str!("drain_slowly.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, Run, SiteTable, Wait, run};
use crate::image::ConstValue;
use crate::lir::abi::{
    CallTypes, FailureClass, NativeDecl, NativeParam, ResultShape, SignalKind, TypeArg, ValueOf,
};
use crate::lir::func::{FuncKind, HandlerKind, Param, Signature};
use crate::lir::id::{SiteId, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{CheckMode, TextPart};
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{Kind, Ret, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
fn drain_slowly(items: [str], price: decimal, pause: duration) -> str {
  var left = items
  var total = 0.0
  var last: int? = null
  while true {
    let item = left.remove_at(0) catch {
      Fault => { break }
    }
    total += price
    last = item.len()
    sleep(pause)
  }
  \"{total} for {last ?? 0}, {left.len()} left\"
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("drain_slowly", SOURCE);
    let (int, str) = (TypeId::INT, TyRef::of(TypeId::STR));
    let list = kit.image.add_type("[str]", Kind::List { elem: str });
    let element = ValueOf::Arg(TypeArg::new(0));
    let remove_at = kit.image.add_native(NativeDecl {
        symbol: "std_coll_remove_at".into(),
        params: [
            NativeParam::RECEIVER,
            NativeParam::ordinary(ValueOf::fixed(int)),
        ]
        .into(),
        result: ResultShape::ReceiverAnd(element),
        waits: false,
    });
    let sleep = kit.image.add_native(NativeDecl {
        symbol: "std_turns_sleep".into(),
        params: [NativeParam::ordinary(ValueOf::fixed(TypeId::DURATION))].into(),
        result: ResultShape::Void,
        waits: true,
    });
    let sig = Signature::suspending(
        [
            Param::borrowed(list),
            Param::borrowed(TypeId::DECIMAL),
            Param::borrowed(TypeId::DURATION),
        ],
        [str],
    );
    let id = kit.image.declare(sig.clone());
    let (zero, fault) = (kit.int(0), kit.int(FailureClass::Fault as i64));
    let (nothing, no_length) = (
        kit.cents(0),
        kit.constant(TyRef::nullable(int), ConstValue::Null),
    );
    let texts = [" for ", ", ", " left"].map(|s| kit.str(s));

    let mut f = kit.func("drain_slowly", FuncKind::Function, "fn ^drain_slowly", &sig);
    let (items, price, pause) = (f.param(0), f.param(1), f.param(2));
    let left = f.owned(list);
    let total = f.plain(TypeId::DECIMAL);
    let last = f.plain(RegType::nullable(int));
    let given = f.owned(list);
    let number = f.plain(int);
    let changed = f.owned(list);
    let item = f.owned(str);
    let length = f.plain(int);
    let failure = f.owned(RegType::Failure);
    let class = f.plain(int);
    let cond = f.plain(TypeId::BOOL);
    let result = f.owned(str);
    let [body, caught, arm, none, some, build, rethrow] = [(); 7].map(|()| f.block());
    let h = f.handler(HandlerKind::Catch { faults: true }, caught, failure, None);

    f.push(Inst::Retain {
        dst: left,
        src: items,
    });
    f.konst(total, nothing);
    f.konst(last, no_length);
    f.jump(body);

    f.start(body);
    f.at(kit.at("^while"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    // A failed call leads out of the loop, where `left` is still read, so it
    // is given a count of its own. Without a `catch` it would be given the
    // only one, and the list would be changed in place.
    f.push(Inst::Retain {
        dst: given,
        src: left,
    });
    f.konst(number, zero);
    f.at(kit.at("^left.remove_at"));
    f.protect(Some(h));
    f.push(Inst::CallNative {
        results: List::of(&[changed, item]),
        native: remove_at,
        types: CallTypes::updating(list, Ret::Value(str)).with_args(&[Ret::Value(str)]),
        args: List::of(&[Use::take(given), Use::read(number)]),
    });
    f.protect(None);
    f.push(Inst::Release { value: left });
    f.push(Inst::Move {
        dst: left,
        src: changed,
    });
    f.at(kit.at("^total += price"));
    f.push(Inst::DecAdd {
        dst: total,
        a: total,
        b: price,
    });
    f.push(Inst::Len {
        dst: length,
        value: item,
    });
    f.push(Inst::ToNullable {
        dst: last,
        src: Use::read(length),
    });
    f.at(kit.at("^sleep(pause)"));
    f.push(Inst::CallNativeWait {
        results: List::EMPTY,
        native: sleep,
        types: CallTypes::NONE,
        args: List::of(&[Use::read(pause)]),
    });
    f.push(Inst::Release { value: item });
    f.jump(body);

    f.start(caught);
    f.push(Inst::FailureKind {
        dst: class,
        failure,
    });
    f.konst(number, fault);
    f.push(Inst::Eq {
        dst: cond,
        a: class,
        b: number,
    });
    f.branch(cond, arm, rethrow);

    f.start(arm);
    f.push(Inst::Release { value: failure });
    f.push(Inst::IsNull {
        dst: cond,
        value: last,
    });
    f.branch(cond, none, some);

    f.start(none);
    f.konst(number, zero);
    f.jump(build);

    f.start(some);
    f.at(kit.at("^last ?? 0"));
    f.push(Inst::FromNullable {
        dst: number,
        src: Use::read(last),
    });
    f.jump(build);

    f.start(build);
    f.push(Inst::Len {
        dst: length,
        value: left,
    });
    f.at(kit.at("^\"{total} for"));
    let part = |reg| TextPart::Value { reg, places: None };
    f.push(Inst::TextBuild {
        dst: result,
        parts: List::of(&[
            part(total),
            TextPart::Const(texts[0]),
            part(number),
            TextPart::Const(texts[1]),
            part(length),
            TextPart::Const(texts[2]),
        ]),
    });
    f.push(Inst::Release { value: left });
    f.ret(&[result]);

    f.start(rethrow);
    f.at(kit.at("^left.remove_at"));
    f.push(Inst::Rethrow { failure });
    kit.define(id, f);

    let (some, empty) = (kit.strs(list, &["a", "bcd"]), kit.strs(list, &[]));
    let price_constant = kit.cents(1_50);
    let ten = kit.constant(TypeId::DURATION, ConstValue::Duration(10_000));
    let (all, no) = (kit.str("3 for 3, 0 left"), kit.str("0 for 0, 0 left"));
    // Site 3 is the call of `sleep`. The item waits too, to be released.
    let wait = |steps, signal| Wait {
        func: id,
        site: SiteId(3),
        live: vec![price, pause, left, total, last, item],
        steps,
        signal,
    };
    let runs = vec![
        Run {
            waits: vec![wait(1, None), wait(2, None)],
            ..run(
                "takes all and is caught at the end",
                vec![some, price_constant, ten],
                End::Done(vec![all]),
            )
        },
        run(
            "has nothing to take",
            vec![empty, price_constant, ten],
            End::Done(vec![no]),
        ),
        Run {
            waits: vec![wait(1, None), wait(2, Some(SignalKind::Cancel))],
            ..run(
                "is cancelled in its second sleep",
                vec![some, price_constant, ten],
                End::Failed(Fails::Signal(SignalKind::Cancel)),
            )
        },
    ];
    Example {
        name: "drain_slowly",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs {
            natives: &["std_coll_remove_at", "std_turns_sleep"],
            tasks: true,
            ..Needs::NOTHING
        },
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // drain_slowly
    FuncTable {
        words: 21,
        results: &[2],
        regs: &[3, 4, 6, 7, 8, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20],
        sites: &[
            SiteTable {
                op: "signal_check",
                at: (4, 2),
                handler: None,
                writes: &[],
                owned: &[3],
                live: Some(&[1, 2, 3, 4, 5]),
            },
            SiteTable {
                op: "call_native",
                at: (5, 15),
                handler: Some(0),
                writes: &[8, 9],
                owned: &[3],
                live: None,
            },
            SiteTable {
                op: "dec_add",
                at: (8, 4),
                handler: None,
                writes: &[4],
                owned: &[3, 9],
                live: None,
            },
            SiteTable {
                op: "call_native_wait",
                at: (10, 4),
                handler: None,
                writes: &[],
                owned: &[3, 9],
                live: Some(&[1, 2, 3, 4, 5, 9]),
            },
            SiteTable {
                op: "from_nullable",
                at: (12, 16),
                handler: None,
                writes: &[7],
                owned: &[3],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (12, 2),
                handler: None,
                writes: &[14],
                owned: &[3],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (5, 15),
                handler: None,
                writes: &[],
                owned: &[3],
                live: None,
            },
        ],
        kept: &[&[3]],
    },
];
