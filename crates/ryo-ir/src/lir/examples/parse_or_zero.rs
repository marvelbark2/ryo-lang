#![doc = include_str!("parse_or_zero.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, SiteTable, run};
use crate::lir::func::{FuncKind, HandlerKind, Param, Signature};
use crate::lir::id::TypeId;
use crate::lir::inst::Inst;
use crate::lir::operand::FieldInit;
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
error Unreadable(text: str) -> 400
error TooMany(limit: int) -> 422

fn share(text: str) -> int {
  let n = int.parse(text) catch _ => throw Unreadable(text: text)
  require n <= 1000 else TooMany(limit: 1000)
  1000 % n
}

fn parse_or_zero(text: str) -> int {
  share(text) catch {
    Unreadable => 0
    Fault => -1
  }
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("parse_or_zero", SOURCE);
    let int = TypeId::INT;
    let mut error = |name: &str, status, message: &str, field| {
        kit.image.add_type(
            name,
            Kind::Error {
                status,
                fields: [field].into(),
                default_message: message.into(),
            },
        )
    };
    let unreadable = error(
        "Unreadable",
        400,
        "unreadable",
        FieldDecl::new("text", TypeId::STR),
    );
    let too_many = error("TooMany", 422, "too many", FieldDecl::new("limit", int));
    let sig = Signature::direct([Param::borrowed(TypeId::STR)], [TyRef::of(int)]);
    let share = kit.image.declare(sig.clone());
    let id = kit.image.declare(sig.clone());
    let [thousand, zero, minus] = [1000, 0, -1].map(|n| kit.int(n));

    let mut f = kit.func("share", FuncKind::Function, "fn ^share", &sig);
    let text = f.param(0);
    let read = f.plain(RegType::nullable(int));
    let cond = f.plain(TypeId::BOOL);
    let copy = f.owned(TypeId::STR);
    let bad_text = f.owned(unreadable);
    let (n, limit) = (f.plain(int), f.plain(int));
    let bad_number = f.owned(too_many);
    let rest = f.plain(int);
    let [none, some, refused, fine] = [(); 4].map(|()| f.block());
    f.push(Inst::Parse { dst: read, text });
    f.push(Inst::IsNull {
        dst: cond,
        value: read,
    });
    f.branch(cond, none, some);

    f.start(none);
    f.push(Inst::Retain {
        dst: copy,
        src: text,
    });
    f.push(Inst::NewObject {
        dst: bad_text,
        ty: unreadable,
        fields: List::of(&[FieldInit::Value(copy)]),
    });
    f.at(kit.at("^throw Unreadable"));
    f.push(Inst::Throw { error: bad_text });

    f.start(some);
    f.at(kit.at("^int.parse(text)"));
    f.push(Inst::FromNullable {
        dst: n,
        src: Use::read(read),
    });
    f.konst(limit, thousand);
    f.push(Inst::Le {
        dst: cond,
        a: n,
        b: limit,
    });
    f.branch(cond, fine, refused);

    f.start(refused);
    f.push(Inst::NewObject {
        dst: bad_number,
        ty: too_many,
        fields: List::of(&[FieldInit::Value(limit)]),
    });
    f.at(kit.at("^require n <= 1000"));
    f.push(Inst::Throw { error: bad_number });

    f.start(fine);
    f.at(kit.at("^1000 % n"));
    f.push(Inst::IntRem {
        dst: rest,
        a: limit,
        b: n,
    });
    f.ret(&[rest]);
    kit.define(share, f);

    let mut f = kit.func(
        "parse_or_zero",
        FuncKind::Function,
        "fn ^parse_or_zero",
        &sig,
    );
    let text = f.param(0);
    let result = f.plain(int);
    let failure = f.owned(RegType::Failure);
    let class = f.plain(int);
    let error = f.borrowed(TypeId::ERROR, failure);
    let cond = f.plain(TypeId::BOOL);
    let [caught, is_error, first, second, none] = [(); 5].map(|()| f.block());
    let h = f.handler(HandlerKind::Catch { faults: true }, caught, failure, None);
    f.protect(Some(h));
    f.at(kit.at("^share(text) catch"));
    f.push(Inst::Call {
        results: List::of(&[result]),
        func: share,
        args: List::of(&[Use::read(text)]),
    });
    f.ret(&[result]);

    f.protect(None);
    f.start(caught);
    f.push(Inst::FailureKind {
        dst: class,
        failure,
    });
    f.push(Inst::Switch {
        value: class,
        targets: List::of(&[none, is_error, second]),
        otherwise: none,
    });

    f.start(is_error);
    f.push(Inst::FailureError {
        dst: error,
        failure: Use::read(failure),
    });
    f.push(Inst::IsType {
        dst: cond,
        value: error,
        ty: unreadable,
    });
    f.branch(cond, first, none);

    f.start(first);
    f.push(Inst::Release { value: failure });
    f.konst(result, zero);
    f.ret(&[result]);

    f.start(second);
    f.push(Inst::Release { value: failure });
    f.konst(result, minus);
    f.ret(&[result]);

    f.start(none);
    f.push(Inst::Rethrow { failure });
    kit.define(id, f);

    let limit = kit.object(too_many, &[thousand]);
    let six = kit.int(6);
    let refused = End::Failed(Fails::Error {
        error: limit,
        at: kit.at("^require n <= 1000"),
    });
    let mut case = |about, text: &str, end| run(about, vec![kit.str(text)], end);
    let runs = vec![
        case("has nothing to catch", "7", End::Done(vec![six])),
        case("takes the arm of the error", "seven", End::Done(vec![zero])),
        case("takes the arm of the fault", "0", End::Done(vec![minus])),
        case("fails with what no arm takes", "1001", refused),
    ];
    Example {
        name: "parse_or_zero",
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
    // share
    FuncTable {
        words: 13,
        results: &[2],
        regs: &[3, 4, 6, 7, 8, 9, 10, 11, 12],
        sites: &[
            SiteTable {
                op: "throw",
                at: (4, 37),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "from_nullable",
                at: (4, 10),
                handler: None,
                writes: &[5],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "throw",
                at: (5, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "int_rem",
                at: (6, 2),
                handler: None,
                writes: &[8],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
    // parse_or_zero
    FuncTable {
        words: 9,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8],
        sites: &[
            SiteTable {
                op: "call",
                at: (10, 2),
                handler: Some(0),
                writes: &[1],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "failure_error",
                at: (10, 2),
                handler: None,
                writes: &[4],
                owned: &[2],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (10, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
        ],
        kept: &[&[]],
    },
];
