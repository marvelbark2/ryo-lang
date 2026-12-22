//! What the builder refuses: one function for each of its rules, wrong in
//! that rule alone, and beside it what is right. The rules of the
//! instruction table are in `lir_table.rs`.

use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::builder::{BuildError, BuildErrorKind as K, FuncBuilder};
use ryo_ir::lir::func::{FuncKind, Function, HandlerKind, MAX_PARAMS, Param, Pos, Signature};
use ryo_ir::lir::id::{BlockId, ConstId, HandlerId, Reg, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::CheckMode;
use ryo_ir::lir::reg::{Hold, RegDecl, RegType, Use};
use ryo_ir::lir::rules::Broken;
use ryo_ir::lir::table::TypeRule;
use ryo_ir::lir::ty::{Kind, TyRef};
use ryo_ir::lir::wire::List;

const INT: TypeId = TypeId::INT;
const BOOL: TypeId = TypeId::BOOL;
const STR: TypeId = TypeId::STR;
const LIST: TypeId = TypeId(13);
const MAP: TypeId = TypeId(14);
const TEXT: ConstId = ConstId(0);
const ONE: ConstId = ConstId(1);

/// The parameters of every function here.
const YES: Reg = Reg(0);
const N: Reg = Reg(1);
const GIVEN: Reg = Reg(2);
const WORDS: Reg = Reg(3);
const NAMES: Reg = Reg(4);
/// The registers that a test declares begin here.
const R5: Reg = Reg(5);
const R6: Reg = Reg(6);

const END: Inst<'static> = Inst::Return {
    values: List::EMPTY,
};
const MAY_FAIL: Inst<'static> = Inst::Check {
    cond: YES,
    message: TEXT,
};
/// Ends a block, and gives back whatever is full.
const FAILS: Inst<'static> = Inst::Fault {
    kind: FaultKind::Internal,
    message: GIVEN,
};
const CATCH: HandlerKind = HandlerKind::Catch { faults: true };

fn env() -> ImageBuilder {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("src/main.ryo");
    let elem = TyRef::of(STR);
    assert_eq!(b.add_type("[str]", Kind::List { elem }), LIST);
    let map = Kind::Map {
        key: elem,
        value: elem,
    };
    assert_eq!(b.add_type("map<str, str>", map), MAP);
    b.add_constant(Constant::new(STR, ConstValue::Str("no".into())));
    b.add_constant(Constant::new(INT, ConstValue::Int(1)));
    b
}

fn new(env: &ImageBuilder, suspending: bool) -> FuncBuilder {
    let params = [BOOL, INT, STR, LIST, MAP].map(|t| Param::borrowed(TyRef::of(t)));
    let sig = Signature {
        suspending,
        ..Signature::direct(params, [])
    };
    let pos = Pos::new(SourceId(0), 0, 0);
    FuncBuilder::new(env, "f", FuncKind::Function, pos, sig)
}

/// Builds a function that takes a `bool`, an `int`, a `str`, a list and a map,
/// and gives nothing.
fn build(suspending: bool, write: impl FnOnce(&mut FuncBuilder)) -> Result<Function, BuildError> {
    let env = env();
    let mut f = new(&env, suspending);
    write(&mut f);
    f.finish(&env)
}

type Refusal = (Option<(BlockId, u32)>, K);

fn refusal(result: Result<Function, BuildError>) -> Refusal {
    match result {
        Ok(_) => panic!("the function is taken"),
        Err(e) => {
            assert!(e.to_string().contains(&*e.func));
            (e.place, e.kind)
        }
    }
}

/// Why a direct function is refused.
fn refused(write: impl FnOnce(&mut FuncBuilder)) -> Refusal {
    refusal(build(false, write))
}

/// Why a suspending function is refused.
fn refused_waiting(write: impl FnOnce(&mut FuncBuilder)) -> Refusal {
    refusal(build(true, write))
}

fn taken(write: impl FnOnce(&mut FuncBuilder)) -> Function {
    build(false, write).unwrap_or_else(|e| panic!("{e}"))
}

fn at(b: u32, i: u32) -> Option<(BlockId, u32)> {
    Some((BlockId(b), i))
}

fn retain(f: &mut FuncBuilder, dst: Reg) {
    f.push(Inst::Retain { dst, src: GIVEN });
}

fn release(f: &mut FuncBuilder, value: Reg) {
    f.push(Inst::Release { value });
}

// ---- the function as a whole ----

