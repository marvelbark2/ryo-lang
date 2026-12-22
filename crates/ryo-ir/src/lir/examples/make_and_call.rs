#![doc = include_str!("make_and_call.md")]

use super::{End, Example, FuncTable, Kit, Needs, SiteTable, run};
use crate::image::ConstValue;
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::{FieldId, TypeId};
use crate::lir::inst::Inst;
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, Ret, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
fn twice(f: fn(int) -> int, x: int) -> int {
  f(f(x))
}

fn next(x: int) -> int {
  x + 1
}

fn make_and_call(base: int, rate: decimal, limit: decimal?) -> int {
  let adjust = (x: int) => {
    if limit != null && x * rate > limit { base } else { x + base }
  }
  twice(adjust, 10) + twice(next, 10)
}
";

const BASE: FieldId = FieldId(0);
const RATE: FieldId = FieldId(1);
const LIMIT: FieldId = FieldId(2);

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("make_and_call", SOURCE);
    let int = TypeId::INT;
    let maybe = TyRef::nullable(TypeId::DECIMAL);
    let function = kit.image.add_type(
        "fn(int) -> int",
        Kind::Function {
            params: [int.into()].into(),
            result: Ret::Value(int.into()),
        },
    );
    let adjust_env = kit.image.add_type(
        "make_and_call.lambda",
        Kind::Closure {
            function,
            captures: [
                FieldDecl::new("base", int),
                FieldDecl::new("rate", TypeId::DECIMAL),
                FieldDecl::new("limit", maybe),
            ]
            .into(),
        },
    );
    let next_env = kit.image.add_type(
        "next.value",
        Kind::Closure {
            function,
            captures: [].into(),
        },
    );
    let ints = |n| vec![TyRef::of(int); n];
    // A function value may wait, so whoever calls one is suspending.
    let twice_sig =
        Signature::suspending([Param::borrowed(function), Param::borrowed(int)], ints(1));
    let next_sig = Signature::direct([Param::borrowed(int)], ints(1));
    let adjust_sig =
        Signature::direct([Param::borrowed(adjust_env), Param::borrowed(int)], ints(1));
    let value_sig = Signature::direct([Param::borrowed(next_env), Param::borrowed(int)], ints(1));
    let entry_sig = Signature::suspending(
        [
            Param::borrowed(int),
            Param::borrowed(TypeId::DECIMAL),
            Param::borrowed(maybe),
        ],
        ints(1),
    );
    let twice = kit.image.declare(twice_sig.clone());
    let next = kit.image.declare(next_sig.clone());
    let adjust = kit.image.declare(adjust_sig.clone());
    let next_value = kit.image.declare(value_sig.clone());
    let id = kit.image.declare(entry_sig.clone());
    let (one, ten) = (kit.int(1), kit.int(10));
    let next_constant = kit.constant(next_env, ConstValue::Function(next_value));

    let mut f = kit.func("twice", FuncKind::Function, "fn ^twice", &twice_sig);
    let (callee, x) = (f.param(0), f.param(1));
    let (first, second) = (f.plain(int), f.plain(int));
    f.at(kit.at("f(^f(x))"));
    f.push(Inst::CallValue {
        results: List::of(&[first]),
        callee,
        args: List::of(&[x]),
    });
    f.at(kit.at("^f(f(x))"));
    f.push(Inst::CallValue {
        results: List::of(&[second]),
        callee,
        args: List::of(&[first]),
    });
    f.ret(&[second]);
    kit.define(twice, f);

    let mut f = kit.func("next", FuncKind::Function, "fn ^next", &next_sig);
    let x = f.param(0);
    let number = f.plain(int);
    f.konst(number, one);
    f.at(kit.at("^x + 1"));
    f.push(Inst::IntAdd {
        dst: number,
        a: x,
        b: number,
    });
    f.ret(&[number]);
    kit.define(next, f);

    let mut f = kit.func(
        "make_and_call.lambda",
        FuncKind::Lambda,
        "^(x: int) =>",
        &adjust_sig,
    );
    let (own, x) = (f.param(0), f.param(1));
    let limit = f.plain(RegType::Value(maybe));
    let cond = f.plain(TypeId::BOOL);
    let [some, most, rate, product] = [(); 4].map(|()| f.plain(TypeId::DECIMAL));
    let (base, sum) = (f.plain(int), f.plain(int));
    let [bounded, over, under] = [(); 3].map(|()| f.block());
    f.push(Inst::FieldGet {
        dst: limit,
        object: own,
        field: LIMIT,
    });
    f.push(Inst::IsNull {
        dst: cond,
        value: limit,
    });
    f.branch(cond, under, bounded);

    f.start(bounded);
    f.push(Inst::IntToDec { dst: some, a: x });
    f.push(Inst::FieldGet {
        dst: rate,
        object: own,
        field: RATE,
    });
    f.at(kit.at("^x * rate"));
    f.push(Inst::DecMul {
        dst: product,
        a: some,
        b: rate,
    });
    f.at(kit.at("x * rate > ^limit"));
    f.push(Inst::FromNullable {
        dst: most,
        src: Use::read(limit),
    });
    f.push(Inst::Lt {
        dst: cond,
        a: most,
        b: product,
    });
    f.branch(cond, over, under);

    f.start(over);
    f.push(Inst::FieldGet {
        dst: base,
        object: own,
        field: BASE,
    });
    f.ret(&[base]);

    f.start(under);
    f.push(Inst::FieldGet {
        dst: base,
        object: own,
        field: BASE,
    });
    f.at(kit.at("^x + base"));
    f.push(Inst::IntAdd {
        dst: sum,
        a: x,
        b: base,
    });
    f.ret(&[sum]);
    kit.define(adjust, f);

    // What the value `next` calls: it drops the function object.
    let mut f = kit.func("next.value", FuncKind::Added, "fn ^next", &value_sig);
    let x = f.param(1);
    let result = f.plain(int);
    f.push(Inst::Call {
        results: List::of(&[result]),
        func: next,
        args: List::of(&[Use::read(x)]),
    });
    f.ret(&[result]);
    kit.define(next_value, f);

    let mut f = kit.func(
        "make_and_call",
        FuncKind::Function,
        "fn ^make_and_call",
        &entry_sig,
    );
    let (base, rate, limit) = (f.param(0), f.param(1), f.param(2));
    let closure = f.owned(adjust_env);
    let x = f.plain(int);
    let left = f.plain(int);
    let value = f.lasting(next_env);
    let (right, sum) = (f.plain(int), f.plain(int));
    f.push(Inst::NewClosure {
        dst: closure,
        func: adjust,
        ty: adjust_env,
        captures: List::of(&[base, rate, limit]),
    });
    f.konst(x, ten);
    f.at(kit.at("^twice(adjust"));
    f.push(Inst::CallWait {
        results: List::of(&[left]),
        func: twice,
        args: List::of(&[Use::read(closure), Use::read(x)]),
    });
    f.konst(value, next_constant);
    f.konst(x, ten);
    f.at(kit.at("^twice(next"));
    f.push(Inst::CallWait {
        results: List::of(&[right]),
        func: twice,
        args: List::of(&[Use::read(value), Use::read(x)]),
    });
    f.at(kit.at("^twice(adjust, 10) +"));
    f.push(Inst::IntAdd {
        dst: sum,
        a: left,
        b: right,
    });
    f.push(Inst::Release { value: closure });
    f.ret(&[sum]);
    kit.define(id, f);

    let null = kit.constant(maybe, ConstValue::Null);
    let limit = kit.constant(maybe, ConstValue::Decimal(16 * 10i128.pow(18)));
    let mut case = |about, base, cents, limit, result| {
        let args = vec![kit.int(base), kit.cents(cents), limit];
        run(about, args, End::Done(vec![kit.int(result)]))
    };
    let runs = vec![
        case("has a limit", 3, 1_50, limit, 15),
        case("has none", 3, 1_50, null, 28),
    ];
    Example {
        name: "make_and_call",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs {
            closures: true,
            ..Needs::NOTHING
        },
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // twice
    FuncTable {
        words: 7,
        results: &[2],
        regs: &[3, 4, 5, 6],
        sites: &[
            SiteTable {
                op: "call_value",
                at: (1, 4),
                handler: None,
                writes: &[2],
                owned: &[],
                live: Some(&[0]),
            },
            SiteTable {
                op: "call_value",
                at: (1, 2),
                handler: None,
                writes: &[3],
                owned: &[],
                live: Some(&[]),
            },
        ],
        kept: &[],
    },
    // next
    FuncTable {
        words: 5,
        results: &[2],
        regs: &[3, 4],
        sites: &[SiteTable {
            op: "int_add",
            at: (5, 2),
            handler: None,
            writes: &[1],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // make_and_call.lambda
    FuncTable {
        words: 19,
        results: &[2],
        regs: &[3, 4, 5, 8, 9, 11, 13, 15, 17, 18],
        sites: &[
            SiteTable {
                op: "dec_mul",
                at: (10, 24),
                handler: None,
                writes: &[7],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (10, 35),
                handler: None,
                writes: &[5],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (10, 57),
                handler: None,
                writes: &[9],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
    // next.value
    FuncTable {
        words: 6,
        results: &[2],
        regs: &[3, 4, 5],
        sites: &[SiteTable {
            op: "call",
            at: (4, 3),
            handler: None,
            writes: &[2],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // make_and_call
    FuncTable {
        words: 15,
        results: &[2],
        regs: &[3, 4, 6, 9, 10, 11, 12, 13, 14],
        sites: &[
            SiteTable {
                op: "call_wait",
                at: (12, 2),
                handler: None,
                writes: &[5],
                owned: &[3],
                live: Some(&[3]),
            },
            SiteTable {
                op: "call_wait",
                at: (12, 22),
                handler: None,
                writes: &[7],
                owned: &[3],
                live: Some(&[3, 5]),
            },
            SiteTable {
                op: "int_add",
                at: (12, 2),
                handler: None,
                writes: &[8],
                owned: &[3],
                live: None,
            },
        ],
        kept: &[],
    },
];
