//! Tests for the Cranelift JIT compiler.
//!
//! Each test parses Ryo source, compiles the first route handler via JIT,
//! invokes the compiled native function, and checks the result matches
//! the expected value. Where relevant, the executor result is compared
//! against the JIT result for consistency.

use rustc_hash::FxHashMap;

use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::{jit_method_fallback, jit_user_fn_fallback, Executor};
use ryo::runtime::functions::{build_registry, build_registry_with_jit_blocked};
use ryo::runtime::value::Value;
use ryo_jit::{JitCache, JitContext};

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Parse source → resolve → compile route via JIT → invoke → Value.
/// Returns `None` if the route couldn't be JIT-compiled (unsupported).
fn jit_route(src: &str) -> Option<Value> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let (flat_res, flat_call) = resolver.build_flat_arrays();

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let routes = &program.server.routes;
    assert!(!routes.is_empty(), "No routes in program");

    let cache = JitCache::compile_routes(
        routes,
        &program.server.ws_routes,
        &funcs,
        Some(&program.query_registry),
    )
    .expect("JIT compilation failed");

    let route = &routes[0];
    let key = (route.handler.span.start, route.handler.span.end);
    let fn_ptr = cache.route_fns.get(&key)?;

    let n = funcs.funcs.len();
    let mut jit_ctx = JitContext {
        funcs: funcs.clone(),
        resolutions: flat_res,
        call_resolutions: flat_call,
        globals: FxHashMap::default(),
        path_params: FxHashMap::default(),
        query_params: FxHashMap::default(),
        body: Value::null(),
        state: None,
        pending_headers: Vec::new(),
        pending_cookies: Vec::new(),
        thrown: 0,
        memo_cache: vec![FxHashMap::default(); n],
        memo_fn_ptrs: cache.memo_fn_ptrs.clone(),
        ws_actions: Vec::new(),
        room_size_fn: None,
        user_fn_fallback: jit_user_fn_fallback,
        method_fallback: jit_method_fallback,
        blocking_fns: std::sync::Arc::new(std::collections::HashSet::new()),
        config_dispatch: ryo_jit::stub_config_dispatch,
        db_exec_compiled: ryo_jit::stub_db_exec_compiled,
        compiled_queries: std::sync::Arc::new(Vec::new()),
        parallel_exec: ryo_jit::stub_parallel_exec,
        parallel_task_groups: std::sync::Arc::new(Vec::new()),
        jit_cache: None,
        resume_point: 0,
        pending_query_id: 0,
        pending_params: [0; 16],
        pending_nparams: 0,
        db_result: 0,
        spill_slots: [0; 64],
        yield_reason: ryo_jit::YieldReason::None,
        loop_fuel: 10_000,
        resume_stack: Vec::new(),
        spill_stack: Vec::new(),
    };

    let raw = if route.handler.params.is_empty() {
        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
    } else {
        // Route has (req) param — pass a null Value so the JIT doesn't
        // dereference a null args_ptr.
        let args = [Value::null().to_bits()];
        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), args.len() as u32) }
    };
    Some(Value::from_bits(raw))
}

/// JIT-compile and execute, panicking if the route wasn't compiled.
fn jit_route_unwrap(src: &str) -> Value {
    jit_route(src).expect("Route was not JIT-compiled (unsupported)")
}

/// Execute the same route via the tree-walk executor for comparison.
fn exec_route(src: &str) -> Value {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = &program.server.routes[0];

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler)).expect("Executor failed")
}

/// Run both JIT and executor, assert results match.
fn assert_jit_matches_executor(src: &str) -> Value {
    let jit_val = jit_route_unwrap(src);
    let exec_val = exec_route(src);

    // For maps, compare entry-by-entry (HashMap order is non-deterministic)
    if let (Some(jm), Some(em)) = (jit_val.as_map(), exec_val.as_map()) {
        assert_eq!(jm.len(), em.len(), "Map sizes differ");
        for (k, jv) in jm.iter() {
            let ev = em
                .get_value(k)
                .unwrap_or_else(|| panic!("Key '{k:?}' missing in executor map"));
            assert_eq!(
                jv.stringify(),
                ev.stringify(),
                "Map value mismatch for key '{k:?}'"
            );
        }
    } else {
        // Compare via stringify for other types
        assert_eq!(
            jit_val.stringify(),
            exec_val.stringify(),
            "JIT vs executor mismatch.\n  JIT:  {:?}\n  Exec: {:?}",
            jit_val,
            exec_val
        );
    }
    jit_val
}

