//! MySQL driver — implements the `config database { driver: "mysql" }` surface
//! plus a low-level `__mysql_*` builtin set parallel to `__pg_*` and `__sqlite_*`.
//!
//! Backed by `mysql_async` (pure-rust async driver, tokio-native).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use mysql_async::prelude::*;
use mysql_async::{Conn, Pool, Row, Value as MyValue};

use ryo_value::config_registry::ConfigService;
use ryo_value::value::{GcCell, RcStr, ResourceDef, ResourceKind, RyoMap, Value};

const DEFAULT_MYSQL_POOL_SIZE: usize = 10;

// ── Per-config pool cache ──────────────────────────────────────

fn config_pools() -> &'static Mutex<HashMap<String, Pool>> {
    static POOLS: OnceLock<Mutex<HashMap<String, Pool>>> = OnceLock::new();
    POOLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop all cached pools at server shutdown.
pub fn close_all_config_pools() {
    if let Ok(mut map) = config_pools().lock() {
        // mysql_async Pool::disconnect is async, but Drop closes connections lazily.
        map.clear();
    }
}

// ── URL builder ────────────────────────────────────────────────

/// Build a MySQL connection URL from a [`ConfigService`].
///
/// Accepts:
/// - `url: "mysql://user:pass@host:port/dbname"` (preferred)
/// - host-group: `host`, `port`, `database`, `username`, `password`
pub fn build_mysql_url(svc: &ConfigService) -> Result<String, String> {
    let url = svc.get_str("url");
    let has_host_group = svc.get_str("host").is_some()
        || svc.fields.contains_key("port")
        || svc.get_str("database").is_some()
        || svc.get_str("username").is_some()
        || svc.fields.contains_key("password");

    if url.is_some() && has_host_group {
        return Err(format!(
            "E-DB-006: config database '{}' cannot mix `url` with host-group fields \
             (host/port/database/username/password). Pick one form.",
            svc.name
        ));
    }

    if let Some(u) = url {
        return Ok(u.to_string());
    }

    let host = svc.get_str("host").unwrap_or("localhost");
    let port = svc.get_num("port").map(|n| n as u16).unwrap_or(3306);
    let database = svc.get_str("database").ok_or_else(|| {
        format!(
            "E-DB-010: config database '{}' (driver=mysql) requires either `url` \
             or `database` (the database name)",
            svc.name
        )
    })?;
    let user = svc.get_str("username").unwrap_or("root");
    let password = svc.get_str("password");

    let mut url = String::from("mysql://");
    url.push_str(&urlencode(user));
    if let Some(pw) = password {
        url.push(':');
        url.push_str(&urlencode(pw));
    }
    url.push('@');
    url.push_str(host);
    url.push(':');
    url.push_str(&port.to_string());
    url.push('/');
    url.push_str(&urlencode(database));
    Ok(url)
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

// ── Placeholder normalization ──────────────────────────────────

/// Rewrite Postgres-style `$1, $2, …` placeholders into MySQL `?` placeholders.
///
/// The order of `$N` occurrences in the SQL determines the param order. This
/// matches the spec promise that user code may write `$N` placeholders against
/// any driver. `?` placeholders are passed through unchanged. `$N` inside
/// single-quoted string literals is left alone.
///
/// This is intentionally simple: it does not parse SQL, but it does respect
/// single-quoted strings (the SQL standard form). Double-quoted identifiers
/// and dollar-quoted strings (`$tag$ ... $tag$`) are not used by user code in
/// practice for MySQL and are not specially handled.
pub fn normalize_placeholders(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        let c = bytes[i];
        if in_string {
            out.push(c as char);
            if c == b'\'' {
                // Check for escaped quote: ''
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                in_string = false;
            }
            i += 1;
            continue;
        }
        if c == b'\'' {
            in_string = true;
            out.push('\'');
            i += 1;
            continue;
        }
        if c == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            // Skip the digits
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            out.push('?');
            continue;
        }
        out.push(c as char);
        i += 1;
    }
    out
}

// ── Param + row conversion ─────────────────────────────────────

fn ryo_to_my(v: &Value) -> MyValue {
    if let Some(n) = v.as_number() {
        if n.fract() == 0.0 && n.is_finite() {
            MyValue::Int(n as i64)
        } else {
            MyValue::Float(n as f32)
        }
    } else if let Some(s) = v.as_str_val() {
        MyValue::Bytes(s.as_bytes().to_vec())
    } else if let Some(b) = v.as_bool() {
        MyValue::Int(b as i64)
    } else {
        MyValue::NULL
    }
}

