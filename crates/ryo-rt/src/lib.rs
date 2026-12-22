//! Values, layouts, type descriptors, regions, reference counts, tasks and
//! signals (§6, §11; plan ch. 4.5, 4.7).
//!
//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block
//! carries a `// SAFETY:` comment stating the invariant it relies on.
//!
//! # Design note: the value contract (T-RT-01)
//!
//! Three modules form a frozen contract (plan ch. 7.2). Its consumers are
//! the runtime and library lane (regions and counts T-RT-02, comparison
//! T-RT-03, numbers T-RT-04, text T-RT-05, time T-RT-06, collections
//! T-RT-07, tasks T-RT-08, natives T-SL-03/04), the code lane (the LIR and
//! frames of T-IR-01, the interpreter and its native binding T-VM-01/03, the
//! native tier), the codecs (T-CD-01) and the web and data runtimes, which
//! read and build values through descriptors.
//!
//! - [`layout`]: how every type sits in a register, an argument array and
//!   memory. Slots are untagged ([`layout::Word`]); a value is one word, two
//!   words (`decimal`, a generated `id`) or a pointer to a counted object.
//!   `T?` is a null pointer for references; for scalars, a presence flag
//!   travels with the value: an extra word in registers and arguments, a
//!   header bit or a body word in records, a bitmap after a list's
//!   elements. Every object starts with a 16-byte [`layout::ObjHeader`]: a
//!   non-atomic count, a 32-bit kind-specific word and a descriptor pointer.
//!   Record layouts are computed, canonically, from the fields' names and
//!   representations ([`layout::BodyLayout`]). The module documents the
//!   layout of every type of §5.1, and [`layout::walkthrough`] draws three
//!   cases byte by byte.
//! - [`desc`]: [`desc::TypeDesc`], the runtime's description of a type, as
//!   data: its layout, how it compares, orders and hashes (§6.3), how an
//!   object of it is released, and empty codec slots for §24. Descriptors
//!   live in a [`desc::DescTable`] and refer to each other by
//!   [`desc::DescId`], so an image can carry them; everything but the
//!   names, kinds and codec slots is derived when the table is built.
//! - [`abi`]: values in Rust and the native calling convention.
//!   [`abi::Val`] is a borrowed reference to an object of a region and
//!   [`abi::Owned`] one count of it; both carry the region's lifetime, so
//!   storing one in anything that outlives the region does not compile. A
//!   native function is one `extern "C"` entry
//!   ([`abi::NativeEntry`]) taking its arguments and results as words; it
//!   returns done, failed (an error, a fault or a signal) or waiting (a
//!   future bounded by the region's lifetime), as a status word the caller
//!   checks. Code without `unsafe`, the standard library above all, writes
//!   a native as an [`abi::Native`] and gets its entry from [`abi::entry`].
//!
//! Regions, counting (release, `make_unique`, freeing), frozen values and
//! handles are T-RT-02's (`region`, `rc`, `handle`); this contract fixes
//! only what they must agree on: the header, the meaning of each count
//! value, which fields of an object are references, the allocation entry
//! natives reach ([`abi::Host::alloc`]), and the one count operation the
//! contract itself needs, a saturating increment ([`abi::Owned`]'s
//! `Clone`). Equality, order and hashing routines are T-RT-03's; this
//! contract states which rule of §6.3 applies to each descriptor
//! ([`desc::Compare`]).
//!
//! ## Dropping an `Owned`
//!
//! Dropping an [`abi::Owned`] gives its count back, and frees the object
//! when the count reaches zero ([`rc`]; D-21). Code that wants to keep an
//! object alive keeps its `Owned`. That is what keeps in-place update
//! (plan ch. 4.5: `xs.push(x)` in a loop is linear because a value held
//! once changes in place) reachable from natives, whose temporary counts
//! would otherwise stay on the object. For the same reason a moved
//! argument that a native never takes is given back when its call ends
//! ([`abi::Args`]; D-36).
//!
//! ## Exhaustive enums
//!
//! Every consumer of this contract is a crate of this workspace, so a new
//! case of a type-model enum must be a compile error at every consumer
//! that matches on it, not a silent fall into a wildcard arm. [`desc::Kind`],
//! [`desc::Body`], [`desc::Compare`], [`desc::Release`], [`desc::Format`],
//! [`desc::OpaqueClass`] and [`abi::FaultKind`] are therefore exhaustive,
//! and a `match` that must handle every case lists them all. The error
//! enums ([`layout::LayoutError`], [`desc::DescError`],
//! [`abi::WriteError`]) stay `#[non_exhaustive]`, since their consumers
//! report them rather than handle each reason, and so do the structs
//! [`abi::Param`] and [`abi::NativeSig`], which are made by constructors
//! so that a field can be added.
//!
//! ## Alternatives rejected
//!
//! - **A tagged value (the 0.1 NaN-boxed `Value`)**: every slot pays for a
//!   tag check and every `decimal` would need boxing. Types are static
//!   (§5), so the tag is redundant; shadow mode (plan ch. 4.5) restores a
//!   tag beside each slot only when checking.
//! - **One uniform 16-byte slot**: simple, but doubles the frame and list
//!   footprint of every one-word value, which is most of them.
//! - **Layouts in declaration order**: §5.4(1) makes `{ a, b }` and
//!   `{ b, a }` the same type with no conversion, so two descriptors of one
//!   structural type must agree. Layouts are canonical (by alignment, then
//!   name); the order a codec writes is the static type's, kept separately
//!   (§24.3 "Field order").
//! - **Inline nested records**: records are references (ch. 4.5). Inlining
//!   would turn every share of a nested value into a copy.
//! - **Atomic counts**: a task never leaves its worker (ch. 4.5); values
//!   shared by all workers are frozen and never counted.
//! - **Layouts as code (function pointers)**: not serialisable and not
//!   deterministic. A descriptor is data that generic routines interpret. The
//!   one exception is a body that only its owning module knows: its hooks
//!   ([`desc::OwnerHooks`]) are attached when the table is built, and are no
//!   part of an image or of a descriptor's equality.
//! - **A 64-bit count**: a 32-bit count leaves room in the 16-byte header
//!   for presence bits or a length, which keeps a record of eight one-word
//!   fields at 80 bytes. A count that would pass `u32::MAX - 1` saturates
//!   to the frozen value: the object then lives until its region ends,
//!   which is safe.
//! - **A Rust `async fn` per native**: every call would allocate a future.
//!   Only a native that actually waits returns a future; the common path is
//!   a plain call.

#[cfg(not(all(target_pointer_width = "64", target_endian = "little")))]
compile_error!(
    "ryo-rt supports 64-bit little-endian targets only: the layouts of the \
     T-RT-01 contract are drawn for them"
);

pub mod abi;
pub mod atom;
pub mod bytes;
pub mod cmp;
pub mod coll;
pub mod desc;
pub mod handle;
pub mod layout;
pub mod num;
pub mod rc;
pub mod region;
pub mod secret;
pub mod signal;
pub mod stream;
pub mod task;
pub mod text;
pub mod time;
pub mod topic;
