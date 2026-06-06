use sqlite::{Connection, State, Type, Value as SqliteValue};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use ryo_value::value::{GcCell, RcStr, ResourceDef, ResourceKind, RyoMap, Value};

// ── Pool / query configuration defaults ───────────────────────
const DEFAULT_POOL_ACQUIRE_TIMEOUT_MS: u64 = 5_000; // 5 seconds before 503
const DEFAULT_QUERY_TIMEOUT_MS: u64 = 30_000; // 30 seconds per query
const DEFAULT_RECONNECT_RETRIES: u32 = 3;
const DEFAULT_RECONNECT_BACKOFF_MS: u64 = 100; // initial backoff, doubles each retry
const DEFAULT_STMT_CACHE_SIZE: usize = 256; // max cached FastStmtHandles per pool

// ── Persistent config-database connections ─────────────────────
// Keyed by config name (e.g. "default", "reports").
// Keeps a single Connection alive so :memory: databases persist.
fn config_connections() -> &'static Mutex<HashMap<String, Arc<Mutex<Connection>>>> {
    static CONNS: OnceLock<Mutex<HashMap<String, Arc<Mutex<Connection>>>>> = OnceLock::new();
    CONNS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_or_open_config_conn(
    config_name: &str,
    db_path: &str,
) -> Result<Arc<Mutex<Connection>>, String> {
    let mut map = config_connections()
        .lock()
        .map_err(|e| format!("config conn lock: {e}"))?;
    if let Some(conn) = map.get(config_name) {
        return Ok(Arc::clone(conn));
    }
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    let arc = Arc::new(Mutex::new(conn));
    map.insert(config_name.to_string(), Arc::clone(&arc));
    Ok(arc)
}

/// Close all persistent config-database connections.
/// Called during server shutdown to release resources.
pub fn close_all_config_connections() {
    if let Ok(mut map) = config_connections().lock() {
        map.clear(); // Drop all Arc<Mutex<Connection>>; connections close when last Arc drops
    }
}

// ── Resource Handles ───────────────────────────────────────────

struct DbPool {
    idle_conns: Arc<Mutex<Vec<Arc<Mutex<Connection>>>>>,
    semaphore: Arc<tokio::sync::Semaphore>,
    path: Arc<str>,
    /// Max time to wait for a pool connection before returning 503.
    acquire_timeout: Duration,
    /// Max time a single query may run before being aborted.
    query_timeout: Duration,
    /// Number of retry attempts on transient SQLite errors.
    reconnect_retries: u32,
    /// Base backoff between reconnect retries (doubles each attempt).
    reconnect_backoff: Duration,
    /// LRU eviction cap for FastStmtHandle caches (per pool).
    stmt_cache_size: usize,
    /// LRU ordered list of prepared statement SQL keys for eviction.
    stmt_cache_keys: Arc<Mutex<VecDeque<String>>>,
}

impl Clone for DbPool {
    fn clone(&self) -> Self {
        Self {
            idle_conns: Arc::clone(&self.idle_conns),
            semaphore: Arc::clone(&self.semaphore),
            path: Arc::clone(&self.path),
            acquire_timeout: self.acquire_timeout,
            query_timeout: self.query_timeout,
            reconnect_retries: self.reconnect_retries,
            reconnect_backoff: self.reconnect_backoff,
            stmt_cache_size: self.stmt_cache_size,
            stmt_cache_keys: Arc::clone(&self.stmt_cache_keys),
        }
    }
}

/// Database handle with a thread-safe connection pool.
struct DbHandle {
    pool: DbPool,
}

/// Statement handle: SQL string + pool reference.
/// No raw pointers — statements are prepared on-the-fly inside `spawn_blocking`.
struct StmtHandle {
    pool: DbPool,
    sql: String,
}

// ── High-performance compiled-statement handle ─────────────────
//
// `FastStmtHandle` owns a dedicated `Connection` and a pre-compiled
// `sqlite3_stmt*`.  On each get/run/all call the statement is simply
// **reset** (`sqlite3_reset`) instead of being re-compiled
// (`sqlite3_prepare_v2`).  Column names are cached as `RcStr` so no
// string allocation happens per-request.

/// Compiled statement pinned to a dedicated connection.
#[allow(dead_code)]
struct FastStmtHandle {
    /// Pre-compiled raw statement pointer.  Valid as long as `_conn` is alive.
    raw_stmt: *mut sqlite::ffi::sqlite3_stmt,
    /// Raw connection pointer – cached for error messages.
    raw_conn: *mut sqlite::ffi::sqlite3,
    /// Keeps the connection alive.  Dropped AFTER `raw_stmt` is finalized.
    _conn: Connection,
    /// Cached column names as reference-counted strings.
    col_names: Vec<RcStr>,
    /// Number of columns (cached from col_names.len()).
    col_count: i32,
    /// Pool reference for `run`/`all`/`cursor` fallback that needs separate connections.
    pool: DbPool,
    /// SQL text kept for error messages and fallback paths.
    sql: String,
}

struct ConfigFastStmt {
    raw_stmt: *mut sqlite::ffi::sqlite3_stmt,
    raw_conn: *mut sqlite::ffi::sqlite3,
    _conn: Connection,
    col_names: Vec<RcStr>,
    col_count: i32,
    sql: String,
}

thread_local! {
    static CONFIG_FAST_STMTS: RefCell<HashMap<String, ConfigFastStmt>> = RefCell::new(HashMap::new());
}

// SAFETY: FastStmtHandle is only used from a single-threaded tokio LocalSet.
// The raw pointers are never shared across threads.
unsafe impl Send for FastStmtHandle {}

impl Drop for FastStmtHandle {
    fn drop(&mut self) {
        // Finalize the compiled statement before the connection closes.
        unsafe {
            sqlite::ffi::sqlite3_finalize(self.raw_stmt);
        }
        // `_conn` drops here naturally, closing the database handle.
    }
}

impl Drop for ConfigFastStmt {
    fn drop(&mut self) {
        unsafe {
            sqlite::ffi::sqlite3_finalize(self.raw_stmt);
        }
    }
}

/// Apply performance PRAGMAs to a connection.
fn apply_perf_pragmas(conn: &Connection) {
    let _ = conn.execute("PRAGMA journal_mode=WAL");
    let _ = conn.execute("PRAGMA synchronous=NORMAL");
    let _ = conn.execute("PRAGMA busy_timeout=5000");
    let _ = conn.execute("PRAGMA mmap_size=268435456"); // 256 MB mmap
    let _ = conn.execute("PRAGMA cache_size=-64000"); // 64 MB page cache
    let _ = conn.execute("PRAGMA temp_store=MEMORY");
}

/// Cursor: rows pre-fetched asynchronously in one batch.
struct CursorHandle {
    rows: VecDeque<RyoMap>,
}

// ── Send-safe Bridge Types ─────────────────────────────────────

/// Parameter extracted from ryo Value before entering a blocking task.
#[derive(Clone)]
enum SqlParam {
    Integer(i64),
    Float(f64),
    Text(String),
    Null,
}

/// Column value returned from a blocking task.
enum SqlVal {
    Integer(i64),
    Float(f64),
    Text(String),
    Null,
}

impl SqlVal {
    fn into_value(self) -> Value {
        match self {
            SqlVal::Integer(n) => Value::number(n as f64),
            SqlVal::Float(n) => Value::number(n),
            SqlVal::Text(s) => Value::str(&s),
            SqlVal::Null => Value::null(),
        }
    }
}

