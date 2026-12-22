//! Building objects by their layouts.

use core::fmt;
use core::marker::PhantomData;
use core::ptr::NonNull;

use super::native::NativeCx;
use super::val::Owned;
use crate::desc::{Body, DescTable, Kind, TypeDesc};
use crate::layout::{
    BYTES_DATA_OFFSET, BitLoc, FieldLayout, LIST_CAP_OFFSET, ListLayout, MAX_LEN, ObjHeader, Repr,
    Scalar, bytes_size,
};

/// Why a value could not be written.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum WriteError {
    /// The object has no field of that index.
    NoSuchField,
    /// The descriptor's body is not the one the operation builds.
    WrongBody,
    /// A value of the wrong representation or kind for the slot.
    WrongKind,
    /// `null` for a slot that is not nullable.
    NotNullable,
    /// Absent for a field that is not optional.
    NotOptional,
    /// A reference slot, or a result, written twice.
    AlreadySet,
    /// A required field left unset, by index: a reference or a scalar
    /// field that is neither optional nor nullable ([`NewObj::finish`]).
    MissingRequired {
        /// The field's index.
        index: usize,
    },
    /// A list already at its capacity.
    Full,
    /// More than [`MAX_LEN`] bytes or elements.
    TooLong,
    /// Bytes that are not UTF-8 for a `str` or `secret`.
    NotUtf8,
    /// A result written for a call whose result is `void` or `never`.
    NoValue,
    /// An object whose type the slot's static type does not accept
    /// ([`DescTable::accepts`]).
    WrongType,
    /// A reference result put without a static result type
    /// ([`super::NativeCx::result_type`]).
    UnknownType,
    /// One value put for a call that yields an updated receiver and a
    /// value ([`super::Results::put_updated`] puts both).
    ReceiverAndValue,
    /// Arguments that do not match the function's parameters in number.
    Arity {
        /// The number of parameters.
        expected: usize,
        /// The number of arguments given.
        given: usize,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            WriteError::NoSuchField => "no such field",
            WriteError::WrongBody => "the descriptor has another kind of body",
            WriteError::WrongKind => "a value of the wrong kind for the slot",
            WriteError::NotNullable => "null for a slot that is not nullable",
            WriteError::NotOptional => "absent for a field that is not optional",
            WriteError::AlreadySet => "a reference slot or a result written twice",
            WriteError::MissingRequired { .. } => "a required field left unset",
            WriteError::Full => "the list is at its capacity",
            WriteError::TooLong => "longer than 2³¹ − 1",
            WriteError::NotUtf8 => "text that is not UTF-8",
            WriteError::NoValue => "the call yields no value",
            WriteError::WrongType => "an object of a type the slot does not accept",
            WriteError::UnknownType => "a reference result without a static result type",
            WriteError::ReceiverAndValue => {
                "one value for a result of an updated receiver and a value"
            }
            WriteError::Arity { .. } => "a call with the wrong number of arguments",
        };
        f.write_str(s)
    }
}

impl std::error::Error for WriteError {}

/// An object being built: allocated, zeroed, its header written, not yet
/// shared. [`NewObj::finish`] makes it a value.
///
/// Scalars are written directly. A reference is written by giving the
/// object an [`Owned`] count of it, whose type the slot's static type must
/// accept ([`DescTable::accepts`]). A freshly allocated object reads as
/// every field absent or `null` and every scalar zero, but [`NewObj::finish`]
/// refuses an object with a required field never set, scalar or reference:
/// a record value gives every field that is not optional (a zero that
/// nobody wrote is a forgotten field, not a value).
///
/// An object dropped before it is finished gives its count back, and with
/// it every count written into it, exactly as dropping an [`Owned`] does.
pub struct NewObj<'r> {
    ptr: NonNull<ObjHeader>,
    descs: &'r DescTable,
    /// Which fields have been given a scalar value or `null`.
    given: Given,
    /// Invariant in `'r`: the object lives in region `'r`, so it may only
    /// be given counts of objects that live at least as long.
    _region: PhantomData<fn(&'r ObjHeader) -> &'r ObjHeader>,
}

