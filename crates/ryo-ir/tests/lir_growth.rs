//! The work grows with the program and not with its square. Each test has one
//! large thing of a kind that a program or a file can have. A square would
//! take minutes or more here; what is there takes seconds, also without
//! optimisation, and the limit lies far from both. They run one after the
//! other, so that their memory does not add up: none takes more than a few
//! hundred megabytes.

use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{ConstId, FuncId, Reg, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::CheckMode;
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{FieldDecl, IdKey, Kind, TyRef};
use ryo_ir::lir::wire::List;

const LIMIT: Duration = Duration::from_secs(30);

const BOOL: TypeId = TypeId::BOOL;
const INT: TypeId = TypeId::INT;
const STR: TypeId = TypeId::STR;
/// The list of `str` in every program here.
const LIST: TypeId = TypeId(13);
const TEXT: ConstId = ConstId(0);
const ZERO: ConstId = ConstId(1);

/// The parameters of every function here.
const YES: Reg = Reg(0);
const GIVEN: Reg = Reg(1);
const WORDS: Reg = Reg(2);

const END: Inst<'static> = Inst::Return {
    values: List::EMPTY,
};
const MAY_FAIL: Inst<'static> = Inst::Check {
    cond: YES,
    message: TEXT,
};

/// Runs `work` and fails when the limit is over, whether it has ended or
/// not.
fn within_the_limit(work: impl FnOnce() + Send + 'static) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let (done, wait) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    match wait.recv_timeout(LIMIT) {
        Ok(()) => println!("{:?}", started.elapsed()),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("it takes more than {LIMIT:?}"),
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("it panicked"),
    }
}

fn program() -> ImageBuilder {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("a.ryo");
    let elem = TyRef::of(STR);
    assert_eq!(b.add_type("[str]", Kind::List { elem }), LIST);
    b.add_constant(Constant::new(STR, ConstValue::Str("no".into())));
    b.add_constant(Constant::new(INT, ConstValue::Int(0)));
    b
}

/// Builds a function that takes a `bool`, a `str` and a moved list.
fn build(write: impl FnOnce(&mut FuncBuilder)) {
    let mut b = program();
    let params = [
        Param::borrowed(BOOL),
        Param::borrowed(STR),
        Param::moved(LIST),
    ];
    let sig = Signature::suspending(params, []);
    let id = b.declare(sig.clone());
    let pos = Pos::new(SourceId(0), 0, 0);
    let mut f = FuncBuilder::new(&b, "f", FuncKind::Function, pos, sig);
    write(&mut f);
    let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
    // A map costs what it holds, wherever its site is.
    for i in (0..f.sites().len()).step_by(f.sites().len() / 100 + 1) {
        assert!(f.owned().to_vec(i).len() <= f.regs().len());
    }
    b.define(id, f);
    let bytes = b.finish().unwrap().to_bytes();
    assert!(Image::read(&bytes).is_ok());
}

fn texts(f: &mut FuncBuilder, n: usize) -> Vec<Reg> {
    let regs: Vec<Reg> = (0..n).map(|_| f.owned(STR)).collect();
    for &dst in &regs {
        f.push(Inst::Retain { dst, src: GIVEN });
    }
    regs
}

#[test]
fn many_blocks_with_many_full_registers() {
    within_the_limit(|| {
        build(|f| {
            let regs = texts(f, 60_000);
            for _ in 0..regs.len() {
                let next = f.block();
                f.push(Inst::SignalCheck {
                    mode: CheckMode::Deliver,
                });
                f.push(Inst::Jump { to: next });
                f.start(next);
            }
            for value in regs {
                f.push(Inst::Release { value });
            }
            f.push(Inst::Release { value: WORDS });
            f.push(END);
        });
    });
}

#[test]
fn a_literal_of_many_values() {
    within_the_limit(|| {
        build(|f| {
            let items = texts(f, 150_000);
            let dst = f.owned(LIST);
            f.push(Inst::NewList {
                dst,
                items: List::of(&items),
            });
            for value in [dst, WORDS] {
                f.push(Inst::Release { value });
            }
            f.push(END);
        });
    });
}

/// A list that is read and appended to in turn, while many other registers
/// are still to be read. Each append asks whether one of the elements is.
#[test]
fn an_owner_with_many_borrowers() {
    within_the_limit(|| {
        build(|f| {
            let place = f.plain(INT);
            f.push(Inst::Const {
                dst: place,
                value: ZERO,
            });
            let others = texts(f, 40_000);
            for _ in 0..others.len() {
                let (item, copy) = (f.borrowed(STR, WORDS), f.owned(STR));
                f.push(Inst::ListGet {
                    dst: item,
                    list: WORDS,
                    index: place,
                    proved: false,
                });
                f.push(Inst::Retain {
                    dst: copy,
                    src: item,
                });
                f.push(Inst::ListAppend {
                    list: WORDS,
                    value: copy,
                });
            }
            for value in others {
                f.push(Inst::Release { value });
            }
            f.push(Inst::Release { value: WORDS });
            f.push(END);
        });
    });
}

