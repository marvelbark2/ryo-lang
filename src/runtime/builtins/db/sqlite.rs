use rusqlite::Connection;
use rusqlite::ffi;
use std::any::Any;
use std::collections::HashMap;
use std::ffi::CString;
use std::{cell::RefCell, rc::Rc};

use crate::runtime::value::{RcStr, ResourceDef, Value};

/// The OS handle stored inside a Database resource.
struct DbHandle {
    conn: Connection,
}

/// The handle stored inside a Statement resource.
/// Holds a native `sqlite3_stmt*` compiled once at prepare time.
/// Shares the Database's `Rc` so the connection stays alive.
struct StmtHandle {
    db_handle: Rc<RefCell<Option<Box<dyn Any>>>>,
    raw_stmt: *mut ffi::sqlite3_stmt,
    columns: Vec<String>,
    sql: String,
}

impl Drop for StmtHandle {
    fn drop(&mut self) {
        if !self.raw_stmt.is_null() {
            unsafe { ffi::sqlite3_finalize(self.raw_stmt) };
            self.raw_stmt = std::ptr::null_mut();
        }
    }
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__sqlite_open" => sqlite_open(args),
        "__sqlite_close" => sqlite_close(args),
        "__sqlite_prepare" => sqlite_prepare(args),
        "__sqlite_finalize" => sqlite_finalize(args),
        "__sqlite_run" => sqlite_run(args),
        "__sqlite_get" => sqlite_get(args),
        "__sqlite_all" => sqlite_all(args),

        "__sqlite_cursor" => sqlite_open_cursor(args),
        "__sqlite_step" => sqlite_step(args),
        "__sqlite_cursor_close" => sqlite_close_cursor(args),
        _ => None,
    }
}

// ── Helpers ────────────────────────────────────────────────────
// (see `bind_params` and `read_column` below, shared by statements and cursors)

// ── Builtins ───────────────────────────────────────────────────

/// `__sqlite_open(path)` → Resource("Database")
fn sqlite_open(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match args.first().and_then(|v| v.as_str_val()) {
        Some(p) => p.to_string(),
        None => return Some(Err("__sqlite_open() expects a string path".into())),
    };

    match Connection::open(&path) {
        Ok(conn) => {
            let mut fields = HashMap::new();
            fields.insert(Rc::from("path"), Value::str(&path));

            Some(Ok(Value::resource(ResourceDef {
                type_name: "Database".into(),
                fields: RefCell::new(fields),
                handle: Rc::new(RefCell::new(Some(Box::new(DbHandle { conn })))),
            })))
        }
        Err(e) => Some(Err(format!("Failed to open database: {}", e))),
    }
}

/// `__sqlite_close(db)` → null
fn sqlite_close(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__sqlite_close() expects a Database resource".into())),
    };
    *res.handle.borrow_mut() = None;
    Some(Ok(Value::null()))
}

/// `__sqlite_prepare(db, sql)` → Resource("Statement")
/// Compiles the SQL into a native `sqlite3_stmt*` once, reused on every run/get/all.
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

    // Borrow the DB to get the raw sqlite3* handle and compile the statement natively.
    let db_borrow = db_res.handle.borrow();
    let any_db = match db_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Database connection is closed".into())),
    };
    let db = match any_db.downcast_ref::<DbHandle>() {
        Some(d) => d,
        None => return Some(Err("Resource is not a Database".into())),
    };

    unsafe {
        let raw_db = db.conn.handle();
        let c_sql = match CString::new(sql.as_str()) {
            Ok(c) => c,
            Err(_) => return Some(Err("SQL string contains interior NUL byte".into())),
        };
        let mut raw_stmt: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
        let rc = ffi::sqlite3_prepare_v2(
            raw_db,
            c_sql.as_ptr(),
            sql.len() as i32,
            &mut raw_stmt,
            std::ptr::null_mut(),
        );
        if rc != ffi::SQLITE_OK || raw_stmt.is_null() {
            return Some(Err(format!("sqlite3_prepare_v2 failed: code {}", rc)));
        }

        // Cache column names (useful for SELECT statements).
        let ncols = ffi::sqlite3_column_count(raw_stmt);
        let mut columns = Vec::with_capacity(ncols as usize);
        for i in 0..ncols {
            let name_ptr = ffi::sqlite3_column_name(raw_stmt, i);
            let name = if name_ptr.is_null() {
                format!("col{}", i)
            } else {
                std::ffi::CStr::from_ptr(name_ptr)
                    .to_string_lossy()
                    .into_owned()
            };
            columns.push(name);
        }

        drop(db_borrow); // release DB borrow before storing Rc in handle

        let mut fields = HashMap::new();
        fields.insert(Rc::from("sql"), Value::str(&sql));

        Some(Ok(Value::resource(ResourceDef {
            type_name: "Statement".into(),
            fields: RefCell::new(fields),
            handle: Rc::new(RefCell::new(Some(Box::new(StmtHandle {
                db_handle: Rc::clone(&db_res.handle),
                raw_stmt,
                columns,
                sql,
            })))),
        })))
    }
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
    *res.handle.borrow_mut() = None;
    Some(Ok(Value::null()))
}

