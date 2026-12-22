//! Copies: the shallow copy an updating method makes of a shared value, and
//! the deep copy that moves a value to another region or freezes it.

use core::ptr::{self, NonNull};
use std::panic::{AssertUnwindSafe, catch_unwind};

use rustc_hash::FxHashMap;

use super::release::{desc_of, ref_at, resume};
use super::{CopyError, owner};
use crate::abi::{NativeCx, Owned, Val};
use crate::desc::{Body, DescTable, Release, TypeDesc};
use crate::handle;
use crate::layout::{
    BYTES_FLAG, BYTES_LEN_MASK, COUNT_UNIQUE, HEADER_SIZE, LIST_CAP_OFFSET, LIST_ELEMS_OFFSET,
    ListLayout, ObjHeader, bytes_size,
};
use crate::region::{FrozenHeap, Region, RegionHost, registry};

/// The capacity of a list.
///
/// # Safety
///
/// `obj` is a list.
#[inline]
pub(crate) unsafe fn list_cap(obj: NonNull<ObjHeader>) -> usize {
    // SAFETY: a list holds its `u32` capacity at offset 16.
    unsafe {
        obj.as_ptr()
            .cast::<u8>()
            .add(LIST_CAP_OFFSET)
            .cast::<u32>()
            .read() as usize
    }
}

/// Writes the capacity of a list.
///
/// # Safety
///
/// `obj` is a list being built, `cap` its capacity.
#[inline]
pub(crate) unsafe fn set_list_cap(obj: NonNull<ObjHeader>, cap: usize) {
    // SAFETY: as stated.
    unsafe {
        obj.as_ptr()
            .cast::<u8>()
            .add(LIST_CAP_OFFSET)
            .cast::<u32>()
            .write(cap as u32)
    }
}

/// Copies the first `len` elements of list `src` (capacity `src_cap`) into
/// list `dst` (capacity `dst_cap` ≥ `len`), with their bits: the bytes only,
/// no count is taken.
///
/// # Safety
///
/// Both are lists of layout `l` with the capacities given, `dst` zeroed
/// after its first `len` elements and not overlapping `src`.
pub(crate) unsafe fn copy_list_contents(
    src: NonNull<ObjHeader>,
    dst: NonNull<ObjHeader>,
    l: &ListLayout,
    len: usize,
    src_cap: usize,
    dst_cap: usize,
) {
    debug_assert!(len <= src_cap && len <= dst_cap);
    let s = src.as_ptr().cast::<u8>();
    let d = dst.as_ptr().cast::<u8>();
    // SAFETY: both lists hold at least `len` elements' bytes from offset 24.
    unsafe {
        ptr::copy_nonoverlapping(
            s.add(LIST_ELEMS_OFFSET),
            d.add(LIST_ELEMS_OFFSET),
            len * l.elem_size(),
        );
    }
    if l.has_bitmap() {
        for w in 0..len.div_ceil(64) {
            let keep = if (w + 1) * 64 <= len {
                u64::MAX
            } else {
                (1u64 << (len % 64)) - 1
            };
            // SAFETY: word `w` < ⌈len ÷ 64⌉ of each bitmap lies inside its
            // list (each has room for at least `len` bits).
            unsafe {
                let bits = s.add(l.bitmap_offset(src_cap) + 8 * w).cast::<u64>().read();
                d.add(l.bitmap_offset(dst_cap) + 8 * w)
                    .cast::<u64>()
                    .write(bits & keep);
            }
        }
    }
}

/// Retains every reference that the object `obj` holds. Not for a body with
/// hooks, whose slots [`copy_object`] handles itself.
///
/// # Safety
///
/// `obj` is a well-formed object whose references are live objects.
unsafe fn retain_refs(obj: NonNull<ObjHeader>, desc: &TypeDesc) {
    match desc.release() {
        Release::Fields(offsets) => {
            for &off in offsets.iter() {
                // SAFETY: `off` is a reference slot; a non-null one is live.
                if let Some(c) = NonNull::new(unsafe { ref_at(obj, off as usize) }) {
                    // SAFETY: as above.
                    unsafe { c.as_ref() }.retain();
                }
            }
        }
        Release::Elements => {
            let Body::List(l) = desc.body() else {
                unreachable!("a descriptor released by elements is a list")
            };
            // SAFETY: the header is readable.
            let len = unsafe { obj.as_ref() }.aux() as usize;
            for i in 0..len {
                // SAFETY: element `i` < length is a reference slot.
                if let Some(c) = NonNull::new(unsafe { ref_at(obj, l.elem_offset(i)) }) {
                    // SAFETY: as above.
                    unsafe { c.as_ref() }.retain();
                }
            }
        }
        Release::Leaf | Release::Owner | Release::Scalar | Release::Abstract => {}
    }
}

