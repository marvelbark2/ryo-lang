//! Owned by T-VM-03 (Function values and native binding).
//!
//! The natives of this crate, one slice for each module that has some, and
//! those of [`ryo_rt::atom`]. `ryo_driver::natives` has all others.
//!
//! The lists are written once. Whoever writes a native puts its record in
//! the slice of its module and changes nothing here. Each slice stands here
//! by its full path, by which a test of `ryo_driver::natives` finds its file.

use ryo_rt::abi::{NativeFn, OpaqueType};

/// The functions, slice by slice.
pub static FUNCTIONS: &[&[NativeFn]] = &[
    ryo_rt::atom::natives::FUNCTIONS,
    crate::coll::natives::FUNCTIONS,
    crate::crypto::natives::FUNCTIONS,
    crate::identity::natives::FUNCTIONS,
    crate::num::natives::FUNCTIONS,
    crate::text::natives::FUNCTIONS,
    crate::time::natives::FUNCTIONS,
];

/// The opaque types, slice by slice.
pub static TYPES: &[&[OpaqueType]] = &[
    ryo_rt::atom::natives::TYPES,
    crate::coll::natives::TYPES,
    crate::crypto::natives::TYPES,
    crate::identity::natives::TYPES,
    crate::num::natives::TYPES,
    crate::text::natives::TYPES,
    crate::time::natives::TYPES,
];
