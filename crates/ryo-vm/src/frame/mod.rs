//! The memory of frames: [`Chain`].
//!
//! A frame is the state of one call, word for word as
//! [`FrameLayout`](ryo_ir::lir::frame::FrameLayout) lays it out: the address
//! of the caller's frame, the function and its site, the results, the
//! registers. A *chain* is the frames between one entry into Ryo code and
//! what runs now. The interpreter and the native tier make frames of the
//! same form in the same chain, so either can call the other.
//!
//! # Segments
//!
//! A chain owns its memory in segments, which it takes and gives back last
//! in, first out. The first has [`FIRST_WORDS`] words, each further one twice
//! as many as the one before it, and a frame that fits none gets a segment of
//! its own size. A frame never moves: the word 0 of the next one is its
//! address, and the values of a waiting native can be borrowed from it.
//!
//! Segments that have no frame any more are kept, so that a loop that calls
//! across the end of a segment does not allocate each time. When the chain
//! waits, [`Chain::give_back`] returns them; a chain that waits holds what
//! its frames need and the rest of its last segment ([`Chain::bytes`]). That
//! is all the compaction there is (interim, until idle connections are
//! measured).
//!
//! The first segment of a chain that ends stays on its thread for the next
//! one. A native that calls a function value for each element of a list
//! begins a chain each time, and takes no memory for it.
//!
//! # Depth
//!
//! The depth of calls (§1.4, §9.3(2)) is that of a task, of all its chains
//! together, and stands in the [`Meter`] that the runtime lends. A chain adds
//! one for each frame and takes it off when the frame goes. What is left when
//! the chain is dropped, it takes off at once: however frames go, the count
//! is right afterwards.
//!
//! # What a chain does not do
//!
//! It does not look into frames. Which registers of one are full, only the
//! code that runs it knows, by the maps of its function; so whoever owns a
//! chain releases them before a frame goes. A chain that is dropped with
//! frames gives back memory and depth and no more. That is what has to
//! happen when a panic unwinds through the code, since then nobody knows
//! which registers are full: the region has their counts.
//!
//! ## Alternatives rejected
//!
//! - **Frames on the stack of the thread**: a waiting task would need a stack
//!   of its own, and 2,000 calls would need a stack for the largest frames.
//! - **One block that grows**: growing moves the frames, and their addresses
//!   are in other frames.
//! - **A block for each frame**: each call would allocate.
//! - **Frames as objects of the region**: the region has only counted objects
//!   with a header, and it frees them by their count (interim).

use core::alloc::Layout;
use core::cell::Cell;
use core::fmt;
use core::ptr::NonNull;
use std::alloc;
use std::rc::Rc;

use ryo_rt::layout::Word;

use crate::interp::Runtime;

/// The words of the first segment of a chain: 1 KiB.
pub const FIRST_WORDS: usize = 128;

/// The most frames that all chains of a task have together (§1.4). The call
/// that would make one more fails with `stack_overflow`.
pub const MAX_DEPTH: u64 = 2_000;

/// What a debug build fills empty registers with. It is neither null nor the
/// address of anything.
pub(crate) const JUNK: u64 = 0x5EAD_BEEF_DEAD_BEE5;

/// The two words that running code keeps up to date and its task reads. The
/// task owns them, they stay where they are while it lives, and only its
/// worker writes them. Compiled code reads and writes them by their address,
/// so their order is fixed.
#[derive(Debug, Default)]
#[repr(C)]
pub struct Meter {
    /// The steps until the next slow `signal_check`: a
    /// [`Budget`](ryo_ir::lir::budget::Budget).
    pub budget: Cell<u64>,
    /// The number of frames of all chains of the task.
    pub depth: Cell<u64>,
}

impl Meter {
    /// A meter with this budget, and no frames.
    pub fn new(budget: ryo_ir::lir::budget::Budget) -> Meter {
        Meter {
            budget: Cell::new(budget.0),
            depth: Cell::new(0),
        }
    }
}

/// The task has [`MAX_DEPTH`] frames: no other was made.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TooDeep;

/// A block of words for frames, filled from its start.
struct Segment {
    base: NonNull<Word>,
    len: usize,
    used: usize,
}

impl Segment {
    fn layout(len: usize) -> Layout {
        Layout::array::<Word>(len).expect("a segment smaller than the address space")
    }

    /// An empty segment of `len` words, at least one.
    fn new(len: usize) -> Segment {
        let layout = Segment::layout(len.max(1));
        // SAFETY: the layout is not of size 0, by the line above.
        let base = unsafe { alloc::alloc(layout) };
        let Some(base) = NonNull::new(base.cast::<Word>()) else {
            alloc::handle_alloc_error(layout)
        };
        Segment {
            base,
            len: len.max(1),
            used: 0,
        }
    }
}

impl Drop for Segment {
    fn drop(&mut self) {
        if self.len == 0 {
            // The mark that `Chain::drop` leaves in the place of a segment.
            return;
        }
        // SAFETY: `new` allocated the block with this layout, and it is freed
        // once, here. No frame is in it: the chain that owns it goes, or has
        // found it empty.
        unsafe { alloc::dealloc(self.base.as_ptr().cast(), Segment::layout(self.len)) }
    }
}

thread_local! {
    /// The first segment of the last chain that ended on this thread.
    static SPARE: Cell<Option<Segment>> = const { Cell::new(None) };
}

