//! The check of the indices in packed code: whether each names something.
//!
//! It is made once, when an image is read, and it is most of the time that
//! reading takes. So it goes over the bytes itself: [`Inst::check_packed`]
//! reads each operand, compares the indices in it with [`Limits`] and forgets
//! it. An instruction is never built, and no list is walked twice.
//!
//! [`Inst::check_packed`]: super::inst::Inst::check_packed

use super::abi::{CallTypes, FaultKind};
use super::func::BadFunction;
use super::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, PlanId, Reg, TypeId,
};
use super::operand::{Branch, CheckMode, FieldInit, Pair, Step, TextPart};
use super::reg::Use;
use super::ty::Ret;
use super::wire::{List, Wire};

/// How many of each thing an image has.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Counts {
    pub(crate) files: u32,
    pub(crate) types: u32,
    pub(crate) funcs: u32,
    pub(crate) consts: u32,
    pub(crate) lets: u32,
    pub(crate) contexts: u32,
    pub(crate) natives: u32,
    pub(crate) patterns: u32,
    pub(crate) plans: u32,
}

/// How many of each thing the code of one function can name.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) image: Counts,
    pub(crate) regs: u32,
    pub(crate) blocks: u32,
}

/// Refuses the index `n` of something of which there are `count`.
#[inline]
pub(crate) fn index(what: &'static str, n: u32, count: u32) -> Result<(), BadFunction> {
    if n < count {
        Ok(())
    } else {
        Err(BadFunction::Index(what, u64::from(n)))
    }
}

/// An operand, or an element of one, that can be compared with the limits.
pub(crate) trait Within {
    /// Refuses it if it names what is not there.
    fn within(&self, l: &Limits) -> Result<(), BadFunction>;
}

macro_rules! indices {
    ($($t:ident $what:literal $($count:ident).+;)*) => {$(
        impl Within for $t {
            #[inline]
            fn within(&self, l: &Limits) -> Result<(), BadFunction> {
                index($what, self.0, l.$($count).+)
            }
        }
    )*};
}

indices! {
    Reg "register" regs;
    BlockId "block" blocks;
    TypeId "type" image.types;
    FuncId "function" image.funcs;
    ConstId "constant" image.consts;
    LetId "let" image.lets;
    ContextId "context" image.contexts;
    NativeId "native" image.natives;
    PatternId "pattern" image.patterns;
    PlanId "plan" image.plans;
}

/// These are no indices, or, for a field, one into the type of a register,
/// which the rules of the instruction look at ([`super::rules`]).
macro_rules! free {
    ($($t:ident)*) => {$(
        impl Within for $t {
            #[inline]
            fn within(&self, _: &Limits) -> Result<(), BadFunction> {
                Ok(())
            }
        }
    )*};
}

free! { FieldId FaultKind CheckMode bool }

impl Within for Use {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.reg.within(l)
    }
}

impl Within for TextPart {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        match self {
            TextPart::Const(k) => k.within(l),
            TextPart::Value { reg, places: _ } => reg.within(l),
        }
    }
}

impl Within for FieldInit {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        match self {
            FieldInit::Value(r) => r.within(l),
            FieldInit::Absent => Ok(()),
            FieldInit::Of { record, field } => {
                record.within(l)?;
                field.within(l)
            }
        }
    }
}

impl Within for Pair {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.key.within(l)?;
        self.value.within(l)
    }
}

impl Within for Step {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        match self {
            Step::Field(f) => f.within(l),
            Step::Index { at: r, .. } | Step::Key(r) => r.within(l),
            Step::Case(t) => t.within(l),
        }
    }
}

impl Within for Branch {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.body.within(l)?;
        self.result.map_or(Ok(()), |r| r.within(l))
    }
}

impl Within for Ret {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.value().map_or(Ok(()), |t| t.ty.within(l))
    }
}

impl Within for CallTypes<'_> {
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.type_args.within(l)?;
        self.result.map_or(Ok(()), |t| t.within(l))?;
        self.value.map_or(Ok(()), |r| r.within(l))
    }
}

