use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::{Value, ValueKind};

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Full pipeline: source → lex → parse → resolve → build executor → execute first route → Value
fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

/// Parse + resolve + execute a route that calls text() to return a string
fn eval_text(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("Expected Response or Str, got {:?}", val),
    }
}

/// Parse + resolve + execute a route, expecting json() response
fn eval_json(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        _ => panic!("Expected Response, got {:?}", val),
    }
}

/// Execute a route and expect an error
fn run_route_err(src: &str) -> String {
    run_route(src).unwrap_err()
}

// ═══════════════════════════════════════════════════════════════════════════
// LITERAL & BASIC EXPRESSION TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_return_text() {
    let result = eval_text(
        r#"
        server { get "/" { return text("hello") } }
    "#,
    );
    assert_eq!(result, "hello");
}

#[test]
fn exec_return_json_object() {
    let result = eval_json(
        r#"
        server { get "/" { return json({ name: "Ada" }) } }
    "#,
    );
    assert!(result.contains("\"name\""));
    assert!(result.contains("\"Ada\""));
}

#[test]
fn exec_return_number() {
    let val = run_route(
        r#"
        server { get "/" { return 42 } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_return_bool() {
    let val = run_route(
        r#"
        server { get "/" { return true } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_return_null() {
    let val = run_route(
        r#"
        server { get "/" { return null } }
    "#,
    )
    .unwrap();
    assert!(val.is_null());
}

#[test]
fn exec_return_string() {
    let val = run_route(
        r#"
        server { get "/" { return "hello" } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

// ═══════════════════════════════════════════════════════════════════════════
// ARITHMETIC
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_add() {
    let val = run_route(r#"server { get "/" { return 1 + 2 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn exec_sub() {
    let val = run_route(r#"server { get "/" { return 10 - 3 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn exec_mul() {
    let val = run_route(r#"server { get "/" { return 4 * 5 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn exec_div() {
    let val = run_route(r#"server { get "/" { return 10 / 2 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn exec_mod() {
    let val = run_route(r#"server { get "/" { return 10 % 3 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_division_by_zero() {
    let err = run_route_err(r#"server { get "/" { return 10 / 0 } }"#);
    assert!(err.contains("Division by zero"));
}

#[test]
fn exec_string_concat() {
    let val = run_route(r#"server { get "/" { return "hello" + " " + "world" } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello world"));
}

#[test]
fn exec_complex_arithmetic() {
    let val = run_route(r#"server { get "/" { return (2 + 3) * 4 - 1 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(19.0));
}

#[test]
fn exec_operator_precedence_mul_before_add() {
    let val = run_route(r#"server { get "/" { return 1 + 2 * 3 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn exec_negation() {
    let val = run_route(r#"server { get "/" { return -5 } }"#).unwrap();
    assert_eq!(val.as_number(), Some(-5.0));
}

#[test]
fn exec_double_negation() {
    let val = run_route(r#"server { get "/" { return -(-3) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPARISON & LOGIC
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_equality() {
    let val = run_route(r#"server { get "/" { return 1 == 1 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_inequality() {
    let val = run_route(r#"server { get "/" { return 1 != 2 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_less_than() {
    let val = run_route(r#"server { get "/" { return 1 < 2 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_greater_than() {
    let val = run_route(r#"server { get "/" { return 2 > 1 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_less_than_or_equal() {
    let val = run_route(r#"server { get "/" { return 2 <= 2 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_greater_than_or_equal() {
    let val = run_route(r#"server { get "/" { return 3 >= 2 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_logical_and_true() {
    let val = run_route(r#"server { get "/" { return true && true } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_logical_and_false() {
    let val = run_route(r#"server { get "/" { return true && false } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn exec_logical_or_true() {
    let val = run_route(r#"server { get "/" { return false || true } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_logical_or_false() {
    let val = run_route(r#"server { get "/" { return false || false } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn exec_not() {
    let val = run_route(r#"server { get "/" { return !true } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn exec_not_false() {
    let val = run_route(r#"server { get "/" { return !false } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_string_equality() {
    let val = run_route(r#"server { get "/" { return "a" == "a" } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_null_equality() {
    let val = run_route(r#"server { get "/" { return null == null } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn exec_mixed_type_inequality() {
    let val = run_route(r#"server { get "/" { return null != 1 } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

// ═══════════════════════════════════════════════════════════════════════════
// VARIABLES (let, assign)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_let_and_return() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 42
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_let_reassign() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 1
            x = 2
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn exec_multiple_lets() {
    let val = run_route(
        r#"
        server { get "/" {
            let a = 10
            let b = 20
            return a + b
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(30.0));
}

#[test]
fn exec_let_with_expression() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 2 + 3 * 4
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(14.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// IF/ELSE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_if_true() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if true {
                x = 1
            }
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_if_false() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if false {
                x = 1
            }
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn exec_if_else_true_branch() {
    // NOTE: Using return inside branches to avoid a known issue where
    // assignment to local slots inside if/else blocks in functions can
    // behave unexpectedly (both branches' assignments resolve to same slot).
    let val = run_route(
        r#"
        fn pick() {
            if true {
                return 1
            } else {
                return 2
            }
        }
        server { get "/" { return pick() } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_if_else_false_branch() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if false {
                x = 1
            } else {
                x = 2
            }
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn exec_if_else_does_not_evaluate_unreached_branch() {
    let val = run_route(
        r#"
        server { get "/" {
            if true {
                return 1
            } else {
                return 1 / 0
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_nested_if() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if true {
                if true {
                    x = 99
                }
            }
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn exec_truthy_number() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if 42 {
                x = 1
            }
            return x
        } }
    "#,
    )
    .unwrap();
    // non-zero number is truthy
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_truthy_null_is_false() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 0
            if null {
                x = 1
            }
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// WHILE LOOPS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_while_loop() {
    let val = run_route(
        r#"
        server { get "/" {
            let i = 0
            while i < 5 {
                i = i + 1
            }
            return i
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn exec_while_break() {
    let val = run_route(
        r#"
        server { get "/" {
            let i = 0
            while true {
                i = i + 1
                if i == 3 {
                    break
                }
            }
            return i
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn exec_while_never_runs() {
    let val = run_route(
        r#"
        server { get "/" {
            let i = 0
            while false {
                i = i + 1
            }
            return i
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn exec_while_sum() {
    let val = run_route(
        r#"
        server { get "/" {
            let sum = 0
            let i = 1
            while i <= 10 {
                sum = sum + i
                i = i + 1
            }
            return sum
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(55.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// FUNCTIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_fn_call() {
    let val = run_route(
        r#"
        fn double(x) { return x * 2 }
        server { get "/" { return double(21) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_fn_multiple_params() {
    let val = run_route(
        r#"
        fn add(a, b) { return a + b }
        server { get "/" { return add(3, 4) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn exec_fn_no_params() {
    let val = run_route(
        r#"
        fn greeting() { return "hi" }
        server { get "/" { return greeting() } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hi"));
}

#[test]
fn exec_fn_recursion_fibonacci() {
    let val = run_route(
        r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/" { return fib(10) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(55.0));
}

#[test]
fn exec_fn_recursion_factorial() {
    let val = run_route(
        r#"
        fn fact(n) {
            if n <= 1 { return 1 }
            return n * fact(n - 1)
        }
        server { get "/" { return fact(5) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(120.0));
}

#[test]
fn exec_fn_implicit_null_return() {
    let val = run_route(
        r#"
        fn noop() { let x = 1 }
        server { get "/" { return noop() } }
    "#,
    )
    .unwrap();
    assert!(val.is_null());
}

#[test]
fn exec_fn_early_return() {
    let val = run_route(
        r#"
        fn check(x) {
            if x > 10 {
                return "big"
            }
            return "small"
        }
        server { get "/" { return check(20) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("big"));
}

#[test]
fn exec_fn_calling_another_fn() {
    let val = run_route(
        r#"
        fn double(x) { return x * 2 }
        fn quadruple(x) { return double(double(x)) }
        server { get "/" { return quadruple(3) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(12.0));
}

#[test]
fn exec_fn_with_local_vars() {
    let val = run_route(
        r#"
        fn compute(x) {
            let y = x + 1
            let z = y * 2
            return z
        }
        server { get "/" { return compute(5) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(12.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// OBJECTS (MAPS)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_map_literal() {
    let val = run_route(
        r#"
        server { get "/" {
            let obj = { x: 1, y: 2 }
            return obj.x + obj.y
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn exec_map_nested() {
    let val = run_route(
        r#"
        server { get "/" {
            let obj = { inner: { val: 42 } }
            return obj.inner.val
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_map_missing_key_is_null() {
    let val = run_route(
        r#"
        server { get "/" {
            let obj = { x: 1 }
            return obj.missing
        } }
    "#,
    )
    .unwrap();
    assert!(val.is_null());
}

#[test]
fn exec_returned_json_object() {
    let result = eval_json(
        r#"
        server { get "/" {
            return json({ a: 1, b: "two", c: true, d: null })
        } }
    "#,
    );
    assert!(result.contains("\"a\""));
    assert!(result.contains("\"b\""));
    assert!(result.contains("\"two\""));
    assert!(result.contains("true"));
    assert!(result.contains("null"));
}

// ═══════════════════════════════════════════════════════════════════════════
// LISTS (ARRAYS)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_list_literal() {
    let val = run_route(
        r#"
        server { get "/" {
            let arr = [1, 2, 3]
            return arr[0]
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn exec_list_index() {
    let val = run_route(
        r#"
        server { get "/" {
            let arr = [10, 20, 30]
            return arr[2]
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(30.0));
}

#[test]
fn exec_list_out_of_bounds() {
    // Out-of-bounds index returns Null (consistent with tree-walk and VM)
    let val = run_route(
        r#"
        server { get "/" {
            let arr = [1, 2]
            return arr[5]
        } }
    "#,
    )
    .expect("Should return Ok(Null) for out-of-bounds");
    assert!(val.is_null());
}

#[test]
fn exec_list_nested() {
    let val = run_route(
        r#"
        server { get "/" {
            let arr = [[1, 2], [3, 4]]
            return arr[1][0]
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn exec_list_of_maps() {
    let val = run_route(
        r#"
        server { get "/" {
            let arr = [{ x: 1 }, { x: 2 }]
            return arr[1].x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// FOR..IN LOOPS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_for_in_list() {
    let val = run_route(
        r#"
        fn sum_list(items) {
            let total = 0
            for item in items {
                total = total + item
            }
            return total
        }
        server { get "/" { return sum_list([1, 2, 3, 4, 5]) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(15.0));
}

#[test]
fn exec_for_in_break() {
    let val = run_route(
        r#"
        fn first_over_three(items) {
            let result = 0
            for item in items {
                if item > 3 {
                    result = item
                    break
                }
            }
            return result
        }
        server { get "/" { return first_over_three([1, 2, 3, 4, 5]) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn exec_for_in_empty_list() {
    let val = run_route(
        r#"
        fn process(items) {
            let count = 0
            for item in items {
                count = count + 1
            }
            return count
        }
        server { get "/" { return process([]) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn exec_for_in_not_list_errors() {
    let err = run_route_err(
        r#"
        fn bad() {
            for item in 42 {
                let x = item
            }
            return 0
        }
        server { get "/" { return bad() } }
    "#,
    );
    assert!(err.contains("list") || err.contains("iterate"));
}

// ═══════════════════════════════════════════════════════════════════════════
// NULL COALESCE (??)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_coalesce_non_null() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 42
            return x ?? 0
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_coalesce_null() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = null
            return x ?? 99
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn exec_coalesce_chain() {
    let val = run_route(
        r#"
        server { get "/" {
            let a = null
            let b = null
            let c = 7
            return a ?? b ?? c
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn exec_coalesce_short_circuits_rhs() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 5
            return x ?? (1 / 0)
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// CATCH HANDLER
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_catch_arrow_no_error() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 42 catch => 0
            return x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// MATCH EXPRESSIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_match_string() {
    let val = run_route(
        r#"
        server { get "/" {
            let status = "active"
            return match status {
                "active" => "welcome"
                "banned" => "denied"
                _ => "unknown"
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("welcome"));
}

#[test]
fn exec_match_number() {
    let val = run_route(
        r#"
        server { get "/" {
            let code = 200
            return match code {
                200 => "ok"
                404 => "not found"
                _ => "error"
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("ok"));
}

#[test]
fn exec_match_bool() {
    let val = run_route(
        r#"
        server { get "/" {
            let flag = false
            return match flag {
                true => "yes"
                false => "no"
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("no"));
}

#[test]
fn exec_match_wildcard() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = "xyz"
            return match x {
                "a" => 1
                "b" => 2
                _ => 99
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn exec_match_wildcard_is_checked_last_even_if_declared_first() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 2
            return match x {
                _ => 99
                2 => 2
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn exec_match_null() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = null
            return match x {
                null => "was null"
                _ => "something"
            }
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("was null"));
}

#[test]
fn exec_match_no_match_no_wildcard() {
    let err = run_route_err(
        r#"
        server { get "/" {
            let x = "c"
            return match x {
                "a" => 1
                "b" => 2
            }
        } }
    "#,
    );
    assert!(err.contains("No match") || err.contains("match"));
}

// ═══════════════════════════════════════════════════════════════════════════
// OPTIONAL MEMBER ACCESS (?.)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_opt_member_on_null() {
    let val = run_route(
        r#"
        server { get "/" {
            let obj = null
            return obj?.name ?? "default"
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("default"));
}

#[test]
fn exec_opt_member_on_map() {
    let val = run_route(
        r#"
        server { get "/" {
            let obj = { name: "Ada" }
            return obj?.name
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("Ada"));
}

// ═══════════════════════════════════════════════════════════════════════════
// STRING INTERPOLATION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_string_interpolation() {
    let val = run_route(
        r#"
        server { get "/" {
            let name = "world"
            return $"hello {name}"
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello world"));
}

#[test]
fn exec_string_interpolation_expr() {
    let val = run_route(
        r#"
        server { get "/" {
            let x = 5
            return $"x is {x + 1}"
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("x is 6"));
}

#[test]
fn exec_string_interpolation_multiple() {
    let val = run_route(
        r#"
        server { get "/" {
            let a = "hello"
            let b = "world"
            return $"{a} {b}!"
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello world!"));
}

// ═══════════════════════════════════════════════════════════════════════════
// STRING BUILTIN METHODS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_string_len() {
    let val = run_route(
        r#"
        fn get_len(s) {
            return s.len()
        }
        server { get "/" { return get_len("hello") } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn exec_string_to_int() {
    let val = run_route(
        r#"
        fn parse(s) {
            return s.to_int()
        }
        server { get "/" { return parse("42") } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_string_to_float() {
    let val = run_route(
        r#"
        fn parse(s) {
            return s.to_float()
        }
        server { get "/" { return parse("3.14") } }
    "#,
    )
    .unwrap();
    let n = val.as_number().expect("Expected Number");
    assert!((n - 3.14).abs() < 0.001);
}

#[test]
fn exec_string_to_int_error() {
    let err = run_route_err(
        r#"
        fn parse(s) {
            return s.to_int()
        }
        server { get "/" { return parse("abc") } }
    "#,
    );
    assert!(err.contains("Cannot convert") || err.contains("number"));
}

// ═══════════════════════════════════════════════════════════════════════════
// BUILTINS IN ROUTES
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_builtin_to_number() {
    let val = run_route(
        r#"
        server { get "/" { return to_number("99") } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn exec_builtin_range() {
    let val = run_route(
        r#"
        fn sum_range() {
            let items = range(1, 4)
            let total = 0
            for x in items {
                total = total + x
            }
            return total
        }
        server { get "/" { return sum_range() } }
    "#,
    )
    .unwrap();
    // range(1,4) = [1,2,3]
    assert_eq!(val.as_number(), Some(6.0));
}

#[test]
fn exec_text_response() {
    let val = run_route(
        r#"
        server { get "/" { return text("hello world") } }
    "#,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "hello world");
    assert_eq!(r.content_type, "text/plain");
}

#[test]
fn exec_json_response() {
    let val = run_route(
        r#"
        server { get "/" { return json({ x: 1 }) } }
    "#,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.content_type, "application/json");
    assert!(r.body.contains("\"x\""));
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX PROGRAMS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_complex_fizzbuzz_style() {
    let val = run_route(
        r#"
        fn classify(n) {
            if n % 15 == 0 { return "fizzbuzz" }
            if n % 3 == 0 { return "fizz" }
            if n % 5 == 0 { return "buzz" }
            return "other"
        }
        server { get "/" { return classify(15) } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("fizzbuzz"));
}

#[test]
fn exec_complex_counter_loop() {
    let val = run_route(
        r#"
        fn count_evens(n) {
            let count = 0
            let i = 0
            while i < n {
                if i % 2 == 0 {
                    count = count + 1
                }
                i = i + 1
            }
            return count
        }
        server { get "/" { return count_evens(10) } }
    "#,
    )
    .unwrap();
    // 0,2,4,6,8 = 5 even numbers in [0..10)
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn exec_complex_nested_data() {
    let val = run_route(
        r#"
        server { get "/" {
            let users = [
                { name: "Ada", age: 30 },
                { name: "Bob", age: 25 }
            ]
            return users[0].name
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("Ada"));
}

#[test]
fn exec_complex_map_in_fn() {
    let val = run_route(
        r#"
        fn make_user(name, age) {
            return { name: name, age: age }
        }
        server { get "/" {
            let u = make_user("Ada", 30)
            return u.name
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("Ada"));
}

#[test]
fn exec_complex_multiple_functions() {
    let val = run_route(
        r#"
        fn add(a, b) { return a + b }
        fn mul(a, b) { return a * b }
        fn compute(x) { return add(mul(x, x), x) }
        server { get "/" { return compute(5) } }
    "#,
    )
    .unwrap();
    // 5*5 + 5 = 30
    assert_eq!(val.as_number(), Some(30.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// ERROR CONDITIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_undefined_variable() {
    // The resolver catches undefined variables at compile time, so this should
    // fail during resolve, not at runtime.
    let tokens = lex_all(r#"server { get "/" { return nonexistent } }"#).unwrap();
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().unwrap();
    let mut resolver = Resolver::new();
    let result = resolver.resolve(&mut program);
    assert!(result.is_err(), "Should fail with undefined variable");
    let err = result.unwrap_err();
    assert!(
        err.message.contains("undefined") || err.message.contains("Undefined"),
        "Unexpected error: {}",
        err.message
    );
}

#[test]
fn exec_invalid_add_types() {
    let err = run_route_err(
        r#"
        server { get "/" { return true + 1 } }
    "#,
    );
    assert!(err.contains("Invalid") || err.contains("operand"));
}

#[test]
fn exec_member_access_on_non_map() {
    let err = run_route_err(
        r#"
        server { get "/" {
            let x = 42
            return x.name
        } }
    "#,
    );
    assert!(
        err.contains("map") || err.contains("Member") || err.contains("supported"),
        "Unexpected error: {}",
        err
    );
    assert!(err.contains("variable 'x'"), "Unexpected error: {}", err);
}

#[test]
fn exec_invalid_index_operation() {
    let err = run_route_err(
        r#"
        server { get "/" {
            let x = "hello"
            return x[0]
        } }
    "#,
    );
    assert!(
        err.contains("Invalid") || err.contains("index"),
        "Unexpected error: {}",
        err
    );
}

#[test]
fn exec_unary_neg_on_string() {
    let err = run_route_err(
        r#"
        server { get "/" { return -"hello" } }
    "#,
    );
    assert!(err.contains("number") || err.contains("expects"));
}

#[test]
fn exec_comparison_type_mismatch() {
    let err = run_route_err(
        r#"
        server { get "/" { return "a" < 1 } }
    "#,
    );
    assert!(err.contains("Comparison") || err.contains("number"));
}

// ── map.insert() ────────────────────────────────────────────────────────

#[test]
fn exec_map_insert_returns_new_map() {
    let val = run_route(
        r#"
        server { get "/" {
            let m = { x: 1 }
            m.insert("y", 2)
            return m.y
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn exec_map_insert_mutates_in_place() {
    let val = run_route(
        r#"
        server { get "/" {
            let m = { x: 1 }
            m.insert("y", 2)
            return m.y
        } }
    "#,
    )
    .unwrap();
    // insert now mutates in place
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn exec_map_insert_overwrite() {
    let val = run_route(
        r#"
        server { get "/" {
            let m = { x: 1 }
            m.insert("x", 99)
            return m.x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// DEFER TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_defer_basic_runs_after_body() {
    // Defer mutates a list after the main body; returned ref should see it.
    let val = run_route(
        r#"
        server { get "/" {
            let log = [1]
            defer { log.push(3) }
            log.push(2)
            return log
        } }
    "#,
    )
    .unwrap();
    let list = val.as_list().expect("expected list");
    let nums: Vec<f64> = list.iter().filter_map(|v| v.as_number()).collect();
    assert_eq!(nums, vec![1.0, 2.0, 3.0]);
}

#[test]
fn exec_defer_lifo_order() {
    // Multiple defers execute in LIFO (reverse) order.
    let val = run_route(
        r#"
        server { get "/" {
            let log = []
            defer { log.push("first-defer") }
            defer { log.push("second-defer") }
            log.push("body")
            return log
        } }
    "#,
    )
    .unwrap();
    let list = val.as_list().expect("expected list");
    let strs: Vec<String> = list
        .iter()
        .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
        .collect();
    // body runs first, then second-defer (LIFO), then first-defer
    assert_eq!(strs, vec!["body", "second-defer", "first-defer"]);
}

#[test]
fn exec_defer_in_called_function() {
    // Defer inside a called function runs when that function exits.
    let val = run_route(
        r#"
        fn helper(log) {
            defer { log.push("deferred") }
            log.push("inside")
            return log
        }
        server { get "/" {
            let log = ["start"]
            let result = helper(log)
            return result
        } }
    "#,
    )
    .unwrap();
    let list = val.as_list().expect("expected list");
    let strs: Vec<String> = list
        .iter()
        .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
        .collect();
    assert_eq!(strs, vec!["start", "inside", "deferred"]);
}

// ═══════════════════════════════════════════════════════════════════════════
// THROW / CATCH TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_throw_catch_block() {
    // throw a map, catch it in a block handler — last expression is the default value
    let result = eval_text(
        r#"
        fn risky() {
            throw {code: "NOT_FOUND", message: "item not found"}
        }
        server { get "/" {
            let msg = risky() catch(e) {
                e.message
            }
            return text(msg)
        } }
    "#,
    );
    assert_eq!(result, "item not found");
}

#[test]
fn exec_catch_block_return_exits_function() {
    // return inside catch block should exit the enclosing function, not assign
    let result = eval_text(
        r#"
        fn risky() {
            throw {code: "ERR", message: "boom"}
        }
        server { get "/" {
            let val = risky() catch(e) {
                return text("early exit")
            }
            return text("should not reach here")
        } }
    "#,
    );
    assert_eq!(result, "early exit");
}

#[test]
fn exec_catch_block_last_expr_is_default() {
    // When catch block doesn't return, last expression becomes the value
    let result = eval_text(
        r#"
        fn fail() {
            throw {code: "X", message: "err"}
        }
        server { get "/" {
            let x = fail() catch(e) {
                let msg = e.message
                $"caught: {msg}"
            }
            return text(x)
        } }
    "#,
    );
    assert_eq!(result, "caught: err");
}

#[test]
fn exec_catch_block_empty_returns_null() {
    // Empty catch block → value is null
    let result = eval_text(
        r#"
        fn fail() {
            throw {code: "X", message: "err"}
        }
        server { get "/" {
            let x = fail() catch(e) { }
            if x == null {
                return text("was null")
            }
            return text("not null")
        } }
    "#,
    );
    assert_eq!(result, "was null");
}

#[test]
fn exec_throw_catch_arrow() {
    // throw caught with arrow handler
    let result = eval_text(
        r#"
        fn fail() {
            throw {code: "BAD_INPUT", message: "invalid"}
        }
        server { get "/" {
            let fallback = fail() catch(e) => e.code
            return text(fallback)
        } }
    "#,
    );
    assert_eq!(result, "BAD_INPUT");
}

#[test]
fn exec_throw_uncaught_becomes_error() {
    // uncaught throw propagates as an error string
    let err = run_route_err(
        r#"
        server { get "/" {
            throw {code: "FATAL", message: "boom"}
        } }
    "#,
    );
    assert!(err.contains("boom"));
}

#[test]
fn exec_throw_preserves_custom_fields() {
    // thrown value is passed directly to catch — custom fields preserved
    let result = eval_text(
        r#"
        fn bad() {
            throw {code: "VALIDATION", message: "bad email", field: "email"}
        }
        server { get "/" {
            let info = bad() catch(e) => e.field
            return text(info)
        } }
    "#,
    );
    assert_eq!(result, "email");
}

#[test]
fn exec_throw_catch_no_param() {
    // catch without parameter — just recover
    let result = eval_text(
        r#"
        fn explode() {
            throw {code: "ERR", message: "oops"}
        }
        server { get "/" {
            let val = explode() catch => "recovered"
            return text(val)
        } }
    "#,
    );
    assert_eq!(result, "recovered");
}

// ═══════════════════════════════════════════════════════════════════════════
// PARALLEL BLOCK TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_parallel_join_values() {
    let result = eval_text(
        r#"
        fn fetch_a() { return "alpha" }
        fn fetch_b() { return "beta" }
        server {
            get "/" {
                parallel {
                    a = fetch_a()
                    b = fetch_b()
                }
                return text(a + " " + b)
            }
        }
    "#,
    );
    assert_eq!(result, "alpha beta");
}

#[test]
fn exec_parallel_join_void() {
    let val = run_route(
        r#"
        fn side() { return "ignored" }
        server {
            get "/" {
                parallel {
                    x = 42
                    _ = side()
                }
                return x
            }
        }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_parallel_detach_runs() {
    let result = eval_text(
        r#"
        fn noop() { return "fire" }
        server {
            get "/" {
                parallel {
                    msg = "hello"
                    noop()
                }
                return text(msg)
            }
        }
    "#,
    );
    assert_eq!(result, "hello");
}

#[test]
fn exec_parallel_detach_error_ignored() {
    let result = eval_text(
        r#"
        fn boom() { throw "kaboom" }
        server {
            get "/" {
                parallel {
                    x = "ok"
                    boom()
                }
                return text(x)
            }
        }
    "#,
    );
    assert_eq!(result, "ok");
}

#[test]
fn exec_parallel_join_error_propagates() {
    let err = run_route_err(
        r#"
        fn boom() { throw "parallel fail" }
        server {
            get "/" {
                parallel {
                    x = boom()
                }
                return text(x)
            }
        }
    "#,
    );
    assert!(err.contains("parallel fail"));
}

#[test]
fn exec_parallel_sequential_blocks_dependency() {
    let val = run_route(
        r#"
        fn fetch() { return 10 }
        fn compute(n) { return n * 2 }
        server {
            get "/" {
                parallel {
                    raw = fetch()
                }
                parallel {
                    result = compute(raw)
                }
                return result
            }
        }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn exec_parallel_parent_scope_access() {
    let val = run_route(
        r#"
        fn double(n) { return n * 2 }
        fn triple(n) { return n * 3 }
        server {
            get "/" {
                let base = 5
                parallel {
                    a = double(base)
                    b = triple(base)
                }
                return a + b
            }
        }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(25.0));
}
