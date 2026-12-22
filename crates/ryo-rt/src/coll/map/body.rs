//! The block of a map: where everything lies, and the hooks through which
//! [`crate::rc`] and [`crate::cmp`] read it.
//!
//! | Offset | Size | Content |
//! |---|---|---|
//! | 0 | 16 | header; `aux` = the number of entries |
//! | 16 | 4 | the [`Shape`]: how keys and values are stored |
//! | 20 | 4 | the capacity |
//! | 24 | capacity × 8, for keys, values or both | the references: a key's or a value's object, null for `null` |
//! | then, 8-aligned | capacity × width, likewise | the scalars, at the width of their [`Storage`] |
//! | then | ⌈capacity ÷ 64⌉ × 8, likewise | for nullable scalars: a bit for each value that is not `null` |
//!
//! A **small** map, of a capacity up to [`SMALL_MAX`], ends there, and its
//! entries lie in ascending key order. In a **large** one they lie in any
//! order, without gaps, and the block goes on:
//!
//! | Size | Content |
//! |---|---|
//! | 24 | [`Meta`]: where the tree begins, and which nodes are free |
//! | [`table::buckets`] × 8 | the hash index, which finds an entry |
//! | [`tree::nodes`] × 256 | the order index, a B+-tree |
//!
//! Entries from the number of entries on are zero, with clear bits, and so
//! is a `null` scalar. So the reference slots of a map are the first ones of
//! one or two arrays: the hooks need no more than the capacity, the shape
//! and `aux`, and read nothing that a half-built or a half-copied map does
//! not have.

use core::cmp::Ordering;
use core::marker::PhantomData;
use core::ptr::{self, NonNull};

use super::table::{self, Bucket};
use super::tree::{self, Meta, Node, Tree, TreeRef};
use crate::abi::{Item, Owned, Val, Value, WriteError};
use crate::cmp::{self, MapCursor};
use crate::coll::CollError;
use crate::coll::key::Key;
use crate::coll::raw::{copy_bits, open_bit, read_scalar, write_scalar};
use crate::desc::{
    Body as Kinds, DescTable, IdKey, Kind, OwnerBodies, OwnerHooks, TyRef, TypeDesc,
};
use crate::layout::{
    BYTES_DATA_OFFSET, BYTES_FLAG, BYTES_LEN_MASK, HEADER_SIZE, MAX_LEN, OBJECT_ALIGN, ObjHeader,
    Repr, ScalarKind, Storage,
};
use crate::rc::owner::RAW_SLOTS_END;

/// The largest capacity of a map without indexes.
pub(super) const SMALL_MAX: usize = 32;

const SHAPE_OFFSET: usize = HEADER_SIZE;
const CAP_OFFSET: usize = HEADER_SIZE + 4;
/// Where the first array of an entry's parts begins.
const PARTS_OFFSET: usize = HEADER_SIZE + 8;

/// The most entries of a map (§1.4), whatever it holds.
pub(super) const MOST: usize = MAX_LEN as usize;

/// The walk of [`crate::rc`] reaches every reference of a map of [`MOST`]
/// entries whose keys and values both are references.
const _: () = assert!(PARTS_OFFSET + MOST * 2 * 8 <= RAW_SLOTS_END);

/// The hooks of every map (§5.3(2), §6.3): what the image build gives to
/// [`crate::desc::DescBuilder::set_hooks`] for each map descriptor. Without
/// them the functions of [`crate::coll`] refuse the descriptor.
///
/// It is a `static`, so that a descriptor can be asked whether it has these
/// very hooks.
pub static MAP_HOOKS: OwnerHooks =
    // SAFETY: every map is made by this module with the hooks of its
    // descriptor checked (`Shape::of_desc`), at the size that `size`
    // computes again from the shape and the capacity, which never change;
    // `next_ref` answers the slots of the keys and values below `aux` that
    // are references, in ascending order, and both read the block alone.
    unsafe { OwnerHooks::raw(size, next_ref) }.with_entries(next_entry);

/// How one part of an entry, its key or its value, is stored: a form, and
/// whether `null` is possible.
///
/// It says what is needed to read a part back. A hook has only the object,
/// whose descriptor names the types of keys and values by their numbers in a
/// table that the object does not lead to, so the block says it itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Part(u8);

/// The bit of a part that can be `null`.
const NULLABLE: u8 = 0x10;