type SendRow = Vec<(String, SqlVal)>;

// ── Dispatcher ─────────────────────────────────────────────────

pub async fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__sqlite_open" => Some(sqlite_open(args).await),
        "__sqlite_close" => sqlite_close(args),
        "__sqlite_prepare" => sqlite_prepare(args),
        "__sqlite_finalize" => sqlite_finalize(args),
        "__sqlite_run" => Some(sqlite_run(args).await),
        "__sqlite_get" => Some(sqlite_get(args).await),
        "__sqlite_all" => Some(sqlite_all(args).await),

        "__sqlite_cursor" => Some(sqlite_open_cursor(args).await),
        "__sqlite_step" => sqlite_step(args),
        "__sqlite_cursor_close" => sqlite_close_cursor(args),
        _ => None,
    }
}

// ── Helpers ────────────────────────────────────────────────────

/// Run a blocking closure on Tokio's blocking threadpool when available,
/// otherwise execute synchronously (e.g. during tests without a Tokio runtime).
///
/// `DrainGcOnDrop` wraps `f` so the GEN0/GEN1 `Weak`s registered by every
/// `Value::map(row_to_map(...))` get swept on the SAME blocking thread that
/// allocated them. Without it, the dispatch-end `collect_if_needed` on the
/// tokio worker only sees the worker's empty registry, the blocking-pool
/// thread's grows unbounded across requests, and RSS pins (multi-GB after a
/// few seconds of `/users/{id}`-style ORM load with cached selects).
/// See `ryo_value::gc::DrainGcOnDrop` doc + `[[project_gc_drive_sites]]`.
async fn run_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::spawn_blocking(move || {
            let _drain = ryo_value::gc::DrainGcOnDrop;
            f()
        })
        .await
        .map_err(|e| format!("Task join error: {}", e))?,
        Err(_) => f(),
    }
}

fn extract_params(param_val: &Value) -> Result<Vec<SqlParam>, String> {
    let list = param_val
        .as_list()
        .ok_or_else(|| "Expected a list of parameters".to_string())?;
    Ok(list
        .iter()
        .map(|v| {
            if let Some(n) = v.as_number() {
                if n.fract() == 0.0 && n.is_finite() {
                    SqlParam::Integer(n as i64)
                } else {
                    SqlParam::Float(n)
                }
            } else if let Some(s) = v.as_str_val() {
                SqlParam::Text(s.to_string())
            } else if let Some(b) = v.as_bool() {
                SqlParam::Integer(b as i64)
            } else {
                SqlParam::Null
            }
        })
        .collect())
}

fn bind_params(stmt: &mut sqlite::Statement, params: &[SqlParam]) -> Result<(), String> {
    for (i, p) in params.iter().enumerate() {
        let idx = i + 1;
        let result = match p {
            SqlParam::Integer(n) => stmt.bind((idx, *n)),
            SqlParam::Float(n) => stmt.bind((idx, *n)),
            SqlParam::Text(s) => stmt.bind((idx, s.as_str())),
            SqlParam::Null => stmt.bind((idx, SqliteValue::Null)),
        };
        result.map_err(|e| format!("Failed to bind param {}: {}", i, e))?;
    }
    Ok(())
}

fn read_row_send(stmt: &sqlite::Statement, col_names: &[String]) -> SendRow {
    col_names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let val = match stmt.column_type(i) {
                Ok(Type::Integer) => SqlVal::Integer(stmt.read::<i64, _>(i).unwrap_or(0)),
                Ok(Type::Float) => SqlVal::Float(stmt.read::<f64, _>(i).unwrap_or(0.0)),
                Ok(Type::String) => SqlVal::Text(stmt.read::<String, _>(i).unwrap_or_default()),
                _ => SqlVal::Null, // Null, Binary, or error
            };
            (name.clone(), val)
        })
        .collect()
}

fn send_row_to_map(row: SendRow) -> RyoMap {
    let mut map = RyoMap::with_capacity(row.len());
    for (name, val) in row {
        map.insert_new(Arc::from(name.as_str()), val.into_value());
    }
    map
}

fn get_pool(res: &ResourceDef) -> Result<DbPool, String> {
    let borrow = res.handle.lock().unwrap();
    let any = borrow
        .as_ref()
        .ok_or_else(|| "Database connection is closed".to_string())?;
    let db = any
        .downcast_ref::<DbHandle>()
        .ok_or_else(|| "Resource is not a Database".to_string())?;
    Ok(db.pool.clone())
}

fn get_stmt_parts(res: &ResourceDef) -> Result<(DbPool, String), String> {
    let borrow = res.handle.lock().unwrap();
    let any = borrow
        .as_ref()
        .ok_or_else(|| "Statement has been finalized".to_string())?;
    let h = any
        .downcast_ref::<StmtHandle>()
        .ok_or_else(|| "Resource is not a Statement".to_string())?;
    Ok((h.pool.clone(), h.sql.clone()))
}

// ── Inline fast-path helpers ──────────────────────────────────
//
// For microsecond-level SQLite queries, `spawn_blocking` adds 100-500µs of
// cross-thread scheduling overhead that completely dominates the actual query.
// These helpers try to acquire a connection synchronously and execute inline.
// If the pool is exhausted (all connections busy), callers fall back to the
// existing async `spawn_blocking` path.

/// Try to grab a semaphore permit + idle connection without awaiting.
/// Returns `None` when the pool is exhausted (caller should fall back to async).
fn acquire_conn_sync(
    pool: &DbPool,
) -> Option<(tokio::sync::OwnedSemaphorePermit, Arc<Mutex<Connection>>)> {
    let permit = pool.semaphore.clone().try_acquire_owned().ok()?;
    let conn = pool.idle_conns.lock().ok()?.pop()?;
    // No wait (immediate acquire) — record checkout with zero wait (#43).
    ryo_metrics::pool_idle_taken();
    ryo_metrics::pool_checkout(Duration::ZERO);
    Some((permit, conn))
}

/// Return a connection to the idle pool (counterpart of `acquire_conn_sync`).
fn return_conn(
    pool: &DbPool,
    conn: Arc<Mutex<Connection>>,
    _permit: tokio::sync::OwnedSemaphorePermit,
) {
    if let Ok(mut idle) = pool.idle_conns.lock() {
        idle.push(conn);
    }
    // Update pool metrics: connection returned to idle (#43).
    ryo_metrics::pool_return();
    // _permit is dropped here, releasing the semaphore slot.
}

/// #29 — Acquire a pool connection with timeout. Returns 503-style error on exhaustion.
async fn acquire_conn_async(
    pool: &DbPool,
) -> Result<(tokio::sync::OwnedSemaphorePermit, Arc<Mutex<Connection>>), String> {
    let wait_start = std::time::Instant::now();
    let permit =
        match tokio::time::timeout(pool.acquire_timeout, pool.semaphore.clone().acquire_owned())
            .await
        {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                ryo_metrics::pool_error();
                return Err(format!("DB pool closed: {}", e));
            }
            Err(_) => {
                ryo_metrics::pool_error();
                return Err(format!(
                    "DB_POOL_EXHAUSTED: all connections busy, retry after {}ms",
                    pool.acquire_timeout.as_millis()
                ));
            }
        };
    let waited = wait_start.elapsed();
    let conn = pool
        .idle_conns
        .lock()
        .map_err(|e| format!("idle_conns lock: {e}"))?
        .pop()
        .ok_or_else(|| "DB_POOL_EXHAUSTED: no idle connections available".to_string())?;
    // Record connection checkout with wait time (#39, #43).
    ryo_metrics::pool_idle_taken();
    ryo_metrics::pool_checkout(waited);
    Ok((permit, conn))
}