/// `__sqlite_run(stmt, params_list)` → { changes, last_id }
fn sqlite_run(args: &[Value]) -> Option<Result<Value, String>> {
    if args.len() < 2 {
        return Some(Err("__sqlite_run() expects (stmt, params)".into()));
    }
    let res = match args[0].as_resource() {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_run() first arg must be a Statement resource".into()
            ));
        }
    };
    let param_list = match args[1].as_list() {
        Some(l) => l.clone(),
        None => return Some(Err("__sqlite_run() second arg must be a list".into())),
    };

    let stmt_borrow = res.handle.borrow();
    let any = match stmt_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Statement has been finalized".into())),
    };
    let stmt_h = match any.downcast_ref::<StmtHandle>() {
        Some(h) => h,
        None => return Some(Err("Resource is not a Statement".into())),
    };

    // Get raw DB handle for sqlite3_changes / sqlite3_last_insert_rowid.
    let db_borrow = stmt_h.db_handle.borrow();
    let any_db = match db_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Database connection is closed".into())),
    };
    let db = match any_db.downcast_ref::<DbHandle>() {
        Some(d) => d,
        None => return Some(Err("Resource is not a Database".into())),
    };

    unsafe {
        let raw_db = db.conn.handle();
        ffi::sqlite3_reset(stmt_h.raw_stmt);
        ffi::sqlite3_clear_bindings(stmt_h.raw_stmt);

        if let Err(e) = bind_params(stmt_h.raw_stmt, &param_list) {
            return Some(Err(e));
        }

        let rc = ffi::sqlite3_step(stmt_h.raw_stmt);
        if rc != ffi::SQLITE_DONE && rc != ffi::SQLITE_ROW {
            return Some(Err(format!("SQLite execute error: code {}", rc)));
        }

        let changes = ffi::sqlite3_changes(raw_db);
        let last_id = ffi::sqlite3_last_insert_rowid(raw_db);

        let mut result: HashMap<RcStr, Value> = HashMap::new();
        result.insert(Rc::from("changes"), Value::number(changes as f64));
        result.insert(Rc::from("last_id"), Value::number(last_id as f64));
        Some(Ok(Value::map(result)))
    }
}

/// `__sqlite_get(stmt, params_list)` → map | null  (first row)
fn sqlite_get(args: &[Value]) -> Option<Result<Value, String>> {
    if args.len() < 2 {
        return Some(Err("__sqlite_get() expects (stmt, params)".into()));
    }
    let res = match args[0].as_resource() {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_get() first arg must be a Statement resource".into()
            ));
        }
    };
    let param_list = match args[1].as_list() {
        Some(l) => l.clone(),
        None => return Some(Err("__sqlite_get() second arg must be a list".into())),
    };

    let stmt_borrow = res.handle.borrow();
    let any = match stmt_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Statement has been finalized".into())),
    };
    let stmt_h = match any.downcast_ref::<StmtHandle>() {
        Some(h) => h,
        None => return Some(Err("Resource is not a Statement".into())),
    };

    unsafe {
        ffi::sqlite3_reset(stmt_h.raw_stmt);
        ffi::sqlite3_clear_bindings(stmt_h.raw_stmt);

        if let Err(e) = bind_params(stmt_h.raw_stmt, &param_list) {
            return Some(Err(e));
        }

        let rc = ffi::sqlite3_step(stmt_h.raw_stmt);
        match rc {
            ffi::SQLITE_ROW => {
                let mut map = HashMap::new();
                for (i, col) in stmt_h.columns.iter().enumerate() {
                    let val = read_column(stmt_h.raw_stmt, i as i32);
                    map.insert(Rc::from(col.as_str()), val);
                }
                Some(Ok(Value::map(map)))
            }
            ffi::SQLITE_DONE => Some(Ok(Value::null())),
            _ => Some(Err(format!("SQLite query error: code {}", rc))),
        }
    }
}

