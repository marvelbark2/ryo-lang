//! The operands of instructions: the small types that lists of them are
//! made of, and [`Operand`], any operand as one type.

use core::fmt;

use super::abi::{CallTypes, FaultKind};
use super::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, PlanId, Reg, TypeId,
};
use super::reg::Use;
use super::ty::Ret;
use super::wire::{Bytes, List, Malformed, Wire, put_uint};

/// A part of a text that is being built.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TextPart {
    /// A constant `str`.
    Const(ConstId),
    /// The text form of a register's value.
    Value {
        /// The register.
        reg: Reg,
        /// For a `decimal` whose static type states a scale: that many
        /// places. Otherwise a `decimal` has the places it needs.
        places: Option<u8>,
    },
}

/// What a field of a new object is given.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FieldInit {
    /// The value of a register: taken from an owned one, read from a plain
    /// one.
    Value(Reg),
    /// Nothing: an optional field is absent.
    Absent,
    /// What a field of another object holds, its absence too. The object is
    /// read, and the new one gets a count of its own.
    Of {
        /// The other object.
        record: Reg,
        /// The field, in the static type of that register.
        field: FieldId,
    },
}

/// An entry of a new map.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Pair {
    /// The key: taken or read as a [`FieldInit::Value`] is.
    pub key: Reg,
    /// The value, likewise.
    pub value: Reg,
}

/// A step from a value to a place in it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Step {
    /// To a field of a record, a case or an error. One that can be null or
    /// absent, and is, ends the store with the fault `internal`.
    Field(FieldId),
    /// To the element of a list.
    Index {
        /// The place, an `int` from 0.
        at: Reg,
        /// Whether a pass has proved that the place is there (the notes of
        /// [`super::inst`]).
        proved: bool,
    },
    /// To what a map has for the key in a register. Only the last step.
    Key(Reg),
    /// From an enum to this case of it, which the value has; the fault
    /// `internal` if it has another. It stands before a field of the case.
    Case(TypeId),
}

/// A branch of `parallel`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Branch {
    /// The function value that the branch calls. It has no parameters.
    pub body: Reg,
    /// Where its result goes, if it has one.
    pub result: Option<Reg>,
}

/// Whether a check delivers a signal, or holds it back.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CheckMode {
    /// It does: a `for` or a `while` of the program (§11.5(2)).
    Deliver,
    /// It does not: a loop that lowering adds. The check counts all the
    /// same, and yields.
    Hold,
}