/// #30 — Re-open a SQLite connection on transient failure and replace it in the pool.
fn reopen_connection(pool: &DbPool) -> Result<Arc<Mutex<Connection>>, String> {
    let conn =
        sqlite::open(&*pool.path).map_err(|e| format!("Failed to reconnect database: {}", e))?;
    apply_perf_pragmas(&conn);
    Ok(Arc::new(Mutex::new(conn)))
}

/// #30 — Check if an error is a transient SQLite error worth retrying.
fn is_transient_error(err: &str) -> bool {
    // SQLITE_BUSY, SQLITE_LOCKED, disk I/O errors, connection lost
    err.contains("database is locked")
        || err.contains("SQLITE_BUSY")
        || err.contains("SQLITE_LOCKED")
        || err.contains("disk I/O error")
        || err.contains("unable to open database")
        || err.contains("database disk image is malformed")
}

/// #31 — Run a blocking closure with query timeout.
async fn run_blocking_with_timeout<F, R>(timeout: Duration, f: F) -> Result<R, String>
where
    F: FnOnce() -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    match tokio::time::timeout(timeout, run_blocking(f)).await {
        Ok(result) => result,
        Err(_) => Err("DB_QUERY_TIMEOUT: query exceeded time limit".to_string()),
    }
}

/// #31/#44 — Run a blocking closure with query timeout and slow-query logging.
/// `sql_hint` is the first 200 chars of the SQL for log context.
async fn run_blocking_with_slow_log<F, R>(
    timeout: Duration,
    sql_hint: String,
    f: F,
) -> Result<R, String>
where
    F: FnOnce() -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    let start = std::time::Instant::now();
    let result = match tokio::time::timeout(timeout, run_blocking(f)).await {
        Ok(r) => r,
        Err(_) => Err("DB_QUERY_TIMEOUT: query exceeded time limit".to_string()),
    };
    let elapsed = start.elapsed();
    ryo_metrics::check_slow_query(elapsed, &sql_hint);
    result
}

/// #30 — Execute a query with reconnect retry logic.
async fn with_reconnect<F, R>(pool: &DbPool, mut f: F) -> Result<R, String>
where
    F: FnMut(Arc<Mutex<Connection>>) -> Result<R, String> + Send,
{
    let mut last_err = String::new();
    let mut backoff = pool.reconnect_backoff;

    for attempt in 0..=pool.reconnect_retries {
        // Acquire a connection
        let (permit, conn) = if attempt == 0 {
            match acquire_conn_sync(pool) {
                Some(pair) => pair,
                None => acquire_conn_async(pool).await?,
            }
        } else {
            // On retry, we need a fresh connection
            let (permit, _bad_conn) = acquire_conn_async(pool).await?;
            let new_conn = reopen_connection(pool)?;
            (permit, new_conn)
        };

        match f(Arc::clone(&conn)) {
            Ok(result) => {
                return_conn(pool, conn, permit);
                return Ok(result);
            }
            Err(e) if is_transient_error(&e) && attempt < pool.reconnect_retries => {
                last_err = e;
                // Return the bad connection (it will be replaced on next attempt)
                return_conn(pool, conn, permit);
                tokio::time::sleep(backoff).await;
                backoff *= 2;
            }
            Err(e) => {
                return_conn(pool, conn, permit);
                return Err(e);
            }
        }
    }

    Err(format!(
        "DB reconnect exhausted after {} retries: {}",
        pool.reconnect_retries, last_err
    ))
}

// ── Direct-FFI fast-path for FastStmtHandle ────────────────────
//
// These functions bypass the `sqlite` crate's Rust wrappers entirely,
// calling `sqlite3_*` FFI functions on the pre-compiled statement.
// This eliminates: re-prepare, Connection mutex lock, intermediate
// SqlVal/SendRow types, column name allocation, and HashMap alloc.

/// Bind `SqlParam` values directly via FFI.
#[inline]
fn bind_params_raw(
    raw_stmt: *mut sqlite::ffi::sqlite3_stmt,
    params: &[SqlParam],
) -> Result<(), String> {
    for (i, p) in params.iter().enumerate() {
        let idx = (i + 1) as i32;
        let rc = unsafe {
            match p {
                SqlParam::Integer(n) => sqlite::ffi::sqlite3_bind_int64(raw_stmt, idx, *n),
                SqlParam::Float(n) => sqlite::ffi::sqlite3_bind_double(raw_stmt, idx, *n),
                SqlParam::Text(s) => sqlite::ffi::sqlite3_bind_text(
                    raw_stmt,
                    idx,
                    s.as_ptr().cast(),
                    s.len() as i32,
                    // SQLITE_TRANSIENT = -1 cast to destructor fn pointer
                    std::mem::transmute::<isize, Option<unsafe extern "C" fn(*mut std::ffi::c_void)>>(
                        -1_isize,
                    ),
                ),
                SqlParam::Null => sqlite::ffi::sqlite3_bind_null(raw_stmt, idx),
            }
        };
        if rc != sqlite::ffi::SQLITE_OK {
            return Err(format!("Failed to bind param {}: code {}", i, rc));
        }
    }
    Ok(())
}

/// Read one column directly into a `Value` via FFI. No intermediaries.
#[inline]
unsafe fn read_column_fast(raw_stmt: *mut sqlite::ffi::sqlite3_stmt, col: i32) -> Value {
    match unsafe { sqlite::ffi::sqlite3_column_type(raw_stmt, col) } {
        sqlite::ffi::SQLITE_INTEGER => {
            Value::number(unsafe { sqlite::ffi::sqlite3_column_int64(raw_stmt, col) } as f64)
        }
        sqlite::ffi::SQLITE_FLOAT => {
            Value::number(unsafe { sqlite::ffi::sqlite3_column_double(raw_stmt, col) })
        }
        sqlite::ffi::SQLITE_TEXT => {
            let ptr = unsafe { sqlite::ffi::sqlite3_column_text(raw_stmt, col) };
            let len = unsafe { sqlite::ffi::sqlite3_column_bytes(raw_stmt, col) } as usize;
            if ptr.is_null() {
                Value::str("")
            } else {
                let s =
                    unsafe { std::str::from_utf8_unchecked(std::slice::from_raw_parts(ptr, len)) };
                Value::str(s)
            }
        }
        _ => Value::null(), // NULL, BLOB
    }
}

/// Fast-path: get first row from a compiled statement.
/// reset → clear_bindings → bind → step → read columns → build map.
#[inline]
fn get_fast(h: &FastStmtHandle, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
    let result = match rc {
        sqlite::ffi::SQLITE_ROW => {
            let mut map = RyoMap::with_capacity(h.col_count as usize);
            for i in 0..h.col_count {
                let val = unsafe { read_column_fast(h.raw_stmt, i) };
                map.insert_new(h.col_names[i as usize].clone(), val);
            }
            Ok(Value::map(map))
        }
        sqlite::ffi::SQLITE_DONE => Ok(Value::null()),
        code => {
            let msg = unsafe {
                let p = sqlite::ffi::sqlite3_errmsg(h.raw_conn);
                if p.is_null() {
                    format!("SQLite error code {}", code)
                } else {
                    let cstr = std::ffi::CStr::from_ptr(p);
                    cstr.to_string_lossy().into_owned()
                }
            };
            Err(format!("SQLite query error: {}", msg))
        }
    };
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    result
}

