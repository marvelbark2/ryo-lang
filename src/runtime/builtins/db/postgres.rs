use std::collections::HashMap;
use std::sync::Arc;

use deadpool_postgres::{Config, ManagerConfig, Pool, RecyclingMethod, Runtime};
use tokio_postgres::types::ToSql;
use tokio_postgres::{NoTls, Row, Statement};

use crate::runtime::value::{GcCell, RcStr, ResourceDef, Value};

// ── Resource Handles ───────────────────────────────────────────

/// Database handle wrapping a high-performance connection pool.
struct PgHandle {
    pool: Pool,
}

/// Prepared statement handle: caches the SQL + column metadata.
struct PgStmtHandle {
    pool: Pool,
    sql: String,
    col_names: Vec<RcStr>,
}

/// Cursor: rows pre-fetched in one batch for streaming.
struct PgCursorHandle {
    rows: std::collections::VecDeque<HashMap<RcStr, Value>>,
}

// ── Send-safe parameter bridge ─────────────────────────────────

/// Parameters extracted from Ryo Values before entering postgres calls.
/// Boxed as trait objects for tokio-postgres's generic API.
enum PgParam {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Null,
}

impl PgParam {
    fn as_sql(&self) -> &(dyn ToSql + Sync) {
        match self {
            PgParam::Int(n) => n,
            PgParam::Float(n) => n,
            PgParam::Text(s) => s,
            PgParam::Bool(b) => b,
            PgParam::Null => &Option::<String>::None as &(dyn ToSql + Sync),
        }
    }
}

// ── Dispatcher ─────────────────────────────────────────────────

pub async fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__pg_connect" => Some(pg_connect(args).await),
        "__pg_close" => pg_close(args),
        "__pg_prepare" => Some(pg_prepare(args).await),
        "__pg_finalize" => pg_finalize(args),
        "__pg_run" => Some(pg_run(args).await),
        "__pg_get" => Some(pg_get(args).await),
        "__pg_all" => Some(pg_all(args).await),
        "__pg_cursor" => Some(pg_open_cursor(args).await),
        "__pg_step" => pg_step(args),
        "__pg_cursor_close" => pg_close_cursor(args),
        _ => None,
    }
}

// ── Helpers ────────────────────────────────────────────────────

fn extract_params(param_val: &Value) -> Result<Vec<PgParam>, String> {
    let list = param_val
        .as_list()
        .ok_or_else(|| "Expected a list of parameters".to_string())?;
    Ok(list
        .iter()
        .map(|v| {
            if let Some(n) = v.as_number() {
                if n.fract() == 0.0 && n.is_finite() {
                    PgParam::Int(n as i64)
                } else {
                    PgParam::Float(n)
                }
            } else if let Some(s) = v.as_str_val() {
                PgParam::Text(s.to_string())
            } else if let Some(b) = v.as_bool() {
                PgParam::Bool(b)
            } else {
                PgParam::Null
            }
        })
        .collect())
}

fn params_as_refs(params: &[PgParam]) -> Vec<&(dyn ToSql + Sync)> {
    params.iter().map(|p| p.as_sql()).collect()
}

fn get_pool(res: &ResourceDef) -> Result<Pool, String> {
    let borrow = res.handle.lock().unwrap();
    let any = borrow
        .as_ref()
        .ok_or_else(|| "PostgreSQL connection is closed".to_string())?;
    let db = any
        .downcast_ref::<PgHandle>()
        .ok_or_else(|| "Resource is not a PostgreSQL Database".to_string())?;
    Ok(db.pool.clone())
}

fn get_stmt_parts(res: &ResourceDef) -> Result<(Pool, String, Vec<RcStr>), String> {
    let borrow = res.handle.lock().unwrap();
    let any = borrow
        .as_ref()
        .ok_or_else(|| "Statement has been finalized".to_string())?;
    let h = any
        .downcast_ref::<PgStmtHandle>()
        .ok_or_else(|| "Resource is not a PostgreSQL Statement".to_string())?;
    Ok((h.pool.clone(), h.sql.clone(), h.col_names.clone()))
}

/// Convert a postgres Row into a Ryo Value::map using pre-cached column names.
#[inline]
fn row_to_map(row: &Row, col_names: &[RcStr]) -> HashMap<RcStr, Value> {
    let mut map = Value::take_pooled_map();
    for (i, name) in col_names.iter().enumerate() {
        let val = read_column(row, i);
        map.insert(name.clone(), val);
    }
    map
}