impl Part {
    const BOOL: u8 = 0;
    const INT: u8 = 1;
    const FLOAT: u8 = 2;
    const TIME: u8 = 3;
    const DATE: u8 = 4;
    const DURATION: u8 = 5;
    const ENUM8: u8 = 6;
    const ENUM16: u8 = 7;
    const DECIMAL: u8 = 8;
    const UUID: u8 = 9;
    /// A byte string, whatever object the part holds.
    const BYTES: u8 = 10;
    /// Any other object.
    const REF: u8 = 11;

    /// The width of each form, by its number.
    const WIDTHS: [u8; 16] = [1, 8, 8, 8, 4, 8, 1, 2, 16, 16, 8, 8, 0, 0, 0, 0];

    /// How a value of the type `ty` is stored.
    fn new(descs: &DescTable, ty: TyRef) -> Part {
        let desc = &descs[ty.desc];
        let form = match desc.repr() {
            Repr::Ref => {
                // The type of the objects that such a part holds.
                let held = match desc.kind() {
                    Kind::Id {
                        key: IdKey::Declared(k),
                        ..
                    } => &descs[*k],
                    _ => desc,
                };
                match held.body() {
                    Kinds::Bytes => Part::BYTES,
                    _ => Part::REF,
                }
            }
            Repr::Scalar(kind) => match kind {
                ScalarKind::Bool => Part::BOOL,
                ScalarKind::Int => Part::INT,
                ScalarKind::Float => Part::FLOAT,
                ScalarKind::Time => Part::TIME,
                ScalarKind::Date => Part::DATE,
                ScalarKind::Duration => Part::DURATION,
                ScalarKind::Enum { cases } if cases <= 256 => Part::ENUM8,
                ScalarKind::Enum { .. } => Part::ENUM16,
                ScalarKind::Decimal => Part::DECIMAL,
                ScalarKind::Uuid => Part::UUID,
            },
        };
        Part(form | if ty.nullable { NULLABLE } else { 0 })
    }

    #[inline]
    const fn form(self) -> u8 {
        self.0 & 0x0f
    }

    #[inline]
    const fn width(self) -> usize {
        Part::WIDTHS[self.form() as usize] as usize
    }

    #[inline]
    pub(super) const fn is_ref(self) -> bool {
        self.form() >= Part::BYTES
    }

    #[inline]
    const fn has_bits(self) -> bool {
        self.0 & NULLABLE != 0 && !self.is_ref()
    }

    /// Whether `v` can be such a part, as far as the block can tell: enough
    /// to compare it with one.
    #[inline]
    pub(super) fn check(self, v: Item<'_>) -> Result<(), WriteError> {
        let fits = match v {
            Item::Null if self.0 & NULLABLE == 0 => return Err(WriteError::NotNullable),
            Item::Null => true,
            Item::Scalar(s) => !self.is_ref() && s.is_of(self.kind()),
            Item::Obj(o) if self.form() == Part::BYTES => matches!(o.desc().body(), Kinds::Bytes),
            Item::Obj(_) => self.is_ref(),
        };
        if fits {
            Ok(())
        } else {
            Err(WriteError::WrongKind)
        }
    }

    /// The kind of scalar, for a part that is one. Of a plain enum it says
    /// only the width.
    #[inline]
    const fn kind(self) -> ScalarKind {
        match self.form() {
            Part::BOOL => ScalarKind::Bool,
            Part::INT => ScalarKind::Int,
            Part::FLOAT => ScalarKind::Float,
            Part::TIME => ScalarKind::Time,
            Part::DATE => ScalarKind::Date,
            Part::DURATION => ScalarKind::Duration,
            Part::ENUM8 => ScalarKind::Enum { cases: 256 },
            Part::ENUM16 => ScalarKind::Enum { cases: 65_536 },
            Part::DECIMAL => ScalarKind::Decimal,
            _ => ScalarKind::Uuid,
        }
    }

    #[inline]
    const fn storage(self) -> Storage {
        self.kind().storage()
    }
}

/// How the entries of a map are stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Shape {
    pub(super) key: Part,
    pub(super) value: Part,
}

impl Shape {
    /// The shape of the maps of `desc`, a descriptor of `descs`, with the
    /// types of keys and values: [`WriteError::WrongBody`] if it is no map,
    /// [`CollError::NoHooks`] if it does not have [`MAP_HOOKS`].
    pub(super) fn of_desc(
        descs: &DescTable,
        desc: &TypeDesc,
    ) -> Result<(Shape, TyRef, TyRef), CollError> {
        let Kind::Map { key, value } = desc.kind() else {
            return Err(WriteError::WrongBody.into());
        };
        if !has_hooks(desc) {
            return Err(CollError::NoHooks);
        }
        let shape = Shape {
            key: Part::new(descs, *key),
            value: Part::new(descs, *value),
        };
        Ok((shape, *key, *value))
    }
}

