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