/// Fast-path: get all rows from a compiled statement.
fn all_fast(h: &FastStmtHandle, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    let mut rows = Vec::new();
    loop {
        let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
        match rc {
            sqlite::ffi::SQLITE_ROW => {
                let mut map = RyoMap::with_capacity(h.col_count as usize);
                for i in 0..h.col_count {
                    let val = unsafe { read_column_fast(h.raw_stmt, i) };
                    map.insert_new(h.col_names[i as usize].clone(), val);
                }
                rows.push(Value::map(map));
            }
            sqlite::ffi::SQLITE_DONE => break,
            code => {
                let msg = unsafe {
                    let p = sqlite::ffi::sqlite3_errmsg(h.raw_conn);
                    if p.is_null() {
                        format!("SQLite error code {}", code)
                    } else {
                        let cstr = std::ffi::CStr::from_ptr(p);
                        cstr.to_string_lossy().into_owned()
                    }
                };
                return Err(format!("SQLite query error: {}", msg));
            }
        }
    }
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    Ok(Value::list(rows))
}

/// Fast-path: run (INSERT/UPDATE/DELETE) on a compiled statement.
fn run_fast(h: &FastStmtHandle, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    loop {
        let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
        match rc {
            sqlite::ffi::SQLITE_DONE => break,
            sqlite::ffi::SQLITE_ROW => continue,
            code => {
                let msg = unsafe {
                    let p = sqlite::ffi::sqlite3_errmsg(h.raw_conn);
                    if p.is_null() {
                        format!("SQLite error code {}", code)
                    } else {
                        let cstr = std::ffi::CStr::from_ptr(p);
                        cstr.to_string_lossy().into_owned()
                    }
                };
                return Err(format!("SQLite execute error: {}", msg));
            }
        }
    }
    let changes = unsafe { sqlite::ffi::sqlite3_changes(h.raw_conn) } as usize;
    let last_id = unsafe { sqlite::ffi::sqlite3_last_insert_rowid(h.raw_conn) };
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    Ok(run_result_to_value(changes, last_id))
}

fn prepare_config_fast_stmt(db_path: &str, sql: &str) -> Result<ConfigFastStmt, String> {
    let conn =
        sqlite::open(db_path).map_err(|e| format!("Failed to open config stmt connection: {e}"))?;
    apply_perf_pragmas(&conn);

    let stmt = conn
        .prepare(sql)
        .map_err(|e| format!("Prepare error: {e}"))?;
    let raw_stmt = stmt.as_raw();
    let raw_conn = conn.as_raw();
    let col_names: Vec<RcStr> = stmt
        .column_names()
        .iter()
        .map(|s| Arc::from(s.as_str()))
        .collect();
    let col_count = col_names.len() as i32;
    std::mem::forget(stmt);

    Ok(ConfigFastStmt {
        raw_stmt,
        raw_conn,
        _conn: conn,
        col_names,
        col_count,
        sql: sql.to_string(),
    })
}

fn with_config_fast_stmt<R>(
    config_name: &str,
    db_path: &str,
    sql: &str,
    f: impl FnOnce(&mut ConfigFastStmt) -> Result<R, String>,
) -> Result<R, String> {
    let mut key = String::with_capacity(config_name.len() + db_path.len() + sql.len() + 2);
    key.push_str(config_name);
    key.push('\u{1f}');
    key.push_str(db_path);
    key.push('\u{1f}');
    key.push_str(sql);

    CONFIG_FAST_STMTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if !cache.contains_key(&key) {
            let stmt = prepare_config_fast_stmt(db_path, sql)?;
            cache.insert(key.clone(), stmt);
        }
        let stmt = cache
            .get_mut(&key)
            .ok_or_else(|| "config statement cache miss after insert".to_string())?;
        f(stmt)
    })
}

fn config_get_fast(h: &mut ConfigFastStmt, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
    let result = match rc {
        sqlite::ffi::SQLITE_ROW => {
            let mut map = RyoMap::with_capacity(h.col_count as usize);
            for i in 0..h.col_count {
                let val = unsafe { read_column_fast(h.raw_stmt, i) };
                map.insert_new(h.col_names[i as usize].clone(), val);
            }
            Ok(Value::map(map))
        }
        sqlite::ffi::SQLITE_DONE => Ok(Value::null()),
        code => Err(format!(
            "SQLite query error: {}",
            sqlite_error(h.raw_conn, code)
        )),
    };
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    result
}

fn config_all_fast(h: &mut ConfigFastStmt, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }

    let mut rows = Vec::new();
    loop {
        let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
        match rc {
            sqlite::ffi::SQLITE_ROW => {
                let mut map = RyoMap::with_capacity(h.col_count as usize);
                for i in 0..h.col_count {
                    let val = unsafe { read_column_fast(h.raw_stmt, i) };
                    map.insert_new(h.col_names[i as usize].clone(), val);
                }
                rows.push(Value::map(map));
            }
            sqlite::ffi::SQLITE_DONE => break,
            code => {
                return Err(format!(
                    "SQLite query error: {}",
                    sqlite_error(h.raw_conn, code)
                ));
            }
        }
    }
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    Ok(Value::list(rows))
}

fn config_run_fast(h: &mut ConfigFastStmt, params: &[SqlParam]) -> Result<Value, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    loop {
        let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
        match rc {
            sqlite::ffi::SQLITE_DONE => break,
            sqlite::ffi::SQLITE_ROW => continue,
            code => {
                return Err(format!(
                    "SQLite execute error: {}",
                    sqlite_error(h.raw_conn, code)
                ));
            }
        }
    }
    let changes = unsafe { sqlite::ffi::sqlite3_changes(h.raw_conn) } as usize;
    let last_id = unsafe { sqlite::ffi::sqlite3_last_insert_rowid(h.raw_conn) };
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    Ok(run_result_to_value(changes, last_id))
}

