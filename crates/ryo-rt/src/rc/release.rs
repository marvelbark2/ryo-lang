//! Giving a count back, and freeing an object whose count reaches zero.

use core::any::Any;
use core::ptr::NonNull;
use std::panic::{self, AssertUnwindSafe};

use smallvec::SmallVec;

use super::owner;

use crate::desc::{Body, Release, TypeDesc};
use crate::handle::{self, HANDLE_OBJECT_SIZE};
use crate::layout::{
    BYTES_FLAG, BYTES_LEN_MASK, COUNT_FROZEN, COUNT_UNIQUE, LIST_CAP_OFFSET, ObjHeader, bytes_size,
};
use crate::region::registry;

/// Gives back one count of the object at `ptr`: the `Drop` of
/// [`crate::abi::Owned`]. A frozen count is left as it is; a count of one
/// becomes zero and the object is freed, its references released first.
///
/// # Safety
///
/// The caller gives up one count of the live object at `ptr`.
#[inline]
pub(crate) unsafe fn release_raw(ptr: NonNull<ObjHeader>) {
    // SAFETY: the caller holds a count, so the object is live.
    let h = unsafe { ptr.as_ref() };
    let c = h.count.get();
    if c == COUNT_FROZEN {
        return;
    }
    debug_assert!(c != 0, "a count given back for an object already freed");
    if c > COUNT_UNIQUE {
        h.count.set(c - 1);
        return;
    }
    h.count.set(0);
    // SAFETY: the count just reached zero: the object is dead and ours.
    unsafe { free_dead(ptr) };
}

/// Takes one count off a child: whether it reached zero (its count is then
/// zero and it is the caller's to free).
///
/// # Safety
///
/// `ptr` is a live object, and the caller gives up a count of it.
#[inline]
unsafe fn dec(ptr: NonNull<ObjHeader>) -> bool {
    // SAFETY: as stated.
    let h = unsafe { ptr.as_ref() };
    let c = h.count.get();
    if c == COUNT_FROZEN {
        return false;
    }
    debug_assert!(c != 0, "a count given back for an object already freed");
    if c > COUNT_UNIQUE {
        h.count.set(c - 1);
        false
    } else {
        h.count.set(0);
        true
    }
}

/// The descriptor of the object at `ptr`, for the life of its table.
///
/// # Safety
///
/// `ptr` is an object (live or dead but not yet freed) whose descriptor is
/// alive for `'d`.
#[inline]
pub(crate) unsafe fn desc_of<'d>(ptr: NonNull<ObjHeader>) -> &'d TypeDesc {
    // SAFETY: as stated.
    unsafe { ptr.as_ref().desc_ptr().as_ref() }
}

/// The reference at byte `offset` of the object at `ptr`.
///
/// # Safety
///
/// `offset` is an 8-aligned reference slot of the object.
#[inline]
pub(crate) unsafe fn ref_at(ptr: NonNull<ObjHeader>, offset: usize) -> *mut ObjHeader {
    // SAFETY: as stated.
    unsafe {
        ptr.as_ptr()
            .cast::<u8>()
            .add(offset)
            .cast::<*mut ObjHeader>()
            .read()
    }
}

/// The size the object at `ptr` was allocated with, computed from its
/// body; for a body that its owning module defines (a map, `json`, `html`,
/// a query, an opaque type, a string of the form that `BYTES_FLAG` marks)
/// by its descriptor's hooks, and `None` where it has none.
///
/// The body of an object never changes its size in place: a list moves to
/// a larger block to grow ([`super::UniqueMut::reserve`]), and a string's
/// length is fixed when it is made. So this is the size it was allocated
/// with.
///
/// # Panics
///
/// If the size hook of a raw body does.
///
/// # Safety
///
/// `ptr` is an object (live or dead but not yet freed) whose descriptor is
/// alive.
pub(crate) unsafe fn object_size(ptr: NonNull<ObjHeader>, desc: &TypeDesc) -> Option<usize> {
    // SAFETY: the caller's obligation.
    if let Some(size) = unsafe { fixed_size(ptr, desc) } {
        return Some(size);
    }
    // SAFETY: the header is readable.
    let form = owner::form(desc, unsafe { ptr.as_ref() }.aux())?;
    // SAFETY: the caller's obligation: an object of `desc`, whose body has
    // this form.
    Some(unsafe { owner::size(ptr, form) })
}

