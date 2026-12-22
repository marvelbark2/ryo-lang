//! Registers: what one holds, and who holds its count.
//!
//! A register has one [`RegType`] and one [`Hold`] for the whole function.
//! A *value* register holds one to three words by the rule of
//! [`super::ty::Slot`]. Four further kinds are no type of the language.
//!
//! # Full and empty
//!
//! At every point of a function each register is full or empty, and which is
//! known without running it. An operand is read, which leaves the register
//! full, or moved, which empties it. Writing to a register fills it. A full
//! *owned* register may not be written, since its count would be lost.
//!
//! # How a borrowed register names its owner
//!
//! A borrowed register holds a reference without a count, so something else
//! keeps the object alive for as long as it is read. The declaration says
//! what: `Hold::Borrowed(Some(o))` names the **owned register at the root**.
//! What is borrowed from a borrowed register names the same root, not the
//! register between, so that a check never follows a chain. While the
//! borrowed register is still to be read, its owner stays full and is
//! neither moved, updated nor written. `Hold::Borrowed(None)` reads from
//! what outlives the frame: a borrowed parameter, which the caller keeps, a
//! frozen constant, or a top-level `let`.
//!
//! An update that fails is none: it leaves the owner's object as it was
//! ([`super::inst`]). So an owner may be updated while only the way of that
//! failure still reads what was borrowed from it.
//!
//! ## Alternatives rejected
//!
//! - **An owner found by data flow**, a set of them at a join: the verifier,
//!   the optimiser and the reader of a listing would each have to compute
//!   it, and a function would be well formed or not by the precision of the
//!   analysis. With one name for the whole function the check is one
//!   comparison where the owner is moved or written. The price is a second
//!   register where one name borrows from two owners.
//! - **A count for every register** (no borrowed ones): an increment and a
//!   decrement for each element that a loop reads, which is what borrowing
//!   is for.
//! - **Naming the register borrowed from**: a load through three levels
//!   would keep the two registers between alive for no reason.
//! - **Types that carry the hold** (`&T`): it is a property of the register
//!   and not of the value; a value of one type passes between both.

use core::fmt;

use super::id::{Reg, TypeId};
use super::ty::{Repr, TyRef, TypeTable};
use super::wire::{Bytes, Malformed, Wire, put_uint};

/// What a register holds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RegType {
    /// A value of the language.
    Value(TyRef),
    /// A failure: an error, a fault or a signal, with its trace. One word,
    /// owned. 0 is no failure; the register is full all the same.
    Failure,
    /// The mark of a savepoint: one plain word.
    Mark,
    /// A place in a map that is being walked: two plain words. The map is
    /// named wherever the cursor is used.
    Cursor,
    /// A reader of a value of this `query` or `stream` type: one word,
    /// owned. Releasing it closes it.
    Reader(TypeId),
}

impl RegType {
    /// The value type, if it holds a value of the language.
    pub const fn value(self) -> Option<TyRef> {
        match self {
            RegType::Value(t) => Some(t),
            RegType::Failure | RegType::Mark | RegType::Cursor | RegType::Reader(_) => None,
        }
    }

    /// The number of words it takes in a frame; `None` for a type that the
    /// table lacks.
    pub fn words(self, types: &TypeTable) -> Option<u32> {
        Some(match self {
            RegType::Value(t) => types.slot(t)?.words(),
            RegType::Failure | RegType::Mark | RegType::Reader(_) => 1,
            RegType::Cursor => 2,
        })
    }

    /// Whether what it holds has a count (or, for a failure and a reader, an
    /// owner that must give it back); `None` for a type that the table lacks.
    pub fn is_counted(self, types: &TypeTable) -> Option<bool> {
        Some(match self {
            RegType::Value(t) => types.repr(t.ty)? == Repr::Ref,
            RegType::Failure | RegType::Reader(_) => true,
            RegType::Mark | RegType::Cursor => false,
        })
    }
}

impl From<TyRef> for RegType {
    fn from(t: TyRef) -> RegType {
        RegType::Value(t)
    }
}

impl From<TypeId> for RegType {
    fn from(t: TypeId) -> RegType {
        RegType::Value(TyRef::of(t))
    }
}

impl fmt::Display for RegType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegType::Value(t) => write!(f, "{t}"),
            RegType::Failure => f.write_str("failure"),
            RegType::Mark => f.write_str("mark"),
            RegType::Cursor => f.write_str("cursor"),
            RegType::Reader(t) => write!(f, "reader({t})"),
        }
    }
}

/// Who holds the count of what a register holds (this module's notes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Hold {
    /// It has no count: a scalar, a mark, a cursor.
    Plain,
    /// The register holds one count while it is full.
    Owned,
    /// It holds none. The owned register that keeps the object, or `None`
    /// where it outlives the frame.
    Borrowed(Option<Reg>),
}

