use ryo_lang::runtime::env::Env;
use ryo_lang::runtime::value::Value;

// ═══════════════════════════════════════════════════════════════════════════
// ENVIRONMENT TESTS
// ═══════════════════════════════════════════════════════════════════════════

// ── Basic operations ───────────────────────────────────────────────────────

#[test]
fn env_define_and_get() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(42.0));
    let v = env.get("x").unwrap();
    assert!(matches!(v, Value::Number(n) if n == 42.0));
}

#[test]
fn env_get_undefined() {
    let env = Env::new();
    assert!(env.get("x").is_none());
}

#[test]
fn env_define_multiple() {
    let mut env = Env::new();
    env.define("a".into(), Value::Number(1.0));
    env.define("b".into(), Value::Str("hello".into()));
    env.define("c".into(), Value::Bool(true));
    env.define("d".into(), Value::Null);

    assert!(matches!(env.get("a"), Some(Value::Number(n)) if n == 1.0));
    assert!(matches!(env.get("b"), Some(Value::Str(s)) if s == "hello"));
    assert!(matches!(env.get("c"), Some(Value::Bool(true))));
    assert!(matches!(env.get("d"), Some(Value::Null)));
}

#[test]
fn env_overwrite_same_scope() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    env.define("x".into(), Value::Number(2.0));
    let v = env.get("x").unwrap();
    assert!(matches!(v, Value::Number(n) if n == 2.0));
}

// ── Assignment ─────────────────────────────────────────────────────────────

#[test]
fn env_assign_existing() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    let ok = env.assign("x", Value::Number(99.0));
    assert!(ok);
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 99.0));
}

#[test]
fn env_assign_nonexistent() {
    let mut env = Env::new();
    let ok = env.assign("x", Value::Number(1.0));
    assert!(!ok);
}

// ── Scope operations ──────────────────────────────────────────────────────

#[test]
fn env_scope_shadowing() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    env.begin_scope();
    env.define("x".into(), Value::Number(2.0));
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 2.0));
    env.end_scope();
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 1.0));
}

#[test]
fn env_inner_scope_accesses_outer() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    env.begin_scope();
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 1.0));
    env.end_scope();
}

#[test]
fn env_inner_scope_variable_removed() {
    let mut env = Env::new();
    env.begin_scope();
    env.define("inner".into(), Value::Number(42.0));
    env.end_scope();
    assert!(env.get("inner").is_none());
}

#[test]
fn env_nested_scopes() {
    let mut env = Env::new();
    env.define("a".into(), Value::Number(1.0));
    env.begin_scope();
    env.define("b".into(), Value::Number(2.0));
    env.begin_scope();
    env.define("c".into(), Value::Number(3.0));

    assert!(matches!(env.get("a"), Some(Value::Number(n)) if n == 1.0));
    assert!(matches!(env.get("b"), Some(Value::Number(n)) if n == 2.0));
    assert!(matches!(env.get("c"), Some(Value::Number(n)) if n == 3.0));

    env.end_scope();
    assert!(env.get("c").is_none());
    assert!(matches!(env.get("b"), Some(Value::Number(n)) if n == 2.0));

    env.end_scope();
    assert!(env.get("b").is_none());
    assert!(matches!(env.get("a"), Some(Value::Number(n)) if n == 1.0));
}

#[test]
fn env_assign_to_outer_scope() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    env.begin_scope();
    let ok = env.assign("x", Value::Number(42.0));
    assert!(ok);
    env.end_scope();
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 42.0));
}

#[test]
fn env_assign_to_inner_shadow() {
    let mut env = Env::new();
    env.define("x".into(), Value::Number(1.0));
    env.begin_scope();
    env.define("x".into(), Value::Number(10.0));
    // Should assign to inner
    let ok = env.assign("x", Value::Number(99.0));
    assert!(ok);
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 99.0));
    env.end_scope();
    // Outer should still be 1.0
    assert!(matches!(env.get("x"), Some(Value::Number(n)) if n == 1.0));
}

#[test]
fn env_many_scopes() {
    let mut env = Env::new();
    for i in 0..100 {
        env.begin_scope();
        env.define(format!("v{}", i), Value::Number(i as f64));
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
        Value::List(vec![Value::Number(1.0), Value::Number(2.0)]),
    );
    if let Some(Value::List(items)) = env.get("arr") {
        assert_eq!(items.len(), 2);
    } else {
        panic!("Expected list");
    }
}

#[test]
fn env_store_map() {
    let mut env = Env::new();
    let mut map = std::collections::HashMap::new();
    map.insert("key".into(), Value::Str("value".into()));
    env.define("obj".into(), Value::Map(map));
    if let Some(Value::Map(m)) = env.get("obj") {
        assert_eq!(m.get("key").unwrap().stringify(), "value");
    } else {
        panic!("Expected map");
    }
}