fn sqlite_error(raw_conn: *mut sqlite::ffi::sqlite3, code: i32) -> String {
    unsafe {
        let p = sqlite::ffi::sqlite3_errmsg(raw_conn);
        if p.is_null() {
            format!("SQLite error code {code}")
        } else {
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

/// Fast-path: get all rows as raw RyoMaps for cursor construction.
fn all_fast_cursor(h: &FastStmtHandle, params: &[SqlParam]) -> Result<VecDeque<RyoMap>, String> {
    let start = std::time::Instant::now();
    unsafe {
        sqlite::ffi::sqlite3_reset(h.raw_stmt);
        sqlite::ffi::sqlite3_clear_bindings(h.raw_stmt);
    }
    if !params.is_empty() {
        bind_params_raw(h.raw_stmt, params)?;
    }
    let mut rows = VecDeque::new();
    loop {
        let rc = unsafe { sqlite::ffi::sqlite3_step(h.raw_stmt) };
        match rc {
            sqlite::ffi::SQLITE_ROW => {
                let mut map = RyoMap::with_capacity(h.col_count as usize);
                for i in 0..h.col_count {
                    let val = unsafe { read_column_fast(h.raw_stmt, i) };
                    map.insert_new(h.col_names[i as usize].clone(), val);
                }
                rows.push_back(map);
            }
            sqlite::ffi::SQLITE_DONE => break,
            code => {
                let msg = unsafe {
                    let p = sqlite::ffi::sqlite3_errmsg(h.raw_conn);
                    if p.is_null() {
                        format!("SQLite error code {}", code)
                    } else {
                        let cstr = std::ffi::CStr::from_ptr(p);
                        cstr.to_string_lossy().into_owned()
                    }
                };
                return Err(format!("SQLite query error: {}", msg));
            }
        }
    }
    ryo_metrics::check_slow_query(start.elapsed(), &h.sql);
    Ok(rows)
}

// ── Builtin Implementations ───────────────────────────────────

/// `__sqlite_open(path)` → Resource("Database")
async fn sqlite_open(args: &[Value]) -> Result<Value, String> {
    let path = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__sqlite_open() expects a string path")?
        .to_string();

    let max_connections = args
        .get(1)
        .and_then(|v| v.as_number())
        .map(|n| n as usize)
        .unwrap_or(10)
        .max(1);

    // Extract optional config map from args[2] (pool_timeout_ms, query_timeout_ms, etc.)
    let opts = args.get(2).and_then(|v| v.as_map());
    let acquire_timeout = Duration::from_millis(
        opts.as_ref()
            .and_then(|m| m.get("pool_timeout_ms").and_then(|v| v.as_number()))
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_POOL_ACQUIRE_TIMEOUT_MS),
    );
    let query_timeout = Duration::from_millis(
        opts.as_ref()
            .and_then(|m| m.get("query_timeout_ms").and_then(|v| v.as_number()))
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_QUERY_TIMEOUT_MS),
    );
    let reconnect_retries = opts
        .as_ref()
        .and_then(|m| m.get("reconnect_retries").and_then(|v| v.as_number()))
        .map(|n| n as u32)
        .unwrap_or(DEFAULT_RECONNECT_RETRIES);
    let reconnect_backoff = Duration::from_millis(
        opts.as_ref()
            .and_then(|m| m.get("reconnect_backoff_ms").and_then(|v| v.as_number()))
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_RECONNECT_BACKOFF_MS),
    );
    let stmt_cache_size = opts
        .as_ref()
        .and_then(|m| m.get("stmt_cache_size").and_then(|v| v.as_number()))
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_STMT_CACHE_SIZE);

    let path_clone = path.clone();
    let conns = run_blocking(move || {
        let mut conns = Vec::with_capacity(max_connections);
        for _ in 0..max_connections {
            let conn =
                sqlite::open(&path_clone).map_err(|e| format!("Failed to open database: {}", e))?;
            apply_perf_pragmas(&conn);
            conns.push(Arc::new(Mutex::new(conn)));
        }
        Ok(conns)
    })
    .await?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("path"), Value::str(&path));

    let pool = DbPool {
        idle_conns: Arc::new(Mutex::new(conns)),
        semaphore: Arc::new(tokio::sync::Semaphore::new(max_connections)),
        path: Arc::from(path.as_str()),
        acquire_timeout,
        query_timeout,
        reconnect_retries,
        reconnect_backoff,
        stmt_cache_size,
        stmt_cache_keys: Arc::new(Mutex::new(VecDeque::new())),
    };

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::SqliteDatabase,
        fields: GcCell::new(fields),
        handle: Arc::new(Mutex::new(Some(
            Box::new(DbHandle { pool }) as Box<dyn std::any::Any + Send>
        ))),
    }))
}

/// `__sqlite_close(db)` → null
fn sqlite_close(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__sqlite_close() expects a Database resource".into())),
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

/// `__sqlite_prepare(db, sql)` → Resource("Statement")
fn sqlite_prepare(args: &[Value]) -> Option<Result<Value, String>> {
    if args.len() < 2 {
        return Some(Err("__sqlite_prepare() expects (db, sql)".into()));
    }
    let db_res = match args[0].as_resource() {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_prepare() first arg must be a Database resource".into(),
            ));
        }
    };
    let sql = match args[1].as_str_val() {
        Some(s) => s.to_string(),
        None => {
            return Some(Err(
                "__sqlite_prepare() second arg must be a SQL string".into()
            ));
        }
    };
    let pool = match get_pool(db_res) {
        Ok(p) => p,
        Err(e) => return Some(Err(e)),
    };

    // For :memory: databases, each new connection is a separate database,
    // so we must fall back to the pool-based StmtHandle approach.
    if &*pool.path == ":memory:" {
        let mut fields = HashMap::new();
        fields.insert(Arc::from("sql"), Value::str(&sql));
        return Some(Ok(Value::resource(ResourceDef {
            kind: ResourceKind::SqliteStatement,
            fields: GcCell::new(fields),
            handle: Arc::new(Mutex::new(Some(
                Box::new(StmtHandle { pool, sql }) as Box<dyn std::any::Any + Send>
            ))),
        })));
    }

    // Open a dedicated connection for this statement (not from pool).
    let conn = match sqlite::open(&*pool.path) {
        Ok(c) => c,
        Err(e) => return Some(Err(format!("Failed to open stmt connection: {}", e))),
    };
    apply_perf_pragmas(&conn);

    // Compile the statement once via the crate API, then extract the raw pointer.
    let stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => return Some(Err(format!("Prepare error: {}", e))),
    };
    let raw_stmt = stmt.as_raw();
    let raw_conn = conn.as_raw();
    let col_names: Vec<RcStr> = stmt
        .column_names()
        .iter()
        .map(|s| Arc::from(s.as_str()))
        .collect();
    let col_count = col_names.len() as i32;

    // Prevent the crate's Statement destructor from calling sqlite3_finalize — we manage it.
    std::mem::forget(stmt);

    let mut fields = HashMap::new();
    fields.insert(Arc::from("sql"), Value::str(&sql));

    // ── #33 Prepared stmt cache eviction ───────────────────────
    // Track statement SQL keys per pool and evict oldest when exceeding limit.
    {
        let mut cache_keys = pool.stmt_cache_keys.lock().unwrap();
        cache_keys.push_back(sql.clone());
        while cache_keys.len() > pool.stmt_cache_size {
            cache_keys.pop_front();
            // Oldest statement will be finalized when its Value is dropped (RAII).
            // We only track count here — actual cleanup is via FastStmtHandle Drop.
        }
    }

    Some(Ok(Value::resource(ResourceDef {
        kind: ResourceKind::SqliteStatement,
        fields: GcCell::new(fields),
        handle: Arc::new(Mutex::new(Some(Box::new(FastStmtHandle {
            raw_stmt,
            raw_conn,
            _conn: conn,
            col_names,
            col_count,
            pool,
            sql,
        })
            as Box<dyn std::any::Any + Send>))),
    })))
}

/// `__sqlite_finalize(stmt)` → null
fn sqlite_finalize(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_finalize() expects a Statement resource".into()
            ));
        }
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

/// Core run logic shared by sync and async paths.
fn run_query_core(
    conn: &Mutex<Connection>,
    sql: &str,
    params: &[SqlParam],
) -> Result<(usize, i64), String> {
    let guard = conn.lock().map_err(|e| format!("Lock error: {}", e))?;
    let mut stmt = guard
        .prepare(sql)
        .map_err(|e| format!("Prepare error: {}", e))?;
    bind_params(&mut stmt, params)?;
    loop {
        match stmt.next() {
            Ok(State::Done) => break,
            Ok(State::Row) => continue,
            Err(e) => return Err(format!("SQLite execute error: {}", e)),
        }
    }
    let changes = guard.change_count();
    drop(stmt);
    let mut id_stmt = guard
        .prepare("SELECT last_insert_rowid()")
        .map_err(|e| format!("Error querying last_insert_rowid: {}", e))?;
    let last_id = match id_stmt.next() {
        Ok(State::Row) => id_stmt.read::<i64, _>(0).unwrap_or(0),
        _ => 0,
    };
    Ok((changes, last_id))
}

