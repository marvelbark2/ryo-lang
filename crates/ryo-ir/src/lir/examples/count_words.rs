#![doc = include_str!("count_words.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, SiteTable, run};
use crate::image::ConstValue;
use crate::lir::abi::FaultKind;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::{ConstId, FieldId, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{CheckMode, FieldInit, Step};
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
type Tally { words: map<str, int>, total: int }

fn count_words(weights: map<str, int>, rounds: int) -> Tally {
  var tally: Tally = { words: [:], total: 0 }
  var total: int(0..50) = 0
  for round in 1..rounds {
    for word, weight in weights {
      tally.words[word] = (tally.words[word] ?? 0) + weight
      total += weight
    }
  }
  tally.total = total
  tally
}
";

const WORDS: FieldId = FieldId(0);
const TOTAL: FieldId = FieldId(1);

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("count_words", SOURCE);
    let int = TypeId::INT;
    let map_type = kit.image.add_type(
        "map<str, int>",
        Kind::Map {
            key: TypeId::STR.into(),
            value: int.into(),
        },
    );
    let tally_type = kit.image.add_type(
        "Tally",
        Kind::Record {
            fields: [
                FieldDecl::new("words", map_type),
                FieldDecl::new("total", int),
            ]
            .into(),
            row_of: None,
        },
    );
    let sig = Signature::direct(
        [Param::borrowed(map_type), Param::borrowed(int)],
        [TyRef::of(tally_type)],
    );
    let id = kit.image.declare(sig.clone());
    let [zero, one, fifty] = [0, 1, 50].map(|n| kit.int(n));
    let message = kit.str("`total` must be from 0 to 50");

    let mut f = kit.func("count_words", FuncKind::Function, "fn ^count_words", &sig);
    let (weights, rounds) = (f.param(0), f.param(1));
    let words = f.owned(map_type);
    let number = f.plain(int);
    let tally = f.owned(tally_type);
    let (total, round) = (f.plain(int), f.plain(int));
    let cond = f.plain(TypeId::BOOL);
    let cursor = f.plain(RegType::Cursor);
    let word = f.lasting(TypeId::STR);
    let weight = f.plain(int);
    let current = f.borrowed(map_type, tally);
    let known = f.plain(RegType::nullable(int));
    let (count, next) = (f.plain(int), f.plain(int));
    let [each_round, each_word, body, none, some, add, latch, end] = [(); 8].map(|()| f.block());

    f.push(Inst::NewMap {
        dst: words,
        entries: List::EMPTY,
    });
    f.konst(number, zero);
    f.push(Inst::NewObject {
        dst: tally,
        ty: tally_type,
        fields: List::of(&[FieldInit::Value(words), FieldInit::Value(number)]),
    });
    f.konst(total, zero);
    f.konst(round, one);
    f.push(Inst::Le {
        dst: cond,
        a: round,
        b: rounds,
    });
    f.branch(cond, each_round, end);

    f.start(each_round);
    f.at(kit.at("^for round"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::MapStart {
        dst: cursor,
        map: weights,
    });
    f.jump(each_word);

    f.start(each_word);
    f.push(Inst::MapNext {
        key: word,
        value: weight,
        map: weights,
        cursor,
        body,
        done: latch,
    });

    f.start(body);
    f.at(kit.at("^for word"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::FieldGet {
        dst: current,
        object: tally,
        field: WORDS,
    });
    f.push(Inst::MapGet {
        dst: known,
        map: current,
        key: word,
    });
    f.push(Inst::IsNull {
        dst: cond,
        value: known,
    });
    f.branch(cond, none, some);

    f.start(none);
    f.konst(count, zero);
    f.jump(add);

    f.start(some);
    f.at(kit.at("(^tally.words[word] ??"));
    f.push(Inst::FromNullable {
        dst: count,
        src: Use::read(known),
    });
    f.jump(add);

    f.start(add);
    f.at(kit.at("^(tally.words[word] ?? 0) + weight"));
    f.push(Inst::IntAdd {
        dst: next,
        a: count,
        b: weight,
    });
    f.at(kit.at("^tally.words[word] ="));
    f.push(Inst::Store {
        root: tally,
        path: List::of(&[Step::Field(WORDS), Step::Key(word)]),
        value: next,
    });
    f.at(kit.at("^total += weight"));
    f.push(Inst::IntAdd {
        dst: next,
        a: total,
        b: weight,
    });
    // The new value is checked before the variable has it.
    f.konst(number, zero);
    f.push(Inst::Le {
        dst: cond,
        a: number,
        b: next,
    });
    f.push(Inst::Check { cond, message });
    f.konst(number, fifty);
    f.push(Inst::Le {
        dst: cond,
        a: next,
        b: number,
    });
    f.push(Inst::Check { cond, message });
    f.push(Inst::Copy {
        dst: total,
        src: next,
    });
    f.jump(each_word);

    f.start(latch);
    f.push(Inst::RangeNext {
        at: round,
        end: rounds,
        inclusive: true,
        body: each_round,
        done: end,
    });

    f.start(end);
    f.at(kit.at("^tally.total = total"));
    f.push(Inst::Store {
        root: tally,
        path: List::of(&[Step::Field(TOTAL)]),
        value: total,
    });
    f.ret(&[tally]);
    kit.define(id, f);

    let mut map = |entries: &[(&str, i64)]| -> ConstId {
        let entries = entries.iter().map(|(k, v)| (kit.str(k), kit.int(*v)));
        let entries = entries.collect();
        kit.constant(map_type, ConstValue::Map(entries))
    };
    let (weights, twice) = (map(&[("b", 2), ("a", 5)]), map(&[("a", 10), ("b", 4)]));
    let (none, heavy) = (map(&[]), map(&[("a", 20), ("b", 7), ("c", -30)]));
    let (one, two, three) = (kit.int(1), kit.int(2), kit.int(3));
    let (zero, seven, fourteen) = (kit.int(0), kit.int(7), kit.int(14));
    let once = kit.object(tally_type, &[weights, seven]);
    let both = kit.object(tally_type, &[twice, fourteen]);
    let empty = kit.object(tally_type, &[none, zero]);
    let refused = End::Failed(Fails::Fault {
        kind: FaultKind::Refinement,
        at: kit.at("^total += weight"),
    });
    let runs = vec![
        run(
            "adds up in the order of the keys",
            vec![weights, two],
            End::Done(vec![both]),
        ),
        run("goes round once", vec![weights, one], End::Done(vec![once])),
        run("has no rounds", vec![weights, zero], End::Done(vec![empty])),
        run("has no words", vec![none, three], End::Done(vec![empty])),
        run("refuses a total below 0", vec![heavy, one], refused),
    ];
    Example {
        name: "count_words",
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
    // count_words
    FuncTable {
        words: 20,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 15, 16, 18, 19],
        sites: &[
            SiteTable {
                op: "signal_check",
                at: (5, 2),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (6, 4),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (7, 27),
                handler: None,
                writes: &[13],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (7, 26),
                handler: None,
                writes: &[14],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "store",
                at: (7, 6),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (8, 6),
                handler: None,
                writes: &[14],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "check",
                at: (8, 6),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "check",
                at: (8, 6),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
            SiteTable {
                op: "store",
                at: (11, 2),
                handler: None,
                writes: &[],
                owned: &[4],
                live: None,
            },
        ],
        kept: &[],
    },
];
