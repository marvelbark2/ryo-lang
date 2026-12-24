//! Handles: the files, sockets, streams and other resources a region owns,
//! closed when their last reference goes or when the region ends (§6.1;
//! plan ch. 4.5; T-RT-02).
//!
//! # Design note
//!
//! Every region has a [`HandleTable`]. A resource is opened into it
//! ([`Region::open`]) as a boxed [`Resource`] and named by a [`HandleId`]:
//! the identity of its table, so an id is refused by every other region's
//! table, and a slot index and a generation, so a stale id never reaches a
//! newer resource in a reused slot. A resource is closed exactly once: by
//! [`Region::close`] (or [`close`] of its handle object), when the handle
//! object that holds it is released, or when the region ends, in that
//! order of precedence. When a region ends its
//! open handles are closed most recently opened first, which is the order
//! in which a later resource may depend on an earlier one (a stream over a
//! socket), and is deterministic.
//!
//! A **handle object** is the value a Ryo program holds: an object of a
//! descriptor whose kind of thing is a handle (§6.1: `stream<T>`, `Socket`,
//! `Atom`, …) and whose body is owned. Its body is defined here, so that
//! releasing it needs no help from the module that owns its type:
//!
//! | Offset | Size | Content |
//! |---|---|---|
//! | 0 | 16 | header; `aux` = 0 |
//! | 16 | 8 | the slot of its [`HandleId`]: index in the low half, generation in the high half |
//!
//! The object does not store its table's identity: it is the table of the
//! region the object lives in, which the worker's map from memory to
//! regions gives for its address. [`new_object`] makes a handle object;
//! [`id_of`] reads its id; a module reaches its resource through the
//! object, [`with_resource`] and [`close`], which find the object's own
//! region, wherever the code that holds it runs: a native of a message
//! turn that holds a socket of the connection region reaches the
//! connection region's table. [`Region::with_resource`] and
//! [`Region::close`] take an id and refuse one of another region.
//! Everything else a handle needs lives in its resource. Releasing the object's last count closes its
//! resource ([`crate::rc`]). A handle cannot be copied: copying out or
//! freezing a value that holds one fails (§6.1(2): a handle cannot be
//! stored or sent).
//!
//! ## Alternatives rejected
//!
//! - **Closing by `Drop` of whatever holds the resource**: region memory is
//!   returned without walking its objects, so a resource held in object
//!   memory would never be dropped. The table is the one list to walk.
//! - **Closing only when the region ends**: a loop that opens a file per
//!   iteration would hold every file open until its turn ends.
//! - **Resource state in the handle object's body**: the body would have
//!   to be released by each owning module. One body for every handle keeps
//!   release generic, and the resource keeps its own state.
//! - **Closing in index order**: slots are reused, so index order is not
//!   opening order.
//! - **An id without its table's identity**: an id of one region given to
//!   another region's table would reach whatever that table holds in the
//!   same slot.
//! - **The table's identity in the handle object's body**: eight more bytes
//!   per handle, for what the object's address already says.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

use core::any::Any;
use core::cell::RefCell;
use core::fmt;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};
use std::panic::{self, AssertUnwindSafe};

use crate::abi::{Owned, Val};
use crate::desc::{Body, Kind, Thing, TypeDesc};
use crate::layout::{HEADER_SIZE, ObjHeader};
use crate::region::{Inner, Region, RegionHost, registry};

/// The size of a handle object: its header and its [`HandleId`].
pub const HANDLE_OBJECT_SIZE: usize = HEADER_SIZE + 8;
/// The byte offset of a handle object's id.
pub const HANDLE_ID_OFFSET: usize = HEADER_SIZE;

/// Something a region owns that must be closed: a file, a socket, a
/// stream, a subscription. A region closes its resources before it gives
/// back its memory. The type is `'static` all the same: a resource that holds
/// values of its region, as a stream does, takes their lifetime away itself
/// and says why that is sound.
pub trait Resource: Any {
    /// Closes the resource. Called exactly once. A failure to close is the
    /// resource's to report (a log line); a panic here is caught, the other
    /// handles are still closed, and the panic is resumed afterwards.
    fn close(self: Box<Self>);
}

