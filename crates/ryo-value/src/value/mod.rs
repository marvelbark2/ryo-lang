use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use crate::gc;
use crate::value::map::SMALL_MAP_MAX;

mod arena;
mod bytes;
mod cell;
mod defs;
mod field_store;
mod layout;
mod list;
mod map;
mod response;
mod typing;

pub use arena::{ARENA_ACTIVE, TASK_ARENA, arena_reset, with_arena};
pub use bytes::{ByteSource, RecycledBuffer, RyoBytes};
pub use cell::{GcCell, GcCellGuard, GcFrozenError, GcPoisonError};
pub use field_store::{FieldStore, FieldStoreIter};
pub use layout::StructLayout;
pub use defs::{
    Heap, LambdaDef, LazyOp, LazyStreamDef, ModuleDef, RcStr, ResourceDef, ResourceKind,
    ShellResultData, StoreHandle, StoreInner, StreamDef, StructInstance, UploadData, UploadSource,
};
pub use map::{MapValueKey, RyoMap, RyoMapIntoIter, RyoMapIter};
pub use response::Response;
pub use typing::check_type;

// NaN-boxing bit layout
//
// IEEE-754 double:  [sign:1][exponent:11][mantissa:52]
//
// A quiet NaN has exponent = 0x7FF and mantissa bit 51 set.
// We use the QNAN sentinel (bits 51 and 50 set) so that any
// u64 whose top 16 bits satisfy (bits & QNAN) == QNAN is one of
// our tagged values.  Everything else is a plain f64 number.
//
// Singleton tags (no heap allocation):
//   TAG_NULL  = QNAN | 1
//   TAG_FALSE = QNAN | 2
//   TAG_TRUE  = QNAN | 3
//
// Heap objects (Arc<Heap>, pointer in lower 48 bits):
//   HEAP_BITS = QNAN | SIGN_BIT
//
// Arena heap objects (pointer in lower 48 bits, bit 48 set):
//   HEAP_BITS | ARENA_BIT
//   Bits 48-49 are free (not in QNAN and above PTR_MASK).
//   Bit 48 distinguishes arena-backed (no refcount) from Arc-backed.

const QNAN: u64 = 0x7FFC_0000_0000_0000;
const SIGN_BIT: u64 = 0x8000_0000_0000_0000;

const TAG_NULL: u64 = QNAN | 1;
const TAG_FALSE: u64 = QNAN | 2;
const TAG_TRUE: u64 = QNAN | 3;

const HEAP_BITS: u64 = QNAN | SIGN_BIT;
const PTR_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// Bit 48: marks a heap Value as arena-allocated (no Arc refcount).
const ARENA_BIT: u64 = 1 << 48;

// The NaN-boxed Value (exactly 8 bytes)

#[repr(transparent)]
pub struct Value(u64);

// Constructors

impl Value {
    #[inline(always)]
    pub fn null() -> Self {
        Value(TAG_NULL)
    }

    /// Reconstruct a Value from its raw NaN-boxed u64 bits.
    /// Used by JIT trampolines to convert raw u64 args back into Values.
    #[inline(always)]
    pub fn from_bits(bits: u64) -> Self {
        Value(bits)
    }

    /// Extract the raw NaN-boxed u64 bits of this Value.
    /// Used by JIT trampolines to return Values as raw u64.
    #[inline(always)]
    pub fn to_bits(&self) -> u64 {
        self.0
    }

    #[inline(always)]
    pub fn bool_(b: bool) -> Self {
        Value(if b { TAG_TRUE } else { TAG_FALSE })
    }

    #[inline(always)]
    pub fn number(n: f64) -> Self {
        let bits = n.to_bits();
        if (bits & QNAN) == QNAN {
            Value(f64::NAN.to_bits())
        } else {
            Value(bits)
        }
    }

    #[inline]
    pub fn str<S: AsRef<str>>(s: S) -> Self {
        let s_ref = s.as_ref();
        // Task arena (parallel-IO bodies with discard_emits=true): bump-alloc
        // both the byte content AND the Heap shell into the same per-task
        // arena. Zero global-allocator traffic per string in the hot path.
        if let Some(refr) = arena::try_alloc_str_in_task(s_ref) {
            let heap = Heap::ArenaStr(refr);
            if let Some(ptr) = arena::try_alloc_heap_in_task(heap) {
                let ptr_val = ptr as u64;
                debug_assert_eq!(ptr_val & !PTR_MASK, 0, "arena pointer exceeds 48 bits");
                return Value(HEAP_BITS | ARENA_BIT | ptr_val);
            }
            // Heap-shell alloc failed but bytes already allocated — fall
            // through to standard alloc (the unused bytes will be freed
            // when the task arena drops).
        }
        let heap = Heap::Str(s_ref.to_owned());
        if ARENA_ACTIVE.with(|a| a.get()) {
            Self::from_arena_heap(heap)
        } else {
            Self::from_heap(heap)
        }
    }

