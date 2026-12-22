//! Each entry of the instruction table: written in a function, put into an
//! image, read again; and refused when an operand is not what the entry
//! asks for.

use std::collections::{BTreeSet, HashSet};
use std::mem::discriminant;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{
    CallTypes, FaultKind, NativeDecl, NativeParam, ParamForm, PlanSig, ResultShape, SlotType,
    TypeArg, ValueOf,
};
use ryo_ir::lir::builder::{BuildError, BuildErrorKind, FuncBuilder};
use ryo_ir::lir::func::{FuncKind, Function, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, PlanId, Reg,
    SourceId, TypeId,
};
use ryo_ir::lir::inst::{INSTRUCTIONS, Inst, Op, Role};
use ryo_ir::lir::operand::{Branch, CheckMode, FieldInit, Operand, Pair, Step, TextPart};
use ryo_ir::lir::reg::{Hold, RegDecl, RegType, Use};
use ryo_ir::lir::rules::{Broken, Env};
use ryo_ir::lir::table::{Access, Group, OpInfo, TypeRule, Waits};
use ryo_ir::lir::ty::{FieldDecl, Kind, OpaqueClass, Ret, TyRef};
use ryo_ir::lir::wire::{Bytes, List};

// ---- an image that has one of everything ----

const STR: TypeId = TypeId::STR;
const INT: TypeId = TypeId::INT;

macro_rules! ids {
    ($id:ident, $first:expr; $($name:ident),* $(,)?) => {
        ids!(@ $id, $first, $($name,)*);
    };
    (@ $id:ident, $n:expr, $name:ident, $($rest:ident,)*) => {
        const $name: $id = $id($n);
        ids!(@ $id, $n + 1, $($rest,)*);
    };
    (@ $id:ident, $n:expr,) => {};
}

ids!(TypeId, 13; STRS, _INTS, ERRORS, FNS, COUNTS, GROUPS, COLOR, SHAPE, CIRCLE, NAMED, PAIR, BAD);
ids!(TypeId, 25; FN, FN0, ENV, ENV0, PAIRS, WORDS, PATH, PASSWORD, REGEX);
ids!(TypeId, 34; OTHER, ROUND, FN_SHAPE, ENV_SHAPE);
ids!(ConstId, 0; K_INT, K_STR, _K_FN0);
ids!(LetId, 0; LET);
ids!(ContextId, 0; REQ, CTX, CTX_WAITS);
ids!(NativeId, 0; N_LEN, N_PUSH, N_POP, N_SLEEP);
ids!(NativeId, 4; N_MAKE, N_FIND, N_SWAP, N_RUN, N_JOB, N_SET);
ids!(PlanId, 0; PLAN, PLAN_WAITS);
ids!(FuncId, 0; F, F_WAITS, F_ENV, F_ENV0, F_LET, F_CTX, F_CTX_WAITS, F_CIRCLE, F_NARROW);

/// An image with every type, function and other thing that the cases name.
fn world() -> ImageBuilder {
    let mut b = ImageBuilder::new([1; 32]);
    b.add_file("src/world.ryo");
    let list = |elem: TypeId| Kind::List {
        elem: TyRef::of(elem),
    };
    let map = |value: TypeId| Kind::Map {
        key: TyRef::of(STR),
        value: TyRef::of(value),
    };
    let opaque = |encodable, constant_time| Kind::Opaque {
        class: OpaqueClass::Data {
            encodable,
            constant_time,
        },
    };
    let types = [
        ("[str]", list(STR)),
        ("[int]", list(INT)),
        ("[Error]", list(TypeId::ERROR)),
        ("[fn]", list(FN)),
        ("map<str, int>", map(INT)),
        ("map<str, [str]>", map(STRS)),
        (
            "Color",
            Kind::PlainEnum {
                cases: ["red".into(), "green".into()].into(),
            },
        ),
        (
            "Shape",
            Kind::Enum {
                cases: [CIRCLE, NAMED].into(),
            },
        ),
        (
            "circle",
            Kind::Case {
                parent: SHAPE,
                index: 0,
                fields: [FieldDecl::new("r", INT)].into(),
            },
        ),
        (
            "named",
            Kind::Case {
                parent: SHAPE,
                index: 1,
                fields: [FieldDecl::new("name", STR)].into(),
            },
        ),
        (
            "Pair",
            Kind::Record {
                fields: [
                    FieldDecl::new("name", STR),
                    FieldDecl::new("count", INT),
                    FieldDecl::optional("note", STR),
                    FieldDecl::new("tags", STRS),
                ]
                .into(),
                row_of: None,
            },
        ),
        (
            "Bad",
            Kind::Error {
                status: 422,
                fields: [FieldDecl::new("what", STR)].into(),
                default_message: "Bad".into(),
            },
        ),
        (
            "fn(int): str",
            Kind::Function {
                params: [TyRef::of(INT)].into(),
                result: Ret::Value(TyRef::of(STR)),
            },
        ),
        (
            "fn(): int",
            Kind::Function {
                params: [].into(),
                result: Ret::Value(TyRef::of(INT)),
            },
        ),
        (
            "fn(int): str at 7:3",
            Kind::Closure {
                function: FN,
                captures: [FieldDecl::new("a", INT), FieldDecl::new("b", STR)].into(),
            },
        ),
        (
            "fn(): int at 9:3",
            Kind::Closure {
                function: FN0,
                captures: [].into(),
            },
        ),
        (
            "query<Pair>",
            Kind::Query {
                row: TyRef::of(PAIR),
            },
        ),
        (
            "stream<str>",
            Kind::Stream {
                item: TyRef::of(STR),
            },
        ),
        ("Path", opaque(true, false)),
        ("Password", opaque(false, true)),
        (
            "Regex",
            Kind::Opaque {
                class: OpaqueClass::Function,
            },
        ),
        (
            "Other",
            Kind::Enum {
                cases: [ROUND].into(),
            },
        ),
        (
            "round",
            Kind::Case {
                parent: OTHER,
                index: 0,
                fields: [FieldDecl::new("r", INT)].into(),
            },
        ),
        (
            "fn(Shape): int",
            Kind::Function {
                params: [TyRef::of(SHAPE)].into(),
                result: Ret::Value(TyRef::of(INT)),
            },
        ),
        (
            "fn(Shape): int at 11:3",
            Kind::Closure {
                function: FN_SHAPE,
                captures: [].into(),
            },
        ),
    ];
    for (i, (name, kind)) in types.into_iter().enumerate() {
        assert_eq!(b.add_type(name, kind), TypeId(13 + i as u32));
    }
    let borrowed = |t: TypeId| Param::borrowed(TyRef::of(t));
    let one = |t: TypeId| [TyRef::of(t)];
    let signatures = [
        Signature::direct(
            [borrowed(INT), Param::moved(TyRef::of(STR))],
            [TyRef::of(STR), TyRef::of(INT)],
        ),
        Signature::suspending([borrowed(STR)], one(STR)),
        Signature::suspending([borrowed(ENV), borrowed(INT)], one(STR)),
        Signature::direct([borrowed(ENV0)], one(INT)),
        Signature::direct([], one(STR)),
        Signature::direct([], one(PAIR)),
        Signature::suspending([], one(PAIR)),
        Signature::direct([borrowed(CIRCLE)], one(INT)),
        // It takes less than a function of type `FN_SHAPE` is given.
        Signature::direct([borrowed(ENV_SHAPE), borrowed(CIRCLE)], one(INT)),
    ];
    for s in signatures {
        b.declare(s);
    }
    for (ty, value) in [
        (INT, ConstValue::Int(7)),
        (STR, ConstValue::Str("seven".into())),
        (ENV0, ConstValue::Function(F_ENV0)),
    ] {
        b.add_constant(Constant::new(ty, value));
    }
    b.add_let("greeting", TyRef::of(STR), F_LET);
    b.add_context("req", TyRef::of(PAIR), None);
    b.add_context("user", TyRef::of(PAIR), Some(F_CTX));
    b.add_context("account", TyRef::of(PAIR), Some(F_CTX_WAITS));
    let arg = ValueOf::Arg(TypeArg::new(0));
    let ordinary = |t: TypeId| NativeParam::ordinary(ValueOf::fixed(t));
    let native = |symbol: &str, params: &[NativeParam], result, waits| NativeDecl {
        symbol: symbol.into(),
        params: params.into(),
        result,
        waits,
    };
    let int = ResultShape::Value(ryo_ir::lir::abi::SlotType::Fixed(TyRef::of(INT)));
    let push = [NativeParam::RECEIVER, NativeParam::ordinary(arg)];
    b.add_native(native("std_text_width", &[ordinary(STR)], int, false));
    b.add_native(native("std_coll_push", &push, ResultShape::Receiver, false));
    b.add_native(native(
        "std_coll_remove_at",
        &[NativeParam::RECEIVER, ordinary(INT)],
        ResultShape::ReceiverAnd(arg),
        false,
    ));
    let sleep = [ordinary(TypeId::DURATION)];
    b.add_native(native("std_turns_sleep", &sleep, ResultShape::Void, true));
    let open = |nullable| SlotType::Open { nullable };
    let of = NativeParam::of_form;
    let more: [(&str, &[NativeParam], ResultShape); 6] = [
        ("make", &[], ResultShape::Value(open(false))),
        ("find", &[], ResultShape::Value(open(true))),
        (
            "swap",
            &[NativeParam::RECEIVER],
            ResultShape::ReceiverAnd(ValueOf::OPEN),
        ),
        ("run", &[of(ParamForm::Block)], ResultShape::Void),
        (
            "job",
            &[of(ParamForm::Job), of(ParamForm::JobArgs)],
            ResultShape::Void,
        ),
        ("set", &[of(ParamForm::Contexts)], ResultShape::Void),
    ];
    for (symbol, params, result) in more {
        b.add_native(native(symbol, params, result, false));
    }
    b.add_pattern("[a-z]+");
    for waits in [false, true] {
        let sig = PlanSig {
            params: one(INT).into(),
            results: one(PAIR).into(),
            waits,
        };
        b.add_plan(sig, 3, b"bytes of a plan");
    }
    for f in 0..9 {
        let f = FuncId(f);
        let body = body(&b, f).unwrap();
        b.define(f, body);
    }
    b
}

