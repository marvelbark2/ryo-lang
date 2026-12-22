//! The frame: what a running function's state is, for both back ends.
//!
//! | Words | What |
//! |---|---|
//! | 0 | the caller's frame; 0 for the first function of a chain |
//! | 1 | the function and its current site ([`FrameSite`]) |
//! | from 2 | the results, each with the words of its type |
//! | after them | the registers, in the order of their numbers, the parameters first |
//!
//! [`FrameLayout::of`] computes every offset, and nothing else does. The
//! offsets of the results and of the parameters follow from the
//! [`Signature`] alone, so a caller needs no more of its callee.
//!
//! # A call
//!
//! The caller makes the frame of its callee, copies the words of the
//! arguments to those of the parameters, and calls. The callee writes its
//! results to its frame too and returns [`super::abi::Status::Done`]. The
//! caller moves them to the destinations of its site and gives the frame
//! back. If the call waits, the frames stay, and the runtime does this last
//! step when the callee ends: it finds the caller's frame in word 0, its
//! function and site in word 1, and the destinations in the instruction of
//! that site. A caller and a callee need not know which back end runs the
//! other.
//!
//! # What a frame holds, and when
//!
//! While a function waits, or something that it called does, the frame alone
//! holds its state: the registers that the site's maps name
//! ([`super::func`]), and the site. At any other time compiled code may keep
//! registers where it likes and leave their words in the frame stale. It
//! writes word 1 before a suspending call only, and saves the registers of
//! the maps where the call has returned that it waits, which is seldom:
//! a call that does not wait costs no save.
//!
//! Every register has words of its own, also two that are never full at the
//! same time.
//!
//! ## Alternatives rejected
//!
//! - **Results in registers of the machine**: a callee that ends after a
//!   wait returns to the runtime and not to its caller, which would need a
//!   second way to receive them.
//! - **Arguments pushed after the caller's registers** (overlapping frames):
//!   it saves the copy, and ties the order of a caller's registers to its
//!   calls, which a compiler would undo.
//! - **Registers that share words** by a colouring: smaller frames, at the
//!   price of a second numbering in every map and listing. An optimiser can
//!   merge registers of one type instead, which needs no change here.
//! - **The registers sorted by size**: every word is 64 bits, so nothing is
//!   lost to alignment.
//! - **A return address in the frame**: see [`super::abi`].

use super::func::{MAX_REGS, Signature};
use super::id::{FuncId, Reg, SiteId};
use super::reg::RegDecl;
use super::ty::TypeTable;

/// The words before the results.
pub const HEADER_WORDS: u32 = 2;

/// The word of the caller's frame.
pub const CALLER_WORD: u32 = 0;

/// The word of the function and its site.
pub const SITE_WORD: u32 = 1;

/// Word 1 of a frame: the function in the lower half, and in the upper one
/// the site at which it called or waits. The site means something only
/// while a call is made in the suspending form or the function waits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FrameSite {
    /// The function whose frame it is.
    pub func: FuncId,
    /// Its current site.
    pub site: SiteId,
}

impl FrameSite {
    /// As a word.
    #[inline]
    pub const fn word(self) -> u64 {
        (self.site.0 as u64) << 32 | self.func.0 as u64
    }

    /// Of a word.
    #[inline]
    pub const fn from_word(w: u64) -> FrameSite {
        FrameSite {
            func: FuncId(w as u32),
            site: SiteId((w >> 32) as u32),
        }
    }
}

/// The word offsets of a frame.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FrameLayout {
    /// The offset of each result.
    results: Box<[u32]>,
    /// The offset of each register, and the end of the last one.
    regs: Box<[u32]>,
}