fn my_to_ryo(mv: MyValue) -> Value {
    match mv {
        MyValue::NULL => Value::null(),
        MyValue::Int(n) => Value::number(n as f64),
        MyValue::UInt(n) => Value::number(n as f64),
        MyValue::Float(n) => Value::number(n as f64),
        MyValue::Double(n) => Value::number(n),
        MyValue::Bytes(bs) => match String::from_utf8(bs) {
            Ok(s) => Value::str(&s),
            Err(e) => Value::bytes(e.into_bytes()),
        },
        MyValue::Date(year, mon, day, hr, min, sec, micro) => Value::str(&format!(
            "{year:04}-{mon:02}-{day:02} {hr:02}:{min:02}:{sec:02}.{micro:06}"
        )),
        MyValue::Time(neg, days, hr, min, sec, micro) => {
            let sign = if neg { "-" } else { "" };
            Value::str(&format!(
                "{sign}{days}d {hr:02}:{min:02}:{sec:02}.{micro:06}"
            ))
        }
    }
}

fn extract_params_from_slice(args: &[Value]) -> Vec<MyValue> {
    if args.is_empty() {
        return Vec::new();
    }
    if args.len() == 1
        && let Some(list) = args[0].as_list()
    {
        return list.iter().map(ryo_to_my).collect();
    }
    args.iter().map(ryo_to_my).collect()
}

fn row_to_map(row: Row) -> RyoMap {
    let cols = row.columns();
    let names: Vec<RcStr> = cols
        .iter()
        .map(|c| Arc::from(c.name_str().as_ref()))
        .collect();
    drop(cols);

    let mut out = RyoMap::with_capacity(names.len());
    let unwrapped = row.unwrap();
    for (name, val) in names.into_iter().zip(unwrapped) {
        out.insert_new(name, my_to_ryo(val));
    }
    out
}

// ── Pool building ──────────────────────────────────────────────

async fn get_or_build_pool(svc: &ConfigService) -> Result<Pool, String> {
    if let Some(p) = config_pools().lock().unwrap().get(&svc.name).cloned() {
        return Ok(p);
    }

    let url = build_mysql_url(svc)?;

    let pool_block = svc
        .blocks
        .iter()
        .find(|(n, _, _)| n == "pool")
        .map(|(_, _, f)| f);
    let max = pool_block
        .and_then(|f| f.get("max").and_then(|v| v.as_num()))
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MYSQL_POOL_SIZE)
        .max(1);

    let opts = mysql_async::OptsBuilder::from_opts(
        mysql_async::Opts::from_url(&url)
            .map_err(|e| format!("E-DB-030: invalid mysql URL for '{}': {}", svc.name, e))?,
    )
    .pool_opts(
        mysql_async::PoolOpts::default().with_constraints(
            mysql_async::PoolConstraints::new(0, max)
                .ok_or_else(|| format!("E-DB-005: invalid pool size {max} for '{}'", svc.name))?,
        ),
    );

    let pool = Pool::new(opts);

    // Verify connectivity once.
    let _conn = pool
        .get_conn()
        .await
        .map_err(|e| format!("E-DB-030: mysql connect failed for '{}': {}", svc.name, e))?;

    let mut map = config_pools().lock().unwrap();
    let cached = map.entry(svc.name.clone()).or_insert(pool).clone();
    Ok(cached)
}

// ── Public config-aware API ────────────────────────────────────

pub async fn config_query(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query_inner(svc, Cow::Owned(normalize_placeholders(sql)), params).await
}

async fn config_query_inner(
    svc: &ConfigService,
    sql: Cow<'_, str>,
    params: &[Value],
) -> Result<Value, String> {
    let pool = get_or_build_pool(svc).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| format!("E-DB-031: pool exhausted for '{}': {}", svc.name, e))?;

    let my_params = extract_params_from_slice(params);

    let rows: Vec<Row> = if my_params.is_empty() {
        conn.query(sql.as_ref())
            .await
            .map_err(|e| format!("E-DB-003: mysql query error: {}", e))?
    } else {
        conn.exec(sql.as_ref(), my_params)
            .await
            .map_err(|e| format!("E-DB-003: mysql query error: {}", e))?
    };

    let values: Vec<Value> = rows
        .into_iter()
        .map(|r| Value::map(row_to_map(r)))
        .collect();
    Ok(Value::list(values))
}

pub async fn config_query_one(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query_one_inner(svc, Cow::Owned(normalize_placeholders(sql)), params).await
}

async fn config_query_one_inner(
    svc: &ConfigService,
    sql: Cow<'_, str>,
    params: &[Value],
) -> Result<Value, String> {
    let pool = get_or_build_pool(svc).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| format!("E-DB-031: pool exhausted for '{}': {}", svc.name, e))?;

    let my_params = extract_params_from_slice(params);
    let row: Option<Row> = if my_params.is_empty() {
        conn.query_first(sql.as_ref())
            .await
            .map_err(|e| format!("E-DB-003: mysql query error: {}", e))?
    } else {
        conn.exec_first(sql.as_ref(), my_params)
            .await
            .map_err(|e| format!("E-DB-003: mysql query error: {}", e))?
    };

    Ok(row
        .map(|r| Value::map(row_to_map(r)))
        .unwrap_or_else(Value::null))
}