/// A body for a declared function: it ends with a fault.
fn body(b: &ImageBuilder, f: FuncId) -> Result<Function, BuildError> {
    let sig = b.signature(f).unwrap().clone();
    let moved = sig
        .params
        .iter()
        .position(|p| p == &Param::moved(TyRef::of(STR)));
    let mut f = FuncBuilder::new(b, format!("{f}"), FuncKind::Function, POS, sig);
    if let Some(i) = moved {
        let value = f.param(i as u32);
        f.push(Inst::Release { value });
    }
    let message = f.lasting(STR);
    f.push(Inst::Const {
        dst: message,
        value: K_STR,
    });
    f.push(Inst::Fault {
        kind: FaultKind::Internal,
        message,
    });
    f.finish(b)
}

const POS: Pos = Pos::new(SourceId(0), 2, 4);

// ---- the registers of the function that holds a case ----

/// How a register comes to hold something before the case.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// A parameter, borrowed if it has a count.
    Given,
    /// A moved parameter.
    Moved,
    /// Something made in the function: a failure, a mark, a cursor, a reader.
    Made(Hold),
    /// The case fills it.
    To(Hold),
}

use How::{Given, Made, Moved, To};

const OWNED: Hold = Hold::Owned;
const PLAIN: Hold = Hold::Plain;
const LASTING: Hold = Hold::Borrowed(None);

const fn value(ty: TypeId) -> RegType {
    RegType::Value(TyRef::of(ty))
}

const fn maybe(ty: TypeId) -> RegType {
    RegType::Value(TyRef { ty, nullable: true })
}

macro_rules! registers {
    ($($name:ident = $how:expr, $ty:expr;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms, clippy::enum_variant_names)]
        mod number {
            #[derive(Clone, Copy)]
            pub enum N { $($name,)* }
        }
        $(const $name: Reg = Reg(number::N::$name as u32);)*
        const REGISTERS: &[(How, RegType)] = &[$(($how, $ty),)*];
    };
}

registers! {
    R_BOOL = Given, value(TypeId::BOOL);
    R_INT = Given, value(INT);
    R_INT2 = Given, value(INT);
    R_DEC = Given, value(TypeId::DECIMAL);
    R_FLOAT = Given, value(TypeId::FLOAT);
    R_SPAN = Given, value(TypeId::DURATION);
    R_TIME = Given, value(TypeId::TIME);
    R_COLOR = Given, value(COLOR);
    R_MAYBE_INT = Given, maybe(INT);
    R_MAYBE_STR = Given, maybe(STR);
    R_STR = Given, value(STR);
    R_STRS = Given, value(STRS);
    R_ERRORS = Given, value(ERRORS);
    R_FNS = Given, value(FNS);
    R_COUNTS = Given, value(COUNTS);
    R_PAIR = Given, value(PAIR);
    R_SHAPE = Given, value(SHAPE);
    R_ERROR = Given, value(TypeId::ERROR);
    R_FN = Given, value(FN);
    R_FN0 = Given, value(FN0);
    R_PAIRS = Given, value(PAIRS);
    R_WORDS = Given, value(WORDS);
    R_BYTES = Given, value(TypeId::BYTES);
    R_PATH = Given, value(PATH);
    R_PASSWORD = Given, value(PASSWORD);
    R_REGEX = Given, value(REGEX);
    O_STR = Moved, value(STR);
    O_STR2 = Moved, value(STR);
    O_MAYBE_STR = Moved, maybe(STR);
    O_STRS = Moved, value(STRS);
    O_GROUPS = Moved, value(GROUPS);
    O_PAIR = Moved, value(PAIR);
    O_SHAPE = Moved, value(SHAPE);
    O_BAD = Moved, value(BAD);
    M_FAILURE = Made(OWNED), RegType::Failure;
    M_LATER = Made(OWNED), RegType::Failure;
    M_MARK = Made(PLAIN), RegType::Mark;
    M_CURSOR = Made(PLAIN), RegType::Cursor;
    M_READER = Made(OWNED), RegType::Reader(PAIRS);
    T_BOOL = To(PLAIN), value(TypeId::BOOL);
    T_INT = To(PLAIN), value(INT);
    T_INT2 = To(PLAIN), value(INT);
    T_DEC = To(PLAIN), value(TypeId::DECIMAL);
    T_FLOAT = To(PLAIN), value(TypeId::FLOAT);
    T_SPAN = To(PLAIN), value(TypeId::DURATION);
    T_TIME = To(PLAIN), value(TypeId::TIME);
    T_MAYBE_INT = To(PLAIN), maybe(INT);
    T_MARK = To(PLAIN), RegType::Mark;
    T_CURSOR = To(PLAIN), RegType::Cursor;
    T_STR = To(OWNED), value(STR);
    T_MAYBE_STR = To(OWNED), maybe(STR);
    T_STRS = To(OWNED), value(STRS);
    T_MAYBE_STRS = To(OWNED), maybe(STRS);
    T_BYTES = To(OWNED), value(TypeId::BYTES);
    T_ENV_SHAPE = To(OWNED), value(ENV_SHAPE);
    T_COUNTS = To(OWNED), value(COUNTS);
    T_PAIR = To(OWNED), value(PAIR);
    T_MAYBE_PAIR = To(OWNED), maybe(PAIR);
    T_ENV = To(OWNED), value(ENV);
    T_ERROR = To(OWNED), value(TypeId::ERROR);
    T_FAILURE = To(OWNED), RegType::Failure;
    T_READER = To(OWNED), RegType::Reader(PAIRS);
    T_ODD_READER = To(OWNED), RegType::Reader(STRS);
    L_STR = To(LASTING), value(STR);
    L_CIRCLE = To(LASTING), value(CIRCLE);
    P_ERROR = To(Hold::Borrowed(Some(M_FAILURE))), value(TypeId::ERROR);
    P_STR = To(Hold::Borrowed(Some(O_STRS))), value(STR);
}

fn hold(how: How, ty: RegType) -> Hold {
    match (how, ty) {
        (Made(h) | To(h), _) => h,
        (Moved, _) => OWNED,
        (Given, RegType::Value(t)) => match t.ty {
            TypeId::BOOL
            | TypeId::INT
            | TypeId::DECIMAL
            | TypeId::FLOAT
            | TypeId::DURATION
            | TypeId::TIME
            | COLOR => PLAIN,
            _ => LASTING,
        },
        (Given, _) => unreachable!(),
    }
}

/// The block to which a case goes first, and the other one.
const B1: BlockId = BlockId(1);
const B2: BlockId = BlockId(2);