    /// Construct a byte-buffer Value from any type that converts to `RyoBytes`.
    ///
    /// The smart `From` impls pick the cheapest variant automatically:
    /// - `Vec<u8>`            → `RyoBytes::Shared`  (zero-copy move into shareable bytes)
    /// - `bytes::Bytes`       → `RyoBytes::Shared`  (arc bump)
    /// - `bytes::BytesMut`    → `RyoBytes::Shared`  (freeze + arc bump)
    /// - `Arc<Mmap>`          → `RyoBytes::Mmap`    (arc bump, OS-paged)
    /// - `RecycledBuffer`     → `RyoBytes::Pooled`  (auto-returns on drop)
    /// - `&'static [u8]`      → `RyoBytes::Static`  (no alloc)
    #[inline]
    pub fn bytes(b: impl Into<RyoBytes>) -> Self {
        Self::from_heap(Heap::Bytes(b.into()))
    }

    /// Construct an immutable byte-buffer Value by copying a borrowed slice.
    /// Copies once into shareable bytes so later clone/slice stays O(1).
    #[inline]
    pub fn bytes_copy(b: &[u8]) -> Self {
        Self::from_heap(Heap::Bytes(RyoBytes::Owned(b.to_vec())))
    }

    /// Construct a Duration Value from nanoseconds.
    #[inline]
    pub fn duration(nanos: i64) -> Self {
        Self::from_heap(Heap::Duration(nanos))
    }

    /// Extract the nanosecond count if this is a Duration value.
    #[inline]
    pub fn as_duration_nanos(&self) -> Option<i64> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Duration(n) => Some(*n),
            _ => None,
        }
    }

    #[inline]
    pub fn as_bytes_buf(&self) -> Option<&RyoBytes> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Bytes(b) => Some(b),
            _ => None,
        }
    }

    /// Construct an upload Value.
    #[inline]
    pub fn upload(data: UploadData) -> Self {
        Self::from_heap(Heap::Upload(data))
    }

    /// Extract the upload data if this is an `upload` Value.
    #[inline]
    pub fn as_upload(&self) -> Option<&UploadData> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Upload(u) => Some(u),
            _ => None,
        }
    }

    /// Borrow the bytes slice when the value is `bytes`.  Per the upload
    /// spec (§4.3) there is no implicit `upload → bytes` coercion — callers
    /// must use `upload.bytes()` or `upload.read_text()` explicitly.
    #[inline]
    pub fn as_bytes_or_upload(&self) -> Option<&RyoBytes> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Bytes(b) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub fn map(m: impl Into<RyoMap>) -> Self {
        let heap = Heap::Map(GcCell::new(m.into()));
        if ARENA_ACTIVE.with(|a| a.get()) {
            Self::from_arena_heap(heap)
        } else {
            Self::from_heap(heap)
        }
    }

    /// Like `Value::map()` but skips the `has_gc_children` scan and GC
    /// registration. Safe ONLY for maps that are known to be ephemeral (used
    /// and dropped within a single scope) with no possibility of reference
    /// cycles — e.g. maps built inline from literals and direct function
    /// results inside `try_direct_call_map_sync`.
    #[inline]
    pub fn map_no_gc(m: impl Into<RyoMap>) -> Self {
        let heap = Heap::Map(GcCell::new(m.into()));
        if ARENA_ACTIVE.with(|a| a.get()) {
            return Self::from_arena_heap(heap);
        }
        let arc = Arc::new(heap);
        let ptr = Arc::into_raw(arc) as u64;
        debug_assert_eq!(ptr & !PTR_MASK, 0, "heap pointer exceeds 48 bits");
        Value(HEAP_BITS | ptr)
    }

    #[inline]
    pub fn response(r: Response) -> Self {
        Self::from_heap(Heap::Response(r))
    }

    #[inline]
    pub fn stream(def: StreamDef) -> Self {
        Self::from_heap(Heap::Stream(def))
    }

    #[inline]
    pub fn lambda(def: LambdaDef) -> Self {
        Self::from_heap(Heap::Lambda(def))
    }

    #[inline]
    pub fn lazy_stream(def: LazyStreamDef) -> Self {
        Self::from_heap(Heap::LazyStream(def))
    }

    #[inline]
    pub fn struct_instance(inst: StructInstance) -> Self {
        Self::from_heap(Heap::StructInstance(inst))
    }

    #[inline]
    pub fn module(def: ModuleDef) -> Self {
        Self::from_heap(Heap::Module(def))
    }

    #[inline]
    pub fn html<S: AsRef<str>>(s: S) -> Self {
        Self::from_heap(Heap::Html(s.as_ref().to_owned()))
    }

    #[inline]
    pub fn resource(def: ResourceDef) -> Self {
        Self::from_heap(Heap::Resource(def))
    }

    #[inline]
    pub fn store(handle: StoreHandle) -> Self {
        Self::from_heap(Heap::Store(handle))
    }

    #[inline]
    pub fn shell_result(data: ShellResultData) -> Self {
        Self::from_heap(Heap::ShellResult(data))
    }

    #[inline]
    pub fn as_shell_result(&self) -> Option<&ShellResultData> {
        if !self.is_heap() {
            return None;
        }
        if let Heap::ShellResult(r) = self.heap_ref() {
            Some(r)
        } else {
            None
        }
    }

    /// Take a recycled `FxHashMap` from the thread-local pool (Tier 3).
    /// Falls back to a new empty map when the pool is empty.
    #[inline]
    pub fn take_pooled_map() -> FxHashMap<MapValueKey, Value> {
        map::take_pooled_map()
    }

    /// Take a recycled small-map `Vec` from the thread-local pool.
    /// Falls back to a new empty Vec when the pool is empty.
    #[inline]
    pub fn take_pooled_small_vec() -> SmallVec<[(MapValueKey, Value); SMALL_MAP_MAX]> {
        map::take_pooled_small_vec()
    }

    #[inline]
    pub fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self.kind(), other.kind()) {
            (ValueKind::Null, ValueKind::Null) => Some(std::cmp::Ordering::Equal),
            (ValueKind::Bool(a), ValueKind::Bool(b)) => a.partial_cmp(&b),
            (ValueKind::Number(a), ValueKind::Number(b)) => a.partial_cmp(&b),
            (ValueKind::Duration(a), ValueKind::Duration(b)) => a.partial_cmp(&b),
            (ValueKind::Str(a), ValueKind::Str(b)) => a.partial_cmp(b),
            _ => None,
        }
    }

    #[inline]
    fn from_heap(h: Heap) -> Self {
        let arc = Arc::new(h);
        // Tier 1: Only register containers that hold nested containers.
        // Leaf containers (e.g. {ok: true, name: "bun"}) skip registration.
        if arc.is_gc_container() && arc.has_gc_children() {
            gc::register(Arc::downgrade(&arc));
        }
        let ptr = Arc::into_raw(arc) as u64;
        debug_assert_eq!(ptr & !PTR_MASK, 0, "heap pointer exceeds 48 bits");
        Value(HEAP_BITS | ptr)
    }

    /// Allocate a Heap object in the thread-local bump arena.
    /// The returned Value carries ARENA_BIT: Clone is a bit-copy, Drop is a
    /// no-op.  The arena owns the memory — freed in bulk by `arena_reset()`.
    #[inline]
    fn from_arena_heap(h: Heap) -> Self {
        let ptr = arena::alloc_heap(h);
        let ptr_val = ptr as u64;
        debug_assert_eq!(ptr_val & !PTR_MASK, 0, "arena pointer exceeds 48 bits");
        Value(HEAP_BITS | ARENA_BIT | ptr_val)
    }
}

