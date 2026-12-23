//! Owned by T-VM-03 (Function values and native binding).
//!
//! The interpreter calls [`run`] for `call_native` and `call_native_wait`.

use ryo_ir::image::Image;
use ryo_ir::lir::abi::CallTypes;
use ryo_ir::lir::id::NativeId;
use ryo_rt::abi::{Completion, NativeCx, Outcome};
use ryo_rt::layout::Word;

/// The natives of one image, found by their symbols when it is loaded. All
/// workers share it.
#[derive(Debug, Default)]
pub struct Natives {
    _private: (),
}

/// Which part of a call [`run`] does.
#[derive(Debug)]
pub enum Step<'a, 'r> {
    /// It begins.
    Start {
        /// The words of the arguments, one after the other.
        args: &'a [Word],
    },
    /// It goes on after a wait, with what its future yielded.
    Finish(Completion<'r>),
}

/// Calls a native, or ends a call of it that has waited. `out` receives the
/// words of the instruction's results, one after the other, an updated
/// receiver first; a reference among them carries one count.
///
/// # Safety
///
/// `args` are words of the types of the native's parameters in this call,
/// and `out` has the words of its results. A borrowed argument stays alive
/// until the call has ended, its waits included. The count of a moved one
/// goes with it, whatever the outcome. A [`Step::Finish`] is for the call
/// with the same `native` and `types` that gave [`Outcome::Waiting`].
pub unsafe fn run<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &Image,
    natives: &Natives,
    native: NativeId,
    types: CallTypes<'_>,
    step: Step<'_, 'r>,
    out: &mut [Word],
) -> Outcome<'r> {
    let _ = (cx, image, natives, native, types, step, out);
    panic!("native calls are written by T-VM-03")
}