/// The frames from one entry into Ryo code, and their memory (the notes of
/// this module).
pub struct Chain<'r> {
    /// The segment with the innermost frame.
    top: Segment,
    /// Those below it, the first at the bottom.
    below: Vec<Segment>,
    /// Those above it, without frames, the next one last.
    empty: Vec<Segment>,
    /// The size of the next segment to be made.
    next: usize,
    frames: u64,
    /// The meter of `runtime`.
    meter: NonNull<Meter>,
    runtime: Rc<dyn Runtime<'r> + 'r>,
}

impl<'r> Chain<'r> {
    /// A chain without frames, for a task that `runtime` stands for.
    pub fn new(runtime: Rc<dyn Runtime<'r> + 'r>) -> Chain<'r> {
        let top = SPARE.take().unwrap_or_else(|| Segment::new(FIRST_WORDS));
        debug_assert!(top.used == 0 && top.len == FIRST_WORDS);
        Chain {
            top,
            below: Vec::new(),
            empty: Vec::new(),
            next: 2 * FIRST_WORDS,
            frames: 0,
            meter: NonNull::from(runtime.meter()),
            runtime,
        }
    }

    /// The runtime of the task.
    #[inline]
    pub fn runtime(&self) -> &Rc<dyn Runtime<'r> + 'r> {
        &self.runtime
    }

    /// The meter of the task.
    #[inline]
    pub fn meter(&self) -> &Meter {
        // SAFETY: `Runtime::meter` gave this reference from a shared borrow of
        // the runtime. That borrow may last as long as nobody has the runtime
        // exclusively: `self.runtime` holds a count of it, which nobody takes
        // it out of (no method here does), and while the count is held no
        // other holder can (`Rc::get_mut` refuses).
        unsafe { self.meter.as_ref() }
    }

    /// The number of frames.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The bytes of all segments.
    pub fn bytes(&self) -> usize {
        let held = self.below.iter().chain(&self.empty).map(|s| s.len);
        size_of::<Word>() * (self.top.len + held.sum::<usize>())
    }

    /// Memory for a frame of `words` words, at least one, and one more on the
    /// depth of the task. The words hold no values; a debug build fills them
    /// with junk.
    #[inline]
    pub fn push(&mut self, words: u32) -> Result<NonNull<Word>, TooDeep> {
        let depth = &self.meter().depth;
        if depth.get() >= MAX_DEPTH {
            return Err(TooDeep);
        }
        depth.set(depth.get() + 1);
        self.frames += 1;
        let words = words as usize;
        if words > self.top.len - self.top.used {
            self.grow(words);
        }
        // SAFETY: `used` ≤ `len`, so the address is in the segment or at its
        // end.
        let frame = unsafe { self.top.base.add(self.top.used) };
        self.top.used += words;
        if cfg!(debug_assertions) {
            for i in 0..words {
                // SAFETY: the `words` words from `frame` are in the segment,
                // and no frame has them.
                unsafe { frame.add(i).write(Word::from_bits(JUNK)) };
            }
        }
        Ok(frame)
    }

    /// Makes a segment with room for `words` words the top one.
    #[cold]
    fn grow(&mut self, words: usize) {
        let found = self.empty.iter().rposition(|s| s.len >= words);
        let segment = match found {
            Some(i) => self.empty.remove(i),
            None if words > self.next => Segment::new(words),
            None => {
                let len = self.next;
                self.next *= 2;
                Segment::new(len)
            }
        };
        let full = core::mem::replace(&mut self.top, segment);
        self.below.push(full);
    }

    /// Takes the innermost frame away, and one off the depth of the task. Its
    /// memory stays as it is until the next frame is made or the chain waits.
    ///
    /// # Safety
    ///
    /// `frame` is what the last [`Chain::push`] gave whose frame is still
    /// there.
    #[inline]
    pub unsafe fn pop(&mut self, frame: NonNull<Word>) {
        let depth = &self.meter().depth;
        depth.set(depth.get() - 1);
        self.frames -= 1;
        // SAFETY: the innermost frame is in the top segment: `push` makes
        // the segment it uses the top one, and the lines below keep it so.
        self.top.used = unsafe { frame.offset_from_unsigned(self.top.base) };
        if self.top.used == 0
            && let Some(below) = self.below.pop()
        {
            let empty = core::mem::replace(&mut self.top, below);
            self.empty.push(empty);
        }
    }

    /// Gives back every segment without a frame, but for the first.
    pub fn give_back(&mut self) {
        self.empty = Vec::new();
        self.next = 2 * FIRST_WORDS;
        for s in self.below.iter().chain([&self.top]) {
            if s.len == self.next {
                self.next *= 2;
            }
        }
    }
}

impl Drop for Chain<'_> {
    /// Gives back the memory, and takes what frames are left off the depth.
    fn drop(&mut self) {
        let depth = &self.meter().depth;
        depth.set(depth.get() - self.frames);
        self.top.used = 0;
        let first = match self.below.first_mut() {
            Some(first) => first,
            None => &mut self.top,
        };
        // The segment that is left here in its place is freed with the rest.
        let gone = Segment {
            base: NonNull::dangling(),
            len: 0,
            used: 0,
        };
        let mut first = core::mem::replace(first, gone);
        first.used = 0;
        // A thread that ends has no place for it.
        let _ = SPARE.try_with(|s| s.set(Some(first)));
    }
}

impl fmt::Debug for Chain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chain")
            .field("frames", &self.frames)
            .field("bytes", &self.bytes())
            .finish_non_exhaustive()
    }
}