/// The name of an open resource in its region's [`HandleTable`]: the
/// table's identity, a slot of it, and the slot's generation.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct HandleId {
    table: u64,
    index: u32,
    generation: u32,
}

impl HandleId {
    /// The slot it names in its table. A slot is reused once its resource
    /// is closed, with a new generation, so two ids may share a slot and
    /// still differ.
    pub const fn slot(self) -> u32 {
        self.index
    }

    /// The slot and generation as one word, the body of a handle object:
    /// the index in the low half, the generation in the high half.
    const fn slot_bits(self) -> u64 {
        self.index as u64 | (self.generation as u64) << 32
    }

    /// The id of [`HandleId::slot_bits`] in the table `table`.
    const fn from_slot_bits(table: u64, bits: u64) -> HandleId {
        HandleId {
            table,
            index: bits as u32,
            generation: (bits >> 32) as u32,
        }
    }
}

/// The identity the next table that opens a resource takes. Unique for the
/// life of the process (2⁶⁴ tables), shared by every thread because an id is
/// plain data that may be carried anywhere; taken only when a table opens
/// its first resource, so a region that opens none costs nothing.
static NEXT_TABLE: AtomicU64 = AtomicU64::new(1);

/// One slot of a [`HandleTable`].
enum Slot {
    /// Free; the generation the next resource in it gets.
    Free { generation: u32 },
    /// Open, opened as the `seq`-th resource of the table.
    Open {
        generation: u32,
        seq: u64,
        res: Box<dyn Resource>,
    },
    /// Open, its resource lent out by [`Region::with_resource`] (which
    /// keeps its `seq`); `close` says whether a close was asked for
    /// meanwhile.
    Lent { generation: u32, close: bool },
}

/// The open resources of one region. See the [module documentation](self).
pub struct HandleTable {
    /// The table's identity; 0 until its first resource is opened.
    table: u64,
    slots: Vec<Slot>,
    free: Vec<u32>,
    open: usize,
    seq: u64,
}

impl HandleTable {
    /// An empty table.
    pub(crate) fn new() -> HandleTable {
        HandleTable {
            table: 0,
            slots: Vec::new(),
            free: Vec::new(),
            open: 0,
            seq: 0,
        }
    }

    /// The number of open resources.
    pub fn open(&self) -> usize {
        self.open
    }

