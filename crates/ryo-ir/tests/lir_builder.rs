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
use ryo_ir::lir::ty::{Kind, Ret, TyRef};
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
    let elem = TyRef::of(INT);
    let ints = b.add_type("[int]", Kind::List { elem });
    b.add_constant(Constant::new(ints, ConstValue::List([].into())));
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
    let mut env = env();
    let int = TyRef::of(INT);
    let function = Kind::Function {
        params: [].into(),
        result: Ret::Value(int),
    };
    let function = env.add_type("fn(): int", function);
    let object = Kind::Closure {
        function,
        captures: [].into(),
    };
    let object = env.add_type("fn(): int at 1:1", object);
    let with_first = |first: TypeId, params: usize, results: usize| {
        let mut all = vec![Param::borrowed(int); params];
        all[0] = Param::borrowed(TyRef::of(first));
        let sig = Signature::direct(all, vec![int; results]);
        let pos = Pos::new(SourceId(0), 0, 0);
        let mut f = FuncBuilder::new(&env, "f", FuncKind::Function, pos, sig);
        let values: Vec<Reg> = (1..=results as u32).map(Reg).collect();
        f.push(Inst::Return {
            values: List::of(&values),
        });
        f.finish(&env)
    };
    // 255 parameters, and before them the function object, which is no
    // parameter of the language.
    assert_eq!(MAX_PARAMS, 256);
    assert!(with_first(INT, 255, 2).is_ok());
    assert_eq!(refusal(with_first(INT, 256, 0)), (None, K::TooManyParams));
    // A function value is not the object of the function's own body.
    assert_eq!(
        refusal(with_first(function, 256, 0)),
        (None, K::TooManyParams)
    );
    assert!(with_first(object, 256, 2).is_ok());
    assert_eq!(
        refusal(with_first(object, 257, 0)),
        (None, K::TooManyParams)
    );
    assert_eq!(refusal(with_first(INT, 4, 3)), (None, K::TooManyResults));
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