/// Why an object of `desc`, whose body has no form its owner gave
/// ([`owner::form`]), cannot be copied by this module, if it cannot.
fn uncopyable(desc: &TypeDesc, aux: u32) -> Option<CopyError> {
    match desc.body() {
        Body::Fields(_) | Body::List(_) => None,
        Body::Bytes if aux & BYTES_FLAG == 0 => None,
        Body::Owner if handle::is_handle_desc(desc) => Some(CopyError::Handle(desc.name().into())),
        Body::Bytes | Body::Owner | Body::Scalar | Body::Abstract => {
            Some(CopyError::Owner(desc.name().into()))
        }
    }
}

/// A new object holding the bytes of `src`, made by `alloc`: the same
/// descriptor and `aux`, the body copied (a list with room for `extra`
/// more elements, at least doubling when there is any), and every
/// reference either retained (`retain`) or set to null for the caller to
/// fill. The new object's count is what `alloc` gave it.
///
/// The hooks of a raw body are asked before `alloc` is called, so one that
/// panics leaves nothing behind.
///
/// # Safety
///
/// `src` is a live, well-formed object; `alloc(desc, size)` returns a
/// fresh object of `size` bytes, zeroed after its header written for
/// `desc`, whose descriptor stays alive as long as `src`'s.
unsafe fn copy_object(
    src: NonNull<ObjHeader>,
    extra: usize,
    retain: bool,
    alloc: &mut dyn FnMut(&TypeDesc, usize) -> NonNull<ObjHeader>,
) -> Result<NonNull<ObjHeader>, CopyError> {
    // SAFETY: `src` is live.
    let desc = unsafe { desc_of(src) };
    // SAFETY: as above.
    let aux = unsafe { src.as_ref() }.aux();
    if let Some(form) = owner::form(desc, aux) {
        // SAFETY: `src` is live, and its body has this form.
        let (size, slots) = unsafe { (owner::size(src, form), owner::slots(src, form)) };
        let dst = alloc(desc, size);
        // SAFETY: `dst` is the fresh object of `size` bytes just made, and
        // `slots` are the reference slots of `src`.
        unsafe { fill_hooked(src, dst, size, &slots, retain) };
        return Ok(dst);
    }
    if let Some(e) = uncopyable(desc, aux) {
        return Err(e);
    }
    let s = src.as_ptr().cast::<u8>();
    let dst = match desc.body() {
        Body::Fields(b) => {
            let size = b.size() as usize;
            let dst = alloc(desc, size);
            // SAFETY: both objects have `size` bytes and do not overlap.
            unsafe {
                ptr::copy_nonoverlapping(
                    s.add(HEADER_SIZE),
                    dst.as_ptr().cast::<u8>().add(HEADER_SIZE),
                    size - HEADER_SIZE,
                )
            };
            dst
        }
        Body::Bytes => {
            let len = (aux & BYTES_LEN_MASK) as usize;
            let size = bytes_size(len).expect("a live string has a valid length");
            let dst = alloc(desc, size);
            // SAFETY: both hold `len` bytes from offset 16.
            unsafe {
                ptr::copy_nonoverlapping(
                    s.add(HEADER_SIZE),
                    dst.as_ptr().cast::<u8>().add(HEADER_SIZE),
                    len,
                )
            };
            dst
        }
        Body::List(l) => {
            let len = aux as usize;
            // SAFETY: `src` is a list.
            let src_cap = unsafe { list_cap(src) };
            let cap = if extra == 0 {
                len
            } else {
                (len + extra).max(len * 2).max(super::MIN_LIST_CAP)
            };
            let size = l.size(cap).ok_or(CopyError::TooLong)?;
            let dst = alloc(desc, size);
            // SAFETY: `dst` is a fresh list of capacity `cap` ≥ `len`.
            unsafe {
                set_list_cap(dst, cap);
                copy_list_contents(src, dst, l, len, src_cap, cap);
            }
            dst
        }
        Body::Owner | Body::Scalar | Body::Abstract => unreachable!("checked above"),
    };
    // SAFETY: `dst` is the fresh object just made.
    unsafe { dst.as_ref() }.aux.set(aux);
    if retain {
        // SAFETY: `dst` holds `src`'s references, which are live.
        unsafe { retain_refs(dst, desc) };
    } else {
        // SAFETY: as above; the references are cleared, not followed.
        unsafe { clear_refs(dst, desc) };
    }
    Ok(dst)
}

