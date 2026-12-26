//! Owned by T-ST-04 (Deferred parts).

use std::fmt;

use ryo_rt::abi::{Failure, Fault, FaultKind, HeldFuture, NativeCx, Owned};

pub mod natives;

/// What stands where a deferred part was, once it is evaluated in place.
pub enum InPlace<'r> {
    /// This markup: the component's, or the fallback's.
    Html(Owned<'r>),
    /// It failed and has no fallback.
    Nothing,
    /// The whole ends with this, such as a signal.
    Failed(Failure<'r>),
    /// It waits. What comes then has a context again.
    Waiting(HeldFuture<'r, Then<'r>>),
}

/// What goes on after a wait.
pub type Then<'r> = Box<dyn FnOnce(&mut NativeCx<'_, 'r>) -> InPlace<'r> + 'r>;

impl fmt::Debug for InPlace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            InPlace::Html(_) => "Html(..)",
            InPlace::Nothing => "Nothing",
            InPlace::Failed(_) => "Failed(..)",
            InPlace::Waiting(_) => "Waiting(..)",
        })
    }
}

/// Evaluates part `part` of `html` in the running turn. T-ST-04 fills it.
pub fn in_place<'r>(cx: &mut NativeCx<'_, 'r>, html: &Owned<'r>, part: u32) -> InPlace<'r> {
    let _ = (cx, html, part);
    let fault = Fault::new(FaultKind::Internal, "deferred parts are not built yet");
    InPlace::Failed(Failure::Fault(fault))
}