/// Any operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operand<'a> {
    /// A register.
    Reg(Reg),
    /// A register that is read or moved, as it says.
    Use(Use),
    /// Registers.
    Regs(List<'a, Reg>),
    /// Registers that are read or moved, as each says.
    Uses(List<'a, Use>),
    /// The parts of a text.
    Parts(List<'a, TextPart>),
    /// The fields of a new object, one for each of its type's.
    Fields(List<'a, FieldInit>),
    /// The entries of a new map.
    Pairs(List<'a, Pair>),
    /// The steps to a place.
    Path(List<'a, Step>),
    /// The branches of `parallel`.
    Branches(List<'a, Branch>),
    /// A block.
    Block(BlockId),
    /// Blocks, by number.
    Blocks(List<'a, BlockId>),
    /// A type.
    Type(TypeId),
    /// A field.
    Field(FieldId),
    /// A constant.
    Const(ConstId),
    /// A top-level `let`.
    Let(LetId),
    /// A context.
    Context(ContextId),
    /// A function.
    Func(FuncId),
    /// A native.
    Native(NativeId),
    /// A pattern.
    Pattern(PatternId),
    /// A plan.
    Plan(PlanId),
    /// The types of a native call.
    Types(CallTypes<'a>),
    /// The kind of a fault.
    Fault(FaultKind),
    /// Whether a check delivers.
    Check(CheckMode),
    /// Yes or no.
    Flag(bool),
}

/// A type that an instruction's operand has.
pub trait OperandType<'a>: Wire<'a> + Copy {
    /// It as an [`Operand`].
    fn operand(self) -> Operand<'a>;

    /// It from an [`Operand`] of its case.
    fn from_operand(o: Operand<'a>) -> Option<Self>;
}

macro_rules! operand_types {
    ($($case:ident($t:ty);)*) => {$(
        impl<'a> OperandType<'a> for $t {
            #[inline]
            fn operand(self) -> Operand<'a> {
                Operand::$case(self)
            }

            #[inline]
            fn from_operand(o: Operand<'a>) -> Option<Self> {
                match o {
                    Operand::$case(x) => Some(x),
                    _ => None,
                }
            }
        }
    )*};
}

operand_types! {
    Reg(Reg);
    Use(Use);
    Regs(List<'a, Reg>);
    Uses(List<'a, Use>);
    Parts(List<'a, TextPart>);
    Fields(List<'a, FieldInit>);
    Pairs(List<'a, Pair>);
    Path(List<'a, Step>);
    Branches(List<'a, Branch>);
    Block(BlockId);
    Blocks(List<'a, BlockId>);
    Type(TypeId);
    Field(FieldId);
    Const(ConstId);
    Let(LetId);
    Context(ContextId);
    Func(FuncId);
    Native(NativeId);
    Pattern(PatternId);
    Plan(PlanId);
    Fault(FaultKind);
    Check(CheckMode);
    Flag(bool);
}

impl<'a> OperandType<'a> for CallTypes<'a> {
    #[inline]
    fn operand(self) -> Operand<'a> {
        Operand::Types(self)
    }

    #[inline]
    fn from_operand(o: Operand<'a>) -> Option<Self> {
        match o {
            Operand::Types(x) => Some(x),
            _ => None,
        }
    }
}

fn id(n: u64) -> Result<u32, Malformed> {
    u32::try_from(n).map_err(|_| Malformed::TooLarge)
}

/// The lowest bit is 0 for a constant and 1 for a register, whose second bit
/// says that its places follow.
impl<'a> Wire<'a> for TextPart {
    fn put(&self, out: &mut Vec<u8>) {
        match *self {
            TextPart::Const(k) => put_uint(out, u64::from(k.0) << 1),
            TextPart::Value { reg, places } => {
                put_uint(
                    out,
                    u64::from(reg.0) << 2 | u64::from(places.is_some()) << 1 | 1,
                );
                out.extend(places);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<TextPart, Malformed> {
        let n = b.uint()?;
        Ok(if n & 1 == 0 {
            TextPart::Const(ConstId(id(n >> 1)?))
        } else {
            TextPart::Value {
                reg: Reg(id(n >> 2)?),
                places: if n & 2 == 0 { None } else { Some(b.byte()?) },
            }
        })
    }
}

/// 0 is absent; the rest is one more than the register with the case as its
/// lowest bit.
impl<'a> Wire<'a> for FieldInit {
    fn put(&self, out: &mut Vec<u8>) {
        match *self {
            FieldInit::Absent => out.push(0),
            FieldInit::Value(r) => put_uint(out, (u64::from(r.0) << 1) + 1),
            FieldInit::Of { record, field } => {
                put_uint(out, (u64::from(record.0) << 1 | 1) + 1);
                field.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<FieldInit, Malformed> {
        let Some(n) = b.uint()?.checked_sub(1) else {
            return Ok(FieldInit::Absent);
        };
        let reg = Reg(id(n >> 1)?);
        Ok(if n & 1 == 0 {
            FieldInit::Value(reg)
        } else {
            FieldInit::Of {
                record: reg,
                field: FieldId::get(b)?,
            }
        })
    }
}

impl<'a> Wire<'a> for Pair {
    fn put(&self, out: &mut Vec<u8>) {
        self.key.put(out);
        self.value.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<Pair, Malformed> {
        Ok(Pair {
            key: Reg::get(b)?,
            value: Reg::get(b)?,
        })
    }
}

/// The case is the two lowest bits. For an element, the bit above them says
/// whether its place is proved.
impl<'a> Wire<'a> for Step {
    fn put(&self, out: &mut Vec<u8>) {
        let (n, case) = match *self {
            Step::Field(f) => (u64::from(f.0), 0),
            Step::Index { at, proved } => (u64::from(at.0) << 1 | u64::from(proved), 1),
            Step::Key(r) => (u64::from(r.0), 2),
            Step::Case(t) => (u64::from(t.0), 3),
        };
        put_uint(out, n << 2 | case);
    }

    fn get(b: &mut Bytes<'a>) -> Result<Step, Malformed> {
        let v = b.uint()?;
        let n = v >> 2;
        Ok(match v & 3 {
            0 => Step::Field(FieldId(id(n)?)),
            1 => Step::Index {
                at: Reg(id(n >> 1)?),
                proved: n & 1 == 1,
            },
            2 => Step::Key(Reg(id(n)?)),
            _ => Step::Case(TypeId(id(n)?)),
        })
    }
}

impl<'a> Wire<'a> for Branch {
    fn put(&self, out: &mut Vec<u8>) {
        self.body.put(out);
        self.result.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<Branch, Malformed> {
        Ok(Branch {
            body: Reg::get(b)?,
            result: Option::get(b)?,
        })
    }
}

impl<'a> Wire<'a> for CheckMode {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            CheckMode::Deliver => 0,
            CheckMode::Hold => 1,
        });
    }

    fn get(b: &mut Bytes<'a>) -> Result<CheckMode, Malformed> {
        match b.byte()? {
            0 => Ok(CheckMode::Deliver),
            1 => Ok(CheckMode::Hold),
            n => Err(Malformed::BadCase {
                what: "mode of a check",
                found: u64::from(n),
            }),
        }
    }
}

impl fmt::Display for TextPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextPart::Const(k) => write!(f, "{k}"),
            TextPart::Value { reg, places: None } => write!(f, "{reg}"),
            TextPart::Value {
                reg,
                places: Some(n),
            } => write!(f, "{reg}:{n}"),
        }
    }
}

impl fmt::Display for FieldInit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldInit::Value(r) => write!(f, "{r}"),
            FieldInit::Absent => f.write_str("absent"),
            FieldInit::Of { record, field } => write!(f, "{record}{field}"),
        }
    }
}

impl fmt::Display for Pair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.value)
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Step::Field(x) => write!(f, "{x}"),
            Step::Index { at, proved: false } => write!(f, "[{at}]"),
            Step::Index { at, proved: true } => write!(f, "[proved {at}]"),
            Step::Key(r) => write!(f, "[key {r}]"),
            Step::Case(t) => write!(f, " as {t}"),
        }
    }
}

impl fmt::Display for Branch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.result {
            Some(r) => write!(f, "{r} = {}", self.body),
            None => write!(f, "{}", self.body),
        }
    }
}

impl fmt::Display for CheckMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CheckMode::Deliver => "deliver",
            CheckMode::Hold => "hold",
        })
    }
}

impl fmt::Display for Ret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ret::Void => f.write_str("void"),
            Ret::Never => f.write_str("never"),
            Ret::Value(t) => write!(f, "{t}"),
        }
    }
}

