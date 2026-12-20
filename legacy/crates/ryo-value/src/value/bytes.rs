use std::ops::{Deref, DerefMut, Range};
use std::sync::{Arc, OnceLock};

static BUFFER_POOL: once_cell::sync::Lazy<crossbeam::queue::ArrayQueue<Vec<u8>>> =
    once_cell::sync::Lazy::new(|| crossbeam::queue::ArrayQueue::new(32));

const VIRTUAL_BYTES_SCAN_CHUNK_SIZE: usize = 64 * 1024;
const VIRTUAL_BYTES_INLINE_WINDOW_SIZE: usize = 256;

pub trait ByteSource: Send + Sync {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn read_exact_at(&self, offset: usize, dst: &mut [u8]) -> Result<(), String>;
    fn slice(&self, range: Range<usize>) -> Arc<dyn ByteSource>;
}

#[derive(Clone)]
pub struct VirtualBytes {
    source: Arc<dyn ByteSource>,
    len: usize,
    materialized: Arc<OnceLock<Box<[u8]>>>,
}

impl VirtualBytes {
    #[inline]
    pub fn new(source: Arc<dyn ByteSource>) -> Self {
        let len = source.len();
        Self {
            source,
            len,
            materialized: Arc::new(OnceLock::new()),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    fn slice(&self, range: Range<usize>) -> Self {
        Self::new(self.source.slice(range))
    }

    fn read_window(&self, range: Range<usize>) -> Result<Vec<u8>, String> {
        if range.start > range.end || range.end > self.len {
            return Err(format!(
                "file-backed bytes window out of bounds: {}..{} > len {}",
                range.start, range.end, self.len
            ));
        }

        let mut out = vec![0u8; range.end - range.start];
        self.source.read_exact_at(range.start, &mut out)?;
        Ok(out)
    }

    fn byte_at(&self, idx: usize) -> Result<Option<u8>, String> {
        if idx >= self.len {
            return Ok(None);
        }
        let mut byte = [0u8; 1];
        self.source.read_exact_at(idx, &mut byte)?;
        Ok(Some(byte[0]))
    }

    fn index_of_byte(&self, needle: u8, start: usize) -> Result<Option<usize>, String> {
        if start >= self.len {
            return Ok(None);
        }

        let mut scratch = [0u8; VIRTUAL_BYTES_SCAN_CHUNK_SIZE];
        let mut pos = start;
        while pos < self.len {
            let to_read = scratch.len().min(self.len - pos);
            self.source.read_exact_at(pos, &mut scratch[..to_read])?;
            if let Some(rel) = memchr::memchr(needle, &scratch[..to_read]) {
                return Ok(Some(pos + rel));
            }
            pos += to_read;
        }

        Ok(None)
    }

    fn materialized(&self) -> &[u8] {
        self.materialized
            .get_or_init(|| {
                self.read_window(0..self.len)
                    .unwrap_or_default()
                    .into_boxed_slice()
            })
            .as_ref()
    }
}

/// A smart wrapper around a Vec<u8> that automatically returns its memory
/// to the global pool when it goes out of scope.
pub struct RecycledBuffer {
    /// The actual memory buffer. Wrapped in Option so we can extract it during Drop.
    data: Option<Vec<u8>>,
    /// The number of valid bytes currently loaded into the buffer.
    /// (The underlying Vec might be 64MB, but a read at the EOF might only fill 12MB).
    valid_len: usize,
}

impl RecycledBuffer {
    /// Acquires a buffer from the pool, or allocates a new one if the pool is empty.
    pub fn acquire(required_capacity: usize) -> Self {
        let mut vec = match BUFFER_POOL.pop() {
            Some(mut recycled) => {
                // If the recycled buffer is too small, grow it.
                // (If it's already 64MB, this does nothing and costs 0 CPU cycles).
                if recycled.capacity() < required_capacity {
                    recycled.reserve(required_capacity - recycled.len());
                }
                recycled
            }
            None => {
                // Pool is empty! Allocate a new one.
                // This hits the OS memory allocator and zeroes the RAM,
                // but it will ONLY happen ~16 times total for the lifespan of the server.
                vec![0; required_capacity]
            }
        };

        // Ensure the Vec's logical length matches the capacity we intend to write to,
        // so we can safely pass it to `std::io::Read` without bounds errors.
        if vec.len() < required_capacity {
            vec.resize(required_capacity, 0);
        }

        Self {
            data: Some(vec),
            valid_len: 0, // 0 bytes are valid until the file read happens
        }
    }

    /// Sets the number of valid bytes after a successful file read.
    pub fn set_valid_len(&mut self, len: usize) {
        assert!(len <= self.data.as_ref().unwrap().len());
        self.valid_len = len;
    }
}

impl Deref for RecycledBuffer {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        // Only expose the valid bytes that were actually read from the file,
        // hiding any leftover garbage data from previous recycles.
        &self.data.as_ref().unwrap()[..self.valid_len]
    }
}

impl DerefMut for RecycledBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.data.as_mut().unwrap()[..self.valid_len]
    }
}