/// A function that holds one instruction, fills before what it reads, and
/// gives back after it what is full.
fn holding(env: &ImageBuilder, case: &Inst<'_>, suspending: bool) -> Result<Function, BuildError> {
    let params = REGISTERS
        .iter()
        .filter(|(how, _)| matches!(how, Given | Moved));
    let params: Vec<Param> = params
        .map(|(how, ty)| match (how, ty) {
            (Moved, RegType::Value(t)) => Param::moved(*t),
            (_, RegType::Value(t)) => Param::borrowed(*t),
            _ => unreachable!(),
        })
        .collect();
    let n = params.len();
    let results = match case {
        Inst::Return { .. } => vec![TyRef::of(STR), TyRef::of(INT)],
        _ => vec![],
    };
    let sig = Signature {
        suspending,
        ..Signature::direct(params, results)
    };
    let mut f = FuncBuilder::new(env, "case", FuncKind::Function, POS, sig);
    for (how, ty) in &REGISTERS[n..] {
        f.reg(RegDecl {
            ty: *ty,
            hold: hold(*how, *ty),
        });
    }
    let owned = |r: Reg| {
        let decl = REGISTERS.get(r.index());
        decl.is_some_and(|(how, ty)| hold(*how, *ty) == OWNED)
    };
    let (mut before, mut moved, mut first) = (BTreeSet::new(), Vec::new(), Vec::new());
    let mut after = Vec::new();
    case.for_each_reg(|r, role, _| match role {
        Role::Write => after.push(r),
        Role::WriteOnFirst => first.push(r),
        _ => {
            before.insert(r);
            if role == Role::Move || role == Role::Take && owned(r) {
                moved.push(r);
            }
        }
    });

    let (b1, b2) = (f.block(), f.block());
    assert_eq!((b1, b2), (B1, B2));
    let release = |f: &mut FuncBuilder, full: &BTreeSet<Reg>| {
        for &value in full.iter().filter(|r| owned(**r)) {
            f.push(Inst::Release { value });
        }
    };
    let all = (0..n as u32).map(Reg);
    let mut full: BTreeSet<Reg> = all.collect();
    release(&mut f, &full.difference(&before).copied().collect());
    full.retain(|r| before.contains(r));
    for &r in &before {
        match r {
            M_FAILURE | M_LATER => f.push(Inst::NoFailure { dst: r }),
            M_MARK => f.push(Inst::Savepoint { dst: r }),
            M_CURSOR => f.push(Inst::MapStart {
                dst: r,
                map: R_COUNTS,
            }),
            M_READER => f.push(Inst::ReaderOpen {
                dst: r,
                source: R_PAIRS,
            }),
            _ => {}
        }
        full.insert(r);
    }
    if let Inst::Rollback { .. } = case {
        // It stands first in a handler, which here takes the failure of a
        // condition.
        let h = f.handler(HandlerKind::Catch { faults: true }, b1, M_FAILURE, None);
        f.push(Inst::Release { value: M_FAILURE });
        f.protect(Some(h));
        f.push(Inst::Check {
            cond: R_BOOL,
            message: K_STR,
        });
        f.protect(None);
        f.push(Inst::Jump { to: b2 });
        f.start(b1);
    }
    f.push(*case);
    full.retain(|r| !moved.contains(r));
    full.extend(after);
    if !case.info().ends {
        release(&mut f, &full);
        f.push(Inst::Return {
            values: List::EMPTY,
        });
        full.clear();
    }
    for b in [b1, b2] {
        if matches!(case, Inst::Rollback { .. }) && b == b1 {
            continue;
        }
        f.start(b);
        release(&mut f, &full);
        f.push(Inst::Return {
            values: List::EMPTY,
        });
    }
    f.finish(env)
}

// ---- the cases ----

const AT: Step = Step::Index {
    at: R_INT,
    proved: false,
};
const PROVED: Step = Step::Index {
    at: R_INT,
    proved: true,
};