    fn insert(&mut self, res: Box<dyn Resource>) -> HandleId {
        if self.table == 0 {
            self.table = NEXT_TABLE.fetch_add(1, Ordering::Relaxed);
        }
        let table = self.table;
        let seq = self.seq;
        self.seq += 1;
        self.open += 1;
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            let Slot::Free { generation } = *slot else {
                unreachable!("a slot on the free list is free")
            };
            *slot = Slot::Open {
                generation,
                seq,
                res,
            };
            return HandleId {
                table,
                index,
                generation,
            };
        }
        let index = u32::try_from(self.slots.len()).expect("fewer than 2³² handles");
        self.slots.push(Slot::Open {
            generation: 0,
            seq,
            res,
        });
        HandleId {
            table,
            index,
            generation: 0,
        }
    }

    fn generation_of(slot: &Slot) -> u32 {
        match *slot {
            Slot::Free { generation }
            | Slot::Open { generation, .. }
            | Slot::Lent { generation, .. } => generation,
        }
    }

    /// Whether `id` names an open resource of this table: never an id of
    /// another table.
    fn is_open(&self, id: HandleId) -> bool {
        id.table == self.table
            && self.slots.get(id.index as usize).is_some_and(|s| {
                !matches!(s, Slot::Free { .. }) && HandleTable::generation_of(s) == id.generation
            })
    }

    /// Frees slot `index`, whose generation is `generation`.
    fn vacate(&mut self, index: u32, generation: u32) {
        self.slots[index as usize] = Slot::Free {
            generation: generation.wrapping_add(1),
        };
        self.free.push(index);
        self.open -= 1;
    }

    /// Takes the resource of `id` out to close it, or marks a lent one to
    /// be closed when it comes back. `None` if there is nothing to close
    /// now.
    fn take_to_close(&mut self, id: HandleId) -> Option<Box<dyn Resource>> {
        if !self.is_open(id) {
            return None;
        }
        let slot = &mut self.slots[id.index as usize];
        match slot {
            Slot::Lent { close, .. } => {
                *close = true;
                None
            }
            Slot::Open { .. } => {
                let Slot::Open { res, .. } = core::mem::replace(slot, Slot::Free { generation: 0 })
                else {
                    unreachable!()
                };
                self.vacate(id.index, id.generation);
                Some(res)
            }
            Slot::Free { .. } => None,
        }
    }

    /// Closes every open resource, most recently opened first, outside any
    /// borrow of the table. Returns the first panic of a `close`.
    pub(crate) fn close_all(table: &RefCell<HandleTable>) -> Option<Box<dyn Any + Send + 'static>> {
        let mut first = None;
        loop {
            let mut order: Vec<(u64, u32, u32)> = table
                .borrow()
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| match s {
                    Slot::Open {
                        generation, seq, ..
                    } => Some((*seq, i as u32, *generation)),
                    _ => None,
                })
                .collect();
            if order.is_empty() {
                break;
            }
            order.sort_unstable_by(|a, b| b.cmp(a));
            for (_, index, generation) in order {
                // One at a time, outside the borrow: a `close` may open or
                // close other handles and must not find this table
                // borrowed. One it closed is no longer open here.
                let mut t = table.borrow_mut();
                let id = HandleId {
                    table: t.table,
                    index,
                    generation,
                };
                let next = t.take_to_close(id);
                drop(t);
                if let Some(res) = next
                    && let Err(p) = panic::catch_unwind(AssertUnwindSafe(|| res.close()))
                {
                    first.get_or_insert(p);
                }
            }
        }
        first
    }
}

impl fmt::Debug for HandleTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HandleTable")
            .field("open", &self.open)
            .field("slots", &self.slots.len())
            .finish()
    }
}

/// Closes `res`, catching a panic and resuming it unless the thread is
/// already panicking.
fn close_now(res: Box<dyn Resource>) {
    if let Err(p) = panic::catch_unwind(AssertUnwindSafe(|| res.close()))
        && !std::thread::panicking()
    {
        panic::resume_unwind(p);
    }
}

impl Region {
    /// Opens `res` into this region's handle table. It is closed by
    /// [`Region::close`], when the handle object holding its id is
    /// released, or when the region ends.
    pub fn open(&self, res: Box<dyn Resource>) -> HandleId {
        self.inner().handles.borrow_mut().insert(res)
    }

    /// Closes the resource `id` now. Returns whether it was open in this
    /// region (an id of another region is refused). A resource lent out by
    /// [`Region::with_resource`] is closed when it comes back.
    pub fn close(&self, id: HandleId) -> bool {
        close_in(self.inner(), id)
    }

    /// Whether `id` names an open resource of this region.
    pub fn is_open(&self, id: HandleId) -> bool {
        self.inner().handles.borrow().is_open(id)
    }

    /// Runs `f` with the resource `id`, if it is open in this region, is a
    /// `T`, and is not already lent out (a call of `with_resource` inside
    /// `f` for the same id returns `None`). While `f` runs the table is not
    /// borrowed, so `f` may open and close other handles; a close of `id`
    /// itself asked for meanwhile happens when `f` returns.
    pub fn with_resource<T: Resource, R>(
        &self,
        id: HandleId,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        with_resource_in(self.inner(), id, f)
    }

    /// The number of open handles.
    pub fn open_handles(&self) -> usize {
        self.inner().handles.borrow().open()
    }
}

/// [`Region::close`] on the region state `region`.
fn close_in(region: &Inner, id: HandleId) -> bool {
    let res = {
        let mut t = region.handles.borrow_mut();
        if !t.is_open(id) {
            return false;
        }
        t.take_to_close(id)
    };
    if let Some(res) = res {
        close_now(res);
    }
    true
}