/// `__sqlite_all(stmt, params_list)` → list of maps
fn sqlite_all(args: &[Value]) -> Option<Result<Value, String>> {
    if args.len() < 2 {
        return Some(Err("__sqlite_all() expects (stmt, params)".into()));
    }
    let res = match args[0].as_resource() {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_all() first arg must be a Statement resource".into()
            ));
        }
    };
    let param_list = match args[1].as_list() {
        Some(l) => l.clone(),
        None => return Some(Err("__sqlite_all() second arg must be a list".into())),
    };

    let stmt_borrow = res.handle.borrow();
    let any = match stmt_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Statement has been finalized".into())),
    };
    let stmt_h = match any.downcast_ref::<StmtHandle>() {
        Some(h) => h,
        None => return Some(Err("Resource is not a Statement".into())),
    };

    unsafe {
        ffi::sqlite3_reset(stmt_h.raw_stmt);
        ffi::sqlite3_clear_bindings(stmt_h.raw_stmt);

        if let Err(e) = bind_params(stmt_h.raw_stmt, &param_list) {
            return Some(Err(e));
        }

        let mut results = Vec::new();
        loop {
            let rc = ffi::sqlite3_step(stmt_h.raw_stmt);
            match rc {
                ffi::SQLITE_ROW => {
                    let mut map = HashMap::new();
                    for (i, col) in stmt_h.columns.iter().enumerate() {
                        let val = read_column(stmt_h.raw_stmt, i as i32);
                        map.insert(Rc::from(col.as_str()), val);
                    }
                    results.push(Value::map(map));
                }
                ffi::SQLITE_DONE => break,
                _ => return Some(Err(format!("SQLite query error: code {}", rc))),
            }
        }
        Some(Ok(Value::list(results)))
    }
}

/// Cursor handle: holds a raw `sqlite3_stmt*` for true row-by-row streaming.
/// The DB handle `Rc` keeps the connection alive while the cursor exists.
struct CursorHandle {
    db_handle: Rc<RefCell<Option<Box<dyn Any>>>>,
    raw_stmt: *mut ffi::sqlite3_stmt,
    columns: Vec<String>,
    done: bool,
}

impl Drop for CursorHandle {
    fn drop(&mut self) {
        if !self.raw_stmt.is_null() {
            unsafe { ffi::sqlite3_finalize(self.raw_stmt) };
            self.raw_stmt = std::ptr::null_mut();
        }
    }
}

/// Read a single column value from a raw `sqlite3_stmt` at the current row.
unsafe fn read_column(raw_stmt: *mut ffi::sqlite3_stmt, i: i32) -> Value {
    unsafe {
        match ffi::sqlite3_column_type(raw_stmt, i) {
            ffi::SQLITE_INTEGER => Value::number(ffi::sqlite3_column_int64(raw_stmt, i) as f64),
            ffi::SQLITE_FLOAT => Value::number(ffi::sqlite3_column_double(raw_stmt, i)),
            ffi::SQLITE_TEXT => {
                let ptr = ffi::sqlite3_column_text(raw_stmt, i);
                let len = ffi::sqlite3_column_bytes(raw_stmt, i) as usize;
                if ptr.is_null() {
                    Value::str("")
                } else {
                    let bytes = std::slice::from_raw_parts(ptr, len);
                    let s = std::str::from_utf8(bytes).unwrap_or("");
                    Value::str(s)
                }
            }
            ffi::SQLITE_NULL | _ => Value::null(),
        }
    }
}

/// Bind Ryo values to a raw `sqlite3_stmt`.
unsafe fn bind_params(raw_stmt: *mut ffi::sqlite3_stmt, params: &[Value]) -> Result<(), String> {
    for (i, v) in params.iter().enumerate() {
        let idx = (i + 1) as i32; // SQLite bind indices are 1-based
        let rc = if let Some(n) = v.as_number() {
            if n.fract() == 0.0 && n.is_finite() {
                unsafe { ffi::sqlite3_bind_int64(raw_stmt, idx, n as i64) }
            } else {
                unsafe { ffi::sqlite3_bind_double(raw_stmt, idx, n) }
            }
        } else if let Some(s) = v.as_str_val() {
            let cstr = CString::new(s.to_string())
                .map_err(|_| "Parameter string contains interior NUL byte".to_string())?;
            unsafe {
                ffi::sqlite3_bind_text(
                    raw_stmt,
                    idx,
                    cstr.as_ptr(),
                    s.len() as i32,
                    ffi::SQLITE_TRANSIENT(),
                )
            }
        } else if let Some(b) = v.as_bool() {
            unsafe { ffi::sqlite3_bind_int64(raw_stmt, idx, b as i64) }
        } else {
            unsafe { ffi::sqlite3_bind_null(raw_stmt, idx) }
        };
        if rc != ffi::SQLITE_OK {
            return Err(format!("sqlite3_bind failed for param {}: code {}", i, rc));
        }
    }
    Ok(())
}