#[test]
fn a_signature_has_limits() {
    let env = env();
    let with = |params: usize, results: usize| {
        let int = TyRef::of(INT);
        let sig = Signature::direct(vec![Param::borrowed(int); params], vec![int; results]);
        let pos = Pos::new(SourceId(0), 0, 0);
        let mut f = FuncBuilder::new(&env, "f", FuncKind::Function, pos, sig);
        let values: Vec<Reg> = (0..results as u32).map(Reg).collect();
        f.push(Inst::Return {
            values: List::of(&values),
        });
        f.finish(&env)
    };
    // 255 parameters and the function object.
    assert_eq!(MAX_PARAMS, 256);
    assert!(with(256, 2).is_ok());
    assert_eq!(refusal(with(257, 0)), (None, K::TooManyParams));
    assert_eq!(refusal(with(3, 3)), (None, K::TooManyResults));
}

#[test]
fn a_register_is_declared_as_its_type_is() {
    let declared = |ty: RegType, hold| {
        refused(|f| {
            f.reg(RegDecl { ty, hold });
            f.push(END);
        })
        .1
    };
    let r = Reg(5);
    let (int, str) = (RegType::from(INT), RegType::from(STR));
    let lasting = Hold::Borrowed(None);
    assert_eq!(
        declared(str, Hold::Plain),
        K::Register(r, Broken::NotOwned(r))
    );
    assert_eq!(
        declared(int, Hold::Owned),
        K::Register(r, Broken::NoCount(r))
    );
    assert_eq!(declared(int, lasting), K::Register(r, Broken::NoCount(r)));
    // A failure has one owner, and a mark is no count.
    for ty in [RegType::Failure, RegType::Reader(LIST)] {
        assert_eq!(declared(ty, lasting), K::Register(r, Broken::NotOwned(r)));
        assert_eq!(
            declared(ty, Hold::Plain),
            K::Register(r, Broken::NotOwned(r))
        );
    }
    assert_eq!(
        declared(RegType::Mark, Hold::Owned),
        K::Register(r, Broken::NoCount(r))
    );
    assert_eq!(
        declared(RegType::Cursor, Hold::Owned),
        K::Register(r, Broken::NoCount(r))
    );
    // The owner is there, and is one.
    let owner = |o: Reg| declared(str, Hold::Borrowed(Some(o)));
    assert_eq!(owner(Reg(9)), K::Register(r, Broken::Missing));
    assert_eq!(owner(N), K::Register(r, Broken::Owner { reg: r, from: N }));
    assert_eq!(
        owner(GIVEN),
        K::Register(
            r,
            Broken::Owner {
                reg: r,
                from: GIVEN
            }
        )
    );
    let none = RegType::from(TypeId(99));
    assert_eq!(declared(none, Hold::Plain), K::Register(r, Broken::Missing));
}

#[test]
fn blocks_and_handlers_are_there() {
    assert_eq!(
        refused(|f| f.start(BlockId(7))),
        (None, K::NoBlock(BlockId(7)))
    );
    assert_eq!(
        refused(|f| f.push(Inst::Jump { to: BlockId(7) })),
        (at(0, 0), K::NoBlock(BlockId(7)))
    );
    assert_eq!(
        refused(|f| {
            let failure = f.owned(RegType::Failure);
            f.handler(CATCH, BlockId(7), failure, None);
            f.push(END);
        }),
        (None, K::NoBlock(BlockId(7)))
    );
    assert_eq!(
        refused(|f| f.protect(Some(HandlerId(0)))),
        (None, K::NoHandler(HandlerId(0)))
    );
    // A handler is inside one that was made before it.
    assert_eq!(
        refused(|f| {
            let failure = f.owned(RegType::Failure);
            let entry = f.block();
            f.handler(CATCH, entry, failure, Some(HandlerId(0)));
        }),
        (None, K::NoHandler(HandlerId(0)))
    );
}

#[test]
fn a_block_ends_once() {
    assert_eq!(refused(|_| {}), (None, K::Unfinished(BlockId(0))));
    assert_eq!(
        refused(|f| {
            f.push(END);
            f.push(END);
        }),
        (at(0, 1), K::AfterEnd)
    );
    // One that is not reached may be left as it is.
    let f = taken(|f| {
        f.block();
        f.push(END);
    });
    assert_eq!(f.blocks(), 1);
}