impl<'r> NewObj<'r> {
    /// An object being built at `ptr`.
    ///
    /// # Safety
    ///
    /// `ptr` points to a fresh object of the size its descriptor's layout
    /// gives, zeroed after its header, not reachable from anywhere else,
    /// with provenance over the whole object, in a region that outlives
    /// `'r`; its descriptor belongs to `descs`; for a list, its capacity is
    /// written. The object holds one count, which the caller gives up.
    pub unsafe fn from_raw(ptr: NonNull<ObjHeader>, descs: &'r DescTable) -> NewObj<'r> {
        // SAFETY: the caller's obligation: the header is written and its
        // descriptor lives for 'r.
        let desc = unsafe { ptr.as_ref().desc_ptr().as_ref() };
        let fields = desc.fields_layout().map_or(0, |b| b.fields().len());
        NewObj {
            ptr,
            descs,
            given: Given::new(fields),
            _region: PhantomData,
        }
    }

    /// Allocates a record, row, error or case of `desc` through the context.
    pub fn fields(cx: &mut NativeCx<'_, 'r>, desc: &'r TypeDesc) -> Result<NewObj<'r>, WriteError> {
        match (desc.body(), desc.kind()) {
            (Body::Fields(_), Kind::Closure { .. })
            | (Body::Scalar | Body::Abstract | Body::Bytes | Body::List(_) | Body::Owner, _) => {
                Err(WriteError::WrongBody)
            }
            (Body::Fields(b), _) => {
                let ptr = cx.alloc(desc, b.size() as usize);
                // SAFETY: `Host::alloc` returns a fresh, zeroed object of
                // the layout's size with its header written.
                Ok(unsafe { NewObj::from_raw(ptr, cx.descs()) })
            }
        }
    }

    /// Allocates a closure of environment `desc` for function `function`
    /// (its index in the image's function table, kept in `aux`).
    pub fn closure(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        function: u32,
    ) -> Result<NewObj<'r>, WriteError> {
        let (Body::Fields(b), Kind::Closure { .. }) = (desc.body(), desc.kind()) else {
            return Err(WriteError::WrongBody);
        };
        let ptr = cx.alloc(desc, b.size() as usize);
        // SAFETY: as in `fields`.
        let obj = unsafe { NewObj::from_raw(ptr, cx.descs()) };
        obj.header().aux.set(function);
        Ok(obj)
    }

    /// Allocates a list of `desc` with room for `cap` elements.
    pub fn list(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        cap: usize,
    ) -> Result<NewObj<'r>, WriteError> {
        let Body::List(l) = desc.body() else {
            return Err(WriteError::WrongBody);
        };
        let size = l.size(cap).ok_or(WriteError::TooLong)?;
        let ptr = cx.alloc(desc, size);
        // SAFETY: as in `fields`; the capacity is written next, before the
        // object is used as a list.
        let obj = unsafe { NewObj::from_raw(ptr, cx.descs()) };
        // SAFETY: offset 16 of a list is its 4-aligned `u32` capacity.
        unsafe { obj.at(LIST_CAP_OFFSET).cast::<u32>().write(cap as u32) };
        Ok(obj)
    }

