//! Reading and writing the words of a frame.
//!
//! What stands here relies on what [`super::Program::new`] was promised: the
//! code was made by the builder or passed by the verifier. For a frame of a
//! function and an op of it, this gives:
//!
//! - *Inside*: every offset in the op is that of a register of the function
//!   and so inside the frame, which has the words of its layout.
//! - *Full*: every register that the op reads has been written since it was
//!   last emptied, with a value of its type. A reference among these is
//!   alive: by the count of the register if it is owned, and if it is
//!   borrowed, by that of its owner, or because it is frozen.
//! - *Once*: a register that the op moves is owned and full, and nothing
//!   reads it afterwards before it is written again. So its count is given
//!   on once.
//!
//! The `SAFETY` comments of the interpreter name these three. A debug build
//! checks the first one here, and [`super::exec`] compares the full owned
//! registers with the maps.
//!
//! ## Alternatives rejected
//!
//! - **Frames as slices**, with a check of the bounds at each access: the
//!   verifier has done it once for each function. A debug build still does.
//! - **An enum for each register** that says what it holds: twice the words,
//!   and another frame than that of the native tier.

use core::mem::ManuallyDrop;
use core::ptr::NonNull;

use ryo_rt::abi::{Item, Owned, Val, Value};
use ryo_rt::cmp::MapCursor;
use ryo_rt::layout::{Decimal, ObjHeader, Repr, Scalar, Slot, Word};

use super::failure::Failed;
use super::form::{Counted, Holds, Place, Release};
use super::runtime::Reader;
use crate::frame::JUNK;

/// The most words of a value: those of a nullable `decimal` or id.
pub(super) const VALUE_WORDS: usize = 3;

/// The value whose words these are, with the count that a reference among
/// them has.
///
/// # Safety
///
/// The words are a value of `slot`, and a reference among them has a count,
/// which the caller gives up, of an object that is of the region `'r` or
/// outlives it.
#[inline]
pub(super) unsafe fn value_of<'r>(words: &[Word], slot: Slot) -> Value<'r> {
    match slot.repr {
        Repr::Ref => {
            // SAFETY: the caller's obligations are those of `from_word`.
            match unsafe { Owned::from_word(words[0]) } {
                Some(o) => Value::Obj(o),
                None => Value::Null,
            }
        }
        Repr::Scalar(kind) => {
            let n = slot.repr.storage().words() as usize;
            if slot.nullable && words[n].bits() == 0 {
                return Value::Null;
            }
            Value::Scalar(Scalar::read_words(kind, words).expect("the words of a scalar"))
        }
    }
}

/// A second count of a value, if it has one.
pub(super) fn again<'r>(v: &Value<'r>) -> Value<'r> {
    match v {
        Value::Void => Value::Void,
        Value::Null => Value::Null,
        Value::Scalar(s) => Value::Scalar(*s),
        Value::Obj(o) => Value::Obj(o.clone()),
    }
}

/// The value whose words these are, read where it stands.
///
/// # Safety
///
/// The words are a value of `slot`, and what a reference among them refers to
/// lives and does not change for `'a`.
#[inline]
pub(super) unsafe fn item_of<'a>(words: &[Word], slot: Slot) -> Item<'a> {
    match slot.repr {
        Repr::Ref => {
            // SAFETY: the caller's obligations are those of `from_word`.
            match unsafe { Val::from_word(words[0]) } {
                Some(v) => Item::Obj(v),
                None => Item::Null,
            }
        }
        Repr::Scalar(kind) => {
            let n = slot.repr.storage().words() as usize;
            if slot.nullable && words[n].bits() == 0 {
                return Item::Null;
            }
            Item::Scalar(Scalar::read_words(kind, words).expect("the words of a scalar"))
        }
    }
}

/// An object as one that is held, without a count of its own: for a function
/// of the runtime that asks for a borrowed `Owned`.
///
/// # Safety
///
/// As [`count_of`]; and the object stays alive while the result is used.
#[inline]
pub(super) unsafe fn as_owned<'r>(v: Val<'_>) -> ManuallyDrop<Owned<'r>> {
    // SAFETY: the object is alive, and the caller vouches for its region. The
    // count that this `Owned` stands for is another's: it is never dropped.
    ManuallyDrop::new(unsafe { Owned::from_raw(v.as_ptr()) })
}

/// Another count of an object.
///
/// # Safety
///
/// The object is of the region `'r` or outlives it, and so does everything
/// that is reached through it.
#[inline]
pub(super) unsafe fn count_of<'r>(v: Val<'_>) -> Owned<'r> {
    // SAFETY: the caller's obligation, and `v` keeps the object alive.
    Owned::clone(&*unsafe { as_owned(v) })
}