#[test]
fn nothing_goes_to_the_first_block() {
    assert_eq!(
        refused(|f| {
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
            f.push(Inst::Jump { to: BlockId(0) });
        }),
        (at(0, 1), K::ToStart)
    );
}

#[test]
fn a_direct_function_does_not_wait() {
    let savepoint = |f: &mut FuncBuilder| {
        let dst = f.plain(RegType::Mark);
        f.push(Inst::Savepoint { dst });
        f.push(END);
    };
    assert_eq!(refused(savepoint), (at(0, 0), K::WaitInDirect));
    assert!(build(true, savepoint).is_ok());
}

#[test]
fn an_operand_is_what_the_table_asks_for() {
    let (place, kind) = refused(|f| {
        let dst = f.plain(INT);
        f.push(Inst::IntNeg { dst, a: YES });
        f.push(END);
    });
    assert_eq!(place, at(0, 0));
    let K::Rule(e) = kind else { panic!("{kind}") };
    assert_eq!(e.operand, "a");
    assert_eq!(e.broken, Broken::Type(TypeRule::Is(INT)));
}

// ---- full and empty ----

#[test]
fn a_register_is_full_where_it_is_read() {
    // One without a count.
    assert_eq!(
        refused(|f| {
            let (dst, empty) = (f.plain(INT), f.plain(INT));
            f.push(Inst::IntNeg { dst, a: empty });
            f.push(END);
        }),
        (at(0, 0), K::Empty(R6))
    );
    // One that is filled on one way there and not on the other.
    assert_eq!(
        refused(|f| {
            let (n, dst) = (f.plain(INT), f.plain(INT));
            let (fills, after) = (f.block(), f.block());
            f.push(Inst::Branch {
                cond: YES,
                then: fills,
                otherwise: after,
            });
            f.start(fills);
            f.push(Inst::Const { dst: n, value: ONE });
            f.push(Inst::Jump { to: after });
            f.start(after);
            f.push(Inst::IntNeg { dst, a: n });
            f.push(END);
        }),
        (at(2, 0), K::Empty(R5))
    );
    // An owned one that was moved.
    assert_eq!(
        refused(|f| {
            let s = f.owned(STR);
            retain(f, s);
            release(f, s);
            release(f, s);
            f.push(END);
        }),
        (at(0, 2), K::Empty(R5))
    );
}

#[test]
fn what_a_loop_writes_on_the_way_in_is_not_there_on_the_way_out() {
    let list_loop = |read_after: bool| {
        move |f: &mut FuncBuilder| {
            let (index, item, n) = (f.plain(INT), f.lasting(STR), f.plain(INT));
            let (head, body, done) = (f.block(), f.block(), f.block());
            f.push(Inst::Copy { dst: index, src: N });
            f.push(Inst::Jump { to: head });
            f.start(head);
            f.push(Inst::ListNext {
                item,
                list: WORDS,
                at: index,
                body,
                done,
            });
            f.start(body);
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
            f.push(Inst::Len {
                dst: n,
                value: item,
            });
            f.push(Inst::Jump { to: head });
            f.start(done);
            if read_after {
                f.push(Inst::Len {
                    dst: n,
                    value: item,
                });
            }
            f.push(END);
        }
    };
    taken(list_loop(false));
    assert_eq!(refused(list_loop(true)), (at(3, 0), K::Empty(R6)));
}

#[test]
fn a_count_is_not_written_over() {
    assert_eq!(
        refused(|f| {
            let s = f.owned(STR);
            retain(f, s);
            retain(f, s);
            release(f, s);
            f.push(END);
        }),
        (at(0, 1), K::Full(R5))
    );
}

#[test]
fn a_register_is_written_once() {
    assert_eq!(
        refused(|f| {
            let (cursor, both) = (f.plain(RegType::Cursor), f.lasting(STR));
            let (body, done) = (f.block(), f.block());
            f.push(Inst::MapStart {
                dst: cursor,
                map: NAMES,
            });
            f.push(Inst::MapNext {
                key: both,
                value: both,
                map: NAMES,
                cursor,
                body,
                done,
            });
            f.start(body);
            f.push(END);
            f.start(done);
            f.push(END);
        }),
        (at(0, 1), K::Twice(R6))
    );
}