/// Whether the maps of `desc` have the body of this module.
#[inline]
fn has_hooks(desc: &TypeDesc) -> bool {
    desc.hooks().is_some_and(|h| ptr::eq(h, &MAP_HOOKS))
}

/// Where the parts of a block lie, by offset in bytes.
#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub(super) shape: Shape,
    pub(super) cap: usize,
    keys: usize,
    values: usize,
    key_bits: usize,
    value_bits: usize,
    /// Past the entries: the end of a small map, the indexes of a large one.
    indexes: usize,
}

impl Layout {
    #[inline]
    pub(super) const fn new(shape: Shape, cap: usize) -> Layout {
        let keys_len = cap * shape.key.width();
        let values_len = cap * shape.value.width();
        // References come first, so that the hooks' slots lie together and
        // low in the block.
        let (keys, values, parts_end) = if shape.key.is_ref() || !shape.value.is_ref() {
            let values = (PARTS_OFFSET + keys_len).next_multiple_of(OBJECT_ALIGN);
            (PARTS_OFFSET, values, values + values_len)
        } else {
            let keys = PARTS_OFFSET + values_len;
            (keys, PARTS_OFFSET, keys + keys_len)
        };
        let words = cap.div_ceil(64) * 8;
        let key_bits = parts_end.next_multiple_of(OBJECT_ALIGN);
        let value_bits = key_bits + if shape.key.has_bits() { words } else { 0 };
        let indexes = value_bits + if shape.value.has_bits() { words } else { 0 };
        Layout {
            shape,
            cap,
            keys,
            values,
            key_bits,
            value_bits,
            indexes,
        }
    }

    /// Whether the block has indexes.
    #[inline]
    pub(super) const fn is_large(&self) -> bool {
        self.cap > SMALL_MAX
    }

    /// Where the hash index begins, in a large map.
    #[inline]
    const fn table(&self) -> usize {
        self.indexes + size_of::<Meta>()
    }

    #[inline]
    const fn nodes(&self) -> usize {
        self.table() + table::buckets(self.cap) * size_of::<Bucket>()
    }

    /// The size of the block, a multiple of 8.
    #[inline]
    pub(super) const fn size(&self) -> usize {
        if self.is_large() {
            self.nodes() + tree::nodes(self.cap) * size_of::<Node>()
        } else {
            self.indexes
        }
    }

    /// Writes the shape and the capacity, which are all that
    /// [`Layout::read`] needs.
    ///
    /// # Safety
    ///
    /// `obj` is a block of at least [`PARTS_OFFSET`] bytes that nothing else
    /// refers to.
    pub(super) unsafe fn write(&self, obj: NonNull<ObjHeader>) {
        let p = obj.as_ptr().cast::<u8>();
        // SAFETY: both words lie before `PARTS_OFFSET`, 4-aligned.
        unsafe {
            p.add(SHAPE_OFFSET).cast::<[u8; 4]>().write([
                self.shape.key.0,
                self.shape.value.0,
                0,
                0,
            ]);
            p.add(CAP_OFFSET).cast::<u32>().write(self.cap as u32);
        }
    }

    /// The layout of the map at `obj`.
    ///
    /// # Safety
    ///
    /// `obj` is a block of this module, whose shape and capacity have been
    /// written.
    #[inline]
    unsafe fn read(obj: NonNull<ObjHeader>) -> Layout {
        let p = obj.as_ptr().cast::<u8>();
        // SAFETY: every map's block has its shape and capacity there.
        let (shape, cap) = unsafe {
            (
                p.add(SHAPE_OFFSET).cast::<[u8; 4]>().read(),
                p.add(CAP_OFFSET).cast::<u32>().read(),
            )
        };
        let shape = Shape {
            key: Part(shape[0]),
            value: Part(shape[1]),
        };
        Layout::new(shape, cap as usize)
    }
}

/// The size hook of [`MAP_HOOKS`].
///
/// # Safety
///
/// `obj` is a map's block ([`Layout::read`]).
unsafe fn size(obj: NonNull<ObjHeader>) -> usize {
    // SAFETY: as stated.
    unsafe { Layout::read(obj) }.size()
}

