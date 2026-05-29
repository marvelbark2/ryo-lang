use std::{collections::HashMap, sync::Arc};

use ryo_builtins::{call_builtin as call_builtin_async, is_builtin};
use ryo_value::value::{ResourceKind, Value};

fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    futures::executor::block_on(call_builtin_async(name, args))
}

// ═══════════════════════════════════════════════════════════════════════════
// BUILTIN FUNCTION TESTS
// ═══════════════════════════════════════════════════════════════════════════

// ── is_builtin ─────────────────────────────────────────────────────────────

#[test]
fn is_builtin_text() {
    assert!(is_builtin("text"));
}

#[test]
fn is_builtin_json() {
    assert!(is_builtin("json"));
}

#[test]
fn is_builtin_clock() {
    assert!(is_builtin("clock"));
}

#[test]
fn is_builtin_print() {
    assert!(is_builtin("print"));
}

#[test]
fn is_builtin_dprint() {
    assert!(is_builtin("dprint"));
}

#[test]
fn is_builtin_range() {
    assert!(is_builtin("range"));
}

#[test]
fn is_builtin_to_number() {
    assert!(is_builtin("to_number"));
}

#[test]
fn is_not_builtin_custom() {
    assert!(!is_builtin("my_func"));
    assert!(!is_builtin("foo"));
    assert!(!is_builtin(""));
}

// ── clock() ────────────────────────────────────────────────────────────────

#[test]
fn builtin_clock() {
    let result = call_builtin("clock", &[]).unwrap().unwrap();
    if let Some(t) = result.as_number() {
        assert!(t > 0.0, "clock() should return positive timestamp");
    } else {
        panic!("clock() should return Number");
    }
}

#[test]
fn builtin_clock_returns_increasing_values() {
    let v1 = call_builtin("clock", &[]).unwrap().unwrap();
    let v2 = call_builtin("clock", &[]).unwrap().unwrap();
    let a = v1.as_number().expect("Expected Number");
    let b = v2.as_number().expect("Expected Number");
    assert!(b >= a, "Second clock() call should be >= first");
}

// ── text() ─────────────────────────────────────────────────────────────────