/// The rest of [`copy_object`] for a body with hooks. Out of line, as the
/// hooks are asked: few objects have such a body, and every copy runs the
/// code around the call.
///
/// # Safety
///
/// Both are objects of `size` bytes of one descriptor that do not overlap,
/// `src` live and well formed, `dst` fresh; `slots` are the offsets of the
/// reference slots of `src`.
#[inline(never)]
unsafe fn fill_hooked(
    src: NonNull<ObjHeader>,
    dst: NonNull<ObjHeader>,
    size: usize,
    slots: &[usize],
    retain: bool,
) {
    // SAFETY: both objects have `size` bytes and do not overlap.
    unsafe {
        ptr::copy_nonoverlapping(
            src.as_ptr().cast::<u8>().add(HEADER_SIZE),
            dst.as_ptr().cast::<u8>().add(HEADER_SIZE),
            size - HEADER_SIZE,
        )
    };
    // SAFETY: both objects are readable, and nothing else uses `dst`.
    unsafe { dst.as_ref().aux.set(src.as_ref().aux()) };
    for &off in slots {
        if retain {
            // SAFETY: `off` is a reference slot of `src`, and so of the copy
            // of its bytes; a non-null one is a live object.
            if let Some(c) = NonNull::new(unsafe { ref_at(dst, off) }) {
                // SAFETY: as above.
                unsafe { c.as_ref() }.retain();
            }
        } else {
            // SAFETY: as above; the reference is cleared, not followed.
            unsafe {
                dst.as_ptr()
                    .cast::<u8>()
                    .add(off)
                    .cast::<*mut ObjHeader>()
                    .write(ptr::null_mut())
            };
        }
    }
}

/// Sets every reference slot of `obj` to null. As [`retain_refs`], not for a
/// body with hooks.
///
/// # Safety
///
/// `obj` is an object being built.
unsafe fn clear_refs(obj: NonNull<ObjHeader>, desc: &TypeDesc) {
    let p = obj.as_ptr().cast::<u8>();
    match desc.release() {
        Release::Fields(offsets) => {
            for &off in offsets.iter() {
                // SAFETY: `off` is a reference slot of the object.
                unsafe {
                    p.add(off as usize)
                        .cast::<*mut ObjHeader>()
                        .write(ptr::null_mut())
                };
            }
        }
        Release::Elements => {
            let Body::List(l) = desc.body() else {
                unreachable!("a descriptor released by elements is a list")
            };
            // SAFETY: the header is readable.
            let len = unsafe { obj.as_ref() }.aux() as usize;
            // SAFETY: the first `len` elements are reference slots.
            unsafe { ptr::write_bytes(p.add(LIST_ELEMS_OFFSET), 0, len * l.elem_size()) };
        }
        Release::Leaf | Release::Owner | Release::Scalar | Release::Abstract => {}
    }
}

/// A shallow copy of `src` in `cx`'s region, holding a count of each of its
/// references; a list gets room for `extra` more elements. The copy's count
/// is one. This is what an updating method changes when its receiver is
/// shared ([`super::make_unique`]).
pub(crate) fn shallow_copy<'r>(
    cx: &mut NativeCx<'_, 'r>,
    src: Val<'_>,
    extra: usize,
) -> Result<NonNull<ObjHeader>, CopyError> {
    let descs = cx.descs();
    if !descs.contains(src.desc()) {
        return Err(CopyError::ForeignTable);
    }
    let mut alloc = |desc: &TypeDesc, size: usize| {
        // The descriptor is `src`'s, which belongs to `descs` (checked).
        cx.alloc(&descs[desc.id()], size)
    };
    // SAFETY: `src` is live and well formed; `NativeCx::alloc` returns a
    // fresh, zeroed object with its header written, whose descriptor (of
    // `descs`) lives for 'r.
    unsafe { copy_object(src.as_ptr(), extra, true, &mut alloc) }
}