/// Every element, which is read here for the first time.
impl<'a, T: Copy + Wire<'a> + Within> Within for List<'a, T> {
    #[inline]
    fn within(&self, l: &Limits) -> Result<(), BadFunction> {
        self.check_each(|x| x.within(l))
    }
}

#[cfg(test)]
mod tests {
    use super::super::inst::{INSTRUCTIONS, Inst};
    use super::super::operand::Operand;
    use super::super::wire::Bytes;
    use super::*;

    const LIMITS: Limits = Limits {
        image: Counts {
            files: 0,
            types: 9,
            funcs: 8,
            consts: 7,
            lets: 6,
            contexts: 5,
            natives: 4,
            patterns: 3,
            plans: 2,
        },
        regs: 10,
        blocks: 5,
    };

    /// The indices in an instruction and their limits, found by walking what
    /// was decoded.
    fn indices(inst: &Inst<'_>) -> Vec<(u32, u32)> {
        let c = LIMITS.image;
        let mut all = Vec::new();
        inst.for_each_operand(|_, o| match o {
            Operand::Type(t) => all.push((t.0, c.types)),
            Operand::Const(k) => all.push((k.0, c.consts)),
            Operand::Let(l) => all.push((l.0, c.lets)),
            Operand::Context(x) => all.push((x.0, c.contexts)),
            Operand::Func(f) => all.push((f.0, c.funcs)),
            Operand::Native(n) => all.push((n.0, c.natives)),
            Operand::Pattern(p) => all.push((p.0, c.patterns)),
            Operand::Plan(p) => all.push((p.0, c.plans)),
            Operand::Parts(ps) => all.extend(ps.iter().filter_map(|p| match p {
                TextPart::Const(k) => Some((k.0, c.consts)),
                TextPart::Value { .. } => None,
            })),
            Operand::Path(ps) => all.extend(ps.iter().filter_map(|p| match p {
                Step::Case(t) => Some((t.0, c.types)),
                _ => None,
            })),
            Operand::Types(t) => {
                let args = t.type_args.iter().chain(t.value);
                let args = args.filter_map(|r| r.value().map(|t| t.ty));
                all.extend(args.chain(t.result).map(|t| (t.0, c.types)));
            }
            Operand::Block(b) => all.push((b.0, LIMITS.blocks)),
            Operand::Blocks(bs) => all.extend(bs.iter().map(|b| (b.0, LIMITS.blocks))),
            _ => {}
        });
        inst.for_each_reg(|r, _, _| all.push((r.0, LIMITS.regs)));
        all
    }

    #[test]
    fn every_index_of_every_instruction_is_compared() {
        let mut state = 1u32;
        let mut random = |n: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % n
        };
        for i in &INSTRUCTIONS {
            let (mut taken, mut refused, mut most) = (0, 0, 0);
            for _ in 0..5_000 {
                // Lists are short, and indices are near their limits.
                let mut bytes = vec![i.op as u8];
                bytes.extend((0..12).map(|_| {
                    let n = [2, 4, 12, 40][random(4) as usize];
                    random(n) as u8
                }));
                let mut b = Bytes::new(&bytes);
                let known = match Inst::check_packed(&mut b, &LIMITS) {
                    Ok(op) => {
                        assert_eq!(op, i.op);
                        true
                    }
                    Err(BadFunction::Index(..)) => false,
                    Err(_) => continue,
                };
                let mut again = Bytes::new(&bytes);
                // An operand after the wrong index can be malformed.
                let Ok(inst) = Inst::decode(&mut again) else {
                    assert!(!known);
                    continue;
                };
                if known {
                    assert_eq!(b.at(), again.at());
                    taken += 1;
                } else {
                    refused += 1;
                }
                let indices = indices(&inst);
                most = most.max(indices.len());
                let within = indices.iter().all(|(n, limit)| n < limit);
                assert_eq!(known, within, "{inst}");
            }
            assert!(taken > 20, "{}: {taken}", i.name);
            assert_eq!(refused > 0, most > 0, "{}", i.name);
        }
    }
}
