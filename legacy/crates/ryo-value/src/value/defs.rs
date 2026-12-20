use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use crate::env::Env;
use ryo_compiler::ast::Block;

use super::{FieldStore, GcCell, Response, RyoBytes, RyoMap, Value, map};

/// Shared reference-counted string, used as map keys.
pub type RcStr = Arc<str>;

/// Result of a shell command execution.
#[derive(Debug, Clone)]
pub struct ShellResultData {
    pub ok: bool,
    pub code: i64,
    pub stdout: String,
    pub stderr: String,
}

/// Body source for an upload — either spilled to a temp file on disk or
/// held in memory (fixtures, tiny parts). Both variants use `Arc` so
/// interpreter-level clones are cheap and the underlying storage is
/// released exactly once on last-drop.
#[derive(Debug, Clone)]
pub enum UploadSource {
    /// Body lives on disk; value holds only the handle. Dropping the last
    /// `Arc<NamedTempFile>` unlinks the file. O(1) memory for any file size.
    TempFile(Arc<tempfile::NamedTempFile>),
    /// Body held in memory — used for `upload.fixture({...})` in tests and
    /// very small parts below the spill threshold.
    InMemory(Arc<Vec<u8>>),
}

impl UploadSource {
    /// Open a fresh reader over the full body. Each call returns an
    /// independent cursor — the caller can stream without interfering
    /// with other clones of the same upload.
    pub fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        match self {
            UploadSource::TempFile(ntf) => {
                let file = ntf.reopen()?;
                Ok(Box::new(file))
            }
            UploadSource::InMemory(bytes) => {
                Ok(Box::new(std::io::Cursor::new(bytes.clone().to_vec())))
            }
        }
    }

    /// Read the full body into memory. O(n) — callers MUST check the size
    /// against `max_materialize_size` before calling this on user uploads.
    pub fn read_all(&self) -> std::io::Result<Vec<u8>> {
        use std::io::Read;

        match self {
            UploadSource::TempFile(_) => {
                let mut reader = self.reader()?;
                let mut buf = Vec::new();
                reader.read_to_end(&mut buf)?;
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
    pub filename: String,
    pub raw_filename: Option<String>,
    pub content_type: String,
    pub detected_type: Option<String>,
    pub size: usize,
    pub source: UploadSource,
    pub field_name: String,
    pub is_fixture: bool,
}

impl UploadData {
    /// Path of the backing temp file on disk, if spilled.
    pub fn temp_path(&self) -> Option<String> {
        self.source.temp_path()
    }
}

// Heap object behind a single Arc<Heap>
//
// `#[repr(u8)]` (roadmap #3, Move 3b — inline IR): guarantees a readable u8
// discriminant at offset 0 and a deterministic `repr(C)`-style payload layout, so
// the JIT can inline struct field loads behind a discriminant guard. The exact
// payload offsets are *measured* at runtime by `probe_struct_abi()` (same binary
// as the JIT), never hardcoded. Changing/reordering variants is safe — the probe
// + the layout self-check test track it.
#[derive(Debug)]
#[repr(u8)]
pub enum Heap {
    Str(String),
    Bytes(RyoBytes),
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
    /// Borrowed UTF-8 bytes living in a per-task bumpalo arena. The arena
    /// owns the bytes and frees them in one shot at task end. Lifetime is
    /// the responsibility of the producer — only emit ArenaStr through
    /// paths where the resulting Value cannot outlive the arena scope
    /// (e.g. parallel-IO bodies with `discard_emits=true`). Drop is a
    /// no-op; Clone promotes to owned `Heap::Str` so escapees are safe.
    ArenaStr(ArenaStrRef),
}

/// Send/Sync wrapper around a raw byte pointer + length. Asserts that the
/// memory it points at is safe to share/transfer for the documented arena
/// lifetime (see `Heap::ArenaStr`).
#[derive(Debug, Clone, Copy)]
pub struct ArenaStrRef {
    pub ptr: *const u8,
    pub len: u32,
}

// SAFETY: ArenaStr always points into a bumpalo arena that the producer
// guarantees outlives every Value referencing it. The runtime never lets
// such a Value escape the arena scope (Heap::clone promotes to owned Str).
unsafe impl Send for ArenaStrRef {}
unsafe impl Sync for ArenaStrRef {}

impl ArenaStrRef {
    /// View the borrowed bytes as `&str`. Caller asserts the arena is alive.
    #[inline]
    pub unsafe fn as_str(&self) -> &str {
        // SAFETY: bytes were produced via `bumpalo::Bump::alloc_str` which
        // copies a valid `&str`, so they remain valid UTF-8.
        unsafe {
            std::str::from_utf8_unchecked(std::slice::from_raw_parts(
                self.ptr,
                self.len as usize,
            ))
        }
    }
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
            // Promote arena-borrowed strings to owned `String` on clone so
            // the cloned Heap is independent of arena lifetime.
            Heap::ArenaStr(a) => Heap::Str(unsafe { a.as_str() }.to_owned()),
        }
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        match self {
            Heap::Map(cell) => map::recycle_ryo_map(cell.get_mut()),
            Heap::StructInstance(si) => {
                if let FieldStore::Map(m) = si.fields.get_mut() {
                    map::recycle_ryo_map(m);
                }
            }
            Heap::List(cell) => cell.get_mut().clear(),
            Heap::Resource(r) => r.fields.get_mut().clear(),
            _ => {}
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
    pub type_name: RcStr,
    pub fields: GcCell<FieldStore>,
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
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Socket,
    File,
    HttpClient,
    OrmModel,
    QueryBuilder,
    MailNs,
    MailClient,
    MailIncomingNs,
    MailIncomingSource,
    ShNs,
    UploadNs,
    DurationNs,
    ConfigServiceNs,
    ConfigServiceClient,
    TelemetryNsTrace,
    TelemetryNsMetric,
    TelemetryNsLog,
    Span,
    MetricCounter,
    MetricHistogram,
    MetricGauge,
    SqliteDatabase,
    SqliteStatement,
    SqliteCursor,
    SqliteTransaction,
    PgDatabase,
    PgStatement,
    PgCursor,
    PgTransaction,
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
    pub fields: GcCell<HashMap<RcStr, Value>>,
    pub handle: Arc<Mutex<Option<Box<dyn Any + Send>>>>,
}

impl Clone for ResourceDef {
    fn clone(&self) -> Self {
        ResourceDef {
            kind: self.kind.clone(),
            fields: GcCell::new(self.fields.lock().unwrap().clone()),
            handle: Arc::clone(&self.handle),
        }
    }
}

/// A store instance: shared across worker threads via `Arc`.
#[derive(Debug, Clone)]
pub struct StoreHandle {
    pub inner: Arc<StoreInner>,
}

/// The shared interior of a store: private state + reference to the AST.
pub struct StoreInner {
    pub name: String,
    pub op_lock: tokio::sync::RwLock<()>,
    pub state: Mutex<HashMap<String, Value>>,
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
#[derive(Clone)]
pub struct StreamDef {
    pub body: Arc<Block>,
    pub env_snapshot: Env,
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
    Take(usize),
    /// Native byte-split source op — zero-copy, SIMD-accelerated.
    /// Yields the segments *between* each occurrence of the delimiter byte.
    /// Only generated by `bytes.iter(delimiter)`.
    SplitByte(u8),
}

/// A lazy stream pipeline: a source value + a chain of map/filter operations.
#[derive(Clone, Debug)]
pub struct LazyStreamDef {
    pub source: Value,
    pub ops: Vec<LazyOp>,
}