/// [`next_slot`] of an object whose descriptor has hooks, out of line as
/// [`fill_hooked`] is.
///
/// # Safety
///
/// `obj` is a live, well-formed object of `desc`.
#[inline(never)]
unsafe fn hooked_slot(obj: NonNull<ObjHeader>, desc: &TypeDesc, at: &mut u32) -> Option<usize> {
    // SAFETY: the header is readable.
    let form = owner::form(desc, unsafe { obj.as_ref() }.aux())?;
    // SAFETY: the object is live and its body has this form.
    unsafe { owner::next_slot(obj, form, at) }
}

/// What a deep copy does with an object it meets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Keep {
    /// Copy it.
    Copy,
    /// Keep it as it is, with a count of its own, without looking inside:
    /// everything it refers to outlives the copy too. This is the case of
    /// an object of a frozen heap, which refers only to objects of its heap
    /// ([`FrozenHeap::freeze`] copies everything else in).
    Whole,
    /// Keep it as it is only if everything it refers to is kept in turn:
    /// it lives where the copy goes (the target region), but the objects it
    /// refers to may not. An object of a region can hold references to
    /// memory that dies sooner: it may have been changed in place through
    /// the context of a shorter-lived region (an `Owned` is covariant, so a
    /// `Unique<'r>` may hold an object of a longer-lived region), or built
    /// by a host that borrowed its region for a shorter lifetime than the
    /// region's. Lifetimes keep both safe; only a copy that hands out a
    /// longer lifetime than its source had must look.
    IfClosed,
}

/// Where a deep copy goes.
pub(crate) trait Target {
    /// The table every copied object's descriptor must belong to.
    fn descs(&self) -> &DescTable;
    /// A fresh object of `size` bytes, zeroed after its header written for
    /// `desc`, with the count the target gives its objects.
    fn alloc(&mut self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader>;
    /// What the copy does with `v` ([`Keep`]).
    fn keep(&self, v: Val<'_>) -> Keep;
}

/// The offset of the next reference slot of the object `obj`, moving `at`
/// past it: from `0` on, every slot in one order, the same each time.
/// `None` past the last.
///
/// # Safety
///
/// `obj` is a live, well-formed object, whose descriptor is alive.
#[inline]
unsafe fn next_slot(obj: NonNull<ObjHeader>, at: &mut u32) -> Option<usize> {
    // SAFETY: as stated.
    let desc = unsafe { desc_of(obj) };
    // SAFETY: as stated.
    let aux = unsafe { obj.as_ref() }.aux();
    match desc.release() {
        Release::Fields(offsets) => {
            let off = *offsets.get(*at as usize)?;
            *at += 1;
            Some(off as usize)
        }
        Release::Elements => {
            let Body::List(l) = desc.body() else {
                unreachable!("a descriptor released by elements is a list")
            };
            let i = *at;
            (i < aux).then(|| {
                *at += 1;
                l.elem_offset(i as usize)
            })
        }
        Release::Leaf | Release::Owner if desc.hooks().is_some() => {
            // SAFETY: the object is live.
            unsafe { hooked_slot(obj, desc, at) }
        }
        Release::Leaf | Release::Owner | Release::Scalar | Release::Abstract => None,
    }
}

/// How a deep copy goes on with one object.
enum Plan {
    /// Keep it as it is, with a count, and do not look inside.
    Keep,
    /// Look inside: keep it if every reference in it is kept, else copy it.
    Look,
    /// Copy it.
    Copy,
}

/// The plan for the live object `obj`. An object the target keeps if it is
/// closed is looked into only if this module knows every reference it
/// holds and its descriptor belongs to the target's table (which then
/// outlives the copy); otherwise it is copied, which fails for a body whose
/// owning module gave its descriptor no hooks (a map, a string of the form
/// `BYTES_FLAG` marks), for a handle not in the target region, and for a
/// descriptor of another table, as copying it always did.
fn plan(obj: NonNull<ObjHeader>, target: &dyn Target) -> Plan {
    // SAFETY: `obj` is live.
    let v = unsafe { Val::from_raw(obj) };
    match target.keep(v) {
        Keep::Whole => Plan::Keep,
        Keep::Copy => Plan::Copy,
        Keep::IfClosed => {
            let desc = v.desc();
            let aux = v.header().aux();
            if !target.descs().contains(desc) {
                return Plan::Copy;
            }
            match desc.body() {
                Body::Fields(_) | Body::List(_) => match desc.release() {
                    Release::Leaf => Plan::Keep,
                    _ => Plan::Look,
                },
                Body::Bytes if aux & BYTES_FLAG == 0 => Plan::Keep,
                // A handle object's body is this crate's: an id, no
                // references.
                Body::Owner if handle::is_handle_desc(desc) => Plan::Keep,
                Body::Bytes | Body::Owner if owner::form(desc, aux).is_some() => Plan::Look,
                Body::Bytes | Body::Owner | Body::Scalar | Body::Abstract => Plan::Copy,
            }
        }
    }
}

/// One object of a deep copy: its source, its copy once one is needed,
/// where its walk has come to ([`next_slot`]), and the slot visited last.
///
/// An object the target copies has its copy from the start. One it keeps
/// if closed has none until a reference in it turns out not to be kept;
/// then its copy is made, holding a count of each reference visited so far
/// (all kept as they are), and the rest are filled in as they are visited.
/// An object that ends with no copy is kept as it is.
struct Frame {
    src: NonNull<ObjHeader>,
    dst: Option<NonNull<ObjHeader>>,
    next: u32,
    /// The offset of the slot before `next`: the one whose child is placed
    /// next.
    slot: usize,
}

impl Frame {
    fn new(src: NonNull<ObjHeader>, dst: Option<NonNull<ObjHeader>>) -> Frame {
        Frame {
            src,
            dst,
            next: 0,
            slot: 0,
        }
    }
}

/// The frames of a deep copy that has not ended. Dropped with frames left,
/// on an error or while a raw body's hook unwinds, it releases what was
/// built. A hook that panics in one of these releases does not keep the
/// others from their turn; the first such panic goes on after the last.
struct Building(Vec<Frame>);

impl Drop for Building {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            give_back(&mut self.0);
        }
    }
}