pub async fn config_execute(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_execute_inner(svc, Cow::Owned(normalize_placeholders(sql)), params).await
}

async fn config_execute_inner(
    svc: &ConfigService,
    sql: Cow<'_, str>,
    params: &[Value],
) -> Result<Value, String> {
    let pool = get_or_build_pool(svc).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| format!("E-DB-031: pool exhausted for '{}': {}", svc.name, e))?;

    let my_params = extract_params_from_slice(params);

    if my_params.is_empty() {
        conn.query_drop(sql.as_ref())
            .await
            .map_err(|e| format!("E-DB-003: mysql execute error: {}", e))?;
    } else {
        conn.exec_drop(sql.as_ref(), my_params)
            .await
            .map_err(|e| format!("E-DB-003: mysql execute error: {}", e))?;
    }

    Ok(Value::number(conn.affected_rows() as f64))
}

pub async fn config_query_plan(
    svc: &ConfigService,
    normalized_sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query_inner(svc, Cow::Borrowed(normalized_sql), params).await
}

pub async fn config_query_one_plan(
    svc: &ConfigService,
    normalized_sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query_one_inner(svc, Cow::Borrowed(normalized_sql), params).await
}

pub async fn config_execute_plan(
    svc: &ConfigService,
    normalized_sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_execute_inner(svc, Cow::Borrowed(normalized_sql), params).await
}

// ── Transaction handle ─────────────────────────────────────────

pub struct MyTxHandle {
    pub conn: Option<Conn>,
    pub committed: bool,
    pub config_name: String,
}

pub async fn config_transaction(svc: &ConfigService) -> Result<Value, String> {
    let pool = get_or_build_pool(svc).await?;
    let mut conn = pool
        .get_conn()
        .await
        .map_err(|e| format!("E-DB-031: pool exhausted for '{}': {}", svc.name, e))?;

    conn.query_drop("START TRANSACTION")
        .await
        .map_err(|e| format!("E-DB-003: START TRANSACTION failed: {}", e))?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("config_name"), Value::str(&svc.name));
    fields.insert(Arc::from("driver"), Value::str("mysql"));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::MyTransaction,
        fields: GcCell::new(fields),
        handle: Arc::new(Mutex::new(Some(Box::new(MyTxHandle {
            conn: Some(conn),
            committed: false,
            config_name: svc.name.clone(),
        })
            as Box<dyn std::any::Any + Send>))),
    }))
}

pub async fn mytx_query(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    let mut conn = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<MyTxHandle>()
            .ok_or("Resource is not a MyTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        tx.conn.take().ok_or("MyTransaction conn missing")?
        // handle dropped here
    };

    let normalized = normalize_placeholders(sql);
    let my_params = extract_params_from_slice(params);

    let rows: Result<Vec<Row>, String> = if my_params.is_empty() {
        conn.query(normalized.as_str())
            .await
            .map_err(|e| format!("E-DB-003: mysql tx query error: {}", e))
    } else {
        conn.exec(normalized.as_str(), my_params)
            .await
            .map_err(|e| format!("E-DB-003: mysql tx query error: {}", e))
    };

    let mut handle = res.handle.lock().unwrap();
    if let Some(any) = handle.as_mut()
        && let Some(tx) = any.downcast_mut::<MyTxHandle>()
    {
        tx.conn = Some(conn);
    }

    let rows = rows?;
    let values: Vec<Value> = rows
        .into_iter()
        .map(|r| Value::map(row_to_map(r)))
        .collect();
    Ok(Value::list(values))
}

pub async fn mytx_execute(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    let mut conn = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<MyTxHandle>()
            .ok_or("Resource is not a MyTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        tx.conn.take().ok_or("MyTransaction conn missing")?
        // handle dropped here
    };

    let normalized = normalize_placeholders(sql);
    let my_params = extract_params_from_slice(params);

    let result: Result<u64, String> = async {
        if my_params.is_empty() {
            conn.query_drop(normalized.as_str())
                .await
                .map_err(|e| format!("E-DB-003: mysql tx execute error: {}", e))?;
        } else {
            conn.exec_drop(normalized.as_str(), my_params)
                .await
                .map_err(|e| format!("E-DB-003: mysql tx execute error: {}", e))?;
        }
        Ok(conn.affected_rows())
    }
    .await;

    let mut handle = res.handle.lock().unwrap();
    if let Some(any) = handle.as_mut()
        && let Some(tx) = any.downcast_mut::<MyTxHandle>()
    {
        tx.conn = Some(conn);
    }
    Ok(Value::number(result? as f64))
}

