use rustc_hash::FxHashMap;
use std::any::Any;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use crate::env::Env;
use crate::gc;
use ryo_compiler::ast::Block;

// ── GcCell: zero-cost Mutex replacement for single-threaded runtime ─────────
//
// The ryo server runs on a single-threaded tokio `LocalSet`. All `Value`
// access is confined to that thread, so real Mutex locking is pure overhead.
// GcCell wraps UnsafeCell with a Mutex-compatible API (`.lock().unwrap()`)
// so every call site works unchanged, but the cost drops from ~25ns to ~0ns.

pub struct GcCell<T> {
    inner: UnsafeCell<T>,
    frozen: Cell<bool>,
}

// SAFETY: Values are only accessed from a single-threaded LocalSet.
// The existing `unsafe impl Send/Sync for Value` already asserts this.
unsafe impl<T> Send for GcCell<T> {}
unsafe impl<T> Sync for GcCell<T> {}

impl<T: fmt::Debug> fmt::Debug for GcCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let val = unsafe { &*self.inner.get() };
        f.debug_tuple("GcCell").field(val).finish()
    }
}

impl<T> GcCell<T> {
    #[inline(always)]
    pub fn new(val: T) -> Self {
        GcCell {
            inner: UnsafeCell::new(val),
            frozen: Cell::new(false),
        }
    }

    /// API-compatible with `Mutex::lock()` so `.lock().unwrap()` works unchanged.
    /// Returns a guard with read/write access (used for both reads and legacy writes).
    #[inline(always)]
    pub fn lock(&self) -> Result<GcCellGuard<'_, T>, GcPoisonError> {
        Ok(GcCellGuard(&self.inner))
    }

    /// Mutable access that respects the frozen flag.
    /// Returns `Err` if this cell has been frozen (e.g. server state).
    #[inline(always)]
    pub fn lock_mut(&self) -> Result<GcCellGuard<'_, T>, GcFrozenError> {
        if self.frozen.get() {
            return Err(GcFrozenError);
        }
        Ok(GcCellGuard(&self.inner))
    }

    /// Mark this cell as frozen. Once frozen, `lock_mut()` will always fail.
    #[inline(always)]
    pub fn freeze(&self) {
        self.frozen.set(true);
    }

    /// Returns true if this cell is frozen.
    #[inline(always)]
    pub fn is_frozen(&self) -> bool {
        self.frozen.get()
    }

    /// Direct mutable access (no guard). Used in Drop path.
    #[inline(always)]
    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }
}

/// RAII guard for `GcCell`, drop-in replacement for `MutexGuard`.
pub struct GcCellGuard<'a, T>(&'a UnsafeCell<T>);

impl<T> std::ops::Deref for GcCellGuard<'_, T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        unsafe { &*self.0.get() }
    }
}

impl<T> std::ops::DerefMut for GcCellGuard<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

impl<T: fmt::Debug> fmt::Debug for GcCellGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<T> Drop for GcCellGuard<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        // intentional no-op: exists so explicit `drop(guard)` doesn't trigger clippy::drop_non_drop
    }
}

// SAFETY: GcCell and its guard are only accessed from one thread at a time.
// In the parallel execution model each worker owns an independent Executor clone,
// so there is never concurrent access to the same GcCell from multiple threads.
// This mirrors the existing `unsafe impl Send/Sync for Value`.
unsafe impl<T> Send for GcCellGuard<'_, T> {}
unsafe impl<T> Sync for GcCellGuard<'_, T> {}

/// Placeholder error type — never produced, but lets `.lock().unwrap()` compile.
#[derive(Debug)]
pub struct GcPoisonError;

/// Error returned when attempting to mutate a frozen GcCell (e.g. server state).
#[derive(Debug)]
pub struct GcFrozenError;

impl fmt::Display for GcFrozenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Cannot mutate: value belongs to immutable server state. Use a Store for mutable shared data"
        )
    }
}

/// Shared reference-counted string, used as map keys.
pub type RcStr = Arc<str>;

// ── Tier 3: HashMap pool ────────────────────────────────────────────────────
//
// Thread-local pool of cleared-but-capacity-bearing HashMaps.  When a
// `Heap::Map` is dropped the backing HashMap is returned to the pool instead
// of being deallocated, so the next `Value::map()` can reuse the allocation.

const MAX_MAP_POOL: usize = 64;
const MAX_SMALL_VEC_POOL: usize = 128;