/// `__sqlite_cursor(stmt, params_list)` → Resource("Cursor")
fn sqlite_open_cursor(args: &[Value]) -> Option<Result<Value, String>> {
    if args.len() < 2 {
        return Some(Err("__sqlite_cursor() expects (stmt, params)".into()));
    }
    let res = match args[0].as_resource() {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_cursor() first arg must be a Statement resource".into(),
            ));
        }
    };

    // Extract the DB handle Rc and SQL from the StmtHandle.
    let stmt_borrow = res.handle.borrow();
    let any = match stmt_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Statement has been finalized".into())),
    };
    let stmt_h = match any.downcast_ref::<StmtHandle>() {
        Some(h) => h,
        None => return Some(Err("Resource is not a Statement".into())),
    };
    let sql = stmt_h.sql.clone();
    let db_rc = Rc::clone(&stmt_h.db_handle);
    drop(stmt_borrow);

    // Extract the param values from the Ryo list.
    let param_list = match args[1].as_list() {
        Some(l) => l.clone(),
        None => return Some(Err("__sqlite_cursor() second arg must be a list".into())),
    };

    // Borrow the DB to get the raw sqlite3* handle, prepare + bind.
    let db_borrow = db_rc.borrow();
    let any_db = match db_borrow.as_ref() {
        Some(a) => a,
        None => return Some(Err("Database connection is closed".into())),
    };
    let db = match any_db.downcast_ref::<DbHandle>() {
        Some(d) => d,
        None => return Some(Err("Resource is not a Database".into())),
    };

    unsafe {
        let raw_db = db.conn.handle();

        // Prepare the statement.
        let c_sql = match CString::new(sql.as_str()) {
            Ok(c) => c,
            Err(_) => return Some(Err("SQL string contains interior NUL byte".into())),
        };
        let mut raw_stmt: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
        let rc = ffi::sqlite3_prepare_v2(
            raw_db,
            c_sql.as_ptr(),
            sql.len() as i32,
            &mut raw_stmt,
            std::ptr::null_mut(),
        );
        if rc != ffi::SQLITE_OK || raw_stmt.is_null() {
            return Some(Err(format!("sqlite3_prepare_v2 failed: code {}", rc)));
        }

        // Bind parameters.
        if let Err(e) = bind_params(raw_stmt, &param_list) {
            ffi::sqlite3_finalize(raw_stmt);
            return Some(Err(e));
        }

        // Read column names.
        let ncols = ffi::sqlite3_column_count(raw_stmt);
        let mut columns = Vec::with_capacity(ncols as usize);
        for i in 0..ncols {
            let name_ptr = ffi::sqlite3_column_name(raw_stmt, i);
            let name = if name_ptr.is_null() {
                format!("col{}", i)
            } else {
                std::ffi::CStr::from_ptr(name_ptr)
                    .to_string_lossy()
                    .into_owned()
            };
            columns.push(name);
        }

        drop(db_borrow); // release DB borrow before storing Rc in cursor

        Some(Ok(Value::resource(ResourceDef {
            type_name: "Cursor".into(),
            fields: RefCell::new(HashMap::new()),
            handle: Rc::new(RefCell::new(Some(Box::new(CursorHandle {
                db_handle: db_rc,
                raw_stmt,
                columns,
                done: false,
            })))),
        })))
    }
}

/// `__sqlite_step(cursor)` → map | null
fn sqlite_step(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__sqlite_step() expects a Cursor resource".into())),
    };

    let mut handle = res.handle.borrow_mut();
    let any = match handle.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())), // cursor already closed
    };
    let cursor = match any.downcast_mut::<CursorHandle>() {
        Some(c) => c,
        None => return Some(Err("Resource is not a Cursor".into())),
    };

    if cursor.done {
        return Some(Ok(Value::null()));
    }

    // Verify the DB connection is still alive.
    if cursor.db_handle.borrow().is_none() {
        cursor.done = true;
        return Some(Err(
            "Database connection was closed while cursor is open".into()
        ));
    }

    unsafe {
        let rc = ffi::sqlite3_step(cursor.raw_stmt);
        match rc {
            ffi::SQLITE_ROW => {
                let mut map = HashMap::new();
                for (i, col) in cursor.columns.iter().enumerate() {
                    let val = read_column(cursor.raw_stmt, i as i32);
                    map.insert(Rc::from(col.as_str()), val);
                }
                Some(Ok(Value::map(map)))
            }
            ffi::SQLITE_DONE => {
                cursor.done = true;
                Some(Ok(Value::null()))
            }
            _ => {
                cursor.done = true;
                Some(Err(format!("sqlite3_step failed: code {}", rc)))
            }
        }
    }
}

/// `__sqlite_cursor_close(cursor)` → null
/// Finalizes the raw sqlite3_stmt and drops the cursor handle.
fn sqlite_close_cursor(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => {
            return Some(Err(
                "__sqlite_cursor_close() expects a Cursor resource".into()
            ));
        }
    };
    // Setting to None triggers CursorHandle::drop → sqlite3_finalize.
    *res.handle.borrow_mut() = None;
    Some(Ok(Value::null()))
}