impl FrameLayout {
    /// The frame of a function with this signature and these registers, the
    /// parameters first. Given only the parameters, the offsets are the
    /// same, so a caller can do so. `None` if a type is not in the table, or
    /// there are more than [`MAX_REGS`] registers.
    pub fn of(types: &TypeTable, sig: &Signature, regs: &[RegDecl]) -> Option<FrameLayout> {
        if regs.len() > MAX_REGS {
            return None;
        }
        let mut at = HEADER_WORDS;
        let mut results = Vec::with_capacity(sig.results.len());
        for t in &sig.results {
            results.push(at);
            at += types.slot(*t)?.words();
        }
        let mut offsets = Vec::with_capacity(regs.len() + 1);
        for r in regs {
            offsets.push(at);
            at += r.ty.words(types)?;
        }
        offsets.push(at);
        Some(FrameLayout {
            results: results.into(),
            regs: offsets.into(),
        })
    }

    /// The first word of a result.
    #[inline]
    pub fn result(&self, i: usize) -> Option<u32> {
        self.results.get(i).copied()
    }

    /// The first word of a register.
    #[inline]
    pub fn reg(&self, r: Reg) -> Option<u32> {
        // The last offset is the end, and no register.
        if r.index() + 1 < self.regs.len() {
            Some(self.regs[r.index()])
        } else {
            None
        }
    }

    /// All words of the frame, the header too.
    #[inline]
    pub fn words(&self) -> u32 {
        self.regs.last().copied().unwrap_or(HEADER_WORDS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lir::func::Param;
    use crate::lir::id::TypeId;
    use crate::lir::reg::{Hold, RegType};
    use crate::lir::ty::TyRef;

    fn plain(ty: impl Into<RegType>) -> RegDecl {
        RegDecl {
            ty: ty.into(),
            hold: Hold::Plain,
        }
    }

    #[test]
    fn a_frame_has_header_results_and_registers() {
        let types = TypeTable::new();
        let sig = Signature::direct(
            [
                Param::borrowed(TyRef::nullable(TypeId::DECIMAL)),
                Param::borrowed(TypeId::STR),
            ],
            [
                TyRef::nullable(TypeId::DECIMAL),
                TyRef::nullable(TypeId::INT),
            ],
        );
        let params = [
            plain(TyRef::nullable(TypeId::DECIMAL)),
            RegDecl {
                ty: TypeId::STR.into(),
                hold: Hold::Borrowed(None),
            },
        ];
        let mut regs = params.to_vec();
        regs.extend([
            plain(RegType::Cursor),
            plain(RegType::Mark),
            plain(TypeId::DECIMAL),
            RegDecl {
                ty: RegType::Failure,
                hold: Hold::Owned,
            },
        ]);
        let f = FrameLayout::of(&types, &sig, &regs).unwrap();
        assert_eq!(
            (f.result(0), f.result(1), f.result(2)),
            (Some(2), Some(5), None)
        );
        let at: Vec<_> = (0..7).map(|r| f.reg(Reg(r))).collect();
        assert_eq!(
            at,
            [
                Some(7),
                Some(10),
                Some(11),
                Some(13),
                Some(14),
                Some(16),
                None
            ]
        );
        assert_eq!(f.words(), 17);
        // What the caller computes from the signature.
        let c = FrameLayout::of(&types, &sig, &params).unwrap();
        assert_eq!(
            (c.reg(Reg(0)), c.reg(Reg(1))),
            (f.reg(Reg(0)), f.reg(Reg(1)))
        );
        assert_eq!(FrameLayout::of(&types, &sig, &[plain(TypeId(99))]), None);
    }

    #[test]
    fn the_site_word_holds_both_numbers() {
        for (f, s) in [(0, 0), (7, 9), (u32::MAX, u32::MAX)] {
            let w = FrameSite {
                func: FuncId(f),
                site: SiteId(s),
            };
            assert_eq!(FrameSite::from_word(w.word()), w);
        }
        // Which half is which is part of the contract.
        let w = FrameSite {
            func: FuncId(7),
            site: SiteId(9),
        };
        assert_eq!(w.word(), 0x9_0000_0007);
    }
}