#[cold]
fn give_back(frames: &mut Vec<Frame>) {
    let mut panic = None;
    for d in frames.drain(..).filter_map(|f| f.dst) {
        // SAFETY: a copy on the stack is not yet held by its parent: it
        // carries the one count this call made, and its slots not yet
        // visited are null, so releasing it releases exactly what was built
        // into it.
        let copy = unsafe { Owned::from_raw(d) };
        if let Err(p) = catch_unwind(AssertUnwindSafe(|| drop(copy))) {
            panic.get_or_insert(p);
        }
    }
    resume(panic);
}

/// Where a visited object went: kept as it is, or to a new copy whose
/// count is the caller's.
#[derive(Clone, Copy)]
enum Placed {
    Same(NonNull<ObjHeader>),
    New(NonNull<ObjHeader>),
}

/// A deep copy of `v` made by `target`: every object that `target` keeps
/// ([`Target::keep`]) stays as it is, with a count; every other object is
/// copied, and so is every object on a path to one, so that nothing the
/// result reaches lives shorter than the target. An object reached twice
/// is visited once, so the copy has the same sharing as the source and the
/// work is linear in the number of distinct objects visited (those the
/// target keeps whole are not looked into). Lists are copied with their
/// capacity cut to their length. The walk uses an explicit stack, one
/// frame per level of nesting.
///
/// The result carries one count (or is frozen). On an error, what was
/// copied is released (in a frozen heap it stays, unreachable).
pub(crate) fn deep_copy(
    v: Val<'_>,
    target: &mut dyn Target,
) -> Result<NonNull<ObjHeader>, CopyError> {
    let root = v.as_ptr();
    let dst = match plan(root, target) {
        Plan::Keep => {
            v.header().retain();
            return Ok(root);
        }
        Plan::Look => None,
        Plan::Copy => Some(copy_bare(root, target)?),
    };
    let mut stack = Building(vec![Frame::new(root, dst)]);
    let mut memo: FxHashMap<usize, NonNull<ObjHeader>> = FxHashMap::default();
    match walk(&mut stack.0, target, &mut memo)? {
        Placed::Same(p) => {
            // SAFETY: `p` is the root, live.
            unsafe { p.as_ref() }.retain();
            Ok(p)
        }
        Placed::New(p) => Ok(p),
    }
}