/// [`object_size`] of a body whose layout this crate fixes; `None` for one
/// that its owning module defines. It calls no hook.
///
/// # Safety
///
/// As [`object_size`].
#[inline]
unsafe fn fixed_size(ptr: NonNull<ObjHeader>, desc: &TypeDesc) -> Option<usize> {
    // SAFETY: the header is readable.
    let aux = unsafe { ptr.as_ref() }.aux();
    match desc.body() {
        Body::Fields(b) => Some(b.size() as usize),
        Body::Bytes if aux & BYTES_FLAG == 0 => bytes_size((aux & BYTES_LEN_MASK) as usize),
        Body::List(l) => {
            // SAFETY: a list holds its capacity at offset 16.
            let cap = unsafe {
                ptr.as_ptr()
                    .cast::<u8>()
                    .add(LIST_CAP_OFFSET)
                    .cast::<u32>()
                    .read()
            };
            l.size(cap as usize)
        }
        Body::Owner if handle::is_handle_desc(desc) => Some(HANDLE_OBJECT_SIZE),
        Body::Bytes | Body::Owner | Body::Scalar | Body::Abstract => None,
    }
}

/// [`object_size`] of a dead object whose descriptor has hooks. One that
/// panics leaves its payload in `panic`, unless one is there already, and
/// the size unknown.
///
/// Out of line, with [`hooked_child`]: every object freed runs the code
/// around their calls, and few have hooks (`benches/region.rs`,
/// `alloc_release_64`).
///
/// # Safety
///
/// As [`object_size`].
#[inline(never)]
unsafe fn hooked_size(
    obj: NonNull<ObjHeader>,
    desc: &TypeDesc,
    panic: &mut Option<Box<dyn Any + Send>>,
) -> Option<usize> {
    // SAFETY: the caller's obligation.
    match panic::catch_unwind(AssertUnwindSafe(|| unsafe { object_size(obj, desc) })) {
        Ok(size) => size,
        Err(p) => {
            panic.get_or_insert(p);
            None
        }
    }
}

/// The next reference of the dead object `obj`, whose descriptor has hooks,
/// from `next` on, which moves past it; the payload of a hook that panics.
///
/// # Safety
///
/// `obj` is an object of `desc`, dead but not yet freed.
#[inline(never)]
unsafe fn hooked_child(
    obj: NonNull<ObjHeader>,
    desc: &TypeDesc,
    next: &mut u32,
) -> Result<Option<NonNull<ObjHeader>>, Box<dyn Any + Send>> {
    // SAFETY: the header is readable.
    match owner::form(desc, unsafe { obj.as_ref() }.aux()) {
        None => Ok(None),
        // SAFETY: the caller's obligation; the body has this form.
        Some(form) => unsafe { owner::next_child(obj, form, next) },
    }
}

/// Whether a dead object of `desc` holds no reference, so that it is freed
/// without a frame. Every byte string says [`Release::Leaf`]; one whose
/// `aux` has `BYTES_FLAG` set may hold references all the same, which only
/// a descriptor with hooks can meet.
///
/// # Safety
///
/// `obj` is an object of `desc`, live or dead but not yet freed.
#[inline]
unsafe fn is_leaf(obj: NonNull<ObjHeader>, desc: &TypeDesc) -> bool {
    matches!(desc.release(), Release::Leaf)
        // SAFETY: the header is readable.
        && (desc.hooks().is_none() || owner::form(desc, unsafe { obj.as_ref() }.aux()).is_none())
}

/// One object being freed, and where its walk has come to: the index of the
/// next reference of it to release, or for a raw body its place
/// ([`owner::next_slot`]).
struct Frame {
    obj: NonNull<ObjHeader>,
    next: u32,
}