/// The place in a list goes up as the item is written, so one register for
/// both would have two values.
#[test]
fn a_register_is_not_updated_and_written_at_once() {
    let looping = |one: bool| {
        move |f: &mut FuncBuilder| {
            let (at, other) = (f.plain(INT), f.plain(INT));
            let ints = f.lasting(TypeId(15));
            let (head, body, done) = (f.block(), f.block(), f.block());
            f.push(Inst::Const {
                dst: ints,
                value: ConstId(2),
            });
            f.push(Inst::Const {
                dst: at,
                value: ONE,
            });
            f.push(Inst::Jump { to: head });
            f.start(head);
            f.push(Inst::ListNext {
                item: if one { at } else { other },
                list: ints,
                at,
                body,
                done,
            });
            f.start(body);
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
            f.push(Inst::Jump { to: head });
            f.start(done);
            f.push(END);
        }
    };
    taken(looping(false));
    assert_eq!(refused(looping(true)), (at(1, 0), K::Twice(R5)));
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
                proved: false,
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

/// The same, however many registers borrow from the owner, and whichever of
/// them is read later.
#[test]
fn an_owner_of_many_stays_as_it_is_too() {
    let many = |borrowers: usize, read_later: Option<usize>| {
        move |f: &mut FuncBuilder| {
            let words = f.owned(LIST);
            let items: Vec<Reg> = (0..borrowers).map(|_| f.borrowed(STR, words)).collect();
            let n = f.plain(INT);
            f.push(Inst::Retain {
                dst: words,
                src: WORDS,
            });
            for &dst in &items {
                f.push(Inst::ListGet {
                    dst,
                    list: words,
                    index: N,
                    proved: false,
                });
            }
            release(f, words);
            if let Some(i) = read_later {
                f.push(Inst::Len {
                    dst: n,
                    value: items[i],
                });
            }
            f.push(END);
        }
    };
    for borrowers in [1, 64, 65, 200] {
        taken(many(borrowers, None));
        for i in [0, borrowers / 2, borrowers - 1] {
            let by = Reg(R6.0 + i as u32);
            assert_eq!(
                refused(many(borrowers, Some(i))),
                (at(0, 1 + borrowers as u32), K::Borrowed { owner: R5, by })
            );
        }
    }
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

/// Writes a function in which a handler reads what is borrowed from `words`
/// and never `words` itself, and ends by failing. `before` stands between
/// the borrowing and the site.
fn reads_an_item(before: impl Fn(&mut FuncBuilder, Reg)) -> impl Fn(&mut FuncBuilder) {
    move |f| {
        let words = f.owned(LIST);
        let item = f.borrowed(STR, words);
        let failure = f.owned(RegType::Failure);
        let n = f.plain(INT);
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        f.push(Inst::Retain {
            dst: words,
            src: WORDS,
        });
        f.push(Inst::ListGet {
            dst: item,
            list: words,
            index: N,
            proved: false,
        });
        before(f, words);
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.protect(None);
        f.push(FAILS);
        f.start(entry);
        f.push(Inst::Len {
            dst: n,
            value: item,
        });
        f.push(FAILS);
    }
}

#[test]
fn a_handler_keeps_the_owner_of_what_it_reads() {
    let f = taken(reads_an_item(|_, _| {}));
    assert_eq!(f.owned().to_vec(1), [R5]);
    assert_eq!(f.kept().to_vec(0), [R5]);
    // A wait before the site: the handler reads the item after it, the code
    // that goes on reads the condition and the text of the fault. Nobody
    // reads the owner. It is in the owned map alone, for the unwinding.
    let waits = |f: &mut FuncBuilder, _| {
        let dst = f.plain(RegType::Mark);
        f.push(Inst::Savepoint { dst });
    };
    let f = build(true, reads_an_item(waits)).unwrap();
    assert_eq!(f.owned().to_vec(0), [R5]);
    assert_eq!(f.live().to_vec(0), [YES, GIVEN, R6]);
    // An owner cannot be given away before: the handler reads the item later.
    let borrowed = K::Borrowed { owner: R5, by: R6 };
    assert_eq!(refused(reads_an_item(release)), (at(0, 2), borrowed));
}

/// The first handler holds its failure, and a site in it fails into the
/// second one. Both go on to a block that ends by failing, where nothing may
/// be full on one way and empty on the other: so the second handler keeps
/// what the first one holds, although it never names it.
#[test]
fn a_handler_keeps_the_failure_of_another() {
    let f = taken(|f| {
        let (first, second) = (f.owned(RegType::Failure), f.owned(RegType::Failure));
        let (entry, inner, join) = (f.block(), f.block(), f.block());
        let outer = f.handler(HandlerKind::Cleanup, entry, first, None);
        let nested = f.handler(HandlerKind::Cleanup, inner, second, None);
        f.protect(Some(outer));
        f.push(MAY_FAIL);
        f.protect(None);
        f.push(END);
        f.start(entry);
        f.protect(Some(nested));
        f.push(MAY_FAIL);
        f.protect(None);
        f.push(Inst::Jump { to: join });
        f.start(inner);
        release(f, second);
        f.push(Inst::Jump { to: join });
        f.start(join);
        f.push(FAILS);
    });
    assert!(f.kept().to_vec(0).is_empty());
    assert_eq!(f.kept().to_vec(1), [R5]);
}

/// A handler that fills a register of something borrowed needs the owner,
/// whether or not its code names it otherwise.
#[test]
fn a_handler_keeps_the_owner_of_what_it_fills() {
    let f = taken(|f| {
        let words = f.owned(LIST);
        let part = f.borrowed(STR, words);
        let failure = f.owned(RegType::Failure);
        let entry = f.block();
        let h = f.handler(CATCH, entry, failure, None);
        f.push(Inst::Retain {
            dst: words,
            src: WORDS,
        });
        f.protect(Some(h));
        f.push(MAY_FAIL);
        f.protect(None);
        f.push(FAILS);
        f.start(entry);
        f.push(Inst::Const {
            dst: part,
            value: TEXT,
        });
        f.push(FAILS);
    });
    assert_eq!(f.kept().to_vec(0), [R5]);
}

/// What a site writes is empty when it fails.
#[test]
fn a_site_does_not_write_what_its_handler_reads() {
    let write = |same: bool| {
        move |f: &mut FuncBuilder| {
            let (n, m) = (f.plain(INT), f.plain(INT));
            let failure = f.owned(RegType::Failure);
            let entry = f.block();
            let h = f.handler(CATCH, entry, failure, None);
            f.push(Inst::Copy { dst: n, src: N });
            f.protect(Some(h));
            f.push(Inst::IntAdd {
                dst: if same { n } else { m },
                a: N,
                b: N,
            });
            f.protect(None);
            f.push(END);
            f.start(entry);
            release(f, failure);
            f.push(Inst::Copy { dst: m, src: n });
            f.push(END);
        }
    };
    taken(write(false));
    let handler = HandlerId(0);
    let empty = K::EmptyInHandler { handler, reg: R5 };
    assert_eq!(refused(write(true)), (at(0, 1), empty));
}

/// What a handler does not take goes to the next one outwards that does, and
/// all that this one reads is full at the site.
#[test]
fn a_site_has_what_the_outer_handler_reads() {
    const ERRORS: HandlerKind = HandlerKind::Catch { faults: false };
    let write = |full: bool| {
        move |f: &mut FuncBuilder| {
            let (n, m) = (f.plain(INT), f.plain(INT));
            let failure = f.owned(RegType::Failure);
            let entries = [f.block(), f.block(), f.block()];
            let mut h = None;
            for (entry, kind) in entries.into_iter().zip([CATCH, ERRORS, ERRORS]) {
                h = Some(f.handler(kind, entry, failure, h));
            }
            f.push(Inst::Copy { dst: n, src: N });
            // It ends by a fault, or goes on.
            f.protect(h);
            f.push(Inst::IntAdd {
                dst: if full { m } else { n },
                a: N,
                b: N,
            });
            f.protect(None);
            f.push(END);
            for entry in entries {
                f.start(entry);
                release(f, failure);
                if entry == entries[0] {
                    f.push(Inst::Copy { dst: m, src: n });
                }
                f.push(END);
            }
        }
    };
    taken(write(true));
    let handler = HandlerId(0);
    let empty = K::EmptyInHandler { handler, reg: R5 };
    assert_eq!(refused(write(false)), (at(0, 1), empty));
}

/// The failure of a handler goes to a register that may hold an earlier one,
/// which the unwinding gives back: what was borrowed from that is gone.
#[test]
fn a_handler_does_not_read_from_an_earlier_failure() {
    const ERRORS: HandlerKind = HandlerKind::Catch { faults: false };
    let write = |inside: bool| {
        move |f: &mut FuncBuilder| {
            let failure = f.owned(RegType::Failure);
            let error = f.borrowed(TypeId::ERROR, failure);
            let name = f.owned(STR);
            let (first, second) = (f.block(), f.block());
            let one = f.handler(ERRORS, first, failure, None);
            let two = f.handler(ERRORS, second, failure, None);
            let read = |f: &mut FuncBuilder| {
                f.push(Inst::FailureError {
                    dst: error,
                    failure: Use::read(failure),
                });
            };
            f.protect(Some(one));
            f.push(Inst::CallValue {
                results: List::EMPTY,
                callee: Reg(0),
                args: List::EMPTY,
            });
            f.protect(None);
            f.push(END);
            f.start(first);
            read(f);
            f.protect(Some(two));
            f.push(Inst::CallValue {
                results: List::EMPTY,
                callee: Reg(0),
                args: List::EMPTY,
            });
            f.protect(None);
            release(f, failure);
            f.push(END);
            f.start(second);
            if inside {
                read(f);
            }
            f.push(Inst::ErrorName { dst: name, error });
            release(f, name);
            release(f, failure);
            f.push(END);
        }
    };
    let mut env = env();
    let function = Kind::Function {
        params: [].into(),
        result: Ret::Void,
    };
    let function = env.add_type("fn()", function);
    let build = |inside: bool| {
        let sig = Signature::suspending([Param::borrowed(TyRef::of(function))], []);
        let pos = Pos::new(SourceId(0), 0, 0);
        let mut f = FuncBuilder::new(&env, "f", FuncKind::Function, pos, sig);
        write(inside)(&mut f);
        f.finish(&env)
    };
    // It reads the error that it caught itself.
    build(true).unwrap_or_else(|e| panic!("{e}"));
    let empty = K::EmptyInHandler {
        handler: HandlerId(1),
        reg: Reg(2),
    };
    assert_eq!(refusal(build(false)), (at(2, 0), empty));
}

/// The unwinding releases an owner that the handler fills anew. What was
/// borrowed from the earlier value is gone then, and nothing reads it, also
/// not after a jump.
#[test]
fn a_handler_does_not_read_from_an_owner_that_it_fills_anew() {
    // `s` is lent to `part`, and what is read of it goes to `n` or `OTHER`.
    type Read = fn(&mut FuncBuilder, Reg, Reg, Reg);
    const OTHER: Reg = Reg(7);
    let write = |fills: bool, jumps: bool, read: Read| {
        move |f: &mut FuncBuilder| {
            let s = f.owned(STR);
            let part = f.borrowed(STR, s);
            assert_eq!(f.borrowed(STR, s), OTHER);
            let n = f.plain(INT);
            let failure = f.owned(RegType::Failure);
            let (entry, after) = (f.block(), f.block());
            let h = f.handler(CATCH, entry, failure, None);
            retain(f, s);
            f.push(Inst::Copy { dst: part, src: s });
            f.protect(Some(h));
            f.push(MAY_FAIL);
            f.protect(None);
            release(f, s);
            f.push(END);
            f.start(entry);
            release(f, failure);
            if jumps {
                f.push(Inst::Jump { to: after });
                f.start(after);
            }
            if fills {
                retain(f, s);
            }
            read(f, s, part, n);
            release(f, s);
            f.push(END);
        }
    };
    let reads: [Read; 5] = [
        |f, _, part, _| {
            f.push(Inst::Copy {
                dst: part,
                src: part,
            })
        },
        |f, _, part, _| {
            f.push(Inst::Copy {
                dst: OTHER,
                src: part,
            })
        },
        |f, _, part, n| {
            f.push(Inst::Len {
                dst: n,
                value: part,
            })
        },
        |f, _, part, n| {
            f.push(Inst::Copy {
                dst: OTHER,
                src: part,
            });
            f.push(Inst::Len {
                dst: n,
                value: OTHER,
            });
        },
        // It borrows anew too late.
        |f, s, part, n| {
            f.push(Inst::Len {
                dst: n,
                value: part,
            });
            f.push(Inst::Copy { dst: part, src: s });
        },
    ];
    let borrowed = K::Borrowed { owner: R5, by: R6 };
    for read in reads {
        assert_eq!(
            refused(write(true, false, read)),
            (at(1, 1), borrowed.clone())
        );
        assert_eq!(
            refused(write(true, true, read)),
            (at(2, 0), borrowed.clone())
        );
        // A handler that leaves the owner as it is keeps it, and may read.
        assert_eq!(taken(write(false, false, read)).kept().to_vec(0), [R5]);
    }
    // What is borrowed from the new value can be read, and nothing is kept.
    let anew: Read = |f, s, part, n| {
        f.push(Inst::Copy { dst: part, src: s });
        f.push(Inst::Len {
            dst: n,
            value: part,
        });
    };
    for jumps in [false, true] {
        assert!(taken(write(true, jumps, anew)).kept().to_vec(0).is_empty());
    }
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

/// Where the handlers can be made to agree, and something else is wrong, the
/// refusal says that and not where they did not agree before. It says where
/// they do not agree if the register is wrong either way.
#[test]
fn a_refusal_names_what_is_wrong() {
    let write = |wrong: bool, end: Inst<'static>| {
        move |f: &mut FuncBuilder| {
            let (s, t) = (f.owned(STR), f.owned(STR));
            let failure = f.owned(RegType::Failure);
            let (entry, after, other) = (f.block(), f.block(), f.block());
            let h = f.handler(CATCH, entry, failure, None);
            retain(f, s);
            f.protect(Some(h));
            f.push(MAY_FAIL);
            f.protect(None);
            f.push(Inst::Branch {
                cond: YES,
                then: after,
                otherwise: other,
            });
            f.start(entry);
            release(f, failure);
            f.push(Inst::Jump { to: after });
            f.start(after);
            f.push(end);
            f.start(other);
            retain(f, t);
            if wrong {
                retain(f, t);
            }
            f.push(FAILS);
        }
    };
    assert_eq!(taken(write(false, FAILS)).kept().to_vec(0), [R5]);
    assert_eq!(refused(write(true, FAILS)), (at(3, 1), K::Full(R6)));
    let (place, kind) = refused(write(false, END));
    assert_eq!(place, at(0, 2));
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

/// The blocks after one that is left out have other numbers, wherever an
/// instruction names them.
#[test]
fn the_blocks_of_a_switch_get_their_new_numbers() {
    let f = taken(|f| {
        let (dead, one, two, other) = (f.block(), f.block(), f.block(), f.block());
        f.push(Inst::Switch {
            value: N,
            targets: List::of(&[two, one]),
            otherwise: other,
        });
        for b in [dead, one, two, other] {
            f.start(b);
            f.push(END);
        }
    });
    assert_eq!(f.blocks(), 4);
    let first = f.code(BlockId(0)).next().map(|i| i.inst);
    let expected = Inst::Switch {
        value: N,
        targets: List::of(&[BlockId(2), BlockId(1)]),
        otherwise: BlockId(3),
    };
    assert_eq!(first, Some(expected));
}