thread_local! {
    static MAP_POOL: std::cell::RefCell<Vec<FxHashMap<RcStr, Value>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static SMALL_VEC_POOL: std::cell::RefCell<Vec<Vec<(RcStr, Value)>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[inline]
fn take_pooled_small_vec() -> Vec<(RcStr, Value)> {
    SMALL_VEC_POOL
        .with(|pool| pool.borrow_mut().pop())
        .unwrap_or_default()
}

// ── Small-map optimisation: Vec for ≤8 entries, HashMap above ───────────────

const SMALL_MAP_MAX: usize = 8;

/// A map that uses a flat `Vec` for small sizes (≤8 entries) and promotes to
/// `HashMap` when it grows beyond that threshold.  Eliminates SipHash overhead
/// for the common 3-field response maps.
#[derive(Debug)]
pub enum RyoMap {
    Small(Vec<(RcStr, Value)>),
    Large(FxHashMap<RcStr, Value>),
}

impl RyoMap {
    #[inline]
    pub fn new() -> Self {
        RyoMap::Small(Vec::new())
    }

    #[inline]
    pub fn with_capacity(n: usize) -> Self {
        if n <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            if v.capacity() < n {
                v.reserve(n - v.capacity());
            }
            RyoMap::Small(v)
        } else {
            RyoMap::Large(FxHashMap::with_capacity_and_hasher(n, Default::default()))
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            RyoMap::Small(v) => v.len(),
            RyoMap::Large(m) => m.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        match self {
            RyoMap::Small(v) => v.is_empty(),
            RyoMap::Large(m) => m.is_empty(),
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            RyoMap::Small(v) => {
                for (k, val) in v {
                    if k.as_ref() == key {
                        return Some(val);
                    }
                }
                None
            }
            RyoMap::Large(m) => m.get(key),
        }
    }

    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    #[inline]
    pub fn insert(&mut self, key: RcStr, value: Value) {
        match self {
            RyoMap::Small(v) => {
                for (k, existing) in v.iter_mut() {
                    if k.as_ref() == key.as_ref() {
                        *existing = value;
                        return;
                    }
                }
                if v.len() >= SMALL_MAP_MAX {
                    let mut map =
                        FxHashMap::with_capacity_and_hasher(v.len() + 1, Default::default());
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    map.insert(key, value);
                    *self = RyoMap::Large(map);
                } else {
                    v.push((key, value));
                }
            }
            RyoMap::Large(m) => {
                m.insert(key, value);
            }
        }
    }

    /// Insert a key that is guaranteed to be absent (skips the duplicate scan).
    /// Calling this with a key that already exists is safe but may produce a map
    /// with duplicate entries in the Small variant — only call when the key is
    /// provably new (e.g. struct field initialisation where each field name is
    /// unique by construction).
    #[inline]
    pub fn insert_new(&mut self, key: RcStr, value: Value) {
        match self {
            RyoMap::Small(v) => {
                if v.len() >= SMALL_MAP_MAX {
                    let mut map =
                        FxHashMap::with_capacity_and_hasher(v.len() + 1, Default::default());
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    map.insert(key, value);
                    *self = RyoMap::Large(map);
                } else {
                    v.push((key, value));
                }
            }
            RyoMap::Large(m) => {
                m.insert(key, value);
            }
        }
    }

    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        match self {
            RyoMap::Small(v) => {
                if v.len() + additional > SMALL_MAP_MAX {
                    let mut map = FxHashMap::with_capacity_and_hasher(
                        v.len() + additional,
                        Default::default(),
                    );
                    for (k, val) in v.drain(..) {
                        map.insert(k, val);
                    }
                    *self = RyoMap::Large(map);
                } else {
                    v.reserve(additional);
                }
            }
            RyoMap::Large(m) => m.reserve(additional),
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        match self {
            RyoMap::Small(v) => v.clear(),
            RyoMap::Large(m) => m.clear(),
        }
    }

    #[inline]
    pub fn iter(&self) -> RyoMapIter<'_> {
        match self {
            RyoMap::Small(v) => RyoMapIter::Small(v.iter()),
            RyoMap::Large(m) => RyoMapIter::Large(m.iter()),
        }
    }

    #[inline]
    pub fn remove(&mut self, key: &str) {
        match self {
            RyoMap::Small(v) => {
                if let Some(pos) = v.iter().position(|(k, _)| k.as_ref() == key) {
                    v.remove(pos);
                }
            }
            RyoMap::Large(m) => {
                m.remove(key);
            }
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &RcStr> + '_ {
        self.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> + '_ {
        self.iter().map(|(_, v)| v)
    }
}

impl Clone for RyoMap {
    fn clone(&self) -> Self {
        match self {
            RyoMap::Small(v) => RyoMap::Small(v.clone()),
            RyoMap::Large(m) => RyoMap::Large(m.clone()),
        }
    }
}

impl PartialEq for RyoMap {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        self.iter().all(|(k, v)| other.get(k.as_ref()) == Some(v))
    }
}

impl Eq for RyoMap {}

impl Default for RyoMap {
    fn default() -> Self {
        RyoMap::new()
    }
}