/// The declaration of a register.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RegDecl {
    /// What it holds.
    pub ty: RegType,
    /// Who holds the count.
    pub hold: Hold,
}

impl fmt::Display for RegDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.hold {
            Hold::Plain => write!(f, "{}", self.ty),
            Hold::Owned => write!(f, "own {}", self.ty),
            Hold::Borrowed(None) => write!(f, "ref {}", self.ty),
            Hold::Borrowed(Some(o)) => write!(f, "ref({o}) {}", self.ty),
        }
    }
}

/// An operand that an instruction reads or moves, as it says.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Use {
    /// The register.
    pub reg: Reg,
    /// Whether its count goes with it, which empties it. Only an owned
    /// register can be moved.
    pub moved: bool,
}

impl Use {
    /// Reads `reg`.
    #[inline]
    pub const fn read(reg: Reg) -> Use {
        Use { reg, moved: false }
    }

    /// Moves `reg`.
    #[inline]
    pub const fn take(reg: Reg) -> Use {
        Use { reg, moved: true }
    }
}

impl From<Reg> for Use {
    fn from(reg: Reg) -> Use {
        Use::read(reg)
    }
}

impl fmt::Display for Use {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", if self.moved { "move " } else { "" }, self.reg)
    }
}

/// The register, and the move as the lowest bit.
impl<'a> Wire<'a> for Use {
    #[inline]
    fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, u64::from(self.reg.0) << 1 | u64::from(self.moved));
    }

    #[inline]
    fn get(b: &mut Bytes<'a>) -> Result<Use, Malformed> {
        let n = b.uint()?;
        Ok(Use {
            reg: Reg(u32::try_from(n >> 1).map_err(|_| Malformed::TooLarge)?),
            moved: n & 1 == 1,
        })
    }
}

/// The hold of a counted register comes after its type. A type of no count
/// says so by its case, but whether a value has a count is known only with
/// the types; so a value register states it, in three cases.
impl<'a> Wire<'a> for RegDecl {
    fn put(&self, out: &mut Vec<u8>) {
        let hold = match self.hold {
            Hold::Plain => 0,
            Hold::Owned => 1,
            Hold::Borrowed(_) => 2,
        };
        match self.ty {
            RegType::Failure => put_uint(out, hold),
            RegType::Mark => put_uint(out, 4 | hold),
            RegType::Cursor => put_uint(out, 8 | hold),
            RegType::Reader(t) => {
                put_uint(out, 12 | hold);
                t.put(out);
            }
            RegType::Value(t) => {
                put_uint(
                    out,
                    ((u64::from(t.ty.0) << 1 | u64::from(t.nullable)) << 2 | hold) + 16,
                );
            }
        }
        if let Hold::Borrowed(owner) = self.hold {
            owner.put(out);
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<RegDecl, Malformed> {
        let n = b.uint()?;
        let ty = match n >> 2 {
            0 => RegType::Failure,
            1 => RegType::Mark,
            2 => RegType::Cursor,
            3 => RegType::Reader(TypeId::get(b)?),
            t => RegType::Value(TyRef {
                ty: TypeId(u32::try_from((t - 4) >> 1).map_err(|_| Malformed::TooLarge)?),
                nullable: t & 1 == 1,
            }),
        };
        let hold = match n & 3 {
            0 => Hold::Plain,
            1 => Hold::Owned,
            2 => Hold::Borrowed(Option::get(b)?),
            found => {
                return Err(Malformed::BadCase {
                    what: "hold",
                    found,
                });
            }
        };
        Ok(RegDecl { ty, hold })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_and_uses_come_back() {
        for ty in [
            RegType::Value(TyRef::of(TypeId::INT)),
            RegType::Value(TyRef::nullable(TypeId(1000))),
            RegType::Value(TyRef::nullable(TypeId(u32::MAX))),
            RegType::Failure,
            RegType::Mark,
            RegType::Cursor,
            RegType::Reader(TypeId(40)),
        ] {
            for hold in [
                Hold::Plain,
                Hold::Owned,
                Hold::Borrowed(None),
                Hold::Borrowed(Some(Reg(0))),
                Hold::Borrowed(Some(Reg(500))),
            ] {
                let d = RegDecl { ty, hold };
                let mut out = Vec::new();
                d.put(&mut out);
                let mut b = Bytes::new(&out);
                assert_eq!(RegDecl::get(&mut b), Ok(d));
                assert!(b.is_end());
            }
        }
        for u in [Use::read(Reg(3)), Use::take(Reg(u32::MAX))] {
            let mut out = Vec::new();
            u.put(&mut out);
            assert_eq!(Use::get(&mut Bytes::new(&out)), Ok(u));
        }
        assert!(RegDecl::get(&mut Bytes::new(&[3])).is_err());
    }
}
