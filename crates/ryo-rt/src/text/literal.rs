//! The value that a pattern literal gives, and the way from it to the
//! compiled [`Pattern`] (§6.7(4)).
//!
//! A compiled pattern can take many megabytes and never changes, so it is a
//! part of the loaded image, compiled once for every worker. The value that
//! programs pass around is a small object with the pattern's number in the
//! image. A turn carries its worker's patterns as a service ([`Patterns`],
//! found with [`crate::abi::Host::service`]), and a native that takes a
//! pattern asks [`Compiled::of`] for it.
//!
//! # A handle for the compiler, an ordinary value here
//!
//! No program can compare, encode or store a pattern: for the compiler it is
//! a handle (§6.1), and it refuses all three. At run time its class is
//! [`OpaqueClass::Function`], not [`OpaqueClass::Handle`]. A handle of this
//! crate ([`crate::handle`]) names a resource of one worker that is closed
//! with its last count, so it can be neither copied to another region nor
//! frozen. A pattern is no resource: a top-level `let` can hold one, which
//! every worker then reads.
//!
//! # Alternatives rejected
//!
//! - **The pattern's text in the body**: every call would look the compiled
//!   pattern up by it.
//! - **The address of the compiled pattern in the body**: nothing would show
//!   that the image outlives the value, and the readers would need `unsafe`.
//! - **A frozen object that owns the compiled pattern**: a region or a heap
//!   ends without visiting its objects, so the pattern would never be
//!   dropped.

use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

use super::Pattern;
use crate::abi::{Fault, FaultKind, NativeCx, NewBody, Owned, Val};
use crate::desc::{OpaqueClass, OwnerHooks, TypeDesc};

/// The class of the type `Regex`, for its registration record
/// ([`crate::abi::OpaqueType`]).
pub const CLASS: OpaqueClass = OpaqueClass::Function;

/// The hooks of the type `Regex`, for its registration record. They are
/// also how this module knows that type: give them to no other.
pub static HOOKS: OwnerHooks = OwnerHooks::slots();

/// The compiled patterns of the running image, as one worker holds them:
/// the service that [`Compiled::of`] asks for.
///
/// Each worker makes one from the image's list and gives a clone to each of
/// its turns. Workers that search at the same time then write to nothing in
/// common: each has its own clone of every [`Pattern`], with scratch memory
/// of its own, and the count of these clones never leaves the worker:
///
/// ```compile_fail,E0277
/// fn sent<T: Send>() {}
/// sent::<ryo_rt::text::literal::Patterns>();
/// ```
#[derive(Clone)]
pub struct Patterns(Rc<[Pattern]>);

impl Patterns {
    /// The patterns of an image, in the order of the numbers that
    /// [`new_regex`] is given.
    pub fn new(of_image: &[Pattern]) -> Patterns {
        Patterns(of_image.into())
    }

    /// The pattern of number `index`.
    pub fn get(&self, index: u32) -> Option<&Pattern> {
        self.0.get(index as usize)
    }
}

impl fmt::Debug for Patterns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Patterns").field(&self.0.len()).finish()
    }
}

fn internal(message: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// Whether `desc` is the type `Regex` of the image that `cx` runs. The type
/// of another image is not: its objects number the patterns of that one.
fn is_regex(cx: &NativeCx<'_, '_>, desc: &TypeDesc) -> bool {
    desc.hooks().is_some_and(|h| std::ptr::eq(h, &HOOKS)) && cx.descs().contains(desc)
}

/// The value of the pattern of number `index` in the image. `desc` is the
/// descriptor of `Regex` in the context's table; one without [`HOOKS`] or of
/// another table is the fault `internal`.
///
/// Whether the image has such a pattern is found out when the value is used,
/// not here, so that the values can be made before any worker has its
/// [`Patterns`], as part of loading the image.
pub fn new_regex<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &'r TypeDesc,
    index: u32,
) -> Result<Owned<'r>, Fault> {
    if !is_regex(cx, desc) {
        return Err(internal("a pattern is made for another type"));
    }
    let mut body = NewBody::new(cx, desc, 0, size_of::<u32>())
        .map_err(|e| Fault::new(FaultKind::Internal, e.to_string()))?;
    body.bytes_mut().copy_from_slice(&index.to_le_bytes());
    Ok(body.finish())
}

/// The compiled pattern of a value. It borrows neither the value nor the
/// context, so a native can search with it and make its result meanwhile.
#[derive(Clone, Debug)]
pub struct Compiled {
    all: Patterns,
    index: u32,
}

impl Compiled {
    /// The compiled pattern that `v` stands for. The fault `internal` if `v`
    /// is not of the type with [`HOOKS`] in the context's table or its body
    /// is not one number, if the turn carries no [`Patterns`], or if they
    /// have none of that number.
    pub fn of(cx: &NativeCx<'_, '_>, v: Val<'_>) -> Result<Compiled, Fault> {
        let index = is_regex(cx, v.desc())
            .then(|| v.body_bytes()?.try_into().ok().map(u32::from_le_bytes))
            .flatten()
            .ok_or_else(|| internal("not a pattern"))?;
        let all = cx
            .service::<Patterns>()
            .ok_or_else(|| internal("the turn carries no patterns"))?;
        if all.get(index).is_none() {
            return Err(internal("the image has no such pattern"));
        }
        Ok(Compiled {
            all: all.clone(),
            index,
        })
    }
}

impl Deref for Compiled {
    type Target = Pattern;

    fn deref(&self) -> &Pattern {
        self.all
            .get(self.index)
            .expect("`of` found it, and the list never changes")
    }
}