impl From<HashMap<RcStr, Value>> for RyoMap {
    fn from(m: HashMap<RcStr, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m);
            RyoMap::Small(v)
        } else {
            let mut fx = FxHashMap::with_capacity_and_hasher(m.len(), Default::default());
            for (k, v) in m {
                fx.insert(k, v);
            }
            RyoMap::Large(fx)
        }
    }
}

impl From<FxHashMap<RcStr, Value>> for RyoMap {
    #[inline]
    fn from(m: FxHashMap<RcStr, Value>) -> Self {
        if m.len() <= SMALL_MAP_MAX {
            let mut v = take_pooled_small_vec();
            v.extend(m);
            RyoMap::Small(v)
        } else {
            RyoMap::Large(m)
        }
    }
}

// ── RyoMap iterators ────────────────────────────────────────────────────────

pub enum RyoMapIter<'a> {
    Small(std::slice::Iter<'a, (RcStr, Value)>),
    Large(std::collections::hash_map::Iter<'a, RcStr, Value>),
}

impl<'a> Iterator for RyoMapIter<'a> {
    type Item = (&'a RcStr, &'a Value);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RyoMapIter::Small(it) => it.next().map(|(k, v)| (k, v)),
            RyoMapIter::Large(it) => it.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            RyoMapIter::Small(it) => it.size_hint(),
            RyoMapIter::Large(it) => it.size_hint(),
        }
    }
}

pub enum RyoMapIntoIter {
    Small(std::vec::IntoIter<(RcStr, Value)>),
    Large(std::collections::hash_map::IntoIter<RcStr, Value>),
}

impl Iterator for RyoMapIntoIter {
    type Item = (RcStr, Value);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RyoMapIntoIter::Small(it) => it.next(),
            RyoMapIntoIter::Large(it) => it.next(),
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            RyoMapIntoIter::Small(it) => it.size_hint(),
            RyoMapIntoIter::Large(it) => it.size_hint(),
        }
    }
}

impl IntoIterator for RyoMap {
    type Item = (RcStr, Value);
    type IntoIter = RyoMapIntoIter;

    fn into_iter(self) -> Self::IntoIter {
        match self {
            RyoMap::Small(v) => RyoMapIntoIter::Small(v.into_iter()),
            RyoMap::Large(m) => RyoMapIntoIter::Large(m.into_iter()),
        }
    }
}

// ── Request-scoped arena allocator ──────────────────────────────────────────
//
// A per-request bump arena (bumpalo::Bump) that replaces individual Arc<Heap>
// allocations with ~2ns pointer bumps.  Arena values carry ARENA_BIT in the
// NaN-boxed u64 so Clone is a bit-copy (no refcount) and Drop is a no-op.
// At request end, `arena_reset()` runs destructors on contained data (HashMap,
// Vec, String) then frees the arena in bulk.

/// A request-scoped bump arena with a destructor list.
pub(crate) struct RequestArena {
    bump: bumpalo::Bump,
    /// Raw pointers to arena-allocated `Heap` objects that need Drop for their
    /// inner data (HashMap, Vec, String).  The `Heap` enum shell itself lives
    /// in the bump arena and is freed on reset.
    drop_list: Vec<*mut Heap>,
}

impl RequestArena {
    fn new() -> Self {
        RequestArena {
            bump: bumpalo::Bump::new(),
            drop_list: Vec::with_capacity(256),
        }
    }

    #[inline]
    fn alloc(&mut self, heap: Heap) -> *const Heap {
        let ptr: &mut Heap = self.bump.alloc(heap);
        let raw = ptr as *mut Heap;
        self.drop_list.push(raw);
        raw as *const Heap
    }

    fn reset(&mut self) {
        // Phase 1: run destructors on contained data (HashMap/Vec/String)
        // but not the Heap enum shell (arena owns that memory).
        for &ptr in &self.drop_list {
            // SAFETY: each ptr was allocated in this arena and hasn't been
            // freed yet.  drop_in_place runs Heap's Drop (which recycles
            // HashMaps to MAP_POOL and frees Strings/Vecs) then Rust's drop
            // glue for the inner fields.
            unsafe {
                std::ptr::drop_in_place(ptr);
            }
        }
        self.drop_list.clear();
        // Phase 2: free all arena memory in one shot.
        self.bump.reset();
    }
}

thread_local! {
    static REQUEST_ARENA: std::cell::RefCell<RequestArena> =
        std::cell::RefCell::new(RequestArena::new());
    /// When true, `Value::map/str/list` allocate from the arena instead of Arc.
    pub static ARENA_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Reset the thread-local request arena, freeing all arena-allocated Values.
/// Called at the end of each server request.
#[inline]
pub fn arena_reset() {
    REQUEST_ARENA.with(|a| a.borrow_mut().reset());
}

/// Enable arena allocation for the duration of `f`, then reset the arena.
/// Returns `f`'s result, which must not contain arena-backed Values (the
/// caller is responsible for serializing all data before returning).
#[inline]
pub fn with_arena<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    ARENA_ACTIVE.with(|a| a.set(true));
    let result = f();
    ARENA_ACTIVE.with(|a| a.set(false));
    arena_reset();
    result
}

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

