use ryo::compiler::ast::*;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::core::error::SemanticErrorCode;

// ═══════════════════════════════════════════════════════════════════════════
// RESOLVER TESTS
// ═══════════════════════════════════════════════════════════════════════════

fn resolve(src: &str) -> Result<(Program, Resolver), ryo::core::error::SemanticError> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut p = Parser::new(tokens);
    let mut program = p.parse_program().expect("Parse failed");
    let mut res = Resolver::new();
    res.resolve(&mut program)?;
    optimize::optimize_program(&mut program);
    Ok((program, res))
}

fn resolve_ok(src: &str) -> (Program, Resolver) {
    resolve(src).unwrap_or_else(|_| panic!("Resolve failed for: {}", src))
}

fn resolve_err(src: &str) -> ryo::core::error::SemanticError {
    resolve(src).unwrap_err()
}

// ── Basic resolution ───────────────────────────────────────────────────────

#[test]
fn resolve_simple_let() {
    let (_prog, res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let a = 10
                return json({ a: a })
            }
        }
    "#,
    );
    assert!(!res.resolutions.is_empty());
}

#[test]
fn resolve_function_params() {
    let (_prog, res) = resolve_ok(
        r#"
        fn add(a, b) { return a + b }
        server { get "/x" { return json({ r: add(1, 2) }) } }
    "#,
    );
    assert!(!res.resolutions.is_empty());
}

#[test]
fn resolve_function_call() {
    let (_prog, res) = resolve_ok(
        r#"
        fn double(x) { return x * 2 }
        server { get "/x" { return json({ r: double(21) }) } }
    "#,
    );
    assert!(!res.call_resolutions.is_empty());
}

#[test]
fn resolve_recursive_function() {
    let (_prog, _res) = resolve_ok(
        r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/x" { return json({ r: fib(10) }) } }
    "#,
    );
}

#[test]
fn resolve_multiple_functions() {
    let (_prog, res) = resolve_ok(
        r#"
        fn add(a, b) { return a + b }
        fn mul(a, b) { return a * b }
        server { get "/x" { return json({ r: add(1, mul(2, 3)) }) } }
    "#,
    );
    assert!(res.call_resolutions.len() >= 2);
}

// ── Variable scoping ──────────────────────────────────────────────────────

#[test]
fn resolve_nested_scopes() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let a = 1
                if true {
                    let b = 2
                    let c = a + b
                }
                return json({ a: a })
            }
        }
    "#,
    );
}

#[test]
fn resolve_while_scope() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let i = 0
                while i < 10 {
                    i = i + 1
                }
                return json({ i: i })
            }
        }
    "#,
    );
}

#[test]
fn resolve_for_in_scope() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let items = [1, 2, 3]
                let total = 0
                for item in items {
                    total = total + item
                }
                return json({ total: total })
            }
        }
    "#,
    );
}

// ── Handler params ─────────────────────────────────────────────────────────

#[test]
fn resolve_route_handler_with_req() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" (req) {
                let name = req.query.name
                return text(name ?? "world")
            }
        }
    "#,
    );
}

// ── Path params ────────────────────────────────────────────────────────────

#[test]
fn resolve_path_params() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/users/{id}" {
                return json({ id: id })
            }
        }
    "#,
    );
}

#[test]
fn resolve_multiple_path_params() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/users/{userId}/posts/{postId}" {
                return json({ u: userId, p: postId })
            }
        }
    "#,
    );
}

#[test]
fn resolve_state_namespace_and_injected_body() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            state {
                db = { name: "main" }
            }

            post "/users?q" (req) {
                return json({ db: state.db.name, q: q ?? "", body: req.body })
            }
        }
    "#,
    );
}

// ── Builtins ───────────────────────────────────────────────────────────────

#[test]
fn resolve_builtin_calls() {
    let (_prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let t = clock()
                print("hello")
                return json({ t: t })
            }
        }
    "#,
    );
}

// ── Error cases ────────────────────────────────────────────────────────────