/// The hook of [`MAP_HOOKS`] that finds reference slots: those of the
/// entries, computed and not searched for.
///
/// # Safety
///
/// As [`size`].
unsafe fn next_ref(obj: NonNull<ObjHeader>, from: usize) -> Option<usize> {
    // SAFETY: as stated.
    let l = unsafe { Layout::read(obj) };
    // SAFETY: the header is live.
    let len = unsafe { obj.as_ref() }.aux() as usize;
    let refs = usize::from(l.shape.key.is_ref()) + usize::from(l.shape.value.is_ref());
    (0..refs).find_map(|array| {
        let start = PARTS_OFFSET + array * l.cap * 8;
        let at = from.next_multiple_of(8).max(start);
        (at < start + len * 8).then_some(at)
    })
}

/// The hook of [`MAP_HOOKS`] that gives the entries: O(1), without
/// allocation. The cursor is checked against the map: a made-up one gives an
/// entry of the map or none.
fn next_entry<'v>(map: Val<'v>, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
    let body = Body::of(map).ok()?;
    let id = body.step(&mut at.state)?;
    Some((body.key_item(id), body.value_item(id)))
}

/// A map, read for `'v`.
#[derive(Clone, Copy)]
pub(super) struct Body<'v> {
    obj: NonNull<ObjHeader>,
    pub(super) l: Layout,
    pub(super) len: usize,
    _map: PhantomData<&'v ObjHeader>,
}

impl<'v> Body<'v> {
    /// The body of the object `v`, if it is a map of this module.
    #[inline]
    pub(super) fn of(v: Val<'v>) -> Result<Body<'v>, CollError> {
        if !has_hooks(v.desc()) {
            return Err(match v.desc().kind() {
                Kind::Map { .. } => CollError::NoHooks,
                _ => WriteError::WrongBody.into(),
            });
        }
        // SAFETY: `v` is live and unchanged for 'v, and an object of a
        // descriptor with these hooks is a block of this module.
        Ok(unsafe { Body::read(v.as_ptr()) })
    }

    /// The body of the block at `obj`.
    ///
    /// # Safety
    ///
    /// `obj` is a map's block, live and unchanged for `'v`.
    #[inline]
    pub(super) unsafe fn read(obj: NonNull<ObjHeader>) -> Body<'v> {
        Body {
            obj,
            // SAFETY: as stated.
            l: unsafe { Layout::read(obj) },
            // SAFETY: the header is live.
            len: unsafe { obj.as_ref() }.aux() as usize,
            _map: PhantomData,
        }
    }

    #[inline]
    fn at(&self, offset: usize) -> *mut u8 {
        debug_assert!(offset <= self.l.size());
        // SAFETY: every offset is one the layout gives, inside the block.
        unsafe { self.obj.as_ptr().cast::<u8>().add(offset) }
    }

    /// Whether part `id` of the array with these bits is a value.
    #[inline]
    fn has(&self, part: Part, bits: usize, id: usize) -> bool {
        // SAFETY: the word of bit `id`, below the capacity, in the bitmap of
        // a part that has one.
        !part.has_bits()
            || unsafe { self.at(bits + id / 64 * 8).cast::<u64>().read() } >> (id % 64) & 1 == 1
    }