/// Read a single column from a Row into a Ryo Value.
/// Tries integer first (most common for PKs), then float, then text.
#[inline]
fn read_column(row: &Row, idx: usize) -> Value {
    use tokio_postgres::types::Type;
    let col_type = row.columns()[idx].type_();

    match *col_type {
        Type::INT2 => match row.try_get::<_, i16>(idx) {
            Ok(n) => Value::number(n as f64),
            Err(_) => Value::null(),
        },
        Type::INT4 => match row.try_get::<_, i32>(idx) {
            Ok(n) => Value::number(n as f64),
            Err(_) => Value::null(),
        },
        Type::INT8 | Type::OID => match row.try_get::<_, i64>(idx) {
            Ok(n) => Value::number(n as f64),
            Err(_) => Value::null(),
        },
        Type::FLOAT4 => match row.try_get::<_, f32>(idx) {
            Ok(n) => Value::number(n as f64),
            Err(_) => Value::null(),
        },
        Type::FLOAT8 | Type::NUMERIC => match row.try_get::<_, f64>(idx) {
            Ok(n) => Value::number(n),
            Err(_) => Value::null(),
        },
        Type::BOOL => match row.try_get::<_, bool>(idx) {
            Ok(b) => Value::bool_(b),
            Err(_) => Value::null(),
        },
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            match row.try_get::<_, String>(idx) {
                Ok(s) => Value::str(&s),
                Err(_) => Value::null(),
            }
        }
        Type::JSON | Type::JSONB => match row.try_get::<_, serde_json::Value>(idx) {
            Ok(v) => json_to_value(&v),
            Err(_) => Value::null(),
        },
        _ => {
            // Fallback: try string representation
            match row.try_get::<_, String>(idx) {
                Ok(s) => Value::str(&s),
                Err(_) => Value::null(),
            }
        }
    }
}

/// Convert serde_json::Value to Ryo Value.
fn json_to_value(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(b) => Value::bool_(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::number(i as f64)
            } else if let Some(f) = n.as_f64() {
                Value::number(f)
            } else {
                Value::null()
            }
        }
        serde_json::Value::String(s) => Value::str(s),
        serde_json::Value::Array(arr) => Value::list(arr.iter().map(json_to_value).collect()),
        serde_json::Value::Object(obj) => {
            let mut map = HashMap::new();
            for (k, val) in obj {
                map.insert(Arc::from(k.as_str()), json_to_value(val));
            }
            Value::map(map)
        }
    }
}

/// Extract column names from a prepared statement.
fn stmt_col_names(stmt: &Statement) -> Vec<RcStr> {
    stmt.columns().iter().map(|c| Arc::from(c.name())).collect()
}

/// Parse a connection string or build config from components.
/// Supports:
///   - Full connection string: "postgres://user:pass@host:port/dbname"
///   - Or just a DSN that tokio-postgres can parse
fn parse_connection_string(url: &str) -> Result<tokio_postgres::Config, String> {
    url.parse::<tokio_postgres::Config>()
        .map_err(|e| format!("Invalid PostgreSQL connection string: {}", e))
}

// ── Builtin Implementations ───────────────────────────────────

/// `__pg_connect(url, [max_connections])` → Resource("PgDatabase")
///
/// url: "postgres://user:pass@host:port/dbname" or key=value format
/// max_connections: optional, default 10
async fn pg_connect(args: &[Value]) -> Result<Value, String> {
    let url = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__pg_connect() expects a connection string")?
        .to_string();

    let max_connections = args
        .get(1)
        .and_then(|v| v.as_number())
        .map(|n| n as usize)
        .unwrap_or(10)
        .max(1);

    // Validate the connection string parses before building pool
    let pg_config = parse_connection_string(&url)?;

    let mut cfg = Config::new();
    // Extract parts from the parsed config for deadpool
    if let Some(hosts) = pg_config.get_hosts().first() {
        match hosts {
            tokio_postgres::config::Host::Tcp(h) => cfg.host = Some(h.clone()),
            #[cfg(unix)]
            tokio_postgres::config::Host::Unix(p) => {
                cfg.host = Some(p.to_string_lossy().into_owned())
            }
            #[cfg(not(unix))]
            _ => {}
        }
    }
    if let Some(ports) = pg_config.get_ports().first() {
        cfg.port = Some(*ports);
    }
    if let Some(user) = pg_config.get_user() {
        cfg.user = Some(user.to_string());
    }
    if let Some(pass) = pg_config.get_password() {
        cfg.password = Some(String::from_utf8_lossy(pass).into_owned());
    }
    if let Some(dbname) = pg_config.get_dbname() {
        cfg.dbname = Some(dbname.to_string());
    }
    cfg.manager = Some(ManagerConfig {
        recycling_method: RecyclingMethod::Fast,
    });

    let pool = cfg
        .create_pool(Some(Runtime::Tokio1), NoTls)
        .map_err(|e| format!("Failed to create connection pool: {}", e))?;

    // Resize pool to requested max
    pool.resize(max_connections);

    // Verify connectivity by getting one connection
    let _conn = pool
        .get()
        .await
        .map_err(|e| format!("Failed to connect to PostgreSQL: {}", e))?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("url"), Value::str(&url));

    Ok(Value::resource(ResourceDef {
        type_name: "PgDatabase".into(),
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(
            Box::new(PgHandle { pool }) as Box<dyn std::any::Any + Send>
        ))),
    }))
}

