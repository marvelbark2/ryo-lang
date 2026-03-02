use ryo_lang::runtime::control::RuntimeControl;
use ryo_lang::runtime::value::Value;

// ═══════════════════════════════════════════════════════════════════════════
// RUNTIME CONTROL TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn runtime_control_return_value() {
    let ctrl = RuntimeControl::Return(Value::Number(42.0));
    match ctrl {
        RuntimeControl::Return(Value::Number(n)) => assert_eq!(n, 42.0),
        _ => panic!("Expected Return"),
    }
}

#[test]
fn runtime_control_return_null() {
    let ctrl = RuntimeControl::Return(Value::Null);
    assert!(matches!(ctrl, RuntimeControl::Return(Value::Null)));
}

#[test]
fn runtime_control_break() {
    let ctrl = RuntimeControl::Break;
    assert!(matches!(ctrl, RuntimeControl::Break));
}

#[test]
fn runtime_control_continue() {
    let ctrl = RuntimeControl::Continue;
    assert!(matches!(ctrl, RuntimeControl::Continue));
}

#[test]
fn runtime_control_error() {
    let ctrl = RuntimeControl::Error("something went wrong".to_string());
    match ctrl {
        RuntimeControl::Error(msg) => assert_eq!(msg, "something went wrong"),
        _ => panic!("Expected Error"),
    }
}

#[test]
fn runtime_control_error_empty_message() {
    let ctrl = RuntimeControl::Error(String::new());
    match ctrl {
        RuntimeControl::Error(msg) => assert!(msg.is_empty()),
        _ => panic!("Expected Error"),
    }
}

#[test]
fn runtime_control_return_string() {
    let ctrl = RuntimeControl::Return(Value::Str("hello".to_string()));
    match ctrl {
        RuntimeControl::Return(Value::Str(s)) => assert_eq!(s, "hello"),
        _ => panic!("Expected Return(Str)"),
    }
}

#[test]
fn runtime_control_return_bool() {
    let ctrl = RuntimeControl::Return(Value::Bool(true));
    assert!(matches!(ctrl, RuntimeControl::Return(Value::Bool(true))));
}

#[test]
fn runtime_control_return_list() {
    let ctrl = RuntimeControl::Return(Value::List(vec![Value::Number(1.0), Value::Number(2.0)]));
    match ctrl {
        RuntimeControl::Return(Value::List(items)) => assert_eq!(items.len(), 2),
        _ => panic!("Expected Return(List)"),
    }
}

#[test]
fn runtime_control_return_map() {
    use std::collections::HashMap;
    let mut map = HashMap::new();
    map.insert("key".to_string(), Value::Str("value".to_string()));
    let ctrl = RuntimeControl::Return(Value::Map(map));
    match ctrl {
        RuntimeControl::Return(Value::Map(m)) => {
            assert_eq!(m.get("key").unwrap().stringify(), "value");
        }
        _ => panic!("Expected Return(Map)"),
    }
}

#[test]
fn runtime_control_debug_format() {
    let ctrl = RuntimeControl::Break;
    let s = format!("{:?}", ctrl);
    assert!(s.contains("Break"));
}