    /// Part `id` of an array.
    #[inline]
    fn item(&self, part: Part, array: usize, bits: usize, id: usize) -> Item<'v> {
        assert!(id < self.len, "an entry past the last");
        let p = self.at(array + id * part.width());
        if part.is_ref() {
            // SAFETY: entry `id` is one of the map's, so the slot holds null
            // or a live object, which the map keeps for 'v.
            return match NonNull::new(unsafe { p.cast::<*mut ObjHeader>().read() }) {
                // SAFETY: as above.
                Some(o) => Item::Obj(unsafe { Val::from_raw(o) }),
                None => Item::Null,
            };
        }
        if !self.has(part, bits, id) {
            return Item::Null;
        }
        // SAFETY: the slot holds a scalar of the part's kind.
        Item::Scalar(unsafe { read_scalar(p, part.kind()) })
    }

    /// The key of entry `id`.
    #[inline]
    pub(super) fn key_item(&self, id: usize) -> Item<'v> {
        self.item(self.l.shape.key, self.l.keys, self.l.key_bits, id)
    }

    /// The value of entry `id`.
    #[inline]
    pub(super) fn value_item(&self, id: usize) -> Item<'v> {
        self.item(self.l.shape.value, self.l.values, self.l.value_bits, id)
    }

    /// The key of entry `id`, taken apart.
    #[inline]
    pub(super) fn key(&self, id: usize) -> Key<'v> {
        if self.l.shape.key.form() != Part::BYTES {
            return Key::of(self.key_item(id));
        }
        assert!(id < self.len, "an entry past the last");
        // SAFETY: as in `item`. Every object that such a part accepts is a
        // byte string (`Part::new`): without the flag its length is in
        // `aux`, and its bytes follow the header.
        unsafe {
            let p = self
                .at(self.l.keys + id * 8)
                .cast::<*mut ObjHeader>()
                .read();
            let Some(o) = NonNull::new(p) else {
                return Key::Null;
            };
            let aux = o.as_ref().aux();
            if aux & BYTES_FLAG != 0 {
                // A string of the second form, which knows its own bytes.
                return Key::of(self.key_item(id));
            }
            let data = o.as_ptr().cast::<u8>().add(BYTES_DATA_OFFSET);
            Key::Bytes(core::slice::from_raw_parts(
                data,
                (aux & BYTES_LEN_MASK) as usize,
            ))
        }
    }

    /// The tree of a large map.
    #[inline]
    pub(super) fn tree(&self) -> TreeRef<'v> {
        debug_assert!(self.l.is_large());
        // SAFETY: a large map's block holds both at these offsets, 8-aligned
        // and in a form for which every bit pattern is a value; nothing
        // changes them for 'v.
        unsafe {
            TreeRef {
                meta: &*self.at(self.l.indexes).cast::<Meta>(),
                nodes: core::slice::from_raw_parts(
                    self.at(self.l.nodes()).cast::<Node>(),
                    tree::nodes(self.l.cap),
                ),
            }
        }
    }

    /// The hash index of a large map.
    #[inline]
    pub(super) fn table(&self) -> &'v [Bucket] {
        debug_assert!(self.l.is_large());
        // SAFETY: as in `tree`.
        unsafe {
            core::slice::from_raw_parts(
                self.at(self.l.table()).cast::<Bucket>(),
                table::buckets(self.l.cap),
            )
        }
    }

    /// The entry at a position of an iteration, moving the position on
    /// ([`TreeRef::step`]; in a small map, the first word is the entry).
    #[inline]
    pub(super) fn step(&self, at: &mut [u64; 2]) -> Option<usize> {
        if self.l.is_large() {
            let id = self.tree().step(at)? as usize;
            return (id < self.len).then_some(id);
        }
        let id = usize::try_from(at[0]).ok().filter(|&id| id < self.len)?;
        at[0] += 1;
        Some(id)
    }

    /// Looks for `key`.
    #[inline]
    pub(super) fn seek(&self, key: Key<'_>) -> Result<Seek, CollError> {
        if self.l.is_large() {
            let hash = key.hash()?;
            let found = table::find(self.table(), hash, |id| key.same(self.key(id as usize)))?;
            return Ok(Seek {
                found: found.map(|id| id as usize),
                at: hash,
            });
        }
        let (mut lo, mut hi) = (0, self.len);
        let mut found = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            match key.order(self.key(mid))? {
                Ordering::Greater => lo = mid + 1,
                Ordering::Less => hi = mid,
                Ordering::Equal => {
                    found = Some(mid);
                    break;
                }
            }
        }
        Ok(Seek {
            found,
            at: lo as u32,
        })
    }
}

/// What a search for a key found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Seek {
    /// The entry that holds the key.
    pub(super) found: Option<usize>,
    /// What the search leaves for whoever adds the key: in a small map the
    /// place where it belongs, in a large one its hash.
    pub(super) at: u32,
}

/// A map with a single holder, or one being built.
pub(super) struct BodyMut<'m>(Body<'m>);

/// One array of a map's parts, to write.
#[derive(Clone, Copy)]
struct Array {
    part: Part,
    /// The array, and its bitmap if the part has one.
    slots: *mut u8,
    bits: *mut u64,
}