    /// Makes a `str`, `bytes` or `secret` of `desc` holding `data`.
    pub fn byte_string(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        data: &[u8],
    ) -> Result<Owned<'r>, WriteError> {
        if !matches!(desc.body(), Body::Bytes) {
            return Err(WriteError::WrongBody);
        }
        if matches!(desc.kind(), Kind::Str | Kind::Secret) && core::str::from_utf8(data).is_err() {
            return Err(WriteError::NotUtf8);
        }
        let size = bytes_size(data.len()).ok_or(WriteError::TooLong)?;
        let ptr = cx.alloc(desc, size);
        // SAFETY: as in `fields`.
        let obj = unsafe { NewObj::from_raw(ptr, cx.descs()) };
        obj.header().aux.set(data.len() as u32);
        // SAFETY: the object has `size` ≥ 16 + len bytes, and `data` is not
        // part of it (the object is fresh).
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), obj.at(BYTES_DATA_OFFSET), data.len());
        }
        obj.finish()
    }

    fn header(&self) -> &ObjHeader {
        // SAFETY: the object is live and its header written.
        unsafe { self.ptr.as_ref() }
    }

    fn desc(&self) -> &'r TypeDesc {
        // SAFETY: the descriptor lives for 'r (contract of `from_raw`).
        unsafe { self.header().desc_ptr().as_ref() }
    }

    fn at(&self, offset: usize) -> *mut u8 {
        // SAFETY: callers pass offsets inside the object, as its layout
        // gives them.
        unsafe { self.ptr.as_ptr().cast::<u8>().add(offset) }
    }

    fn field(&self, index: usize) -> Result<&'r FieldLayout, WriteError> {
        self.desc()
            .fields_layout()
            .ok_or(WriteError::WrongBody)?
            .field(index)
            .ok_or(WriteError::NoSuchField)
    }

    fn set_bit(&mut self, loc: Option<BitLoc>, on: bool) {
        match loc {
            None => {}
            Some(BitLoc::Aux { bit }) => {
                let a = self.header().aux();
                self.header()
                    .aux
                    .set(if on { a | 1 << bit } else { a & !(1 << bit) });
            }
            Some(BitLoc::Word { offset, bit }) => {
                let p = self.at(offset as usize).cast::<u64>();
                // SAFETY: bitmap words are 8-aligned `u64`s inside the
                // object, which nothing else references yet.
                unsafe {
                    let w = p.read();
                    p.write(if on { w | 1 << bit } else { w & !(1 << bit) });
                }
            }
        }
    }

    fn ptr_at(&self, offset: u32) -> *mut *mut ObjHeader {
        self.at(offset as usize).cast()
    }

    fn write_scalar(&mut self, offset: usize, v: Scalar, kind: crate::layout::ScalarKind) {
        let size = kind.storage().size() as usize;
        let b = v.to_mem(kind.storage());
        // SAFETY: the scalar's bytes lie inside the object.
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), self.at(offset), size) };
    }

    fn zero(&mut self, offset: usize, size: usize) {
        // SAFETY: the bytes lie inside the object.
        unsafe { core::ptr::write_bytes(self.at(offset), 0, size) };
    }

    fn ref_is_set(&self, offset: u32) -> bool {
        // SAFETY: reference slots are 8-aligned pointers inside the object.
        !unsafe { self.ptr_at(offset).read() }.is_null()
    }

    /// Sets scalar field `index`.
    pub fn set_scalar(&mut self, index: usize, v: Scalar) -> Result<(), WriteError> {
        let f = *self.field(index)?;
        let Repr::Scalar(kind) = f.slot.repr else {
            return Err(WriteError::WrongKind);
        };
        if !v.is_of(kind) {
            return Err(WriteError::WrongKind);
        }
        self.write_scalar(f.offset as usize, v, kind);
        self.set_bit(f.value_bit, true);
        self.set_bit(f.present_bit, true);
        self.given.set(index);
        Ok(())
    }

    /// Sets nullable field `index` to `null` (present, for an optional
    /// field).
    pub fn set_null(&mut self, index: usize) -> Result<(), WriteError> {
        let f = *self.field(index)?;
        if !f.slot.nullable {
            return Err(WriteError::NotNullable);
        }
        self.clear(&f)?;
        self.set_bit(f.present_bit, true);
        self.given.set(index);
        Ok(())
    }

    /// Makes optional field `index` absent.
    pub fn set_absent(&mut self, index: usize) -> Result<(), WriteError> {
        let f = *self.field(index)?;
        if !f.optional {
            return Err(WriteError::NotOptional);
        }
        self.clear(&f)?;
        self.set_bit(f.present_bit, false);
        Ok(())
    }

    fn clear(&mut self, f: &FieldLayout) -> Result<(), WriteError> {
        if f.slot.storage().is_ref() {
            if self.ref_is_set(f.offset) {
                return Err(WriteError::AlreadySet);
            }
        } else {
            self.zero(f.offset as usize, f.slot.storage().size() as usize);
            self.set_bit(f.value_bit, false);
        }
        Ok(())
    }

    /// Sets reference field `index` to `v`, whose count moves into the
    /// object. The field's declared type must accept `v`'s descriptor.
    /// On an error `v` is dropped ([`Owned`] says what dropping does).
    pub fn set(&mut self, index: usize, v: Owned<'r>) -> Result<(), WriteError> {
        let f = *self.field(index)?;
        if !f.slot.storage().is_ref() {
            return Err(WriteError::WrongKind);
        }
        if self.ref_is_set(f.offset) {
            return Err(WriteError::AlreadySet);
        }
        let declared = self.desc().field_decls()[index].ty.desc;
        if !self.descs.accepts(declared, v.val().desc()) {
            return Err(WriteError::WrongType);
        }
        let p = v.into_raw().as_ptr();
        // SAFETY: as in `ref_is_set`; the pointer keeps its provenance, and
        // the count it carries is the object's now.
        unsafe { self.ptr_at(f.offset).write(p) };
        self.set_bit(f.present_bit, true);
        Ok(())
    }

    fn list_layout(&self) -> Result<(&'r ListLayout, usize, usize), WriteError> {
        let Body::List(l) = self.desc().body() else {
            return Err(WriteError::WrongBody);
        };
        let len = self.header().aux() as usize;
        // SAFETY: offset 16 of a list is its `u32` capacity.
        let cap = unsafe { self.at(LIST_CAP_OFFSET).cast::<u32>().read() } as usize;
        if len >= cap {
            return Err(WriteError::Full);
        }
        Ok((l, len, cap))
    }

    fn mark_and_grow(&mut self, l: &ListLayout, len: usize, cap: usize, present: bool) {
        if present && l.has_bitmap() {
            let (offset, bit) = l.bit_of(cap, len);
            let p = self.at(offset).cast::<u64>();
            // SAFETY: the bitmap's words lie inside the list.
            unsafe { p.write(p.read() | 1 << bit) };
        }
        debug_assert!(len < MAX_LEN as usize);
        self.header().aux.set(len as u32 + 1);
    }

    /// Appends a scalar element to a list.
    pub fn push_scalar(&mut self, v: Scalar) -> Result<(), WriteError> {
        let (l, len, cap) = self.list_layout()?;
        let Repr::Scalar(kind) = l.elem().repr else {
            return Err(WriteError::WrongKind);
        };
        if !v.is_of(kind) {
            return Err(WriteError::WrongKind);
        }
        self.write_scalar(l.elem_offset(len), v, kind);
        self.mark_and_grow(l, len, cap, true);
        Ok(())
    }

    /// Appends `null` to a list of a nullable element type.
    pub fn push_null(&mut self) -> Result<(), WriteError> {
        let (l, len, cap) = self.list_layout()?;
        if !l.elem().nullable {
            return Err(WriteError::NotNullable);
        }
        self.mark_and_grow(l, len, cap, false);
        Ok(())
    }

    /// Appends a reference element to a list; its count moves into the
    /// list. The element type must accept `v`'s descriptor. On an error `v`
    /// is dropped ([`Owned`] says what dropping does).
    pub fn push(&mut self, v: Owned<'r>) -> Result<(), WriteError> {
        let (l, len, cap) = self.list_layout()?;
        if !l.elem().storage().is_ref() {
            return Err(WriteError::WrongKind);
        }
        let Kind::List { elem } = self.desc().kind() else {
            return Err(WriteError::WrongBody);
        };
        if !self.descs.accepts(elem.desc, v.val().desc()) {
            return Err(WriteError::WrongType);
        }
        let p = v.into_raw().as_ptr();
        // SAFETY: element `len` < capacity is an 8-aligned pointer slot
        // inside the list; the count `p` carries is the list's now.
        unsafe {
            self.at(l.elem_offset(len))
                .cast::<*mut ObjHeader>()
                .write(p)
        };
        self.mark_and_grow(l, len, cap, true);
        Ok(())
    }

    /// Finishes the object: checks that every required field (neither
    /// optional nor nullable) has been set, reference or scalar, and
    /// returns its one count. O(fields). On an error the object is dropped,
    /// which gives back its count and those written into it.
    pub fn finish(mut self) -> Result<Owned<'r>, WriteError> {
        if let Some(b) = self.desc().fields_layout() {
            for (index, f) in b.fields().iter().enumerate() {
                let missing = if f.slot.storage().is_ref() {
                    f.is_required_ref() && !self.ref_is_set(f.offset)
                } else {
                    !f.optional && !f.slot.nullable && !self.given.get(index)
                };
                if missing {
                    return Err(WriteError::MissingRequired { index });
                }
            }
        }
        // The count passes to the caller, so `self` must not give it back:
        // it is forgotten first, and then only `ptr` stands for the count.
        // The heap form of `given` is all else a drop would free.
        self.given = Given::Inline([0; 4]);
        let ptr = self.ptr;
        core::mem::forget(self);
        // SAFETY: the object is complete and well formed for its descriptor
        // (scalars are valid by construction, required references are set,
        // every reference written carried a count and has an accepted
        // type), it is live while its count is held, in a region outliving
        // 'r, and its count of 1 (from `Host::alloc`) is handed over here.
        Ok(unsafe { Owned::from_raw(ptr) })
    }
}

