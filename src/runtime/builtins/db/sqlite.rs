use sqlite::{Connection, State, Type, Value as SqliteValue};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::runtime::value::{RcStr, ResourceDef, Value};

// ── Resource Handles ───────────────────────────────────────────

struct DbPool {
    idle_conns: Arc<Mutex<Vec<Arc<Mutex<Connection>>>>>,
    semaphore: Arc<tokio::sync::Semaphore>,
}

impl Clone for DbPool {
    fn clone(&self) -> Self {
        Self {
            idle_conns: Arc::clone(&self.idle_conns),
            semaphore: Arc::clone(&self.semaphore),
        }
    }
}

struct PooledConnGuard {
    conn: Option<Arc<Mutex<Connection>>>,
    idle_conns: Arc<Mutex<Vec<Arc<Mutex<Connection>>>>>,
    _permit: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl Drop for PooledConnGuard {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take()
            && let Ok(mut lock) = self.idle_conns.lock()
        {
            lock.push(conn);
        }
    }
}

impl std::ops::Deref for PooledConnGuard {
    type Target = Arc<Mutex<Connection>>;
    fn deref(&self) -> &Self::Target {
        self.conn.as_ref().unwrap()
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

/// Cursor: rows pre-fetched asynchronously in one batch.
struct CursorHandle {
    rows: VecDeque<HashMap<RcStr, Value>>,
}

// ── Send-safe Bridge Types ─────────────────────────────────────

/// Parameter extracted from ryo Value before entering a blocking task.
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
async fn run_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> Result<R, String> + Send + 'static,
    R: Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(_) => tokio::task::spawn_blocking(f)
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

fn send_row_to_map(row: SendRow) -> HashMap<RcStr, Value> {
    row.into_iter()
        .map(|(name, val)| (Arc::from(name.as_str()), val.into_value()))
        .collect()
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
    // _permit is dropped here, releasing the semaphore slot.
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

    let path_clone = path.clone();
    let conns = run_blocking(move || {
        let mut conns = Vec::with_capacity(max_connections);
        for _ in 0..max_connections {
            let conn =
                sqlite::open(&path_clone).map_err(|e| format!("Failed to open database: {}", e))?;
            let _ = conn.execute("PRAGMA journal_mode=WAL");
            let _ = conn.execute("PRAGMA synchronous=NORMAL");
            let _ = conn.execute("PRAGMA busy_timeout=5000"); // 5s timeout to resolve WAL locks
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
    };

    Ok(Value::resource(ResourceDef {
        type_name: "Database".into(),
        fields: Mutex::new(fields),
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

    let mut fields = HashMap::new();
    fields.insert(Arc::from("sql"), Value::str(&sql));

    Some(Ok(Value::resource(ResourceDef {
        type_name: "Statement".into(),
        fields: Mutex::new(fields),
        handle: Arc::new(Mutex::new(Some(
            Box::new(StmtHandle { pool, sql }) as Box<dyn std::any::Any + Send>
        ))),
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
    let mut result: HashMap<RcStr, Value> = HashMap::new();
    result.insert(Arc::from("changes"), Value::number(changes as f64));
    result.insert(Arc::from("last_id"), Value::number(last_id as f64));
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
    let (pool, sql) = get_stmt_parts(res)?;
    let params = extract_params(&args[1])?;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let result = run_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        let (changes, last_id) = result?;
        return Ok(run_result_to_value(changes, last_id));
    }

    // ── Async fallback (pool exhausted) ────────────────────────
    let permit = pool
        .semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    let conn_arc = pool.idle_conns.lock().unwrap().pop().unwrap();
    let conn_guard = PooledConnGuard {
        conn: Some(conn_arc),
        idle_conns: Arc::clone(&pool.idle_conns),
        _permit: Some(permit),
    };

    let inner_res = run_blocking(move || {
        let res = run_query_core(&conn_guard, &sql, &params);
        Ok(res)
    })
    .await?;

    let (changes, last_id) = inner_res?;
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
    let (pool, sql) = get_stmt_parts(res)?;
    let params = extract_params(&args[1])?;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let result = get_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        return match result? {
            Some(r) => Ok(Value::map(send_row_to_map(r))),
            None => Ok(Value::null()),
        };
    }

    // ── Async fallback (pool exhausted) ────────────────────────
    let permit = pool
        .semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    let conn_arc = pool.idle_conns.lock().unwrap().pop().unwrap();
    let conn_guard = PooledConnGuard {
        conn: Some(conn_arc),
        idle_conns: Arc::clone(&pool.idle_conns),
        _permit: Some(permit),
    };

    let inner_res = run_blocking(move || {
        let res = get_query_core(&conn_guard, &sql, &params);
        Ok(res)
    })
    .await?;

    match inner_res? {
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
    let (pool, sql) = get_stmt_parts(res)?;
    let params = extract_params(&args[1])?;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let result = all_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        return Ok(rows_to_value(result?));
    }

    // ── Async fallback (pool exhausted) ────────────────────────
    let permit = pool
        .semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    let conn_arc = pool.idle_conns.lock().unwrap().pop().unwrap();
    let conn_guard = PooledConnGuard {
        conn: Some(conn_arc),
        idle_conns: Arc::clone(&pool.idle_conns),
        _permit: Some(permit),
    };

    let inner_res = run_blocking(move || {
        let res = all_query_core(&conn_guard, &sql, &params);
        Ok(res)
    })
    .await?;

    Ok(rows_to_value(inner_res?))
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
    let (pool, sql) = get_stmt_parts(res)?;
    let params = extract_params(&args[1])?;

    // ── Inline fast path ───────────────────────────────────────
    if let Some((permit, conn)) = acquire_conn_sync(&pool) {
        let rows = all_query_core(&conn, &sql, &params);
        return_conn(&pool, conn, permit);
        let value_rows: VecDeque<HashMap<RcStr, Value>> =
            rows?.into_iter().map(send_row_to_map).collect();
        return Ok(Value::resource(ResourceDef {
            type_name: "Cursor".into(),
            fields: Mutex::new(HashMap::new()),
            handle: Arc::new(Mutex::new(Some(
                Box::new(CursorHandle { rows: value_rows }) as Box<dyn std::any::Any + Send>,
            ))),
        }));
    }

    // ── Async fallback (pool exhausted) ────────────────────────
    let permit = pool
        .semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|e| e.to_string())?;
    let conn_arc = pool.idle_conns.lock().unwrap().pop().unwrap();
    let conn_guard = PooledConnGuard {
        conn: Some(conn_arc),
        idle_conns: Arc::clone(&pool.idle_conns),
        _permit: Some(permit),
    };

    let inner_res = run_blocking(move || {
        let res = all_query_core(&conn_guard, &sql, &params);
        Ok(res)
    })
    .await?;

    let rows: Vec<SendRow> = inner_res?;

    let value_rows: VecDeque<HashMap<RcStr, Value>> =
        rows.into_iter().map(send_row_to_map).collect();

    Ok(Value::resource(ResourceDef {
        type_name: "Cursor".into(),
        fields: Mutex::new(HashMap::new()),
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