/// A value read from an object, with a count of its own.
///
/// # Safety
///
/// As [`count_of`], for an object.
#[inline]
pub(super) unsafe fn value_from<'r>(i: Item<'_>) -> Value<'r> {
    match i {
        Item::Null => Value::Null,
        Item::Scalar(s) => Value::Scalar(s),
        // SAFETY: the caller's obligation is that of `count_of`.
        Item::Obj(v) => Value::Obj(unsafe { count_of(v) }),
    }
}

/// Writes `v` to the words of a value of `slot`. The words then have the
/// count of an object.
#[inline]
pub(super) fn write_value(out: &mut [Word], slot: Slot, v: Value<'_>) {
    match (v, slot.repr) {
        (Value::Obj(o), Repr::Ref) => out[0] = o.into_word(),
        (Value::Scalar(s), Repr::Scalar(kind)) => {
            debug_assert!(s.is_of(kind));
            s.write_words(out);
            if slot.nullable {
                out[slot.repr.storage().words() as usize] = Word::from_bits(1);
            }
        }
        (Value::Null, _) => {
            debug_assert!(slot.nullable);
            out.fill(Word::ZERO);
        }
        (v, _) => unreachable!("{v:?} in a register of another kind"),
    }
}

/// The word of a failure register.
pub(super) fn failure_word(f: Option<Box<Failed<'_>>>) -> Word {
    match f {
        Some(f) => Word::from_ptr(Box::into_raw(f).cast::<ObjHeader>()),
        None => Word::ZERO,
    }
}

/// The word of a reader register.
pub(super) fn reader_word<'r>(r: Box<dyn Reader<'r> + 'r>) -> Word {
    // A reader has two words, and its register one.
    Word::from_ptr(Box::into_raw(Box::new(r)).cast::<ObjHeader>())
}

/// A frame of the running chain.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    base: NonNull<Word>,
    /// Its words, to check that an access is inside.
    #[cfg(debug_assertions)]
    words: u32,
}

impl Frame {
    /// The frame at `base`, of `words` words.
    ///
    /// # Safety
    ///
    /// The frame is that long, and there while this value is used.
    #[inline]
    pub unsafe fn new(base: NonNull<Word>, words: u32) -> Frame {
        #[cfg(not(debug_assertions))]
        let _ = words;
        Frame {
            base,
            #[cfg(debug_assertions)]
            words,
        }
    }

    /// Its address.
    #[inline]
    pub fn base(self) -> NonNull<Word> {
        self.base
    }

    /// The address of `words` words from `at`.
    ///
    /// # Safety
    ///
    /// *Inside*.
    #[inline]
    unsafe fn at(self, at: u32, words: u32) -> NonNull<Word> {
        #[cfg(debug_assertions)]
        assert!(
            at.checked_add(words).is_some_and(|end| end <= self.words),
            "words {at}..+{words} of a frame of {}",
            self.words
        );
        let _ = words;
        // SAFETY: the caller's obligation.
        unsafe { self.base.add(at as usize) }
    }

    /// The word at `at`.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*, for each of these functions that reads.
    #[inline]
    pub unsafe fn get(self, at: u32) -> Word {
        // SAFETY: the word is in the frame, and it was written.
        unsafe { self.at(at, 1).read() }
    }

    /// Writes the word at `at`.
    ///
    /// # Safety
    ///
    /// *Inside*. What was there needs no release.
    #[inline]
    pub unsafe fn set(self, at: u32, w: Word) {
        // SAFETY: the word is in the frame.
        unsafe { self.at(at, 1).write(w) }
    }

    /// `n` words from `at`.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*, and nobody writes these words during `'a`.
    #[inline]
    pub unsafe fn words<'a>(self, at: u32, n: u32) -> &'a [Word] {
        // SAFETY: the words are in the frame, and they were written.
        unsafe { core::slice::from_raw_parts(self.at(at, n).as_ptr(), n as usize) }
    }

    /// `n` words from `at`, to be written.
    ///
    /// # Safety
    ///
    /// *Inside*, and nobody else reads or writes these words during `'a`. If
    /// they are read, they were written.
    #[inline]
    pub unsafe fn words_mut<'a>(self, at: u32, n: u32) -> &'a mut [Word] {
        // SAFETY: the words are in the frame, and the caller has them alone.
        unsafe { core::slice::from_raw_parts_mut(self.at(at, n).as_ptr(), n as usize) }
    }

    /// Copies `n` words within the frame. They may overlap.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*.
    #[inline]
    pub unsafe fn copy(self, from: u32, to: u32, n: u32) {
        // SAFETY: both runs of words are in the frame.
        unsafe { self.at(from, n).copy_to(self.at(to, n), n as usize) }
    }

    /// An `int`, or a scalar stored as one.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*.
    #[inline]
    pub unsafe fn int(self, at: u32) -> i64 {
        // SAFETY: the caller's obligation.
        unsafe { self.get(at) }.as_i64()
    }

