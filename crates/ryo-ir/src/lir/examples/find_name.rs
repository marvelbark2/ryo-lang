#![doc = include_str!("find_name.md")]

use super::{End, Example, FuncTable, Kit, Needs, SiteTable, run};
use crate::image::ConstValue;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::TypeId;
use crate::lir::inst::Inst;
use crate::lir::operand::CheckMode;
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{Kind, TyRef};

/// The source.
pub const SOURCE: &str = "\
fn find_name(names: [str], wanted: str, skip: int) -> int? {
  var others = 0
  for i, name in names {
    if i < skip || name == \"\" {
      continue
    }
    if name == wanted {
      return i
    } else {
      others += 1
    }
    if others == 2 && i > 3 {
      break
    }
  }
  null
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("find_name", SOURCE);
    let (int, maybe) = (TypeId::INT, TyRef::nullable(TypeId::INT));
    let names_type = kit.image.add_type(
        "[str]",
        Kind::List {
            elem: TypeId::STR.into(),
        },
    );
    let before_first = kit.int(-1);
    let numbers = [0, 1, 2, 3].map(|n| kit.int(n));
    let empty = kit.str("");
    let null = kit.constant(maybe, ConstValue::Null);
    let sig = Signature::direct(
        [
            Param::borrowed(names_type),
            Param::borrowed(TypeId::STR),
            Param::borrowed(int),
        ],
        [maybe],
    );
    let id = kit.image.declare(sig.clone());

    let mut f = kit.func("find_name", FuncKind::Function, "fn ^find_name", &sig);
    let (names, wanted, skip) = (f.param(0), f.param(1), f.param(2));
    let (others, i) = (f.plain(int), f.plain(int));
    let name = f.lasting(TypeId::STR);
    let (cond, number) = (f.plain(TypeId::BOOL), f.plain(int));
    let text = f.lasting(TypeId::STR);
    let result = f.plain(RegType::Value(maybe));
    let [head, body, or, after, found, other, and, end] = [(); 8].map(|()| f.block());

    f.konst(others, numbers[0]);
    f.konst(i, before_first);
    f.jump(head);

    f.start(head);
    f.push(Inst::ListNext {
        item: name,
        list: names,
        at: i,
        body,
        done: end,
    });

    f.start(body);
    f.at(kit.at("^for i"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Lt {
        dst: cond,
        a: i,
        b: skip,
    });
    f.branch(cond, head, or);

    f.start(or);
    f.konst(text, empty);
    f.push(Inst::Eq {
        dst: cond,
        a: name,
        b: text,
    });
    f.branch(cond, head, after);

    f.start(after);
    f.push(Inst::Eq {
        dst: cond,
        a: name,
        b: wanted,
    });
    f.branch(cond, found, other);

    f.start(found);
    f.push(Inst::ToNullable {
        dst: result,
        src: Use::read(i),
    });
    f.ret(&[result]);

    f.start(other);
    f.konst(number, numbers[1]);
    f.at(kit.at("^others += 1"));
    f.push(Inst::IntAdd {
        dst: others,
        a: others,
        b: number,
    });
    f.konst(number, numbers[2]);
    f.push(Inst::Eq {
        dst: cond,
        a: others,
        b: number,
    });
    f.branch(cond, and, head);

    f.start(and);
    f.konst(number, numbers[3]);
    f.push(Inst::Lt {
        dst: cond,
        a: number,
        b: i,
    });
    f.branch(cond, end, head);

    f.start(end);
    f.konst(result, null);
    f.ret(&[result]);
    kit.define(id, f);

    let mut case = |about, names: &[&str], wanted: &str, skip, at: Option<i64>| {
        let args = vec![kit.strs(names_type, names), kit.str(wanted), kit.int(skip)];
        let end = match at {
            Some(n) => kit.constant(maybe, ConstValue::Int(n)),
            None => null,
        };
        run(about, args, End::Done(vec![end]))
    };
    let runs = vec![
        case(
            "returns from the loop",
            &["", "ann", "bob"],
            "bob",
            1,
            Some(2),
        ),
        case(
            "skips the first ones",
            &["bob", "ann", "bob"],
            "bob",
            1,
            Some(2),
        ),
        case("comes to the end", &["ann"], "bob", 0, None),
        case("has nothing to do", &[], "bob", 0, None),
        case(
            "gives up before the end",
            &["", "", "", "ann", "eve", "bob"],
            "bob",
            0,
            None,
        ),
        case(
            "goes on while it is early",
            &["ann", "eve", "bob"],
            "bob",
            0,
            Some(2),
        ),
    ];
    Example {
        name: "find_name",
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
    // find_name
    FuncTable {
        words: 15,
        results: &[2],
        regs: &[4, 5, 6, 7, 8, 9, 10, 11, 12, 13],
        sites: &[
            SiteTable {
                op: "signal_check",
                at: (2, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (9, 6),
                handler: None,
                writes: &[3],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
];