#[test]
fn a_return_gives_every_count_back() {
    assert_eq!(
        refused(|f| {
            let s = f.owned(STR);
            retain(f, s);
            f.push(END);
        }),
        (at(0, 1), K::LostCount(R5))
    );
    // Neither a failure that is none nor a moved parameter is forgotten.
    assert_eq!(
        refused(|f| {
            let dst = f.owned(RegType::Failure);
            f.push(Inst::NoFailure { dst });
            f.push(END);
        }),
        (at(0, 1), K::LostCount(R5))
    );
    let env = env();
    let sig = Signature::direct([Param::moved(TyRef::of(STR))], []);
    let pos = Pos::new(SourceId(0), 0, 0);
    let mut f = FuncBuilder::new(&env, "f", FuncKind::Function, pos, sig);
    f.push(END);
    assert_eq!(refusal(f.finish(&env)), (at(0, 0), K::LostCount(Reg(0))));
    // What fails gives back by its map: that is no loss.
    taken(|f| {
        let s = f.owned(STR);
        retain(f, s);
        f.push(Inst::Fault {
            kind: FaultKind::Internal,
            message: s,
        });
    });
}

/// A branch, one side of which does `one`, and then a common end.
fn sides(f: &mut FuncBuilder, one: impl FnOnce(&mut FuncBuilder)) {
    let (then, after) = (f.block(), f.block());
    f.push(Inst::Branch {
        cond: YES,
        then,
        otherwise: after,
    });
    f.start(then);
    one(f);
    f.push(Inst::Jump { to: after });
    f.start(after);
}

#[test]
fn all_edges_into_a_block_agree() {
    let (place, kind) = refused(|f| {
        let s = f.owned(STR);
        retain(f, s);
        sides(f, |f| release(f, s));
        f.push(FAILS);
    });
    let disagree = K::EdgesDisagree {
        block: BlockId(2),
        reg: R5,
    };
    assert_eq!(kind, disagree);
    assert!(place == at(0, 1) || place == at(1, 1));
    // A register without a count that is not read again is as good as empty.
    taken(|f| {
        let n = f.plain(INT);
        sides(f, |f| f.push(Inst::Copy { dst: n, src: N }));
        f.push(END);
    });
}

// ---- borrows ----

#[test]
fn an_owner_stays_as_it_is_while_it_is_borrowed_from() {
    // `item` is read from `words`, and then `words` is given away.
    let borrowing = |change: fn(&mut FuncBuilder, Reg)| {
        move |f: &mut FuncBuilder| {
            let words = f.owned(LIST);
            let item = f.borrowed(STR, words);
            let n = f.plain(INT);
            f.push(Inst::Retain {
                dst: words,
                src: WORDS,
            });
            f.push(Inst::ListGet {
                dst: item,
                list: words,
                index: N,
            });
            change(f, words);
            f.push(Inst::Len {
                dst: n,
                value: item,
            });
            release(f, words);
            f.push(END);
        }
    };
    taken(borrowing(|_, _| {}));
    let borrowed = K::Borrowed { owner: R5, by: R6 };
    let gives = borrowing(|f, words| {
        release(f, words);
        f.push(Inst::NewList {
            dst: words,
            items: List::EMPTY,
        });
    });
    assert_eq!(refused(gives), (at(0, 2), borrowed.clone()));
    let changes = borrowing(|f, words| {
        let s = f.owned(STR);
        retain(f, s);
        f.push(Inst::ListAppend {
            list: words,
            value: s,
        });
    });
    assert_eq!(refused(changes), (at(0, 3), borrowed));
}

#[test]
fn an_instruction_does_not_read_what_it_changes() {
    assert_eq!(
        refused(|f| {
            let (s, dst) = (f.owned(STR), f.owned(STR));
            retain(f, s);
            f.push(Inst::Concat {
                dst,
                left: Use::take(s),
                right: s,
            });
            release(f, dst);
            f.push(END);
        }),
        (at(0, 1), K::MovedAndRead(R5))
    );
    // Nor what is borrowed from it.
    assert_eq!(
        refused(|f| {
            let (words, item) = (f.owned(LIST), f.borrowed(LIST, R5));
            f.push(Inst::Retain {
                dst: words,
                src: WORDS,
            });
            f.push(Inst::Copy {
                dst: item,
                src: words,
            });
            f.push(Inst::Concat {
                dst: words,
                left: Use::take(words),
                right: item,
            });
            release(f, words);
            f.push(END);
        }),
        (at(0, 2), K::Borrowed { owner: R5, by: R6 })
    );
}