/// At least one use of each instruction.
fn cases() -> Vec<Inst<'static>> {
    use Inst::*;
    const STR_ARG: &[Ret] = &[Ret::Value(TyRef::of(STR))];
    let (a, b) = (R_INT, R_INT2);
    let mut all = vec![
        Const {
            dst: L_STR,
            value: K_STR,
        },
        Const {
            dst: T_INT,
            value: K_INT,
        },
        LetGet {
            dst: L_STR,
            id: LET,
        },
        Copy {
            dst: T_INT,
            src: R_INT,
        },
        Copy {
            dst: L_STR,
            src: R_STR,
        },
        Copy {
            dst: T_CURSOR,
            src: M_CURSOR,
        },
        Move {
            dst: T_STR,
            src: O_STR,
        },
        Move {
            dst: T_MAYBE_STR,
            src: O_MAYBE_STR,
        },
        Move {
            dst: T_FAILURE,
            src: M_FAILURE,
        },
        Move {
            dst: T_READER,
            src: M_READER,
        },
        Retain {
            dst: T_STR,
            src: R_STR,
        },
        Retain {
            dst: T_STR,
            src: O_STR,
        },
        Release { value: O_PAIR },
        Release { value: M_READER },
        IntAdd { dst: T_INT, a, b },
        IntSub { dst: T_INT, a, b },
        IntMul {
            dst: T_INT,
            a,
            b: a,
        },
        IntRem { dst: T_INT, a, b },
        IntDiv { dst: T_DEC, a, b },
        IntNeg { dst: T_INT, a },
        DecNeg {
            dst: T_DEC,
            a: R_DEC,
        },
        FloatNeg {
            dst: T_FLOAT,
            a: R_FLOAT,
        },
        DurationAdd {
            dst: T_SPAN,
            a: R_SPAN,
            b: R_SPAN,
        },
        DurationSub {
            dst: T_SPAN,
            a: R_SPAN,
            b: R_SPAN,
        },
        DurationNeg {
            dst: T_SPAN,
            a: R_SPAN,
        },
        DurationMul {
            dst: T_SPAN,
            a: R_SPAN,
            n: a,
        },
        DurationDiv {
            dst: T_SPAN,
            a: R_SPAN,
            n: a,
        },
        DurationRatio {
            dst: T_DEC,
            a: R_SPAN,
            b: R_SPAN,
        },
        TimeAdd {
            dst: T_TIME,
            t: R_TIME,
            d: R_SPAN,
        },
        TimeSub {
            dst: T_TIME,
            t: R_TIME,
            d: R_SPAN,
        },
        TimeDiff {
            dst: T_SPAN,
            a: R_TIME,
            b: R_TIME,
        },
        Not {
            dst: T_BOOL,
            a: R_BOOL,
        },
        Concat {
            dst: T_STR,
            left: Use::read(R_STR),
            right: O_STR,
        },
        Concat {
            dst: T_STR,
            left: Use::take(O_STR),
            right: O_STR2,
        },
        Concat {
            dst: T_STRS,
            left: Use::take(O_STRS),
            right: R_STRS,
        },
        Eq {
            dst: T_BOOL,
            a: R_PAIR,
            b: O_PAIR,
        },
        Eq {
            dst: T_BOOL,
            a: R_MAYBE_INT,
            b: R_MAYBE_INT,
        },
        EqAny {
            dst: T_BOOL,
            a: R_ERROR,
            b: O_BAD,
        },
        Lt {
            dst: T_BOOL,
            a: R_STR,
            b: O_STR,
        },
        Le { dst: T_BOOL, a, b },
        ListContains {
            dst: T_BOOL,
            list: R_STRS,
            value: R_STR,
        },
        ListContainsAny {
            dst: T_BOOL,
            list: R_ERRORS,
            value: R_ERROR,
        },
        MapHas {
            dst: T_BOOL,
            map: R_COUNTS,
            key: R_STR,
        },
        IntToDec { dst: T_DEC, a },
        IntToFloat { dst: T_FLOAT, a },
        DecToInt {
            dst: T_INT,
            a: R_DEC,
        },
        DecToFloat {
            dst: T_FLOAT,
            a: R_DEC,
        },
        FloatToInt {
            dst: T_INT,
            a: R_FLOAT,
        },
        FloatToDec {
            dst: T_DEC,
            a: R_FLOAT,
        },
        Parse {
            dst: T_MAYBE_INT,
            text: R_STR,
        },
        ToNullable {
            dst: T_MAYBE_INT,
            src: Use::read(R_INT),
        },
        ToNullable {
            dst: T_MAYBE_STR,
            src: Use::take(O_STR),
        },
        IsNull {
            dst: T_BOOL,
            value: R_MAYBE_STR,
        },
        FromNullable {
            dst: T_INT,
            src: Use::read(R_MAYBE_INT),
        },
        FromNullable {
            dst: L_STR,
            src: Use::read(R_MAYBE_STR),
        },
        FromNullable {
            dst: T_STR,
            src: Use::take(O_MAYBE_STR),
        },
        TextBuild {
            dst: T_STR,
            parts: List::of(&[
                TextPart::Const(K_STR),
                TextPart::Value {
                    reg: R_INT,
                    places: None,
                },
                TextPart::Value {
                    reg: R_DEC,
                    places: Some(2),
                },
                TextPart::Value {
                    reg: R_DEC,
                    places: None,
                },
                TextPart::Value {
                    reg: O_STR,
                    places: None,
                },
            ]),
        },
        Len {
            dst: T_INT,
            value: R_STRS,
        },
        Len {
            dst: T_INT,
            value: R_STR,
        },
        DecPlaces {
            dst: T_INT,
            value: R_DEC,
        },
        Matches {
            dst: T_BOOL,
            text: R_STR,
            pattern: PatternId(0),
        },
        Check {
            cond: R_BOOL,
            message: K_STR,
        },
        NewObject {
            dst: T_PAIR,
            ty: PAIR,
            fields: List::of(&[
                FieldInit::Value(O_STR),
                FieldInit::Value(R_INT),
                FieldInit::Absent,
                FieldInit::Value(O_STRS),
            ]),
        },
        NewObject {
            dst: T_PAIR,
            ty: PAIR,
            fields: List::of(&[
                FieldInit::Of {
                    record: R_PAIR,
                    field: FieldId(0),
                },
                FieldInit::Of {
                    record: R_PAIR,
                    field: FieldId(1),
                },
                FieldInit::Of {
                    record: R_PAIR,
                    field: FieldId(2),
                },
                FieldInit::Of {
                    record: O_PAIR,
                    field: FieldId(3),
                },
            ]),
        },
        NewList {
            dst: T_STRS,
            items: List::of(&[O_STR, O_STR2]),
        },
        NewList {
            dst: T_STRS,
            items: List::EMPTY,
        },
        NewMap {
            dst: T_COUNTS,
            entries: List::of(&[
                Pair {
                    key: O_STR,
                    value: R_INT,
                },
                Pair {
                    key: O_STR2,
                    value: R_INT,
                },
            ]),
        },
        NewClosure {
            dst: T_ENV,
            func: F_ENV,
            ty: ENV,
            captures: List::of(&[R_INT, O_STR]),
        },
        FieldGet {
            dst: L_STR,
            object: R_PAIR,
            field: FieldId(0),
        },
        FieldGet {
            dst: T_INT,
            object: O_PAIR,
            field: FieldId(1),
        },
        FieldPresent {
            dst: T_BOOL,
            object: R_PAIR,
            field: FieldId(2),
        },
        Store {
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(0))]),
            value: O_STR,
        },
        Store {
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(3)), AT]),
            value: O_STR,
        },
        Store {
            root: O_GROUPS,
            path: List::of(&[Step::Key(R_STR)]),
            value: O_STRS,
        },
        Store {
            root: O_SHAPE,
            path: List::of(&[Step::Case(CIRCLE), Step::Field(FieldId(0))]),
            value: R_INT,
        },
        Store {
            root: O_STRS,
            path: List::of(&[PROVED]),
            value: O_STR,
        },
        SetAbsent {
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(2))]),
        },
        Exchange {
            dst: T_STRS,
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(3))]),
            value: O_STRS,
        },
        // A field that may be absent gives what reading it gives.
        Exchange {
            dst: T_MAYBE_STR,
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(2))]),
            value: O_STR,
        },
        Exchange {
            dst: T_STR,
            root: O_PAIR,
            path: List::of(&[Step::Field(FieldId(3)), AT]),
            value: O_STR,
        },
        Exchange {
            dst: T_INT,
            root: O_SHAPE,
            path: List::of(&[Step::Case(CIRCLE), Step::Field(FieldId(0))]),
            value: R_INT,
        },
        ListGet {
            dst: L_STR,
            list: R_STRS,
            index: R_INT,
            proved: true,
        },
        BytesGet {
            dst: T_INT,
            bytes: R_BYTES,
            index: R_INT,
            proved: false,
        },
        BytesSlice {
            dst: T_BYTES,
            bytes: R_BYTES,
            from: a,
            to: b,
            inclusive: false,
        },
        ListGet {
            dst: P_STR,
            list: O_STRS,
            index: R_INT,
            proved: false,
        },
        ListGet {
            dst: L_STR,
            list: R_STRS,
            index: R_INT,
            proved: false,
        },
        ListSlice {
            dst: T_STRS,
            list: R_STRS,
            from: a,
            to: b,
            inclusive: true,
        },
        MapGet {
            dst: T_MAYBE_INT,
            map: R_COUNTS,
            key: R_STR,
        },
        ListAppend {
            list: O_STRS,
            value: O_STR,
        },
        CaseIndex {
            dst: T_INT,
            value: R_SHAPE,
        },
        CaseIndex {
            dst: T_INT,
            value: R_COLOR,
        },
        IsType {
            dst: T_BOOL,
            value: R_ERROR,
            ty: BAD,
        },
        IsType {
            dst: T_BOOL,
            value: R_SHAPE,
            ty: NAMED,
        },
        AsType {
            dst: L_CIRCLE,
            value: Use::read(R_SHAPE),
            ty: CIRCLE,
        },
        ErrorStatus {
            dst: T_INT,
            error: R_ERROR,
        },
        ErrorName {
            dst: T_STR,
            error: O_BAD,
        },
        ErrorMessage {
            dst: T_STR,
            error: R_ERROR,
        },
        ListNext {
            item: L_STR,
            list: R_STRS,
            at: R_INT,
            body: B1,
            done: B2,
        },
        ListNext {
            item: P_STR,
            list: O_STRS,
            at: R_INT,
            body: B1,
            done: B2,
        },
        MapStart {
            dst: T_CURSOR,
            map: R_COUNTS,
        },
        MapNext {
            key: L_STR,
            value: T_INT,
            map: R_COUNTS,
            cursor: M_CURSOR,
            body: B1,
            done: B2,
        },
        RangeNext {
            at: a,
            end: b,
            inclusive: false,
            body: B1,
            done: B2,
        },
        ReaderOpen {
            dst: T_READER,
            source: R_PAIRS,
        },
        ReaderNext {
            more: T_BOOL,
            item: T_MAYBE_PAIR,
            reader: M_READER,
        },
        SignalCheck {
            mode: CheckMode::Deliver,
        },
        SignalCheck {
            mode: CheckMode::Hold,
        },
        Call {
            results: List::of(&[T_STR, T_INT]),
            func: F,
            args: List::of(const { &[Use::read(R_INT), Use::take(O_STR)] }),
        },
        CallWait {
            results: List::of(&[T_STR]),
            func: F_WAITS,
            args: List::of(const { &[Use::read(O_STR)] }),
        },
        CallWait {
            results: List::of(&[T_STR, T_INT]),
            func: F,
            args: List::of(const { &[Use::read(R_INT), Use::take(O_STR)] }),
        },
        CallNative {
            results: List::of(&[T_INT]),
            native: N_LEN,
            types: CallTypes::result(INT),
            args: List::of(const { &[Use::read(R_STR)] }),
        },
        CallNative {
            results: List::of(&[T_STRS]),
            native: N_PUSH,
            types: CallTypes::updating(STRS, Ret::Void).with_args(STR_ARG),
            args: List::of(const { &[Use::take(O_STRS), Use::read(R_STR)] }),
        },
        CallNative {
            results: List::of(&[T_STRS, T_STR]),
            native: N_POP,
            types: CallTypes::updating(STRS, STR_ARG[0]).with_args(STR_ARG),
            args: List::of(const { &[Use::take(O_STRS), Use::read(R_INT)] }),
        },
        CallNativeWait {
            results: List::EMPTY,
            native: N_SLEEP,
            types: CallTypes::NONE,
            args: List::of(const { &[Use::read(R_SPAN)] }),
        },
        // What the declaration leaves open, the call says.
        CallNative {
            results: List::of(&[T_STRS]),
            native: N_MAKE,
            types: CallTypes::result(STRS),
            args: List::EMPTY,
        },
        CallNative {
            results: List::of(&[T_MAYBE_STRS]),
            native: N_FIND,
            types: CallTypes::result(STRS),
            args: List::EMPTY,
        },
        CallNative {
            results: List::of(&[T_STRS, T_STR]),
            native: N_SWAP,
            types: CallTypes::updating(STRS, STR_ARG[0]),
            args: List::of(const { &[Use::take(O_STRS)] }),
        },
        CallNative {
            results: List::EMPTY,
            native: N_RUN,
            types: CallTypes::NONE,
            args: List::of(const { &[Use::read(R_FN)] }),
        },
        CallNative {
            results: List::EMPTY,
            native: N_JOB,
            types: CallTypes::NONE,
            args: List::of(const { &[Use::read(R_STR), Use::read(R_PAIR)] }),
        },
        CallNative {
            results: List::EMPTY,
            native: N_SET,
            types: CallTypes::NONE,
            args: List::of(const { &[Use::read(R_PAIR)] }),
        },
        TextBuild {
            dst: T_STR,
            parts: List::of(&[TextPart::Value {
                reg: R_PATH,
                places: None,
            }]),
        },
        CallValue {
            results: List::of(&[T_STR]),
            callee: R_FN,
            args: List::of(&[R_INT]),
        },
        Parallel {
            branches: List::of(&[
                self::Branch {
                    body: R_FN0,
                    result: Some(T_INT),
                },
                self::Branch {
                    body: R_FN0,
                    result: Some(T_INT2),
                },
            ]),
        },
        ContextGet {
            dst: T_PAIR,
            context: CTX,
        },
        ContextGet {
            dst: T_PAIR,
            context: REQ,
        },
        ContextGetWait {
            dst: T_PAIR,
            context: CTX_WAITS,
        },
        RunPlan {
            results: List::of(&[T_PAIR]),
            plan: PLAN,
            args: List::of(&[R_INT]),
        },
        RunPlanWait {
            results: List::of(&[T_PAIR]),
            plan: PLAN_WAITS,
            args: List::of(&[R_INT]),
        },
        Throw { error: O_BAD },
        Fault {
            kind: FaultKind::Refinement,
            message: R_STR,
        },
        Rethrow { failure: M_FAILURE },
        NoFailure { dst: T_FAILURE },
        FailureKind {
            dst: T_INT,
            failure: M_FAILURE,
        },
        FailureError {
            dst: P_ERROR,
            failure: Use::read(M_FAILURE),
        },
        FailureError {
            dst: T_ERROR,
            failure: Use::take(M_FAILURE),
        },
        FaultName {
            dst: T_STR,
            failure: M_FAILURE,
        },
        FaultMessage {
            dst: T_STR,
            failure: M_FAILURE,
        },
        JoinFailures {
            dst: T_FAILURE,
            earlier: M_FAILURE,
            later: M_LATER,
        },
        Savepoint { dst: T_MARK },
        ReleaseSavepoint { mark: M_MARK },
        Rollback {
            mark: M_MARK,
            failure: M_FAILURE,
        },
        Jump { to: B1 },
        Branch {
            cond: R_BOOL,
            then: B1,
            otherwise: B2,
        },
        Switch {
            value: R_INT,
            targets: List::of(&[B1, B2, B1]),
            otherwise: B2,
        },
        Return {
            values: List::of(&[O_STR, R_INT]),
        },
    ];
    let (a, b) = (R_DEC, R_DEC);
    all.extend([
        DecAdd { dst: T_DEC, a, b },
        DecSub { dst: T_DEC, a, b },
        DecMul { dst: T_DEC, a, b },
        DecDiv { dst: T_DEC, a, b },
        DecRem { dst: T_DEC, a, b },
    ]);
    let (a, b) = (R_FLOAT, R_FLOAT);
    all.extend([
        FloatAdd { dst: T_FLOAT, a, b },
        FloatSub { dst: T_FLOAT, a, b },
        FloatMul { dst: T_FLOAT, a, b },
        FloatDiv { dst: T_FLOAT, a, b },
        FloatRem { dst: T_FLOAT, a, b },
    ]);
    all
}