// Type predicates

impl Value {
    #[inline(always)]
    pub fn is_null(&self) -> bool {
        self.0 == TAG_NULL
    }

    #[inline(always)]
    pub fn is_number(&self) -> bool {
        (self.0 & QNAN) != QNAN
    }

    #[inline(always)]
    pub fn is_bool(&self) -> bool {
        self.0 == TAG_TRUE || self.0 == TAG_FALSE
    }

    #[inline(always)]
    pub fn is_heap(&self) -> bool {
        (self.0 & HEAP_BITS) == HEAP_BITS
    }

    /// Produce an owned copy from a reference without an explicit `.clone()` call.
    ///
    /// For inline variants (number, bool, null) and arena heap variants this is a
    /// free u64 bit-copy.  For Arc-backed heap variants it increments the strong
    /// reference count, identical to what `Clone` does but named to make the
    /// intent explicit at hot call-sites (env / locals lookup in the evaluator).
    #[inline(always)]
    pub fn copy_ref(&self) -> Value {
        if self.is_heap() && (self.0 & ARENA_BIT) == 0 {
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            // SAFETY: `is_heap()` guarantees ptr came from `Arc::into_raw`.
            unsafe { Arc::increment_strong_count(ptr) };
        }
        Value(self.0)
    }

    /// True if this value is a GC container (Map, List, StructInstance, Resource).
    #[inline]
    pub fn is_gc_container_value(&self) -> bool {
        self.is_heap() && self.heap_ref().is_gc_container()
    }

