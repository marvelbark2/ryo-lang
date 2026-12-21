//! Copies: the shallow copy an updating method makes of a shared value, and
//! the deep copy that moves a value to another region or freezes it.

use core::ptr::{self, NonNull};

use rustc_hash::FxHashMap;

use super::CopyError;
use super::release::{desc_of, ref_at};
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

/// Retains every reference that the object `obj` holds.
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

/// Why an object of `desc` cannot be copied by this module, if it cannot.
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

/// Sets every reference slot of `obj` to null.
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

/// Where a deep copy goes.
pub(crate) trait Target {
    /// The table every copied object's descriptor must belong to.
    fn descs(&self) -> &DescTable;
    /// A fresh object of `size` bytes, zeroed after its header written for
    /// `desc`, with the count the target gives its objects.
    fn alloc(&mut self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader>;
    /// Whether `v` may be kept as it is, with a count of its own, instead
    /// of copied: it already lives where the copy goes, or somewhere that
    /// outlives it.
    fn keeps(&self, v: Val<'_>) -> bool;
}

/// One object being copied: its source, its copy, and the index of the
/// next reference to copy.
struct Frame {
    src: NonNull<ObjHeader>,
    dst: NonNull<ObjHeader>,
    next: u32,
}

/// The reference slots of an object of `desc` whose header says `aux`: the
/// offset of slot `i`, or `None` past the last.
fn slot_offset(desc: &TypeDesc, aux: u32, i: usize) -> Option<usize> {
    match desc.release() {
        Release::Fields(offsets) => offsets.get(i).map(|&o| o as usize),
        Release::Elements => {
            let Body::List(l) = desc.body() else {
                unreachable!("a descriptor released by elements is a list")
            };
            (i < aux as usize).then(|| l.elem_offset(i))
        }
        Release::Leaf | Release::Owner | Release::Scalar | Release::Abstract => None,
    }
}

/// A deep copy of `v` made by `target`: every object that `target` does
/// not keep is copied, an object reached twice once, so the copy has the
/// same sharing as the source and costs time linear in the number of
/// distinct objects. Lists are copied with their capacity cut to their
/// length. The walk uses an explicit stack, one frame per level of nesting.
///
/// The result carries one count (or is frozen). On an error, what was
/// copied is released (in a frozen heap it stays, unreachable).
pub(crate) fn deep_copy(
    v: Val<'_>,
    target: &mut dyn Target,
) -> Result<NonNull<ObjHeader>, CopyError> {
    if target.keeps(v) {
        v.header().retain();
        return Ok(v.as_ptr());
    }
    let mut memo: FxHashMap<usize, NonNull<ObjHeader>> = FxHashMap::default();
    let root = copy_one(v.as_ptr(), target, &mut memo)?;
    let mut stack = vec![Frame {
        src: v.as_ptr(),
        dst: root,
        next: 0,
    }];
    let result = (|| {
        while let Some(top) = stack.last_mut() {
            // SAFETY: the source is live, the copy is being built; both name
            // one descriptor, alive for the call.
            let desc = unsafe { desc_of(top.src) };
            // SAFETY: as above.
            let aux = unsafe { top.src.as_ref() }.aux();
            let Some(off) = slot_offset(desc, aux, top.next as usize) else {
                stack.pop();
                continue;
            };
            top.next += 1;
            let dst = top.dst;
            // SAFETY: `off` is a reference slot of the source.
            let Some(child) = NonNull::new(unsafe { ref_at(top.src, off) }) else {
                continue;
            };
            // SAFETY: a reference held by a live object is live.
            let cv = unsafe { Val::from_raw(child) };
            let new = if target.keeps(cv) {
                cv.header().retain();
                child
            } else if let Some(&done) = memo.get(&child.addr().get()) {
                // SAFETY: `done` is a copy made by this call, live.
                unsafe { done.as_ref() }.retain();
                done
            } else {
                let c = copy_one(child, target, &mut memo)?;
                stack.push(Frame {
                    src: child,
                    dst: c,
                    next: 0,
                });
                c
            };
            // SAFETY: `off` is a reference slot of the copy, cleared when
            // it was made; the count of `new` taken above is the copy's.
            unsafe {
                dst.as_ptr()
                    .cast::<u8>()
                    .add(off)
                    .cast::<*mut ObjHeader>()
                    .write(new.as_ptr())
            };
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(root),
        Err(e) => {
            // SAFETY: `root` carries the one count this call made; slots not
            // yet copied are null, so releasing it releases what was built.
            drop(unsafe { Owned::from_raw(root) });
            Err(e)
        }
    }
}

/// Copies one object into `target`, its references cleared, and remembers
/// it if it may be reached again.
fn copy_one(
    src: NonNull<ObjHeader>,
    target: &mut dyn Target,
    memo: &mut FxHashMap<usize, NonNull<ObjHeader>>,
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
    let dst = unsafe { copy_object(src, 0, false, &mut alloc) }?;
    // An object with one count is reached once; any other may be reached
    // again (a frozen or saturated count included).
    // SAFETY: `src` is live.
    if unsafe { src.as_ref() }.count() != COUNT_UNIQUE {
        memo.insert(src.addr().get(), dst);
    }
    Ok(dst)
}

/// Copies into a region, keeping what is already there or in a frozen heap
/// that outlives it.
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

    fn keeps(&self, v: Val<'_>) -> bool {
        registry::lookup(v.as_ptr().addr().get()) == Some(self.region.inner_ptr())
            || self.keep.iter().any(|h| h.contains(v))
    }
}

/// Copies `v` out to the host's region: the way a value leaves its turn
/// for another region of the same worker (plan ch. 4.5: copy on send).
///
/// Objects of `v` that already live in the target region are kept, with a
/// count, and so are frozen objects of the heaps in `keep`, which outlive
/// the region; everything else is copied, objects reached twice once. The
/// result is the copy's one count.
///
/// An error is returned if `v` holds a handle (§6.1(2)), an object whose
/// body only its owning module can copy, or a descriptor of another table
/// than the host's.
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
    // SAFETY: the copy lives in the target region (or was kept there, or in
    // a heap that outlives 't), and carries one count for the caller; its
    // references are counts of objects of that region or of those heaps.
    Ok(unsafe { Owned::from_raw(ptr) })
}