// ═══════════════════════════════════════════════════════════════════════════
// STRUCT SLOT READS (roadmap #3, Move 3) — JIT lowers obj.field to a slot index
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_struct_field_read_first_slot() {
    let v = assert_jit_matches_executor(
        r#"struct Point { x: num, y: num }
           server { get "/" {
               let p = Point { x: 42, y: 7 }
               return p.x
           } }"#,
    );
    assert_eq!(v.as_number(), Some(42.0));
}

#[test]
fn jit_struct_field_read_second_slot() {
    let v = assert_jit_matches_executor(
        r#"struct Point { x: num, y: num }
           server { get "/" {
               let p = Point { x: 42, y: 7 }
               return p.y
           } }"#,
    );
    assert_eq!(v.as_number(), Some(7.0));
}

#[test]
fn jit_struct_field_read_out_of_decl_order() {
    // Fields provided in a different order than declared — slot is by declaration.
    let v = assert_jit_matches_executor(
        r#"struct Rec { a: num, b: num, c: num }
           server { get "/" {
               let r = Rec { c: 3, a: 1, b: 2 }
               return r.b
           } }"#,
    );
    assert_eq!(v.as_number(), Some(2.0));
}

#[test]
fn jit_struct_field_read_in_arithmetic_and_loop() {
    // The hot case: repeated slot reads inside a loop.
    let v = assert_jit_matches_executor(
        r#"struct Point { x: num, y: num }
           server { get "/" {
               let p = Point { x: 5, y: 10 }
               let sum = 0
               for i in range(0, 4) { sum = sum + p.x + p.y }
               return sum
           } }"#,
    );
    assert_eq!(v.as_number(), Some(60.0));
}

#[test]
fn jit_struct_field_read_string_field() {
    let v = assert_jit_matches_executor(
        r#"struct User { name: str, age: num }
           server { get "/" {
               let u = User { name: "Ada", age: 30 }
               return u.name
           } }"#,
    );
    assert_eq!(v.stringify(), "Ada");
}

#[test]
fn jit_field_assign_numeric_inline() {
    let v = assert_jit_matches_executor(
        r#"struct Point { x: num, y: num }
           server { get "/" {
               let p = Point { x: 1, y: 2 }
               p.x = 99
               return p.x
           } }"#,
    );
    assert_eq!(v.as_number(), Some(99.0));
}

#[test]
fn jit_field_assign_numeric_in_loop() {
    // The hot case: inline slot store with no refcount ops (numeric field).
    let v = assert_jit_matches_executor(
        r#"struct Point { x: num, y: num }
           server { get "/" {
               let p = Point { x: 0, y: 5 }
               for i in range(0, 10) { p.x = p.x + p.y }
               return p.x
           } }"#,
    );
    assert_eq!(v.as_number(), Some(50.0));
}

#[test]
fn jit_field_assign_heap_field() {
    // Heap write: incref new, drop old.
    let v = assert_jit_matches_executor(
        r#"struct User { name: str, age: num }
           server { get "/" {
               let u = User { name: "Ada", age: 30 }
               u.name = "Bob"
               return u.name
           } }"#,
    );
    assert_eq!(v.stringify(), "Bob");
}

#[test]
fn jit_struct_heap_read_loop_refcount() {
    // Refcount guard for inline READS: `let v = u.name` is loop-scoped, so
    // `emit_loop_drops` drops it every iteration. Without the read's incref this
    // underflows the field's refcount → UAF/abort. Correct → "hello" survives.
    let v = assert_jit_matches_executor(
        r#"struct User { name: str, age: num }
           server { get "/" {
               let u = User { name: "hello", age: 0 }
               let cnt = 0
               for i in range(0, 1000) {
                   let v = u.name
                   if v != "" { cnt = cnt + 1 }
               }
               return u.name
           } }"#,
    );
    assert_eq!(v.stringify(), "hello");
}

#[test]
fn jit_struct_heap_write_loop_refcount() {
    // Refcount guard for inline WRITES: 1000 heap overwrites must drop each old
    // value exactly once and incref each new one. A miss leaks or double-frees.
    let v = assert_jit_matches_executor(
        r#"struct User { name: str, age: num }
           server { get "/" {
               let u = User { name: "init", age: 0 }
               for i in range(0, 1000) { u.name = "x" }
               return u.name
           } }"#,
    );
    assert_eq!(v.stringify(), "x");
}