/// Result of a shell command execution
#[derive(Debug, Clone)]
pub struct ShellResultData {
    pub ok: bool,
    pub code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// Body source for an upload — either spilled to a temp file on disk or
/// held in memory (fixtures, tiny parts).  Both variants use `Arc` so
/// interpreter-level clones are cheap and the underlying storage is
/// released exactly once on last-drop.
#[derive(Debug, Clone)]
pub enum UploadSource {
    /// Body lives on disk; value holds only the handle.  Dropping the last
    /// `Arc<NamedTempFile>` unlinks the file.  O(1) memory for any file size.
    TempFile(Arc<tempfile::NamedTempFile>),
    /// Body held in memory — used for `upload.fixture({...})` in tests and
    /// very small parts below the spill threshold.
    InMemory(Arc<Vec<u8>>),
}

impl UploadSource {
    /// Open a fresh reader over the full body.  Each call returns an
    /// independent cursor — the caller can stream without interfering
    /// with other clones of the same upload.
    pub fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        match self {
            UploadSource::TempFile(ntf) => {
                let f = ntf.reopen()?;
                Ok(Box::new(f))
            }
            UploadSource::InMemory(bytes) => {
                Ok(Box::new(std::io::Cursor::new(bytes.clone().to_vec())))
            }
        }
    }

    /// Read the full body into memory.  O(n) — callers MUST check the size
    /// against `max_materialize_size` before calling this on user uploads.
    pub fn read_all(&self) -> std::io::Result<Vec<u8>> {
        use std::io::Read;
        match self {
            UploadSource::TempFile(_) => {
                let mut r = self.reader()?;
                let mut buf = Vec::new();
                r.read_to_end(&mut buf)?;
                Ok(buf)
            }
            UploadSource::InMemory(bytes) => Ok((**bytes).clone()),
        }
    }

    /// Absolute path of the backing temp file, if any.
    pub fn temp_path(&self) -> Option<String> {
        match self {
            UploadSource::TempFile(ntf) => Some(ntf.path().to_string_lossy().into_owned()),
            UploadSource::InMemory(_) => None,
        }
    }

    /// Copy the full body into a std::io::Write sink using an 8 KiB buffer.
    /// O(1) memory regardless of file size.
    pub fn copy_to<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<u64> {
        let mut reader = self.reader()?;
        std::io::copy(&mut reader, writer)
    }
}

/// Data backing an `upload` value — one part of a multipart/form-data request.
///
/// The body is accessed through `source`; the value itself is metadata-only
/// and O(1) in size regardless of the payload.
#[derive(Debug, Clone)]
pub struct UploadData {
    /// Sanitized filename from the client.
    pub filename: String,
    /// Raw (unsanitized) filename, if available.
    pub raw_filename: Option<String>,
    /// Client-declared MIME content-type.
    pub content_type: String,
    /// Detected MIME type from sniffing (first 512 bytes).
    pub detected_type: Option<String>,
    /// Total size in bytes.
    pub size: usize,
    /// Body source — temp file or in-memory buffer.
    pub source: UploadSource,
    /// Name of the form field this file came from.
    pub field_name: String,
    /// Whether this is a fixture (in-memory only, no temp file).
    pub is_fixture: bool,
}

impl UploadData {
    /// Path of the backing temp file on disk, if spilled.
    pub fn temp_path(&self) -> Option<String> {
        self.source.temp_path()
    }
}

// Heap object behind a single Arc<Heap>

#[derive(Debug)]
pub enum Heap {
    Str(String),
    Bytes(Vec<u8>),
    Duration(i64),
    List(GcCell<Vec<Value>>),
    Map(GcCell<RyoMap>),
    Response(Response),
    Stream(StreamDef),
    Lambda(LambdaDef),
    LazyStream(LazyStreamDef),
    StructInstance(StructInstance),
    Module(ModuleDef),
    Html(String),
    Resource(ResourceDef),
    Store(StoreHandle),
    ShellResult(ShellResultData),
    Upload(UploadData),
}