fn run_result_to_value(changes: usize, last_id: i64) -> Value {
    let mut result = RyoMap::with_capacity(2);
    result.insert_new(Arc::from("changes"), Value::number(changes as f64));
    result.insert_new(Arc::from("last_id"), Value::number(last_id as f64));
    Value::map(result)
}

/// `__sqlite_run(stmt, params_list)` → { changes, last_id }
async fn sqlite_run(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__sqlite_run() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__sqlite_run() first arg must be a Statement resource")?;
    let params = extract_params(&args[1])?;

    // ── FastStmtHandle direct path (no pool, no re-prepare) ────
    {
        let mut handle = res.handle.lock().unwrap();
        if let Some(fast) = handle
            .as_mut()
            .and_then(|a| a.downcast_mut::<FastStmtHandle>())
        {
            return run_fast(fast, &params);
        }
    }

    // ── Legacy StmtHandle path ─────────────────────────────────
    let (pool, sql) = get_stmt_parts(res)?;
    let query_timeout = pool.query_timeout;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let start = std::time::Instant::now();
        let result = run_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        ryo_metrics::check_slow_query(start.elapsed(), &sql);
        let (changes, last_id) = result?;
        return Ok(run_result_to_value(changes, last_id));
    }

    // ── Async fallback with pool timeout (#29) + query timeout (#31) + reconnect (#30) ──
    let sql_c = sql.clone();
    let params_c = params.clone();
    let pool_c = pool.clone();
    let result = run_blocking_with_slow_log(query_timeout, sql.clone(), move || {
        // Blocking reconnect-retry wrapper
        let rt = tokio::runtime::Handle::current();
        rt.block_on(with_reconnect(&pool_c, |conn| {
            run_query_core(&conn, &sql_c, &params_c)
        }))
    })
    .await?;

    let (changes, last_id) = result;
    Ok(run_result_to_value(changes, last_id))
}

/// Core get logic shared by sync and async paths.
fn get_query_core(
    conn: &Mutex<Connection>,
    sql: &str,
    params: &[SqlParam],
) -> Result<Option<SendRow>, String> {
    let guard = conn.lock().map_err(|e| format!("Lock error: {}", e))?;
    let mut stmt = guard
        .prepare(sql)
        .map_err(|e| format!("Prepare error: {}", e))?;
    bind_params(&mut stmt, params)?;
    match stmt.next() {
        Ok(State::Row) => {
            let names: Vec<String> = stmt.column_names().to_vec();
            Ok(Some(read_row_send(&stmt, &names)))
        }
        Ok(State::Done) => Ok(None),
        Err(e) => Err(format!("SQLite query error: {}", e)),
    }
}

/// `__sqlite_get(stmt, params_list)` → map | null  (first row)
async fn sqlite_get(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__sqlite_get() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__sqlite_get() first arg must be a Statement resource")?;
    let params = extract_params(&args[1])?;

    // ── FastStmtHandle direct path (no pool, no re-prepare) ────
    {
        let mut handle = res.handle.lock().unwrap();
        if let Some(fast) = handle
            .as_mut()
            .and_then(|a| a.downcast_mut::<FastStmtHandle>())
        {
            return get_fast(fast, &params);
        }
    }

    // ── Legacy StmtHandle path ─────────────────────────────────
    let (pool, sql) = get_stmt_parts(res)?;
    let query_timeout = pool.query_timeout;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let start = std::time::Instant::now();
        let result = get_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        ryo_metrics::check_slow_query(start.elapsed(), &sql);
        return match result? {
            Some(r) => Ok(Value::map(send_row_to_map(r))),
            None => Ok(Value::null()),
        };
    }

    // ── Async fallback with pool timeout (#29) + query timeout (#31) + reconnect (#30) ──
    let sql_c = sql.clone();
    let params_c = params.clone();
    let pool_c = pool.clone();
    let inner_res = run_blocking_with_slow_log(query_timeout, sql.clone(), move || {
        let rt = tokio::runtime::Handle::current();
        rt.block_on(with_reconnect(&pool_c, |conn| {
            get_query_core(&conn, &sql_c, &params_c)
        }))
    })
    .await?;

    match inner_res {
        Some(r) => Ok(Value::map(send_row_to_map(r))),
        None => Ok(Value::null()),
    }
}

/// Core all-rows logic shared by sync and async paths.
fn all_query_core(
    conn: &Mutex<Connection>,
    sql: &str,
    params: &[SqlParam],
) -> Result<Vec<SendRow>, String> {
    let guard = conn.lock().map_err(|e| format!("Lock error: {}", e))?;
    let mut stmt = guard
        .prepare(sql)
        .map_err(|e| format!("Prepare error: {}", e))?;
    bind_params(&mut stmt, params)?;
    let names: Vec<String> = stmt.column_names().to_vec();
    let mut results = Vec::new();
    loop {
        match stmt.next() {
            Ok(State::Row) => results.push(read_row_send(&stmt, &names)),
            Ok(State::Done) => break,
            Err(e) => return Err(format!("SQLite query error: {}", e)),
        }
    }
    Ok(results)
}

fn rows_to_value(rows: Vec<SendRow>) -> Value {
    Value::list(
        rows.into_iter()
            .map(|r| Value::map(send_row_to_map(r)))
            .collect(),
    )
}

/// `__sqlite_all(stmt, params_list)` → list of maps
async fn sqlite_all(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__sqlite_all() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__sqlite_all() first arg must be a Statement resource")?;
    let params = extract_params(&args[1])?;

    // ── FastStmtHandle direct path (no pool, no re-prepare) ────
    {
        let mut handle = res.handle.lock().unwrap();
        if let Some(fast) = handle
            .as_mut()
            .and_then(|a| a.downcast_mut::<FastStmtHandle>())
        {
            return all_fast(fast, &params);
        }
    }

    // ── Legacy StmtHandle path ─────────────────────────────────
    let (pool, sql) = get_stmt_parts(res)?;
    let query_timeout = pool.query_timeout;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let start = std::time::Instant::now();
        let result = all_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        ryo_metrics::check_slow_query(start.elapsed(), &sql);
        return Ok(rows_to_value(result?));
    }

    // ── Async fallback with pool timeout (#29) + query timeout (#31) + reconnect (#30) ──
    let sql_c = sql.clone();
    let params_c = params.clone();
    let pool_c = pool.clone();
    let inner_res = run_blocking_with_slow_log(query_timeout, sql.clone(), move || {
        let rt = tokio::runtime::Handle::current();
        rt.block_on(with_reconnect(&pool_c, |conn| {
            all_query_core(&conn, &sql_c, &params_c)
        }))
    })
    .await?;

    Ok(rows_to_value(inner_res))
}