/// [`Region::with_resource`] on the region state `region`.
fn with_resource_in<T: Resource, R>(
    region: &Inner,
    id: HandleId,
    f: impl FnOnce(&mut T) -> R,
) -> Option<R> {
    let (res, seq) = {
        let mut t = region.handles.borrow_mut();
        if !t.is_open(id) {
            return None;
        }
        let slot = &mut t.slots[id.index as usize];
        let Slot::Open { seq, res, .. } = slot else {
            return None;
        };
        let any: &dyn Any = &**res;
        if !any.is::<T>() {
            return None;
        }
        let seq = *seq;
        let Slot::Open { res, .. } = core::mem::replace(
            slot,
            Slot::Lent {
                generation: id.generation,
                close: false,
            },
        ) else {
            unreachable!()
        };
        (res, seq)
    };

    /// Puts the resource back when dropped, on return or unwinding, and
    /// closes it if a close was asked for while it was lent.
    struct GiveBack<'a> {
        region: &'a Inner,
        id: HandleId,
        seq: u64,
        /// The lent resource, from `Box::into_raw`.
        res: *mut dyn Resource,
    }

    impl Drop for GiveBack<'_> {
        fn drop(&mut self) {
            // SAFETY: `res` came from `Box::into_raw` and is turned back
            // into its box once, here; `f`'s borrow of it has ended.
            let res = unsafe { Box::from_raw(self.res) };
            let to_close = {
                let mut t = self.region.handles.borrow_mut();
                let slot = &mut t.slots[self.id.index as usize];
                if matches!(slot, Slot::Lent { close: true, .. }) {
                    t.vacate(self.id.index, self.id.generation);
                    Some(res)
                } else {
                    *slot = Slot::Open {
                        generation: self.id.generation,
                        seq: self.seq,
                        res,
                    };
                    None
                }
            };
            if let Some(res) = to_close {
                close_now(res);
            }
        }
    }

    let guard = GiveBack {
        region,
        id,
        seq,
        res: Box::into_raw(res),
    };
    // SAFETY: `guard.res` is the live resource, checked above to be a
    // `T`; nothing else refers to it until the guard gives it back, after
    // `f` returns or unwinds.
    let typed = unsafe { &mut *guard.res.cast::<T>() };
    let out = f(typed);
    drop(guard);
    Some(out)
}

/// The region state of the handle object `v` and its id: `None` if `v` is
/// not a handle object, or lives in no region of this thread.
fn resolve<'v>(v: Val<'v>) -> Option<(&'v Inner, HandleId)> {
    if !is_handle_desc(v.desc()) {
        return None;
    }
    let region = registry::lookup(v.as_ptr().addr().get())?;
    // SAFETY: `v`'s object is live for 'v and lies in this region's memory,
    // so the region is alive for 'v (a region leaves the map before its
    // state is freed).
    let region = unsafe { region.as_ref() };
    let table = region.handles.borrow().table;
    Some((region, HandleId::from_slot_bits(table, slot_bits_of(v))))
}

/// The slot word a handle object holds.
fn slot_bits_of(v: Val<'_>) -> u64 {
    // SAFETY: a handle object holds its slot word at offset 16 (this module
    // makes every one: `new_object`).
    unsafe {
        v.as_ptr()
            .as_ptr()
            .cast::<u8>()
            .add(HANDLE_ID_OFFSET)
            .cast::<u64>()
            .read()
    }
}

/// Runs `f` with the resource of the handle object `v`, in the table of the
/// region `v` lives in, if it is open there, is a `T`, and is not already
/// lent out: [`Region::with_resource`] for the object's own region, found
/// from its address, so the code that holds the object need not know
/// which region that is. `None` if `v` is not a handle object.
pub fn with_resource<T: Resource, R>(v: Val<'_>, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    let (region, id) = resolve(v)?;
    with_resource_in(region, id, f)
}