impl Clone for Heap {
    fn clone(&self) -> Self {
        match self {
            Heap::List(m) => Heap::List(GcCell::new(m.lock().unwrap().clone())),
            Heap::Map(m) => Heap::Map(GcCell::new(m.lock().unwrap().clone())),
            Heap::StructInstance(si) => Heap::StructInstance(si.clone()),
            Heap::Resource(r) => Heap::Resource(r.clone()),
            Heap::Str(s) => Heap::Str(s.clone()),
            Heap::Bytes(b) => Heap::Bytes(b.clone()),
            Heap::Duration(n) => Heap::Duration(*n),
            Heap::Response(r) => Heap::Response(r.clone()),
            Heap::Stream(s) => Heap::Stream(s.clone()),
            Heap::Lambda(l) => Heap::Lambda(l.clone()),
            Heap::LazyStream(ls) => Heap::LazyStream(ls.clone()),
            Heap::Module(m) => Heap::Module(m.clone()),
            Heap::Html(s) => Heap::Html(s.clone()),
            Heap::Store(s) => Heap::Store(s.clone()),
            Heap::ShellResult(r) => Heap::ShellResult(r.clone()),
            Heap::Upload(u) => Heap::Upload(u.clone()),
        }
    }
}

// ── Tier 3: Reclaim HashMap allocations on drop ─────────────────────

impl Drop for Heap {
    fn drop(&mut self) {
        if let Heap::Map(cell) = self {
            let ryo_map = cell.get_mut();
            ryo_map.clear();
            match ryo_map {
                RyoMap::Large(_) => {
                    MAP_POOL.with(|pool| {
                        if let Ok(mut p) = pool.try_borrow_mut()
                            && p.len() < MAX_MAP_POOL
                        {
                            if let RyoMap::Large(m) = std::mem::take(ryo_map) {
                                p.push(m);
                            }
                        }
                    });
                }
                RyoMap::Small(_) => {
                    SMALL_VEC_POOL.with(|pool| {
                        if let Ok(mut p) = pool.try_borrow_mut()
                            && p.len() < MAX_SMALL_VEC_POOL
                        {
                            if let RyoMap::Small(v) = std::mem::take(ryo_map) {
                                p.push(v);
                            }
                        }
                    });
                }
            }
        }
    }
}

// ── Cycle-collector helpers ─────────────────────────────────────────

impl Heap {
    /// Container types can hold `Value` references and thus participate in cycles.
    #[inline]
    pub fn is_gc_container(&self) -> bool {
        matches!(
            self,
            Heap::List(_) | Heap::Map(_) | Heap::StructInstance(_) | Heap::Resource(_)
        )
    }

    /// Returns true if any child value is itself a GC container.
    /// Leaf containers (no nested containers) skip GC registration (Tier 1).
    #[inline]
    pub fn has_gc_children(&self) -> bool {
        match self {
            Heap::List(m) => {
                let list = m.lock().unwrap();
                list.iter().any(|v| v.is_gc_container_value())
            }
            Heap::Map(m) => {
                let map = m.lock().unwrap();
                map.values().any(|v| v.is_gc_container_value())
            }
            Heap::StructInstance(s) => {
                let fields = s.fields.lock().unwrap();
                fields.values().any(|v| v.is_gc_container_value())
            }
            Heap::Resource(r) => {
                let fields = r.fields.lock().unwrap();
                fields.values().any(|v| v.is_gc_container_value())
            }
            _ => false,
        }
    }

    /// Visit every `Value` reachable from this container (one level deep).
    pub fn trace_gc_refs(&self, visitor: &mut dyn FnMut(&Value)) {
        match self {
            Heap::List(m) => {
                let list = m.lock().unwrap();
                for v in list.iter() {
                    visitor(v);
                }
            }
            Heap::Map(m) => {
                let map = m.lock().unwrap();
                for v in map.values() {
                    visitor(v);
                }
            }
            Heap::StructInstance(s) => {
                let fields = s.fields.lock().unwrap();
                for v in fields.values() {
                    visitor(v);
                }
            }
            Heap::Resource(r) => {
                let fields = r.fields.lock().unwrap();
                for v in fields.values() {
                    visitor(v);
                }
            }
            _ => {}
        }
    }

    /// Clear all `Value` references inside this container, breaking any cycles.
    pub fn clear_gc_refs(&self) {
        match self {
            Heap::List(m) => {
                m.lock().unwrap().clear();
            }
            Heap::Map(m) => {
                m.lock().unwrap().clear();
            }
            Heap::StructInstance(s) => {
                s.fields.lock().unwrap().clear();
            }
            Heap::Resource(r) => {
                r.fields.lock().unwrap().clear();
            }
            _ => {}
        }
    }
}

/// A struct instance: type name + mutable fields.
#[derive(Debug)]
pub struct StructInstance {
    pub type_name: String,
    pub fields: GcCell<RyoMap>,
}

impl Clone for StructInstance {
    fn clone(&self) -> Self {
        StructInstance {
            type_name: self.type_name.clone(),
            fields: GcCell::new(self.fields.lock().unwrap().clone()),
        }
    }
}