impl<'m> BodyMut<'m> {
    /// Access to the map at `obj`.
    ///
    /// # Safety
    ///
    /// `obj` is a map's block that nothing else reads or changes for `'m`.
    #[inline]
    pub(super) unsafe fn new(obj: NonNull<ObjHeader>) -> BodyMut<'m> {
        // SAFETY: as stated.
        BodyMut(unsafe { Body::read(obj) })
    }

    /// Makes the fresh block at `obj` an empty map of layout `l`.
    ///
    /// # Safety
    ///
    /// `obj` is a block of the size of `l`, zeroed after its header, that
    /// nothing else refers to.
    pub(super) unsafe fn init(obj: NonNull<ObjHeader>, l: &Layout) -> BodyMut<'m> {
        // SAFETY: a map's block has both words. Zero indexes are empty ones.
        unsafe {
            l.write(obj);
            BodyMut::new(obj)
        }
    }

    /// The map, read.
    #[inline]
    pub(super) fn read(&self) -> &Body<'m> {
        &self.0
    }

    /// Writes the number of entries.
    ///
    /// # Safety
    ///
    /// The first `len` entries are written, and the rest of their slots are
    /// zero.
    pub(super) unsafe fn set_len(&mut self, len: usize) {
        debug_assert!(len <= self.0.l.cap);
        self.0.len = len;
        // SAFETY: the header is live.
        unsafe { self.0.obj.as_ref() }.aux.set(len as u32);
    }

    #[inline]
    fn keys(&self) -> Array {
        let l = &self.0.l;
        Array {
            part: l.shape.key,
            slots: self.0.at(l.keys),
            bits: self.0.at(l.key_bits).cast(),
        }
    }

    #[inline]
    fn values(&self) -> Array {
        let l = &self.0.l;
        Array {
            part: l.shape.value,
            slots: self.0.at(l.values),
            bits: self.0.at(l.value_bits).cast(),
        }
    }

    /// Both arrays.
    #[inline]
    fn arrays(&self) -> [Array; 2] {
        [self.keys(), self.values()]
    }

    /// Writes an entry over slots that hold nothing. The length stays the
    /// caller's to write.
    ///
    /// # Safety
    ///
    /// `id` is below the capacity, its slots are zero, and the key and the
    /// value may be held where the map's types stand and live as long as the
    /// map.
    pub(super) unsafe fn put(&mut self, id: usize, key: Value<'_>, value: Value<'_>) {
        debug_assert!(id < self.0.l.cap);
        // SAFETY: as stated.
        unsafe {
            self.keys().put(id, key);
            self.values().put(id, value);
        }
    }

    /// Writes a value over that of entry `id`, and returns the old one.
    ///
    /// # Safety
    ///
    /// As [`BodyMut::put`], but `id` is an entry of the map.
    #[inline]
    pub(super) unsafe fn swap_value<'r>(&mut self, id: usize, value: Value<'r>) -> Value<'r> {
        debug_assert!(id < self.0.len);
        // SAFETY: as stated; the slot is cleared before it is written.
        unsafe {
            let old = self.values().take(id);
            self.values().put(id, value);
            old
        }
    }

    /// The slot of the value of entry `id`, where values are references.
    pub(super) fn value_slot(&mut self, id: usize) -> Option<*mut Option<NonNull<ObjHeader>>> {
        assert!(id < self.0.len, "an entry past the last");
        let v = self.values();
        // SAFETY: the slot of an entry lies in the block.
        v.part
            .is_ref()
            .then(|| unsafe { v.slots.add(id * 8) }.cast())
    }

    /// Opens a place at `at` among the entries, which moves those from there
    /// on up by one. The length stays the caller's to write.
    ///
    /// # Safety
    ///
    /// `at` ≤ the length < the capacity.
    pub(super) unsafe fn open(&mut self, at: usize) {
        for a in self.arrays() {
            // SAFETY: as stated.
            unsafe { a.open(at, self.0.len) };
        }
    }

    /// Takes entry `at` out, moving those after it down by one.
    ///
    /// # Safety
    ///
    /// `at` is below the length, and what the entry holds lives for `'r`.
    pub(super) unsafe fn close<'r>(&mut self, at: usize) -> (Value<'r>, Value<'r>) {
        let len = self.0.len;
        // SAFETY: as stated.
        unsafe {
            let entry = (self.keys().take(at), self.values().take(at));
            for a in self.arrays() {
                a.close(at, len);
            }
            self.set_len(len - 1);
            entry
        }
    }

    /// Takes entry `id` out and puts the last one in its place. The indexes
    /// stay the caller's to change.
    ///
    /// # Safety
    ///
    /// As [`BodyMut::close`].
    pub(super) unsafe fn swap_out<'r>(&mut self, id: usize) -> (Value<'r>, Value<'r>) {
        let last = self.0.len - 1;
        // SAFETY: as stated: the slots of `id` are free once its entry is
        // taken, and so are those of `last` once they are copied.
        unsafe {
            let entry = (self.keys().take(id), self.values().take(id));
            if id != last {
                for a in self.arrays() {
                    a.copy(a, last, id, 1);
                    a.clear(last);
                }
            }
            self.set_len(last);
            entry
        }
    }

    /// Copies entries `from..from + n` of `src` to entries `to..to + n`,
    /// whose slots are zero: the bytes, without a count of what they name.
    ///
    /// # Safety
    ///
    /// `src` is another map of the same shape; the entries lie below its
    /// length and within this map's capacity.
    pub(super) unsafe fn copy_entries(&mut self, src: &Body<'_>, from: usize, to: usize, n: usize) {
        debug_assert!(self.0.l.shape == src.l.shape);
        // SAFETY: only read from: `Array` of a map that is not ours.
        let theirs = BodyMut(Body { ..*src });
        for (a, b) in self.arrays().into_iter().zip(theirs.arrays()) {
            // SAFETY: as stated.
            unsafe { a.copy(b, from, to, n) };
        }
    }

    /// Takes a count of everything that the entries refer to.
    ///
    /// # Safety
    ///
    /// The slots of the first `len` entries name live objects, or null.
    pub(super) unsafe fn retain(&self, len: usize) {
        for a in self.arrays().into_iter().filter(|a| a.part.is_ref()) {
            for id in 0..len {
                // SAFETY: slot `id` lies in the block, and what it names is
                // live.
                unsafe {
                    let slot = a.slots.cast::<Option<NonNull<ObjHeader>>>().add(id);
                    if let Some(o) = slot.read() {
                        o.as_ref().retain();
                    }
                }
            }
        }
    }

    /// The indexes of a large map.
    #[inline]
    pub(super) fn indexes(&mut self) -> (Tree<'_>, &mut [Bucket]) {
        assert!(self.0.l.is_large(), "a small map has no indexes");
        let l = &self.0.l;
        // SAFETY: a large map's block holds the three at these offsets,
        // 8-aligned and apart, in a form for which every bit pattern is a
        // value; `self` is borrowed for as long as they are.
        unsafe {
            (
                Tree {
                    meta: &mut *self.0.at(l.indexes).cast::<Meta>(),
                    nodes: core::slice::from_raw_parts_mut(
                        self.0.at(l.nodes()).cast::<Node>(),
                        tree::nodes(l.cap),
                    ),
                },
                core::slice::from_raw_parts_mut(
                    self.0.at(l.table()).cast::<Bucket>(),
                    table::buckets(l.cap),
                ),
            )
        }
    }
}