#[test]
fn a_register_borrows_from_an_owner_that_is_full() {
    // It says that it borrows from `s`, and is given what outlives the frame.
    assert_eq!(
        refused(|f| {
            let s = f.owned(STR);
            let (part, n) = (f.borrowed(STR, s), f.plain(INT));
            f.push(Inst::Const {
                dst: part,
                value: TEXT,
            });
            f.push(Inst::Len {
                dst: n,
                value: part,
            });
            f.push(END);
        }),
        (at(0, 0), K::NoOwner { owner: R5, by: R6 })
    );
}

// ---- handlers ----

#[test]
fn a_handler_finds_what_it_reads() {
    let write = |full: bool| {
        move |f: &mut FuncBuilder| {
            let (s, failure) = (f.owned(STR), f.owned(RegType::Failure));
            let entry = f.block();
            let h = f.handler(CATCH, entry, failure, None);
            retain(f, s);
            f.protect(Some(h));
            f.push(MAY_FAIL);
            release(f, s);
            if full {
                retain(f, s);
            }
            f.push(MAY_FAIL);
            if !full {
                retain(f, s);
            }
            release(f, s);
            f.push(END);
            f.protect(None);
            f.start(entry);
            release(f, failure);
            release(f, s);
            f.push(END);
        }
    };
    let f = taken(write(true));
    assert_eq!(f.kept().to_vec(0), [R5]);
    let empty = K::EmptyInHandler {
        handler: HandlerId(0),
        reg: R5,
    };
    assert_eq!(refused(write(false)), (at(0, 3), empty));
}

#[test]
fn a_failure_goes_to_a_register_of_its_own() {
    // What it held before is given back first, and no handler sees it.
    let f = taken(|f| {
        let failure = f.owned(RegType::Failure);
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        f.push(Inst::NoFailure { dst: failure });
        f.protect(Some(h));
        f.push(MAY_FAIL);
        release(f, failure);
        f.push(END);
        f.start(entry);
        release(f, failure);
        f.push(END);
    });
    assert_eq!(f.owned().to_vec(0), [R5]);
    assert!(f.kept().to_vec(0).is_empty());
    // It is one for failures.
    let (_, kind) = refused(|f| {
        let s = f.owned(STR);
        let entry = f.block();
        let h = f.handler(CATCH, entry, s, None);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.push(END);
        f.start(entry);
        release(f, s);
        f.push(END);
    });
    assert_eq!(kind, K::FailureRegister(HandlerId(0)));
}

#[test]
fn an_entry_belongs_to_one_handler_and_to_failures() {
    let (_, kind) = refused(|f| {
        let failure = f.owned(RegType::Failure);
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        f.handler(HandlerKind::Cleanup, entry, failure, None);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.push(END);
        f.start(entry);
        release(f, failure);
        f.push(END);
    });
    assert_eq!(kind, K::SharedEntry(HandlerId(1)));
    let refusal = refused(|f| {
        let failure = f.owned(RegType::Failure);
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.push(Inst::Jump { to: entry });
        f.start(entry);
        release(f, failure);
        f.push(END);
    });
    assert_eq!(refusal, (at(0, 1), K::IntoHandler(BlockId(1))));
}

#[test]
fn a_rollback_is_the_first_thing_that_a_catch_does() {
    let with = |kind: HandlerKind, before: bool, other: bool| {
        move |f: &mut FuncBuilder| {
            let mark = f.plain(RegType::Mark);
            let (failure, none) = (f.owned(RegType::Failure), f.owned(RegType::Failure));
            let n = f.plain(INT);
            let entry = f.block();
            let h = f.handler(kind, entry, failure, None);
            f.push(Inst::NoFailure { dst: none });
            f.push(Inst::Savepoint { dst: mark });
            f.protect(Some(h));
            f.push(MAY_FAIL);
            f.protect(None);
            f.push(Inst::ReleaseSavepoint { mark });
            release(f, none);
            f.push(END);
            f.start(entry);
            if before {
                f.push(Inst::Copy { dst: n, src: N });
            }
            f.push(Inst::Rollback {
                mark,
                failure: if other { none } else { failure },
            });
            release(f, none);
            release(f, failure);
            f.push(END);
        }
    };
    assert!(build(true, with(CATCH, false, false)).is_ok());
    assert_eq!(
        refused_waiting(with(CATCH, true, false)),
        (at(1, 1), K::Rollback)
    );
    assert_eq!(
        refused_waiting(with(CATCH, false, true)),
        (at(1, 0), K::Rollback)
    );
    let cleanup = with(HandlerKind::Cleanup, false, false);
    assert_eq!(refused_waiting(cleanup), (at(1, 0), K::Rollback));
}

