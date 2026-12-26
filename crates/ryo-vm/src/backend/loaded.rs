//! A program and all that it borrows, in one owner.

use core::fmt;
use std::sync::Arc;

use ryo_ir::image::Image;
use ryo_ir::lir::id::{ConstId, LetId};
use ryo_rt::abi::{Value, WriteError};
use ryo_rt::desc::{DescId, DescTable};
use ryo_rt::layout::Repr;
use ryo_rt::rc::CopyError;
use ryo_rt::region::FrozenHeap;

use crate::interp::{Frozen, Lets, Program};
use crate::native::Natives;

/// A program that is loaded, with everything that it borrows. The workers share
/// one, and it goes when the last of them lets go of it.
///
/// A [`Program`] borrows its image, its descriptors, its natives and the values
/// that outlive every turn, and those values borrow the heap in which they lie.
/// Here all of them are owned beside it, in places that do not move, and
/// dropped in this order: the program, the values, the heap, and then the
/// natives, the descriptors and the image. The program inside is of a lifetime
/// that is not its true one. So it is lent only to a function that works for
/// every lifetime ([`Loaded::lend`]), and nothing here gives away a reference
/// that outlives the borrow of `self`.
///
/// The program has a place of its own as well, in a box. A reference that a
/// function is given, also as a field of a value, has to be good until that
/// function returns. If a `Loaded` had the references of its program among its
/// own fields, a function that takes one and drops it, as `drop` does, would
/// free what they refer to too early.
///
/// ```
/// fn shared<T: Send + Sync>() {}
/// shared::<ryo_vm::backend::Loaded>();
/// ```
///
/// What is lent does not leave the function that it is lent to:
///
/// ```compile_fail
/// fn image(loaded: &ryo_vm::backend::Loaded) -> &ryo_ir::image::Image {
///     loaded.lend(|program| program.image())
/// }
/// ```
///
/// # Alternatives rejected
///
/// - **Each value with a count of the heap**: a value of a constant is one word
///   in a frame, and is read by most instructions that touch one.
/// - **A `Loaded` that is made in an [`Arc`]**, so that nobody is ever given one
///   by value: whoever loads sets the `let`s first, and may give up.
/// - **An owner that reads the image and makes the values itself**: that is the
///   work of who loads, who also knows the opaque types, the settings and how to
///   report what is wrong.
pub struct Loaded {
    // Dropped in the order in which they stand here.
    program: Box<Program<'static>>,
    lets: Arc<Lets<'static>>,
    _constants: Arc<[Frozen<'static>]>,
    heap: Arc<FrozenHeap<'static>>,
    _natives: Arc<Natives>,
    descs: Arc<DescTable>,
    image: Arc<Image>,
}

/// Why a top-level `let` does not get a value ([`Loaded::set_let`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SetLetError {
    /// The image has no `let` of this number.
    Unknown,
    /// It has its value.
    AlreadySet,
    /// The value is not of its type.
    Type(WriteError),
    /// The value cannot outlive the turn that made it.
    Copy(CopyError),
}

impl fmt::Display for SetLetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetLetError::Unknown => f.write_str("the program has no such `let`"),
            SetLetError::AlreadySet => f.write_str("the `let` has its value"),
            SetLetError::Type(e) => write!(f, "the value does not fit the `let`: {e}"),
            SetLetError::Copy(e) => write!(f, "the value of the `let` cannot be kept: {e}"),
        }
    }
}

impl std::error::Error for SetLetError {}