    /// Register this container with the GC (leaf-container promotion).
    /// Called when a GC-container value is inserted into a previously-leaf container.
    pub fn gc_promote(&self) {
        if !self.is_heap() || (self.0 & ARENA_BIT) != 0 {
            return; // skip arena values — they have no Arc to downgrade
        }
        let ptr = (self.0 & PTR_MASK) as *const Heap;
        // SAFETY: is_heap() guarantees a valid Arc<Heap> pointer.
        // from_raw re-takes ownership; we immediately forget to keep
        // the original refcount intact.  The Weak we create is enough.
        let arc = unsafe { Arc::from_raw(ptr) };
        if arc.is_gc_container() {
            gc::register(Arc::downgrade(&arc));
        }
        std::mem::forget(arc);
    }

    /// Recursively freeze this value and all nested containers.
    /// After freezing, any attempt to mutate through `lock_mut()` will fail.
    /// Used to make server state truly immutable at runtime.
    pub fn deep_freeze(&self) {
        if !self.is_heap() {
            return;
        }
        match self.heap_ref() {
            Heap::List(cell) => {
                if cell.is_frozen() {
                    return; // already frozen — avoid infinite recursion on cycles
                }
                cell.freeze();
                let list = cell.lock().unwrap();
                for v in list.iter() {
                    v.deep_freeze();
                }
            }
            Heap::Map(cell) => {
                if cell.is_frozen() {
                    return;
                }
                cell.freeze();
                let map = cell.lock().unwrap();
                for v in map.values() {
                    v.deep_freeze();
                }
            }
            Heap::StructInstance(si) => {
                if si.fields.is_frozen() {
                    return;
                }
                si.fields.freeze();
                let fields = si.fields.lock().unwrap();
                for v in fields.values() {
                    v.deep_freeze();
                }
            }
            Heap::Resource(r) => {
                if r.fields.is_frozen() {
                    return;
                }
                r.fields.freeze();
                let fields = r.fields.lock().unwrap();
                for v in fields.values() {
                    v.deep_freeze();
                }
            }
            _ => {} // non-container types (Str, Lambda, etc.) are inherently immutable
        }
    }
}

// Safe extractors

impl Value {
    #[inline(always)]
    pub fn as_number(&self) -> Option<f64> {
        if self.is_number() {
            Some(f64::from_bits(self.0))
        } else {
            None
        }
    }

    #[inline(always)]
    /// # Safety
    /// Caller must ensure the Value contains a number (check `is_number()` first).
    pub unsafe fn as_number_unchecked(&self) -> f64 {
        f64::from_bits(self.0)
    }

    #[inline(always)]
    pub fn as_bool(&self) -> Option<bool> {
        match self.0 {
            TAG_TRUE => Some(true),
            TAG_FALSE => Some(false),
            _ => None,
        }
    }

    #[inline(always)]
    fn heap_ref(&self) -> &Heap {
        debug_assert!(self.is_heap(), "heap_ref on non-heap value");
        let ptr = (self.0 & PTR_MASK) as *const Heap;
        unsafe { &*ptr }
    }

    /// Raw pointer to the underlying `Heap` allocation (for the cycle collector).
    #[inline(always)]
    pub fn raw_heap_ptr(&self) -> usize {
        debug_assert!(self.is_heap());
        (self.0 & PTR_MASK) as usize
    }

    #[inline]
    pub fn as_str_val(&self) -> Option<&str> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Str(s) => Some(s.as_str()),
            // SAFETY: ArenaStr is constructed only via task-arena-scoped
            // paths; the arena outlives every read of this Value.
            Heap::ArenaStr(a) => Some(unsafe { a.as_str() }),
            _ => None,
        }
    }

    #[inline]
    pub fn as_map(&self) -> Option<GcCellGuard<'_, RyoMap>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_map_mut(&self) -> Option<GcCellGuard<'_, RyoMap>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    // ── Checked mutation accessors (respect frozen flag) ────────────

    /// Like `as_map_mut` but checks the frozen flag.
    /// Returns `None` if not a map, `Some(Err)` if frozen, `Some(Ok)` if mutable.
    #[inline]
    pub fn as_map_mut_checked(&self) -> Option<Result<GcCellGuard<'_, RyoMap>, GcFrozenError>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m.lock_mut()),
            _ => None,
        }
    }

    /// Mutable access to struct instance fields, respecting frozen flag.
    #[inline]
    pub fn struct_fields_mut_checked(
        inst: &StructInstance,
    ) -> Result<GcCellGuard<'_, FieldStore>, GcFrozenError> {
        inst.fields.lock_mut()
    }

    /// Mutable access to resource fields, respecting frozen flag.
    #[inline]
    pub fn resource_fields_mut_checked(
        res: &ResourceDef,
    ) -> Result<GcCellGuard<'_, HashMap<RcStr, Value>>, GcFrozenError> {
        res.fields.lock_mut()
    }

    #[inline]
    pub fn as_response(&self) -> Option<&Response> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Response(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub fn as_stream(&self) -> Option<&StreamDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Stream(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_lambda(&self) -> Option<&LambdaDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Lambda(l) => Some(l),
            _ => None,
        }
    }

    #[inline]
    pub fn as_lazy_stream(&self) -> Option<&LazyStreamDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::LazyStream(ls) => Some(ls),
            _ => None,
        }
    }

    #[inline]
    pub fn as_struct_instance(&self) -> Option<&StructInstance> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::StructInstance(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_module(&self) -> Option<&ModuleDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Module(m) => Some(m),
            _ => None,
        }
    }

    #[inline]
    pub fn as_html(&self) -> Option<&str> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Html(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_resource(&self) -> Option<&ResourceDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Resource(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub fn as_store(&self) -> Option<&StoreHandle> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Store(s) => Some(s),
            _ => None,
        }
    }
}

