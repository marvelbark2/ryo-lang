use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use smallvec::SmallVec;

/// Inline capacity for query parameters. Covers the common case (TFB: 1–2,
/// typical CRUD: ≤ 8) with zero heap allocation. Automatically falls back
/// to heap for large IN-list queries (1000+ ids, etc.).
const PARAMS_INLINE: usize = 8;

use bytes::BytesMut;
use tokio_postgres::types::{IsNull, ToSql, Type};
use tokio_postgres::{NoTls, Row, Statement};

use ryo_value::value::{
    FieldStore, GcCell, MapValueKey, RcStr, ResourceDef, ResourceKind, RyoMap, StructInstance,
    StructLayout, Value,
};

// ── Resource Handles ───────────────────────────────────────────

/// Database handle holding the connection URL for re-connecting.
struct PgHandle {
    url: String,
}

/// Prepared statement handle.
///
/// Direct `__pg_prepare()` statements keep their bound client alive inside the
/// handle. Config-backed `database.prepare()` statements only memoize the
/// target service + SQL so each worker resolves its own cached prepared
/// statement instead of funneling all traffic through one shared connection.
#[derive(Clone)]
enum PgStmtHandle {
    Direct {
        client: Arc<tokio_postgres::Client>,
        stmt: Statement,
        col_names: Arc<[RcStr]>,
    },
    Config {
        svc: Arc<ryo_value::config_registry::ConfigService>,
        sql: Arc<str>,
    },
}

/// Cursor: rows pre-fetched in one batch for streaming.
struct PgCursorHandle {
    rows: std::collections::VecDeque<RyoMap>,
}

// ── Send-safe parameter bridge ─────────────────────────────────

/// Parameters extracted from Ryo Values before entering postgres calls.
///
/// The integer and null variants implement [`ToSql`] manually rather than
/// delegating to the stock `i32` / `Option<String>` impls. This is critical
/// because Ryo is dynamically typed: the same param slot may bind to an
/// `INT4` column in one query and an `INT8` column in another, and a `null`
/// must be accepted by *any* column type. The stock impls reject mismatched
/// SQL types via `ToSql::accepts`, surfacing as
/// "error serializing parameter N".
#[derive(Debug)]
enum PgParam {
    /// Numeric integer accepted by INT2/INT4/INT8/OID.
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Array(Vec<PgParam>),
    /// Typeless NULL accepted by any postgres column type.
    Null,
}

impl ToSql for PgParam {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match self {
            PgParam::Int(n) => bind_int(*n, ty, out),
            PgParam::Float(n) => bind_float(*n, ty, out),
            PgParam::Text(s) => bind_text(s, ty, out),
            PgParam::Bool(b) => bind_bool(*b, ty, out),
            PgParam::Array(arr) => bind_array(arr, ty, out),
            PgParam::Null => Ok(IsNull::Yes),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        // Runtime validation happens inside `to_sql`.
        // This is intentional because PgParam is dynamically typed.
        true
    }

    tokio_postgres::types::to_sql_checked!();
}

fn bind_int(
    n: i64,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    match *ty {
        Type::INT2 => {
            let v: i16 = n
                .try_into()
                .map_err(|_| format!("integer {} out of range for postgres SMALLINT", n))?;
            v.to_sql(ty, out)
        }
        Type::INT4 => {
            let v: i32 = n
                .try_into()
                .map_err(|_| format!("integer {} out of range for postgres INTEGER", n))?;
            v.to_sql(ty, out)
        }
        Type::INT8 => n.to_sql(ty, out),
        Type::OID => {
            let v: u32 = n
                .try_into()
                .map_err(|_| format!("integer {} out of range for postgres OID", n))?;
            v.to_sql(ty, out)
        }
        Type::FLOAT4 => (n as f32).to_sql(ty, out),
        Type::FLOAT8 => (n as f64).to_sql(ty, out),
        Type::BOOL => (n != 0).to_sql(ty, out),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => n.to_string().to_sql(ty, out),
        _ => Err(format!(
            "cannot bind integer {} to postgres column of type {}",
            n, ty
        )
        .into()),
    }
}

fn bind_float(
    n: f64,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    match *ty {
        Type::FLOAT4 => (n as f32).to_sql(ty, out),
        Type::FLOAT8 => n.to_sql(ty, out),
        Type::NUMERIC => n.to_sql(ty, out),
        Type::INT2 => checked_float_to_i16(n)?.to_sql(ty, out),
        Type::INT4 => checked_float_to_i32(n)?.to_sql(ty, out),
        Type::INT8 => checked_float_to_i64(n)?.to_sql(ty, out),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => n.to_string().to_sql(ty, out),
        _ => Err(format!("cannot bind float {} to postgres column of type {}", n, ty).into()),
    }
}

fn bind_text(
    s: &str,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    match *ty {
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => s.to_sql(ty, out),

        // Optional convenience conversions.
        Type::BOOL => parse_bool(s)?.to_sql(ty, out),

        Type::INT2 => s
            .parse::<i16>()
            .map_err(|_| format!("cannot parse text {:?} as SMALLINT", s))?
            .to_sql(ty, out),

        Type::INT4 => s
            .parse::<i32>()
            .map_err(|_| format!("cannot parse text {:?} as INTEGER", s))?
            .to_sql(ty, out),

        Type::INT8 => s
            .parse::<i64>()
            .map_err(|_| format!("cannot parse text {:?} as BIGINT", s))?
            .to_sql(ty, out),

        Type::FLOAT4 => s
            .parse::<f32>()
            .map_err(|_| format!("cannot parse text {:?} as REAL", s))?
            .to_sql(ty, out),

        Type::FLOAT8 => s
            .parse::<f64>()
            .map_err(|_| format!("cannot parse text {:?} as DOUBLE PRECISION", s))?
            .to_sql(ty, out),

        _ => s.to_sql(ty, out),
    }
}

fn bind_bool(
    b: bool,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    match *ty {
        Type::BOOL => b.to_sql(ty, out),
        Type::INT2 => (if b { 1i16 } else { 0i16 }).to_sql(ty, out),
        Type::INT4 => (if b { 1i32 } else { 0i32 }).to_sql(ty, out),
        Type::INT8 => (if b { 1i64 } else { 0i64 }).to_sql(ty, out),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => {
            (if b { "true" } else { "false" }).to_sql(ty, out)
        }
        _ => Err(format!("cannot bind bool {} to postgres column of type {}", b, ty).into()),
    }
}

fn bind_array(
    arr: &[PgParam],
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
    match *ty {
        Type::INT2_ARRAY => {
            let values = collect_array::<i16>(arr, "SMALLINT[]", param_to_i16)?;
            values.to_sql(ty, out)
        }

        Type::INT4_ARRAY => {
            let values = collect_array::<i32>(arr, "INTEGER[]", param_to_i32)?;
            values.to_sql(ty, out)
        }

        Type::INT8_ARRAY => {
            let values = collect_array::<i64>(arr, "BIGINT[]", param_to_i64)?;
            values.to_sql(ty, out)
        }

        Type::OID_ARRAY => {
            let values = collect_array::<u32>(arr, "OID[]", param_to_u32)?;
            values.to_sql(ty, out)
        }

        Type::FLOAT4_ARRAY => {
            let values = collect_array::<f32>(arr, "REAL[]", param_to_f32)?;
            values.to_sql(ty, out)
        }

        Type::FLOAT8_ARRAY => {
            let values = collect_array::<f64>(arr, "DOUBLE PRECISION[]", param_to_f64)?;
            values.to_sql(ty, out)
        }

        Type::BOOL_ARRAY => {
            let values = collect_array::<bool>(arr, "BOOLEAN[]", param_to_bool)?;
            values.to_sql(ty, out)
        }

        Type::TEXT_ARRAY | Type::VARCHAR_ARRAY | Type::BPCHAR_ARRAY | Type::NAME_ARRAY => {
            let values = collect_array::<String>(arr, "TEXT[]", param_to_string)?;
            values.to_sql(ty, out)
        }

        _ => Err(format!(
            "cannot bind array parameter to postgres column of type {}",
            ty
        )
        .into()),
    }
}

fn collect_array<T>(
    arr: &[PgParam],
    pg_type_name: &'static str,
    convert: fn(&PgParam) -> Result<T, Box<dyn std::error::Error + Sync + Send>>,
) -> Result<Vec<Option<T>>, Box<dyn std::error::Error + Sync + Send>>
where
    T: ToSql + Sync,
{
    let mut values = Vec::with_capacity(arr.len());

    for elem in arr {
        match elem {
            PgParam::Null => values.push(None),

            PgParam::Array(_) => {
                return Err(format!(
                    "nested arrays are not supported for postgres {}",
                    pg_type_name
                )
                .into());
            }

            other => {
                let value = convert(other)?;
                values.push(Some(value));
            }
        }
    }

    Ok(values)
}