/// The loop of [`deep_copy`]: visits the reference slots of the object on
/// top of the stack, then places it in its parent, until the root is
/// placed. On an error the frames left on the stack are the caller's to
/// release.
fn walk(
    stack: &mut Vec<Frame>,
    target: &mut dyn Target,
    memo: &mut FxHashMap<usize, NonNull<ObjHeader>>,
) -> Result<Placed, CopyError> {
    loop {
        let top = stack
            .last_mut()
            .expect("the root is placed before the stack empties");
        // SAFETY: the source is live; its descriptor is alive for the call.
        let Some(off) = (unsafe { next_slot(top.src, &mut top.next) }) else {
            let done = stack.pop().expect("the frame just read");
            let placed = match done.dst {
                Some(d) => Placed::New(d),
                None => Placed::Same(done.src),
            };
            // An object with one count is reached once; any other may be
            // reached again (a frozen or saturated count included).
            // SAFETY: the source is live.
            if unsafe { done.src.as_ref() }.count() != COUNT_UNIQUE {
                let to = match placed {
                    Placed::Same(p) | Placed::New(p) => p,
                };
                memo.insert(done.src.addr().get(), to);
            }
            let Some(parent) = stack.last_mut() else {
                return Ok(placed);
            };
            put(parent, placed, target)?;
            continue;
        };
        top.slot = off;
        // SAFETY: `off` is a reference slot of the source.
        let Some(child) = NonNull::new(unsafe { ref_at(top.src, off) }) else {
            continue;
        };
        if let Some(&to) = memo.get(&child.addr().get()) {
            let placed = if to == child {
                Placed::Same(child)
            } else {
                // SAFETY: `to` is a copy made by this call, live.
                unsafe { to.as_ref() }.retain();
                Placed::New(to)
            };
            put(top, placed, target)?;
            continue;
        }
        match plan(child, target) {
            Plan::Keep => put(top, Placed::Same(child), target)?,
            Plan::Look => stack.push(Frame::new(child, None)),
            Plan::Copy => {
                let c = copy_bare(child, target)?;
                stack.push(Frame::new(child, Some(c)));
            }
        }
    }
}

/// Places a child that went to `placed` in the current slot of frame `f`,
/// whose slots before that one have all been placed. A child kept as it
/// is changes nothing while `f` has no copy; a new one gives `f` its copy
/// if it has none yet. The count of a [`Placed::New`] moves into the slot
/// (or is given back if `f`'s copy cannot be made).
fn put(f: &mut Frame, placed: Placed, target: &mut dyn Target) -> Result<(), CopyError> {
    let dst = match (placed, f.dst) {
        (Placed::Same(_), None) => return Ok(()),
        (_, Some(d)) => d,
        (Placed::New(c), None) => {
            // SAFETY: the count of `c` is this call's to place: given back
            // here on an error, or if a hook of a raw body panics.
            let c = unsafe { Owned::from_raw(c) };
            let d = copy_bare(f.src, target)?;
            // From here on the copy is the frame's, which releases it.
            f.dst = Some(d);
            // Every slot before this one kept its object: the copy takes a
            // count of each.
            let mut at = 0;
            // SAFETY: the source is live.
            while let Some(o) = unsafe { next_slot(f.src, &mut at) } {
                if o == f.slot {
                    break;
                }
                // SAFETY: `o` is a reference slot of the source; a non-null
                // one is live.
                if let Some(x) = NonNull::new(unsafe { ref_at(f.src, o) }) {
                    // SAFETY: as above; `o` is a cleared slot of the copy.
                    unsafe {
                        x.as_ref().retain();
                        write_ref(d, o, x);
                    }
                }
            }
            let _ = c.into_raw();
            d
        }
    };
    let p = match placed {
        Placed::Same(p) => {
            // SAFETY: `p` is live; the copy holds a count of its own.
            unsafe { p.as_ref() }.retain();
            p
        }
        Placed::New(p) => p,
    };
    // SAFETY: the current slot is a reference slot of the copy, cleared when
    // it was made; the count of `p` is the copy's.
    unsafe { write_ref(dst, f.slot, p) };
    Ok(())
}

