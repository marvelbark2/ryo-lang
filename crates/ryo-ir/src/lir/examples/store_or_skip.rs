#![doc = include_str!("store_or_skip.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, Run, SiteTable, Wait, run};
use crate::lir::abi::SignalKind;
use crate::lir::func::{FuncKind, HandlerKind, Param, Signature};
use crate::lir::id::{Reg, SiteId, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{CheckMode, FieldInit};
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
error Taken(user: str) -> 409

fn store(name: str) -> void {
  require name != \"\" else Taken(user: name)
}

fn store_or_skip(names: [str]) -> int {
  var stored = 0
  for name in names {
    store(name) catch {
      Taken => { continue }
    }
    stored += 1
  }
  stored
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("store_or_skip", SOURCE);
    let int = TypeId::INT;
    let names_type = kit.image.add_type(
        "[str]",
        Kind::List {
            elem: TypeId::STR.into(),
        },
    );
    let taken = kit.image.add_type(
        "Taken",
        Kind::Error {
            status: 409,
            fields: [FieldDecl::new("user", TypeId::STR)].into(),
            default_message: "taken".into(),
        },
    );
    let store_sig = Signature::direct([Param::borrowed(TypeId::STR)], []);
    let entry_sig = Signature::suspending([Param::borrowed(names_type)], [TyRef::of(int)]);
    let store = kit.image.declare(store_sig.clone());
    let id = kit.image.declare(entry_sig.clone());
    let [before_first, zero, one] = [-1, 0, 1].map(|n| kit.int(n));
    let empty = kit.str("");

    // It stands for one that writes to the database: that is what a
    // savepoint is for.
    let mut f = kit.func("store", FuncKind::Function, "fn ^store(", &store_sig);
    let name = f.param(0);
    let nothing = f.lasting(TypeId::STR);
    let cond = f.plain(TypeId::BOOL);
    let copy = f.owned(TypeId::STR);
    let error = f.owned(taken);
    let (refused, fine) = (f.block(), f.block());
    f.konst(nothing, empty);
    f.push(Inst::Eq {
        dst: cond,
        a: name,
        b: nothing,
    });
    f.branch(cond, refused, fine);
    f.start(refused);
    f.push(Inst::Retain {
        dst: copy,
        src: name,
    });
    f.push(Inst::NewObject {
        dst: error,
        ty: taken,
        fields: List::of(&[FieldInit::Value(copy)]),
    });
    f.at(kit.at("^require name"));
    f.push(Inst::Throw { error });
    f.start(fine);
    f.ret(&[]);
    kit.define(store, f);

    let mut f = kit.func(
        "store_or_skip",
        FuncKind::Function,
        "fn ^store_or_skip",
        &entry_sig,
    );
    let names = f.param(0);
    let (stored, at) = (f.plain(int), f.plain(int));
    let name = f.lasting(TypeId::STR);
    let mark = f.plain(RegType::Mark);
    let number = f.plain(int);
    let failure = f.owned(RegType::Failure);
    let error = f.borrowed(TypeId::ERROR, failure);
    let cond = f.plain(TypeId::BOOL);
    let [head, body, caught, skip, none, end] = [(); 6].map(|()| f.block());
    let h = f.handler(HandlerKind::Catch { faults: false }, caught, failure, None);

    f.konst(stored, zero);
    f.konst(at, before_first);
    f.jump(head);

    f.start(head);
    f.push(Inst::ListNext {
        item: name,
        list: names,
        at,
        body,
        done: end,
    });

    f.start(body);
    f.at(kit.at("^for name"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    // The savepoint is around the operand and not inside the handler: if one
    // of its instructions fails, that is not caught here.
    f.at(kit.at("^store(name) catch"));
    f.push(Inst::Savepoint { dst: mark });
    f.protect(Some(h));
    f.push(Inst::Call {
        results: List::EMPTY,
        func: store,
        args: List::of(&[Use::read(name)]),
    });
    f.protect(None);
    f.push(Inst::ReleaseSavepoint { mark });
    f.konst(number, one);
    f.at(kit.at("^stored += 1"));
    f.push(Inst::IntAdd {
        dst: stored,
        a: stored,
        b: number,
    });
    f.jump(head);

    f.start(caught);
    f.at(kit.at("^store(name) catch"));
    f.push(Inst::Rollback { mark, failure });
    f.push(Inst::FailureError {
        dst: error,
        failure: Use::read(failure),
    });
    f.push(Inst::IsType {
        dst: cond,
        value: error,
        ty: taken,
    });
    f.branch(cond, skip, none);

    f.start(skip);
    f.push(Inst::Release { value: failure });
    f.jump(head);

    f.start(none);
    f.push(Inst::Rethrow { failure });

    f.start(end);
    f.ret(&[stored]);
    kit.define(id, f);

    let some = kit.strs(names_type, &["ann", "", "bob"]);
    let (one, two) = (kit.int(1), kit.int(2));
    let single = kit.strs(names_type, &["ann"]);
    // The sites of `store_or_skip`: 0 the check, 1 `savepoint`, 2 the call,
    // 3 `release_savepoint`, 4 the addition, 5 `rollback`.
    let wait = |site, live: &[Reg], steps, signal| Wait {
        func: id,
        site: SiteId(site),
        live: live.to_vec(),
        steps,
        signal,
    };
    let runs = vec![
        run("never waits", vec![some], End::Done(vec![two])),
        Run {
            waits: vec![wait(5, &[names, stored, at, failure], 2, None)],
            ..run("waits to roll back", vec![some], End::Done(vec![two]))
        },
        Run {
            waits: vec![
                wait(1, &[names, stored, at, name], 1, None),
                wait(3, &[names, stored, at], 1, None),
            ],
            ..run(
                "waits on both sides of the call",
                vec![single],
                End::Done(vec![one]),
            )
        },
        Run {
            waits: vec![wait(
                1,
                &[names, stored, at, name],
                1,
                Some(SignalKind::Cancel),
            )],
            ..run(
                "is cancelled while it waits",
                vec![some],
                End::Failed(Fails::Signal(SignalKind::Cancel)),
            )
        },
    ];
    Example {
        name: "store_or_skip",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs::NOTHING,
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // store
    FuncTable {
        words: 7,
        results: &[],
        regs: &[2, 3, 4, 5, 6],
        sites: &[SiteTable {
            op: "throw",
            at: (3, 2),
            handler: None,
            writes: &[],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // store_or_skip
    FuncTable {
        words: 12,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8, 9, 10, 11],
        sites: &[
            SiteTable {
                op: "signal_check",
                at: (8, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: Some(&[0, 1, 2, 3]),
            },
            SiteTable {
                op: "savepoint",
                at: (9, 4),
                handler: None,
                writes: &[4],
                owned: &[],
                live: Some(&[0, 1, 2, 3]),
            },
            SiteTable {
                op: "call",
                at: (9, 4),
                handler: Some(0),
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "release_savepoint",
                at: (9, 4),
                handler: None,
                writes: &[],
                owned: &[],
                live: Some(&[0, 1, 2]),
            },
            SiteTable {
                op: "int_add",
                at: (12, 4),
                handler: None,
                writes: &[1],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "rollback",
                at: (9, 4),
                handler: None,
                writes: &[],
                owned: &[6],
                live: Some(&[0, 1, 2, 6]),
            },
            SiteTable {
                op: "failure_error",
                at: (9, 4),
                handler: None,
                writes: &[7],
                owned: &[6],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (9, 4),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
        ],
        kept: &[&[]],
    },
];