// ValueKind for ergonomic pattern matching

#[derive(Debug)]
pub enum ValueKind<'a> {
    Null,
    Bool(bool),
    Number(f64),
    Duration(i64),
    Str(&'a str),
    Bytes(&'a RyoBytes),
    List(GcCellGuard<'a, Vec<Value>>),
    Map(GcCellGuard<'a, RyoMap>),
    Response(&'a Response),
    Stream(&'a StreamDef),
    Lambda(&'a LambdaDef),
    LazyStream(&'a LazyStreamDef),
    StructInstance(&'a StructInstance),
    Module(&'a ModuleDef),
    Html(&'a str),
    Resource(&'a ResourceDef),
    Store(&'a StoreHandle),
    ShellResult(&'a ShellResultData),
    Upload(&'a UploadData),
}

impl Value {
    #[inline]
    pub fn kind(&self) -> ValueKind<'_> {
        if self.is_number() {
            return ValueKind::Number(unsafe { self.as_number_unchecked() });
        }
        match self.0 {
            TAG_NULL => ValueKind::Null,
            TAG_TRUE => ValueKind::Bool(true),
            TAG_FALSE => ValueKind::Bool(false),
            _ => match self.heap_ref() {
                Heap::Str(s) => ValueKind::Str(s.as_str()),
                // SAFETY: arena outlives reads (see `as_str_val`).
                Heap::ArenaStr(a) => ValueKind::Str(unsafe { a.as_str() }),
                Heap::Bytes(b) => ValueKind::Bytes(b),
                Heap::Duration(n) => ValueKind::Duration(*n),
                Heap::List(l) => ValueKind::List(l.lock().unwrap()),
                Heap::Map(m) => ValueKind::Map(m.lock().unwrap()),
                Heap::Response(r) => ValueKind::Response(r),
                Heap::Stream(s) => ValueKind::Stream(s),
                Heap::Lambda(l) => ValueKind::Lambda(l),
                Heap::LazyStream(ls) => ValueKind::LazyStream(ls),
                Heap::StructInstance(si) => ValueKind::StructInstance(si),
                Heap::Module(m) => ValueKind::Module(m),
                Heap::Html(s) => ValueKind::Html(s.as_str()),
                Heap::Resource(r) => ValueKind::Resource(r),
                Heap::Store(s) => ValueKind::Store(s),
                Heap::ShellResult(r) => ValueKind::ShellResult(r),
                Heap::Upload(u) => ValueKind::Upload(u),
            },
        }
    }
}

pub use ryo_core::duration::format_duration;

// Stringify

thread_local! {
    static STRINGIFY_VISITED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

impl Value {
    pub fn stringify(&self) -> String {
        STRINGIFY_VISITED.with(|visited| {
            let is_root = visited.borrow().is_empty();
            let result = self.stringify_inner(visited);
            if is_root {
                visited.borrow_mut().clear();
            }
            result
        })
    }

    fn stringify_inner(&self, visited: &RefCell<Vec<usize>>) -> String {
        match self.kind() {
            ValueKind::Null => "null".into(),
            ValueKind::Bool(b) => b.to_string(),
            ValueKind::Number(n) => n.to_string(),
            ValueKind::Duration(n) => format_duration(n),
            ValueKind::Str(s) => s.to_string(),
            ValueKind::Bytes(b) => format!("<bytes {:?}>", b),
            ValueKind::List(list) => {
                let ptr = self.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    return "<circular ref>".into();
                }
                visited.borrow_mut().push(ptr);
                // Write directly into a single buffer to avoid N intermediate String allocs.
                let mut out = String::with_capacity(64);
                out.push('[');
                let mut first = true;
                for v in list.iter() {
                    if !first {
                        out.push_str(", ");
                    }
                    out.push_str(&v.stringify_inner(visited));
                    first = false;
                }
                out.push(']');
                visited.borrow_mut().pop();
                out
            }
            ValueKind::Map(map) => {
                let ptr = self.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    return "<circular ref>".into();
                }
                visited.borrow_mut().push(ptr);
                // Write directly into a single buffer to avoid N intermediate String allocs.
                let mut out = String::with_capacity(64);
                out.push('{');
                let mut first = true;
                for (k, v) in map.iter() {
                    if !first {
                        out.push_str(", ");
                    }
                    out.push_str(&k.stringify_inner(visited));
                    out.push_str(": ");
                    out.push_str(&v.stringify_inner(visited));
                    first = false;
                }
                out.push('}');
                visited.borrow_mut().pop();
                out
            }
            ValueKind::Response(_) => "<response>".into(),
            ValueKind::Stream(_) => "<stream>".into(),
            ValueKind::Lambda(_) => "<lambda>".into(),
            ValueKind::LazyStream(_) => "<lazy_stream>".into(),
            ValueKind::StructInstance(s) => {
                let ptr = self.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    return "<circular ref>".into();
                }
                visited.borrow_mut().push(ptr);
                // Write directly into a single buffer to avoid N intermediate String allocs.
                let fields_guard = s.fields.lock().unwrap();
                let mut out = String::with_capacity(64);
                out.push_str(s.type_name.as_ref());
                out.push_str(" {");
                let mut first = true;
                for (k, v) in fields_guard.iter() {
                    if !first {
                        out.push_str(", ");
                    }
                    out.push_str(&k.stringify_inner(visited));
                    out.push_str(": ");
                    out.push_str(&v.stringify_inner(visited));
                    first = false;
                }
                out.push('}');
                visited.borrow_mut().pop();
                out
            }
            ValueKind::Module(m) => format!("<module {}>", m.name),
            ValueKind::Html(s) => s.to_string(),
            ValueKind::Resource(r) => format!("<resource {}>", r.kind),
            ValueKind::Store(s) => format!("<store {}>", s.inner.name),
            ValueKind::ShellResult(r) => format!("<shell-result code={}>", r.code),
            ValueKind::Upload(u) => format!("<upload filename={} size={}>", u.filename, u.size),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self.kind() {
            ValueKind::Null => "null",
            ValueKind::Bool(_) => "bool",
            ValueKind::Number(_) => "num",
            ValueKind::Duration(_) => "duration",
            ValueKind::Str(_) => "str",
            ValueKind::Bytes(_) => "bytes",
            ValueKind::List(_) => "list",
            ValueKind::Map(_) => "map",
            ValueKind::Response(_) => "response",
            ValueKind::Stream(_) => "stream",
            ValueKind::Lambda(_) => "lambda",
            ValueKind::LazyStream(_) => "lazy_stream",
            ValueKind::StructInstance(_) => "struct",
            ValueKind::Module(_) => "module",
            ValueKind::Html(_) => "html",
            ValueKind::Resource(_) => "resource",
            ValueKind::Store(_) => "store",
            ValueKind::ShellResult(_) => "shell_result",
            ValueKind::Upload(_) => "upload",
        }
    }
}

// ── Struct field-access ABI (roadmap #3, Move 3b — inline IR) ────────────────
//
// Byte offsets + discriminants for the `Value → Heap::StructInstance →
// FieldStore::Slots → values[slot]` chain, MEASURED from the real in-process
// layout — never hardcoded. `#[repr(u8)]` on `Heap`/`FieldStore` guarantees a
// readable discriminant at offset 0; everything else is probed. The JIT bakes
// these into inlined, *guarded* slot loads (it runs in this same binary, so the
// measured offsets are exact). `struct_abi_walk_matches_real_fields` is the
// safety check that these constants reproduce real field reads.
#[derive(Debug, Clone, Copy)]
pub struct StructAbi {
    /// `Heap` discriminant byte for the `StructInstance` variant.
    pub heap_disc_struct_instance: u8,
    /// `FieldStore` discriminant byte for the `Slots` variant.
    pub fieldstore_disc_slots: u8,
    /// Bytes from a `*Heap` to the contained `FieldStore`.
    pub heap_to_fieldstore: usize,
    /// Bytes from a `*FieldStore` to the `values` `Box<[Value]>` fat pointer;
    /// its first word is the element base pointer.
    pub fieldstore_to_values: usize,
    /// NaN-box mask: a `Value` is heap iff `(bits & heap_bits) == heap_bits`.
    pub heap_bits: u64,
    /// NaN-box pointer mask: `bits & ptr_mask` is the `*Heap`.
    pub ptr_mask: u64,
    /// Size of one slot element (`Value` is `repr(transparent)` u64 = 8).
    pub value_stride: usize,
    /// Signed byte offset of the `GcCell.frozen` flag relative to the
    /// `FieldStore` address (an inline store guards on this for immutability).
    pub frozen_offset: isize,
}

/// Probe the real `Heap`/`FieldStore` layout. Cheap; the JIT calls it once at
/// compile time.
pub fn probe_struct_abi() -> StructAbi {
    use std::sync::Arc;
    // FieldStore::Slots discriminant + `values` offset (intrinsic field offsets,
    // independent of nesting — measured on a standalone value).
    let layout = StructLayout::new(
        Arc::from("__abi_probe__"),
        [Arc::<str>::from("a"), Arc::<str>::from("b")],
    );
    let vals: Box<[Value]> = vec![Value::number(1.0), Value::number(2.0)].into_boxed_slice();
    let fs = FieldStore::from_slots(layout, vals);
    let fs_base = &fs as *const FieldStore as usize;
    let fieldstore_disc_slots = unsafe { *(fs_base as *const u8) };
    let fieldstore_to_values = match &fs {
        FieldStore::Slots { values, .. } => values as *const Box<[Value]> as usize - fs_base,
        FieldStore::Map(_) => unreachable!("from_slots produced a Map"),
    };

    // Heap::StructInstance discriminant + offset to its FieldStore.
    let si = StructInstance {
        type_name: Arc::from("__abi_probe__"),
        fields: GcCell::new(fs),
    };
    let heap = Heap::StructInstance(si);
    let heap_base = &heap as *const Heap as usize;
    let heap_disc_struct_instance = unsafe { *(heap_base as *const u8) };
    let (heap_to_fieldstore, frozen_offset) = match &heap {
        Heap::StructInstance(si) => {
            let frozen_offset = si.fields.probe_frozen_offset();
            let guard = si.fields.lock().unwrap();
            (
                (&*guard as *const FieldStore as usize) - heap_base,
                frozen_offset,
            )
        }
        _ => unreachable!(),
    };

    StructAbi {
        heap_disc_struct_instance,
        fieldstore_disc_slots,
        heap_to_fieldstore,
        fieldstore_to_values,
        heap_bits: HEAP_BITS,
        ptr_mask: PTR_MASK,
        value_stride: std::mem::size_of::<Value>(),
        frozen_offset,
    }
}

#[cfg(test)]
mod struct_abi_tests {
    use super::*;
    use std::sync::Arc;

    /// Safety keystone: reproduce the JIT's inline walk from `StructAbi` on a
    /// freshly-built instance and assert it reads the real field values. If this
    /// passes, the JIT's identical walk is correct; if a layout/offset ever
    /// drifts, this fails loudly instead of corrupting memory at runtime.
    #[test]
    fn struct_abi_walk_matches_real_fields() {
        let abi = probe_struct_abi();
        let layout = StructLayout::new(
            Arc::from("P"),
            [Arc::<str>::from("x"), Arc::<str>::from("y")],
        );
        let vals: Box<[Value]> = vec![Value::number(7.0), Value::number(9.0)].into_boxed_slice();
        let v = Value::struct_instance(StructInstance {
            type_name: Arc::from("P"),
            fields: GcCell::new(FieldStore::from_slots(layout, vals)),
        });
        let heap_ptr = v.raw_heap_ptr() as *const u8;
        unsafe {
            assert_eq!(*heap_ptr, abi.heap_disc_struct_instance, "heap discriminant");
            let fs_ptr = heap_ptr.add(abi.heap_to_fieldstore);
            assert_eq!(*fs_ptr, abi.fieldstore_disc_slots, "fieldstore discriminant");
            let box_word = fs_ptr.add(abi.fieldstore_to_values) as *const *const Value;
            let base = *box_word;
            assert_eq!((*base.add(0)).as_number(), Some(7.0), "slot 0");
            assert_eq!((*base.add(1)).as_number(), Some(9.0), "slot 1");

            // Frozen flag: 0 for a fresh struct; flips to 1 after freezing. This
            // validates the offset the inline store's immutability guard uses.
            let frozen = (fs_ptr as isize + abi.frozen_offset) as *const u8;
            assert_eq!(*frozen, 0, "fresh struct must read not-frozen");
            v.as_struct_instance().unwrap().fields.freeze();
            assert_eq!(*frozen, 1, "frozen flag must read 1 after freeze");
        }
        drop(v);
    }
}

// Clone (manual)

impl Clone for Value {
    #[inline]
    fn clone(&self) -> Self {
        if self.is_heap() && (self.0 & ARENA_BIT) == 0 {
            // Arc-backed: increment refcount.
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            unsafe {
                Arc::increment_strong_count(ptr);
            }
        }
        // Arena-backed or non-heap: just copy bits.
        Value(self.0)
    }
}

// Drop (manual)

impl Drop for Value {
    #[inline]
    fn drop(&mut self) {
        if self.is_heap() && (self.0 & ARENA_BIT) == 0 {
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            // ADD THIS IF STATEMENT:
            if !ptr.is_null() {
                unsafe {
                    drop(Arc::from_raw(ptr));
                }
            }
        }
    }
}

// SAFETY: The ryo runtime is single-threaded (tokio LocalSet).  Heap containers
// use GcCell (UnsafeCell) instead of Mutex — safe because all access is on one
// thread.  ResourceDef.handle still uses real Mutex for async OS handles.
unsafe impl Send for Value {}
unsafe impl Sync for Value {}

// Debug

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            ValueKind::Null => write!(f, "Null"),
            ValueKind::Bool(b) => write!(f, "Bool({b})"),
            ValueKind::Number(n) => write!(f, "Number({n})"),
            ValueKind::Str(s) => write!(f, "Str({s:?})"),
            ValueKind::Bytes(b) => write!(f, "Bytes({:?})", b),
            ValueKind::List(l) => write!(f, "List({l:?})"),
            ValueKind::Map(m) => write!(f, "Map({m:?})"),
            ValueKind::Response(r) => write!(f, "Response({r:?})"),
            ValueKind::Stream(_) => write!(f, "Stream(<...>)"),
            ValueKind::Lambda(_) => write!(f, "Lambda(<...>)"),
            ValueKind::LazyStream(_) => write!(f, "LazyStream(<...>)"),
            ValueKind::StructInstance(s) => {
                write!(f, "{}({:?})", s.type_name, s.fields)
            }
            ValueKind::Module(m) => write!(f, "Module({})", m.name),
            ValueKind::Html(s) => write!(f, "Html({s:?})"),
            ValueKind::Resource(r) => write!(f, "Resource({})", r.kind),
            ValueKind::Store(s) => write!(f, "Store({})", s.inner.name),
            ValueKind::ShellResult(r) => write!(f, "ShellResult(code={})", r.code),
            ValueKind::Upload(u) => write!(f, "Upload(filename={})", u.filename),
            ValueKind::Duration(n) => write!(f, "Duration({})", format_duration(n)),
        }
    }
}

// PartialEq / Eq / Hash (for memo cache keys)

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        match (self.kind(), other.kind()) {
            (ValueKind::Null, ValueKind::Null) => true,
            (ValueKind::Bool(a), ValueKind::Bool(b)) => a == b,
            (ValueKind::Number(a), ValueKind::Number(b)) => a.to_bits() == b.to_bits(),
            (ValueKind::Duration(a), ValueKind::Duration(b)) => a == b,
            (ValueKind::Str(a), ValueKind::Str(b)) => a == b,
            (ValueKind::Bytes(a), ValueKind::Bytes(b)) => *a == *b,
            (ValueKind::List(a), ValueKind::List(b)) => *a == *b,
            (ValueKind::Lambda(_), ValueKind::Lambda(_)) => false,
            (ValueKind::LazyStream(_), ValueKind::LazyStream(_)) => false,
            (ValueKind::StructInstance(a), ValueKind::StructInstance(b)) => {
                a.type_name == b.type_name && *a.fields.lock().unwrap() == *b.fields.lock().unwrap()
            }
            (ValueKind::Html(a), ValueKind::Html(b)) => a == b,
            (ValueKind::Module(a), ValueKind::Module(b)) => a.name == b.name,
            (ValueKind::Resource(a), ValueKind::Resource(b)) => a.kind == b.kind,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.kind() {
            ValueKind::Null => 0u8.hash(state),
            ValueKind::Bool(b) => {
                1u8.hash(state);
                b.hash(state);
            }
            ValueKind::Number(n) => {
                2u8.hash(state);
                n.to_bits().hash(state);
            }
            ValueKind::Duration(n) => {
                17u8.hash(state);
                n.hash(state);
            }
            ValueKind::Str(s) => {
                3u8.hash(state);
                s.hash(state);
            }
            ValueKind::Bytes(b) => {
                16u8.hash(state);
                b.hash(state);
            }
            ValueKind::List(list) => {
                4u8.hash(state);
                list.len().hash(state);
                for v in list.iter() {
                    v.hash(state);
                }
            }
            ValueKind::Map(_) => 5u8.hash(state),
            ValueKind::Response(_) => 6u8.hash(state),
            ValueKind::Stream(_) => 7u8.hash(state),
            ValueKind::Lambda(_) => 8u8.hash(state),
            ValueKind::LazyStream(_) => 9u8.hash(state),
            ValueKind::StructInstance(s) => {
                10u8.hash(state);
                s.type_name.hash(state);
            }
            ValueKind::Resource(r) => {
                11u8.hash(state);
                r.kind.hash(state);
            }
            ValueKind::Html(s) => {
                12u8.hash(state);
                s.hash(state);
            }
            ValueKind::Module(m) => {
                13u8.hash(state);
                m.name.hash(state);
            }
            ValueKind::Store(s) => {
                14u8.hash(state);
                s.inner.name.hash(state);
            }
            ValueKind::ShellResult(r) => {
                15u8.hash(state);
                r.code.hash(state);
            }
            ValueKind::Upload(u) => {
                16u8.hash(state);
                u.filename.hash(state);
                u.size.hash(state);
            }
        }
    }
}