impl Loaded {
    /// The program of `image`. `constants` makes the value of each constant, in
    /// their order, in the heap that it is given; if it fails, so does this.
    /// No `let` has a value yet.
    ///
    /// # Safety
    ///
    /// What [`Program::new`] asks:
    ///
    /// - `ryo_ir`'s builder made every function of the image, or its verifier
    ///   has passed it;
    /// - `descs` has the types of the image under the same numbers;
    /// - `constants` gives for each constant a value of its type, with objects
    ///   of `descs`;
    ///
    /// and `natives` was made by [`Natives::link`] for this image, or is the
    /// default one.
    ///
    /// # Panics
    ///
    /// If `constants` gives another number of values than the image has
    /// constants, and in a debug build if the verifier refuses the image.
    pub unsafe fn new<E>(
        image: Arc<Image>,
        descs: Arc<DescTable>,
        natives: Natives,
        constants: impl for<'f> FnOnce(
            &Image,
            &'f DescTable,
            &'f FrozenHeap<'f>,
        ) -> Result<Vec<Frozen<'f>>, E>,
    ) -> Result<Loaded, E> {
        // Local values are dropped from the last to the first, and those before
        // the parameters: if this ends early, by an error or by a panic, what
        // is lent here goes before what lends it as well.
        let natives = Arc::new(natives);
        // SAFETY: (this and the next eight.) What is behind each of these
        // counts stays there until the `Loaded` is dropped, and after every
        // field that has the reference: the fields stand in this order. The
        // counts of `image` and `descs` are not the only ones, so nobody
        // changes what is behind them either. No reference leaves the
        // `Loaded` with the lifetime that it is given here.
        let heap = Arc::new(FrozenHeap::new(unsafe { erased(&descs) }));
        let made = constants(&image, unsafe { erased(&descs) }, unsafe { erased(&heap) })?;
        let values: Arc<[Frozen<'static>]> = made.into();
        let lets = Arc::new(Lets::new(image.lets().len()));
        // SAFETY: as above for the references. For the rest the caller
        // vouches; no `let` is set, and `set_let` checks the type.
        let program = unsafe {
            Program::new(
                erased(&image),
                erased(&descs),
                erased(&values),
                erased(&lets),
                erased(&natives),
            )
        };
        Ok(Loaded {
            program: Box::new(program),
            lets,
            _constants: values,
            heap,
            _natives: natives,
            descs,
            image,
        })
    }

    /// Its image.
    pub fn image(&self) -> &Arc<Image> {
        &self.image
    }

    /// The descriptors of its types, for the runtimes of its workers.
    pub fn descs(&self) -> &Arc<DescTable> {
        &self.descs
    }

    /// The value of a constant.
    pub fn constant(&self, id: ConstId) -> Option<Frozen<'_>> {
        self.program.constant(id)
    }

    /// The value of a `let`; `None` if it has none yet.
    pub fn let_value(&self, id: LetId) -> Option<Frozen<'_>> {
        self.program.let_value(id)
    }

    /// Copies `value` into the heap and makes it the value of the `let` `id`.
    /// Nothing is changed if that fails, but for memory of the heap.
    ///
    /// It is how a load evaluates the `let`s one after the other: each may read
    /// those before it.
    pub fn set_let(&self, id: LetId, value: &Value<'_>) -> Result<(), SetLetError> {
        let Some(entry) = self.image.lets().get(id.index()) else {
            return Err(SetLetError::Unknown);
        };
        if self.lets.get(id).is_some() {
            return Err(SetLetError::AlreadySet);
        }
        let ty = DescId(entry.ty.ty.0);
        let slot = self.descs[ty].slot(entry.ty.nullable);
        let frozen = match (value, slot.repr) {
            (Value::Null, _) if slot.nullable => Ok(Frozen::Null),
            (Value::Null, _) => Err(WriteError::NotNullable),
            (Value::Scalar(s), Repr::Scalar(kind)) if s.is_of(kind) => Ok(Frozen::Scalar(*s)),
            (Value::Obj(o), Repr::Ref) => match self.descs.accepts(ty, o.val().desc()) {
                true => {
                    // SAFETY: the heap goes after the program and the `let`s,
                    // which alone keep what is made in it here.
                    let heap = unsafe { erased(&self.heap) };
                    Ok(Frozen::Obj(
                        heap.freeze(o.val()).map_err(SetLetError::Copy)?,
                    ))
                }
                false => Err(WriteError::WrongType),
            },
            _ => Err(WriteError::WrongKind),
        };
        let frozen = frozen.map_err(SetLetError::Type)?;
        // Another thread may have been faster.
        self.lets
            .set(id, frozen)
            .map_err(|_| SetLetError::AlreadySet)
    }

    /// The program, for whoever keeps this borrow of its owner as long as what
    /// it gets from the program.
    pub(super) fn program(&self) -> &Program<'static> {
        &self.program
    }

    /// Lends the program to `f`.
    pub fn lend<T>(&self, f: impl for<'f> FnOnce(&Program<'f>) -> T) -> T {
        f(&self.program)
    }
}

/// What is behind `a`, for a lifetime that nobody checks.
///
/// # Safety
///
/// The result is not used once the last count is gone.
unsafe fn erased<T: ?Sized>(a: &Arc<T>) -> &'static T {
    // SAFETY: the pointer is that of a value that lives as long as there is a
    // count, by the caller's obligation, and a count allows shared references.
    unsafe { &*Arc::as_ptr(a) }
}

impl fmt::Debug for Loaded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.program.fmt(f)
    }
}
