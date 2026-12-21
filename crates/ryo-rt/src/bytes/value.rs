//! From the results of [`super`] to the runtime value `bytes`. Text goes
//! through [`crate::text::value`].

use crate::abi::{Fault, NativeCx, NewObj, Owned};
use crate::desc::DescId;
use crate::text::value::refused;

/// A new `bytes`.
pub fn new_bytes<'r>(cx: &mut NativeCx<'_, 'r>, b: &[u8]) -> Result<Owned<'r>, Fault> {
    let desc = &cx.descs()[DescId::BYTES];
    NewObj::byte_string(cx, desc, b).map_err(refused)
}

/// The `bytes` for a result that may be the whole of the value it was made
/// from, as `b[0..<b.len()]` is: then another count of `whole`, without a
/// copy, and a new `bytes` otherwise.
pub fn same_or_new<'r>(
    cx: &mut NativeCx<'_, 'r>,
    whole: &Owned<'r>,
    b: &[u8],
) -> Result<Owned<'r>, Fault> {
    let is_whole = whole
        .val()
        .bytes()
        .is_some_and(|w| w.len() == b.len() && std::ptr::eq(w.as_ptr(), b.as_ptr()));
    if is_whole {
        Ok(whole.clone())
    } else {
        new_bytes(cx, b)
    }
}
