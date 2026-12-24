//! Loads a program for a test, without `unsafe`.
//!
//! Like [`crate::interp::testing`] it is public for the crates whose tests run
//! programs, most of which forbid `unsafe`. Beside `ryo_rt::task::testing`,
//! whose executor takes any back end, it is what such a test needs to run code
//! on tasks.
//!
//! It is not how a program is loaded: it panics where a load has to report, and
//! whoever calls it says which opaque types there are and evaluates the `let`s.

use core::convert::Infallible;
use std::sync::Arc;

use ryo_ir::image::Image;

use super::Loaded;
use crate::interp::testing::{OpaqueType, constants, descs};
use crate::native::{Natives, Record};

/// Loads `image` with those of `records` that it calls. No `let` has a value
/// yet ([`Loaded::set_let`]).
///
/// ```
/// #![forbid(unsafe_code)]
///
/// use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
/// use ryo_ir::lir::id::TypeId;
/// use ryo_vm::backend::testing::load;
/// use ryo_vm::interp::Frozen;
///
/// let mut image = ImageBuilder::new([0; 32]);
/// let text = image.add_constant(Constant::new(TypeId::STR, ConstValue::Str("a".into())));
/// let loaded = load(image.finish().unwrap(), &[], &[]);
/// let Some(Frozen::Obj(text)) = loaded.constant(text) else { panic!() };
/// assert_eq!(text.val().str(), Some("a"));
/// ```
///
/// # Panics
///
/// If the verifier refuses the image, if it cannot be linked with `records`, or
/// if a constant cannot be made: one of an opaque type that `opaque` does not
/// have, or whose maker fails or gives an object of another type.
pub fn load(image: Image, opaque: &[OpaqueType], records: &[&[Record]]) -> Loaded {
    // In every build: `Loaded::new` asks a debug build only.
    if let Err(refusal) = ryo_ir::verify::verify(&image) {
        panic!("the verifier refuses the image: {refusal:?}");
    }
    let descs = Arc::new(descs(&image, opaque));
    let natives = Natives::link(&image, records).unwrap_or_else(|errors| {
        let errors: Vec<_> = errors.iter().map(ToString::to_string).collect();
        panic!("the image cannot be linked: {}", errors.join("; "))
    });
    // SAFETY: the verifier has passed the image just now. Its descriptors and
    // its natives were made of it above. `constants` makes each value from what
    // the image says of it, in the table that it is given, and an image has no
    // constant that is not of its type; what a maker of `opaque` gives is held
    // against the type there.
    let loaded = unsafe {
        Loaded::new(Arc::new(image), descs, natives, |image, descs, heap| {
            Ok::<_, Infallible>(constants(image, descs, heap, opaque))
        })
    };
    loaded.unwrap_or_else(|never| match never {})
}