impl Drop for NewObj<'_> {
    /// Gives back the count of an object never finished (D-38).
    fn drop(&mut self) {
        // SAFETY: `self` holds the object's one count (contract of
        // `from_raw`; `finish` forgets `self` before it hands the count
        // on), given up here. What a release reads is initialised at any
        // point of the building: a reference slot not written yet is still
        // the null it was zeroed to, a slot is written only with a count
        // the object then holds, and a list's length counts only the
        // elements pushed.
        unsafe { crate::rc::release_raw(self.ptr) }
    }
}

/// One bit per field of an object being built: inline for up to 256
/// fields (§1.4 asks for 255), on the heap beyond.
enum Given {
    Inline([u64; 4]),
    Heap(Box<[u64]>),
}

impl Given {
    fn new(fields: usize) -> Given {
        if fields <= 256 {
            Given::Inline([0; 4])
        } else {
            Given::Heap(vec![0; fields.div_ceil(64)].into_boxed_slice())
        }
    }

    fn words(&self) -> &[u64] {
        match self {
            Given::Inline(w) => w,
            Given::Heap(w) => w,
        }
    }

    fn set(&mut self, i: usize) {
        let w = match self {
            Given::Inline(w) => &mut w[..],
            Given::Heap(w) => &mut w[..],
        };
        w[i / 64] |= 1 << (i % 64);
    }