fn operands<'a>(inst: &Inst<'a>) -> Vec<Operand<'a>> {
    let mut all = Vec::new();
    inst.for_each_operand(|_, o| all.push(o));
    all
}

#[test]
fn every_instruction_is_written_and_read() {
    let mut b = world();
    let cases = cases();
    let missing: Vec<&str> = INSTRUCTIONS
        .iter()
        .filter(|i| cases.iter().all(|c| c.op() != i.op))
        .map(|i| i.name)
        .collect();
    assert!(missing.is_empty(), "no case of {missing:?}");
    let mut ids = Vec::new();
    for case in &cases {
        // By itself, whole or by its operands.
        let mut bytes = Vec::new();
        case.encode(&mut bytes);
        let mut r = Bytes::new(&bytes);
        assert_eq!(Inst::decode(&mut r), Ok(*case));
        assert!(r.is_end());
        assert_eq!(Inst::from_operands(case.op(), &operands(case)), Some(*case));
        assert_eq!(
            Inst::from_operands(case.op(), &[]).is_some(),
            operands(case).is_empty()
        );

        let f = holding(&b, case, true).unwrap_or_else(|e| panic!("{case}: {e}"));
        let id = b.declare(f.signature().clone());
        b.define(id, f);
        ids.push(id);
    }
    let image = b.finish().unwrap();
    let bytes = image.to_bytes();
    let read = Image::read(&bytes).unwrap();
    assert!(read == image);
    assert_eq!(read.to_bytes(), bytes);
    for (case, id) in cases.iter().zip(ids) {
        let f = read.function(id).unwrap();
        let mut blocks = (0..f.blocks()).flat_map(|b| f.code(BlockId(b)));
        let found = blocks.any(|i| i.inst == *case && i.site.is_some() == case.info().is_site());
        assert!(found, "{case} is not in the function read");
    }
}

/// The numbers are in every image, and the names in every listing: another
/// order or name is another version of the format.
#[test]
fn the_numbers_and_names_stay() {
    const NAMES: &str = "\
        const let_get copy move retain release \
        int_add int_sub int_mul int_rem int_div int_neg \
        dec_add dec_sub dec_mul dec_div dec_rem dec_neg \
        float_add float_sub float_mul float_div float_rem float_neg \
        duration_add duration_sub duration_neg duration_mul duration_div duration_ratio \
        time_add time_sub time_diff not concat \
        eq eq_any lt le list_contains list_contains_any map_has \
        int_to_dec int_to_float dec_to_int dec_to_float float_to_int float_to_dec \
        parse to_nullable is_null from_nullable text_build \
        len dec_places matches check \
        new_object new_list new_map new_closure field_get field_present store set_absent \
        list_get list_slice map_get list_append case_index is_type as_type \
        error_status error_name error_message \
        list_next map_start map_next range_next reader_open reader_next signal_check \
        call call_wait call_native call_native_wait call_value parallel \
        context_get context_get_wait run_plan run_plan_wait \
        throw fault rethrow no_failure failure_kind failure_error fault_name fault_message \
        join_failures savepoint release_savepoint rollback jump branch switch return \
        bytes_get bytes_slice exchange";
    assert_eq!(ryo_ir::image::VERSION, 1);
    let names: Vec<&str> = INSTRUCTIONS.iter().map(|i| i.name).collect();
    assert_eq!(names, NAMES.split_whitespace().collect::<Vec<_>>());
    for (n, i) in INSTRUCTIONS.iter().enumerate() {
        assert_eq!(i.op as usize, n);
        assert_eq!(Op::from_number(n as u8), Ok(i.op));
        assert_eq!(Op::from_name(i.name), Some(i.op));
    }
    assert!(Op::from_number(INSTRUCTIONS.len() as u8).is_err());
    assert_eq!(Op::from_name("nop"), None);
}

/// What the notes of the instructions say of an update that fails is said of
/// these, one by one. Another one here needs its own word there.
#[test]
fn the_updates_that_can_fail_are_known() {
    let fails = |i: &OpInfo| i.raises.error || i.raises.fault || i.raises.signal;
    let updates = |i: &OpInfo| i.operands.iter().any(|o| o.access == Access::Update);
    let known: Vec<_> = INSTRUCTIONS
        .iter()
        .filter(|i| updates(i) && fails(i))
        .map(|i| (i.name, i.faults))
        .collect();
    let (index, overflow) = (FaultKind::Index, FaultKind::Overflow);
    assert_eq!(
        known,
        [
            ("store", &[index, overflow, FaultKind::Internal][..]),
            ("set_absent", &[index, FaultKind::Internal]),
            ("list_append", &[overflow]),
            ("reader_next", &[]),
            ("exchange", &[index, FaultKind::Internal]),
        ]
    );
}

#[test]
fn an_entry_fits_itself() {
    for i in &INSTRUCTIONS {
        let name = i.name;
        // What raises a fault of its own can end with a fault.
        assert!(i.faults.is_empty() || i.raises.fault, "{name}");
        // Only a call, a wait and what passes a failure on end with a fault
        // and do not say which.
        let passes = i.calls || i.waits != Waits::Never || matches!(i.op, Op::Fault);
        assert!(!i.raises.fault || passes || !i.faults.is_empty(), "{name}");
        // What can wait can be left by a signal, and what calls by anything.
        assert!(i.waits == Waits::Never || i.raises.signal, "{name}");
        assert!(
            !i.calls || i.raises.error && i.raises.fault && i.raises.signal,
            "{name}"
        );
        assert!(!i.calls || i.group == Group::Calls, "{name}");
        let names: HashSet<&str> = i.operands.iter().map(|o| o.name).collect();
        assert_eq!(names.len(), i.operands.len(), "{name}");
        for o in i.operands {
            let on_first = matches!(o.access, Access::WriteOnFirst(_));
            assert!(!on_first || i.ends, "{name}");
        }
    }
}