fn param_to_i16(p: &PgParam) -> Result<i16, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => (*n)
            .try_into()
            .map_err(|_| format!("integer {} out of range for SMALLINT[]", n).into()),

        PgParam::Float(n) => checked_float_to_i16(*n),

        PgParam::Text(s) => s
            .parse::<i16>()
            .map_err(|_| format!("cannot parse text {:?} as SMALLINT[] element", s).into()),

        PgParam::Bool(b) => Ok(if *b { 1i16 } else { 0i16 }),

        other => Err(format!("cannot bind {:?} as SMALLINT[] element", other).into()),
    }
}

fn param_to_i32(p: &PgParam) -> Result<i32, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => (*n)
            .try_into()
            .map_err(|_| format!("integer {} out of range for INTEGER[]", n).into()),

        PgParam::Float(n) => checked_float_to_i32(*n),

        PgParam::Text(s) => s
            .parse::<i32>()
            .map_err(|_| format!("cannot parse text {:?} as INTEGER[] element", s).into()),

        PgParam::Bool(b) => Ok(if *b { 1i32 } else { 0i32 }),

        other => Err(format!("cannot bind {:?} as INTEGER[] element", other).into()),
    }
}

fn param_to_i64(p: &PgParam) -> Result<i64, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => Ok(*n),

        PgParam::Float(n) => checked_float_to_i64(*n),

        PgParam::Text(s) => s
            .parse::<i64>()
            .map_err(|_| format!("cannot parse text {:?} as BIGINT[] element", s).into()),

        PgParam::Bool(b) => Ok(if *b { 1i64 } else { 0i64 }),

        other => Err(format!("cannot bind {:?} as BIGINT[] element", other).into()),
    }
}

fn param_to_u32(p: &PgParam) -> Result<u32, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => (*n)
            .try_into()
            .map_err(|_| format!("integer {} out of range for OID[]", n).into()),

        PgParam::Text(s) => s
            .parse::<u32>()
            .map_err(|_| format!("cannot parse text {:?} as OID[] element", s).into()),

        other => Err(format!("cannot bind {:?} as OID[] element", other).into()),
    }
}
fn param_to_f32(p: &PgParam) -> Result<f32, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => Ok(*n as f32),

        PgParam::Float(n) => {
            if !n.is_finite() {
                return Err(format!("cannot bind non-finite float {} as REAL[] element", n).into());
            }

            if *n < f32::MIN as f64 || *n > f32::MAX as f64 {
                return Err(format!("float {} out of range for REAL[] element", n).into());
            }

            Ok(*n as f32)
        }

        PgParam::Text(s) => s
            .parse::<f32>()
            .map_err(|_| format!("cannot parse text {:?} as REAL[] element", s).into()),

        other => Err(format!("cannot bind {:?} as REAL[] element", other).into()),
    }
}

fn param_to_f64(p: &PgParam) -> Result<f64, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Int(n) => Ok(*n as f64),

        PgParam::Float(n) => {
            if !n.is_finite() {
                return Err(format!(
                    "cannot bind non-finite float {} as DOUBLE PRECISION[] element",
                    n
                )
                .into());
            }

            Ok(*n)
        }

        PgParam::Text(s) => s
            .parse::<f64>()
            .map_err(|_| format!("cannot parse text {:?} as DOUBLE PRECISION[] element", s).into()),

        other => Err(format!("cannot bind {:?} as DOUBLE PRECISION[] element", other).into()),
    }
}

fn param_to_bool(p: &PgParam) -> Result<bool, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Bool(b) => Ok(*b),

        PgParam::Int(n) => Ok(*n != 0),

        PgParam::Text(s) => parse_bool(s),

        other => Err(format!("cannot bind {:?} as BOOLEAN[] element", other).into()),
    }
}

fn param_to_string(p: &PgParam) -> Result<String, Box<dyn std::error::Error + Sync + Send>> {
    match p {
        PgParam::Text(s) => Ok(s.clone()),
        PgParam::Int(n) => Ok(n.to_string()),
        PgParam::Float(n) => Ok(n.to_string()),
        PgParam::Bool(b) => Ok(if *b { "true".into() } else { "false".into() }),

        other => Err(format!("cannot bind {:?} as TEXT[] element", other).into()),
    }
}

fn checked_float_to_i16(n: f64) -> Result<i16, Box<dyn std::error::Error + Sync + Send>> {
    if !n.is_finite() {
        return Err(format!("cannot bind non-finite float {} as SMALLINT", n).into());
    }

    if n.fract() != 0.0 {
        return Err(format!("cannot bind non-integer float {} as SMALLINT", n).into());
    }

    if n < i16::MIN as f64 || n > i16::MAX as f64 {
        return Err(format!("float {} out of range for SMALLINT", n).into());
    }

    Ok(n as i16)
}

fn checked_float_to_i32(n: f64) -> Result<i32, Box<dyn std::error::Error + Sync + Send>> {
    if !n.is_finite() {
        return Err(format!("cannot bind non-finite float {} as INTEGER", n).into());
    }

    if n.fract() != 0.0 {
        return Err(format!("cannot bind non-integer float {} as INTEGER", n).into());
    }

    if n < i32::MIN as f64 || n > i32::MAX as f64 {
        return Err(format!("float {} out of range for INTEGER", n).into());
    }

    Ok(n as i32)
}
fn checked_float_to_i64(n: f64) -> Result<i64, Box<dyn std::error::Error + Sync + Send>> {
    if !n.is_finite() {
        return Err(format!("cannot bind non-finite float {} as BIGINT", n).into());
    }

    if n.fract() != 0.0 {
        return Err(format!("cannot bind non-integer float {} as BIGINT", n).into());
    }

    if n < i64::MIN as f64 || n > i64::MAX as f64 {
        return Err(format!("float {} out of range for BIGINT", n).into());
    }

    Ok(n as i64)
}