impl AsRef<[u8]> for RecycledBuffer {
    fn as_ref(&self) -> &[u8] {
        self.deref()
    }
}

impl Drop for RecycledBuffer {
    fn drop(&mut self) {
        if let Some(vec) = self.data.take() {
            // Push the 64MB vector back into the pool.
            // If the pool is already at max capacity (32), it drops naturally.
            let _ = BUFFER_POOL.push(vec);
        }
    }
}

pub enum RyoBytes {
    /// 1. Owned: A standard mutable heap allocation.
    ///    Used when the user builds a buffer dynamically (e.g., `let b = bytes.new()`).
    Owned(Vec<u8>),

    /// 2. Shared: Zero-copy, reference-counted bytes (using the `bytes` crate).
    ///    Used when slicing. Slicing this does NOT copy data, it just increments a counter.
    Shared(bytes::Bytes),

    /// 3. Memory Mapped (Mmap): File-backed virtual memory.
    ///    The Arc ensures the Mmap lives as long as any derived slice.
    ///    Deref returns the entire file contents.
    Mmap(Arc<memmap2::Mmap>),

    /// 4. MmapSlice: A zero-copy sub-range of a memory-mapped file.
    ///    Clone is O(1): arc bump + two usize copies.
    MmapSlice {
        mmap: Arc<memmap2::Mmap>,
        /// Pre-computed pointer + length (zero-copy, fast deref)
        ptr: *const u8,
        len: usize,
    },

    /// 5. Pooled: Recycled memory to prevent the OS from zeroing out RAM repeatedly.
    ///    Acquired from a global `deadpool::managed::Pool`.
    Pooled(RecycledBuffer),

    /// 6. Static: Hardcoded binary data in the compiled binary or fixed memory.
    Static(&'static [u8]),

    /// 7. Virtual: A byte window backed by a random-access source.
    ///    Hot methods (`len`, byte `index_of`, `slice`, numeric parsing windows)
    ///    can operate without first materializing the whole window.
    Virtual(VirtualBytes),
}

impl Deref for RyoBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            RyoBytes::Owned(v) => v.as_slice(),
            RyoBytes::Shared(b) => b.as_ref(),
            RyoBytes::Mmap(m) => m.as_ref(),
            RyoBytes::MmapSlice { ptr, len, .. } => unsafe {
                std::slice::from_raw_parts(*ptr, *len)
            },
            RyoBytes::Pooled(p) => p.deref(),
            RyoBytes::Static(s) => s,
            RyoBytes::Virtual(s) => s.materialized(),
        }
    }
}

impl AsRef<[u8]> for RyoBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.deref()
    }
}

impl Clone for RyoBytes {
    /// Clone policy — designed to be cheap on the hot path:
    ///
    /// | Variant   | Cost        | Strategy                                    |
    /// |-----------|-------------|---------------------------------------------|
    /// | Owned     | O(n) copy   | Must copy — no sharing possible             |
    /// | Shared    | O(1) arc    | Atomic ref-count bump                       |
    /// | Mmap      | O(1) arc    | Atomic ref-count bump                       |
    /// | MmapSlice | O(1)        | Arc bump + two usize copies — zero data copy|
    /// | Pooled    | O(n) copy   | Only valid bytes copied → `Shared`          |
    /// | Static    | O(1) copy   | Pointer copy                                |
    /// | Virtual   | O(1) arc    | Source/materialized cache ref-count bump    |
    fn clone(&self) -> Self {
        match self {
            // RyoBytes::Owned(v) => RyoBytes::Owned(v.clone()),
            RyoBytes::Shared(b) => RyoBytes::Shared(b.clone()),
            RyoBytes::Mmap(m) => RyoBytes::Mmap(Arc::clone(m)),
            RyoBytes::MmapSlice { mmap, ptr, len } => {
                eprintln!(
                    "[CLONE] MmapSlice | Arc count: {} | size: {} KB",
                    Arc::strong_count(mmap),
                    len / 1024
                );
                Self::MmapSlice {
                    mmap: Arc::clone(mmap),
                    ptr: *ptr,
                    len: *len,
                }
            }
            RyoBytes::Owned(v) => {
                eprintln!("[CLONE] Owned Vec | size: {} KB ← COPY!", v.len() / 1024);
                Self::Owned(v.clone())
            }
            // Pooled buffers are not ref-counted; promote valid bytes to Shared.
            RyoBytes::Pooled(p) => RyoBytes::Shared(bytes::Bytes::copy_from_slice(p.deref())),
            RyoBytes::Static(s) => RyoBytes::Static(s),
            RyoBytes::Virtual(s) => RyoBytes::Virtual(s.clone()),
        }
    }
}