#[test]
fn what_always_waits_needs_a_suspending_function() {
    let b = world();
    let mut n = 0;
    for case in cases() {
        // These need another one that waits before them.
        if matches!(case, Inst::ReleaseSavepoint { .. } | Inst::Rollback { .. }) {
            continue;
        }
        let refused = holding(&b, &case, false).err().map(|e| e.kind);
        if case.info().waits == Waits::Always {
            assert_eq!(refused, Some(BuildErrorKind::WaitInDirect), "{case}");
            n += 1;
        } else {
            assert_eq!(refused, None, "{case}");
        }
    }
    assert!(n > 8);
}

/// Every register that is named alone is asked for its type: a mark or a
/// cursor fits nowhere else, and a register that is not there fits nowhere.
#[test]
fn no_operand_takes_any_register() {
    let b = world();
    let mut n = 0;
    for case in cases() {
        let given = operands(&case);
        for i in 0..given.len() {
            let alien = match given[i] {
                Operand::Reg(T_CURSOR | M_CURSOR) => M_MARK,
                _ => M_CURSOR,
            };
            for r in [alien, Reg(4000)] {
                let mut changed = given.clone();
                changed[i] = match given[i] {
                    Operand::Reg(_) => Operand::Reg(r),
                    Operand::Use(u) => Operand::Use(Use { reg: r, ..u }),
                    _ => continue,
                };
                let inst = Inst::from_operands(case.op(), &changed).unwrap();
                let e = holding(&b, &inst, true)
                    .err()
                    .unwrap_or_else(|| panic!("{inst} is taken"));
                assert!(matches!(e.kind, BuildErrorKind::Rule(_)), "{inst}: {e}");
                n += 1;
            }
        }
    }
    assert!(n > 400);
}

/// What the refusal says of the operand.
enum Says {
    /// Its type is not what the rule asks for.
    Type,
    This(Broken),
}
use Says::{This, Type};