fn parse_bool(s: &str) -> Result<bool, Box<dyn std::error::Error + Sync + Send>> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "t" | "yes" | "y" | "1" | "on" => Ok(true),
        "false" | "f" | "no" | "n" | "0" | "off" => Ok(false),
        _ => Err(format!("cannot parse text {:?} as BOOLEAN", s).into()),
    }
}
impl PgParam {
    fn as_sql(&self) -> &(dyn ToSql + Sync) {
        self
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

fn extract_params(param_val: &Value) -> Result<SmallVec<[PgParam; PARAMS_INLINE]>, String> {
    let list = param_val
        .as_list()
        .ok_or_else(|| "Expected a list of parameters".to_string())?;
    Ok(list
        .iter()
        .map(|v| {
            if let Some(n) = v.as_number() {
                if n.fract() == 0.0
                    && n.is_finite()
                    && (i64::MIN as f64..=i64::MAX as f64).contains(&n)
                {
                    PgParam::Int(n as i64)
                } else {
                    PgParam::Float(n)
                }
            } else if let Some(s) = v.as_str_val() {
                PgParam::Text(s.to_string())
            } else if let Some(b) = v.as_bool() {
                PgParam::Bool(b)
            } else if let Some(arr) = v.as_list() {
                let parsed = arr
                    .iter()
                    .map(|item| {
                        if let Some(s) = item.as_str_val() {
                            PgParam::Text(s.to_string())
                        } else if let Some(n) = item.as_number() {
                            if n.fract() == 0.0
                                && n.is_finite()
                                && (i64::MIN as f64..=i64::MAX as f64).contains(&n)
                            {
                                PgParam::Int(n as i64)
                            } else {
                                PgParam::Float(n)
                            }
                        } else if let Some(b) = item.as_bool() {
                            PgParam::Bool(b)
                        } else {
                            PgParam::Null
                        }
                    })
                    .collect();

                PgParam::Array(parsed)
            } else {
                PgParam::Null
            }
        })
        .collect())
}

fn params_as_refs(params: &[PgParam]) -> SmallVec<[&(dyn ToSql + Sync); PARAMS_INLINE]> {
    params.iter().map(|p| p.as_sql()).collect()
}

fn get_url(res: &ResourceDef) -> Result<String, String> {
    let borrow = res.handle.lock().unwrap();
    let any = borrow
        .as_ref()
        .ok_or_else(|| "PostgreSQL connection is closed".to_string())?;
    let db = any
        .downcast_ref::<PgHandle>()
        .ok_or_else(|| "Resource is not a PostgreSQL Database".to_string())?;
    Ok(db.url.clone())
}

async fn get_stmt_prepared(
    res: &ResourceDef,
) -> Result<(Arc<tokio_postgres::Client>, Statement, Arc<[RcStr]>), String> {
    // The MutexGuard and any borrows derived from it are confined inside this
    // block, so they are provably dropped before any `.await` point.  If they
    // spanned the match below the async state machine would store the guard,
    // making the future !Send and breaking `#[async_recursion]` callers.
    let handle: PgStmtHandle = {
        let borrow = res.handle.lock().unwrap();
        let any = borrow
            .as_ref()
            .ok_or_else(|| "Statement has been finalized".to_string())?;
        let h = any
            .downcast_ref::<PgStmtHandle>()
            .ok_or_else(|| "Resource is not a PostgreSQL Statement".to_string())?;
        h.clone()
    }; // MutexGuard dropped here — nothing !Send crosses an await point

    match handle {
        PgStmtHandle::Direct {
            client,
            stmt,
            col_names,
        } => Ok((client, stmt, col_names)),
        PgStmtHandle::Config { svc, sql } => get_worker_prepared(svc.as_ref(), &sql).await,
    }
}

/// Convert a postgres Row into a Ryo Value::map using pre-cached column names.
#[inline]
fn row_to_map(row: &Row, col_names: &[RcStr]) -> RyoMap {
    let mut map = RyoMap::with_capacity(col_names.len());
    for (i, name) in col_names.iter().enumerate() {
        let val = read_column(row, i);
        map.insert_new(name.clone(), val);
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
            // Borrow the bytes out of the row buffer (zero alloc) and let
            // Value::str do the single owning copy. try_get::<String> would
            // allocate twice (once here, once inside Value::str).
            match row.try_get::<_, &str>(idx) {
                Ok(s) => Value::str(s),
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

// ── typed row parser (Phase 3 of the DB plan) ───────────────────────────
//
// `read_column` above re-introspects `row.columns()[idx].type_()` and runs
// the full `match` on every cell of every row. For a route that returns N
// rows of M columns, that's N×M Type lookups and N×M dispatch decisions —
// all redundant, since the column types of a prepared statement are
// invariant across executions.
//
// `RowParser` resolves the (Type → decoder) mapping ONCE at prepare time
// and stores the result per-column. `decode_row` walks the pre-resolved
// table: no `row.columns()` access in the hot loop, no big Type match.
// `ColDecoder` is `Copy` + only 9 variants, so the dispatch becomes a small
// jump table the optimiser can lower well.
//
// Behaviour is byte-for-byte identical to `read_column` — same `try_get`
// type witnesses, same null-on-err fallback, same `Value::number(_ as f64)`
// rounding. Differing here would silently desync the generic and compiled
// paths; the test in `tests/db_compiled_parser_tests.rs` pins the mapping.

#[derive(Clone, Copy)]
enum ColDecoder {
    I16,
    I32,
    I64,
    F32,
    F64,
    Bool,
    Text,
    Json,
    /// Anything not in the table above — falls back to a string round-trip,
    /// matching `read_column`'s catch-all arm.
    Fallback,
}

impl ColDecoder {
    fn from_pg_type(t: &tokio_postgres::types::Type) -> Self {
        use tokio_postgres::types::Type;
        match *t {
            Type::INT2 => Self::I16,
            Type::INT4 => Self::I32,
            Type::INT8 | Type::OID => Self::I64,
            Type::FLOAT4 => Self::F32,
            Type::FLOAT8 | Type::NUMERIC => Self::F64,
            Type::BOOL => Self::Bool,
            Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => Self::Text,
            Type::JSON | Type::JSONB => Self::Json,
            _ => Self::Fallback,
        }
    }

    #[inline]
    fn decode(&self, row: &Row, idx: usize) -> Value {
        match self {
            Self::I16 => match row.try_get::<_, i16>(idx) {
                Ok(n) => Value::number(n as f64),
                Err(_) => Value::null(),
            },
            Self::I32 => match row.try_get::<_, i32>(idx) {
                Ok(n) => Value::number(n as f64),
                Err(_) => Value::null(),
            },
            Self::I64 => match row.try_get::<_, i64>(idx) {
                Ok(n) => Value::number(n as f64),
                Err(_) => Value::null(),
            },
            Self::F32 => match row.try_get::<_, f32>(idx) {
                Ok(n) => Value::number(n as f64),
                Err(_) => Value::null(),
            },
            Self::F64 => match row.try_get::<_, f64>(idx) {
                Ok(n) => Value::number(n),
                Err(_) => Value::null(),
            },
            Self::Bool => match row.try_get::<_, bool>(idx) {
                Ok(b) => Value::bool_(b),
                Err(_) => Value::null(),
            },
            Self::Text => match row.try_get::<_, &str>(idx) {
                Ok(s) => Value::str(s),
                Err(_) => Value::null(),
            },
            Self::Fallback => match row.try_get::<_, String>(idx) {
                Ok(s) => Value::str(&s),
                Err(_) => Value::null(),
            },
            Self::Json => match row.try_get::<_, serde_json::Value>(idx) {
                Ok(v) => json_to_value(&v),
                Err(_) => Value::null(),
            },
        }
    }
}

/// Per-query, per-column decoder table. Built from the prepared statement's
/// column metadata at preparation time; lives on `PreparedQuery` and is
/// reused across every row of every execution of that query.
///
/// `cols` is `Arc<[ParserCol]>` rather than `Box<[ParserCol]>` so the parent
/// `PreparedQuery` can be `Clone` with a single Arc refcount bump (no extra
/// `Arc<RowParser>` wrapper). Each `_compiled` call clones one PreparedQuery
/// per query; matching the pre-Phase-2 path's clone cost.
#[derive(Clone)]
pub struct RowParser {
    cols: Arc<[ParserCol]>,
}

/// Phase 6.3b: per-(query_id, type) typed decoder. Built once at boot in
/// `prepare_typed_query_for_worker` when the call site has a `let x: T = …`
/// binding. Pre-builds one `MapValueKey` per `type T` field — per-row decode
/// then just clones the key (one Arc bump) instead of going through
/// `Value::str + MapValueKey::from_value` per cell.
///
/// `fields` is in **type-declaration order**, so the resulting `RyoMap::Small`
/// has entries at positions matching the resolver's `typed_map_field_slots` —
/// which is what the JIT (Phase 6.3c) needs to lower `x.field` to a positional
/// read.
#[derive(Clone)]
pub struct TypedRowParser {
    fields: Arc<[TypedField]>,
    /// When `Some`, per-row decode produces a `Heap::StructInstance` whose
    /// `FieldStore::Slots` matches the layout, in declared field order — one
    /// `Box<[Value]>` allocation per row, no hashing. When `None`, falls back
    /// to building a `RyoMap` (the existing `type T` path).
    struct_layout: Option<(RcStr, Arc<StructLayout>)>,
}

struct TypedField {
    /// Pre-built key, cloned per row.
    key: MapValueKey,
    /// Index into the SQL row (and into `RowParser::cols`) for this type field.
    col_idx: usize,
    /// Cached decoder for the column — same value as `RowParser::cols[col_idx].decoder`.
    decoder: ColDecoder,
}

impl TypedRowParser {
    /// Build a typed decoder, validating + indexing each `type T` field
    /// against the prepared statement's columns. Returns `Err(...)` if any
    /// field is missing from the result — same diagnostic as
    /// `prepare_typed_query_for_worker`'s validation, kept here so the
    /// build is self-contained.
    fn from_type_fields(
        parser: &RowParser,
        type_name: &str,
        type_fields: &[&str],
        query_id: u16,
        sql: &str,
    ) -> Result<Self, String> {
        let mut fields = Vec::with_capacity(type_fields.len());
        for field_name in type_fields {
            let Some(col_idx) = parser
                .cols
                .iter()
                .position(|c| c.name.as_ref() == *field_name)
            else {
                let trimmed_sql = if sql.len() > 80 {
                    format!("{}…", &sql[..80])
                } else {
                    sql.to_string()
                };
                return Err(format!(
                    "E-DB-007: type `{type_name}` field `{field_name}` is not in the \
                     result of query_id={query_id}. SQL: `{trimmed_sql}`",
                ));
            };
            let col = &parser.cols[col_idx];
            fields.push(TypedField {
                key: MapValueKey::from_str(Arc::clone(&col.name)),
                col_idx,
                decoder: col.decoder,
            });
        }
        Ok(Self {
            fields: Arc::from(fields),
            struct_layout: None,
        })
    }

    /// Install a struct layout so `decode_row_to_value` emits a sealed
    /// slot-backed `StructInstance` per row instead of a `RyoMap`. The
    /// layout's field order must match `self.fields` (caller's contract;
    /// the resolver enforces this by passing the same type_name+fields to
    /// both validation and layout lookup).
    fn with_struct_layout(mut self, type_name: RcStr, layout: Arc<StructLayout>) -> Self {
        self.struct_layout = Some((type_name, layout));
        self
    }

    /// Decode a row into a `RyoMap::Small` whose entries are in the
    /// declared type-field order. Per cell:
    /// - One `MapValueKey::clone()` (~1 Arc bump) instead of
    ///   `Arc::clone(name) + Value::str(...) + MapValueKey::from_value(...)`
    /// - Direct `decoder.decode(row, col_idx)` — no `row.columns()` lookup
    fn decode_row(&self, row: &Row) -> RyoMap {
        let mut map = RyoMap::with_capacity(self.fields.len());
        for f in self.fields.iter() {
            let v = f.decoder.decode(row, f.col_idx);
            map.insert_new_key(f.key.clone(), v);
        }
        map
    }

    /// Decode one row into a `Value`. When `struct_layout` is installed
    /// (the `: SomeStruct` / `: [SomeStruct]` path), produces a
    /// `Heap::StructInstance` backed by `FieldStore::Slots` — one
    /// `Box<[Value]>` allocation per row, no hashing, no map recycling.
    /// Otherwise falls back to the `RyoMap` path (the `: SomeType` / list
    /// of types annotation).
    #[inline]
    pub fn decode_row_to_value(&self, row: &Row) -> Value {
        if let Some((type_name, layout)) = &self.struct_layout {
            let mut values: Vec<Value> = Vec::with_capacity(self.fields.len());
            for f in self.fields.iter() {
                values.push(f.decoder.decode(row, f.col_idx));
            }
            let fs = FieldStore::from_slots(layout.clone(), values.into_boxed_slice());
            let si = StructInstance {
                type_name: type_name.clone(),
                fields: GcCell::new(fs),
            };
            Value::struct_instance(si)
        } else {
            Value::map(self.decode_row(row))
        }
    }

    pub fn field_count(&self) -> usize {
        self.fields.len()
    }
}

struct ParserCol {
    /// Interned column name (Arc-cloned into the row map per cell).
    name: RcStr,
    decoder: ColDecoder,
}

impl RowParser {
    fn from_columns(col_names: &[RcStr], col_types: &[tokio_postgres::types::Type]) -> Self {
        debug_assert_eq!(col_names.len(), col_types.len());
        let cols: Arc<[ParserCol]> = col_names
            .iter()
            .zip(col_types.iter())
            .map(|(name, t)| ParserCol {
                name: Arc::clone(name),
                decoder: ColDecoder::from_pg_type(t),
            })
            .collect();
        Self { cols }
    }

    /// Decode `row` into a `RyoMap` using the pre-resolved decoder table.
    /// Equivalent to `row_to_map` but skips the per-cell `row.columns()`
    /// lookup and big Type match.
    fn decode_row(&self, row: &Row) -> RyoMap {
        let mut map = RyoMap::with_capacity(self.cols.len());
        for (i, col) in self.cols.iter().enumerate() {
            let v = col.decoder.decode(row, i);
            map.insert_new(Arc::clone(&col.name), v);
        }
        map
    }

    /// For tests + future Phase 4 codegen: number of columns the parser
    /// will decode.
    pub fn col_count(&self) -> usize {
        self.cols.len()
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

/// Open a single direct tokio-postgres connection and spawn the connection task.
async fn connect(url: &str) -> Result<tokio_postgres::Client, String> {
    let (client, connection) = tokio_postgres::connect(url, NoTls)
        .await
        .map_err(|e| format!("PostgreSQL connection error: {}", e))?;
    tokio::spawn(async move {
        if let Err(e) = connection.await {
            eprintln!("[ryo] postgres connection error: {}", e);
        }
    });
    Ok(client)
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

    // Validate the connection string parses before connecting
    parse_connection_string(&url)?;

    // Verify connectivity with a test connection
    let _conn = connect(&url)
        .await
        .map_err(|e| format!("Failed to connect to PostgreSQL: {}", e))?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("url"), Value::str(&url));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::PgDatabase,
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(
            Box::new(PgHandle { url }) as Box<dyn std::any::Any + Send>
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

    let url = get_url(db_res)?;

    // Connect and prepare to get column metadata
    let client = Arc::new(connect(&url).await?);
    let stmt = client
        .prepare(&sql)
        .await
        .map_err(|e| format!("Prepare error: {}", e))?;

    let col_names: Arc<[RcStr]> = Arc::from(stmt_col_names(&stmt));

    let mut fields = HashMap::new();
    fields.insert(Arc::from("sql"), Value::str(&sql));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::PgStatement,
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(Box::new(PgStmtHandle::Direct {
            client,
            stmt,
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

    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_run");

    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let (client, stmt, _col_names) = get_stmt_prepared(res).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let rows_affected = client
        .execute(&stmt, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL execute error: {}", e))?;

    #[cfg(feature = "profiling")]
    {
        _pt.mark_pg();
        _pt.emit();
    }

    let mut result = RyoMap::with_capacity(1);
    result.insert_new(Arc::from("changes"), Value::number(rows_affected as f64));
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

    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_get");

    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let (client, stmt, col_names) = get_stmt_prepared(res).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let row = client
        .query_opt(&stmt, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    match row {
        Some(r) => {
            let val = row_to_map(&r, col_names.as_ref());
            #[cfg(feature = "profiling")]
            {
                _pt.mark_decode();
                _pt.emit();
            }
            Ok(Value::map(val))
        }
        None => {
            #[cfg(feature = "profiling")]
            _pt.emit();
            Ok(Value::null())
        }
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

    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_all");

    let params = extract_params(&args[1])?;
    let param_refs = params_as_refs(&params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let (client, stmt, col_names) = get_stmt_prepared(res).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let rows = client
        .query(&stmt, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    let values: Vec<Value> = rows
        .iter()
        .map(|r| Value::map(row_to_map(r, col_names.as_ref())))
        .collect();

    #[cfg(feature = "profiling")]
    {
        _pt.mark_decode();
        _pt.emit();
    }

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

    let (client, stmt, col_names) = get_stmt_prepared(res).await?;

    let rows = client
        .query(&stmt, &param_refs)
        .await
        .map_err(|e| format!("PostgreSQL query error: {}", e))?;

    let value_rows: std::collections::VecDeque<RyoMap> = rows
        .iter()
        .map(|r| row_to_map(r, col_names.as_ref()))
        .collect();

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::PgCursor,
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

// ════════════════════════════════════════════════════════════════════════════
// Config-aware API — used by `config database { driver: "postgres" }`
// ════════════════════════════════════════════════════════════════════════════

use ryo_value::config_registry::ConfigService;

/// Invalidate all per-worker postgres connections (e.g. during graceful shutdown).
/// Each thread will close its `Arc<Client>` and reconnect on next use.
pub fn close_all_config_pools() {
    PG_GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// Stores a fresh client (no statement cache yet) in the calling Tokio worker
/// thread's local cache.  Called from spawned tasks during startup so the
/// connection is ready before the first request arrives.
async fn warm_worker_connection(svc: &ConfigService) -> Result<(), String> {
    let generation = PG_GENERATION.load(Ordering::Relaxed);
    // Check if this thread already has a live client (barrier may have caused
    // another task to run here first).
    let already_warm = TL_PG_CLIENTS.with(|cell| {
        let guard = cell.borrow();
        guard.0 == generation
            && guard
                .1
                .get(&svc.name)
                .is_some_and(|entry| !entry.client.is_closed())
    });
    if already_warm {
        return Ok(());
    }

    let client = Arc::new(build_connection(svc).await?);
    TL_PG_CLIENTS.with(|cell| {
        let mut guard = cell.borrow_mut();
        guard.0 = generation;
        guard.1.insert(
            svc.name.clone(),
            WorkerEntry {
                client,
                stmts: HashMap::new(),
            },
        );
    });
    Ok(())
}

fn postgres_services() -> Vec<ConfigService> {
    ryo_value::config_registry::all_services()
        .into_iter()
        .filter_map(|(kind, name)| {
            if kind != "database" {
                return None;
            }
            let svc = ryo_value::config_registry::get(&kind, &name)?;
            if svc.driver() != Some("postgres") {
                return None;
            }
            Some(svc)
        })
        .collect()
}

/// Startup probe: validate every postgres config can connect.
///
/// This runs in the bootstrap runtime and intentionally does not populate
/// thread-local worker caches.
pub async fn warmup_pg_pools() -> Result<(), String> {
    let pg_services = postgres_services();

    if pg_services.is_empty() {
        return Ok(());
    }
    let mut errors: Vec<String> = Vec::new();
    for svc in &pg_services {
        if let Err(e) = build_connection(svc).await {
            errors.push(e);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Worker-thread warmup: open one postgres client per service for the current
/// OS thread.  Call this once inside each server worker thread runtime.
pub async fn warmup_pg_worker_thread() -> Result<(), String> {
    let pg_services = postgres_services();
    if pg_services.is_empty() {
        return Ok(());
    }

    let mut errors: Vec<String> = Vec::new();
    for svc in &pg_services {
        if let Err(e) = warm_worker_connection(svc).await {
            errors.push(e);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Pre-prepare a single literal-SQL call site on the current worker thread.
///
/// Runs the cold path of [`get_worker_prepared_compiled`] eagerly so the
/// first runtime call hits the warm cache (Vec index, 3 Arc clones) instead
/// of paying ~0.5–2 ms for `client.prepare(...)` plus the cache install
/// round-trip. Populates both `TL_PG_CLIENTS::stmts` and
/// `TL_PG_PREPARED_QUERIES` indexed by `query_id`, so the
/// `database.X(literal)` dispatch path lands directly on the Phase 2 cache.
///
/// Caller orchestrates per-(thread, query_id) iteration (typically once
/// inside each worker thread's startup, after [`warmup_pg_worker_thread`]).
pub async fn prepare_query_for_worker(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
) -> Result<(), String> {
    // `get_worker_prepared_compiled` already does exactly what we want:
    // prepare on the worker's client and store in both caches. We discard
    // the returned `PreparedQuery` — the install side-effect is what
    // matters; the first real call will pick it up.
    let _ = get_worker_prepared_compiled(svc, query_id, sql).await?;
    Ok(())
}

/// Pre-prepare a literal-SQL call site whose result is bound to a `type T`
/// annotation (Phase 6.2). Runs the same warm-cache install as
/// [`prepare_query_for_worker`], plus an extra **column-shape validation**:
/// every field declared on `T` must appear as a column in the SQL result.
/// Mismatches surface here at boot, not as silent missing-field reads at
/// runtime — same value sqlx's compile-time check gives, without the
/// build-time DB requirement.
///
/// Inputs:
/// - `type_name`: the user-declared type name (only used for the error
///   message; the runtime doesn't need the type identity yet)
/// - `type_fields`: the field names declared on `type T { … }`, in source
///   order. Validation is name-based; column order doesn't have to match.
///
/// Returns:
/// - `Ok(())` when every type field is present in the SQL columns
/// - `Err(...)` with a message naming the missing field, the type, and the
///   query SQL (truncated) when validation fails
///
/// Phase 6.3 (the actual speedup) will use the same `(query_id, type)`
/// pairing to swap the decode path from `RowParser::decode_row → RyoMap`
/// to a slot-indexed typed output. For now this is correctness-only.
pub async fn prepare_typed_query_for_worker(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
    type_name: &str,
    type_fields: &[&str],
    struct_layout: Option<Arc<StructLayout>>,
) -> Result<(), String> {
    let prepared = get_worker_prepared_compiled(svc, query_id, sql).await?;

    // Validate + build the typed decoder in one step. `from_type_fields`
    // returns the same `E-DB-007` diagnostic if any type field is missing
    // from the result columns.
    let typed = TypedRowParser::from_type_fields(
        &prepared.parser,
        type_name,
        type_fields,
        query_id,
        sql,
    )?;
    // When the binding's type is a `struct` (not a `type`), install its
    // shared layout so per-row decode emits a slot-backed StructInstance
    // instead of a RyoMap. The bottleneck on `parallel { let rows: [Struct]
    // = database.query(...) }` is the per-row map alloc + insert + drop;
    // FieldStore::Slots replaces all of that with one Box<[Value]>.
    let typed = if let Some(layout) = struct_layout {
        typed.with_struct_layout(Arc::from(type_name), layout)
    } else {
        typed
    };

    // Install the typed decoder into this worker's slot. Replaces the
    // typed: None entry that `get_worker_prepared_compiled` just put
    // there, so future `config_query_one_compiled` calls on this thread
    // for this query_id take the typed-decode fast path.
    let generation = PG_GENERATION.load(Ordering::Relaxed);
    TL_PG_PREPARED_QUERIES.with(|cell| {
        let mut guard = cell.borrow_mut();
        // Re-check generation — a bump between our get-and-store would
        // mean the prepared we just received belongs to the old gen.
        if guard.0 != generation {
            return;
        }
        if let Some(slot) = guard.1.get_mut(query_id as usize)
            && let Some(pq) = slot.as_mut()
        {
            pq.typed = Some(typed);
        }
    });
    Ok(())
}

/// Build a Postgres connection URL from a [`ConfigService`].
///
/// Accepts either:
/// - `url: "postgres://user:pass@host:port/dbname"` (preferred)
/// - host-group form: `host`, `port`, `database`, `username`, `password`
///
/// Returns `E-DB-006` when both forms are mixed, `E-DB-010` when neither yields enough.
pub fn build_pg_url(svc: &ConfigService) -> Result<String, String> {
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

    // Build a URL from host-group fields.
    let host = svc.get_str("host").unwrap_or("localhost");
    let port = svc.get_num("port").map(|n| n as u16).unwrap_or(5432);
    let database = svc.get_str("database").ok_or_else(|| {
        format!(
            "E-DB-010: config database '{}' (driver=postgres) requires either `url` \
             or `database` (the database name)",
            svc.name
        )
    })?;
    let user = svc.get_str("username").unwrap_or("postgres");
    let password = svc.get_str("password");

    let mut url = String::from("postgres://");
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

/// Minimal percent-encoder for URL components — encodes characters that would
/// otherwise be interpreted as URL syntax. Sufficient for connection strings.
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

/// Build a direct postgres connection for a named config with retries.
async fn build_connection(svc: &ConfigService) -> Result<tokio_postgres::Client, String> {
    let url = build_pg_url(svc)?;

    let connect_timeout_secs = svc.get_num("connect_timeout_secs").unwrap_or(10.0) as u64;
    let connect_timeout = std::time::Duration::from_secs(connect_timeout_secs);

    const MAX_RETRIES: u32 = 3;
    const RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(5);

    let mut last_err = String::new();
    for attempt in 1..=MAX_RETRIES {
        match tokio::time::timeout(connect_timeout, connect(&url)).await {
            Ok(Ok(client)) => return Ok(client),
            Ok(Err(e)) => {
                last_err = e;
                eprintln!(
                    "[ryo] E-DB-030: postgres '{}' connect attempt {}/{} failed: {}",
                    svc.name, attempt, MAX_RETRIES, last_err
                );
            }
            Err(_) => {
                last_err = format!("timed out after {connect_timeout_secs}s");
                eprintln!(
                    "[ryo] E-DB-030: postgres '{}' connect attempt {}/{} failed: {}",
                    svc.name, attempt, MAX_RETRIES, last_err
                );
            }
        }
        if attempt < MAX_RETRIES {
            eprintln!(
                "[ryo] retrying postgres '{}' in {}s...",
                svc.name,
                RETRY_DELAY.as_secs()
            );
            tokio::time::sleep(RETRY_DELAY).await;
        }
    }
    Err(format!(
        "E-DB-030: postgres '{}' unreachable after {MAX_RETRIES} attempts: {}",
        svc.name, last_err
    ))
}

// ── Per-worker connection registry (N Clients per Tokio worker thread per svc) ──
//
// Tokio's current-thread workers keep one `Arc<Client>` per service name. The
// thread-local map avoids a global pool mutex on the hot path, and the client
// keeps prepared statements warm for repeated route calls.
//
// Connection invalidation (e.g. graceful shutdown) is handled via a global
// generation counter: bumping `PG_GENERATION` causes each thread to silently
// discard and re-open its client on next use.
//
// History: a round-robin pool of N connections per worker (env-controlled via
// `RYO_PG_CLIENTS_PER_WORKER`) was added and then removed — at 99.8% PG-bound
// load (see `spec/db-cost-model.md`), more sockets per worker can't raise
// throughput past PG's per-backend ceiling and the extra RefCell traffic +
// per-call clone of a multi-element `Vec` made the warm path slower on the
// /db techempower-style benchmark. The single-client shape below matches the
// shape that benchmarked at ~95k RPS on this hardware.

static PG_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Per-worker-thread entry: one live client + its statement cache.
/// Statements are bound to the client that prepared them — clearing the client
/// automatically invalidates the cache.
struct WorkerEntry {
    client: Arc<tokio_postgres::Client>,
    /// sql → prepared Statement + cached column names (both bound to `client`).
    stmts: HashMap<String, CachedStmt>,
}

struct CachedStmt {
    stmt: Statement,
    col_names: Arc<[RcStr]>,
}

thread_local! {
    /// Per-thread map: (generation, svc_name → WorkerEntry).
    static TL_PG_CLIENTS: RefCell<(u64, HashMap<String, WorkerEntry>)> =
        RefCell::new((0, HashMap::new()));

    /// Phase 2 of the DB plan. Per-thread query_id-indexed cache for
    /// literal-SQL `database.X(...)` call sites discovered by the compiler
    /// (`ryo_compiler::query_registry`). One `Vec` slot per `query_id`, so
    /// lookup is an array index — no string hashing, no method-name
    /// matching. Population is lazy: the first call on each thread for a
    /// given (svc, query_id, sql) populates the slot, subsequent calls hit
    /// immediately.
    ///
    /// Generation tracking is shared with `TL_PG_CLIENTS` via
    /// `PG_GENERATION`. A bump invalidates both: stale `Statement`s here
    /// would otherwise reference an Arc'd `Client` that the client cache
    /// already discarded.
    static TL_PG_PREPARED_QUERIES: RefCell<(u64, Vec<Option<PreparedQuery>>)> =
        const { RefCell::new((0, Vec::new())) };
}

/// The prepared statement plus metadata needed to bind params and decode rows.
/// `client` is Arc-shared with `TL_PG_CLIENTS::WorkerEntry::client`.
///
/// `parser` (Phase 3) is the pre-resolved per-column decoder table — held
/// inline because its internal `cols: Arc<[ParserCol]>` makes the whole
/// struct cheap to clone (one Arc bump). The column names + types from
/// earlier revisions are intentionally absent: `ParserCol` carries the
/// name, `ColDecoder` carries the resolved type, and nothing outside this
/// module reads them. Total clone cost: 3 Arc bumps (client, statement-
/// internal-Arc, parser.cols) — matching the pre-Phase-2 path.
#[derive(Clone)]
pub struct PreparedQuery {
    pub client: Arc<tokio_postgres::Client>,
    pub statement: Statement,
    pub parser: RowParser,
    /// Phase 6.3: optional typed decoder, installed by
    /// `prepare_typed_query_for_worker` when the call site has a `let x: T`
    /// binding. `Some` here switches `config_query_one_compiled` to the
    /// type-ordered decode path (skips per-cell key wrapping, emits
    /// entries in declared field order so the JIT slot-access is
    /// consistent).
    pub typed: Option<TypedRowParser>,
}

/// Returns the per-worker client + a cached (or freshly prepared) `Statement`
/// for `sql`.  Hot path: zero await, zero allocation when both are cached.
/// The thread-local borrow is never held across an `.await`.
async fn get_worker_prepared(
    svc: &ConfigService,
    sql: &str,
) -> Result<(Arc<tokio_postgres::Client>, Statement, Arc<[RcStr]>), String> {
    let generation = PG_GENERATION.load(Ordering::Relaxed);

    enum Step {
        /// Both client and statement cached — return immediately.
        Hit(Arc<tokio_postgres::Client>, Statement, Arc<[RcStr]>),
        /// Client alive but statement not yet prepared for this SQL.
        NeedPrepare(Arc<tokio_postgres::Client>),
        /// No client (first use or generation bump).
        NeedConnect,
    }

    let step = TL_PG_CLIENTS.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.0 != generation {
            guard.1.clear();
            guard.0 = generation;
            return Step::NeedConnect;
        }
        if let Some(entry) = guard.1.get(&svc.name)
            && !entry.client.is_closed()
        {
            if let Some(cached) = entry.stmts.get(sql) {
                return Step::Hit(
                    Arc::clone(&entry.client),
                    cached.stmt.clone(),
                    Arc::clone(&cached.col_names),
                );
            }
            return Step::NeedPrepare(Arc::clone(&entry.client));
        }
        Step::NeedConnect
    });

    match step {
        Step::Hit(client, stmt, col_names) => Ok((client, stmt, col_names)),

        Step::NeedPrepare(client) => {
            // Prepare once; no lock held during await.
            let stmt = client
                .prepare(sql)
                .await
                .map_err(|e| format_query_error(&e, sql))?;
            let col_names: Arc<[RcStr]> = Arc::from(stmt_col_names(&stmt));
            TL_PG_CLIENTS.with(|cell| {
                let mut guard = cell.borrow_mut();
                if let Some(entry) = guard.1.get_mut(&svc.name) {
                    entry.stmts.insert(
                        sql.to_string(),
                        CachedStmt {
                            stmt: stmt.clone(),
                            col_names: Arc::clone(&col_names),
                        },
                    );
                }
            });
            Ok((client, stmt, col_names))
        }

        Step::NeedConnect => {
            let new_client = Arc::new(build_connection(svc).await?);
            let stmt = new_client
                .prepare(sql)
                .await
                .map_err(|e| format_query_error(&e, sql))?;
            let col_names: Arc<[RcStr]> = Arc::from(stmt_col_names(&stmt));
            TL_PG_CLIENTS.with(|cell| {
                let mut guard = cell.borrow_mut();
                guard.0 = generation;
                let mut stmts = HashMap::new();
                stmts.insert(
                    sql.to_string(),
                    CachedStmt {
                        stmt: stmt.clone(),
                        col_names: Arc::clone(&col_names),
                    },
                );
                guard.1.insert(
                    svc.name.clone(),
                    WorkerEntry {
                        client: Arc::clone(&new_client),
                        stmts,
                    },
                );
            });
            Ok((new_client, stmt, col_names))
        }
    }
}

/// Resolve a `PreparedQuery` for `(thread, svc, query_id, sql)`. Hot path is
/// a `Vec` index when the slot is populated; cold path delegates to
/// `get_worker_prepared` to obtain the `Statement` and captures col types
/// alongside, then stores the slot. Generation invalidation is shared with
/// `TL_PG_CLIENTS` so a `PG_GENERATION` bump clears both.
///
/// Returns the prepared query by value (cheap: `Arc` clones + a `Statement`
/// clone, which is itself Arc-backed in tokio_postgres). The caller then
/// runs `client.query(&statement, ...)` directly.
async fn get_worker_prepared_compiled(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
) -> Result<PreparedQuery, String> {
    let generation = PG_GENERATION.load(Ordering::Relaxed);

    // Fast path: slot populated for the current generation.
    let hit = TL_PG_PREPARED_QUERIES.with(|cell| {
        let mut guard = cell.borrow_mut();
        if guard.0 != generation {
            guard.0 = generation;
            guard.1.clear();
            return None;
        }
        guard
            .1
            .get(query_id as usize)
            .and_then(|s| s.clone())
    });
    if let Some(p) = hit {
        return Ok(p);
    }

    // Cold path: borrow the existing `get_worker_prepared` for connection +
    // prepare + cold-path bookkeeping; capture col types alongside the
    // returned Statement; memoize the whole thing in the indexed slot.
    let (client, statement, col_names) = get_worker_prepared(svc, sql).await?;
    let parser = {
        let col_types: Vec<tokio_postgres::types::Type> = statement
            .columns()
            .iter()
            .map(|c| c.type_().clone())
            .collect();
        RowParser::from_columns(&col_names, &col_types)
    };
    let prepared = PreparedQuery {
        client,
        statement,
        parser,
        typed: None,
    };

    TL_PG_PREPARED_QUERIES.with(|cell| {
        let mut guard = cell.borrow_mut();
        // Re-check generation: another await between `hit` and here may have
        // bumped it. If so, the cold-path `get_worker_prepared` above will
        // already have re-installed under the new generation, so just sync.
        if guard.0 != generation {
            guard.0 = generation;
            guard.1.clear();
        }
        if guard.1.len() <= query_id as usize {
            guard.1.resize(query_id as usize + 1, None);
        }
        guard.1[query_id as usize] = Some(prepared.clone());
    });

    Ok(prepared)
}

fn format_query_error(e: &tokio_postgres::Error, sql: &str) -> String {
    let mut msg = format!("E-DB-003: postgres query error: {}", e);
    if let Some(db_err) = e.as_db_error() {
        msg.push_str(&format!("\n  message:  {}", db_err.message()));
        msg.push_str(&format!("\n  code:     {}", db_err.code().code()));
        if let Some(detail) = db_err.detail() {
            msg.push_str(&format!("\n  detail:   {}", detail));
        }
        if let Some(hint) = db_err.hint() {
            msg.push_str(&format!("\n  hint:     {}", hint));
        }
        if let Some(column) = db_err.column() {
            msg.push_str(&format!("\n  column:   {}", column));
        }
        if let Some(constraint) = db_err.constraint() {
            msg.push_str(&format!("\n  constraint: {}", constraint));
        }
        if let Some(table) = db_err.table() {
            msg.push_str(&format!("\n  table:    {}", table));
        }
        msg.push_str(&format!("\n  SQL:    {}", sql));
    }
    msg
}

/// `database.query(sql, params?)` for postgres driver.
pub async fn config_query(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_query");

    let (client, stmt, col_names) = get_worker_prepared(svc, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let rows = client
        .query(&stmt, &param_refs)
        .await
        .map_err(|e| format_query_error(&e, sql))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    let values: Vec<Value> = rows
        .iter()
        .map(|r| Value::map(row_to_map(r, col_names.as_ref())))
        .collect();

    #[cfg(feature = "profiling")]
    {
        _pt.mark_decode();
        _pt.emit();
    }

    Ok(Value::list(values))
}

/// `database.query_one(sql, params?)` — returns first row or null, no list allocation.
pub async fn config_query_one(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_one");

    let (client, stmt, col_names) = get_worker_prepared(svc, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let row = client
        .query_opt(&stmt, &param_refs)
        .await
        .map_err(|e| format_query_error(&e, sql))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    match row {
        Some(r) => {
            let val = row_to_map(&r, col_names.as_ref());
            #[cfg(feature = "profiling")]
            {
                _pt.mark_decode();
                _pt.emit();
            }
            Ok(Value::map(val))
        }
        None => {
            #[cfg(feature = "profiling")]
            _pt.emit();
            Ok(Value::null())
        }
    }
}

/// `database.execute(sql, params?)` for postgres driver. Returns rows-affected as a number.
pub async fn config_execute(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_exec");

    let (client, stmt, _col_names) = get_worker_prepared(svc, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let n = client.execute(&stmt, &param_refs).await.map_err(|e| {
        format!(
            "E-DB-003: postgres execute error: {} for sql '{}' and params {:?}",
            e, sql, param_refs
        )
    })?;

    #[cfg(feature = "profiling")]
    {
        _pt.mark_pg();
        _pt.emit();
    }

    Ok(Value::number(n as f64))
}

// ── compiled-query path (Phase 2 of the DB plan) ─────────────────────────
//
// These mirror `config_query` / `config_query_one` / `config_execute` byte
// for byte at the wire level (same `client.query*`, same row decode), but
// resolve the prepared `Statement` through `TL_PG_PREPARED_QUERIES` keyed by
// `query_id`. The win is a `Vec` index instead of a `HashMap<String, _>`
// hash + compare on the hot path; the bigger structural win is that
// `PreparedQuery::parser` resolves column types once at prepare time, so
// Phase 3's typed row parser (today still routed through `row_to_map`).

/// Compiled-path equivalent of [`config_query`].
pub async fn config_query_compiled(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_query_c");

    let prepared = get_worker_prepared_compiled(svc, query_id, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let rows = prepared
        .client
        .query(&prepared.statement, &param_refs)
        .await
        .map_err(|e| format_query_error(&e, sql))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    let values: Vec<Value> = rows
        .iter()
        .map(|r| match &prepared.typed {
            // Typed path picks RyoMap or slot-backed StructInstance based on
            // whether the binding's type is `type T` or `struct T`.
            Some(td) => td.decode_row_to_value(r),
            None => Value::map(prepared.parser.decode_row(r)),
        })
        .collect();

    #[cfg(feature = "profiling")]
    {
        _pt.mark_decode();
        _pt.emit();
    }

    Ok(Value::list(values))
}

/// Compiled-path equivalent of [`config_query_one`].
pub async fn config_query_one_compiled(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_one_c");

    let prepared = get_worker_prepared_compiled(svc, query_id, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let row = prepared
        .client
        .query_opt(&prepared.statement, &param_refs)
        .await
        .map_err(|e| format_query_error(&e, sql))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    match row {
        Some(r) => {
            // Typed decoder (when installed) picks RyoMap or slot-backed
            // StructInstance based on whether the binding was `: T` or
            // `: Struct`. The untyped path stays on RyoMap.
            let v = match &prepared.typed {
                Some(td) => td.decode_row_to_value(&r),
                None => Value::map(prepared.parser.decode_row(&r)),
            };
            #[cfg(feature = "profiling")]
            {
                _pt.mark_decode();
                _pt.emit();
            }
            Ok(v)
        }
        None => {
            #[cfg(feature = "profiling")]
            _pt.emit();
            Ok(Value::null())
        }
    }
}

/// Compiled-path equivalent of [`config_execute`].
pub async fn config_execute_compiled(
    svc: &ConfigService,
    query_id: u16,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_exec_c");

    let prepared = get_worker_prepared_compiled(svc, query_id, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let n = prepared
        .client
        .execute(&prepared.statement, &param_refs)
        .await
        .map_err(|e| {
            format!(
                "E-DB-003: postgres execute error: {} for sql '{}' and params {:?}",
                e, sql, param_refs
            )
        })?;

    #[cfg(feature = "profiling")]
    {
        _pt.mark_pg();
        _pt.emit();
    }

    Ok(Value::number(n as f64))
}

/// Planned `database.query` for postgres config services.
/// Uses the same per-worker prepared statement cache as the generic path, but
/// is called from executor DB plans after config/method/SQL planning is cached.
pub async fn config_query_plan(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query(svc, sql, params).await
}

/// Planned `database.query_one` for postgres config services.
pub async fn config_query_one_plan(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_query_one(svc, sql, params).await
}

/// Planned single-i64 `database.query_one` for route execution plans.
/// Avoids constructing a temporary Ryo list/value just to bind `$1`.
pub async fn config_query_one_i64_plan(
    svc: &ConfigService,
    sql: &str,
    param: i64,
) -> Result<Value, String> {
    #[cfg(feature = "profiling")]
    let mut _pt = crate::profiling::DbCallTimer::new("pg_one_i");

    let (client, stmt, col_names) = get_worker_prepared(svc, sql).await?;

    #[cfg(feature = "profiling")]
    _pt.mark_stmt();

    let pg_param = PgParam::Int(param);
    let param_ref: &(dyn ToSql + Sync) = &pg_param;

    #[cfg(feature = "profiling")]
    _pt.mark_encode();

    let row = client
        .query_opt(&stmt, &[param_ref])
        .await
        .map_err(|e| format_query_error(&e, sql))?;

    #[cfg(feature = "profiling")]
    _pt.mark_pg();

    match row {
        Some(r) => {
            let val = row_to_map(&r, col_names.as_ref());
            #[cfg(feature = "profiling")]
            {
                _pt.mark_decode();
                _pt.emit();
            }
            Ok(Value::map(val))
        }
        None => {
            #[cfg(feature = "profiling")]
            _pt.emit();
            Ok(Value::null())
        }
    }
}

/// Planned `database.execute` for postgres config services.
pub async fn config_execute_plan(
    svc: &ConfigService,
    sql: &str,
    params: &[Value],
) -> Result<Value, String> {
    config_execute(svc, sql, params).await
}

pub async fn config_prepare(svc: &ConfigService, sql: &str) -> Result<Value, String> {
    // Validate once up front and warm the current thread's cache. Actual use
    // resolves through `get_worker_prepared`, so each worker keeps its own
    // prepared statement bound to its own client.
    let _ = get_worker_prepared(svc, sql).await?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("sql"), Value::str(sql));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::PgStatement,
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(Box::new(PgStmtHandle::Config {
            svc: Arc::new(svc.clone()),
            sql: Arc::from(sql),
        })
            as Box<dyn std::any::Any + Send>))),
    }))
}

// ── Transaction handle (postgres) ──────────────────────────────

/// Returned to user as a `Transaction` resource. Exec/dispatcher in exec.rs
/// already handles `tx.query`, `tx.execute`, `tx.commit`, `tx.rollback` for sqlite —
/// we add postgres-specific entry points and reuse the same resource type.
pub struct PgTxHandle {
    /// `Some(client)` while open, `None` after commit/rollback.
    pub client: Option<tokio_postgres::Client>,
    pub committed: bool,
    pub config_name: String,
}

impl Drop for PgTxHandle {
    fn drop(&mut self) {
        if !self.committed && self.client.is_some() {
            // Connection drop will roll back uncommitted work in postgres.
            // (Synchronous best-effort: we cannot await here.)
        }
    }
}

/// `database.transaction { ... }` returns a `PgTransaction` resource with a pinned client.
pub async fn config_transaction(svc: &ConfigService) -> Result<Value, String> {
    let client = build_connection(svc).await?;
    client
        .batch_execute("BEGIN")
        .await
        .map_err(|e| format!("E-DB-003: BEGIN failed: {}", e))?;

    let mut fields = HashMap::new();
    fields.insert(Arc::from("config_name"), Value::str(&svc.name));
    fields.insert(Arc::from("driver"), Value::str("postgres"));

    Ok(Value::resource(ResourceDef {
        kind: ResourceKind::PgTransaction,
        fields: GcCell::new(fields),
        handle: Arc::new(std::sync::Mutex::new(Some(Box::new(PgTxHandle {
            client: Some(client),
            committed: false,
            config_name: svc.name.clone(),
        })
            as Box<dyn std::any::Any + Send>))),
    }))
}

/// Helper to take params from an `args[1..]` slice that may be a single list arg.
fn extract_params_from_slice(args: &[Value]) -> Result<SmallVec<[PgParam; PARAMS_INLINE]>, String> {
    if args.is_empty() {
        return Ok(SmallVec::new());
    }
    if args.len() == 1 && args[0].as_list().is_some() {
        return extract_params(&args[0]);
    }
    Ok(args
        .iter()
        .map(|v| {
            if let Some(n) = v.as_number() {
                if n.fract() == 0.0
                    && n.is_finite()
                    && (i64::MIN as f64..=i64::MAX as f64).contains(&n)
                {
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
/// `tx.query` for `PgTransaction`.
pub async fn pgtx_query(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    // Scope the MutexGuard so it is guaranteed dropped before any .await.
    let client = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<PgTxHandle>()
            .ok_or("Resource is not a PgTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        tx.client.take().ok_or("PgTransaction client missing")?
        // handle dropped here
    };

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);
    let result = client
        .query(sql, &param_refs)
        .await
        .map_err(|e| format!("E-DB-003: postgres tx query error: {}", e));

    // Put client back.
    let mut handle = res.handle.lock().unwrap();
    if let Some(any) = handle.as_mut()
        && let Some(tx) = any.downcast_mut::<PgTxHandle>()
    {
        tx.client = Some(client);
    }

    let rows = result?;
    let col_names: Vec<RcStr> = if let Some(first) = rows.first() {
        first
            .columns()
            .iter()
            .map(|c| Arc::from(c.name()))
            .collect()
    } else {
        Vec::new()
    };
    let values: Vec<Value> = rows
        .iter()
        .map(|r| Value::map(row_to_map(r, &col_names)))
        .collect();
    Ok(Value::list(values))
}

/// `tx.execute` for `PgTransaction`.
pub async fn pgtx_execute(res: &ResourceDef, sql: &str, params: &[Value]) -> Result<Value, String> {
    let client = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<PgTxHandle>()
            .ok_or("Resource is not a PgTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        tx.client.take().ok_or("PgTransaction client missing")?
        // handle dropped here
    };

    let pg_params = extract_params_from_slice(params)?;
    let param_refs = params_as_refs(&pg_params);
    let result = client
        .execute(sql, &param_refs)
        .await
        .map_err(|e| format!("E-DB-003: postgres tx execute error: {}", e));

    let mut handle = res.handle.lock().unwrap();
    if let Some(any) = handle.as_mut()
        && let Some(tx) = any.downcast_mut::<PgTxHandle>()
    {
        tx.client = Some(client);
    }
    Ok(Value::number(result? as f64))
}

/// `tx.commit` for `PgTransaction`.
pub async fn pgtx_commit(res: &ResourceDef) -> Result<Value, String> {
    let client = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<PgTxHandle>()
            .ok_or("Resource is not a PgTransaction")?;
        if tx.committed {
            return Err("Transaction already committed".into());
        }
        let client = tx.client.take().ok_or("PgTransaction client missing")?;
        tx.committed = true;
        client
        // handle dropped here
    };

    client
        .batch_execute("COMMIT")
        .await
        .map_err(|e| format!("E-DB-003: COMMIT failed: {}", e))?;
    Ok(Value::null())
}

/// `tx.rollback` for `PgTransaction`.
pub async fn pgtx_rollback(res: &ResourceDef) -> Result<Value, String> {
    let client = {
        let mut handle = res.handle.lock().unwrap();
        let any = handle.as_mut().ok_or("Transaction already closed")?;
        let tx = any
            .downcast_mut::<PgTxHandle>()
            .ok_or("Resource is not a PgTransaction")?;
        if tx.committed {
            return Err("Transaction already committed — cannot rollback".into());
        }
        let client = tx.client.take().ok_or("PgTransaction client missing")?;
        tx.committed = true;
        client
        // handle dropped here
    };

    client
        .batch_execute("ROLLBACK")
        .await
        .map_err(|e| format!("E-DB-003: ROLLBACK failed: {}", e))?;
    Ok(Value::null())
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_value::config_registry::{ConfigService, ConfigValue};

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
    fn build_pg_url_uses_url_field_verbatim() {
        let s = svc(&[(
            "url",
            ConfigValue::Str("postgres://u:p@h:5432/db".to_string()),
        )]);
        assert_eq!(build_pg_url(&s).unwrap(), "postgres://u:p@h:5432/db");
    }

    #[test]
    fn build_pg_url_assembles_from_host_group() {
        let s = svc(&[
            ("host", ConfigValue::Str("db.example.com".to_string())),
            ("port", ConfigValue::Num(6543.0)),
            ("database", ConfigValue::Str("app".to_string())),
            ("username", ConfigValue::Str("alice".to_string())),
            ("password", ConfigValue::Str("p@ss/word".to_string())),
        ]);
        let url = build_pg_url(&s).unwrap();
        assert!(url.starts_with("postgres://alice:"));
        assert!(url.contains("@db.example.com:6543/app"));
        // password '@' & '/' must be percent-encoded so the URL parser sees alice as user
        assert!(url.contains("%40"));
        assert!(url.contains("%2F"));
    }

    #[test]
    fn build_pg_url_rejects_mixed_forms() {
        let s = svc(&[
            ("url", ConfigValue::Str("postgres://h/db".to_string())),
            ("host", ConfigValue::Str("other".to_string())),
        ]);
        let err = build_pg_url(&s).unwrap_err();
        assert!(err.contains("E-DB-006"), "got {err}");
    }

    #[test]
    fn build_pg_url_requires_database_in_host_group() {
        let s = svc(&[("host", ConfigValue::Str("h".to_string()))]);
        let err = build_pg_url(&s).unwrap_err();
        assert!(err.contains("E-DB-010"), "got {err}");
    }

    // ── Phase 3: typed row parser ───────────────────────────────────────

    #[test]
    fn col_decoder_maps_every_supported_pg_type() {
        use tokio_postgres::types::Type;
        // Every arm from `read_column` must map to a distinct, non-Fallback
        // `ColDecoder` variant. If a new PG type is added to `read_column`
        // without a matching `ColDecoder` arm, the compiled path silently
        // drops back to the string round-trip — this test pins the mapping.
        let cases: &[(Type, ColDecoder)] = &[
            (Type::INT2, ColDecoder::I16),
            (Type::INT4, ColDecoder::I32),
            (Type::INT8, ColDecoder::I64),
            (Type::OID, ColDecoder::I64),
            (Type::FLOAT4, ColDecoder::F32),
            (Type::FLOAT8, ColDecoder::F64),
            (Type::NUMERIC, ColDecoder::F64),
            (Type::BOOL, ColDecoder::Bool),
            (Type::TEXT, ColDecoder::Text),
            (Type::VARCHAR, ColDecoder::Text),
            (Type::BPCHAR, ColDecoder::Text),
            (Type::NAME, ColDecoder::Text),
            (Type::JSON, ColDecoder::Json),
            (Type::JSONB, ColDecoder::Json),
        ];
        for (ty, expected) in cases {
            let got = ColDecoder::from_pg_type(ty);
            assert_eq!(
                std::mem::discriminant(&got),
                std::mem::discriminant(expected),
                "Type::{ty:?} mapped to wrong ColDecoder variant"
            );
        }
    }

    #[test]
    fn col_decoder_unsupported_type_falls_back() {
        use tokio_postgres::types::Type;
        // BYTEA isn't in the table; the compiled path must still produce
        // *something* (the catch-all string round-trip), matching the
        // generic `read_column` behaviour.
        let got = ColDecoder::from_pg_type(&Type::BYTEA);
        assert!(matches!(got, ColDecoder::Fallback));
    }

    #[test]
    fn row_parser_columns_match_input_shape() {
        // RowParser carries one slot per (name, type). We can't construct
        // a tokio_postgres::Row in a unit test, but we can verify the
        // shape of the table the parser builds from a known input.
        let names: Vec<RcStr> = vec![Arc::from("id"), Arc::from("randomnumber")];
        let types = vec![
            tokio_postgres::types::Type::INT4,
            tokio_postgres::types::Type::INT4,
        ];
        let parser = RowParser::from_columns(&names, &types);
        assert_eq!(parser.col_count(), 2);
        // Decoder variants are private; verify via the public count + the
        // mapping test above (which proves Type::INT4 → ColDecoder::I32).
    }
}
