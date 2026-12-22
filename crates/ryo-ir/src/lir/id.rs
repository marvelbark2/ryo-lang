//! The indices by which code and image refer to things. Each is its own
//! type, so that a block is not taken for a register, and each prints as its
//! letters and its number (`r3`, `b1`).
//!
//! # How wide they are
//!
//! All are 32 bits. A source file has at most 4 MiB, and nothing here can
//! have an entry that no character of the source asked for, times a small
//! number: a function made of one file stays far below 2³² instructions,
//! sites or blocks. Registers have a limit of their own,
//! [`MAX_REGS`](super::func::MAX_REGS), 64 for each character, so that the
//! words of a frame can be counted in 32 bits too. In an image an index takes
//! as many bytes as its value needs, so the width costs nothing there.
//!
//! What is limited is said by the language or by the runtime: the
//! parameters ([`MAX_PARAMS`](super::func::MAX_PARAMS)), the results, and the
//! parameters of a native.
//!
//! ## Alternatives rejected
//!
//! - **16 bits for registers and blocks**: a list literal of 70,000 calls is
//!   a file of half a megabyte, and has as many registers and sites.
//! - **Indices relative to the instruction**: smaller for a few operands, and
//!   no instruction could be moved without rewriting it.
//! - **One type for all of them** (`u32`): the mistake that it allows is
//!   the usual one.

use core::fmt;

macro_rules! indices {
    ($($(#[$doc:meta])* $name:ident $prefix:literal;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name(pub u32);

        impl $name {
            /// The index as a `usize`.
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    )*};
}

indices! {
    /// A register of a function. The parameters are the first ones.
    Reg "r";
    /// A block of a function. A function starts at its block 0.
    BlockId "b";
    /// A handler of a function.
    HandlerId "h";
    /// A site of a function ([`super::func`]), counted in the order of the
    /// code.
    SiteId "s";
    /// A place where the body of another function was put into this one: an
    /// entry of the function's list of them.
    InlineId "i";
    /// A type: an entry of the image's types.
    TypeId "t";
    /// A field of a record, a case, an error or a closure's environment: its
    /// place in the static type of the register it is read from.
    FieldId ".";
    /// A constant of the image.
    ConstId "k";
    /// A function of the image.
    FuncId "f";
    /// A native function that the image calls.
    NativeId "n";
    /// A top-level `let`, in the order in which they are evaluated.
    LetId "let";
    /// A context.
    ContextId "ctx";
    /// The pattern of a `re` literal, in the order of their numbers.
    PatternId "re";
    /// A plan.
    PlanId "p";
    /// A source file, by its place in the image's list of files.
    SourceId "src";
}
