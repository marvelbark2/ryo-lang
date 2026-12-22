#![doc = include_str!("digit_sum.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, SiteTable, run};
use crate::lir::abi::FaultKind;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::TypeId;
use crate::lir::inst::Inst;
use crate::lir::operand::CheckMode;
use crate::lir::ty::TyRef;

/// The source.
pub const SOURCE: &str = "\
fn digit_sum(n: int, base: int) -> int {
  var rest = if n < 0 { -n } else { n }
  var sum = 0
  while rest > 0 {
    let digit = rest % base
    sum += digit
    rest = int((rest - digit) / base)
  }
  sum
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("digit_sum", SOURCE);
    let (zero, int) = (kit.int(0), TypeId::INT);
    let sig = Signature::direct(
        [Param::borrowed(int), Param::borrowed(int)],
        [TyRef::of(int)],
    );
    let id = kit.image.declare(sig.clone());

    let mut f = kit.func("digit_sum", FuncKind::Function, "fn ^digit_sum", &sig);
    let (n, base) = (f.param(0), f.param(1));
    let nought = f.plain(int);
    let cond = f.plain(TypeId::BOOL);
    let (rest, sum, digit, whole) = (f.plain(int), f.plain(int), f.plain(int), f.plain(int));
    let quotient = f.plain(TypeId::DECIMAL);
    let (negative, positive, start) = (f.block(), f.block(), f.block());
    let (head, body, end) = (f.block(), f.block(), f.block());

    f.konst(nought, zero);
    f.push(Inst::Lt {
        dst: cond,
        a: n,
        b: nought,
    });
    f.branch(cond, negative, positive);

    f.start(negative);
    f.at(kit.at("{ ^-n }"));
    f.push(Inst::IntNeg { dst: rest, a: n });
    f.jump(start);

    f.start(positive);
    f.push(Inst::Copy { dst: rest, src: n });
    f.jump(start);

    f.start(start);
    f.konst(sum, zero);
    f.jump(head);

    f.start(head);
    f.push(Inst::Lt {
        dst: cond,
        a: nought,
        b: rest,
    });
    f.branch(cond, body, end);

    f.start(body);
    f.at(kit.at("^while"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.at(kit.at("^rest % base"));
    f.push(Inst::IntRem {
        dst: digit,
        a: rest,
        b: base,
    });
    f.at(kit.at("^sum += digit"));
    f.push(Inst::IntAdd {
        dst: sum,
        a: sum,
        b: digit,
    });
    f.at(kit.at("(^rest - digit)"));
    f.push(Inst::IntSub {
        dst: whole,
        a: rest,
        b: digit,
    });
    f.at(kit.at("^(rest - digit) / base"));
    f.push(Inst::IntDiv {
        dst: quotient,
        a: whole,
        b: base,
    });
    f.at(kit.at("^int((rest"));
    f.push(Inst::DecToInt {
        dst: rest,
        a: quotient,
    });
    f.jump(head);

    f.start(end);
    f.ret(&[sum]);
    kit.define(id, f);

    let k = |kit: &mut Kit, n| kit.int(n);
    let runs = vec![
        run(
            "adds the digits",
            vec![k(&mut kit, 34), k(&mut kit, 10)],
            End::Done(vec![k(&mut kit, 7)]),
        ),
        run(
            "takes the other way for a negative number",
            vec![k(&mut kit, -255), k(&mut kit, 16)],
            End::Done(vec![k(&mut kit, 30)]),
        ),
        run(
            "goes nowhere for 0",
            vec![k(&mut kit, 0), k(&mut kit, 10)],
            End::Done(vec![k(&mut kit, 0)]),
        ),
        run(
            "has no remainder in base 0",
            vec![k(&mut kit, 7), k(&mut kit, 0)],
            End::Failed(Fails::Fault {
                kind: FaultKind::DivisionByZero,
                at: kit.at("^rest % base"),
            }),
        ),
        run(
            "cannot negate the smallest number",
            vec![k(&mut kit, i64::MIN), k(&mut kit, 10)],
            End::Failed(Fails::Fault {
                kind: FaultKind::Overflow,
                at: kit.at("{ ^-n }"),
            }),
        ),
    ];
    Example {
        name: "digit_sum",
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
    // digit_sum
    FuncTable {
        words: 13,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8, 9, 10, 11],
        sites: &[
            SiteTable {
                op: "int_neg",
                at: (1, 24),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (3, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_rem",
                at: (4, 16),
                handler: None,
                writes: &[6],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (5, 4),
                handler: None,
                writes: &[5],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_sub",
                at: (6, 16),
                handler: None,
                writes: &[7],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_div",
                at: (6, 15),
                handler: None,
                writes: &[8],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "dec_to_int",
                at: (6, 11),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
];