/// `__sqlite_cursor(stmt, params_list)` → Resource("Cursor")
/// Pre-fetches all rows asynchronously for efficient streaming.
async fn sqlite_open_cursor(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__sqlite_cursor() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__sqlite_cursor() first arg must be a Statement resource")?;
    let params = extract_params(&args[1])?;

    // ── FastStmtHandle direct path ─────────────────────────────
    {
        let mut handle = res.handle.lock().unwrap();
        if let Some(fast) = handle
            .as_mut()
            .and_then(|a| a.downcast_mut::<FastStmtHandle>())
        {
            let rows = all_fast_cursor(fast, &params)?;
            return Ok(Value::resource(ResourceDef {
                kind: ResourceKind::SqliteCursor,
                fields: GcCell::new(HashMap::new()),
                handle: Arc::new(Mutex::new(Some(
                    Box::new(CursorHandle { rows }) as Box<dyn std::any::Any + Send>
                ))),
            }));
        }
    }

    // ── Legacy StmtHandle path ─────────────────────────────────
    let (pool, sql) = get_stmt_parts(res)?;
    let query_timeout = pool.query_timeout;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let start = std::time::Instant::now();
        let rows = all_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        ryo_metrics::check_slow_query(start.elapsed(), &sql);
        let value_rows: VecDeque<RyoMap> = rows?.into_iter().map(send_row_to_map).collect();
        return Ok(Value::resource(ResourceDef {
            kind: ResourceKind::SqliteCursor,
            fields: GcCell::new(HashMap::new()),
            handle: Arc::new(Mutex::new(Some(
                Box::new(CursorHandle { rows: value_rows }) as Box<dyn std::any::Any + Send>,
            ))),
        }));
    }

    // ── Async fallback with pool timeout (#29) + query timeout (#31) + reconnect (#30) ──
    let sql_c = sql.clone();
    let params_c = params.clone();
    let pool_c = pool.clone();
    let inner_res = run_blocking_with_slow_log(query_timeout, sql.clone(), move || {
        let rt = tokio::runtime::Handle::current();
        rt.block_on(with_reconnect(&pool_c, |conn| {
            all_query_core(&conn, &sql_c, &params_c)
        }))
    })
    .await?;

    let value_rows: VecDeque<RyoMap> = inner_res.into_iter().map(send_row_to_map).collect();

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::SqliteCursor,
        fields: GcCell::new(HashMap::new()),
        handle: Arc::new(Mutex::new(Some(
            Box::new(CursorHandle { rows: value_rows }) as Box<dyn std::any::Any + Send>,
        ))),
    }))
}

/// `__sqlite_step(cursor)` → map | null
fn sqlite_step(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__sqlite_step() expects a Cursor resource".into())),
    };

    let mut handle = res.handle.lock().unwrap();
    let any = match handle.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())),
    };
    let cursor = match any.downcast_mut::<CursorHandle>() {
        Some(c) => c,
        None => return Some(Err("Resource is not a Cursor".into())),
    };

    match cursor.rows.pop_front() {
        Some(row) => Some(Ok(Value::map(row))),
        None => Some(Ok(Value::null())),
    }
}

/// `__sqlite_cursor_close(cursor)` → null
fn sqlite_close_cursor(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_cursor_close() expects a Cursor resource".into()
            ));
        }
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

// ── Config-driven database access ─────────────────────────────
//
// These functions are used by `config database { ... }` to provide
// `database.query(sql, params)`, `database.execute(sql, params)`,
// and `database.transaction(fn)`.

/// Extract params from args[1..] as a single list, or treat remaining args as individual params.
fn extract_config_params(args: &[Value]) -> Vec<SqlParam> {
    if args.is_empty() {
        return vec![];
    }
    // If the first arg is a list, use it directly
    if let Some(list) = args[0].as_list() {
        return list
            .iter()
            .map(|v| {
                if let Some(n) = v.as_number() {
                    if n.fract() == 0.0 && n.is_finite() {
                        SqlParam::Integer(n as i64)
                    } else {
                        SqlParam::Float(n)
                    }
                } else if let Some(s) = v.as_str_val() {
                    SqlParam::Text(s.to_string())
                } else if let Some(b) = v.as_bool() {
                    SqlParam::Integer(b as i64)
                } else {
                    SqlParam::Null
                }
            })
            .collect();
    }
    // Otherwise, treat each arg as a param
    args.iter()
        .map(|v| {
            if let Some(n) = v.as_number() {
                if n.fract() == 0.0 && n.is_finite() {
                    SqlParam::Integer(n as i64)
                } else {
                    SqlParam::Float(n)
                }
            } else if let Some(s) = v.as_str_val() {
                SqlParam::Text(s.to_string())
            } else if let Some(b) = v.as_bool() {
                SqlParam::Integer(b as i64)
            } else {
                SqlParam::Null
            }
        })
        .collect()
}

/// Planned `database.query` for SQLite config services.
/// File-backed DBs use a per-worker compiled statement; `:memory:` and explicit
/// query timeouts keep the generic path to preserve existing semantics.
pub async fn config_query_plan(
    config_name: &str,
    db_path: &str,
    sql: &str,
    params: &[Value],
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    if db_path == ":memory:" || query_timeout_ms.is_some() {
        return config_query(config_name, db_path, sql, params, query_timeout_ms).await;
    }

    let params = extract_config_params(params);
    with_config_fast_stmt(config_name, db_path, sql, |stmt| {
        config_all_fast(stmt, &params)
    })
}

/// Planned `database.query_one` for SQLite config services.
pub async fn config_query_one_plan(
    config_name: &str,
    db_path: &str,
    sql: &str,
    params: &[Value],
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    if db_path == ":memory:" || query_timeout_ms.is_some() {
        let rows = config_query(config_name, db_path, sql, params, query_timeout_ms).await?;
        if let Some(list) = rows.as_list()
            && let Some(first) = list.first()
        {
            return Ok(first.clone());
        }
        return Ok(Value::null());
    }

    let params = extract_config_params(params);
    with_config_fast_stmt(config_name, db_path, sql, |stmt| {
        config_get_fast(stmt, &params)
    })
}

/// Planned `database.execute` for SQLite config services.
pub async fn config_execute_plan(
    config_name: &str,
    db_path: &str,
    sql: &str,
    params: &[Value],
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    if db_path == ":memory:" || query_timeout_ms.is_some() {
        return config_execute(config_name, db_path, sql, params, query_timeout_ms).await;
    }

    let params = extract_config_params(params);
    with_config_fast_stmt(config_name, db_path, sql, |stmt| {
        config_run_fast(stmt, &params)
    })
}

/// `database.query(sql [, params])` → list of maps
pub async fn config_query(
    config_name: &str,
    db_path: &str,
    sql: &str,
    params: &[Value],
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    let conn = get_or_open_config_conn(config_name, db_path)?;
    let sql = sql.to_string();
    let params = extract_config_params(params);
    let timeout = Duration::from_millis(
        query_timeout_ms
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_QUERY_TIMEOUT_MS),
    );

    run_blocking_with_slow_log(timeout, sql.clone(), move || {
        let conn = conn.lock().map_err(|e| format!("conn lock: {e}"))?;

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("SQL prepare error: {}", e))?;

        bind_params(&mut stmt, &params)?;

        let col_count = stmt.column_count();
        let col_names: Vec<String> = (0..col_count)
            .map(|i| stmt.column_name(i).unwrap_or("?").to_string())
            .collect();

        let mut rows = Vec::new();
        while let Ok(State::Row) = stmt.next() {
            let row = read_row_send(&stmt, &col_names);
            rows.push(Value::map(send_row_to_map(row)));
        }

        Ok(Value::list(rows))
    })
    .await
}

