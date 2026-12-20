use std::collections::HashMap;
use std::sync::Arc;

use ryo::runtime::env::Env;
use ryo::runtime::value::Value;

// ═══════════════════════════════════════════════════════════════════════════
// ENVIRONMENT TESTS
// ═══════════════════════════════════════════════════════════════════════════

// ── Basic operations ───────────────────────────────────────────────────────

#[test]
fn env_define_and_get() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(42.0));
    let v = env.get("x").unwrap();
    assert_eq!(v.as_number(), Some(42.0));
}

#[test]
fn env_get_undefined() {
    let env = Env::new();
    assert!(env.get("x").is_none());
}

#[test]
fn env_define_multiple() {
    let mut env = Env::new();
    env.define("a".into(), Value::number(1.0));
    env.define("b".into(), Value::str("hello"));
    env.define("c".into(), Value::bool_(true));
    env.define("d".into(), Value::null());

    assert_eq!(env.get("a").unwrap().as_number(), Some(1.0));
    assert_eq!(env.get("b").unwrap().as_str_val(), Some("hello"));
    assert_eq!(env.get("c").unwrap().as_bool(), Some(true));
    assert!(env.get("d").unwrap().is_null());
}

#[test]
fn env_overwrite_same_scope() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    env.define("x".into(), Value::number(2.0));
    let v = env.get("x").unwrap();
    assert_eq!(v.as_number(), Some(2.0));
}

// ── Assignment ─────────────────────────────────────────────────────────────

#[test]
fn env_assign_existing() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    let ok = env.assign("x", Value::number(99.0));
    assert!(ok);
    assert_eq!(env.get("x").unwrap().as_number(), Some(99.0));
}

#[test]
fn env_assign_nonexistent() {
    let mut env = Env::new();
    let ok = env.assign("x", Value::number(1.0));
    assert!(!ok);
}

// ── Scope operations ──────────────────────────────────────────────────────

#[test]
fn env_scope_shadowing() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    env.begin_scope();
    env.define("x".into(), Value::number(2.0));
    assert_eq!(env.get("x").unwrap().as_number(), Some(2.0));
    env.end_scope();
    assert_eq!(env.get("x").unwrap().as_number(), Some(1.0));
}

#[test]
fn env_inner_scope_accesses_outer() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    env.begin_scope();
    assert_eq!(env.get("x").unwrap().as_number(), Some(1.0));
    env.end_scope();
}

#[test]
fn env_inner_scope_variable_removed() {
    let mut env = Env::new();
    env.begin_scope();
    env.define("inner".into(), Value::number(42.0));
    env.end_scope();
    assert!(env.get("inner").is_none());
}

#[test]
fn env_nested_scopes() {
    let mut env = Env::new();
    env.define("a".into(), Value::number(1.0));
    env.begin_scope();
    env.define("b".into(), Value::number(2.0));
    env.begin_scope();
    env.define("c".into(), Value::number(3.0));

    assert_eq!(env.get("a").unwrap().as_number(), Some(1.0));
    assert_eq!(env.get("b").unwrap().as_number(), Some(2.0));
    assert_eq!(env.get("c").unwrap().as_number(), Some(3.0));

    env.end_scope();
    assert!(env.get("c").is_none());
    assert_eq!(env.get("b").unwrap().as_number(), Some(2.0));

    env.end_scope();
    assert!(env.get("b").is_none());
    assert_eq!(env.get("a").unwrap().as_number(), Some(1.0));
}

#[test]
fn env_assign_to_outer_scope() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    env.begin_scope();
    let ok = env.assign("x", Value::number(42.0));
    assert!(ok);
    env.end_scope();
    assert_eq!(env.get("x").unwrap().as_number(), Some(42.0));
}

#[test]
fn env_assign_to_inner_shadow() {
    let mut env = Env::new();
    env.define("x".into(), Value::number(1.0));
    env.begin_scope();
    env.define("x".into(), Value::number(10.0));
    // Should assign to inner
    let ok = env.assign("x", Value::number(99.0));
    assert!(ok);
    assert_eq!(env.get("x").unwrap().as_number(), Some(99.0));
    env.end_scope();
    // Outer should still be 1.0
    assert_eq!(env.get("x").unwrap().as_number(), Some(1.0));
}

#[test]
fn env_many_scopes() {
    let mut env = Env::new();
    for i in 0..100 {
        env.begin_scope();
        env.define(format!("v{}", i), Value::number(i as f64));
    }
    // All 100 variables should be accessible
    for i in 0..100 {
        assert!(env.get(&format!("v{}", i)).is_some());
    }
    for _ in 0..100 {
        env.end_scope();
    }
    // Only root scope variables remain (none defined)
    for i in 0..100 {
        assert!(env.get(&format!("v{}", i)).is_none());
    }
}

// ── Different value types ──────────────────────────────────────────────────

#[test]
fn env_store_list() {
    let mut env = Env::new();
    env.define(
        "arr".into(),
        Value::list(vec![Value::number(1.0), Value::number(2.0)]),
    );
    let v = env.get("arr").unwrap();
    if let Some(items) = v.as_list() {
        assert_eq!(items.len(), 2);
    } else {
        panic!("Expected list");
    }
}

#[test]
fn env_store_map() {
    let mut env = Env::new();
    let mut map: HashMap<Arc<str>, Value> = HashMap::new();

    map.insert("key".into(), Value::str("value"));
    env.define("obj".into(), Value::map(map));
    let v = env.get("obj").unwrap();
    if let Some(m) = v.as_map() {
        assert_eq!(m.get("key").unwrap().stringify(), "value");
    } else {
        panic!("Expected map");
    }
}
