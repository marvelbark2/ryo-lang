use ryo_lang::runtime::builtins::{call_builtin, is_builtin};
use ryo_lang::runtime::value::Value;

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
    if let Value::Number(t) = result {
        assert!(t > 0.0, "clock() should return positive timestamp");
    } else {
        panic!("clock() should return Number");
    }
}

#[test]
fn builtin_clock_returns_increasing_values() {
    let v1 = call_builtin("clock", &[]).unwrap().unwrap();
    let v2 = call_builtin("clock", &[]).unwrap().unwrap();
    if let (Value::Number(a), Value::Number(b)) = (v1, v2) {
        assert!(b >= a, "Second clock() call should be >= first");
    }
}

// ── text() ─────────────────────────────────────────────────────────────────

#[test]
fn builtin_text_string() {
    let result = call_builtin("text", &[Value::Str("hello".into())])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "hello".into());
        assert_eq!(r.content_type, "text/plain".into());
        assert_eq!(r.status, 200);
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_text_empty_string() {
    let result = call_builtin("text", &[Value::Str("".into())])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "".into());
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
    let result = call_builtin("text", &[Value::Number(42.0)]).unwrap();
    assert!(result.is_err());
}

// ── json() ─────────────────────────────────────────────────────────────────

#[test]
fn builtin_json_number() {
    let result = call_builtin("json", &[Value::Number(42.0)])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "42".into());
        assert_eq!(r.content_type, "application/json".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_string() {
    let result = call_builtin("json", &[Value::Str("hello".into())])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "\"hello\"".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_bool() {
    let result = call_builtin("json", &[Value::Bool(true)]).unwrap().unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "true".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_null() {
    let result = call_builtin("json", &[Value::Null]).unwrap().unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "null".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_list() {
    let list = Value::list(vec![Value::number(1.0), Value::number(2.0)]);
    let result = call_builtin("json", &[list]).unwrap().unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "[1,2]".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_empty_list() {
    let result = call_builtin("json", &[Value::list(vec![])])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "[]".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_map() {
    let mut map = std::collections::HashMap::new();
    map.insert("a".into(), Value::number(1.0));
    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Value::Response(r) = result {
        assert!(r.body.contains("\"a\""));
        assert!(r.body.contains("1"));
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_empty_map() {
    let map = std::collections::HashMap::new();
    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Value::Response(r) = result {
        assert_eq!(r.body, "{}".into());
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_nested_structure() {
    let inner = Value::list(vec![Value::number(1.0)]);
    let mut map = std::collections::HashMap::new();
    map.insert("items".into(), inner);
    let result = call_builtin("json", &[Value::map(map)]).unwrap().unwrap();
    if let Value::Response(r) = result {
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
    let result = call_builtin("json", &[Value::Str("he said \"hi\"".into())])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert!(r.body.contains("\\\""));
    } else {
        panic!("Expected Response");
    }
}

#[test]
fn builtin_json_newline_escaping() {
    let result = call_builtin("json", &[Value::Str("line1\nline2".into())])
        .unwrap()
        .unwrap();
    if let Value::Response(r) = result {
        assert!(r.body.contains("\\n"));
    } else {
        panic!("Expected Response");
    }
}

// ── to_number() ────────────────────────────────────────────────────────────

#[test]
fn builtin_to_number_valid() {
    let result = call_builtin("to_number", &[Value::Str("42".into())])
        .unwrap()
        .unwrap();
    assert!(matches!(result, Value::Number(n) if n == 42.0));
}

#[test]
fn builtin_to_number_float() {
    let result = call_builtin("to_number", &[Value::Str("3.14".into())])
        .unwrap()
        .unwrap();
    assert!(matches!(result, Value::Number(n) if (n - 3.14).abs() < f64::EPSILON));
}

#[test]
fn builtin_to_number_negative() {
    let result = call_builtin("to_number", &[Value::Str("-5".into())])
        .unwrap()
        .unwrap();
    assert!(matches!(result, Value::Number(n) if n == -5.0));
}

#[test]
fn builtin_to_number_invalid() {
    let result = call_builtin("to_number", &[Value::Str("abc".into())]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_to_number_null() {
    let result = call_builtin("to_number", &[Value::Null]).unwrap().unwrap();
    assert!(matches!(result, Value::Null));
}

#[test]
fn builtin_to_number_bool_arg() {
    let result = call_builtin("to_number", &[Value::Bool(true)]).unwrap();
    assert!(result.is_err());
}

// ── range() ────────────────────────────────────────────────────────────────

#[test]
fn builtin_range_single_arg() {
    let result = call_builtin("range", &[Value::Number(5.0)])
        .unwrap()
        .unwrap();
    if let Value::List(items) = result {
        assert_eq!(items.len(), 5);
        // 0, 1, 2, 3, 4
        for (i, item) in items.iter().enumerate() {
            assert!(matches!(item, Value::Number(n) if *n == i as f64));
        }
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_zero() {
    let result = call_builtin("range", &[Value::Number(0.0)])
        .unwrap()
        .unwrap();
    if let Value::List(items) = result {
        assert_eq!(items.len(), 0);
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_two_args() {
    let result = call_builtin("range", &[Value::Number(2.0), Value::Number(7.0)])
        .unwrap()
        .unwrap();
    if let Value::List(items) = result {
        assert_eq!(items.len(), 5);
        // 2, 3, 4, 5, 6
        assert!(matches!(&items[0], Value::Number(n) if *n == 2.0));
        assert!(matches!(&items[4], Value::Number(n) if *n == 6.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_three_args() {
    let result = call_builtin(
        "range",
        &[Value::Number(0.0), Value::Number(10.0), Value::Number(2.0)],
    )
    .unwrap()
    .unwrap();
    if let Value::List(items) = result {
        assert_eq!(items.len(), 5);
        // 0, 2, 4, 6, 8
        assert!(matches!(&items[0], Value::Number(n) if *n == 0.0));
        assert!(matches!(&items[4], Value::Number(n) if *n == 8.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_negative_step() {
    let result = call_builtin(
        "range",
        &[Value::Number(10.0), Value::Number(0.0), Value::Number(-2.0)],
    )
    .unwrap()
    .unwrap();
    if let Value::List(items) = result {
        assert_eq!(items.len(), 5);
        // 10, 8, 6, 4, 2
        assert!(matches!(&items[0], Value::Number(n) if *n == 10.0));
        assert!(matches!(&items[4], Value::Number(n) if *n == 2.0));
    } else {
        panic!("Expected List");
    }
}

#[test]
fn builtin_range_step_zero_error() {
    let result = call_builtin(
        "range",
        &[Value::Number(0.0), Value::Number(5.0), Value::Number(0.0)],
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
            Value::Number(0.0),
            Value::Number(5.0),
            Value::Number(1.0),
            Value::Number(1.0),
        ],
    )
    .unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_non_number() {
    let result = call_builtin("range", &[Value::Str("5".into())]).unwrap();
    assert!(result.is_err());
}

#[test]
fn builtin_range_float_error() {
    let result = call_builtin("range", &[Value::Number(3.5)]).unwrap();
    assert!(result.is_err());
}

// ── print() (side effect, just ensure no crash) ────────────────────────────

#[test]
fn builtin_print_no_args() {
    let result = call_builtin("print", &[]).unwrap().unwrap();
    assert!(matches!(result, Value::Null));
}

#[test]
fn builtin_print_one_arg() {
    let result = call_builtin("print", &[Value::Str("hello".into())])
        .unwrap()
        .unwrap();
    assert!(matches!(result, Value::Null));
}

#[test]
fn builtin_print_multiple_args() {
    let result = call_builtin(
        "print",
        &[
            Value::Number(1.0),
            Value::Str("two".into()),
            Value::Bool(true),
        ],
    )
    .unwrap()
    .unwrap();
    assert!(matches!(result, Value::Null));
}

// ── dprint() ───────────────────────────────────────────────────────────────

#[test]
fn builtin_dprint() {
    let result = call_builtin("dprint", &[Value::Number(42.0)])
        .unwrap()
        .unwrap();
    assert!(matches!(result, Value::Null));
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
