//! The instruction set: [`Inst`], one exhaustive enum with named and typed
//! operands, and [`INSTRUCTIONS`], the table that says the same as data.
//!
//! Both come from the one list in this file, so they cannot disagree. A
//! consumer that does something of its own for each instruction (an
//! interpreter, a compiler) matches [`Inst`] without a wildcard; one that
//! treats all alike (a writer, a reader, the builder, a listing, a pass that
//! renames registers) goes through [`Inst::for_each_operand`] and the table.
//!
//! # The rules that hold for all of them
//!
//! - All operands are read before anything is written. A destination may be
//!   a register that the instruction also reads, or moves.
//! - An instruction that fails has written nothing: its destinations are
//!   empty and its moved operands are gone. What it updates is untouched
//!   (below).
//! - What an instruction reads or writes is one value: the words of a
//!   register always go together.
//! - A field is named by its place in the static type of the register. The
//!   object may carry another entry of the same type, which lists its fields
//!   in another order ([`super::ty`]). All entries of one type are laid out
//!   alike, so a back end takes the offset of the field from the static
//!   type, and never looks at the object for it.
//!
//! # Updates that fail
//!
//! `store`, `set_absent`, `exchange` and `list_append` change the value of a
//! register, and each can fail. If one does, the register holds the very
//! object that it held before, and nothing in that object has changed. A
//! handler may therefore go on reading what was borrowed from it earlier.
//! After an update that was done, such a borrow has ended, and the builder
//! refuses a read of it.
//!
//! One more instruction updates a register and can fail: `reader_next`. The
//! reader is then still in its register, and its release closes it. A call
//! updates nothing: it takes its receiver by a move and gives the new one as
//! a result, so one that fails has used it up (the notes of [`super`]).
//!
//! Who executes an update has to look before it copies. Along a path each
//! level that others hold too is replaced by a copy, one level after the
//! other, and with the first copy the register's count of the old object is
//! gone. If the last level then turned out to be the wrong place, the old
//! object might live on by nobody's count, while a handler still reads from
//! it. So the whole path is walked first, down to its end, for every fault
//! that the instruction can have, a map that can take no further entry among
//! them; only then is the first level copied. The methods of the runtime's
//! collections look before they change, each for its own level, which is not
//! enough for a path of several.
//!
//! # Places that are proved
//!
//! `list_get`, `bytes_get` and a step to an element say whether the index
//! was *proved* to be inside. Lowering never says so. A pass of the optimiser
//! does, where a check that every way to the instruction has passed leaves no
//! other possibility. The instruction stays a site with the same maps, and
//! for an index that is inside it does the same.
//!
//! An executor that looks all the same, as the interpreter does, ends with
//! the fault `internal` if the index is outside, and never with `index`: the
//! proof was wrong, and running the program with and without the pass shows
//! it. The native tier may leave the comparison out. It then relies on the
//! proof as it relies on the maps, but this is the one statement in a function
//! that nobody can check by reading it.
//!
//! # Why the operands are typed
//!
//! There is one instruction for `int` addition and another for `decimal`
//! addition, and no `add` with a type operand. An interpreter then
//! dispatches once, a compiler emits one machine instruction for each case
//! without asking for types, and the table can state the faults of each.
//! Where the types make no difference to a reader of the code, as for
//! equality or a load, there is one instruction and the type is that of its
//! registers. Equality comes twice, since one of the two can fail: that of
//! values of type `Error`, whose fields no static type shows. Any other
//! comparison is then no site, and needs neither a position nor a map.
//!
//! ## Alternatives rejected
//!
//! - **Generic instructions with a type operand** (`binary(Add, Int, …)`):
//!   shorter to list, but each consumer has a second match inside the first,
//!   with cases that cannot occur.
//! - **A stack machine**: smaller code, and every back end first rebuilds
//!   the registers. The pointer maps would describe a stack that differs at
//!   each site.
//! - **Static single assignment**: what an optimiser wants and an
//!   interpreter does not, since each edge then copies. A register that is
//!   written in one place only is as good to both, and lowering makes most
//!   so. Cranelift builds its own form from registers.
//! - **Owned vectors in the enum** (`Call { args: Vec<Reg> }`): decoding
//!   would allocate for each call. A [`List`] is a slice of whoever writes
//!   the instruction, or of the packed code itself.
//! - **A trait object or a struct for each instruction**: no exhaustive
//!   match, so a new instruction would be missed at run time instead of at
//!   compile time.
//! - **`unreachable`**: a block that cannot be reached by the rules of the
//!   language ends with the fault `internal`, which is as cheap and cannot
//!   run on into other code if the rules were wrong.

use core::fmt;

use super::abi::{CallTypes, FaultKind};
use super::func::BadFunction;
use super::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, PlanId, Reg, TypeId,
};
use super::limits::{Limits, Within};
use super::operand::{Branch, CheckMode, FieldInit, Operand, OperandType, Pair, Step, TextPart};
use super::reg::Use;
use super::table::Access::{Choose, Move, None as Name, Read, Take, Update, Write, WriteOnFirst};
use super::table::Gives::{Count, Follows, Frozen, PartOf};
use super::table::TypeRule::*;
use super::table::{Access, Group, OpInfo, OperandInfo, Raises, Waits};
use super::wire::{Bytes, List, Malformed, Wire};

/// How an instruction ends, as the list below writes it.
struct Ends {
    raises: Raises,
    calls: bool,
    waits: Waits,
    ends: bool,
}

/// It goes on to the next instruction, always.
const PLAIN: Ends = Ends {
    raises: Raises::NONE,
    calls: false,
    waits: Waits::Never,
    ends: false,
};
/// It goes on, or ends with one of its faults.
const FAULTS: Ends = Ends {
    raises: Raises::FAULT,
    ..PLAIN
};
/// It calls, and what it calls can end with anything.
const CALL: Ends = Ends {
    raises: Raises::ALL,
    calls: true,
    ..PLAIN
};
/// It calls, and may wait.
const CALL_WAITS: Ends = Ends {
    waits: Waits::Always,
    ..CALL
};
/// It may wait and fail, and calls nothing of the program.
const WAITS: Ends = Ends {
    raises: Raises::ALL,
    waits: Waits::Always,
    ..PLAIN
};
/// It ends a block by going to another, or returns.
const GOES: Ends = Ends {
    ends: true,
    ..PLAIN
};

