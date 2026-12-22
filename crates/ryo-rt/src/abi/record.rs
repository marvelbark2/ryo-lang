//! Registration records: what a crate that implements natives hands to the
//! table that binds them.
//!
//! The binding table (T-VM-03) joins the signatures of the standard library
//! with the code that implements them, by symbol. A library crate states its
//! half as two `static` slices, of [`NativeFn`] and of [`OpaqueType`], both
//! made in a `const` and without `unsafe`:
//!
//! ```
//! #![forbid(unsafe_code)]
//!
//! use ryo_rt::abi::{Args, Native, NativeCx, NativeFn, NativeSig, OpaqueType, Param, ResultShape,
//!                   Results, Status};
//! use ryo_rt::desc::{OpaqueClass, OwnerHooks};
//! use ryo_rt::layout::{ScalarKind, Slot};
//!
//! struct Abs;
//!
//! impl Native for Abs {
//!     const SIG: NativeSig<'static> = NativeSig::new(
//!         &[Param::new(Slot::scalar(ScalarKind::Int))],
//!         ResultShape::Value(Slot::scalar(ScalarKind::Int)),
//!     );
//!
//!     fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
//!         out.put_int(args.int(0).wrapping_abs()).unwrap();
//!         Status::Done
//!     }
//! }
//!
//! static PATH_HOOKS: OwnerHooks = OwnerHooks::slots();
//!
//! pub static FUNCTIONS: &[NativeFn] = &[NativeFn::new::<Abs>("std.math.abs")];
//! pub static TYPES: &[OpaqueType] = &[OpaqueType::new(
//!     "std.path.Path",
//!     OpaqueClass::Data { encodable: true, constant_time: false },
//! )
//! .with_hooks(&PATH_HOOKS)];
//! ```
//!
//! # What a record leaves out
//!
//! - **Whether a native may wait.** The signature manifest says it, and the
//!   binding table takes it from there. Stated here too it would be a second
//!   answer that nothing keeps equal to the first.
//! - **`constant_time`, when a type is compared with the manifest.** The
//!   manifest says of an opaque type whether it is data that may be
//!   encoded, data that may not, a function or a handle.
//!   [`OpaqueType::class`] also says whether data is compared in constant
//!   time, which is the runtime's own knowledge: the comparison leaves it
//!   out.
//! - **Which handles are plain values.** For the manifest a handle is what a
//!   program can neither compare nor encode nor store. If its values name
//!   no resource and never change, as those of a pattern
//!   ([`crate::text::literal`]), its class here is
//!   [`OpaqueClass::Function`], because one of [`OpaqueClass::Handle`] can
//!   be neither copied to another region nor frozen. The comparison
//!   therefore takes a `Function` where the manifest says handle, and a
//!   `Handle` nowhere else.
//!
//! # Alternatives rejected
//!
//! - **Public fields**: safe code could then put an entry that does not
//!   follow the convention in a record, and the table's caller, which
//!   trusts it, would run it.
//! - **A registry filled at start** (a constructor in each library crate): an
//!   order of initialisation, and a table that no `const` can check.

use super::native::{Native, NativeEntry, entry};
use super::sig::NativeSig;
use crate::desc::{OpaqueClass, OwnerHooks};

/// The record of one native function.
#[derive(Clone, Copy, Debug)]
pub struct NativeFn {
    symbol: &'static str,
    sig: NativeSig<'static>,
    entry: NativeEntry,
}

impl NativeFn {
    /// The record of `N` under `symbol`, the name its signature gives it.
    pub const fn new<N: Native>(symbol: &'static str) -> NativeFn {
        NativeFn {
            symbol,
            sig: N::SIG,
            entry: entry::<N>(),
        }
    }

    /// The record of an entry written by hand.
    ///
    /// # Safety
    ///
    /// `entry` follows the convention of [`NativeEntry`] with the signature
    /// `sig`: it checks its word counts, and reads and writes its words by
    /// it ([`super::run_native`] with `sig` does).
    pub const unsafe fn from_entry(
        symbol: &'static str,
        sig: NativeSig<'static>,
        entry: NativeEntry,
    ) -> NativeFn {
        NativeFn { symbol, sig, entry }
    }

    /// The symbol.
    pub const fn symbol(&self) -> &'static str {
        self.symbol
    }

    /// The signature.
    pub const fn sig(&self) -> &NativeSig<'static> {
        &self.sig
    }

    /// The entry, which follows the convention of [`NativeEntry`] with
    /// [`NativeFn::sig`].
    pub const fn entry(&self) -> NativeEntry {
        self.entry
    }
}

/// The record of one opaque type of the standard library.
#[derive(Clone, Copy, Debug)]
pub struct OpaqueType {
    symbol: &'static str,
    class: OpaqueClass,
    hooks: Option<&'static OwnerHooks>,
}

impl OpaqueType {
    /// The record of the type under `symbol`, without hooks.
    pub const fn new(symbol: &'static str, class: OpaqueClass) -> OpaqueType {
        OpaqueType {
            symbol,
            class,
            hooks: None,
        }
    }

    /// The same, with the hooks of its owner, which the image build gives to
    /// [`crate::desc::DescBuilder::set_hooks`]. A handle takes none.
    pub const fn with_hooks(self, hooks: &'static OwnerHooks) -> OpaqueType {
        OpaqueType {
            hooks: Some(hooks),
            ..self
        }
    }

    /// The symbol.
    pub const fn symbol(&self) -> &'static str {
        self.symbol
    }

    /// What it is. `constant_time` is left out when the class is compared
    /// with the signature manifest (this module's notes).
    pub const fn class(&self) -> OpaqueClass {
        self.class
    }

    /// Its hooks, if it has any.
    pub const fn hooks(&self) -> Option<&'static OwnerHooks> {
        self.hooks
    }
}