#[test]
fn builtin_text_string() {
    let result = call_builtin("text", &[Value::str("hello")])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "hello");
        assert_eq!(r.content_type, "text/plain");
        assert_eq!(r.status, 200);
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_text_empty_string() {
    let result = call_builtin("text", &[Value::str("")]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_text_no_args() {
    let result = call_builtin("text", &[]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_text_number_arg() {
    let result = call_builtin("text", &[Value::number(42.0)]).unwrap();
    assert!(result.is_err());
}

// ── json() ─────────────────────────────────────────────────────────────────

#[test]
fn builtin_json_number() {
    let result = call_builtin("json", &[Value::number(42.0)])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "42");
        assert_eq!(r.content_type, "application/json");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_string() {
    let result = call_builtin("json", &[Value::str("hello")])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "\"hello\"");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_bool() {
    let result = call_builtin("json", &[Value::bool_(true)])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "true");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_null() {
    let result = call_builtin("json", &[Value::null()]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "null");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_list() {
    let list = Value::list(vec![Value::number(1.0), Value::number(2.0)]);
    let result = call_builtin("json", &[list]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "[1,2]");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_empty_list() {
    let result = call_builtin("json", &[Value::list(vec![])])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "[]");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_map() {
    let mut map: HashMap<Arc<str>, Value> = HashMap::new();

    map.insert("a".into(), Value::number(1.0));
    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert!(r.body.contains("\"a\""));
        assert!(r.body.contains("1"));
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_empty_map() {
    let map: HashMap<Arc<str>, Value> = HashMap::new();

    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert_eq!(r.body, "{}");
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_nested_structure() {
    let inner = Value::list(vec![Value::number(1.0)]);
    let mut map: HashMap<Arc<str>, Value> = HashMap::new();
    map.insert("items".into(), inner);
    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Some(r) = result.as_response() {
        assert!(r.body.contains("[1]"));
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_no_args() {
    let result = call_builtin("json", &[]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_json_string_escaping() {
    let result = call_builtin("json", &[Value::str("he said \"hi\"")])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert!(r.body.contains("\\\""));
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_newline_escaping() {
    let result = call_builtin("json", &[Value::str("line1\nline2")])
        .unwrap()
        .unwrap();
    if let Some(r) = result.as_response() {
        assert!(r.body.contains("\\n"));
    } else {
        panic!("Expected Response");
    }
}

// ── to_number() ────────────────────────────────────────────────────────────

#[test]
fn builtin_to_number_valid() {
    let result = call_builtin("to_number", &[Value::str("42")])
        .unwrap()
        .unwrap();
    assert_eq!(result.as_number(), Some(42.0));
}

#[test]
fn builtin_to_number_float() {
    let result = call_builtin("to_number", &[Value::str("3.14")])
        .unwrap()
        .unwrap();
    assert!((result.as_number().unwrap() - 3.14).abs() < f64::EPSILON);
}

#[test]
fn builtin_to_number_negative() {
    let result = call_builtin("to_number", &[Value::str("-5")])
        .unwrap()
        .unwrap();
    assert_eq!(result.as_number(), Some(-5.0));
}

#[test]
fn builtin_to_number_invalid() {
    let result = call_builtin("to_number", &[Value::str("abc")]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_to_number_null() {
    let result = call_builtin("to_number", &[Value::null()])
        .unwrap()
        .unwrap();
    assert!(result.is_null());
}

#[test]
fn builtin_to_number_bool_arg() {
    let result = call_builtin("to_number", &[Value::bool_(true)]).unwrap();
    assert!(result.is_err());
}

// ── range() ────────────────────────────────────────────────────────────────

#[test]
fn builtin_range_single_arg() {
    let result = call_builtin("range", &[Value::number(5.0)])
        .unwrap()
        .unwrap();
    if let Some(items) = result.as_list() {
        assert_eq!(items.len(), 5);
        // 0, 1, 2, 3, 4
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item.as_number(), Some(i as f64));
        }
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_zero() {
    let result = call_builtin("range", &[Value::number(0.0)])
        .unwrap()
        .unwrap();
    if let Some(items) = result.as_list() {
        assert_eq!(items.len(), 0);
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_two_args() {
    let result = call_builtin("range", &[Value::number(2.0), Value::number(7.0)])
        .unwrap()
        .unwrap();
    if let Some(items) = result.as_list() {
        assert_eq!(items.len(), 5);
        // 2, 3, 4, 5, 6
        assert_eq!(items[0].as_number(), Some(2.0));
        assert_eq!(items[4].as_number(), Some(6.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_three_args() {
    let result = call_builtin(
        "range",
        &[Value::number(0.0), Value::number(10.0), Value::number(2.0)],
    )
    .unwrap()
    .unwrap();
    if let Some(items) = result.as_list() {
        assert_eq!(items.len(), 5);
        // 0, 2, 4, 6, 8
        assert_eq!(items[0].as_number(), Some(0.0));
        assert_eq!(items[4].as_number(), Some(8.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_negative_step() {
    let result = call_builtin(
        "range",
        &[Value::number(10.0), Value::number(0.0), Value::number(-2.0)],
    )
    .unwrap()
    .unwrap();
    if let Some(items) = result.as_list() {
        assert_eq!(items.len(), 5);
        // 10, 8, 6, 4, 2
        assert_eq!(items[0].as_number(), Some(10.0));
        assert_eq!(items[4].as_number(), Some(2.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_step_zero_error() {
    let result = call_builtin(
        "range",
        &[Value::number(0.0), Value::number(5.0), Value::number(0.0)],
    )
    .unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_no_args() {
    let result = call_builtin("range", &[]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_too_many_args() {
    let result = call_builtin(
        "range",
        &[
            Value::number(0.0),
            Value::number(5.0),
            Value::number(1.0),
            Value::number(1.0),
        ],
    )
    .unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_non_number() {
    let result = call_builtin("range", &[Value::str("5")]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_float_error() {
    let result = call_builtin("range", &[Value::number(3.5)]).unwrap();
    assert!(result.is_err());
}

// ── print() (side effect, just ensure no crash) ────────────────────────────

#[test]
fn builtin_print_no_args() {
    let result = call_builtin("print", &[]).unwrap().unwrap();
    assert!(result.is_null());
}

#[test]
fn builtin_print_one_arg() {
    let result = call_builtin("print", &[Value::str("hello")])
        .unwrap()
        .unwrap();
    assert!(result.is_null());
}

#[test]
fn builtin_print_multiple_args() {
    let result = call_builtin(
        "print",
        &[Value::number(1.0), Value::str("two"), Value::bool_(true)],
    )
    .unwrap()
    .unwrap();
    assert!(result.is_null());
}

// ── dprint() ───────────────────────────────────────────────────────────────

#[test]
fn builtin_dprint() {
    let result = call_builtin("dprint", &[Value::number(42.0)])
        .unwrap()
        .unwrap();
    assert!(result.is_null());
}

// ── Unknown builtin ────────────────────────────────────────────────────────

#[test]
fn builtin_unknown_returns_none() {
    let result = call_builtin("unknown_func", &[]);
    assert!(result.is_none());
}

#[test]
fn builtin_empty_name_returns_none() {
    let result = call_builtin("", &[]);
    assert!(result.is_none());
}

// ═══════════════════════════════════════════════════════════════════════════
// SQLITE BUILTINS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn sqlite_is_builtin() {
    assert!(is_builtin("__sqlite_open"));
    assert!(is_builtin("__sqlite_close"));
    assert!(is_builtin("__sqlite_prepare"));
    assert!(is_builtin("__sqlite_finalize"));
    assert!(is_builtin("__sqlite_run"));
    assert!(is_builtin("__sqlite_get"));
    assert!(is_builtin("__sqlite_all"));
}

#[test]
fn sqlite_open_close() {
    let db = call_builtin("__sqlite_open", &[Value::str(":memory:")])
        .unwrap()
        .unwrap();
    let res = db.as_resource().expect("should be a Resource");
    assert_eq!(res.kind, ResourceKind::SqliteDatabase);

    let closed = call_builtin("__sqlite_close", &[db]).unwrap().unwrap();
    assert!(closed.is_null());
}

#[test]
fn sqlite_prepare_and_finalize() {
    let db = call_builtin("__sqlite_open", &[Value::str(":memory:")])
        .unwrap()
        .unwrap();

    // Create table first
    let create_stmt = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("CREATE TABLE t (id INTEGER)")],
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        create_stmt.as_resource().unwrap().kind,
        ResourceKind::SqliteStatement
    );

    call_builtin("__sqlite_run", &[create_stmt.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();

    let finalized = call_builtin("__sqlite_finalize", &[create_stmt])
        .unwrap()
        .unwrap();
    assert!(finalized.is_null());

    call_builtin("__sqlite_close", &[db]).unwrap().unwrap();
}

#[test]
fn sqlite_run_insert_and_get() {
    let db = call_builtin("__sqlite_open", &[Value::str(":memory:")])
        .unwrap()
        .unwrap();

    // Create table
    let cs = call_builtin(
        "__sqlite_prepare",
        &[
            db.clone(),
            Value::str("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, age INTEGER)"),
        ],
    )
    .unwrap()
    .unwrap();
    call_builtin("__sqlite_run", &[cs.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();
    call_builtin("__sqlite_finalize", &[cs]).unwrap().unwrap();

    // Insert
    let ins = call_builtin(
        "__sqlite_prepare",
        &[
            db.clone(),
            Value::str("INSERT INTO users (name, age) VALUES (?, ?)"),
        ],
    )
    .unwrap()
    .unwrap();
    let r = call_builtin(
        "__sqlite_run",
        &[
            ins.clone(),
            Value::list(vec![Value::str("Alice"), Value::number(30.0)]),
        ],
    )
    .unwrap()
    .unwrap();
    let m = r.as_map().unwrap();
    assert_eq!(
        m.get(&std::sync::Arc::from("changes")).unwrap().as_number(),
        Some(1.0)
    );
    call_builtin("__sqlite_finalize", &[ins]).unwrap().unwrap();

    // Get one row
    let sel = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("SELECT * FROM users WHERE name = ?")],
    )
    .unwrap()
    .unwrap();
    let row = call_builtin(
        "__sqlite_get",
        &[sel.clone(), Value::list(vec![Value::str("Alice")])],
    )
    .unwrap()
    .unwrap();
    let row_map = row.as_map().unwrap();
    assert_eq!(
        row_map
            .get(&std::sync::Arc::from("name"))
            .unwrap()
            .as_str_val()
            .unwrap()
            .as_ref() as &str,
        "Alice"
    );
    assert_eq!(
        row_map
            .get(&std::sync::Arc::from("age"))
            .unwrap()
            .as_number(),
        Some(30.0)
    );
    call_builtin("__sqlite_finalize", &[sel]).unwrap().unwrap();

    call_builtin("__sqlite_close", &[db]).unwrap().unwrap();
}

#[test]
fn sqlite_all_returns_list() {
    let db = call_builtin("__sqlite_open", &[Value::str(":memory:")])
        .unwrap()
        .unwrap();

    let cs = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("CREATE TABLE items (name TEXT)")],
    )
    .unwrap()
    .unwrap();
    call_builtin("__sqlite_run", &[cs.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();
    call_builtin("__sqlite_finalize", &[cs]).unwrap().unwrap();

    let ins = call_builtin(
        "__sqlite_prepare",
        &[
            db.clone(),
            Value::str("INSERT INTO items (name) VALUES (?)"),
        ],
    )
    .unwrap()
    .unwrap();
    call_builtin(
        "__sqlite_run",
        &[ins.clone(), Value::list(vec![Value::str("a")])],
    )
    .unwrap()
    .unwrap();
    call_builtin(
        "__sqlite_run",
        &[ins.clone(), Value::list(vec![Value::str("b")])],
    )
    .unwrap()
    .unwrap();
    call_builtin("__sqlite_finalize", &[ins]).unwrap().unwrap();

    let sel = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("SELECT * FROM items")],
    )
    .unwrap()
    .unwrap();
    let all = call_builtin("__sqlite_all", &[sel.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();
    let list = all.as_list().unwrap();
    assert_eq!(list.len(), 2);
    call_builtin("__sqlite_finalize", &[sel]).unwrap().unwrap();

    call_builtin("__sqlite_close", &[db]).unwrap().unwrap();
}

#[test]
fn sqlite_get_returns_null_when_no_rows() {
    let db = call_builtin("__sqlite_open", &[Value::str(":memory:")])
        .unwrap()
        .unwrap();

    let cs = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("CREATE TABLE empty_t (id INTEGER)")],
    )
    .unwrap()
    .unwrap();
    call_builtin("__sqlite_run", &[cs.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();
    call_builtin("__sqlite_finalize", &[cs]).unwrap().unwrap();

    let sel = call_builtin(
        "__sqlite_prepare",
        &[db.clone(), Value::str("SELECT * FROM empty_t")],
    )
    .unwrap()
    .unwrap();
    let row = call_builtin("__sqlite_get", &[sel.clone(), Value::list(vec![])])
        .unwrap()
        .unwrap();
    assert!(row.is_null());
    call_builtin("__sqlite_finalize", &[sel]).unwrap().unwrap();

    call_builtin("__sqlite_close", &[db]).unwrap().unwrap();
}