macro_rules! instructions {
    ($(
        $(#[$doc:meta])*
        $name:ident = $text:literal, $group:ident, $ends:expr, [$($fault:ident),*] {
            $(
                $(#[$field_doc:meta])*
                $field:ident: $ty:ty => $access:expr, $rule:expr;
            )*
        }
    )*) => {
        /// One instruction.
        ///
        /// It borrows its lists: from whoever writes it, or from the packed
        /// code that it was read from.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Inst<'a> {
            $(
                $(#[$doc])*
                $name {
                    $(
                        $(#[$field_doc])*
                        $field: $ty,
                    )*
                },
            )*
        }

        /// Which instruction, without its operands. Its number is its first
        /// byte in packed code.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[repr(u8)]
        pub enum Op {
            $(
                #[doc = concat!("`", $text, "`: [`Inst::", stringify!($name), "`].")]
                $name,
            )*
        }

        impl Op {
            /// Every instruction, in the order of their numbers.
            pub const ALL: &'static [Op] = &[$(Op::$name,)*];
        }

        /// The table of all instructions, by the numbers of [`Op`].
        pub static INSTRUCTIONS: [OpInfo; Op::ALL.len()] = [$(
            {
                const E: Ends = $ends;
                OpInfo {
                    op: Op::$name,
                    name: $text,
                    group: Group::$group,
                    operands: &[$(
                        OperandInfo {
                            name: stringify!($field),
                            access: $access,
                            rule: $rule,
                        },
                    )*],
                    faults: &[$(FaultKind::$fault),*],
                    raises: E.raises,
                    calls: E.calls,
                    waits: E.waits,
                    ends: E.ends,
                }
            },
        )*];

        impl<'a> Inst<'a> {
            /// Which instruction it is.
            #[inline]
            pub const fn op(&self) -> Op {
                match self {
                    $(Inst::$name { .. } => Op::$name,)*
                }
            }

            /// Calls `f` with each operand and what the table says of it, in
            /// the order of the table.
            #[inline]
            pub fn for_each_operand(&self, mut f: impl FnMut(&'static OperandInfo, Operand<'a>)) {
                match *self {
                    $(Inst::$name { $($field,)* } => {
                        #[allow(unused_mut, unused_variables)]
                        let mut infos = INSTRUCTIONS[Op::$name as usize].operands.iter();
                        $(
                            if let Some(info) = infos.next() {
                                f(info, OperandType::operand($field));
                            }
                        )*
                    })*
                }
            }

            /// The instruction `op` with these operands, in the order of the
            /// table; `None` if one is of another case or their number
            /// differs.
            pub fn from_operands(op: Op, operands: &[Operand<'a>]) -> Option<Inst<'a>> {
                #[allow(unused_mut)]
                let mut operands = operands.iter().copied();
                let inst = match op {
                    $(Op::$name => Inst::$name {
                        $($field: <$ty as OperandType<'a>>::from_operand(operands.next()?)?,)*
                    },)*
                };
                operands.next().is_none().then_some(inst)
            }

            /// Appends the packed form: the number of the instruction, then
            /// its operands.
            pub fn encode(&self, out: &mut Vec<u8>) {
                out.push(self.op() as u8);
                match self {
                    $(Inst::$name { $($field,)* } => {
                        $($field.put(out);)*
                    })*
                }
            }

            /// Reads one. Lists are stepped over and not looked into: the
            /// code of an image was checked when it was read.
            #[inline]
            pub fn decode(b: &mut Bytes<'a>) -> Result<Inst<'a>, Malformed> {
                let n = b.byte()?;
                Ok(match Op::from_number(n)? {
                    $(Op::$name => Inst::$name {
                        $($field: <$ty as Wire<'a>>::get(b)?,)*
                    },)*
                })
            }

            /// Steps over a packed one and checks everything in it: that
            /// it is one, that its lists are, and that every index names
            /// something.
            pub(crate) fn check_packed(
                b: &mut Bytes<'a>,
                limits: &Limits,
            ) -> Result<Op, BadFunction> {
                let op = Op::from_number(b.byte()?)?;
                match op {
                    $(Op::$name => {
                        $(<$ty as Wire<'a>>::get(b)?.within(limits)?;)*
                    })*
                }
                Ok(op)
            }
        }
    };
}

instructions! {
    // ---- values ----

    /// Reads a constant of the image. It is frozen, so no count is taken.
    Const = "const", Values, PLAIN, [] {
        /// Where it goes.
        dst: Reg => Write(Frozen), ConstOf("value");
        /// The constant.
        value: ConstId => Name, There;
    }

    /// Reads a top-level `let`. Its value is frozen once it is evaluated. An
    /// initialiser reads only those before it.
    LetGet = "let_get", Values, PLAIN, [] {
        /// Where it goes.
        dst: Reg => Write(Frozen), LetOf("id");
        /// The `let`.
        id: LetId => Name, There;
    }

    /// Copies a plain value, or borrows a counted one once more.
    Copy = "copy", Values, PLAIN, [] {
        /// Where it goes.
        dst: Reg => Write(PartOf("src")), Same("src");
        /// What is copied.
        src: Reg => Read, Any;
    }

    /// Moves a counted value: `src` is empty afterwards.
    Move = "move", Values, PLAIN, [] {
        /// Where it goes.
        dst: Reg => Write(Count), Same("src");
        /// What is moved.
        src: Reg => Move, Any;
    }

    /// Takes a count: `dst` holds the same object as `src`. Of `null` and of
    /// a frozen object it is free.
    Retain = "retain", Values, PLAIN, [] {
        /// The register that holds the new count.
        dst: Reg => Write(Count), Same("src");
        /// The object.
        src: Reg => Read, Reference;
    }

    /// Gives a count back. The last one frees the object; a reader is
    /// closed; a failure is dropped unlogged.
    Release = "release", Values, PLAIN, [] {
        /// What is given back.
        value: Reg => Move, Any;
    }

    // ---- arithmetic ----

    /// `a + b`.
    IntAdd = "int_add", Arithmetic, FAULTS, [Overflow] {
        /// The sum.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::INT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::INT);
    }

    /// `a - b`.
    IntSub = "int_sub", Arithmetic, FAULTS, [Overflow] {
        /// The difference.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::INT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::INT);
    }

    /// `a * b`.
    IntMul = "int_mul", Arithmetic, FAULTS, [Overflow] {
        /// The product.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::INT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::INT);
    }

    /// `a % b`, of the sign of `a`.
    IntRem = "int_rem", Arithmetic, FAULTS, [DivisionByZero] {
        /// The remainder.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::INT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::INT);
    }

    /// `a / b`, a `decimal`.
    IntDiv = "int_div", Arithmetic, FAULTS, [DivisionByZero] {
        /// The quotient.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::INT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::INT);
    }

    /// `-a`.
    IntNeg = "int_neg", Arithmetic, FAULTS, [Overflow] {
        /// The result.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The operand.
        a: Reg => Read, Is(TypeId::INT);
    }

    /// `a + b`.
    DecAdd = "dec_add", Arithmetic, FAULTS, [Overflow] {
        /// The sum.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `a - b`.
    DecSub = "dec_sub", Arithmetic, FAULTS, [Overflow] {
        /// The difference.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `a * b`.
    DecMul = "dec_mul", Arithmetic, FAULTS, [Overflow] {
        /// The product.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `a / b`.
    DecDiv = "dec_div", Arithmetic, FAULTS, [Overflow, DivisionByZero] {
        /// The quotient.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `a % b`, of the sign of `a`.
    DecRem = "dec_rem", Arithmetic, FAULTS, [DivisionByZero] {
        /// The remainder.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `-a`.
    DecNeg = "dec_neg", Arithmetic, FAULTS, [Overflow] {
        /// The result.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The operand.
        a: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `a + b`. Arithmetic on `float` has no fault.
    FloatAdd = "float_add", Arithmetic, PLAIN, [] {
        /// The sum.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::FLOAT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `a - b`.
    FloatSub = "float_sub", Arithmetic, PLAIN, [] {
        /// The difference.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::FLOAT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `a * b`.
    FloatMul = "float_mul", Arithmetic, PLAIN, [] {
        /// The product.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::FLOAT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `a / b`.
    FloatDiv = "float_div", Arithmetic, PLAIN, [] {
        /// The quotient.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::FLOAT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `a % b`.
    FloatRem = "float_rem", Arithmetic, PLAIN, [] {
        /// The remainder.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The left operand.
        a: Reg => Read, Is(TypeId::FLOAT);
        /// The right operand.
        b: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `-a`.
    FloatNeg = "float_neg", Arithmetic, PLAIN, [] {
        /// The result.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The operand.
        a: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `a + b` of two `duration`s.
    DurationAdd = "duration_add", Arithmetic, FAULTS, [Overflow] {
        /// The sum.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DURATION);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DURATION);
    }

    /// `a - b` of two `duration`s.
    DurationSub = "duration_sub", Arithmetic, FAULTS, [Overflow] {
        /// The difference.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DURATION);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DURATION);
    }

    /// `-a` of a `duration`.
    DurationNeg = "duration_neg", Arithmetic, FAULTS, [Overflow] {
        /// The result.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The operand.
        a: Reg => Read, Is(TypeId::DURATION);
    }

    /// `a * n`, or `n * a` with both evaluated before it.
    DurationMul = "duration_mul", Arithmetic, FAULTS, [Overflow] {
        /// The product.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The `duration`.
        a: Reg => Read, Is(TypeId::DURATION);
        /// How many times.
        n: Reg => Read, Is(TypeId::INT);
    }

    /// `a / n`.
    DurationDiv = "duration_div", Arithmetic, FAULTS, [Overflow, DivisionByZero] {
        /// The quotient.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The `duration`.
        a: Reg => Read, Is(TypeId::DURATION);
        /// Into how many parts.
        n: Reg => Read, Is(TypeId::INT);
    }

    /// `a / b` of two `duration`s, a `decimal`.
    DurationRatio = "duration_ratio", Arithmetic, FAULTS, [DivisionByZero] {
        /// The quotient.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The left operand.
        a: Reg => Read, Is(TypeId::DURATION);
        /// The right operand.
        b: Reg => Read, Is(TypeId::DURATION);
    }

    /// `t + d`.
    TimeAdd = "time_add", Arithmetic, FAULTS, [Overflow] {
        /// The later `time`.
        dst: Reg => Write(Count), Is(TypeId::TIME);
        /// The `time`.
        t: Reg => Read, Is(TypeId::TIME);
        /// The `duration`.
        d: Reg => Read, Is(TypeId::DURATION);
    }

    /// `t - d`.
    TimeSub = "time_sub", Arithmetic, FAULTS, [Overflow] {
        /// The earlier `time`.
        dst: Reg => Write(Count), Is(TypeId::TIME);
        /// The `time`.
        t: Reg => Read, Is(TypeId::TIME);
        /// The `duration`.
        d: Reg => Read, Is(TypeId::DURATION);
    }

    /// `a - b` of two `time`s, a `duration`.
    TimeDiff = "time_diff", Arithmetic, FAULTS, [Overflow] {
        /// The `duration` between them.
        dst: Reg => Write(Count), Is(TypeId::DURATION);
        /// The left operand.
        a: Reg => Read, Is(TypeId::TIME);
        /// The right operand.
        b: Reg => Read, Is(TypeId::TIME);
    }

    /// `!a`.
    Not = "not", Arithmetic, PLAIN, [] {
        /// The result.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The operand.
        a: Reg => Read, Is(TypeId::BOOL);
    }

    /// `left + right` of two `str`, `bytes` or lists. Where `left` is moved
    /// and its count is the only one, it may be extended in place.
    Concat = "concat", Arithmetic, FAULTS, [Overflow] {
        /// The joined value.
        dst: Reg => Write(Count), Same("left");
        /// What comes first.
        left: Use => Choose, Joined;
        /// What comes after it.
        right: Reg => Read, Same("left");
    }

    // ---- comparison ----

    /// `a == b`, of a type of data none of whose parts is of type `Error`,
    /// `null` too. It cannot fail.
    Eq = "eq", Comparison, PLAIN, [] {
        /// Whether they are equal.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The left operand.
        a: Reg => Read, Comparable;
        /// The right operand.
        b: Reg => Read, Like("a");
    }

    /// `a == b`, of any type of data. The fault is for a value of type
    /// `Error` whose error type turns out to have a field that is no data,
    /// which no static type shows.
    EqAny = "eq_any", Comparison, FAULTS, [Internal] {
        /// Whether they are equal.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The left operand.
        a: Reg => Read, Data;
        /// The right operand.
        b: Reg => Read, Like("a");
    }

    /// `a < b`; `a > b` with the operands exchanged after both are evaluated.
    Lt = "lt", Comparison, PLAIN, [] {
        /// Whether `a` comes before `b`.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The left operand.
        a: Reg => Read, Ordered;
        /// The right operand.
        b: Reg => Read, Like("a");
    }

    /// `a <= b`. For a `float` too it is `!(b < a)`: the order of §6.3 is
    /// total and has a place for what is not a number.
    Le = "le", Comparison, PLAIN, [] {
        /// Whether `a` comes before `b` or equals it.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The left operand.
        a: Reg => Read, Ordered;
        /// The right operand.
        b: Reg => Read, Like("a");
    }

    /// Whether an element of `list` equals `value`, as [`Inst::Eq`] says.
    ListContains = "list_contains", Comparison, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The list.
        list: Reg => Read, ListOfComparable;
        /// What is looked for.
        value: Reg => Read, ElemOf("list");
    }

    /// Whether an element of `list` equals `value`, as [`Inst::EqAny`] says.
    ListContainsAny = "list_contains_any", Comparison, FAULTS, [Internal] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The list.
        list: Reg => Read, ListOfData;
        /// What is looked for.
        value: Reg => Read, ElemOf("list");
    }

    /// Whether `map` has `key`.
    MapHas = "map_has", Comparison, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The map.
        map: Reg => Read, Map;
        /// What is looked for.
        key: Reg => Read, KeyOf("map");
    }

    // ---- conversion ----

    /// `int` to `decimal`, exact.
    IntToDec = "int_to_dec", Conversion, PLAIN, [] {
        /// The `decimal`.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The `int`.
        a: Reg => Read, Is(TypeId::INT);
    }

    /// `int` to `float`, rounded to the nearest.
    IntToFloat = "int_to_float", Conversion, PLAIN, [] {
        /// The `float`.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The `int`.
        a: Reg => Read, Is(TypeId::INT);
    }

    /// `decimal` to `int`: whole and in range, or the fault.
    DecToInt = "dec_to_int", Conversion, FAULTS, [Conversion] {
        /// The `int`.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The `decimal`.
        a: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `decimal` to `float`, rounded to the nearest.
    DecToFloat = "dec_to_float", Conversion, PLAIN, [] {
        /// The `float`.
        dst: Reg => Write(Count), Is(TypeId::FLOAT);
        /// The `decimal`.
        a: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// `float` to `int`: whole and in range, or the fault.
    FloatToInt = "float_to_int", Conversion, FAULTS, [Conversion] {
        /// The `int`.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The `float`.
        a: Reg => Read, Is(TypeId::FLOAT);
    }

    /// `float` to `decimal`, by the shortest text of the `float`; the fault
    /// if it is out of range or no number.
    FloatToDec = "float_to_dec", Conversion, FAULTS, [Conversion] {
        /// The `decimal`.
        dst: Reg => Write(Count), Is(TypeId::DECIMAL);
        /// The `float`.
        a: Reg => Read, Is(TypeId::FLOAT);
    }

    /// The value of `dst`'s type whose text form this text is, or `null` if
    /// it is none. A refinement of the type, and what is thrown then, are
    /// instructions that follow.
    Parse = "parse", Conversion, PLAIN, [] {
        /// The value, or `null`.
        dst: Reg => Write(Count), Parsed;
        /// The text.
        text: Reg => Read, Is(TypeId::STR);
    }

    /// `T` to `T?`.
    ToNullable = "to_nullable", Conversion, PLAIN, [] {
        /// The same value.
        dst: Reg => Write(Follows("src")), NullableOf("src");
        /// The value.
        src: Use => Choose, NotNull;
    }

    /// Whether a value is `null`.
    IsNull = "is_null", Conversion, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The value.
        value: Reg => Read, Nullable;
    }

    /// `T?` to `T`, of a value that was found not to be `null`. The fault is
    /// for one that is: a defect of the code before it.
    FromNullable = "from_nullable", Conversion, FAULTS, [Internal] {
        /// The same value.
        dst: Reg => Write(Follows("src")), NotNullOf("src");
        /// The value.
        src: Use => Choose, Nullable;
    }

    // ---- text ----

    /// Builds a `str` from its parts, in order. The registers hold values
    /// that were evaluated before, so nothing but the length can fail. The
    /// text of a value of an opaque type (a `Path`, a `Url`) is what the
    /// owner of the type writes for it in the format of texts; `internal` is
    /// for an owner that has none, which the checker does not let through
    /// (§7.11(2)).
    TextBuild = "text_build", Text, FAULTS, [Overflow, Internal] {
        /// The `str`.
        dst: Reg => Write(Count), Is(TypeId::STR);
        /// The parts.
        parts: List<'a, TextPart> => Read, TextParts;
    }

    // ---- refinements ----

    /// The length of a list or a map, of a `str` in characters, or of
    /// `bytes` in bytes.
    Len = "len", Refinement, PLAIN, [] {
        /// The length.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// What is measured.
        value: Reg => Read, Sized;
    }

    /// How many places after the point a `decimal` needs.
    DecPlaces = "dec_places", Refinement, PLAIN, [] {
        /// The places, 0 to 18.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The `decimal`.
        value: Reg => Read, Is(TypeId::DECIMAL);
    }

    /// Whether the whole of a `str` matches a pattern.
    Matches = "matches", Refinement, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The text.
        text: Reg => Read, Is(TypeId::STR);
        /// The pattern.
        pattern: PatternId => Name, There;
    }

    /// Goes on if `cond` is true, else ends with the fault `refinement`. It
    /// stands before the instruction that changes the variable.
    Check = "check", Refinement, FAULTS, [Refinement] {
        /// The condition.
        cond: Reg => Read, Is(TypeId::BOOL);
        /// The message of the fault.
        message: ConstId => Name, StrConst;
    }

    // ---- data ----

    /// Makes a record, a case or an error.
    NewObject = "new_object", Data, PLAIN, [] {
        /// The object.
        dst: Reg => Write(Count), New("ty");
        /// Its type.
        ty: TypeId => Name, Made;
        /// Its fields, in the order of the type.
        fields: List<'a, FieldInit> => Take, FieldsOf("ty");
    }

    /// Makes a list, of the type of `dst`.
    NewList = "new_list", Data, PLAIN, [] {
        /// The list.
        dst: Reg => Write(Count), List;
        /// Its elements.
        items: List<'a, Reg> => Take, ElemOf("dst");
    }

    /// Makes a map, of the type of `dst`. Of two entries with one key the
    /// later one stays.
    NewMap = "new_map", Data, PLAIN, [] {
        /// The map.
        dst: Reg => Write(Count), Map;
        /// Its entries, in any order of the keys.
        entries: List<'a, Pair> => Take, EntriesOf("dst");
    }

    /// Makes a function value.
    NewClosure = "new_closure", Data, PLAIN, [] {
        /// The function value.
        dst: Reg => Write(Count), New("ty");
        /// What a call runs. Its first parameter is the function value.
        func: FuncId => Name, BodyOf("ty");
        /// The environment.
        ty: TypeId => Name, Environment;
        /// What is captured, in the order of the environment.
        captures: List<'a, Reg> => Take, CapturesOf("ty");
    }

    /// Reads a field: `null` if it is absent. The captures of a closure are
    /// read so too, from the first parameter of its function.
    FieldGet = "field_get", Data, PLAIN, [] {
        /// The value.
        dst: Reg => Write(PartOf("object")), ReadOf { object: "object", field: "field" };
        /// The object.
        object: Reg => Read, Object;
        /// The field.
        field: FieldId => Name, FieldIn("object");
    }

    /// Whether an optional field is present. One that is `null` is.
    FieldPresent = "field_present", Data, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The object.
        object: Reg => Read, Object;
        /// The field.
        field: FieldId => Name, OptionalFieldIn("object");
    }

    /// Replaces what is at the end of a path in the value of `root`:
    /// `a.b[i].c = value`. Levels whose count is the only one are changed in
    /// place, and shared ones are copied, from the first shared one on.
    /// `index` for a place outside a list; `overflow` for a new entry of a
    /// map that has as many as a map can have; `internal` for a step through
    /// a `null` or into another case, and for a place wrongly proved.
    Store = "store", Data, FAULTS, [Index, Overflow, Internal] {
        /// The value that is changed.
        root: Reg => Update, Places;
        /// The steps to the place, at least one.
        path: List<'a, Step> => Read, PathIn("root");
        /// What goes there. A field that was absent is present then.
        value: Reg => Take, PlaceAt { root: "root", path: "path" };
    }

    /// Makes the optional field at the end of a path absent, as
    /// [`Inst::Store`] replaces one.
    SetAbsent = "set_absent", Data, FAULTS, [Index, Internal] {
        /// The value that is changed.
        root: Reg => Update, Places;
        /// The steps to the field, at least one.
        path: List<'a, Step> => Read, PathToOptional("root");
    }

    /// `list[index]`. `index` for a place outside, or `internal` where it
    /// was said to be proved.
    ListGet = "list_get", Data, FAULTS, [Index, Internal] {
        /// The element.
        dst: Reg => Write(PartOf("list")), ElemOf("list");
        /// The list.
        list: Reg => Read, List;
        /// The place, from 0.
        index: Reg => Read, Is(TypeId::INT);
        /// Whether a pass has proved that the place is there.
        proved: bool => Name, There;
    }

    /// `list[from..to]`, or `list[from..<to]` where `inclusive` is false.
    ListSlice = "list_slice", Data, FAULTS, [Index] {
        /// The elements between.
        dst: Reg => Write(Count), Same("list");
        /// The list.
        list: Reg => Read, List;
        /// The first place.
        from: Reg => Read, Is(TypeId::INT);
        /// The last place, or the one after it.
        to: Reg => Read, Is(TypeId::INT);
        /// Whether `to` is the last place.
        inclusive: bool => Name, There;
    }

    /// `map[key]`: `null` where the map does not have the key.
    MapGet = "map_get", Data, PLAIN, [] {
        /// The value, or `null`.
        dst: Reg => Write(PartOf("map")), MaybeValueOf("map");
        /// The map.
        map: Reg => Read, Map;
        /// The key.
        key: Reg => Read, KeyOf("map");
    }

    /// Adds an element at the end of a list. A shared list is copied first.
    ListAppend = "list_append", Data, FAULTS, [Overflow] {
        /// The list.
        list: Reg => Update, List;
        /// The element.
        value: Reg => Take, ElemOf("list");
    }

    /// The number of a value's case among those of its enum.
    CaseIndex = "case_index", Data, PLAIN, [] {
        /// The number, from 0.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The value.
        value: Reg => Read, Enum;
    }

    /// Whether a value of type `Error` is of an error type, or a value of an
    /// enum is of a case.
    IsType = "is_type", Data, PLAIN, [] {
        /// The answer.
        dst: Reg => Write(Count), Is(TypeId::BOOL);
        /// The value.
        value: Reg => Read, Sum;
        /// The type or case.
        ty: TypeId => Name, MemberOf("value");
    }

    /// The same value, as one of the type or case that it was found to have.
    /// The fault is for one of another: a defect of the code before it.
    AsType = "as_type", Data, FAULTS, [Internal] {
        /// The same value.
        dst: Reg => Write(Follows("value")), New("ty");
        /// The value.
        value: Use => Choose, Sum;
        /// The type or case.
        ty: TypeId => Name, MemberOf("value");
    }

    /// The `status` of an error.
    ErrorStatus = "error_status", Data, PLAIN, [] {
        /// The status.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The error.
        error: Reg => Read, ErrorValue;
    }

    /// The `name` of an error.
    ErrorName = "error_name", Data, PLAIN, [] {
        /// The name.
        dst: Reg => Write(Count), Is(TypeId::STR);
        /// The error.
        error: Reg => Read, ErrorValue;
    }

    /// The `message` of an error: its field of that name, or the message of
    /// its type.
    ErrorMessage = "error_message", Data, PLAIN, [] {
        /// The message.
        dst: Reg => Write(Count), Is(TypeId::STR);
        /// The error.
        error: Reg => Read, ErrorValue;
    }

    // ---- iteration ----

    /// Goes to the next element of a list, or on after the loop. `at` is
    /// the place of the element, and -1 before the first.
    ListNext = "list_next", Iteration, GOES, [] {
        /// The element.
        item: Reg => WriteOnFirst(PartOf("list")), ElemOf("list");
        /// The list.
        list: Reg => Read, List;
        /// The place, one more afterwards.
        at: Reg => Update, Is(TypeId::INT);
        /// Where the element is used.
        body: BlockId => Name, There;
        /// Where to go when there is none.
        done: BlockId => Name, There;
    }

    /// Begins a walk through a map, before its first entry.
    MapStart = "map_start", Iteration, PLAIN, [] {
        /// The place.
        dst: Reg => Write(Count), Cursor;
        /// The map.
        map: Reg => Read, Map;
    }

    /// Goes to the next entry of a map, in the order of the keys, or on
    /// after the loop.
    MapNext = "map_next", Iteration, GOES, [] {
        /// The key.
        key: Reg => WriteOnFirst(PartOf("map")), KeyOf("map");
        /// The value.
        value: Reg => WriteOnFirst(PartOf("map")), ValueOf("map");
        /// The map with which the walk began. A place that is none of it
        /// ends the loop.
        map: Reg => Read, Map;
        /// The place, one further afterwards.
        cursor: Reg => Update, Cursor;
        /// Where the entry is used.
        body: BlockId => Name, There;
        /// Where to go when there is none.
        done: BlockId => Name, There;
    }

    /// Goes to the next number of a range, or on after the loop. It stands
    /// after the body, so that a range that ends at the largest `int` has no
    /// overflow; the first number is compared with `end` before the loop.
    RangeNext = "range_next", Iteration, GOES, [] {
        /// The number, one more in `body`. In `done` it is what it was.
        at: Reg => Update, Is(TypeId::INT);
        /// The end of the range.
        end: Reg => Read, Is(TypeId::INT);
        /// Whether the end belongs to the range.
        inclusive: bool => Name, There;
        /// Where the number is used.
        body: BlockId => Name, There;
        /// Where to go when there is none.
        done: BlockId => Name, There;
    }

    /// Begins to read a query or a stream. Nothing is asked of it before the
    /// first [`Inst::ReaderNext`].
    ReaderOpen = "reader_open", Iteration, PLAIN, [] {
        /// The reader. It holds what it needs of the source.
        dst: Reg => Write(Count), ReaderOf("source");
        /// The query or stream.
        source: Reg => Read, Source;
    }

    /// Reads the next item, and may wait for it.
    ReaderNext = "reader_next", Iteration, WAITS, [] {
        /// Whether there was one. An item can itself be `null`.
        more: Reg => Write(Count), Is(TypeId::BOOL);
        /// The item, or `null` if there was none.
        item: Reg => Write(Count), MaybeItemOf("reader");
        /// The reader.
        reader: Reg => Update, Reader;
    }

    /// Begins an iteration ([`super::budget`]): counts a step, and when the
    /// steps are used up delivers a signal or lets other tasks run.
    SignalCheck = "signal_check", Iteration, Ends {
        raises: Raises::SIGNAL,
        waits: Waits::InSuspending,
        ..PLAIN
    }, [] {
        /// Whether it delivers a signal.
        mode: CheckMode => Name, There;
    }

    // ---- calls ----

    /// Calls a function in the direct form.
    Call = "call", Calls, CALL, [StackOverflow] {
        /// Its results.
        results: List<'a, Reg> => Write(Count), ResultsOf("func");
        /// The function, a direct one.
        func: FuncId => Name, DirectFunction;
        /// The arguments.
        args: List<'a, Use> => Choose, ParamsOf("func");
    }

    /// Calls a function in the suspending form.
    CallWait = "call_wait", Calls, CALL_WAITS, [StackOverflow] {
        /// Its results.
        results: List<'a, Reg> => Write(Count), ResultsOf("func");
        /// The function, a suspending one or a direct one.
        func: FuncId => Name, There;
        /// The arguments.
        args: List<'a, Use> => Choose, ParamsOf("func");
    }

    /// Calls a native in the direct form.
    CallNative = "call_native", Calls, CALL, [StackOverflow] {
        /// Its results: an updated receiver first.
        results: List<'a, Reg> => Write(Count), NativeResultsOf { native: "native", types: "types" };
        /// The native.
        native: NativeId => Name, DirectNative;
        /// The types of this call.
        types: CallTypes<'a> => Name, CallTypesOf("native");
        /// The arguments, one for each parameter that takes a value.
        args: List<'a, Use> => Choose, NativeParamsOf { native: "native", types: "types" };
    }

    /// Calls a native in the suspending form.
    CallNativeWait = "call_native_wait", Calls, CALL_WAITS, [StackOverflow] {
        /// Its results: an updated receiver first.
        results: List<'a, Reg> => Write(Count), NativeResultsOf { native: "native", types: "types" };
        /// The native.
        native: NativeId => Name, SuspendingNative;
        /// The types of this call.
        types: CallTypes<'a> => Name, CallTypesOf("native");
        /// The arguments, one for each parameter that takes a value.
        args: List<'a, Use> => Choose, NativeParamsOf { native: "native", types: "types" };
    }

    /// Calls a function value, in the suspending form, since its type does
    /// not say whether it waits.
    CallValue = "call_value", Calls, CALL_WAITS, [StackOverflow] {
        /// Its result, if it has one.
        results: List<'a, Reg> => Write(Count), ReturnOf("callee");
        /// The function value. It is the first argument, too.
        callee: Reg => Read, Callee;
        /// The other arguments, all borrowed.
        args: List<'a, Reg> => Read, ArgsOf("callee");
    }

    /// Runs its branches at the same time and goes on when all have ended.
    /// If one fails, the others are cancelled, and its failure is that of the
    /// instruction; what fails after it is logged.
    Parallel = "parallel", Calls, CALL_WAITS, [StackOverflow] {
        /// The branches, in the order written.
        branches: List<'a, Branch> => Read, Branches;
    }

    /// Reads a context in the direct form: its value, or that of its body if
    /// the turn has not read it yet.
    ContextGet = "context_get", Calls, CALL, [StackOverflow] {
        /// The value.
        dst: Reg => Write(Count), ContextOf("context");
        /// The context.
        context: ContextId => Name, DirectContext;
    }

    /// Reads a context in the suspending form.
    ContextGetWait = "context_get_wait", Calls, CALL_WAITS, [StackOverflow] {
        /// The value.
        dst: Reg => Write(Count), ContextOf("context");
        /// The context.
        context: ContextId => Name, There;
    }

    /// Runs a plan in the direct form.
    RunPlan = "run_plan", Calls, CALL, [StackOverflow] {
        /// Its results.
        results: List<'a, Reg> => Write(Count), PlanResultsOf("plan");
        /// The plan.
        plan: PlanId => Name, DirectPlan;
        /// Its operands, all borrowed.
        args: List<'a, Reg> => Read, PlanParamsOf("plan");
    }

    /// Runs a plan in the suspending form.
    RunPlanWait = "run_plan_wait", Calls, CALL_WAITS, [StackOverflow] {
        /// Its results.
        results: List<'a, Reg> => Write(Count), PlanResultsOf("plan");
        /// The plan.
        plan: PlanId => Name, There;
        /// Its operands, all borrowed.
        args: List<'a, Reg> => Read, PlanParamsOf("plan");
    }

    // ---- failures ----

    /// Fails with an error.
    Throw = "throw", Failure, Ends { raises: Raises::ERROR, ..GOES }, [] {
        /// The error.
        error: Reg => Move, ErrorValue;
    }

    /// Fails with a fault.
    Fault = "fault", Failure, Ends { raises: Raises::FAULT, ..GOES }, [] {
        /// Its kind.
        kind: FaultKind => Name, There;
        /// Its message.
        message: Reg => Read, Is(TypeId::STR);
    }

    /// Goes on failing with a failure that was caught: no arm matched, or a
    /// cleanup is done. It keeps the place where it began. A register that
    /// holds no failure gives the fault `internal`.
    Rethrow = "rethrow", Failure, Ends { raises: Raises::ALL, ..GOES }, [Internal] {
        /// The failure.
        failure: Reg => Move, Failure;
    }

    /// Fills a failure register with none.
    NoFailure = "no_failure", Failure, PLAIN, [] {
        /// The register.
        dst: Reg => Write(Count), Failure;
    }

    /// What a failure is: a [`super::abi::FailureClass`], as an `int`.
    FailureKind = "failure_kind", Failure, PLAIN, [] {
        /// The class.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The failure.
        failure: Reg => Read, Failure;
    }

    /// The error of a failure, borrowed from it or taken. A taken one leaves
    /// the trace behind. The fault is for a failure that is no error.
    FailureError = "failure_error", Failure, FAULTS, [Internal] {
        /// The error.
        dst: Reg => Write(Follows("failure")), Is(TypeId::ERROR);
        /// The failure.
        failure: Use => Choose, Failure;
    }

    /// The name of a fault. The fault `internal` is for a failure that is
    /// none.
    FaultName = "fault_name", Failure, FAULTS, [Internal] {
        /// The name.
        dst: Reg => Write(Count), Is(TypeId::STR);
        /// The failure.
        failure: Reg => Read, Failure;
    }

    /// The message of a fault. The fault `internal` is for a failure that is
    /// none.
    FaultMessage = "fault_message", Failure, FAULTS, [Internal] {
        /// The message.
        dst: Reg => Write(Count), Is(TypeId::STR);
        /// The failure.
        failure: Reg => Read, Failure;
    }

    /// Joins a failure to one that came before it. The earlier one is what
    /// goes on, and the later one is logged; where the earlier is none, the
    /// later goes on; and *a signal goes on before an error or a fault*
    /// (interim, [`super`]).
    JoinFailures = "join_failures", Failure, PLAIN, [] {
        /// What goes on.
        dst: Reg => Write(Count), Failure;
        /// The earlier failure, or none.
        earlier: Reg => Move, Failure;
        /// The later failure, or none.
        later: Reg => Move, Failure;
    }

    // ---- savepoints ----

    /// Begins a savepoint.
    Savepoint = "savepoint", Savepoints, WAITS, [] {
        /// Its mark.
        dst: Reg => Write(Count), Mark;
    }

    /// Ends a savepoint whose work stays.
    ReleaseSavepoint = "release_savepoint", Savepoints, WAITS, [] {
        /// The mark.
        mark: Reg => Read, Mark;
    }

    /// Takes back what was done since a savepoint, and ends it. Those begun
    /// after it and not ended end with it: a fault that an inner `catch` does
    /// not take leaves the mark of that `catch` behind. It is the first
    /// instruction of a catch handler, before any arm is tried. If it fails
    /// itself, it logs `failure` and its own failure goes on (interim).
    Rollback = "rollback", Savepoints, WAITS, [] {
        /// The mark.
        mark: Reg => Read, Mark;
        /// The failure that was caught.
        failure: Reg => Read, Failure;
    }

    // ---- control ----

    /// Goes to a block.
    Jump = "jump", Control, GOES, [] {
        /// The block.
        to: BlockId => Name, There;
    }

    /// Goes to one of two blocks.
    Branch = "branch", Control, GOES, [] {
        /// The condition.
        cond: Reg => Read, Is(TypeId::BOOL);
        /// Where to go if it is true.
        then: BlockId => Name, There;
        /// Where to go if it is false.
        otherwise: BlockId => Name, There;
    }

    /// Goes to block number `value` of `targets`, or to `otherwise` where
    /// there is none.
    Switch = "switch", Control, GOES, [] {
        /// The number.
        value: Reg => Read, Is(TypeId::INT);
        /// The blocks for 0, 1 and so on.
        targets: List<'a, BlockId> => Name, There;
        /// The block for any other number.
        otherwise: BlockId => Name, There;
    }

    /// Ends the function: its results are left in its frame.
    Return = "return", Control, GOES, [] {
        /// The results.
        values: List<'a, Reg> => Take, Returned;
    }

    // ---- bytes ----

    /// `bytes[index]`, a number from 0 to 255 (§7.6(6)). It fails as
    /// [`Inst::ListGet`] does.
    BytesGet = "bytes_get", Data, FAULTS, [Index, Internal] {
        /// The byte.
        dst: Reg => Write(Count), Is(TypeId::INT);
        /// The bytes.
        bytes: Reg => Read, Is(TypeId::BYTES);
        /// The place, from 0.
        index: Reg => Read, Is(TypeId::INT);
        /// Whether a pass has proved that the place is there.
        proved: bool => Name, There;
    }

    /// `bytes[from..to]`, or `bytes[from..<to]` where `inclusive` is false,
    /// within the bounds of [`Inst::ListSlice`].
    BytesSlice = "bytes_slice", Data, FAULTS, [Index] {
        /// The bytes between.
        dst: Reg => Write(Count), Is(TypeId::BYTES);
        /// The bytes.
        bytes: Reg => Read, Is(TypeId::BYTES);
        /// The first place.
        from: Reg => Read, Is(TypeId::INT);
        /// The last place, or the one after it.
        to: Reg => Read, Is(TypeId::INT);
        /// Whether `to` is the last place.
        inclusive: bool => Name, There;
    }

    // ---- data, once more ----

    /// Puts a value at the end of a path, as [`Inst::Store`] does, and takes
    /// out what was there, with the count that the place had: no count
    /// changes, so an object that nobody else holds can be changed in place
    /// afterwards. The updating calls on a field or an element are written
    /// with it (the notes of [`super`]).
    Exchange = "exchange", Data, FAULTS, [Index, Internal] {
        /// What was there: `null` for a field that was absent.
        dst: Reg => Write(Count), PlaceRead { root: "root", path: "path" };
        /// The value that is changed.
        root: Reg => Update, Places;
        /// The steps to the place, at least one. An entry of a map is no
        /// such place: it may be missing.
        path: List<'a, Step> => Read, PathToHeld("root");
        /// What goes there. A field that was absent is present then.
        value: Reg => Take, PlaceAt { root: "root", path: "path" };
    }
}

impl Op {
    /// The instruction of a number.
    #[inline]
    pub fn from_number(n: u8) -> Result<Op, Malformed> {
        Op::ALL
            .get(usize::from(n))
            .copied()
            .ok_or(Malformed::BadCase {
                what: "instruction",
                found: u64::from(n),
            })
    }

    /// The instruction of a name.
    pub fn from_name(name: &str) -> Option<Op> {
        INSTRUCTIONS.iter().find(|i| i.name == name).map(|i| i.op)
    }

    /// What the table says of it.
    #[inline]
    pub fn info(self) -> &'static OpInfo {
        &INSTRUCTIONS[self as usize]
    }
}

/// What an instruction does with one register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    /// Reads it.
    Read,
    /// Moves it if it is owned, and else reads it.
    Take,
    /// Moves it.
    Move,
    /// Changes it in place.
    Update,
    /// Writes it.
    Write,
    /// Writes it on the way to the first of its blocks.
    WriteOnFirst,
}

impl<'a> Inst<'a> {
    /// What the table says of it.
    #[inline]
    pub fn info(&self) -> &'static OpInfo {
        self.op().info()
    }

    /// The operand of this name.
    pub fn operand(&self, name: &str) -> Option<Operand<'a>> {
        let mut found = None;
        self.for_each_operand(|info, o| {
            if info.name == name {
                found = Some(o);
            }
        });
        found
    }

    /// Calls `f` with each register it names and what it does with it, first
    /// those it reads and moves and then those it writes.
    pub fn for_each_reg(&self, mut f: impl FnMut(Reg, Role, &'static OperandInfo)) {
        self.for_each_operand(|info, o| {
            let role = match info.access {
                Access::Read => Role::Read,
                Access::Take => Role::Take,
                Access::Move => Role::Move,
                Access::Update => Role::Update,
                Access::Choose => Role::Read,
                Access::None | Access::Write(_) | Access::WriteOnFirst(_) => return,
            };
            match o {
                Operand::Reg(r) => f(r, role, info),
                Operand::Regs(rs) => rs.iter().for_each(|r| f(r, role, info)),
                Operand::Use(u) => f(u.reg, use_role(u), info),
                Operand::Uses(us) => us.iter().for_each(|u| f(u.reg, use_role(u), info)),
                Operand::Parts(ps) => ps.iter().for_each(|p| match p {
                    TextPart::Const(_) => {}
                    TextPart::Value { reg, .. } => f(reg, role, info),
                }),
                Operand::Fields(xs) => xs.iter().for_each(|x| match x {
                    FieldInit::Value(r) => f(r, role, info),
                    FieldInit::Absent => {}
                    FieldInit::Of { record, .. } => f(record, Role::Read, info),
                }),
                Operand::Pairs(ps) => ps.iter().for_each(|p| {
                    f(p.key, role, info);
                    f(p.value, role, info);
                }),
                Operand::Path(ps) => ps.iter().for_each(|p| match p {
                    Step::Field(_) | Step::Case(_) => {}
                    Step::Index { at: r, .. } | Step::Key(r) => f(r, role, info),
                }),
                Operand::Branches(bs) => bs.iter().for_each(|b| f(b.body, role, info)),
                Operand::Block(_)
                | Operand::Blocks(_)
                | Operand::Type(_)
                | Operand::Field(_)
                | Operand::Const(_)
                | Operand::Let(_)
                | Operand::Context(_)
                | Operand::Func(_)
                | Operand::Native(_)
                | Operand::Pattern(_)
                | Operand::Plan(_)
                | Operand::Types(_)
                | Operand::Fault(_)
                | Operand::Check(_)
                | Operand::Flag(_) => {}
            }
        });
        self.for_each_written(f);
    }

    /// Calls `f` with each register it writes: its destinations, in order.
    pub fn for_each_written(&self, mut f: impl FnMut(Reg, Role, &'static OperandInfo)) {
        self.for_each_operand(|info, o| {
            let role = match (info.access, o) {
                (_, Operand::Branches(bs)) => {
                    bs.iter()
                        .filter_map(|b| b.result)
                        .for_each(|r| f(r, Role::Write, info));
                    return;
                }
                (Access::Write(_), _) => Role::Write,
                (Access::WriteOnFirst(_), _) => Role::WriteOnFirst,
                _ => return,
            };
            match o {
                Operand::Reg(r) => f(r, role, info),
                Operand::Regs(rs) => rs.iter().for_each(|r| f(r, role, info)),
                _ => {}
            }
        });
    }

    /// Calls `f` with each block it can go to, in order. A block may come
    /// twice.
    pub fn for_each_successor(&self, mut f: impl FnMut(BlockId)) {
        if !self.info().ends {
            return;
        }
        self.for_each_operand(|_, o| match o {
            Operand::Block(b) => f(b),
            Operand::Blocks(bs) => bs.iter().for_each(&mut f),
            _ => {}
        });
    }
}

#[inline]
fn use_role(u: Use) -> Role {
    if u.moved { Role::Move } else { Role::Read }
}

/// `r1, r2 = name operands`: what is written, the name, and every other
/// operand in the order of the table.
impl fmt::Display for Inst<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut result = Ok(());
        let mut first = true;
        self.for_each_operand(|info, o| {
            if !matches!(info.access, Access::Write(_) | Access::WriteOnFirst(_)) {
                return;
            }
            result = result.and_then(|()| {
                if let Operand::Regs(rs) = o
                    && rs.is_empty()
                {
                    return Ok(());
                }
                if !std::mem::take(&mut first) {
                    f.write_str(", ")?;
                }
                match o {
                    Operand::Regs(rs) => rs
                        .iter()
                        .enumerate()
                        .try_for_each(|(i, r)| write!(f, "{}{r}", if i > 0 { ", " } else { "" })),
                    o => write!(f, "{o}"),
                }
            });
        });
        result?;
        if !first {
            f.write_str(" = ")?;
        }
        f.write_str(self.info().name)?;
        let mut first = true;
        self.for_each_operand(|info, o| {
            if matches!(info.access, Access::Write(_) | Access::WriteOnFirst(_)) {
                return;
            }
            result = result.and_then(|()| {
                f.write_str(if std::mem::take(&mut first) {
                    " "
                } else {
                    ", "
                })?;
                match o {
                    Operand::Flag(b) => write!(f, "{}={b}", info.name),
                    o => write!(f, "{o}"),
                }
            });
        });
        result
    }
}