/// Uses of instructions that are wrong in one operand, by a little.
fn near_misses() -> Vec<(Inst<'static>, &'static str, Says)> {
    use Inst::*;
    const STR_ARG: &[Ret] = &[Ret::Value(TyRef::of(STR))];
    const F0: FieldId = FieldId(0);
    let count = |expected, given| This(Broken::Count { expected, given });
    const A: Reg = R_INT;
    const B: Reg = R_INT2;
    let missing = || This(Broken::Missing);
    let push = |results, types, args| CallNative {
        results,
        native: N_PUSH,
        types,
        args,
    };
    const PUSHING: CallTypes<'static> = CallTypes::updating(STRS, Ret::Void).with_args(STR_ARG);
    let native = |native, results, types, args, operand| {
        let call = CallNative {
            results,
            native,
            types,
            args,
        };
        (call, operand, Type)
    };
    let text = |reg| {
        let parts = match reg {
            R_PASSWORD => {
                const {
                    &[TextPart::Value {
                        reg: R_PASSWORD,
                        places: None,
                    }]
                }
            }
            _ => {
                const {
                    &[TextPart::Value {
                        reg: R_REGEX,
                        places: None,
                    }]
                }
            }
        };
        let parts = List::of(parts);
        (TextBuild { dst: T_STR, parts }, "parts", Type)
    };
    vec![
        // ---- what a native leaves open is a reference ----
        native(
            N_MAKE,
            List::of(&[T_INT]),
            CallTypes::result(INT),
            List::EMPTY,
            "types",
        ),
        native(
            N_MAKE,
            List::of(&[T_BOOL]),
            CallTypes::result(TypeId::BOOL),
            List::EMPTY,
            "types",
        ),
        native(
            N_MAKE,
            List::of(&[T_DEC]),
            CallTypes::result(TypeId::DECIMAL),
            List::EMPTY,
            "types",
        ),
        native(
            N_FIND,
            List::of(&[T_MAYBE_INT]),
            CallTypes::result(INT),
            List::EMPTY,
            "types",
        ),
        native(
            N_FIND,
            List::of(&[T_STRS]),
            CallTypes::result(STRS),
            List::EMPTY,
            "results",
        ),
        native(
            N_SWAP,
            List::of(&[T_STRS, T_INT]),
            CallTypes::updating(STRS, Ret::Value(TyRef::of(INT))),
            List::of(const { &[Use::take(O_STRS)] }),
            "types",
        ),
        native(
            N_SWAP,
            List::of(&[T_STRS, T_MAYBE_STR]),
            CallTypes::updating(STRS, Ret::Value(TyRef::nullable(STR))),
            List::of(const { &[Use::take(O_STRS)] }),
            "types",
        ),
        // And a parameter of a special form is what the form says.
        native(
            N_RUN,
            List::EMPTY,
            CallTypes::NONE,
            List::of(const { &[Use::read(R_STRS)] }),
            "args",
        ),
        native(
            N_JOB,
            List::EMPTY,
            CallTypes::NONE,
            List::of(const { &[Use::read(R_STRS), Use::read(R_PAIR)] }),
            "args",
        ),
        native(
            N_JOB,
            List::EMPTY,
            CallTypes::NONE,
            List::of(const { &[Use::read(R_STR), Use::read(R_STRS)] }),
            "args",
        ),
        native(
            N_SET,
            List::EMPTY,
            CallTypes::NONE,
            List::of(const { &[Use::read(R_STRS)] }),
            "args",
        ),
        // ---- opaque types without a text ----
        text(R_PASSWORD),
        text(R_REGEX),
        // ---- the wider type where the narrower is asked for ----
        (
            Call {
                results: List::of(&[T_INT]),
                func: F_CIRCLE,
                args: List::of(const { &[Use::read(R_SHAPE)] }),
            },
            "args",
            Type,
        ),
        (
            NewClosure {
                dst: T_ENV_SHAPE,
                func: F_NARROW,
                ty: ENV_SHAPE,
                captures: List::EMPTY,
            },
            "func",
            Type,
        ),
        // ---- places ----
        (
            // A case of another enum.
            Store {
                root: O_SHAPE,
                path: List::of(&[Step::Case(ROUND), Step::Field(F0)]),
                value: R_INT,
            },
            "path",
            Type,
        ),
        (
            Exchange {
                dst: T_STRS,
                root: O_GROUPS,
                path: List::of(&[Step::Key(R_STR)]),
                value: O_STRS,
            },
            "path",
            Type,
        ),
        (
            // It may have been absent.
            Exchange {
                dst: T_STR,
                root: O_PAIR,
                path: List::of(&[Step::Field(FieldId(2))]),
                value: O_STR,
            },
            "dst",
            Type,
        ),
        (
            BytesGet {
                dst: T_INT,
                bytes: R_STR,
                index: R_INT,
                proved: false,
            },
            "bytes",
            Type,
        ),
        // ---- things that are not there ----
        (
            Const {
                dst: L_STR,
                value: ConstId(99),
            },
            "dst",
            missing(),
        ),
        (
            LetGet {
                dst: L_STR,
                id: LetId(9),
            },
            "dst",
            missing(),
        ),
        (
            Matches {
                dst: T_BOOL,
                text: R_STR,
                pattern: PatternId(1),
            },
            "pattern",
            missing(),
        ),
        (
            Check {
                cond: R_BOOL,
                message: ConstId(99),
            },
            "message",
            missing(),
        ),
        (
            ContextGet {
                dst: T_PAIR,
                context: ContextId(9),
            },
            "dst",
            missing(),
        ),
        (
            IsType {
                dst: T_BOOL,
                value: R_ERROR,
                ty: TypeId(99),
            },
            "ty",
            missing(),
        ),
        (
            FieldGet {
                dst: L_STR,
                object: R_PAIR,
                field: FieldId(9),
            },
            "dst",
            missing(),
        ),
        (
            Call {
                results: List::EMPTY,
                func: FuncId(99),
                args: List::EMPTY,
            },
            "results",
            missing(),
        ),
        (
            CallNative {
                results: List::EMPTY,
                native: NativeId(99),
                types: CallTypes::NONE,
                args: List::EMPTY,
            },
            "results",
            missing(),
        ),
        (
            RunPlan {
                results: List::EMPTY,
                plan: PlanId(9),
                args: List::EMPTY,
            },
            "results",
            missing(),
        ),
        // ---- types ----
        (
            Retain {
                dst: T_INT,
                src: R_INT,
            },
            "src",
            Type,
        ),
        (
            IntAdd {
                dst: T_INT,
                a: R_MAYBE_INT,
                b: B,
            },
            "a",
            Type,
        ),
        (
            IntDiv {
                dst: T_INT,
                a: A,
                b: B,
            },
            "dst",
            Type,
        ),
        (
            Move {
                dst: T_STRS,
                src: O_STR,
            },
            "dst",
            Type,
        ),
        (
            FromNullable {
                dst: T_STR,
                src: Use::take(O_STR),
            },
            "src",
            Type,
        ),
        (
            Move {
                dst: T_STR,
                src: O_MAYBE_STR,
            },
            "dst",
            Type,
        ),
        (
            Eq {
                dst: T_BOOL,
                a: R_INT,
                b: R_DEC,
            },
            "b",
            Type,
        ),
        (
            EqAny {
                dst: T_BOOL,
                a: R_FN,
                b: R_FN,
            },
            "a",
            Type,
        ),
        (
            Eq {
                dst: T_BOOL,
                a: R_ERROR,
                b: R_ERROR,
            },
            "a",
            Type,
        ),
        (
            Lt {
                dst: T_BOOL,
                a: R_PAIR,
                b: R_PAIR,
            },
            "a",
            Type,
        ),
        (
            Lt {
                dst: T_BOOL,
                a: R_MAYBE_INT,
                b: R_INT,
            },
            "a",
            Type,
        ),
        (
            IsNull {
                dst: T_BOOL,
                value: R_INT,
            },
            "value",
            Type,
        ),
        (
            ToNullable {
                dst: T_MAYBE_INT,
                src: Use::read(R_MAYBE_INT),
            },
            "src",
            Type,
        ),
        (
            ToNullable {
                dst: T_INT,
                src: Use::read(R_INT),
            },
            "dst",
            Type,
        ),
        (
            FromNullable {
                dst: T_INT,
                src: Use::read(R_MAYBE_STR),
            },
            "dst",
            Type,
        ),
        (
            Const {
                dst: T_INT,
                value: K_STR,
            },
            "dst",
            Type,
        ),
        (
            Check {
                cond: R_BOOL,
                message: K_INT,
            },
            "message",
            Type,
        ),
        (
            LetGet {
                dst: T_INT,
                id: LET,
            },
            "dst",
            Type,
        ),
        (
            ContextGet {
                dst: T_STR,
                context: CTX,
            },
            "dst",
            Type,
        ),
        (
            Parse {
                dst: T_INT,
                text: R_STR,
            },
            "dst",
            Type,
        ),
        (
            Parse {
                dst: T_MAYBE_PAIR,
                text: R_STR,
            },
            "dst",
            Type,
        ),
        (
            TextBuild {
                dst: T_STR,
                parts: List::of(&[TextPart::Value {
                    reg: R_MAYBE_STR,
                    places: None,
                }]),
            },
            "parts",
            Type,
        ),
        (
            TextBuild {
                dst: T_STR,
                parts: List::of(&[TextPart::Value {
                    reg: R_INT,
                    places: Some(2),
                }]),
            },
            "parts",
            Type,
        ),
        (
            TextBuild {
                dst: T_STR,
                parts: List::of(&[TextPart::Value {
                    reg: R_DEC,
                    places: Some(19),
                }]),
            },
            "parts",
            Type,
        ),
        (
            TextBuild {
                dst: T_STR,
                parts: List::of(&[TextPart::Const(K_INT)]),
            },
            "parts",
            Type,
        ),
        (
            Concat {
                dst: T_INT,
                left: Use::read(R_INT),
                right: R_INT,
            },
            "left",
            Type,
        ),
        (
            Concat {
                dst: T_STR,
                left: Use::read(R_STR),
                right: R_INT,
            },
            "right",
            Type,
        ),
        (
            Len {
                dst: T_INT,
                value: R_PAIR,
            },
            "value",
            Type,
        ),
        (
            ListAppend {
                list: O_STR,
                value: O_STR2,
            },
            "list",
            Type,
        ),
        (
            ListContainsAny {
                dst: T_BOOL,
                list: R_FNS,
                value: R_FN,
            },
            "list",
            Type,
        ),
        (
            ListContains {
                dst: T_BOOL,
                list: R_ERRORS,
                value: R_ERROR,
            },
            "list",
            Type,
        ),
        (
            MapHas {
                dst: T_BOOL,
                map: R_STRS,
                key: R_STR,
            },
            "map",
            Type,
        ),
        (
            ListGet {
                dst: T_INT,
                list: R_STRS,
                index: R_INT,
                proved: false,
            },
            "dst",
            Type,
        ),
        (
            MapHas {
                dst: T_BOOL,
                map: R_COUNTS,
                key: R_INT,
            },
            "key",
            Type,
        ),
        (
            MapNext {
                key: L_STR,
                value: L_STR,
                map: R_COUNTS,
                cursor: M_CURSOR,
                body: B1,
                done: B2,
            },
            "value",
            Type,
        ),
        (
            MapNext {
                key: L_STR,
                value: T_INT,
                map: R_COUNTS,
                cursor: R_INT,
                body: B1,
                done: B2,
            },
            "cursor",
            Type,
        ),
        (
            MapGet {
                dst: T_INT,
                map: R_COUNTS,
                key: R_STR,
            },
            "dst",
            Type,
        ),
        (
            NewMap {
                dst: T_COUNTS,
                entries: List::of(&[Pair {
                    key: O_STR,
                    value: O_STR2,
                }]),
            },
            "entries",
            Type,
        ),
        (
            NewObject {
                dst: T_STR,
                ty: PAIR,
                fields: List::EMPTY,
            },
            "dst",
            Type,
        ),
        (
            NewObject {
                dst: T_STRS,
                ty: STRS,
                fields: List::EMPTY,
            },
            "ty",
            Type,
        ),
        (
            NewObject {
                dst: T_PAIR,
                ty: PAIR,
                fields: List::EMPTY,
            },
            "fields",
            count(4, 0),
        ),
        (
            NewObject {
                dst: T_PAIR,
                ty: PAIR,
                fields: List::of(&[
                    FieldInit::Value(O_STR),
                    FieldInit::Absent,
                    FieldInit::Absent,
                    FieldInit::Value(O_STRS),
                ]),
            },
            "fields",
            Type,
        ),
        (
            NewObject {
                dst: T_PAIR,
                ty: PAIR,
                fields: List::of(&[
                    // It may be absent, and the new field may not.
                    FieldInit::Of {
                        record: R_PAIR,
                        field: FieldId(2),
                    },
                    FieldInit::Value(R_INT),
                    FieldInit::Absent,
                    FieldInit::Value(O_STRS),
                ]),
            },
            "fields",
            Type,
        ),
        (
            NewClosure {
                dst: T_ENV,
                func: F,
                ty: ENV,
                captures: List::of(&[R_INT, O_STR]),
            },
            "func",
            Type,
        ),
        (
            NewClosure {
                dst: T_ENV,
                func: F_ENV,
                ty: ENV,
                captures: List::of(&[R_INT]),
            },
            "captures",
            count(2, 1),
        ),
        (
            NewClosure {
                dst: T_ENV,
                func: F_ENV,
                ty: ENV,
                captures: List::of(&[O_STR, O_STR2]),
            },
            "captures",
            Type,
        ),
        (
            FieldPresent {
                dst: T_BOOL,
                object: R_ERROR,
                field: F0,
            },
            "object",
            Type,
        ),
        (
            FieldPresent {
                dst: T_BOOL,
                object: R_PAIR,
                field: F0,
            },
            "field",
            Type,
        ),
        (
            FieldGet {
                dst: L_STR,
                object: R_PAIR,
                field: FieldId(2),
            },
            "dst",
            Type,
        ),
        (
            Store {
                root: O_STR,
                path: List::of(&[Step::Field(F0)]),
                value: O_STR2,
            },
            "root",
            Type,
        ),
        (
            Store {
                root: O_PAIR,
                path: List::EMPTY,
                value: O_STR,
            },
            "path",
            Type,
        ),
        (
            Store {
                root: O_PAIR,
                path: List::of(&[AT]),
                value: O_STR,
            },
            "path",
            Type,
        ),
        (
            // Through the value of a map there is no way on.
            Store {
                root: O_GROUPS,
                path: List::of(&[Step::Key(R_STR), AT]),
                value: O_STR,
            },
            "path",
            Type,
        ),
        (
            // A case is no place by itself.
            Store {
                root: O_SHAPE,
                path: List::of(&[Step::Case(CIRCLE)]),
                value: R_INT,
            },
            "path",
            Type,
        ),
        (
            Store {
                root: O_PAIR,
                path: List::of(&[Step::Field(F0)]),
                value: O_STRS,
            },
            "value",
            Type,
        ),
        (
            SetAbsent {
                root: O_PAIR,
                path: List::of(&[Step::Field(F0)]),
            },
            "path",
            Type,
        ),
        (
            CaseIndex {
                dst: T_INT,
                value: R_ERROR,
            },
            "value",
            Type,
        ),
        (
            IsType {
                dst: T_BOOL,
                value: R_COLOR,
                ty: CIRCLE,
            },
            "value",
            Type,
        ),
        (
            IsType {
                dst: T_BOOL,
                value: R_SHAPE,
                ty: BAD,
            },
            "ty",
            Type,
        ),
        (Throw { error: O_PAIR }, "error", Type),
        (
            ReaderOpen {
                dst: T_ODD_READER,
                source: R_STRS,
            },
            "source",
            Type,
        ),
        (
            ReaderOpen {
                dst: T_READER,
                source: R_WORDS,
            },
            "dst",
            Type,
        ),
        (
            ReaderNext {
                more: T_BOOL,
                item: T_PAIR,
                reader: M_READER,
            },
            "item",
            Type,
        ),
        (Rethrow { failure: O_BAD }, "failure", Type),
        (ReleaseSavepoint { mark: R_INT }, "mark", Type),
        // ---- calls ----
        (
            Call {
                results: List::of(&[T_STR]),
                func: F,
                args: List::of(const { &[Use::read(R_INT), Use::take(O_STR)] }),
            },
            "results",
            count(2, 1),
        ),
        (
            Call {
                results: List::of(&[T_STRS, T_INT]),
                func: F,
                args: List::of(const { &[Use::read(R_INT), Use::take(O_STR)] }),
            },
            "results",
            Type,
        ),
        (
            Call {
                results: List::of(&[T_STR, T_INT]),
                func: F,
                args: List::of(const { &[Use::read(R_INT)] }),
            },
            "args",
            count(2, 1),
        ),
        (
            Call {
                results: List::of(&[T_STR, T_INT]),
                func: F,
                args: List::of(const { &[Use::read(R_MAYBE_INT), Use::take(O_STR)] }),
            },
            "args",
            Type,
        ),
        (
            Call {
                results: List::of(&[T_STR, T_INT]),
                func: F,
                args: List::of(const { &[Use::read(R_INT), Use::read(O_STR)] }),
            },
            "args",
            This(Broken::Pass(O_STR)),
        ),
        (
            CallWait {
                results: List::of(&[T_STR]),
                func: F_WAITS,
                args: List::of(const { &[Use::take(O_STR)] }),
            },
            "args",
            This(Broken::Pass(O_STR)),
        ),
        (
            Call {
                results: List::of(&[T_STR]),
                func: F_WAITS,
                args: List::of(const { &[Use::read(R_STR)] }),
            },
            "func",
            Type,
        ),
        (
            push(
                List::of(&[T_STR]),
                PUSHING,
                List::of(const { &[Use::take(O_STRS), Use::read(R_STR)] }),
            ),
            "results",
            Type,
        ),
        (
            push(
                List::of(&[T_STRS]),
                PUSHING,
                List::of(const { &[Use::take(O_STRS), Use::read(R_INT)] }),
            ),
            "args",
            Type,
        ),
        (
            push(
                List::of(&[T_STRS]),
                PUSHING,
                List::of(const { &[Use::take(O_PAIR), Use::read(R_STR)] }),
            ),
            "args",
            Type,
        ),
        (
            // The value of an updating call is stated, if only as none.
            push(
                List::of(&[T_STRS]),
                CallTypes::result(STRS).with_args(STR_ARG),
                List::of(const { &[Use::take(O_STRS), Use::read(R_STR)] }),
            ),
            "types",
            Type,
        ),
        (
            CallNative {
                results: List::EMPTY,
                native: N_SLEEP,
                types: CallTypes::NONE,
                args: List::of(const { &[Use::read(R_SPAN)] }),
            },
            "native",
            Type,
        ),
        (
            CallNativeWait {
                results: List::of(&[T_STRS, T_STR]),
                native: N_POP,
                types: CallTypes::updating(STRS, STR_ARG[0]).with_args(STR_ARG),
                args: List::of(const { &[Use::take(O_STRS), Use::read(R_INT)] }),
            },
            "native",
            Type,
        ),
        (
            CallValue {
                results: List::EMPTY,
                callee: R_FN,
                args: List::of(&[R_INT]),
            },
            "results",
            count(1, 0),
        ),
        (
            CallValue {
                results: List::of(&[T_STR]),
                callee: R_FN,
                args: List::of(&[R_STR]),
            },
            "args",
            Type,
        ),
        (
            Parallel {
                branches: List::of(&[self::Branch {
                    body: R_FN,
                    result: Some(T_STR),
                }]),
            },
            "branches",
            count(0, 1),
        ),
        (
            Parallel {
                branches: List::of(&[self::Branch {
                    body: R_FN0,
                    result: None,
                }]),
            },
            "branches",
            count(1, 0),
        ),
        (
            Parallel {
                branches: List::of(&[self::Branch {
                    body: R_INT,
                    result: None,
                }]),
            },
            "branches",
            Type,
        ),
        (
            ContextGet {
                dst: T_PAIR,
                context: CTX_WAITS,
            },
            "context",
            Type,
        ),
        (
            RunPlan {
                results: List::of(&[T_PAIR]),
                plan: PLAN_WAITS,
                args: List::of(&[R_INT]),
            },
            "plan",
            Type,
        ),
        (
            RunPlan {
                results: List::of(&[T_STR]),
                plan: PLAN,
                args: List::of(&[R_INT]),
            },
            "results",
            Type,
        ),
        (
            RunPlan {
                results: List::of(&[T_PAIR]),
                plan: PLAN,
                args: List::of(&[R_STR]),
            },
            "args",
            Type,
        ),
        (
            Return {
                values: List::of(&[O_STR]),
            },
            "values",
            count(2, 1),
        ),
        (
            Return {
                values: List::of(&[O_STR, R_DEC]),
            },
            "values",
            Type,
        ),
        // ---- counts ----
        (
            Move {
                dst: T_INT,
                src: R_INT,
            },
            "src",
            This(Broken::NoCount(R_INT)),
        ),
        (
            Move {
                dst: T_STR,
                src: R_STR,
            },
            "src",
            This(Broken::NoCount(R_STR)),
        ),
        (
            Release { value: R_STR },
            "value",
            This(Broken::NoCount(R_STR)),
        ),
        (
            NewList {
                dst: T_STRS,
                items: List::of(&[R_STR]),
            },
            "items",
            This(Broken::NoCount(R_STR)),
        ),
        (
            ListAppend {
                list: R_STRS,
                value: O_STR,
            },
            "list",
            This(Broken::NoCount(R_STRS)),
        ),
        (
            ToNullable {
                dst: T_MAYBE_STR,
                src: Use::take(R_STR),
            },
            "src",
            This(Broken::NoCount(R_STR)),
        ),
        (
            Retain {
                dst: L_STR,
                src: R_STR,
            },
            "dst",
            This(Broken::NotOwned(L_STR)),
        ),
        (
            Copy {
                dst: T_STR,
                src: R_STR,
            },
            "dst",
            This(Broken::NotBorrowed(T_STR)),
        ),
        (
            Const {
                dst: T_STR,
                value: K_STR,
            },
            "dst",
            This(Broken::NotBorrowed(T_STR)),
        ),
        (
            ToNullable {
                dst: T_MAYBE_STR,
                src: Use::read(R_STR),
            },
            "dst",
            This(Broken::NotBorrowed(T_MAYBE_STR)),
        ),
        (
            FieldGet {
                dst: P_STR,
                object: O_PAIR,
                field: F0,
            },
            "dst",
            This(Broken::Owner {
                reg: P_STR,
                from: O_PAIR,
            }),
        ),
        (
            ListGet {
                dst: L_STR,
                list: O_STRS,
                index: R_INT,
                proved: false,
            },
            "dst",
            This(Broken::Owner {
                reg: L_STR,
                from: O_STRS,
            }),
        ),
    ]
}