pub async fn mytx_commit(res: &ResourceDef) -> Result<Value, String> {
    let mut conn = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<MyTxHandle>()
            .ok_or("Resource is not a MyTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        let conn = tx.conn.take().ok_or("MyTransaction conn missing")?;
        tx.committed = true;
        conn
        // handle dropped here
    };

    conn.query_drop("COMMIT")
        .await
        .map_err(|e| format!("E-DB-003: COMMIT failed: {}", e))?;
    Ok(Value::null())
}

pub async fn mytx_rollback(res: &ResourceDef) -> Result<Value, String> {
    let mut conn = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<MyTxHandle>()
            .ok_or("Resource is not a MyTransaction")?;
        if tx.committed {
            return Err("Transaction already committed — cannot rollback".into());
        }
        let conn = tx.conn.take().ok_or("MyTransaction conn missing")?;
        tx.committed = true;
        conn
        // handle dropped here
    };

    conn.query_drop("ROLLBACK")
        .await
        .map_err(|e| format!("E-DB-003: ROLLBACK failed: {}", e))?;
    Ok(Value::null())
}

// ── Low-level builtin dispatcher (parallel to __pg_*) ─────────

pub async fn call(name: &str) -> Option<Result<Value, String>> {
    match name {
        // No low-level builtins are wired yet; the high-level config API
        // covers all `database.*` calls. Reserved for parity with `__pg_*`
        // and future direct-handle use.
        _ => Some(Err(format!("Unknown mysql builtin: {name}"))),
    }
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_value::config_registry::ConfigValue;

    fn svc(fields: &[(&str, ConfigValue)]) -> ConfigService {
        let mut map = HashMap::new();
        for (k, v) in fields {
            map.insert((*k).to_string(), v.clone());
        }
        ConfigService {
            kind: "database".to_string(),
            name: "default".to_string(),
            fields: map,
            blocks: Vec::new(),
            test_only: false,
        }
    }

    #[test]
    fn build_mysql_url_uses_url_field() {
        let s = svc(&[("url", ConfigValue::Str("mysql://u:p@h:3306/db".to_string()))]);
        assert_eq!(build_mysql_url(&s).unwrap(), "mysql://u:p@h:3306/db");
    }

    #[test]
    fn build_mysql_url_assembles_from_host_group() {
        let s = svc(&[
            ("host", ConfigValue::Str("db.example.com".to_string())),
            ("port", ConfigValue::Num(3307.0)),
            ("database", ConfigValue::Str("app".to_string())),
            ("username", ConfigValue::Str("alice".to_string())),
            ("password", ConfigValue::Str("p@ss".to_string())),
        ]);
        let url = build_mysql_url(&s).unwrap();
        assert!(url.starts_with("mysql://alice:"));
        assert!(url.contains("@db.example.com:3307/app"));
        assert!(url.contains("%40")); // '@' encoded in password
    }

    #[test]
    fn build_mysql_url_rejects_mixed_forms() {
        let s = svc(&[
            ("url", ConfigValue::Str("mysql://h/db".to_string())),
            ("port", ConfigValue::Num(3306.0)),
        ]);
        let err = build_mysql_url(&s).unwrap_err();
        assert!(err.contains("E-DB-006"), "got {err}");
    }

    #[test]
    fn normalize_placeholders_basic() {
        assert_eq!(
            normalize_placeholders("SELECT * FROM t WHERE id = $1 AND name = $2"),
            "SELECT * FROM t WHERE id = ? AND name = ?"
        );
    }

    #[test]
    fn normalize_placeholders_handles_double_digits() {
        assert_eq!(
            normalize_placeholders("SELECT $10, $11, $1"),
            "SELECT ?, ?, ?"
        );
    }

    #[test]
    fn normalize_placeholders_passes_question_marks() {
        assert_eq!(
            normalize_placeholders("INSERT INTO t VALUES (?, ?)"),
            "INSERT INTO t VALUES (?, ?)"
        );
    }

    #[test]
    fn normalize_placeholders_ignores_quoted_dollar() {
        assert_eq!(
            normalize_placeholders("SELECT 'price: $5' FROM t WHERE id = $1"),
            "SELECT 'price: $5' FROM t WHERE id = ?"
        );
    }

    #[test]
    fn normalize_placeholders_handles_escaped_quote() {
        assert_eq!(
            normalize_placeholders("SELECT 'it''s $1' FROM t WHERE id = $1"),
            "SELECT 'it''s $1' FROM t WHERE id = ?"
        );
    }
}
