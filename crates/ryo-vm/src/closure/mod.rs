//! Owned by T-VM-03 (Function values and native binding).
//!
//! The interpreter calls [`run`] for `new_closure` and `call_value`.

use ryo_ir::image::Image;
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_rt::abi::{Fault, NativeCx, Owned, Val};
use ryo_rt::layout::Word;

/// What an instruction asks of [`run`].
#[derive(Clone, Copy, Debug)]
pub enum Ask<'a> {
    /// `new_closure`: a function value. Answered by [`Answer::Made`].
    New {
        /// What a call of it runs.
        func: FuncId,
        /// The environment.
        ty: TypeId,
        /// The words of what is captured, in the order of the environment.
        captures: &'a [Word],
    },
    /// `call_value`: the function that a call of this function value enters.
    /// Answered by [`Answer::Enter`].
    Enter {
        /// The function value, which stays borrowed.
        callee: Val<'a>,
    },
}

/// What [`run`] answers.
#[derive(Debug)]
pub enum Answer<'r> {
    /// The function value, with one count.
    Made(Owned<'r>),
    /// The function to enter, with the function value as its first argument.
    Enter(FuncId),
}

/// Makes a function value, or says which function one calls.
///
/// # Safety
///
/// The captures are words of the types of the environment. Each reference
/// among them has a count, which this function takes whatever it returns.
pub unsafe fn run<'r>(
    cx: &mut NativeCx<'_, 'r>,
    image: &Image,
    ask: Ask<'_>,
) -> Result<Answer<'r>, Fault> {
    let _ = (cx, image, ask);
    panic!("function values are written by T-VM-03")
}