/// Writes reference `p` into slot `off` of `obj`.
///
/// # Safety
///
/// `off` is an 8-aligned reference slot of `obj`, an object being built.
#[inline]
unsafe fn write_ref(obj: NonNull<ObjHeader>, off: usize, p: NonNull<ObjHeader>) {
    // SAFETY: as stated.
    unsafe {
        obj.as_ptr()
            .cast::<u8>()
            .add(off)
            .cast::<*mut ObjHeader>()
            .write(p.as_ptr())
    };
}

/// Copies one object into `target`, its references cleared.
fn copy_bare(
    src: NonNull<ObjHeader>,
    target: &mut dyn Target,
) -> Result<NonNull<ObjHeader>, CopyError> {
    // SAFETY: `src` is live.
    let desc = unsafe { desc_of(src) };
    if !target.descs().contains(desc) {
        return Err(CopyError::ForeignTable);
    }
    let mut alloc = |d: &TypeDesc, size: usize| target.alloc(d, size);
    // SAFETY: `src` is live and well formed; a target's `alloc` returns a
    // fresh, zeroed object with its header written, whose descriptor (of
    // the target's table, checked above) outlives the copy.
    unsafe { copy_object(src, 0, false, &mut alloc) }
}

/// Copies into a region: keeps the frozen objects of heaps that outlive
/// it whole, and objects already in it when everything they reach is kept.
struct RegionTarget<'a, 'k> {
    region: &'a Region,
    descs: &'a DescTable,
    keep: &'a [&'k FrozenHeap<'k>],
}

impl Target for RegionTarget<'_, '_> {
    fn descs(&self) -> &DescTable {
        self.descs
    }

    fn alloc(&mut self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.region.alloc(desc, size)
    }

    fn keep(&self, v: Val<'_>) -> Keep {
        if registry::lookup(v.as_ptr().addr().get()) == Some(self.region.inner_ptr()) {
            Keep::IfClosed
        } else if self.keep.iter().any(|h| h.contains(v)) {
            Keep::Whole
        } else {
            Keep::Copy
        }
    }
}

/// Copies `v` out to the host's region: the way a value leaves its turn
/// for another region of the same worker (plan ch. 4.5: copy on send).
///
/// Frozen objects of the heaps in `keep`, which outlive the region, are
/// kept as they are, with a count (frozen counts are not written). An
/// object that already lives in the target region is kept as it is only if
/// everything it reaches is kept too: an object of a region may hold
/// references to a shorter-lived region (changed in place through that
/// region's context, or built by a host borrowing the target region for a
/// shorter time), and keeping it would hand them out for the target's
/// lifetime. Everything else is copied, and so is every object on a path
/// from the root to something copied; objects reached twice are copied
/// once. The result is the copy's one count.
///
/// The cost is linear in the objects visited: every object reachable from
/// `v` except those inside a kept frozen heap, including the parts already
/// in the target region (which are looked through, not copied).
///
/// An error is returned if `v` holds a handle (§6.1(2)) outside the target
/// region, an object whose body only its owning module knows and whose
/// descriptor has no hooks (even one in the target region, whose references
/// this module cannot check), or a descriptor of another table than the
/// host's.
///
/// # Panics
///
/// If a hook of a raw body does; what was copied is given back first.
pub fn copy_out<'t>(
    v: Val<'_>,
    to: &RegionHost<'t>,
    keep: &[&'t FrozenHeap<'t>],
) -> Result<Owned<'t>, CopyError> {
    let mut target = RegionTarget {
        region: to.region(),
        descs: to.descs(),
        keep,
    };
    let ptr = deep_copy(v, &mut target)?;
    // SAFETY: the result lives in the target region, which outlives 't (the
    // host borrows it), or in a heap of `keep`, which outlives 't; and so
    // does everything it reaches: an object of the target region is kept
    // only if all it reaches is kept, and a frozen object refers only into
    // its heap. It carries one count for the caller.
    Ok(unsafe { Owned::from_raw(ptr) })
}