    /// A `float`.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*.
    #[inline]
    pub unsafe fn float(self, at: u32) -> f64 {
        // SAFETY: the caller's obligation.
        unsafe { self.get(at) }.as_f64()
    }

    /// A cursor.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*.
    #[inline]
    pub unsafe fn cursor(self, at: u32) -> MapCursor {
        // SAFETY: the caller's obligation, for both words.
        let state = unsafe { [self.get(at).bits(), self.get(at + 1).bits()] };
        MapCursor { state }
    }

    /// Writes a cursor.
    ///
    /// # Safety
    ///
    /// *Inside*.
    #[inline]
    pub unsafe fn set_cursor(self, at: u32, c: MapCursor) {
        // SAFETY: the caller's obligation, for both words.
        unsafe {
            self.set(at, Word::from_bits(c.state[0]));
            self.set(at + 1, Word::from_bits(c.state[1]));
        }
    }

    /// A second count of the object of a register, or of none: its word.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*, for a register with a reference.
    #[inline]
    pub unsafe fn count(self, at: u32) -> Word {
        // SAFETY: the caller's obligation: the word is null, or a reference
        // to an object that is alive.
        match unsafe { Val::from_word(self.get(at)) } {
            // SAFETY: whatever a register refers to is of the region of the
            // running task, or outlives it.
            Some(v) => unsafe { count_of(v) }.into_word(),
            None => Word::ZERO,
        }
    }

    /// A `decimal`.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*.
    #[inline]
    pub unsafe fn decimal(self, at: u32) -> Decimal {
        // SAFETY: the caller's obligation, for both words.
        unsafe { Decimal::from_words(self.get(at), self.get(at + 1)) }
    }

    /// Writes a `decimal`.
    ///
    /// # Safety
    ///
    /// *Inside*.
    #[inline]
    pub unsafe fn set_decimal(self, at: u32, d: Decimal) {
        let [lo, hi] = d.to_words();
        // SAFETY: the caller's obligation, for both words.
        unsafe {
            self.set(at, lo);
            self.set(at + 1, hi);
        }
    }

    /// The object of a register whose type is not nullable.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*. The object stays alive and unchanged for `'a`.
    #[inline]
    pub unsafe fn val<'a>(self, at: u32) -> Val<'a> {
        // SAFETY: the caller's obligation: the word is a reference.
        unsafe { Val::from_word(self.get(at)) }.expect("a reference that is not null")
    }

    /// The object of an owned register whose type is not nullable, with its
    /// count. The register is empty.
    ///
    /// # Safety
    ///
    /// *Inside*, *Full* and *Once*.
    #[inline]
    pub unsafe fn take<'r>(self, at: u32) -> Owned<'r> {
        // SAFETY: the caller's obligation: the word is a reference that has
        // a count, which nobody uses after this.
        let v = unsafe { Owned::from_word(self.get(at)) }.expect("a reference that is not null");
        // SAFETY: *Inside*, by the caller.
        unsafe { self.empty(at) };
        v
    }

    /// Notes that an owned register is empty. Only a debug build writes that
    /// down: in any other, the maps say so.
    ///
    /// # Safety
    ///
    /// *Inside*.
    #[inline]
    pub unsafe fn empty(self, at: u32) {
        if cfg!(debug_assertions) {
            // SAFETY: the caller's obligation.
            unsafe { self.set(at, Word::from_bits(JUNK)) }
        }
    }

    /// The value of a register, read where it stands.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*. What it refers to stays alive and unchanged for
    /// `'a`.
    #[inline]
    pub unsafe fn item<'a>(self, p: &Place) -> Item<'a> {
        let Holds::Value { slot, .. } = p.holds else {
            unreachable!("a register of the language")
        };
        // SAFETY: the caller's obligation.
        unsafe { item_of(self.words(p.at, p.words), slot) }
    }

    /// The value of a register, as an operand that is *taken*: moved from an
    /// owned one, which is then empty, and copied from a plain one.
    ///
    /// # Safety
    ///
    /// *Inside*, *Full*, and *Once* for an owned one. It is not borrowed.
    #[inline]
    pub unsafe fn take_value<'r>(self, p: &Place) -> Value<'r> {
        let Holds::Value { slot, .. } = p.holds else {
            unreachable!("a register of the language")
        };
        // SAFETY: the caller's obligation. A register that is neither owned
        // nor borrowed holds no reference.
        let v = unsafe { value_of(self.words(p.at, p.words), slot) };
        if p.owned {
            // SAFETY: *Inside*, by the caller.
            unsafe { self.empty(p.at) };
        }
        v
    }

