use ryo_lang::runtime::control::RuntimeControl;
use ryo_lang::runtime::value::Value;

// ═══════════════════════════════════════════════════════════════════════════
// RUNTIME CONTROL TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn runtime_control_return_value() {
    let ctrl = RuntimeControl::Return(Value::number(42.0));
    match ctrl {
        RuntimeControl::Return(v) => assert_eq!(v.as_number(), Some(42.0)),
        _ => panic!("Expected Return"),
    }
}

#[test]
fn runtime_control_return_null() {
    let ctrl = RuntimeControl::Return(Value::null());
    match ctrl {
        RuntimeControl::Return(v) => assert!(v.is_null()),
        _ => panic!("Expected Return(Null)"),
    }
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
    let ctrl = RuntimeControl::Return(Value::str("hello"));
    match ctrl {
        RuntimeControl::Return(v) => assert_eq!(v.as_str_val(), Some("hello")),
        _ => panic!("Expected Return(Str)"),
    }
}

#[test]
fn runtime_control_return_bool() {
    let ctrl = RuntimeControl::Return(Value::bool_(true));
    match ctrl {
        RuntimeControl::Return(v) => assert_eq!(v.as_bool(), Some(true)),
        _ => panic!("Expected Return(Bool)"),
    }
}

#[test]
fn runtime_control_return_list() {
    let ctrl = RuntimeControl::Return(Value::list(vec![Value::number(1.0), Value::number(2.0)]));
    match ctrl {
        RuntimeControl::Return(v) => assert!(v.as_list().map_or(false, |l| l.len() == 2)),
        _ => panic!("Expected Return(List)"),
    }
}

#[test]
fn runtime_control_return_map() {
    use std::collections::HashMap;
    use std::sync::Arc;
    let mut map = HashMap::new();
    map.insert(Arc::from("key"), Value::str("value"));
    let ctrl = RuntimeControl::Return(Value::map(map));
    match ctrl {
        RuntimeControl::Return(v) => {
            let m = v.as_map().expect("Expected Map");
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