/// `database.execute(sql [, params])` → number of changes
pub async fn config_execute(
    config_name: &str,
    db_path: &str,
    sql: &str,
    params: &[Value],
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    let conn = get_or_open_config_conn(config_name, db_path)?;
    let sql = sql.to_string();
    let params = extract_config_params(params);
    let timeout = Duration::from_millis(
        query_timeout_ms
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_QUERY_TIMEOUT_MS),
    );

    run_blocking_with_slow_log(timeout, sql.clone(), move || {
        let conn = conn.lock().map_err(|e| format!("conn lock: {e}"))?;

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("SQL prepare error: {}", e))?;

        bind_params(&mut stmt, &params)?;
        stmt.next()
            .map_err(|e| format!("SQL execute error: {}", e))?;

        let changes = unsafe { sqlite::ffi::sqlite3_changes(conn.as_raw()) };
        Ok(Value::number(changes as f64))
    })
    .await
}

// ── #32 Transaction auto-rollback ─────────────────────────────
//
// `database.transaction(fn)` wraps a callback in BEGIN/COMMIT with
// automatic ROLLBACK on error or panic.  The callback receives a
// `tx` object with `.query(sql, params)` and `.execute(sql, params)`.

/// `database.transaction(fn)` — BEGIN, run callback, COMMIT or ROLLBACK.
/// Auto-rolls back on any error or panic from the callback.
pub async fn config_transaction(
    config_name: &str,
    db_path: &str,
    query_timeout_ms: Option<f64>,
) -> Result<Value, String> {
    let conn = get_or_open_config_conn(config_name, db_path)?;
    let timeout = Duration::from_millis(
        query_timeout_ms
            .map(|n| n as u64)
            .unwrap_or(DEFAULT_QUERY_TIMEOUT_MS),
    );

    // Begin transaction
    run_blocking_with_timeout(timeout, {
        let conn = Arc::clone(&conn);
        move || {
            let c = conn.lock().map_err(|e| format!("conn lock: {e}"))?;
            c.execute("BEGIN")
                .map_err(|e| format!("BEGIN failed: {e}"))?;
            Ok(())
        }
    })
    .await?;

    // Return a Transaction resource that tracks committed state
    let mut fields = HashMap::new();
    fields.insert(Arc::from("config_name"), Value::str(config_name));
    fields.insert(Arc::from("db_path"), Value::str(db_path));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::SqliteTransaction,
        fields: GcCell::new(fields),
        handle: Arc::new(Mutex::new(Some(Box::new(TxHandle {
            conn,
            committed: false,
            query_timeout: timeout,
        })
            as Box<dyn std::any::Any + Send>))),
    }))
}

/// Transaction handle — auto-rollbacks on Drop if not committed.
struct TxHandle {
    conn: Arc<Mutex<Connection>>,
    committed: bool,
    query_timeout: Duration,
}

impl Drop for TxHandle {
    fn drop(&mut self) {
        if !self.committed
            && let Ok(c) = self.conn.lock() {
                let _ = c.execute("ROLLBACK");
            }
    }
}

/// `tx.query(sql, params)` — execute a query within the transaction.
pub async fn tx_query(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    // Extract all needed values from the guard-protected state, then DROP the guard
    // before the async `.await` so that MutexGuard does not cross an await point
    // (MutexGuard: !Send would make the containing future !Send).
    let (conn, sql, params, timeout) = {
        let handle = res.handle.lock().unwrap();
        let any = handle.as_ref().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_ref::<TxHandle>()
            .ok_or("Resource is not a Transaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        (
            Arc::clone(&tx.conn),
            sql.to_string(),
            extract_config_params(params),
            tx.query_timeout,
        )
        // guard dropped here
    };

    run_blocking_with_timeout(timeout, move || {
        let conn = conn.lock().map_err(|e| format!("conn lock: {e}"))?;
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("SQL prepare error: {}", e))?;
        bind_params(&mut stmt, &params)?;
        let col_count = stmt.column_count();
        let col_names: Vec<String> = (0..col_count)
            .map(|i| stmt.column_name(i).unwrap_or("?").to_string())
            .collect();
        let mut rows = Vec::new();
        while let Ok(State::Row) = stmt.next() {
            let row = read_row_send(&stmt, &col_names);
            rows.push(Value::map(send_row_to_map(row)));
        }
        Ok(Value::list(rows))
    })
    .await
}

/// `tx.execute(sql, params)` — execute a write within the transaction.
pub async fn tx_execute(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    // Same guard-drop-before-await pattern as tx_query.
    let (conn, sql, params, timeout) = {
        let handle = res.handle.lock().unwrap();
        let any = handle.as_ref().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_ref::<TxHandle>()
            .ok_or("Resource is not a Transaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        (
            Arc::clone(&tx.conn),
            sql.to_string(),
            extract_config_params(params),
            tx.query_timeout,
        )
        // guard dropped here
    };

    run_blocking_with_timeout(timeout, move || {
        let conn = conn.lock().map_err(|e| format!("conn lock: {e}"))?;
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("SQL prepare error: {}", e))?;
        bind_params(&mut stmt, &params)?;
        stmt.next()
            .map_err(|e| format!("SQL execute error: {}", e))?;
        let changes = unsafe { sqlite::ffi::sqlite3_changes(conn.as_raw()) };
        Ok(Value::number(changes as f64))
    })
    .await
}

/// `tx.commit()` — commit the transaction.
pub async fn tx_commit(res: &ResourceDef) -> Result<Value, String> {
    // Extract conn/timeout and drop the guard before .await.
    let (conn, timeout) = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<TxHandle>()
            .ok_or("Resource is not a Transaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        (Arc::clone(&tx.conn), tx.query_timeout)
        // guard dropped here
    };

    run_blocking_with_timeout(timeout, move || {
        let c = conn.lock().map_err(|e| format!("conn lock: {e}"))?;
        c.execute("COMMIT")
            .map_err(|e| format!("COMMIT failed: {e}"))?;
        Ok(())
    })
    .await?;

    // Re-acquire to mark committed so Drop doesn't rollback.
    let mut handle = res.handle.lock().unwrap();
    let any = handle.as_mut().ok_or("Transaction already closed")?;
    if let Some(tx) = any.downcast_mut::<TxHandle>() {
        tx.committed = true;
    }
    Ok(Value::null())
}

/// `tx.rollback()` — explicitly rollback the transaction.
pub async fn tx_rollback(res: &ResourceDef) -> Result<Value, String> {
    let (conn, timeout) = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<TxHandle>()
            .ok_or("Resource is not a Transaction")?;
        if tx.committed {
            return Err("Transaction already committed — cannot rollback".into());
        }
        (Arc::clone(&tx.conn), tx.query_timeout)
        // guard dropped here
    };

    run_blocking_with_timeout(timeout, move || {
        let c = conn.lock().map_err(|e| format!("conn lock: {e}"))?;
        c.execute("ROLLBACK")
            .map_err(|e| format!("ROLLBACK failed: {e}"))?;
        Ok(())
    })
    .await?;

    // Re-acquire to mark committed so Drop doesn't rollback again.
    let mut handle = res.handle.lock().unwrap();
    let any = handle.as_mut().ok_or("Transaction already closed")?;
    if let Some(tx) = any.downcast_mut::<TxHandle>() {
        tx.committed = true;
    }
    Ok(Value::null())
}