// SAFETY: RyoBytes is an immutable byte container.
// - Owned/Shared/Static expose read-only byte slices here.
// - Mmap and MmapSlice keep the backing mapping alive via Arc<Mmap>.
// - MmapSlice's raw pointer is derived from that Arc-backed mapping and is
//   never mutated after construction.
// - Pooled buffers own their Vec<u8>; sharing only exposes &[u8] views.
// - Virtual bytes are backed by immutable Send + Sync random-access sources.
unsafe impl Send for RyoBytes {}
unsafe impl Sync for RyoBytes {}

impl PartialEq for RyoBytes {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl Eq for RyoBytes {}

impl std::hash::Hash for RyoBytes {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_ref().hash(state);
    }
}

impl std::fmt::Debug for RyoBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self {
            RyoBytes::Owned(_) => "Owned",
            RyoBytes::Shared(_) => "Shared",
            RyoBytes::Mmap(_) => "Mmap",
            RyoBytes::MmapSlice { .. } => "MmapSlice",
            RyoBytes::Pooled(_) => "Pooled",
            RyoBytes::Static(_) => "Static",
            RyoBytes::Virtual(_) => "Virtual",
        };
        write!(f, "RyoBytes::{tag}(len={})", self.len())
    }
}

impl RyoBytes {
    #[inline]
    pub fn virtual_bytes(source: Arc<dyn ByteSource>) -> Self {
        RyoBytes::Virtual(VirtualBytes::new(source))
    }

    #[inline]
    pub fn is_file_backed(&self) -> bool {
        matches!(
            self,
            RyoBytes::Mmap(_) | RyoBytes::MmapSlice { .. } | RyoBytes::Virtual(_)
        )
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            RyoBytes::Owned(v) => v.len(),
            RyoBytes::Shared(b) => b.len(),
            RyoBytes::Mmap(m) => m.len(),
            RyoBytes::MmapSlice { len, .. } => *len,
            RyoBytes::Pooled(p) => p.len(),
            RyoBytes::Static(s) => s.len(),
            RyoBytes::Virtual(s) => s.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn byte_at(&self, idx: usize) -> Result<Option<u8>, String> {
        match self {
            RyoBytes::Virtual(s) => s.byte_at(idx),
            other => Ok(other.as_ref().get(idx).copied()),
        }
    }

    pub fn index_of_byte(&self, needle: u8, start: usize) -> Result<Option<usize>, String> {
        let start = start.min(self.len());
        match self {
            RyoBytes::Virtual(s) => s.index_of_byte(needle, start),
            other => Ok(memchr::memchr(needle, &other.as_ref()[start..]).map(|pos| start + pos)),
        }
    }

    pub fn index_of_bytes(&self, needle: &[u8], start: usize) -> Result<Option<usize>, String> {
        if needle.is_empty() {
            return Ok(Some(start.min(self.len())));
        }
        if needle.len() == 1 {
            return self.index_of_byte(needle[0], start);
        }

        let start = start.min(self.len());
        match self {
            RyoBytes::Virtual(_) => self.with_window(start..self.len(), |haystack| {
                memchr::memmem::find(haystack, needle).map(|pos| start + pos)
            }),
            other => {
                Ok(memchr::memmem::find(&other.as_ref()[start..], needle).map(|pos| start + pos))
            }
        }
    }

    pub fn with_window<R>(
        &self,
        range: Range<usize>,
        f: impl FnOnce(&[u8]) -> R,
    ) -> Result<R, String> {
        assert!(
            range.start <= range.end,
            "bytes window start {} exceeds end {}",
            range.start,
            range.end
        );
        if range.end > self.len() {
            return Err(format!(
                "bytes window out of bounds: end {} > len {}",
                range.end,
                self.len()
            ));
        }

        match self {
            RyoBytes::Virtual(s) => {
                let len = range.end - range.start;
                if len <= VIRTUAL_BYTES_INLINE_WINDOW_SIZE {
                    let mut scratch = [0u8; VIRTUAL_BYTES_INLINE_WINDOW_SIZE];
                    s.source.read_exact_at(range.start, &mut scratch[..len])?;
                    Ok(f(&scratch[..len]))
                } else {
                    let bytes = s.read_window(range)?;
                    Ok(f(&bytes))
                }
            }
            other => Ok(f(&other.as_ref()[range])),
        }
    }

    /// Zero-copy sub-slice.
    ///
    /// | Variant   | Cost      | Result                                        |
    /// |-----------|-----------|-----------------------------------------------|
    /// | Shared    | O(1) arc  | `Shared` — arc bump, pointer adjust           |
    /// | Mmap      | O(1) arc  | `MmapSlice` — arc bump, record range          |
    /// | MmapSlice | O(1) arc  | `MmapSlice` — arc bump, narrow range          |
    /// | Owned/Pooled/Static | O(n) | `Owned` — copies only the slice bytes  |
    #[inline]
    pub fn slice(&self, range: std::ops::Range<usize>) -> RyoBytes {
        assert!(
            range.start <= range.end,
            "bytes slice start {} exceeds end {}",
            range.start,
            range.end
        );

        match self {
            RyoBytes::Shared(b) => RyoBytes::Shared(b.slice(range)),
            RyoBytes::Mmap(m) => {
                assert!(
                    range.end <= m.len(),
                    "bytes slice out of bounds: end {} > len {}",
                    range.end,
                    m.len()
                );
                RyoBytes::MmapSlice {
                    mmap: Arc::clone(m),
                    ptr: unsafe { m.as_ptr().add(range.start) },
                    len: range.end - range.start,
                }
            }
            RyoBytes::MmapSlice { mmap, ptr, len } => {
                assert!(
                    range.end <= *len,
                    "bytes slice out of bounds: end {} > len {}",
                    range.end,
                    len
                );
                RyoBytes::MmapSlice {
                    mmap: Arc::clone(mmap),
                    ptr: unsafe { ptr.add(range.start) },
                    len: range.end - range.start,
                }
            }
            RyoBytes::Virtual(s) => {
                assert!(
                    range.end <= s.len(),
                    "bytes slice out of bounds: end {} > len {}",
                    range.end,
                    s.len()
                );
                RyoBytes::Virtual(s.slice(range))
            }
            other => RyoBytes::Owned(other[range].to_vec()),
        }
    }
}

impl From<Vec<u8>> for RyoBytes {
    #[inline]
    fn from(v: Vec<u8>) -> Self {
        RyoBytes::Owned(v)
    }
}

impl From<bytes::Bytes> for RyoBytes {
    #[inline]
    fn from(b: bytes::Bytes) -> Self {
        RyoBytes::Shared(b)
    }
}

impl From<bytes::BytesMut> for RyoBytes {
    #[inline]
    fn from(b: bytes::BytesMut) -> Self {
        RyoBytes::Shared(b.freeze())
    }
}

impl From<&'static [u8]> for RyoBytes {
    #[inline]
    fn from(s: &'static [u8]) -> Self {
        RyoBytes::Static(s)
    }
}