    fn get(&self, i: usize) -> bool {
        self.words()[i / 64] & (1 << (i % 64)) != 0
    }
}

impl fmt::Debug for NewObj<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NewObj({:p}: {})", self.ptr, self.desc().name())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::panic::{self, AssertUnwindSafe};
    use std::rc::Rc;

    use super::*;
    use crate::desc::{DescBuilder, DescId, FieldDecl, Ret, TyRef};
    use crate::handle::{self, Resource};
    use crate::region::{Region, RegionHost};

    struct Ids {
        /// `Mixed { n: int, a: str, b: str, c: str?, d?: str }`
        mixed: DescId,
        /// 300 required `str` fields: past the inline `Given`.
        wide: DescId,
        /// `[str]`
        strs: DescId,
        /// A closure over a `str`.
        closure: DescId,
        /// `stream<str>`: a handle.
        stream: DescId,
        /// `[stream<str>]`
        streams: DescId,
    }

    fn table() -> (DescTable, Ids) {
        let mut b = DescBuilder::new();
        let record = |fields: Vec<FieldDecl>| Kind::Record {
            fields: fields.into(),
            row_of: None,
        };
        let text = || TyRef::of(DescId::STR);
        let mixed = b.add(
            "Mixed",
            record(vec![
                FieldDecl::new("n", TyRef::of(DescId::INT)),
                FieldDecl::new("a", text()),
                FieldDecl::new("b", text()),
                FieldDecl::new("c", TyRef::nullable(DescId::STR)),
                FieldDecl::optional("d", text()),
            ]),
        );
        let wide = (0..300).map(|i| FieldDecl::new(format!("f{i}"), text()));
        let wide = b.add("Wide", record(wide.collect()));
        let strs = b.add("[str]", Kind::List { elem: text() });
        let function = b.add(
            "fn() -> str",
            Kind::Function {
                params: Vec::new().into(),
                result: Ret::Value(text()),
            },
        );
        let closure = b.add(
            "fn",
            Kind::Closure {
                function,
                captures: vec![FieldDecl::new("s", text())].into(),
            },
        );
        let stream = b.add("stream<str>", Kind::Stream { item: text() });
        let elem = TyRef::of(stream);
        let streams = b.add("[stream<str>]", Kind::List { elem });
        let ids = Ids {
            mixed,
            wide,
            strs,
            closure,
            stream,
            streams,
        };
        (b.build().unwrap(), ids)
    }

    fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
        let desc = &cx.descs()[DescId::STR];
        NewObj::byte_string(cx, desc, s.as_bytes()).unwrap()
    }

    /// Every kind of object, dropped with nothing written and with some of
    /// its slots written: its own count and the counts it was given go
    /// back, each once, and an object also held elsewhere stays.
    #[test]
    fn an_object_dropped_unfinished_gives_back_its_counts_once() {
        let (descs, ids) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let shared = text(&mut cx, "held");
        let only_shared_is_left = |what: &str| {
            assert_eq!(shared.val().count(), 1, "{what}");
            assert_eq!(shared.val().str(), Some("held"), "{what}");
            assert_eq!(region.stats().live(), 1, "{what}");
        };

        for (id, last) in [(ids.mixed, 2), (ids.wide, 299)] {
            drop(NewObj::fields(&mut cx, &descs[id]).unwrap());
            only_shared_is_left("a record with nothing written");
            let mut o = NewObj::fields(&mut cx, &descs[id]).unwrap();
            // One count held only by the object, and one it shares.
            o.set(1, text(&mut cx, "its own")).unwrap();
            o.set(last, shared.clone()).unwrap();
            assert_eq!(shared.val().count(), 2);
            assert_eq!(region.stats().live(), 3);
            drop(o);
            only_shared_is_left("a record with two of its references written");
        }

        let mut o = NewObj::fields(&mut cx, &descs[ids.mixed]).unwrap();
        o.set_scalar(0, Scalar::Int(-1)).unwrap();
        o.set_null(3).unwrap();
        o.set_absent(4).unwrap();
        drop(o);
        only_shared_is_left("a record with a scalar, null and an absent field");

        let mut o = NewObj::closure(&mut cx, &descs[ids.closure], 7).unwrap();
        o.set(0, shared.clone()).unwrap();
        drop(o);
        only_shared_is_left("a closure");

        for cap in [0, 8] {
            drop(NewObj::list(&mut cx, &descs[ids.strs], cap).unwrap());
            only_shared_is_left("a list with nothing pushed");
        }
        let mut l = NewObj::list(&mut cx, &descs[ids.strs], 8).unwrap();
        l.push(shared.clone()).unwrap();
        l.push(text(&mut cx, "its own")).unwrap();
        l.push(shared.clone()).unwrap();
        assert_eq!(shared.val().count(), 3);
        drop(l);
        only_shared_is_left("a list with three of its eight elements pushed");

        drop(shared);
        assert_eq!(region.stats().live(), 0);
    }

    /// The slots nobody wrote are null even in a block that held another
    /// object of the same size before, so nothing that object referred to
    /// is given back a second time.
    #[test]
    fn an_unfinished_object_in_a_reused_block_finds_no_old_reference() {
        let (descs, ids) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let old = text(&mut cx, "old");

        let mut o = NewObj::fields(&mut cx, &descs[ids.mixed]).unwrap();
        let block = o.ptr;
        for i in 1..5 {
            o.set(i, old.clone()).unwrap();
        }
        drop(o);
        assert_eq!(old.val().count(), 1);
        let o = NewObj::fields(&mut cx, &descs[ids.mixed]).unwrap();
        assert_eq!(o.ptr, block, "the same block again");
        drop(o);
        assert_eq!(old.val().count(), 1);

        let mut l = NewObj::list(&mut cx, &descs[ids.strs], 4).unwrap();
        let block = l.ptr;
        for _ in 0..4 {
            l.push(old.clone()).unwrap();
        }
        drop(l);
        let mut l = NewObj::list(&mut cx, &descs[ids.strs], 4).unwrap();
        assert_eq!(l.ptr, block, "the same block again");
        l.push(old.clone()).unwrap();
        drop(l);
        assert_eq!(old.val().count(), 1);
        drop(old);
        assert_eq!(region.stats().live(), 0);
    }

    #[test]
    fn a_finish_that_is_refused_gives_the_object_back_once() {
        let (descs, ids) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let shared = text(&mut cx, "held");
        for (id, index) in [(ids.mixed, 0), (ids.wide, 0)] {
            let mut o = NewObj::fields(&mut cx, &descs[id]).unwrap();
            o.set(1, shared.clone()).unwrap();
            o.set(2, text(&mut cx, "its own")).unwrap();
            assert_eq!(
                o.finish().unwrap_err(),
                WriteError::MissingRequired { index }
            );
            assert_eq!(shared.val().count(), 1);
            assert_eq!(region.stats().live(), 1);
        }
    }

    // 300 fields, so that `given` is in its heap form: `finish` must free it
    // though it forgets the object. No assertion here can see that memory;
    // the leak check of the `Miri on ryo-rt` job does.
    #[test]
    fn a_finished_object_keeps_its_one_count() {
        let (descs, ids) = table();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let shared = text(&mut cx, "held");
        let mut o = NewObj::fields(&mut cx, &descs[ids.wide]).unwrap();
        for i in 0..300 {
            o.set(i, shared.clone()).unwrap();
        }
        let v = o.finish().unwrap();
        assert_eq!(v.val().count(), 1);
        assert_eq!(shared.val().count(), 301);
        assert_eq!(region.stats().live(), 2);
        drop(v);
        assert_eq!(shared.val().count(), 1);
        drop(shared);
        assert_eq!(region.stats().live(), 0);
    }

    /// A resource that counts how often it is closed, and may panic then.
    struct Counted {
        closed: Rc<Cell<u32>>,
        panics: bool,
    }

    impl Resource for Counted {
        fn close(self: Box<Self>) {
            self.closed.set(self.closed.get() + 1);
            assert!(!self.panics, "closing failed");
        }
    }

    /// A list of handles with room for more, holding one.
    fn unfinished_streams<'r>(
        cx: &mut NativeCx<'_, 'r>,
        handles: &RegionHost<'r>,
        ids: &Ids,
        closed: &Rc<Cell<u32>>,
        panics: bool,
    ) -> NewObj<'r> {
        let descs = cx.descs();
        let closed = closed.clone();
        let resource = Box::new(Counted { closed, panics });
        let h = handle::new_object(handles, &descs[ids.stream], resource).unwrap();
        let mut l = NewObj::list(cx, &descs[ids.streams], 4).unwrap();
        l.push(h).unwrap();
        l
    }

    fn message(p: &(dyn std::any::Any + Send)) -> &str {
        p.downcast_ref::<&str>().copied().unwrap_or("another panic")
    }

    /// A panic between making an object and finishing it: unwinding drops
    /// it, once.
    #[test]
    fn a_panic_before_finish_gives_the_object_back_once() {
        let (descs, ids) = table();
        let region = Region::new();
        let handles = RegionHost::new(&region, &descs);
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let shared = text(&mut cx, "held");
        let closed = Rc::new(Cell::new(0));
        let p = panic::catch_unwind(AssertUnwindSafe(|| {
            let mut o = NewObj::fields(&mut cx, &descs[ids.mixed]).unwrap();
            o.set(1, shared.clone()).unwrap();
            let _l = unfinished_streams(&mut cx, &handles, &ids, &closed, false);
            panic!("while building");
        }))
        .unwrap_err();
        assert_eq!(message(&*p), "while building");
        assert_eq!(closed.get(), 1);
        assert_eq!(shared.val().count(), 1);
        assert_eq!(region.stats().live(), 1);
        assert_eq!(region.open_handles(), 0);
    }

    /// Dropping an unfinished object is the release that dropping an
    /// [`Owned`] is: the same list of a handle whose closing panics, given
    /// up finished and unfinished, closes it once, frees everything and
    /// then resumes the panic.
    #[test]
    fn a_close_that_panics_ends_both_drops_alike() {
        let (descs, ids) = table();
        for finished in [true, false] {
            let region = Region::new();
            let handles = RegionHost::new(&region, &descs);
            let mut host = RegionHost::new(&region, &descs);
            let mut cx = host.cx();
            let closed = Rc::new(Cell::new(0));
            let l = unfinished_streams(&mut cx, &handles, &ids, &closed, true);
            let p = panic::catch_unwind(AssertUnwindSafe(|| {
                if finished {
                    drop(l.finish().unwrap());
                } else {
                    drop(l);
                }
            }))
            .unwrap_err();
            assert_eq!(message(&*p), "closing failed", "finished: {finished}");
            assert_eq!(closed.get(), 1, "finished: {finished}");
            assert_eq!(region.stats().live(), 0, "finished: {finished}");
            assert_eq!(region.open_handles(), 0, "finished: {finished}");
        }
    }

    /// A scope that owns the region unwinds with an object in it, finished
    /// or not: the object goes first, then the region ends. The resource is
    /// closed once, and the panic of its `close` neither replaces the one
    /// under way nor aborts. An object forgotten instead is reclaimed when
    /// the region ends, which closes the resource, once.
    #[test]
    fn a_region_that_ends_while_unwinding_closes_what_an_object_held_once() {
        #[derive(Clone, Copy, PartialEq, Debug)]
        enum Held {
            Unfinished,
            Finished,
            Forgotten,
        }
        let (descs, ids) = table();
        for held in [Held::Unfinished, Held::Finished, Held::Forgotten] {
            let closed = Rc::new(Cell::new(0));
            let p = panic::catch_unwind(AssertUnwindSafe(|| {
                let region = Region::new();
                let handles = RegionHost::new(&region, &descs);
                let mut host = RegionHost::new(&region, &descs);
                let mut cx = host.cx();
                let l = unfinished_streams(&mut cx, &handles, &ids, &closed, true);
                let (_new, _owned) = match held {
                    Held::Unfinished => (Some(l), None),
                    Held::Finished => (None, Some(l.finish().unwrap())),
                    Held::Forgotten => {
                        core::mem::forget(l);
                        (None, None)
                    }
                };
                panic!("the turn failed");
            }))
            .unwrap_err();
            assert_eq!(message(&*p), "the turn failed", "{held:?}");
            assert_eq!(closed.get(), 1, "{held:?}");
        }
    }
}