/// `defer`s one after the other. Each handler needs what all outer ones do.
#[test]
fn many_handlers_one_in_the_other() {
    within_the_limit(|| {
        build(|f| {
            let mut outer = None;
            let mut made = Vec::new();
            for _ in 0..20_000 {
                let value = texts(f, 1)[0];
                let (entry, failure) = (f.block(), f.owned(RegType::Failure));
                let h = f.handler(HandlerKind::Cleanup, entry, failure, outer);
                made.push((entry, failure, value, outer));
                outer = Some(h);
                f.protect(outer);
                f.push(MAY_FAIL);
            }
            f.protect(None);
            for &(_, _, value, _) in made.iter().rev() {
                f.push(Inst::Release { value });
            }
            f.push(Inst::Release { value: WORDS });
            f.push(END);
            for (entry, failure, value, outer) in made {
                f.start(entry);
                f.push(Inst::Release { value });
                f.protect(outer);
                f.push(Inst::Rethrow { failure });
            }
        });
    });
}

/// `catch`es of errors one in the other, with calls in each that can also end
/// by a fault or a signal: these pass all of them.
#[test]
fn catches_one_in_the_other() {
    within_the_limit(|| {
        build(|f| {
            let (mut outer, mut made) = (None, Vec::new());
            let after = f.block();
            for _ in 0..25_000 {
                let words = f.owned(LIST);
                let (entry, failure) = (f.block(), f.owned(RegType::Failure));
                let h = f.handler(HandlerKind::Catch { faults: false }, entry, failure, outer);
                outer = Some(h);
                f.protect(outer);
                f.push(Inst::Retain {
                    dst: words,
                    src: WORDS,
                });
                f.push(Inst::CallWait {
                    results: List::EMPTY,
                    func: FuncId(0),
                    args: List::of(&[Use::read(YES), Use::read(GIVEN), Use::take(words)]),
                });
                made.push((entry, failure));
            }
            f.protect(None);
            f.push(Inst::Jump { to: after });
            for (entry, failure) in made {
                f.start(entry);
                f.push(Inst::Release { value: failure });
                f.push(Inst::Jump { to: after });
            }
            f.start(after);
            f.push(Inst::Release { value: WORDS });
            f.push(END);
        });
    });
}

/// Handlers of which each goes to where the one before it goes too. The first
/// keeps a text, so the second one has to, and so on to the last.
#[test]
fn handlers_that_agree_one_after_the_other() {
    within_the_limit(|| {
        build(|f| {
            let (text, len) = (texts(f, 1)[0], f.plain(INT));
            let mut made = Vec::new();
            for _ in 0..12_000 {
                let (entry, own, failure) = (f.block(), f.block(), f.owned(RegType::Failure));
                let h = f.handler(HandlerKind::Cleanup, entry, failure, None);
                f.protect(Some(h));
                f.push(MAY_FAIL);
                made.push((entry, own, failure));
            }
            f.protect(None);
            for value in [text, WORDS] {
                f.push(Inst::Release { value });
            }
            f.push(END);
            let mut before = None;
            for (entry, own, failure) in made {
                f.start(entry);
                f.push(Inst::Release { value: failure });
                if before.is_none() {
                    f.push(Inst::Len {
                        dst: len,
                        value: text,
                    });
                }
                f.push(Inst::Branch {
                    cond: YES,
                    then: own,
                    otherwise: before.unwrap_or(own),
                });
                f.start(own);
                f.push(Inst::Fault {
                    kind: FaultKind::Internal,
                    message: GIVEN,
                });
                before = Some(own);
            }
        });
    });
}

/// Lowering adds types while it goes: an environment for each lambda, an
/// enum for each `defer` in a loop. Each function asks about types.
#[test]
fn types_that_are_added_between_functions() {
    within_the_limit(|| {
        let mut b = program();
        for i in 0..10_000 {
            let fields = [
                FieldDecl::new(format!("f{}", i % 700), INT),
                FieldDecl::new("name", STR),
            ];
            let kind = Kind::Record {
                fields: fields.into(),
                row_of: None,
            };
            b.add_type("R", kind);
        }
        for i in 0..20_000 {
            let captures = [FieldDecl::new("x", TypeId(14 + i))];
            let kind = Kind::Record {
                fields: captures.into(),
                row_of: None,
            };
            let own = b.add_type("made", kind);
            let sig = Signature::direct([Param::borrowed(own); 2], [TyRef::of(BOOL)]);
            let pos = Pos::new(SourceId(0), 0, 0);
            let mut f = FuncBuilder::new(&b, "f", FuncKind::Function, pos, sig);
            let (a, c, dst) = (f.param(0), f.param(1), f.plain(BOOL));
            f.push(Inst::Eq { dst, a, b: c });
            f.push(Inst::Return {
                values: List::of(&[dst]),
            });
            f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
        }
    });
}

