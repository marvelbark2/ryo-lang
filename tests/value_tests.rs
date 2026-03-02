use ryo_lang::runtime::value::{Response, Value};

// ═══════════════════════════════════════════════════════════════════════════
// VALUE TESTS
// ═══════════════════════════════════════════════════════════════════════════

// ── Null ───────────────────────────────────────────────────────────────────

#[test]
fn value_null_stringify() {
    assert_eq!(Value::Null.stringify(), "null");
}

// ── Bool ───────────────────────────────────────────────────────────────────

#[test]
fn value_bool_true_stringify() {
    assert_eq!(Value::Bool(true).stringify(), "true");
}

#[test]
fn value_bool_false_stringify() {
    assert_eq!(Value::Bool(false).stringify(), "false");
}

// ── Number ─────────────────────────────────────────────────────────────────

#[test]
fn value_number_integer_stringify() {
    assert_eq!(Value::Number(42.0).stringify(), "42");
}

#[test]
fn value_number_float_stringify() {
    assert_eq!(Value::Number(3.14).stringify(), "3.14");
}

#[test]
fn value_number_negative_stringify() {
    assert_eq!(Value::Number(-1.0).stringify(), "-1");
}

#[test]
fn value_number_zero_stringify() {
    assert_eq!(Value::Number(0.0).stringify(), "0");
}

// ── String ─────────────────────────────────────────────────────────────────

#[test]
fn value_str_stringify() {
    assert_eq!(Value::Str("hello".into()).stringify(), "hello");
}

#[test]
fn value_str_empty_stringify() {
    assert_eq!(Value::Str("".into()).stringify(), "");
}

// ── List ───────────────────────────────────────────────────────────────────

#[test]
fn value_list_stringify() {
    let list = Value::List(vec![
        Value::Number(1.0),
        Value::Number(2.0),
        Value::Number(3.0),
    ]);
    assert_eq!(list.stringify(), "[1, 2, 3]");
}

#[test]
fn value_list_empty_stringify() {
    let list = Value::List(vec![]);
    assert_eq!(list.stringify(), "[]");
}

#[test]
fn value_list_mixed_stringify() {
    let list = Value::List(vec![
        Value::Number(1.0),
        Value::Str("two".into()),
        Value::Bool(true),
        Value::Null,
    ]);
    let s = list.stringify();
    assert!(s.contains("1"));
    assert!(s.contains("two"));
    assert!(s.contains("true"));
    assert!(s.contains("null"));
}

#[test]
fn value_nested_list_stringify() {
    let inner = Value::List(vec![Value::Number(1.0), Value::Number(2.0)]);
    let outer = Value::List(vec![inner, Value::Number(3.0)]);
    let s = outer.stringify();
    assert!(s.contains("[1, 2]"));
    assert!(s.contains("3"));
}

// ── Map ────────────────────────────────────────────────────────────────────

#[test]
fn value_map_stringify() {
    let mut map = std::collections::HashMap::new();
    map.insert("name".into(), Value::Str("Ada".into()));
    let val = Value::Map(map);
    let s = val.stringify();
    assert!(s.contains("name"));
    assert!(s.contains("Ada"));
}

#[test]
fn value_empty_map_stringify() {
    let map = std::collections::HashMap::new();
    let val = Value::Map(map);
    assert_eq!(val.stringify(), "{}");
}

// ── Response ───────────────────────────────────────────────────────────────

#[test]
fn value_response_stringify() {
    let resp = Value::Response(Response::text("hello".into()));
    assert_eq!(resp.stringify(), "<response>");
}

#[test]
fn response_text() {
    let r = Response::text("hello".into());
    assert_eq!(r.status, 200);
    assert_eq!(r.body, "hello");
    assert_eq!(r.content_type, "text/plain");
}

#[test]
fn response_json() {
    let r = Response::json("{\"ok\":true}".into());
    assert_eq!(r.status, 200);
    assert_eq!(r.body, "{\"ok\":true}");
    assert_eq!(r.content_type, "application/json");
}

// ── Clone ──────────────────────────────────────────────────────────────────

#[test]
fn value_clone() {
    let original = Value::Str("test".into());
    let cloned = original.clone();
    assert_eq!(cloned.stringify(), "test");
}

#[test]
fn value_null_clone() {
    let v = Value::Null;
    let c = v.clone();
    assert_eq!(c.stringify(), "null");
}

#[test]
fn value_list_clone() {
    let list = Value::List(vec![Value::Number(1.0)]);
    let cloned = list.clone();
    if let Value::List(items) = cloned {
        assert_eq!(items.len(), 1);
    } else {
        panic!("Expected list");
    }
}

// ── Debug ──────────────────────────────────────────────────────────────────

#[test]
fn value_debug_format() {
    let v = Value::Number(42.0);
    let dbg = format!("{:?}", v);
    assert!(dbg.contains("42"));
}

#[test]
fn response_debug_format() {
    let r = Response::text("hello".into());
    let dbg = format!("{:?}", r);
    assert!(dbg.contains("hello"));
}