fn list<'a, T: Copy + Wire<'a> + fmt::Display>(
    f: &mut fmt::Formatter<'_>,
    xs: List<'a, T>,
) -> fmt::Result {
    for (i, x) in xs.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{x}")?;
    }
    Ok(())
}

impl fmt::Display for Operand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Operand::Reg(x) => write!(f, "{x}"),
            Operand::Use(x) => write!(f, "{x}"),
            Operand::Regs(xs) => {
                f.write_str("(")?;
                list(f, xs)?;
                f.write_str(")")
            }
            Operand::Uses(xs) => {
                f.write_str("(")?;
                list(f, xs)?;
                f.write_str(")")
            }
            Operand::Parts(xs) => {
                f.write_str("[")?;
                list(f, xs)?;
                f.write_str("]")
            }
            Operand::Fields(xs) => {
                f.write_str("{")?;
                list(f, xs)?;
                f.write_str("}")
            }
            Operand::Pairs(xs) => {
                f.write_str("{")?;
                list(f, xs)?;
                f.write_str("}")
            }
            Operand::Path(xs) => xs.iter().try_for_each(|x| write!(f, "{x}")),
            Operand::Branches(xs) => {
                f.write_str("[")?;
                list(f, xs)?;
                f.write_str("]")
            }
            Operand::Block(x) => write!(f, "{x}"),
            Operand::Blocks(xs) => {
                f.write_str("[")?;
                list(f, xs)?;
                f.write_str("]")
            }
            Operand::Type(x) => write!(f, "{x}"),
            Operand::Field(x) => write!(f, "{x}"),
            Operand::Const(x) => write!(f, "{x}"),
            Operand::Let(x) => write!(f, "{x}"),
            Operand::Context(x) => write!(f, "{x}"),
            Operand::Func(x) => write!(f, "{x}"),
            Operand::Native(x) => write!(f, "{x}"),
            Operand::Pattern(x) => write!(f, "{x}"),
            Operand::Plan(x) => write!(f, "{x}"),
            Operand::Types(t) => {
                f.write_str("<")?;
                list(f, t.type_args)?;
                if let Some(r) = t.result {
                    write!(f, " -> {r}")?;
                }
                if let Some(v) = t.value {
                    write!(f, " & {v}")?;
                }
                f.write_str(">")
            }
            Operand::Fault(k) => f.write_str(k.name()),
            Operand::Check(m) => write!(f, "{m}"),
            Operand::Flag(b) => write!(f, "{b}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_elements_of_lists_come_back() {
        fn back<T>(v: T)
        where
            T: for<'a> Wire<'a> + PartialEq + fmt::Debug,
        {
            let mut out = Vec::new();
            v.put(&mut out);
            let mut b = Bytes::new(&out);
            assert_eq!(T::get(&mut b).as_ref(), Ok(&v));
            assert!(b.is_end(), "{v:?}");
        }
        for n in [0, 1, 200, u32::MAX] {
            back(TextPart::Const(ConstId(n)));
            for places in [None, Some(0), Some(18)] {
                back(TextPart::Value {
                    reg: Reg(n),
                    places,
                });
            }
            back(FieldInit::Value(Reg(n)));
            back(FieldInit::Of {
                record: Reg(n),
                field: FieldId(3),
            });
            back(Pair {
                key: Reg(n),
                value: Reg(1),
            });
            for s in [
                Step::Field(FieldId(n)),
                Step::Index {
                    at: Reg(n),
                    proved: false,
                },
                Step::Index {
                    at: Reg(n),
                    proved: true,
                },
                Step::Key(Reg(n)),
                Step::Case(TypeId(n)),
            ] {
                back(s);
            }
            back(Branch {
                body: Reg(n),
                result: Some(Reg(n)),
            });
        }
        back(FieldInit::Absent);
        back(Branch {
            body: Reg(0),
            result: None,
        });
        back(CheckMode::Deliver);
        back(CheckMode::Hold);
    }
}