impl Array {
    /// Writes `v` over a slot that is zero.
    ///
    /// # Safety
    ///
    /// Slot `i` is in the array of a map with one holder, zero with a clear
    /// bit, and may hold `v`.
    unsafe fn put(self, i: usize, v: Value<'_>) {
        // SAFETY: as stated.
        unsafe {
            let p = self.slots.add(i * self.part.width());
            match v {
                Value::Obj(o) => p.cast::<*mut ObjHeader>().write(o.into_raw().as_ptr()),
                Value::Scalar(s) => {
                    write_scalar(p, self.part.storage(), s);
                    if self.part.has_bits() {
                        let w = self.bits.add(i / 64);
                        w.write(w.read() | 1 << (i % 64));
                    }
                }
                Value::Null | Value::Void => {}
            }
        }
    }

    /// Reads slot `i` out and clears it.
    ///
    /// # Safety
    ///
    /// Slot `i` lies in the array of a map held once and holds a value of
    /// its part; an object lives for `'r`.
    unsafe fn take<'r>(self, i: usize) -> Value<'r> {
        // SAFETY: as stated; the count that the slot held moves to the
        // caller.
        let v = unsafe {
            let p = self.slots.add(i * self.part.width());
            if self.part.is_ref() {
                match NonNull::new(p.cast::<*mut ObjHeader>().read()) {
                    Some(o) => Value::Obj(Owned::from_raw(o)),
                    None => Value::Null,
                }
            } else if self.part.has_bits() && self.bits.add(i / 64).read() >> (i % 64) & 1 == 0 {
                Value::Null
            } else {
                Value::Scalar(read_scalar(p, self.part.kind()))
            }
        };
        // SAFETY: as above.
        unsafe { self.clear(i) };
        v
    }

    /// Makes slot `i` zero, with a clear bit.
    ///
    /// # Safety
    ///
    /// Slot `i` lies in the array of a map held once, and any count it held
    /// has moved out.
    unsafe fn clear(self, i: usize) {
        let w = self.part.width();
        // SAFETY: as stated.
        unsafe {
            ptr::write_bytes(self.slots.add(i * w), 0, w);
            if self.part.has_bits() {
                let p = self.bits.add(i / 64);
                p.write(p.read() & !(1 << (i % 64)));
            }
        }
    }