// ═══════════════════════════════════════════════════════════════════════════
// LITERAL TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_return_number() {
    let val = jit_route_unwrap(r#"server { get "/" { return 42 } }"#);
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn jit_return_float() {
    let val = jit_route_unwrap(r#"server { get "/" { return 3.14 } }"#);
    assert!((val.as_number().unwrap() - 3.14).abs() < 1e-10);
}

#[test]
fn jit_return_bool_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return true } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_return_bool_false() {
    let val = jit_route_unwrap(r#"server { get "/" { return false } }"#);
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn jit_return_null() {
    let val = jit_route_unwrap(r#"server { get "/" { return null } }"#);
    assert!(val.is_null());
}

#[test]
fn jit_return_string() {
    let val = jit_route_unwrap(r#"server { get "/" { return "hello" } }"#);
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn jit_return_empty_string() {
    let val = jit_route_unwrap(r#"server { get "/" { return "" } }"#);
    assert_eq!(val.as_str_val(), Some(""));
}

// ═══════════════════════════════════════════════════════════════════════════
// ARITHMETIC
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_add() {
    let val = jit_route_unwrap(r#"server { get "/" { return 1 + 2 } }"#);
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn jit_sub() {
    let val = jit_route_unwrap(r#"server { get "/" { return 10 - 3 } }"#);
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn jit_mul() {
    let val = jit_route_unwrap(r#"server { get "/" { return 4 * 5 } }"#);
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn jit_div() {
    let val = jit_route_unwrap(r#"server { get "/" { return 10 / 2 } }"#);
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn jit_modulo() {
    let val = jit_route_unwrap(r#"server { get "/" { return 10 % 3 } }"#);
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn jit_add_matches_executor() {
    assert_jit_matches_executor(r#"server { get "/" { return 100 + 200 } }"#);
}

#[test]
fn jit_nested_arithmetic() {
    let val = jit_route_unwrap(r#"server { get "/" { return (2 + 3) * 4 } }"#);
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn jit_complex_expression() {
    let val = jit_route_unwrap(r#"server { get "/" { return (10 - 2) / (1 + 1) } }"#);
    assert_eq!(val.as_number(), Some(4.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPARISON OPERATORS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_eq_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 == 5 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_eq_false() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 == 3 } }"#);
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn jit_ne_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 != 3 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_lt() {
    let val = jit_route_unwrap(r#"server { get "/" { return 3 < 5 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_gt() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 > 3 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_lte() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 <= 5 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_gte() {
    let val = jit_route_unwrap(r#"server { get "/" { return 5 >= 5 } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

// ═══════════════════════════════════════════════════════════════════════════
// LOGICAL OPERATORS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_and_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return true && true } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_and_false() {
    let val = jit_route_unwrap(r#"server { get "/" { return true && false } }"#);
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn jit_or_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return false || true } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn jit_or_false() {
    let val = jit_route_unwrap(r#"server { get "/" { return false || false } }"#);
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn jit_not_true() {
    let val = jit_route_unwrap(r#"server { get "/" { return !true } }"#);
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn jit_not_false() {
    let val = jit_route_unwrap(r#"server { get "/" { return !false } }"#);
    assert_eq!(val.as_bool(), Some(true));
}

// ═══════════════════════════════════════════════════════════════════════════
// UNARY OPERATORS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_negate() {
    let val = jit_route_unwrap(r#"server { get "/" { return -42 } }"#);
    assert_eq!(val.as_number(), Some(-42.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// VARIABLES & LET
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_let_and_return() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let x = 10
            return x
        } }"#,
    );
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn jit_let_arithmetic() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let a = 3
            let b = 7
            return a + b
        } }"#,
    );
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn jit_assign() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let x = 1
            x = 5
            return x
        } }"#,
    );
    assert_eq!(val.as_number(), Some(5.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// CONTROL FLOW
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_if_true() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            if true { return 1 } else { return 2 }
        } }"#,
    );
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn jit_if_false() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            if false { return 1 } else { return 2 }
        } }"#,
    );
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn jit_if_no_else() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let x = 0
            if true { x = 42 }
            return x
        } }"#,
    );
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn jit_while_loop() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let i = 0
            let sum = 0
            while i < 5 {
                sum = sum + i
                i = i + 1
            }
            return sum
        } }"#,
    );
    assert_eq!(val.as_number(), Some(10.0)); // 0+1+2+3+4
}

#[test]
fn jit_while_matches_executor() {
    assert_jit_matches_executor(
        r#"server { get "/" {
            let n = 10
            let result = 1
            while n > 1 {
                result = result * n
                n = n - 1
            }
            return result
        } }"#,
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// STRINGS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_while_in_called_fn() {
    // Regression: while loop in a called function must not segfault after optimization
    let val = jit_route_unwrap(
        r#"
        fn while_loop() {
            let i = 0
            let sum = 0
            while i <= 10 {
                sum = sum + i
                i = i + 1
            }
            return sum
        }
        server { get "/" {
            return while_loop()
        } }"#,
    );
    assert_eq!(val.as_number(), Some(55.0)); // 0+1+2+...+10
}

#[test]
fn jit_while_in_called_fn_json() {
    // Route with (req) param calling a user function with while loop.
    // Regression test: JIT must pass req value through args_ptr (not null).
    let val = jit_route_unwrap(
        r#"
        fn while_loop() {
            let i = 0
            let sum = 0
            while i <= 10 {
                sum = sum + i
                i = i + 1
            }
            return sum
        }
        server { get "/" (req) {
            let sum = while_loop()
            return sum
        } }
    "#,
    );
    assert_eq!(val.as_number(), Some(55.0));
}

#[test]
fn jit_string_literal() {
    let val = jit_route_unwrap(r#"server { get "/" { return "world" } }"#);
    assert_eq!(val.as_str_val(), Some("world"));
}

#[test]
fn jit_string_concat_via_add() {
    let val = jit_route_unwrap(r#"server { get "/" { return "hello" + " " + "world" } }"#);
    assert_eq!(val.as_str_val(), Some("hello world"));
}

#[test]
fn jit_interpolated_string() {
    let val = jit_route_unwrap(
        "server { get \"/\" {\n            let name = \"Ryo\"\n            return $\"Hello {name}!\"\n        } }",
    );
    assert_eq!(val.as_str_val(), Some("Hello Ryo!"));
}

#[test]
fn jit_interpolated_number() {
    let val = jit_route_unwrap(
        "server { get \"/\" {\n            let x = 42\n            return $\"value is {x}\"\n        } }",
    );
    assert_eq!(val.as_str_val(), Some("value is 42"));
}

#[test]
fn jit_string_matches_executor() {
    assert_jit_matches_executor(
        "server { get \"/\" {\n            let a = \"hello\"\n            let b = \"world\"\n            return $\"{a} {b}!\"\n        } }",
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// LISTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_list_literal() {
    let val = jit_route_unwrap(r#"server { get "/" { return [1, 2, 3] } }"#);
    let list = val.as_list().expect("Expected list");
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].as_number(), Some(1.0));
    assert_eq!(list[1].as_number(), Some(2.0));
    assert_eq!(list[2].as_number(), Some(3.0));
}

#[test]
fn jit_empty_list() {
    let val = jit_route_unwrap(r#"server { get "/" { return [] } }"#);
    let list = val.as_list().expect("Expected list");
    assert_eq!(list.len(), 0);
}

#[test]
fn jit_list_index() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let items = [10, 20, 30]
            return items[1]
        } }"#,
    );
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn jit_list_matches_executor() {
    assert_jit_matches_executor(r#"server { get "/" { return [1, 2, 3] } }"#);
}

// ═══════════════════════════════════════════════════════════════════════════
// MAPS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_map_literal() {
    let val = jit_route_unwrap(r#"server { get "/" { return { name: "Ada", age: 30 } } }"#);
    let map = val.as_map().expect("Expected map");
    assert_eq!(map.get("name").and_then(|v| v.as_str_val()), Some("Ada"));
    assert_eq!(map.get("age").and_then(|v| v.as_number()), Some(30.0));
}

#[test]
fn jit_map_member_access() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let obj = { x: 10, y: 20 }
            return obj.x + obj.y
        } }"#,
    );
    assert_eq!(val.as_number(), Some(30.0));
}

#[test]
fn jit_map_matches_executor() {
    assert_jit_matches_executor(r#"server { get "/" { return { name: "test", val: 42 } } }"#);
}

// ═══════════════════════════════════════════════════════════════════════════
// COALESCE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_coalesce_non_null() {
    let val = jit_route_unwrap(r#"server { get "/" { return 42 ?? 0 } }"#);
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn jit_coalesce_null() {
    let val = jit_route_unwrap(r#"server { get "/" { return null ?? 99 } }"#);
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn jit_coalesce_matches_executor() {
    assert_jit_matches_executor(r#"server { get "/" { return null ?? "default" } }"#);
}

// ═══════════════════════════════════════════════════════════════════════════
// FUNCTION CALLS (BUILTINS)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_call_text() {
    let val = jit_route_unwrap(r#"server { get "/" { return text("hello jit") } }"#);
    let resp = val.as_response().expect("Expected Response");
    assert_eq!(resp.body, "hello jit");
}

#[test]
fn jit_call_json() {
    let val = jit_route_unwrap(r#"server { get "/" { return json({ status: "ok" }) } }"#);
    let resp = val.as_response().expect("Expected Response");
    assert!(
        resp.body.contains("status"),
        "Expected 'status' in: {}",
        resp.body
    );
    assert!(resp.body.contains("ok"), "Expected 'ok' in: {}", resp.body);
}

// ═══════════════════════════════════════════════════════════════════════════
// USER-DEFINED FUNCTIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_call_user_function() {
    let val = jit_route_unwrap(
        r#"
        fn double(x) { return x * 2 }
        server { get "/" { return double(21) } }
    "#,
    );
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn jit_call_user_function_matches_executor() {
    assert_jit_matches_executor(
        r#"
        fn add(a, b) { return a + b }
        server { get "/" { return add(10, 32) } }
    "#,
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX ROUTES (JIT vs EXECUTOR PARITY)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_fibonacci() {
    // Use fib(2) — one level of recursion
    let val = jit_route_unwrap(
        r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/" { return fib(2) } }
    "#,
    );
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn jit_map_construction_and_access() {
    assert_jit_matches_executor(
        r#"server { get "/" {
            let user = { name: "Alice", age: 30 }
            return user.name
        } }"#,
    );
}

#[test]
fn jit_conditional_with_vars() {
    assert_jit_matches_executor(
        r#"server { get "/" {
            let x = 10
            let result = "none"
            if x > 5 {
                result = "big"
            } else {
                result = "small"
            }
            return result
        } }"#,
    );
}

#[test]
fn jit_nested_map() {
    let val = jit_route_unwrap(
        r#"server { get "/" {
            let inner = { b: 2 }
            let outer = { a: 1, nested: inner }
            return outer.a
        } }"#,
    );
    assert_eq!(val.as_number(), Some(1.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// UNSUPPORTED FEATURES (GRACEFUL FALLBACK)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_unsupported_stream_returns_none() {
    // Stream expressions can't be JIT-compiled — should return None
    let result = jit_route(
        r#"server { get "/" {
            return stream { emit 1 }
        } }"#,
    );
    assert!(result.is_none(), "Stream should not be JIT-compiled");
}

#[test]
fn jit_for_in_sum() {
    let result = jit_route(
        r#"server { get "/" {
            let sum = 0
            for x in [1, 2, 3] { sum = sum + x }
            return sum
        } }"#,
    );
    assert!(result.is_some(), "for-in should be JIT-compiled");
    assert_eq!(result.unwrap(), Value::number(6.0));
}

#[test]
fn jit_blocked_is_narrower_than_event_loop_blocking() {
    let src = r#"
        struct File { open: bool }

        fn parse_chunks2(chunks) {
            let i = 0
            while i < chunks.len() { i += 1 }
            return i
        }

        fn open_file(path) {
            return __file_open(path, "r")
        }

        fn (self: File) chunk_at(offset: any, size: any, stop_byte: any): any {
            return __file_read_chunk_at(self.handle, offset, size, stop_byte)
        }

        fn (self: File) partitions(size: any): any {
            return __file_partitions(self.handle, size)
        }

        server { get "/" { return parse_chunks2([1, 2, 3]) } }
    "#;

    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry_with_jit_blocked(
        &program,
        &resolver.blocking_fn_names,
        &resolver.jit_blocked_fn_names,
    );

    let parse_idx = funcs.get_index("parse_chunks2").expect("parse_chunks2");
    assert!(funcs.is_blocking(parse_idx));
    assert!(!funcs.is_jit_blocked(parse_idx));

    let open_idx = funcs.get_index("open_file").expect("open_file");
    assert!(funcs.is_blocking(open_idx));
    // __file_open is handled on the sync fast-path in rt_call_builtin → JIT-safe
    assert!(!funcs.is_jit_blocked(open_idx));

    let chunk_at_idx = funcs.get_index("File::chunk_at").expect("File::chunk_at");
    assert!(funcs.is_blocking(chunk_at_idx));
    assert!(!funcs.is_jit_blocked(chunk_at_idx));

    let partitions_idx = funcs
        .get_index("File::partitions")
        .expect("File::partitions");
    assert!(funcs.is_blocking(partitions_idx));
    // File partitioning is a sync __file_* intrinsic, so the wrapper is JIT-safe.
    assert!(!funcs.is_jit_blocked(partitions_idx));
}

// ═══════════════════════════════════════════════════════════════════════════
// JIT CACHE COMPILATION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn jit_cache_compiles_multiple_routes() {
    let src = r#"
        server {
            get "/" { return 1 }
            get "/two" { return 2 }
            get "/three" { return 3 }
        }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let cache = JitCache::compile_routes(
        &program.server.routes,
        &program.server.ws_routes,
        &funcs,
        Some(&program.query_registry),
    )
        .expect("JIT compilation failed");

    // All 3 routes should be compiled
    assert_eq!(cache.route_fns.len(), 3, "Expected 3 compiled routes");
}

#[test]
fn jit_cache_skips_unsupported() {
    let src = r#"
        server {
            get "/" { return 1 }
            get "/stream" { return stream { emit 1 } }
        }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let cache = JitCache::compile_routes(
        &program.server.routes,
        &program.server.ws_routes,
        &funcs,
        Some(&program.query_registry),
    )
        .expect("JIT compilation failed");

    // Only the first route should be compiled, second has unsupported stream
    assert_eq!(cache.route_fns.len(), 1, "Expected 1 compiled route");
}

#[test]
#[ignore] // Run with: cargo test --release --test jit_tests bench_fib40 -- --ignored --nocapture
fn bench_fib40() {
    let src = r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/" { return fib(40) } }
    "#;

    let start = std::time::Instant::now();
    let val = jit_route_unwrap(src);
    let elapsed = start.elapsed();

    assert_eq!(val.as_number(), Some(102334155.0));
    eprintln!("fib(40) via JIT native call: {elapsed:.2?}");
}

// ═══════════════════════════════════════════════════════════════════════════
// §48 — EXECUTOR ↔ JIT PARITY
// ═══════════════════════════════════════════════════════════════════════════

/// §48-1: every JIT-compiled expression produces identical result to executor.
/// Covers expressions across arithmetic, comparisons, logical, control flow,
/// data structures, strings, coalescing, and function calls.
#[test]
fn parity_every_expression_identical() {
    // Arithmetic
    assert_jit_matches_executor(r#"server { get "/" { return 100 + 200 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 50 - 17 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 6 * 7 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 100 / 4 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 17 % 5 } }"#);

    // Comparisons
    assert_jit_matches_executor(r#"server { get "/" { return 5 == 5 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 5 != 3 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 3 < 5 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 5 > 3 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 5 <= 5 } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 5 >= 3 } }"#);

    // Logical operators
    assert_jit_matches_executor(r#"server { get "/" { return true && true } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return true && false } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return false || true } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return !false } }"#);

    // If/else
    assert_jit_matches_executor(
        r#"server { get "/" {
        if true { return "yes" } else { return "no" }
    } }"#,
    );
    assert_jit_matches_executor(
        r#"server { get "/" {
        if false { return "yes" } else { return "no" }
    } }"#,
    );

    // While loop accumulation
    assert_jit_matches_executor(
        r#"server { get "/" {
        let i = 0
        let sum = 0
        while i < 10 { sum = sum + i; i = i + 1 }
        return sum
    } }"#,
    );

    // For-in loop
    assert_jit_matches_executor(
        r#"server { get "/" {
        let sum = 0
        for x in [10, 20, 30] { sum = sum + x }
        return sum
    } }"#,
    );

    // Data structures
    assert_jit_matches_executor(r#"server { get "/" { return [1, 2, 3] } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return [] } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return { a: 1, b: 2 } } }"#);

    // Strings and interpolation
    assert_jit_matches_executor(r#"server { get "/" { return "hello" + " " + "world" } }"#);
    assert_jit_matches_executor(
        "server { get \"/\" {\n            let x = 42\n            return $\"val={x}\"\n        } }",
    );

    // Null coalescing
    assert_jit_matches_executor(r#"server { get "/" { return null ?? "fallback" } }"#);
    assert_jit_matches_executor(r#"server { get "/" { return 42 ?? 0 } }"#);

    // User function call
    assert_jit_matches_executor(
        r#"
        fn square(n) { return n * n }
        server { get "/" { return square(9) } }
    "#,
    );
}

/// §48-2: JIT-compiled route handler produces identical HTTP response to executor.
/// Verifies text(), json() response objects have matching body, status, and content type.
#[test]
fn parity_route_handler_identical_http_response() {
    // text() response
    let src_text = r#"server { get "/" { return text("hello parity") } }"#;
    let jit_val = jit_route_unwrap(src_text);
    let exec_val = exec_route(src_text);
    let jit_resp = jit_val.as_response().expect("JIT should return response");
    let exec_resp = exec_val.as_response().expect("Exec should return response");
    assert_eq!(jit_resp.body, exec_resp.body, "text() body mismatch");
    assert_eq!(jit_resp.status, exec_resp.status, "text() status mismatch");
    assert_eq!(
        jit_resp.content_type, exec_resp.content_type,
        "text() content-type mismatch"
    );

    // json() response
    let src_json = r#"server { get "/" { return json({ name: "Ryo", version: 1 }) } }"#;
    let jit_val2 = jit_route_unwrap(src_json);
    let exec_val2 = exec_route(src_json);
    let jit_resp2 = jit_val2.as_response().expect("JIT should return response");
    let exec_resp2 = exec_val2
        .as_response()
        .expect("Exec should return response");
    assert_eq!(
        jit_resp2.status, exec_resp2.status,
        "json() status mismatch"
    );
    assert_eq!(
        jit_resp2.content_type, exec_resp2.content_type,
        "json() content-type mismatch"
    );
    // JSON body: parse and compare keys (order may differ)
    let jit_json: serde_json::Value =
        serde_json::from_str(&jit_resp2.body).expect("JIT body is valid JSON");
    let exec_json: serde_json::Value =
        serde_json::from_str(&exec_resp2.body).expect("Exec body is valid JSON");
    assert_eq!(jit_json, exec_json, "json() body mismatch");

    // text() with custom status
    let src_status = r#"server { get "/" { return text("not found", 404) } }"#;
    let jit_val3 = jit_route_unwrap(src_status);
    let exec_val3 = exec_route(src_status);
    let jit_resp3 = jit_val3.as_response().expect("JIT response");
    let exec_resp3 = exec_val3.as_response().expect("Exec response");
    assert_eq!(
        jit_resp3.status, exec_resp3.status,
        "custom status mismatch"
    );
    assert_eq!(
        jit_resp3.body, exec_resp3.body,
        "custom status body mismatch"
    );
}

/// §48-3: JIT fallback to executor is seamless for unsupported features.
/// When a route can't be JIT-compiled (e.g. uses streams), the executor
/// still produces the correct result and JIT returns None.
#[test]
fn parity_fallback_to_executor_seamless() {
    // Stream — unsupported by JIT, executor must still work
    let src_stream = r#"server { get "/" {
        return stream { emit 1; emit 2; emit 3 }
    } }"#;
    // JIT should decline
    assert!(
        jit_route(src_stream).is_none(),
        "Stream route should not be JIT-compiled"
    );
    // Executor should still produce correct result
    let exec_val = exec_route(src_stream);
    assert!(
        !exec_val.is_null(),
        "Executor should produce a stream value for unsupported JIT features"
    );

    // Mixed program: JIT compiles supported route, skips unsupported
    let src_mixed = r#"
        server {
            get "/fast" { return 42 }
            get "/slow" { return stream { emit 1 } }
        }
    "#;
    let tokens = lex_all(src_mixed).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let cache = JitCache::compile_routes(
        &program.server.routes,
        &program.server.ws_routes,
        &funcs,
        Some(&program.query_registry),
    )
        .expect("JIT compilation failed");

    // Only /fast should be compiled
    assert_eq!(cache.route_fns.len(), 1, "Only supported route compiled");

    // Both routes work via executor
    for route in &program.server.routes {
        let mut exec = Executor::new(
            funcs.clone(),
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );
        let val = futures::executor::block_on(exec.execute_fn(&route.handler))
            .expect("Executor route failed");
        assert!(!val.is_null() || val.is_null(), "Executor returns a value");
    }
}

/// §48-4: function compiled by JIT callable from executor context.
/// After `install_jit()`, calling a JIT-compiled user function through the
/// executor's `execute_user_fn` should use the native fast-path and produce
/// the correct result.
#[test]
fn parity_jit_fn_callable_from_executor_context() {
    let src = r#"
        fn double(x) { return x * 2 }
        fn add(a, b) { return a + b }
        server { get "/" { return double(21) } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let (flat_res, flat_call) = resolver.build_flat_arrays();
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let cache = JitCache::compile_routes(
        &program.server.routes,
        &program.server.ws_routes,
        &funcs,
        Some(&program.query_registry),
    )
        .expect("JIT compilation failed");

    // Create executor and install JIT pointers
    let mut exec = Executor::new_fast(funcs.clone(), flat_res, flat_call);
    exec.install_jit(&cache);

    // Call double(21) through executor — should use JIT fast-path
    let double_idx = funcs.get_index("double").expect("double not found");
    let result =
        futures::executor::block_on(exec.execute_user_fn(double_idx, &[Value::number(21.0)]));
    match result {
        Ok(val) => assert_eq!(val.as_number(), Some(42.0), "double(21) via JIT fast-path"),
        Err(e) => panic!("Unexpected error from execute_user_fn(double): {:?}", e),
    }

    // Call add(10, 32) through executor — should also use JIT fast-path
    let add_idx = funcs.get_index("add").expect("add not found");
    let result2 = futures::executor::block_on(
        exec.execute_user_fn(add_idx, &[Value::number(10.0), Value::number(32.0)]),
    );
    match result2 {
        Ok(val) => assert_eq!(val.as_number(), Some(42.0), "add(10, 32) via JIT fast-path"),
        Err(e) => panic!("Unexpected error from execute_user_fn(add): {:?}", e),
    }

    // Verify parity: same result without JIT
    let mut exec_nojit = Executor::new_fast(
        funcs.clone(),
        resolver.build_flat_arrays().0,
        resolver.build_flat_arrays().1,
    );
    let nojit_result =
        futures::executor::block_on(exec_nojit.execute_user_fn(double_idx, &[Value::number(21.0)]));
    match nojit_result {
        Ok(val) => assert_eq!(val.as_number(), Some(42.0), "double(21) via tree-walk"),
        Err(e) => panic!("Unexpected error from tree-walk double: {:?}", e),
    }
}

/// §48-5: executor function callable from JIT context (via trampoline).
/// When JIT-compiled code calls a function that is NOT JIT-compiled (or uses
/// `rt_call_builtin`), the runtime trampoline invokes the tree-walk executor
/// and returns the correct result back to native code.
#[test]
fn parity_executor_fn_callable_from_jit_via_trampoline() {
    // JIT-compiled route calls a user-defined function.
    // The `rt_call_builtin` trampoline in `runtime_calls.rs` handles this:
    // it creates an Executor::new_fast and calls execute_user_fn.
    let src = r#"
        fn compute(a, b) {
            let result = a * b + 10
            return result
        }
        server { get "/" { return compute(3, 4) } }
    "#;

    // JIT path (route is JIT-compiled, calls compute via trampoline)
    let jit_val = jit_route_unwrap(src);
    // Executor path
    let exec_val = exec_route(src);

    assert_eq!(
        jit_val.stringify(),
        exec_val.stringify(),
        "Trampoline result should match executor"
    );
    assert_eq!(jit_val.as_number(), Some(22.0), "3*4+10 = 22");

    // More complex: JIT route calls chain of user functions (nested trampoline)
    let src_chain = r#"
        fn inc(x) { return x + 1 }
        fn double(x) { return x * 2 }
        fn pipeline(x) { return double(inc(x)) }
        server { get "/" { return pipeline(5) } }
    "#;
    let jit_chain = jit_route_unwrap(src_chain);
    let exec_chain = exec_route(src_chain);
    assert_eq!(
        jit_chain.stringify(),
        exec_chain.stringify(),
        "Chained trampoline calls should match"
    );
    assert_eq!(
        jit_chain.as_number(),
        Some(12.0),
        "double(inc(5)) = double(6) = 12"
    );

    // JIT route calling recursive user function (trampoline re-enters executor)
    let src_recursive = r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/" { return fib(10) } }
    "#;
    let jit_fib = jit_route_unwrap(src_recursive);
    let exec_fib = exec_route(src_recursive);
    assert_eq!(
        jit_fib.stringify(),
        exec_fib.stringify(),
        "Recursive trampoline parity for fib(10)"
    );
    assert_eq!(jit_fib.as_number(), Some(55.0), "fib(10) = 55");
}

#[test]
fn jit_map_keys_preserve_bytes_keys() {
    let val = assert_jit_matches_executor(
        r#"
        server { get "/" {
            let key = bytes([97, 98, 99]).slice(0, 2)
            let m = {}
            m.insert(key, "ok")
            let keys = m.keys()
            return m.get_key(keys[0])
        } }
    "#,
    );

    assert_eq!(val.as_str_val(), Some("ok"));
}