/// Two cycles of types that differ in one place, so that each type is told
/// apart from the others only by how far that place is away.
#[test]
fn types_on_long_cycles() {
    within_the_limit(|| {
        const N: usize = 100_000;
        let mut b = program();
        // From now on the table is kept up to date.
        assert!(b.types().is_data(LIST));
        let cycles = [(); 2].map(|()| (0..N).map(|_| b.reserve_type()).collect::<Vec<_>>());
        for cycle in &cycles {
            for (i, t) in cycle.iter().enumerate() {
                let elem = TyRef {
                    ty: cycle[(i + 1) % N],
                    nullable: i == 0,
                };
                b.define_type(*t, "", Kind::List { elem });
            }
        }
        let [one, other] = cycles;
        for i in [0, 1, N / 2, N - 1] {
            assert!(b.types().same_type(one[i], other[i]));
            assert!(!b.types().same_type(one[i], other[(i + 1) % N]));
        }
    });
}

fn list(elem: TypeId) -> Kind {
    let elem = TyRef::of(elem);
    Kind::List { elem }
}

/// Recursive types that are all reserved first, and then defined and asked
/// for one after the other. Another one is reserved all the time. Each has a
/// list, as all others have, but no other record has its key.
#[test]
fn recursive_types_that_are_added_one_by_one() {
    within_the_limit(|| {
        let mut b = program();
        assert!(b.types().is_data(LIST));
        let open = b.reserve_type();
        let trees: Vec<TypeId> = (0..60_000).map(|_| b.reserve_type()).collect();
        for (i, tree) in trees.iter().enumerate() {
            let below = b.add_type("", list(*tree));
            assert!(!b.types().is_data(*tree));
            let key = Kind::Id {
                table: format!("t{i}").into(),
                key: IdKey::Generated,
            };
            let key = b.add_type("", key);
            let fields = [FieldDecl::new("key", key), FieldDecl::new("below", below)];
            let kind = Kind::Record {
                fields: fields.into(),
                row_of: None,
            };
            b.define_type(*tree, "", kind);
            assert!(
                b.types().is_data(*tree) && !b.types().same_type(*tree, trees[i / 2]) || i == 0
            );
        }
        assert!(b.types().get(open).is_none());
    });
}

/// Types that wait for others: the cases of an enum, each of which has a
/// value of the enum; long ways to a type that is not there; and many types
/// that wait for one that is defined.
#[test]
fn types_that_wait_for_each_other() {
    within_the_limit(|| {
        const N: usize = 60_000;
        let mut b = program();
        assert!(b.types().is_data(LIST));
        let parent = b.reserve_type();
        let cases: Vec<TypeId> = (0..N).map(|_| b.reserve_type()).collect();
        let kind = Kind::Enum {
            cases: cases.clone().into(),
        };
        b.define_type(parent, "", kind);
        for (i, case) in cases.iter().enumerate() {
            assert!(!b.types().is_data(parent));
            let kind = Kind::Case {
                parent,
                index: i as u32,
                fields: [FieldDecl::new("of", parent)].into(),
            };
            b.define_type(*case, "", kind);
        }
        assert!(b.types().is_data(parent));

        // Each names the one before it, and is named before it is defined.
        let missing = b.reserve_type();
        let (mut before, mut waits) = (missing, missing);
        for _ in 0..N {
            let next = b.reserve_type();
            waits = b.add_type("", list(next));
            b.define_type(next, "", list(before));
            before = next;
        }
        assert!(!b.types().is_data(waits));
        b.define_type(missing, "", list(STR));
        assert!(b.types().is_data(waits));

        // Each names the one after it, through one that is defined earlier.
        let first = b.reserve_type();
        let mut next = first;
        for _ in 0..N {
            let after = b.reserve_type();
            let between = b.add_type("", list(after));
            b.define_type(next, "", list(between));
            next = after;
        }
        assert!(!b.types().is_data(first));
        b.define_type(next, "", list(STR));
        assert!(b.types().is_data(first));
    });
}

/// Types that are nested deep, in a file: its reader asks whether a constant
/// is of its type, for which all types have to be told apart.
#[test]
fn types_that_are_nested_deep() {
    within_the_limit(|| {
        let mut b = program();
        let empty = || ConstValue::List([].into());
        let mut ty = LIST;
        for _ in 0..100_000 {
            let elem = TyRef::of(ty);
            ty = b.add_type("", Kind::List { elem });
        }
        let last = b.add_constant(Constant::new(ty, empty()));
        // The same type once more, from the other end: later ones first.
        let first = b.reserve_type();
        let mut next = first;
        for _ in 0..100_000 {
            let of = b.reserve_type();
            let elem = TyRef::of(of);
            b.define_type(next, "", Kind::List { elem });
            next = of;
        }
        let elem = TyRef::of(STR);
        b.define_type(next, "", Kind::List { elem });
        let list = b.add_type("", Kind::List { elem: first.into() });
        b.add_constant(Constant::new(list, ConstValue::List([last].into())));
        let bytes = b.finish().unwrap().to_bytes();
        assert!(Image::read(&bytes).is_ok());
    });
}