/// Frees the dead object at `root`: releases every reference it holds
/// (freeing in turn each referenced object whose count reaches zero), then
/// returns its memory to its region.
///
/// It walks with an explicit stack, deepest first, so a long chain of
/// records needs no native stack; the stack holds one frame per level of
/// nesting, not per object, and lives inline up to 16 levels. An object
/// without references of its own (a string, a list of scalars) is freed
/// without a frame, and as the root without a stack.
///
/// A panic, of a resource's `close` or of a raw body's hook, does not stop
/// the walk: it goes on when everything else is freed. The object whose own
/// hook panicked keeps its block, and the references not yet found, until
/// its region ends.
///
/// # Safety
///
/// `root`'s count has just reached zero: nothing else refers to it.
#[inline(never)]
pub(crate) unsafe fn free_dead(root: NonNull<ObjHeader>) {
    let mut panic = None;
    // SAFETY: `root` is dead and not yet freed; its descriptor lives as long
    // as it does.
    if unsafe { is_leaf(root, desc_of(root)) } {
        // SAFETY: `root` is dead and holds no references.
        unsafe { dispose(root, &mut panic) };
        return resume(panic);
    }
    let mut stack: SmallVec<[Frame; 16]> = SmallVec::new();
    stack.push(Frame { obj: root, next: 0 });
    while let Some(top) = stack.last_mut() {
        let obj = top.obj;
        // SAFETY: every object on the stack is dead and not yet freed; its
        // descriptor lives as long as any object that names it.
        let desc = unsafe { desc_of(obj) };
        let child = match desc.release() {
            Release::Fields(offsets) => {
                let mut found = None;
                while let Some(&off) = offsets.get(top.next as usize) {
                    top.next += 1;
                    // SAFETY: `off` is a reference slot of the object.
                    if let Some(c) = NonNull::new(unsafe { ref_at(obj, off as usize) }) {
                        found = Some(c);
                        break;
                    }
                }
                found
            }
            Release::Elements => {
                let Body::List(l) = desc.body() else {
                    unreachable!("a descriptor released by elements is a list")
                };
                // SAFETY: the header is readable.
                let len = unsafe { obj.as_ref() }.aux();
                let mut found = None;
                while top.next < len {
                    let i = top.next as usize;
                    top.next += 1;
                    // SAFETY: element `i` < length is a reference slot.
                    if let Some(c) = NonNull::new(unsafe { ref_at(obj, l.elem_offset(i)) }) {
                        found = Some(c);
                        break;
                    }
                }
                found
            }
            Release::Leaf | Release::Owner if desc.hooks().is_some() => {
                // SAFETY: the object is dead and not yet freed.
                match unsafe { hooked_child(obj, desc, &mut top.next) } {
                    Ok(found) => found,
                    Err(p) => {
                        panic.get_or_insert(p);
                        stack.pop();
                        continue;
                    }
                }
            }
            Release::Leaf | Release::Owner | Release::Scalar | Release::Abstract => None,
        };
        match child {
            Some(c) => {
                // SAFETY: the dead object held a count of `c`, which is
                // given back here, once (the frame's index moved past it).
                if unsafe { dec(c) } {
                    // SAFETY: `c` is dead now, and not yet freed.
                    if unsafe { is_leaf(c, desc_of(c)) } {
                        // SAFETY: `c` is dead and holds no references.
                        unsafe { dispose(c, &mut panic) };
                    } else {
                        stack.push(Frame { obj: c, next: 0 });
                    }
                }
            }
            None => {
                stack.pop();
                // SAFETY: every reference of `obj` has been released.
                unsafe { dispose(obj, &mut panic) };
            }
        }
    }
    resume(panic);
}

/// Goes on with the first panic of a release, unless the thread is already
/// unwinding from another.
#[inline]
pub(super) fn resume(panic: Option<Box<dyn Any + Send>>) {
    if let Some(p) = panic
        && !std::thread::panicking()
    {
        std::panic::resume_unwind(p);
    }
}

/// Returns the memory of the dead object `obj`, whose references have been
/// released, to its region, and closes it if it is a handle object. An
/// object of no region of this thread (another host's) keeps its memory,
/// which its host reclaims; an object whose size is not known here (an
/// owner body other than a handle, without hooks) keeps its memory and its
/// references until its region ends, and so does one whose size hook
/// panics.
///
/// # Safety
///
/// `obj` is dead, its references released, and nothing refers to it.
// Inlined at each of its three calls: it is what freeing any object comes to.
#[inline(always)]
unsafe fn dispose(obj: NonNull<ObjHeader>, panic: &mut Option<Box<dyn Any + Send>>) {
    let Some(region) = registry::lookup(obj.addr().get()) else {
        return;
    };
    // SAFETY: a region is in the map only while it is alive.
    let region = unsafe { region.as_ref() };
    // SAFETY: the object is not freed yet.
    let desc = unsafe { desc_of(obj) };
    let resource = if handle::is_handle_desc(desc) {
        handle::take_released(region, obj)
    } else {
        None
    };
    // SAFETY: as above.
    let size = match unsafe { fixed_size(obj, desc) } {
        None if desc.hooks().is_some() => {
            // SAFETY: as above.
            unsafe { hooked_size(obj, desc, panic) }
        }
        size => size,
    };
    if let Some(size) = size {
        // SAFETY: the object is a block of this region allocated for `size`
        // bytes (its body never changes size), and nothing uses it.
        unsafe { region.free_block(obj.cast(), size) };
    }
    if let Some(res) = resource
        && let Some(p) = handle::close_caught(res)
    {
        panic.get_or_insert(p);
    }
}

/// Returns to its region the block of an object whose contents have moved
/// to another block (with their counts): nothing is released.
///
/// # Safety
///
/// `obj` has count one, held by the caller, which gives it up; its
/// references have been moved elsewhere, and nothing refers to it.
pub(crate) unsafe fn free_moved(obj: NonNull<ObjHeader>) {
    // SAFETY: the caller holds the only count.
    unsafe { obj.as_ref() }.count.set(0);
    let Some(region) = registry::lookup(obj.addr().get()) else {
        return;
    };
    // SAFETY: as in `dispose`.
    let region = unsafe { region.as_ref() };
    // SAFETY: as in `dispose`.
    let desc = unsafe { desc_of(obj) };
    // SAFETY: as in `dispose`.
    if let Some(size) = unsafe { object_size(obj, desc) } {
        // SAFETY: as in `dispose`.
        unsafe { region.free_block(obj.cast(), size) };
    }
}
