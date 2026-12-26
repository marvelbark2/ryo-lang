//! `Raw`: a text that the program vouches for (§14.3(4)).
//!
//! The library says that it is a handle, and the body of a handle is the
//! runtime's: it holds the number of a resource and nothing else (*interim*).
//! So the text is a copy on the heap of Rust, which goes when the last count of
//! the value does, or with the region.

use ryo_rt::abi::{Fault, Owned, Val};
use ryo_rt::desc::TypeDesc;
use ryo_rt::handle::{self, Resource};
use ryo_rt::region::RegionHost;

use super::internal;

/// The text of a `Raw`.
struct Trusted(Box<str>);

impl Resource for Trusted {
    fn close(self: Box<Self>) {}
}

/// A `Raw`, as the native `raw` makes it; `ty` is the descriptor of that type.
/// One that is no handle, or is of another table than the host's, is the fault
/// `internal`.
pub fn new_raw<'r>(
    host: &RegionHost<'r>,
    ty: &'r TypeDesc,
    text: &str,
) -> Result<Owned<'r>, Fault> {
    let made = handle::new_object(host, ty, Box::new(Trusted(text.into())));
    made.map_err(|e| internal(format!("a `Raw` cannot be made: {e}")))
}

/// Gives `f` the text of a `Raw`, or answers `None` for any other value.
pub(super) fn with_text<T>(v: Val<'_>, f: impl FnOnce(&str) -> T) -> Option<T> {
    handle::with_resource(v, |raw: &mut Trusted| f(&raw.0))
}