/// Closes the resource of the handle object `v` now, in the table of the
/// region `v` lives in. Returns whether it was open. The object stays
/// valid; [`with_resource`] on it then returns `None`.
pub fn close(v: Val<'_>) -> bool {
    match resolve(v) {
        Some((region, id)) => close_in(region, id),
        None => false,
    }
}

/// Whether the resource of the handle object `v` is open.
pub fn is_open(v: Val<'_>) -> bool {
    resolve(v).is_some_and(|(region, id)| region.handles.borrow().is_open(id))
}

/// Why a handle object could not be made.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum HandleError {
    /// The descriptor is not a handle type with an owned body.
    NotAHandle,
    /// The descriptor belongs to another table than the host's.
    ForeignTable,
}

impl fmt::Display for HandleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HandleError::NotAHandle => "the descriptor is not a handle type",
            HandleError::ForeignTable => "the descriptor belongs to another table",
        })
    }
}

impl std::error::Error for HandleError {}

/// Whether objects of `desc` are handle objects (their body is this
/// module's): those of a stream and of an opaque type that is a handle.
///
/// A map with a handle in its values is a handle by its kind of thing
/// ([`TypeDesc::thing`], §6.1(1)), and its body is its owner's too, but it
/// is no handle object: it holds references and no resource of its own.
#[inline]
pub fn is_handle_desc(desc: &TypeDesc) -> bool {
    desc.thing() == Thing::Handle
        && matches!(desc.body(), Body::Owner)
        && !matches!(desc.kind(), Kind::Map { .. })
}

/// Opens `res` in the host's region and makes the handle object of type
/// `desc` that holds it. Releasing the object's last count closes `res`.
pub fn new_object<'r>(
    host: &RegionHost<'r>,
    desc: &'r TypeDesc,
    res: Box<dyn Resource>,
) -> Result<Owned<'r>, HandleError> {
    if !is_handle_desc(desc) {
        return Err(HandleError::NotAHandle);
    }
    if !host.descs().contains(desc) {
        return Err(HandleError::ForeignTable);
    }
    let region = host.region();
    let id = region.open(res);
    let obj = region.alloc(desc, HANDLE_OBJECT_SIZE);
    // SAFETY: the object is fresh, `HANDLE_OBJECT_SIZE` bytes, 8-aligned;
    // its slot word goes at offset 16. Its table is its region's, the one
    // `id` was opened in.
    unsafe {
        obj.as_ptr()
            .cast::<u8>()
            .add(HANDLE_ID_OFFSET)
            .cast::<u64>()
            .write(id.slot_bits());
    }
    // SAFETY: the object is complete (a header and an id), lives in a region
    // that outlives 'r (the host borrows it), and its one count is handed
    // over here.
    Ok(unsafe { Owned::from_raw(obj) })
}

/// The id of the resource a handle object holds, in the table of the
/// region the object lives in; `None` if `v` is not a handle object (or
/// lives in no region of this thread).
pub fn id_of(v: Val<'_>) -> Option<HandleId> {
    resolve(v).map(|(_, id)| id)
}

/// Takes out, to close, the resource of the handle object at `obj`, whose
/// count has reached zero, from `region`'s table; for [`crate::rc`], which
/// closes it once the object is freed ([`close_caught`]).
pub(crate) fn take_released(region: &Inner, obj: NonNull<ObjHeader>) -> Option<Box<dyn Resource>> {
    // SAFETY: the object is a handle object whose count has just reached
    // zero; its memory and descriptor are still valid (it is freed after).
    let v = unsafe { Val::from_raw(obj) };
    let mut t = region.handles.borrow_mut();
    let id = HandleId::from_slot_bits(t.table, slot_bits_of(v));
    t.take_to_close(id)
}

/// Closes `res`, returning the panic of its `close`, if any.
pub(crate) fn close_caught(res: Box<dyn Resource>) -> Option<Box<dyn Any + Send + 'static>> {
    panic::catch_unwind(AssertUnwindSafe(|| res.close())).err()
}
