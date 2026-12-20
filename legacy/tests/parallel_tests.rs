use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::{Value, ValueKind};

// ── Helpers ──────────────────────────────────────────────────────────────────

fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

/// Resolve only, returning the error message on failure.
fn resolve_result(src: &str) -> Result<(), String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    Resolver::new()
        .resolve(&mut program)
        .map_err(|e| e.message)
}

fn route(body: &str) -> String {
    format!("server {{ get \"/\" {{ {body} }} }}")
}

// ── parallel-stream emit/assign coupling (resolver) ───────────────────────────

#[test]
fn parallel_stream_discarded_without_emit_is_allowed() {
    // Fire-and-forget side effects: no emit, result discarded → fine.
    resolve_result(&route(
        "parallel(range(0, 10)) { item => sleep(10) } return text(\"ok\")",
    ))
    .expect("side-effect-only parallel must be allowed");
}

#[test]
fn parallel_stream_assigned_with_emit_is_allowed() {
    resolve_result(&route(
        "let out = parallel(range(0, 10)) { item => emit item } return json(out)",
    ))
    .expect("assigned + emitting parallel must be allowed");
}

#[test]
fn parallel_stream_emit_without_assign_errors() {
    let err = resolve_result(&route(
        "parallel(range(0, 10)) { item => emit item } return text(\"ok\")",
    ))
    .expect_err("emit with discarded result must error");
    assert!(err.contains("discarded"), "got: {err}");
}

#[test]
fn parallel_stream_assigned_without_emit_errors() {
    let err = resolve_result(&route(
        "let out = parallel(range(0, 10)) { item => sleep(10) } return text(\"ok\")",
    ))
    .expect_err("assigned without emit must error");
    assert!(err.contains("never emits"), "got: {err}");
}

#[test]
fn parallel_stream_fire_and_forget_does_not_block_handler() {
    // A discarded, non-emitting parallel runs detached: the handler returns
    // immediately instead of awaiting the (here, 2s) workers.
    let src = r#"
        server { get "/" {
            parallel(range(0, 4)) { item => sleep(2000) }
            return text("done")
        } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes").clone();
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    let start = std::time::Instant::now();
    let val = rt
        .block_on(exec.execute_fn(&route.handler))
        .expect("route");
    let elapsed = start.elapsed();

    // Don't wait on the detached 2s sleepers when tearing the runtime down.
    rt.shutdown_background();

    assert!(
        elapsed.as_millis() < 500,
        "fire-and-forget parallel blocked the handler for {}ms",
        elapsed.as_millis()
    );
    assert!(
        matches!(val.kind(), ValueKind::Response(_) | ValueKind::Str(_)),
        "handler should still return its own value, got {:?}",
        val
    );
}

#[test]
fn parallel_stream_emit_nested_in_if_counts_as_emit() {
    // emit buried in control flow still satisfies the assign-requires-emit rule.
    resolve_result(&route(
        "let out = parallel(range(0, 10)) { n => if n > 0 { emit n } } return json(out)",
    ))
    .expect("emit inside an if must count");
}

#[test]
fn parallel_stream_bare_emit_literal_null_is_allowed() {
    // The await-discard escape hatch: a bare-statement parallel whose only
    // emit is the literal `null` waits for all workers without allocating a
    // result list. This is the "fan-out + await + zero-alloc" pattern.
    resolve_result(&route(
        "parallel(range(0, 10)) { n => sleep(1) emit null } return text(\"ok\")",
    ))
    .expect("bare `emit null` parallel must be allowed");
}

#[test]
fn parallel_stream_bare_emit_null_inside_if_is_allowed() {
    // Literal `emit null` reachable from any control-flow branch still
    // counts — what matters is that no reachable emit carries a non-null.
    resolve_result(&route(
        "parallel(range(0, 10)) { n => if n > 0 { emit null } else { emit null } } return text(\"ok\")",
    ))
    .expect("bare `emit null` inside if must be allowed");
}

#[test]
fn parallel_stream_bare_mixed_emit_still_errors() {
    // Mixing `emit null` with a non-null emit disqualifies the exception —
    // a value would be silently dropped, which is exactly what the rule
    // exists to prevent.
    let err = resolve_result(&route(
        "parallel(range(0, 10)) { n => if n > 0 { emit n } else { emit null } } return text(\"ok\")",
    ))
    .expect_err("mixed null + value emit must error");
    assert!(err.contains("discarded"), "got: {err}");
}

#[test]
fn parallel_stream_per_item_env_isolated_after_executor_hoist() {
    // Phase 0 regression: the parallel worker now builds one Executor and
    // reuses it across items (instead of `new_fast` per item). Per-item env
    // reset (`child.env = (*shared_env).clone()` + `define(param)`) is the
    // only thing keeping items isolated. If a future refactor drops the
    // reset, the loop param — and any local derived from it — would carry
    // over to the next item.
    //
    // `limit: 1` forces every item onto a single worker, so the reuse path
    // is exercised on every step. `keep_order` lets us assert by index.
    let val = run_route_tokio(
        r#"
        server { get "/" {
            let out = parallel(range(0, 200), limit: 1, keep_order: true) { n =>
                let doubled = n * 2
                emit doubled
            }
            let i = 0
            for v in out {
                if v != i * 2 {
                    return text("FAIL")
                }
                i = i + 1
            }
            if i != 200 {
                return text("LEN_FAIL")
            }
            return text("ok")
        } }
        "#,
    )
    .expect("route should execute");
    let body = match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("expected Response or Str, got {:?}", val),
    };
    assert_eq!(
        body, "ok",
        "per-item state leaked across hoisted-Executor reuse"
    );
}