    /// Writes a value to a register, which holds its count from now on.
    ///
    /// # Safety
    ///
    /// *Inside*. The value is one of the register's type, and what was there
    /// needs no release.
    #[inline]
    pub unsafe fn put(self, p: &Place, v: Value<'_>) {
        let Holds::Value { slot, .. } = p.holds else {
            unreachable!("a register of the language")
        };
        // SAFETY: the caller's obligation. Nothing refers into the frame now.
        write_value(unsafe { self.words_mut(p.at, p.words) }, slot, v);
    }

    /// Writes what was read from an object to a register that borrows it.
    ///
    /// # Safety
    ///
    /// As [`Frame::put`]; the object outlives what the register is used for.
    #[inline]
    pub unsafe fn put_item(self, p: &Place, i: Item<'_>) {
        let Holds::Value { slot, .. } = p.holds else {
            unreachable!("a register of the language")
        };
        // SAFETY: the caller's obligation. Nothing refers into the frame now.
        let out = unsafe { self.words_mut(p.at, p.words) };
        match i {
            Item::Obj(v) => out[0] = v.word(),
            Item::Scalar(s) => write_value(out, slot, Value::Scalar(s)),
            Item::Null => write_value(out, slot, Value::Null),
        }
    }

    /// The failure of a register, or none.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*. The register keeps it for `'a`.
    #[inline]
    pub unsafe fn failure<'a, 'r>(self, at: u32) -> Option<&'a Failed<'r>> {
        // SAFETY: a full failure register is 0 or what `failure_word` gave,
        // and the box is the register's while it is full.
        unsafe { self.get(at).as_ptr().cast::<Failed<'r>>().as_ref() }
    }

    /// The failure of a register, or none. The register is empty.
    ///
    /// # Safety
    ///
    /// *Inside*, *Full* and *Once*.
    #[inline]
    pub unsafe fn take_failure<'r>(self, at: u32) -> Option<Box<Failed<'r>>> {
        // SAFETY: as in `failure`; by *Once* the box is made again from its
        // address one time.
        let f = unsafe { self.get(at).as_ptr().cast::<Failed<'r>>() };
        // SAFETY: *Inside*, by the caller.
        unsafe { self.empty(at) };
        // SAFETY: as above.
        (!f.is_null()).then(|| unsafe { Box::from_raw(f) })
    }

    /// The reader of a register.
    ///
    /// # Safety
    ///
    /// *Inside* and *Full*, and nobody else uses the reader during `'a`.
    #[inline]
    pub unsafe fn reader<'a, 'r>(self, at: u32) -> &'a mut (dyn Reader<'r> + 'r) {
        // SAFETY: a full reader register is what `reader_word` gave, and the
        // boxes are the register's while it is full.
        unsafe { &mut **self.get(at).as_ptr().cast::<Box<dyn Reader<'r> + 'r>>() }
    }

    /// Gives back what an owned register holds. It is empty then.
    ///
    /// # Safety
    ///
    /// *Inside*, *Full* and *Once*; the register holds what `r` says.
    #[inline]
    pub unsafe fn release(self, r: Release) {
        // SAFETY: the caller's obligation.
        let w = unsafe { self.get(r.at) };
        // SAFETY: *Inside*, by the caller.
        unsafe { self.empty(r.at) };
        match r.what {
            // SAFETY: *Full* and *Once*: the word is null or a reference
            // whose count nobody else gives back.
            Counted::Object => drop(unsafe { Owned::from_word(w) }),
            Counted::Failure => {
                let f = w.as_ptr().cast::<Failed<'_>>();
                if !f.is_null() {
                    // SAFETY: *Full* and *Once*: `failure_word` gave it.
                    drop(unsafe { Box::from_raw(f) });
                }
            }
            Counted::Reader => {
                let r = w.as_ptr().cast::<Box<dyn Reader<'_> + '_>>();
                // SAFETY: *Full* and *Once*: `reader_word` gave it.
                drop(unsafe { Box::from_raw(r) });
            }
        }
    }

    /// Whether an owned register is full. A debug build only.
    ///
    /// # Safety
    ///
    /// *Inside*, for a frame that a debug build made.
    pub unsafe fn is_full(self, at: u32) -> bool {
        // SAFETY: the word is in the frame, and `Chain::push` has written all
        // of them.
        unsafe { self.get(at) }.bits() != JUNK
    }
}

/// Runs an expression that calls the unsafe functions of [`Frame`], for the
/// instruction at which the innermost function stands.
macro_rules! op {
    ($($e:tt)*) => {
        // SAFETY: *Inside*, *Full* and *Once* (the notes of `regs`): the frame
        // is the innermost one, the offsets and places are those of the op of
        // its function that is executed, and what they are used for is what
        // the builder or the verifier has checked of that instruction. What
        // is borrowed from the frame or from an object in it is used only
        // until the op ends.
        unsafe { $($e)* }
    };
}
pub(super) use op;
