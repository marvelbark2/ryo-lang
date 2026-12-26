//! `Raw`: a text that the program vouches for (§14.3(4)).
//!
//! It is a value and it lasts. A module can make one at its top, where no task
//! is, and keep it for as long as the program runs. So its body is the text and
//! nothing else, and the runtime copies it to another region and freezes it as
//! it does with any body. The library calls the type a handle, and what a
//! program can do with it is what it can do with one: a `Raw` is neither
//! compared nor encoded.
//!
//! [`RAW_HOOKS`] do nothing. They are how the type is known, of a value and in
//! a plan, so nothing else is ever written without its escapes.

use ryo_rt::abi::{Fault, NativeCx, NewBody, Owned, Val, WriteError};
use ryo_rt::desc::{OwnerHooks, TypeDesc};
use ryo_rt::region::RegionHost;

use super::draft::too_long;
use super::internal;

/// The hooks, and next to them a name that nothing else has.
///
/// Hooks that do nothing are alike, whoever has them. An optimised build may put
/// a constant into the place of a static that has the same content, and then
/// another type would have the hooks of this one. With the name there is no
/// such content anywhere.
static OWN: (OwnerHooks, &str) = (OwnerHooks::slots(), "std_markup_types_raw");

/// The hooks of the type `Raw`: give them to its descriptor, and to no other.
pub static RAW_HOOKS: &OwnerHooks = &OWN.0;

/// Whether the type is `Raw`.
pub(super) fn is_raw(desc: &TypeDesc) -> bool {
    desc.hooks().is_some_and(|h| std::ptr::eq(h, RAW_HOOKS))
}

/// A `Raw`, as the native `raw` makes it; `ty` is the descriptor of that type.
/// One without [`RAW_HOOKS`], or of another table than the host's, is the fault
/// `internal`.
pub fn new_raw<'r>(
    host: &RegionHost<'r>,
    ty: &'r TypeDesc,
    text: &str,
) -> Result<Owned<'r>, Fault> {
    let mut host = RegionHost::new(host.region(), host.descs());
    make(&mut host.cx(), ty, text)
}

/// As [`new_raw`], in whatever region the context allocates.
pub(super) fn make<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: &'r TypeDesc,
    text: &str,
) -> Result<Owned<'r>, Fault> {
    if !is_raw(ty) || !cx.descs().contains(ty) {
        return Err(internal(format!("`{}` is no `Raw`", ty.name())));
    }
    let body = NewBody::new(cx, ty, 0, text.len());
    let mut body = body.map_err(|e| match e {
        WriteError::TooLong => too_long(),
        e => internal(format!("a `Raw` cannot be made: {e}")),
    })?;
    body.bytes_mut().copy_from_slice(text.as_bytes());
    Ok(body.finish())
}

/// The bytes of a `Raw`, or `None` for any other value.
pub(super) fn bytes_of(v: Val<'_>) -> Option<&[u8]> {
    is_raw(v.desc()).then(|| v.body_bytes()).flatten()
}

/// The text of a `Raw`, or `None` for any other value.
pub(super) fn text_of(v: Val<'_>) -> Option<&str> {
    std::str::from_utf8(bytes_of(v)?).ok()
}