#[test]
fn parallel_stream_per_item_locals_dont_accumulate() {
    // A second leak shape: if `locals_slab` / `frames` aren't reset between
    // items, a fresh local on item N+1 could pick up item N's residual slot
    // value. We define a local on each item and emit it — if reset is OK,
    // every emit matches the item's own param, never a previous one.
    let val = run_route_tokio(
        r#"
        server { get "/" {
            let out = parallel(range(100, 300), limit: 1, keep_order: true) { n =>
                let mine = n + 1000
                emit mine
            }
            let i = 100
            for v in out {
                if v != i + 1000 {
                    return text("FAIL")
                }
                i = i + 1
            }
            return text("ok")
        } }
        "#,
    )
    .expect("route should execute");
    let body = match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("expected Response or Str, got {:?}", val),
    };
    assert_eq!(
        body, "ok",
        "per-item locals leaked across hoisted-Executor reuse"
    );
}

#[test]
fn parallel_stream_bare_emit_call_returning_null_errors() {
    // The exception requires the literal `null`. An expression that might
    // evaluate to null at runtime (a call, an if-expr) does not qualify —
    // the resolver can only see syntax, not runtime values.
    let err = resolve_result(
        "fn nothing() { return null } server { get \"/\" { \
         parallel(range(0, 10)) { n => emit nothing() } return text(\"ok\") } }",
    )
    .expect_err("emit of a call must error even if it returns null");
    assert!(err.contains("discarded"), "got: {err}");
}

fn run_route_tokio(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(exec.execute_fn(&route.handler))
}

fn eval_text(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("Expected Response or Str, got {:?}", val),
    }
}

fn run_route_err(src: &str) -> String {
    run_route(src).unwrap_err()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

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

#[test]
fn exec_parallel_stream_while_break_exits_loop() {
    let val = run_route_tokio(
        r#"
        server {
            get "/" {
                let out = parallel([1, 2, 3], limit: 2, keep_order: true) { item =>
                    let count = 0
                    while count < 3 {
                        count = count + 1
                        break
                    }
                    emit count
                }
                return out
            }
        }
    "#,
    )
    .unwrap();
    let values = val.as_list().expect("parallel result list");
    let numbers: Vec<f64> = values.iter().map(|v| v.as_number().unwrap()).collect();
    assert_eq!(numbers, vec![1.0, 1.0, 1.0]);
}