/// `__pg_close(db)` → null
fn pg_close(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__pg_close() expects a PgDatabase resource".into())),
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

/// `__pg_prepare(db, sql)` → Resource("PgStatement")
///
/// Prepares a statement on the server side for repeated execution.
/// Column names are cached for zero-alloc row reads.
async fn pg_prepare(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__pg_prepare() expects (db, sql)".into());
    }
    let db_res = args[0]
        .as_resource()
        .ok_or("__pg_prepare() first arg must be a PgDatabase resource")?;
    let sql = args[1]
        .as_str_val()
        .ok_or("__pg_prepare() second arg must be a SQL string")?
        .to_string();

    let pool = get_pool(db_res)?;

    // Prepare statement to get column metadata
    let client = pool.get().await.map_err(|e| format!("Pool error: {}", e))?;

    let stmt = client
        .prepare(&sql)
        .await
        .map_err(|e| format!("Prepare error: {}", e))?;

    let col_names = stmt_col_names(&stmt);

    let mut fields = HashMap::new();
    fields.insert(Arc::from("sql"), Value::str(&sql));

    Ok(Value::resource(ResourceDef {
        type_name: "PgStatement".into(),
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(Box::new(PgStmtHandle {
            pool,
            sql,
            col_names,
        })
            as Box<dyn std::any::Any + Send>))),
    }))
}

/// `__pg_finalize(stmt)` → null
fn pg_finalize(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__pg_finalize() expects a PgStatement resource".into())),
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

/// `__pg_run(stmt, params)` → { changes: number }
/// For INSERT/UPDATE/DELETE statements.
async fn pg_run(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__pg_run() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__pg_run() first arg must be a PgStatement resource")?;
    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    let (pool, sql, _col_names) = get_stmt_parts(res)?;

    let client = pool.get().await.map_err(|e| format!("Pool error: {}", e))?;

    let rows_affected = client
        .execute(&sql as &str, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL execute error: {}", e))?;

    let mut result: HashMap<RcStr, Value> = HashMap::new();
    result.insert(Arc::from("changes"), Value::number(rows_affected as f64));
    Ok(Value::map(result))
}

/// `__pg_get(stmt, params)` → map | null  (first row)
async fn pg_get(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__pg_get() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__pg_get() first arg must be a PgStatement resource")?;
    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    let (pool, sql, col_names) = get_stmt_parts(res)?;

    let client = pool.get().await.map_err(|e| format!("Pool error: {}", e))?;

    let row = client
        .query_opt(&sql as &str, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    match row {
        Some(r) => Ok(Value::map(row_to_map(&r, &col_names))),
        None => Ok(Value::null()),
    }
}

/// `__pg_all(stmt, params)` → list of maps
async fn pg_all(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__pg_all() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__pg_all() first arg must be a PgStatement resource")?;
    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    let (pool, sql, col_names) = get_stmt_parts(res)?;

    let client = pool.get().await.map_err(|e| format!("Pool error: {}", e))?;

    let rows = client
        .query(&sql as &str, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    let values: Vec<Value> = rows
        .iter()
        .map(|r| Value::map(row_to_map(r, &col_names)))
        .collect();

    Ok(Value::list(values))
}

/// `__pg_cursor(stmt, params)` → Resource("PgCursor")
/// Pre-fetches all rows for efficient streaming.
async fn pg_open_cursor(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("__pg_cursor() expects (stmt, params)".into());
    }
    let res = args[0]
        .as_resource()
        .ok_or("__pg_cursor() first arg must be a PgStatement resource")?;
    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    let (pool, sql, col_names) = get_stmt_parts(res)?;

    let client = pool.get().await.map_err(|e| format!("Pool error: {}", e))?;

    let rows = client
        .query(&sql as &str, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    let value_rows: std::collections::VecDeque<HashMap<RcStr, Value>> =
        rows.iter().map(|r| row_to_map(r, &col_names)).collect();

    Ok(Value::resource(ResourceDef {
        type_name: "PgCursor".into(),
        fields: GcCell::new(HashMap::new()),
        handle: Arc::new(std::sync::Mutex::new(Some(
            Box::new(PgCursorHandle { rows: value_rows }) as Box<dyn std::any::Any + Send>,
        ))),
    }))
}

/// `__pg_step(cursor)` → map | null
fn pg_step(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__pg_step() expects a PgCursor resource".into())),
    };

    let mut handle = res.handle.lock().unwrap();
    let any = match handle.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())),
    };
    let cursor = match any.downcast_mut::<PgCursorHandle>() {
        Some(c) => c,
        None => return Some(Err("Resource is not a PgCursor".into())),
    };

    match cursor.rows.pop_front() {
        Some(row) => Some(Ok(Value::map(row))),
        None => Some(Ok(Value::null())),
    }
}

/// `__pg_cursor_close(cursor)` → null
fn pg_close_cursor(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__pg_cursor_close() expects a PgCursor resource".into())),
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}