/// A handler gives back at its entry only what no other way brings, full, to
/// where its code goes.
#[test]
fn a_handler_keeps_what_the_other_ways_bring() {
    // `s` is not read again after the `catch`. Where nothing fails it is
    // still full there, so where something fails it is too.
    let f = taken(|f| {
        let (s, t) = (f.owned(STR), f.owned(STR));
        let failure = f.owned(RegType::Failure);
        let (entry, after) = (f.block(), f.block());
        let h = f.handler(CATCH, entry, failure, None);
        retain(f, s);
        f.protect(Some(h));
        retain(f, t);
        f.push(MAY_FAIL);
        release(f, t);
        f.protect(None);
        f.push(Inst::Jump { to: after });
        f.start(entry);
        release(f, failure);
        f.push(Inst::Jump { to: after });
        f.start(after);
        f.push(FAILS);
    });
    // `t` is full at the site, and the unwinding gives it back.
    assert_eq!(f.owned().to_vec(0), [R5, R6]);
    assert_eq!(f.kept().to_vec(0), [R5]);
    assert_eq!(f.owned().to_vec(1), [R5]);
    // Where the ways do not agree without the handler, nothing is kept that
    // would make them agree.
    let (_, kind) = refused(|f| {
        let (s, failure) = (f.owned(STR), f.owned(RegType::Failure));
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        retain(f, s);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.protect(None);
        sides(f, |f| release(f, s));
        f.push(FAILS);
        f.start(entry);
        release(f, failure);
        f.push(END);
    });
    assert!(matches!(kind, K::EdgesDisagree { reg: R5, .. }), "{kind}");
}

// ---- cycles ----

#[test]
fn every_cycle_has_a_check() {
    let looping = |check: Option<CheckMode>| {
        move |f: &mut FuncBuilder| {
            let (head, body, done) = (f.block(), f.block(), f.block());
            f.push(Inst::Jump { to: head });
            f.start(head);
            f.push(Inst::Branch {
                cond: YES,
                then: body,
                otherwise: done,
            });
            f.start(body);
            if let Some(mode) = check {
                f.push(Inst::SignalCheck { mode });
            }
            f.push(Inst::Jump { to: head });
            f.start(done);
            f.push(END);
        }
    };
    taken(looping(Some(CheckMode::Deliver)));
    taken(looping(Some(CheckMode::Hold)));
    let (_, kind) = refused(looping(None));
    assert!(matches!(kind, K::NoCheck(_)), "{kind}");
}

#[test]
fn a_cycle_through_a_handler_has_a_check_too() {
    // A site fails to a handler, which goes back to before the site. What
    // stands after the site is not on that cycle.
    let retry = |check: bool| {
        move |f: &mut FuncBuilder| {
            let failure = f.owned(RegType::Failure);
            let (again, entry) = (f.block(), f.block());
            let h = f.handler(CATCH, entry, failure, None);
            f.push(Inst::Jump { to: again });
            f.start(again);
            f.protect(Some(h));
            f.push(MAY_FAIL);
            f.protect(None);
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
            f.push(END);
            f.start(entry);
            release(f, failure);
            if check {
                f.push(Inst::SignalCheck {
                    mode: CheckMode::Hold,
                });
            }
            f.push(Inst::Jump { to: again });
        }
    };
    taken(retry(true));
    let (_, kind) = refused(retry(false));
    assert!(matches!(kind, K::NoCheck(_)), "{kind}");
}

// ---- what the builder leaves out ----

#[test]
fn what_is_not_reached_is_left_out() {
    let f = taken(|f| {
        let failure = f.owned(RegType::Failure);
        let (dead, entry, end) = (f.block(), f.block(), f.block());
        // Nothing can fail into this handler: what it protects is not
        // reached.
        let h = f.handler(CATCH, entry, failure, None);
        f.push(Inst::Jump { to: end });
        f.start(dead);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.push(Inst::Jump { to: end });
        f.start(entry);
        release(f, failure);
        f.push(END);
        f.start(end);
        f.push(END);
    });
    assert_eq!(f.blocks(), 2);
    assert!(f.handlers().is_empty());
    assert!(f.sites().is_empty());
    let first = f.code(BlockId(0)).next().map(|i| i.inst);
    assert_eq!(first, Some(Inst::Jump { to: BlockId(1) }));
}
