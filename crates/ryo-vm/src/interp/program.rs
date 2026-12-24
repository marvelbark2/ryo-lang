//! A program as its workers run it: [`Program`].
//!
//! ## Alternatives rejected
//!
//! - **A program that owns its image and its values**: a [`Shared`] borrows
//!   the heap that it is frozen in, so an owner of both would borrow from
//!   itself. Whoever loads a program owns the parts and lends them.
//! - **Every function translated when a program is loaded**: a large program
//!   uses few of its functions in the first second, and a test uses few of
//!   them at all.
//! - **A translation for each worker**: no lock at the first call, and the
//!   memory for all of them. After the first call, all that the lock costs is
//!   a load and a branch.

use core::fmt;
use std::sync::OnceLock;

use ryo_ir::image::Image;
use ryo_ir::lir::id::{ConstId, FuncId, LetId};
use ryo_rt::abi::{Item, Val};
use ryo_rt::desc::DescTable;
use ryo_rt::layout::Scalar;
use ryo_rt::region::Shared;

use super::form::Body;
use super::translate::translate;
use crate::native::Natives;

/// A value that outlives every turn: a constant, or a top-level `let`.
#[derive(Clone, Copy, Debug)]
pub enum Frozen<'f> {
    /// `null`.
    Null,
    /// A scalar.
    Scalar(Scalar),
    /// A frozen object.
    Obj(Shared<'f>),
}

impl<'f> Frozen<'f> {
    /// The value, read where it stands.
    #[inline]
    pub fn item(self) -> Item<'f> {
        match self {
            Frozen::Null => Item::Null,
            Frozen::Scalar(s) => Item::Scalar(s),
            Frozen::Obj(o) => Item::Obj(o.val()),
        }
    }

    /// The object, if it is one.
    #[inline]
    pub fn obj(self) -> Option<Val<'f>> {
        match self {
            Frozen::Obj(o) => Some(o.val()),
            Frozen::Null | Frozen::Scalar(_) => None,
        }
    }
}

/// The values of the top-level `let`s of a program, each set once, when it is
/// evaluated (§11.2(1)).
pub struct Lets<'f>(Box<[OnceLock<Frozen<'f>>]>);

impl<'f> Lets<'f> {
    /// Places for `n` of them, none evaluated.
    pub fn new(n: usize) -> Lets<'f> {
        Lets((0..n).map(|_| OnceLock::new()).collect())
    }

    /// The value of a `let`; `None` if it is not evaluated yet.
    #[inline]
    pub fn get(&self, id: LetId) -> Option<Frozen<'f>> {
        self.0.get(id.index())?.get().copied()
    }

    /// Sets the value of a `let`. One that is set stays, and the new value is
    /// given back; so it is if there is no such `let`.
    pub fn set(&self, id: LetId, value: Frozen<'f>) -> Result<(), Frozen<'f>> {
        match self.0.get(id.index()) {
            Some(place) => place.set(value),
            None => Err(value),
        }
    }
}

impl fmt::Debug for Lets<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(OnceLock::get))
            .finish()
    }
}

/// A program that can be run: a view of its image and of the values that
/// outlive every turn, and the translated form of each function that has been
/// called. All workers share one.
///
/// Image and values are borrowed. Their owner is who loads the program: it
/// declares the heap last, after the descriptors and the image, for a value
/// must not outlive what describes it.
///
/// ```
/// fn shared<T: Send + Sync>() {}
/// shared::<ryo_vm::interp::Program<'_>>();
/// ```
pub struct Program<'f> {
    image: &'f Image,
    descs: &'f DescTable,
    constants: &'f [Frozen<'f>],
    lets: &'f Lets<'f>,
    natives: &'f Natives,
    /// By the numbers of the functions.
    bodies: Box<[OnceLock<Box<Body>>]>,
}

impl<'f> Program<'f> {
    /// The program of `image`.
    ///
    /// A debug build passes the image to the verifier once more.
    ///
    /// # Safety
    ///
    /// - `ryo_ir`'s builder made every function of the image, or its verifier
    ///   has passed it. Reading an image from a file does not say so: it
    ///   proves the structure of the file, not that the code keeps the rules.
    /// - `descs` has the types of the image under the same numbers.
    /// - `constants` has the value of each constant of the image, and what is
    ///   set in `lets` is a value of the type of that `let`, both with
    ///   objects of `descs`.
    ///
    /// # Panics
    ///
    /// If the number of constants or of `let`s is not that of the image, and
    /// in a debug build if the verifier refuses the image.
    pub unsafe fn new(
        image: &'f Image,
        descs: &'f DescTable,
        constants: &'f [Frozen<'f>],
        lets: &'f Lets<'f>,
        natives: &'f Natives,
    ) -> Program<'f> {
        assert_eq!(constants.len(), image.constants().len(), "constants");
        assert_eq!(lets.0.len(), image.lets().len(), "lets");
        if cfg!(debug_assertions)
            && let Err(refusal) = ryo_ir::verify::verify(image)
        {
            panic!("the verifier refuses the image: {refusal:?}");
        }
        let bodies = image.functions().iter().map(|_| OnceLock::new());
        Program {
            image,
            descs,
            constants,
            lets,
            natives,
            bodies: bodies.collect(),
        }
    }

    /// Its image.
    pub fn image(&self) -> &'f Image {
        self.image
    }

    /// The descriptors of its types.
    pub fn descs(&self) -> &'f DescTable {
        self.descs
    }

    /// The natives it calls.
    pub fn natives(&self) -> &'f Natives {
        self.natives
    }

    /// The value of a constant.
    #[inline]
    pub fn constant(&self, id: ConstId) -> Option<Frozen<'f>> {
        self.constants.get(id.index()).copied()
    }

    /// The value of a `let`; `None` if it is not evaluated yet.
    #[inline]
    pub fn let_value(&self, id: LetId) -> Option<Frozen<'f>> {
        self.lets.get(id)
    }

    /// The translated form of a function, made at its first call.
    #[inline]
    pub(super) fn body(&self, func: FuncId) -> &Body {
        let place = &self.bodies[func.index()];
        match place.get() {
            Some(body) => body,
            None => self.translated(place, func),
        }
    }

    /// Two workers that call a function at the same time wait for one
    /// translation.
    #[cold]
    fn translated<'a>(&'a self, place: &'a OnceLock<Box<Body>>, func: FuncId) -> &'a Body {
        place.get_or_init(|| Box::new(translate(self, func)))
    }
}

impl fmt::Debug for Program<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let translated = self.bodies.iter().filter(|b| b.get().is_some()).count();
        f.debug_struct("Program")
            .field("functions", &self.bodies.len())
            .field("translated", &translated)
            .field("constants", &self.constants.len())
            .field("lets", self.lets)
            .finish_non_exhaustive()
    }
}