impl From<Arc<memmap2::Mmap>> for RyoBytes {
    #[inline]
    fn from(m: Arc<memmap2::Mmap>) -> Self {
        RyoBytes::Mmap(m)
    }
}

impl From<RecycledBuffer> for RyoBytes {
    #[inline]
    fn from(p: RecycledBuffer) -> Self {
        RyoBytes::Pooled(p)
    }
}

#[cfg(test)]
mod tests {
    use super::RyoBytes;
    use std::io::Write;
    use std::sync::Arc;

    #[test]
    fn mmap_slice_subslice_tracks_narrowed_len() {
        let mut file = tempfile::NamedTempFile::new().expect("create temp file");
        file.write_all(b"alpha\nbeta\n").expect("write temp file");
        file.flush().expect("flush temp file");

        let mmap = unsafe {
            memmap2::MmapOptions::new()
                .map(file.as_file())
                .expect("map temp file")
        };
        let mmap = Arc::new(mmap);

        let slice = RyoBytes::MmapSlice {
            mmap: Arc::clone(&mmap),
            ptr: unsafe { mmap.as_ptr().add(6) },
            len: 5,
        };

        let subslice = slice.slice(1..4);

        assert_eq!(subslice.as_ref(), b"eta");
    }

    #[test]
    #[should_panic(expected = "bytes slice out of bounds")]
    fn mmap_slice_subslice_rejects_out_of_bounds_ranges() {
        let mut file = tempfile::NamedTempFile::new().expect("create temp file");
        file.write_all(b"abcdef").expect("write temp file");
        file.flush().expect("flush temp file");

        let mmap = unsafe {
            memmap2::MmapOptions::new()
                .map(file.as_file())
                .expect("map temp file")
        };
        let mmap = Arc::new(mmap);

        let slice = RyoBytes::MmapSlice {
            mmap: Arc::clone(&mmap),
            ptr: unsafe { mmap.as_ptr().add(2) },
            len: 3,
        };

        let _ = slice.slice(0..4);
    }
}