#[test]
fn resolve_error_undefined_variable() {
    let err = resolve_err(
        r#"
        server {
            get "/x" { return json({ a: undefined_var }) }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UndefinedVariable);
}

#[test]
fn resolve_error_undefined_in_expression() {
    let err = resolve_err(
        r#"
        server {
            get "/x" {
                let a = 1
                let b = a + unknown
                return json({ b: b })
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UndefinedVariable);
}

#[test]
fn resolve_error_duplicate_function() {
    let err = resolve_err(
        r#"
        fn greet(x) { return x }
        fn greet(x) { return x }
        server { get "/x" { return text("ok") } }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::DuplicateVariable);
}

#[test]
fn resolve_error_reserved_function_name_text() {
    let err = resolve_err(
        r#"
        fn text(s) { return s }
        server { get "/x" { return text("ok") } }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InvalidServerShape);
}

#[test]
fn resolve_error_reserved_function_name_json() {
    let err = resolve_err(
        r#"
        fn json(v) { return v }
        server { get "/x" { return json({ ok: true }) } }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InvalidServerShape);
}

#[test]
fn resolve_error_assign_to_builtin() {
    let err = resolve_err(
        r#"
        server {
            get "/x" {
                text = "oops"
                return text("ok")
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InvalidAssignmentTarget);
}

#[test]
fn resolve_error_assign_to_function_name() {
    let err = resolve_err(
        r#"
        fn greet(x) { return x }
        server {
            get "/x" {
                greet = "oops"
                return text("ok")
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InvalidAssignmentTarget);
}

#[test]
fn resolve_error_assign_undefined() {
    let err = resolve_err(
        r#"
        server {
            get "/x" {
                undeclared = 42
                return text("ok")
            }
        }
    "#,
    );
    // Could be UndefinedVariable or InvalidAssignmentTarget
    assert!(
        err.code == SemanticErrorCode::UndefinedVariable
            || err.code == SemanticErrorCode::InvalidAssignmentTarget
    );
}

#[test]
fn resolve_error_duplicate_param() {
    let err = resolve_err(
        r#"
        fn bad(a, a) { return a }
        server { get "/x" { return json({ r: bad(1, 2) }) } }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::DuplicateVariable);
}

// ── local_count tracking ──────────────────────────────────────────────────

#[test]
fn resolve_sets_local_count_on_fn() {
    let (prog, _res) = resolve_ok(
        r#"
        fn add(a, b) {
            let sum = a + b
            return sum
        }
        server { get "/x" { return json({ r: add(1, 2) }) } }
    "#,
    );
    // add has params a, b and local sum = 3 locals total
    assert!(prog.functions[0].local_count >= 3);
}

#[test]
fn resolve_sets_local_count_on_route_handler() {
    let (prog, _res) = resolve_ok(
        r#"
        server {
            get "/x" {
                let a = 1
                let b = 2
                return json({ sum: a + b })
            }
        }
    "#,
    );
    assert!(prog.server.routes[0].handler.local_count >= 2);
}

// ── parallel block resolution ─────────────────────────────────────────────

#[test]
fn resolve_parallel_basic() {
    resolve_ok(
        r#"
        fn fetch_a() { return 1 }
        fn fetch_b() { return 2 }
        server {
            get "/x" {
                parallel {
                    a = fetch_a()
                    b = fetch_b()
                }
                return json({ a: a, b: b })
            }
        }
    "#,
    );
}

#[test]
fn resolve_parallel_parent_scope_ok() {
    resolve_ok(
        r#"
        fn compute(x) { return x * 2 }
        server {
            get "/x" {
                let order = 10
                parallel {
                    a = compute(order)
                    b = compute(order + 1)
                }
                return json({ a: a, b: b })
            }
        }
    "#,
    );
}

#[test]
fn resolve_parallel_sibling_dependency_error() {
    let err = resolve_err(
        r#"
        fn fetch_a() { return 1 }
        fn fetch_b(x) { return x + 1 }
        server {
            get "/x" {
                parallel {
                    a = fetch_a()
                    b = fetch_b(a)
                }
                return json({ a: a, b: b })
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::IllegalParallelDependency);
}

#[test]
fn resolve_parallel_duplicate_target_error() {
    let err = resolve_err(
        r#"
        fn f() { return 1 }
        server {
            get "/x" {
                parallel {
                    x = f()
                    x = f()
                }
                return x
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::DuplicateVariable);
}

#[test]
fn resolve_parallel_join_void_and_detach() {
    resolve_ok(
        r#"
        fn side_effect() { return null }
        fn fire_forget() { return null }
        server {
            get "/x" {
                parallel {
                    result = 42
                    _ = side_effect()
                    fire_forget()
                }
                return result
            }
        }
    "#,
    );
}

// ── Throwable/catch compile checks ───────────────────────────────────────

#[test]
fn resolve_error_uncaught_throwable_fn_call_in_route() {
    let err = resolve_err(
        r#"
        fn risky(x) {
            if x < 0 {
                throw "negative"
            }
            return x * 2
        }

        server {
            get "/x" {
                let v = risky(-1)
                return json({ v: v })
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UncaughtThrowable);
}

#[test]
fn resolve_ok_caught_throwable_fn_call_in_route() {
    resolve_ok(
        r#"
        fn risky(x) {
            if x < 0 {
                throw "negative"
            }
            return x * 2
        }

        server {
            get "/x" {
                let v = risky(-1) catch(e) => 0
                return json({ v: v })
            }
        }
    "#,
    );
}

#[test]
fn resolve_error_uncaught_db_io_call_in_route() {
    let err = resolve_err(
        r#"
        server {
            state {
                db = null
            }

            get "/x" {
                let rows = state.db.query("SELECT 1", [])
                return json(rows)
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UncaughtThrowable);
}

#[test]
fn resolve_ok_caught_db_io_call_in_route() {
    resolve_ok(
        r#"
        server {
            state {
                db = null
            }

            get "/x" {
                let rows = state.db.query("SELECT 1", []) catch(e) => []
                return json(rows)
            }
        }
    "#,
    );
}

#[test]
fn resolve_error_uncaught_throw_stmt_in_route() {
    let err = resolve_err(
        r#"
        server {
            get "/x" {
                throw "boom"
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UncaughtThrowable);
}

#[test]
fn resolve_error_uncaught_named_database_io_call_in_route() {
    let err = resolve_err(
        r#"
        config database reports {
            driver: "sqlite"
            path: ":memory:"
        }

        server {
            get "/x" {
                let rows = database.reports.query("SELECT 1")
                return json(rows)
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UncaughtThrowable);
}

#[test]
fn resolve_ok_caught_named_database_io_call_in_route() {
    resolve_ok(
        r#"
        config database reports {
            driver: "sqlite"
            path: ":memory:"
        }

        server {
            get "/x" {
                let rows = database.reports.query("SELECT 1") catch(e) => []
                return json(rows)
            }
        }
    "#,
    );
}

#[test]
fn resolve_error_uncaught_throwable_builtin_call() {
    let err = resolve_err(
        r#"
        server {
            get "/x" {
                let ok = migrate()
                return json({ ok: ok })
            }
        }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::UncaughtThrowable);
}

#[test]
fn resolve_ok_caught_throwable_builtin_call() {
    resolve_ok(
        r#"
        server {
            get "/x" {
                let ok = migrate() catch(e) => false
                return json({ ok: ok })
            }
        }
    "#,
    );
}