#[test]
fn an_operand_that_breaks_its_rule_is_refused() {
    let b = world();
    let mut seen = HashSet::new();
    for (inst, operand, says) in near_misses() {
        let e = holding(&b, &inst, true)
            .err()
            .unwrap_or_else(|| panic!("{inst} is taken"));
        let BuildErrorKind::Rule(e) = e.kind else {
            panic!("{inst}: {e}");
        };
        assert_eq!(e.operand, operand, "{inst}: {e}");
        match says {
            Type => assert!(matches!(e.broken, Broken::Type(_)), "{inst}: {e}"),
            This(b) => assert_eq!(e.broken, b, "{inst}"),
        }
        let (_, info) = inst.info().operand(operand).unwrap();
        seen.insert(discriminant(&info.rule));
    }
    // A rule of the first two asks for nothing that can be wrong by type. The
    // others stand after an operand whose own rule looks at the same thing,
    // and answers first.
    let first = [
        TypeRule::There,
        TypeRule::Any,
        TypeRule::Environment,
        TypeRule::FieldIn(""),
        TypeRule::Reader,
        TypeRule::Callee,
    ];
    seen.extend(first.iter().map(discriminant));
    for i in &INSTRUCTIONS {
        for o in i.operands {
            let rule = o.rule;
            assert!(
                seen.contains(&discriminant(&rule)),
                "no refusal by {rule:?}"
            );
        }
    }
}