/// The kind of OS/runtime resource represented by a [`ResourceDef`].
///
/// Every distinct resource flavour gets its own variant so that dispatch code
/// can use `match` instead of string equality. The [`ResourceKind::as_str`]
/// method provides the canonical display name used in error messages and the
/// `is_type` built-in check.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    // ── Networking ────────────────────────────────────────────────────────────
    Socket,

    // ── File I/O ──────────────────────────────────────────────────────────────
    File,

    // ── HTTP / ORM client stubs ───────────────────────────────────────────────
    HttpClient,
    OrmModel,
    QueryBuilder,

    // ── Mail ──────────────────────────────────────────────────────────────────
    MailNs,
    MailClient,
    MailIncomingNs,
    MailIncomingSource,

    // ── Shell namespace ───────────────────────────────────────────────────────
    ShNs,

    // ── Upload namespace ──────────────────────────────────────────────────────
    UploadNs,

    // ── Duration namespace ────────────────────────────────────────────────────
    DurationNs,

    // ── Config-service ────────────────────────────────────────────────────────
    ConfigServiceNs,
    ConfigServiceClient,

    // ── Telemetry namespaces ──────────────────────────────────────────────────
    TelemetryNsTrace,
    TelemetryNsMetric,
    TelemetryNsLog,

    // ── Telemetry handles ─────────────────────────────────────────────────────
    Span,
    MetricCounter,
    MetricHistogram,
    MetricGauge,

    // ── SQLite ────────────────────────────────────────────────────────────────
    SqliteDatabase,
    SqliteStatement,
    SqliteCursor,
    SqliteTransaction,

    // ── PostgreSQL ────────────────────────────────────────────────────────────
    PgDatabase,
    PgStatement,
    PgCursor,
    PgTransaction,

    // ── MySQL ─────────────────────────────────────────────────────────────────
    MyTransaction,
}

impl ResourceKind {
    /// The canonical string name for this resource kind. Used in display
    /// output and for `is_type` checks from user-land ryo code.
    pub fn as_str(&self) -> &'static str {
        match self {
            ResourceKind::Socket => "Socket",
            ResourceKind::File => "File",
            ResourceKind::HttpClient => "HttpClient",
            ResourceKind::OrmModel => "OrmModel",
            ResourceKind::QueryBuilder => "QueryBuilder",
            ResourceKind::MailNs => "MailNs",
            ResourceKind::MailClient => "MailClient",
            ResourceKind::MailIncomingNs => "MailIncomingNs",
            ResourceKind::MailIncomingSource => "MailIncomingSource",
            ResourceKind::ShNs => "ShNs",
            ResourceKind::UploadNs => "UploadNs",
            ResourceKind::DurationNs => "DurationNs",
            ResourceKind::ConfigServiceNs => "ConfigServiceNs",
            ResourceKind::ConfigServiceClient => "ConfigServiceClient",
            ResourceKind::TelemetryNsTrace => "TelemetryNs_trace",
            ResourceKind::TelemetryNsMetric => "TelemetryNs_metric",
            ResourceKind::TelemetryNsLog => "TelemetryNs_log",
            ResourceKind::Span => "Span",
            ResourceKind::MetricCounter => "MetricCounter",
            ResourceKind::MetricHistogram => "MetricHistogram",
            ResourceKind::MetricGauge => "MetricGauge",
            ResourceKind::SqliteDatabase => "Database",
            ResourceKind::SqliteStatement => "Statement",
            ResourceKind::SqliteCursor => "Cursor",
            ResourceKind::SqliteTransaction => "Transaction",
            ResourceKind::PgDatabase => "PgDatabase",
            ResourceKind::PgStatement => "PgStatement",
            ResourceKind::PgCursor => "PgCursor",
            ResourceKind::PgTransaction => "PgTransaction",
            ResourceKind::MyTransaction => "MyTransaction",
        }
    }
}

impl fmt::Display for ResourceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug)]
pub struct ResourceDef {
    pub kind: ResourceKind,
    pub fields: GcCell<HashMap<RcStr, Value>>, // host, port, connected...
    pub handle: Arc<Mutex<Option<Box<dyn Any + Send>>>>, // the actual OS resource
}

impl Clone for ResourceDef {
    fn clone(&self) -> Self {
        ResourceDef {
            kind: self.kind.clone(),
            fields: GcCell::new(self.fields.lock().unwrap().clone()),
            handle: Arc::clone(&self.handle), // share the underlying resource
        }
    }
}

/// A store instance: shared across worker threads via `Arc`.
/// Store action dispatch is serialized by `op_lock`; read-only queries can run
/// concurrently. The state map itself is protected by a real `std::sync::Mutex`
/// because stores are accessed from multiple OS threads concurrently.
#[derive(Debug, Clone)]
pub struct StoreHandle {
    pub inner: Arc<StoreInner>,
}