    /// Copies slots `from..from + n` of `src` to `to..to + n`.
    ///
    /// # Safety
    ///
    /// Two arrays of one part, or one array and two ranges apart; `self` is
    /// of a map held once.
    unsafe fn copy(self, src: Array, from: usize, to: usize, n: usize) {
        let w = self.part.width();
        // SAFETY: as stated.
        unsafe {
            ptr::copy_nonoverlapping(src.slots.add(from * w), self.slots.add(to * w), n * w);
            if self.part.has_bits() {
                copy_bits(src.bits, from, self.bits, to, n);
            }
        }
    }

    /// Moves slots `at..len` up by one and clears slot `at`.
    ///
    /// # Safety
    ///
    /// The array is of a map held once, with room for slot `len`.
    unsafe fn open(self, at: usize, len: usize) {
        let w = self.part.width();
        // SAFETY: as stated; the content of slot `at` has moved.
        unsafe {
            let p = self.slots.add(at * w);
            ptr::copy(p, p.add(w), (len - at) * w);
            if self.part.has_bits() {
                open_bit(self.bits, at, len);
            }
            self.clear(at);
        }
    }

    /// Moves slots `at + 1..len` down by one, over slot `at`, and clears the
    /// last.
    ///
    /// # Safety
    ///
    /// The array is of a map held once, and `at` < `len`; any count that
    /// slot `at` held has moved out.
    unsafe fn close(self, at: usize, len: usize) {
        let w = self.part.width();
        // SAFETY: as stated; the content of the last slot has moved.
        unsafe {
            let p = self.slots.add(at * w);
            ptr::copy(p.add(w), p, (len - at - 1) * w);
            if self.part.has_bits() {
                copy_bits(self.bits, at + 1, self.bits, at, len - at - 1);
            }
            self.clear(len - 1);
        }
    }
}

/// Checks a map's own rules, for tests ([`crate::coll::testing`]).
pub(super) fn check(v: Val<'_>) -> Result<(), String> {
    let map = Body::of(v).map_err(|e| e.to_string())?;
    let (len, l) = (map.len, map.l);
    if len > l.cap {
        return Err(format!("{len} entries in room for {}", l.cap));
    }
    // Keys ascend, by the order that everything else uses too.
    let mut at = [0; 2];
    let mut seen = 0;
    let mut before = None;
    while let Some(id) = map.step(&mut at) {
        let key = map.key_item(id);
        if let Some(before) = before {
            let order = cmp::cmp(&OwnerBodies, before, key).map_err(|e| e.to_string())?;
            if order != Ordering::Less {
                return Err(format!("key {seen} does not come after the one before it"));
            }
        }
        before = Some(key);
        seen += 1;
        let found = map.seek(map.key(id)).map_err(|e| e.to_string())?.found;
        if found != Some(id) {
            return Err(format!(
                "a search for the key of entry {id} finds {found:?}"
            ));
        }
    }
    if seen != len || map.step(&mut at).is_some() {
        return Err(format!("an iteration of {seen} entries in a map of {len}"));
    }
    if l.is_large() {
        map.tree().check(len)?;
        for (image, id) in map.tree().walk() {
            if map.key(id as usize).image() != image {
                return Err(format!("entry {id} has another image in the tree"));
            }
        }
        let mut ids = vec![false; len];
        for (id, hash) in table::entries(map.table()) {
            match ids.get_mut(id as usize) {
                Some(seen) if !*seen => *seen = true,
                _ => {
                    return Err(format!(
                        "the table has entry {id} twice, or no such entry is"
                    ));
                }
            }
            if map.key(id as usize).hash() != Ok(hash) {
                return Err(format!("entry {id} has another hash in the table"));
            }
        }
        if ids.contains(&false) {
            return Err("the table lacks an entry".to_owned());
        }
    }
    // What holds no value is zero: unused slots, and null ones.
    for (part, array, bits) in [
        (l.shape.key, l.keys, l.key_bits),
        (l.shape.value, l.values, l.value_bits),
    ] {
        for id in 0..l.cap {
            let used = id < len && map.has(part, bits, id);
            if part.has_bits() && id >= len && map.has(part, bits, id) {
                return Err(format!("the unused slot {id} has its bit set"));
            }
            let w = part.width();
            // SAFETY: slot `id`, below the capacity, lies in the block, whose
            // every byte is initialised.
            let slot = unsafe { core::slice::from_raw_parts(map.at(array + id * w), w) };
            if !used && slot.iter().any(|&b| b != 0) {
                return Err(format!("slot {id} holds no value and is not zero"));
            }
        }
    }
    Ok(())
}