/// The shared interior of a store: private state + reference to the AST.
pub struct StoreInner {
    pub name: String,
    /// Allows concurrent queries while actions remain linearizable.
    pub op_lock: tokio::sync::RwLock<()>,
    /// The private state variables, protected by Mutex for cross-thread access.
    pub state: Mutex<HashMap<String, Value>>,
    /// The full store declaration (queries, actions, state_vars for name lookup).
    pub decl: Arc<ryo_compiler::ast::StoreDecl>,
}

impl fmt::Debug for StoreInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StoreInner({})", self.name)
    }
}

/// A loaded module's exported functions: name → fn_index in the FunctionRegistry.
#[derive(Debug, Clone)]
pub struct ModuleDef {
    pub name: String,
    pub members: HashMap<String, usize>,
}

/// A lazy stream definition: captures the AST block and the environment snapshot.
/// When iterated, the block is re-executed, and `emit` yields values one at a time.
#[derive(Clone)]
pub struct StreamDef {
    pub body: Arc<Block>,
    pub env_snapshot: Env,
    /// Snapshot of the enclosing function's local slots (params + lets).
    /// Needed so the stream body can reference outer locals when executed later.
    /// Arc-shared so cloning the StreamDef pays only one atomic bump, not N Value clones.
    pub locals_snapshot: Arc<[Value]>,
}

impl fmt::Debug for StreamDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamDef(<block>)")
    }
}

/// A captured lambda/closure: parameter names + body expression + snapshot
/// of the lexical environment at the point of creation.
#[derive(Clone)]
pub struct LambdaDef {
    pub params: Vec<String>,
    pub body: Arc<ryo_compiler::ast::Expr>,
    pub env_snapshot: Env,
    /// Arc-shared snapshot of enclosing locals so LambdaDef::clone() costs
    /// only one atomic bump rather than N per-Value Arc increments.
    pub locals_snapshot: Arc<[Value]>,
}

impl fmt::Debug for LambdaDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lambda({} params)", self.params.len())
    }
}

/// A single operation in a lazy stream pipeline.
#[derive(Clone, Debug)]
pub enum LazyOp {
    Map(LambdaDef),
    Filter(LambdaDef),
    Each(LambdaDef),
}

/// A lazy stream pipeline: a source value + a chain of map/filter operations.
/// Nothing is computed until materialised by `take`, `collect`, `reduce`, etc.
#[derive(Clone, Debug)]
pub struct LazyStreamDef {
    pub source: Value,
    pub ops: Vec<LazyOp>,
}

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
        let heap = Heap::Str(s.as_ref().to_owned());
        if ARENA_ACTIVE.with(|a| a.get()) {
            Self::from_arena_heap(heap)
        } else {
            Self::from_heap(heap)
        }
    }

    /// Construct an immutable byte-buffer Value from a `Vec<u8>`.
    #[inline]
    pub fn bytes(b: Vec<u8>) -> Self {
        Self::from_heap(Heap::Bytes(b))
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

    /// Extract the raw bytes slice if this is a `bytes` Value.
    #[inline]
    pub fn as_bytes_val(&self) -> Option<&[u8]> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Bytes(b) => Some(b.as_slice()),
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
    pub fn as_bytes_or_upload(&self) -> Option<&[u8]> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    #[inline]
    pub fn list(v: Vec<Value>) -> Self {
        let heap = Heap::List(GcCell::new(v));
        if ARENA_ACTIVE.with(|a| a.get()) {
            Self::from_arena_heap(heap)
        } else {
            Self::from_heap(heap)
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
    pub fn take_pooled_map() -> FxHashMap<RcStr, Value> {
        MAP_POOL
            .with(|pool| pool.borrow_mut().pop())
            .unwrap_or_default()
    }

    /// Take a recycled small-map `Vec` from the thread-local pool.
    /// Falls back to a new empty Vec when the pool is empty.
    #[inline]
    pub fn take_pooled_small_vec() -> Vec<(RcStr, Value)> {
        take_pooled_small_vec()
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
        let ptr = REQUEST_ARENA.with(|a| {
            let mut arena = a.borrow_mut();
            arena.alloc(h)
        });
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
            _ => None,
        }
    }

    #[inline]
    pub fn as_list(&self) -> Option<GcCellGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_list_mut(&self) -> Option<GcCellGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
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

    /// Like `as_list_mut` but checks the frozen flag.
    /// Returns `None` if not a list, `Some(Err)` if frozen, `Some(Ok)` if mutable.
    #[inline]
    pub fn as_list_mut_checked(
        &self,
    ) -> Option<Result<GcCellGuard<'_, Vec<Value>>, GcFrozenError>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock_mut()),
            _ => None,
        }
    }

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
    ) -> Result<GcCellGuard<'_, RyoMap>, GcFrozenError> {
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

pub enum ValueKind<'a> {
    Null,
    Bool(bool),
    Number(f64),
    Duration(i64),
    Str(&'a str),
    Bytes(&'a [u8]),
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
                Heap::Bytes(b) => ValueKind::Bytes(b.as_slice()),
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
            ValueKind::Bytes(b) => format!("<bytes len={}>", b.len()),
            ValueKind::List(list) => {
                let ptr = self.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    return "<circular ref>".into();
                }
                visited.borrow_mut().push(ptr);
                let items: Vec<String> = list.iter().map(|v| v.stringify_inner(visited)).collect();
                visited.borrow_mut().pop();
                format!("[{}]", items.join(", "))
            }
            ValueKind::Map(map) => {
                let ptr = self.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    return "<circular ref>".into();
                }
                visited.borrow_mut().push(ptr);
                let items: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.stringify_inner(visited)))
                    .collect();
                visited.borrow_mut().pop();
                format!("{{{}}}", items.join(", "))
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
                let fields: Vec<String> = s
                    .fields
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.stringify_inner(visited)))
                    .collect();
                visited.borrow_mut().pop();
                format!("{} {{{}}}", s.type_name, fields.join(", "))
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
            ValueKind::StructInstance(s) => {
                // Return a static str for the base type; callers can use as_struct_instance
                // for the specific type name.
                let _ = s;
                "struct"
            }
            ValueKind::Module(_) => "module",
            ValueKind::Html(_) => "html",
            ValueKind::Resource(_) => "resource",
            ValueKind::Store(_) => "store",
            ValueKind::ShellResult(_) => "shell_result",
            ValueKind::Upload(_) => "upload",
        }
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
            // Arc-backed: decrement refcount.
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            unsafe {
                drop(Arc::from_raw(ptr));
            }
        }
        // Arena-backed: no-op — arena owns the memory.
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
            ValueKind::Bytes(b) => write!(f, "Bytes(len={})", b.len()),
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
            (ValueKind::Bytes(a), ValueKind::Bytes(b)) => a == b,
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

// Response

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: String,
    pub redirect_location: Option<String>,
}

impl Response {
    pub fn text<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "text/plain".to_owned(),
            redirect_location: None,
        }
    }

    pub fn json<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "application/json".to_owned(),
            redirect_location: None,
        }
    }

    /// Create a JSON response taking ownership of the body string (zero-copy).
    pub fn json_owned(body: String) -> Self {
        Self {
            status: 200,
            body,
            content_type: "application/json".to_owned(),
            redirect_location: None,
        }
    }

    pub fn redirect<S: AsRef<str>>(location: S) -> Self {
        Self {
            status: 302,
            body: String::new(),
            content_type: "text/plain".to_owned(),
            redirect_location: Some(location.as_ref().to_owned()),
        }
    }

    pub fn not_found() -> Self {
        Self {
            status: 404,
            body: "Not found".to_owned(),
            content_type: "text/plain".to_owned(),
            redirect_location: None,
        }
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
}

/// Runtime type check for optional param annotations.
/// Returns `Ok(())` if the value matches the expected type, or `Err(message)`.
pub fn check_type(
    val: &Value,
    expected: &ryo_compiler::ast::TypeAnnotation,
    param_name: &str,
) -> Result<(), String> {
    use ryo_compiler::ast::TypeAnnotation;

    // null passes for any type (nullable by default)
    if val.is_null() {
        return Ok(());
    }

    let ok = match expected {
        TypeAnnotation::Any => true,
        TypeAnnotation::Str => val.as_str_val().is_some(),
        TypeAnnotation::Bool => val.is_bool(),
        TypeAnnotation::Int => {
            if let Some(n) = val.as_number() {
                n.fract() == 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Float => {
            if let Some(n) = val.as_number() {
                n.fract() != 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Num => val.as_number().is_some(),
        TypeAnnotation::Bytes => val.as_bytes_val().is_some(),
        TypeAnnotation::Array(inner) => {
            if let Some(list) = val.as_list() {
                list.iter()
                    .all(|item| check_type(item, inner, param_name).is_ok())
            } else {
                false
            }
        }
        TypeAnnotation::List => val.as_list().is_some(),
        TypeAnnotation::Map => val.as_map().is_some(),
        TypeAnnotation::Type(_) => val.as_map().is_some(),
        TypeAnnotation::Struct(expected_name) => {
            if let Some(inst) = val.as_struct_instance() {
                inst.type_name == *expected_name
            } else {
                false
            }
        }
        TypeAnnotation::Upload => val.as_upload().is_some(),
    };

    if ok {
        Ok(())
    } else {
        Err(format!(
            "Type error: parameter '{}' expected {}, got {}",
            param_name,
            expected,
            val.type_name()
        ))
    }
}
