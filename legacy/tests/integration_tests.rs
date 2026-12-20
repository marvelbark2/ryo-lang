use std::sync::Arc;

use hyper::Method;
use ryo::compiler::ast::*;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::pretty::format_program;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::Value;
use ryo::server::http::{execute_route_with_body, string_to_method};
use ryo::server::routes::Router;

// ═══════════════════════════════════════════════════════════════════════════
// FULL PIPELINE HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Full pipeline: lex → parse → resolve → return (program, resolver)
fn compile(src: &str) -> (Program, Resolver) {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);
    (program, resolver)
}

/// Execute a specific route via the full server pipeline (execute_route)
fn exec_route(src: &str, method: &str, path: &str, query: Option<&str>) -> Result<Value, String> {
    exec_route_with_body_value(src, method, path, query, None)
}

fn exec_route_with_body_value(
    src: &str,
    method: &str,
    path: &str,
    query: Option<&str>,
    body: Option<Value>,
) -> Result<Value, String> {
    let (program, resolver) = compile(src);
    let program = Arc::new(program);
    let router = Arc::new(Router::compile(&program));
    let resolver = Arc::new(resolver);
    let method_h = string_to_method(method).expect("Invalid method");

    execute_route_with_body(
        program,
        router,
        resolver,
        path.to_string(),
        method_h,
        query.map(|q| q.to_string()),
        body,
    )
    .map(|(v, _pending)| v)
}

// ═══════════════════════════════════════════════════════════════════════════
// STRING TO METHOD CONVERSION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn string_to_method_get() {
    assert_eq!(string_to_method("GET"), Some(Method::GET));
    assert_eq!(string_to_method("get"), Some(Method::GET));
    assert_eq!(string_to_method("Get"), Some(Method::GET));
}

#[test]
fn string_to_method_post() {
    assert_eq!(string_to_method("POST"), Some(Method::POST));
}

#[test]
fn string_to_method_put() {
    assert_eq!(string_to_method("PUT"), Some(Method::PUT));
}

#[test]
fn string_to_method_patch() {
    assert_eq!(string_to_method("PATCH"), Some(Method::PATCH));
}

#[test]
fn string_to_method_delete() {
    assert_eq!(string_to_method("DELETE"), Some(Method::DELETE));
}

#[test]
fn string_to_method_head() {
    assert_eq!(string_to_method("HEAD"), Some(Method::HEAD));
}

#[test]
fn string_to_method_options() {
    assert_eq!(string_to_method("OPTIONS"), Some(Method::OPTIONS));
}

#[test]
fn string_to_method_invalid() {
    assert!(string_to_method("INVALID").is_none());
    assert!(string_to_method("CONNECT").is_none());
    assert!(string_to_method("TRACE").is_none());
    assert!(string_to_method("").is_none());
}

// ═══════════════════════════════════════════════════════════════════════════
// ROUTER TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn router_find_exact_get() {
    let (program, _) = compile(r#"server { get "/ping" { return text("pong") } }"#);
    let router = Router::compile(&program);
    let found = router.find_exact(HttpMethod::Get, "/ping");
    assert!(found.is_some());
    assert_eq!(found.unwrap().path, "/ping");
}

#[test]
fn router_find_exact_post() {
    let (program, _) = compile(r#"server { post "/data" { return text("ok") } }"#);
    let router = Router::compile(&program);
    let found = router.find_exact(HttpMethod::Post, "/data");
    assert!(found.is_some());
}

#[test]
fn router_not_found() {
    let (program, _) = compile(r#"server { get "/ping" { return text("pong") } }"#);
    let router = Router::compile(&program);
    let found = router.find_exact(HttpMethod::Get, "/missing");
    assert!(found.is_none());
}

#[test]
fn router_method_mismatch() {
    let (program, _) = compile(r#"server { get "/ping" { return text("pong") } }"#);
    let router = Router::compile(&program);
    let found = router.find_exact(HttpMethod::Post, "/ping");
    assert!(found.is_none());
}

#[test]
fn router_multiple_routes() {
    let (program, _) = compile(
        r#"
        server {
            get "/a" { return text("a") }
            get "/b" { return text("b") }
            post "/a" { return text("post a") }
        }
    "#,
    );
    let router = Router::compile(&program);
    assert!(router.find_exact(HttpMethod::Get, "/a").is_some());
    assert!(router.find_exact(HttpMethod::Get, "/b").is_some());
    assert!(router.find_exact(HttpMethod::Post, "/a").is_some());
    assert!(router.find_exact(HttpMethod::Post, "/b").is_none());
}

#[test]
fn router_path_params() {
    // Parser auto-injects `let id = null` for path params, so we don't add it
    let (program, _) = compile(r#"server { get "/users/{id}" { return text("ok") } }"#);
    let router = Router::compile(&program);
    // Should match via path param fallback
    let found = router.find_exact(HttpMethod::Get, "/users/42");
    assert!(found.is_some());
    assert_eq!(found.unwrap().path, "/users/{id}");
}

#[test]
fn router_path_params_nested() {
    let (program, _) = compile(
        r#"server { get "/users/{id}/posts/{postId}" {
            return text("ok")
        } }"#,
    );
    let router = Router::compile(&program);
    let found = router.find_exact(HttpMethod::Get, "/users/1/posts/5");
    assert!(found.is_some());
}

#[test]
fn router_path_params_no_match_different_length() {
    let (program, _) = compile(r#"server { get "/users/{id}" { return text("ok") } }"#);
    let router = Router::compile(&program);
    // /users/1/extra has more segments
    let found = router.find_exact(HttpMethod::Get, "/users/1/extra");
    assert!(found.is_none());
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTE_ROUTE — FULL SERVER PIPELINE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn execute_route_simple_text() {
    let val = exec_route(
        r#"server { get "/ping" { return text("pong") } }"#,
        "GET",
        "/ping",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.status, 200);
    assert_eq!(r.content_type, "text/plain");
    assert_eq!(r.body, "pong");
}

#[test]
fn execute_route_json_response() {
    let val = exec_route(
        r#"server { get "/data" { return json({ status: "ok" }) } }"#,
        "GET",
        "/data",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.content_type, "application/json");
    assert!(r.body.contains("\"status\""));
    assert!(r.body.contains("\"ok\""));
}

#[test]
fn execute_route_not_found() {
    let err = exec_route(
        r#"server { get "/ping" { return text("pong") } }"#,
        "GET",
        "/missing",
        None,
    )
    .unwrap_err();
    assert!(err.contains("Not Found"));
}

#[test]
fn execute_route_method_not_supported() {
    // Internal string_to_method handles all valid, so test method mismatch
    let err = exec_route(
        r#"server { get "/ping" { return text("pong") } }"#,
        "POST",
        "/ping",
        None,
    )
    .unwrap_err();
    assert_eq!(err, "Not Found");
}

#[test]
fn execute_route_with_query_params() {
    let val = exec_route(
        r#"
        server { get "/greet" (req) {
            let name = req.query.name ?? "world"
            return text("hello " + name)
        } }
    "#,
        "GET",
        "/greet",
        Some("name=Ada"),
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "hello Ada");
}

#[test]
fn execute_route_query_param_missing_uses_default() {
    let val = exec_route(
        r#"
        server { get "/greet" (req) {
            let name = req.query.name ?? "world"
            return text("hello " + name)
        } }
    "#,
        "GET",
        "/greet",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "hello world");
}

#[test]
fn execute_route_with_path_params() {
    let val = exec_route(
        r#"
        server { get "/users/{id}" {
            return text("user " + id)
        } }
    "#,
        "GET",
        "/users/42",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "user 42");
}

#[test]
fn execute_route_with_injected_query_params() {
    let val = exec_route(
        r#"
        server { get "/search?q&limit" {
            return json({ q: q ?? "", limit: limit ?? "10" })
        } }
    "#,
        "GET",
        "/search",
        Some("q=ryo&limit=5"),
    )
    .unwrap();
    let body = val.as_response().expect("Expected Response").body.clone();
    assert!(body.contains("\"q\":\"ryo\""));
    assert!(body.contains("\"limit\":\"5\""));
}

#[test]
fn execute_route_with_body_alias_and_req_body() {
    let mut payload = std::collections::HashMap::new();
    payload.insert(std::sync::Arc::<str>::from("name"), Value::str("Ada"));
    let val = exec_route_with_body_value(
        r#"
        server {
            post "/users" (req) {
                return json({ direct: body.name, req: req.body.name })
            }
        }
    "#,
        "POST",
        "/users",
        None,
        Some(Value::map(payload)),
    )
    .unwrap();
    let body = val.as_response().expect("Expected Response").body.clone();
    assert!(body.contains("\"direct\":\"Ada\""));
    assert!(body.contains("\"req\":\"Ada\""));
}

#[test]
fn execute_route_with_state_namespace() {
    let val = exec_route(
        r#"
        server {
            state {
                greeting = "hello"
            }

            get "/greet" {
                return text(state.greeting + " world")
            }
        }
    "#,
        "GET",
        "/greet",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "hello world");
}

#[test]
fn execute_route_with_fn() {
    let val = exec_route(
        r#"
        fn double(x) { return x * 2 }
        server { get "/" { return double(21) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn execute_route_complex_computation() {
    let val = exec_route(
        r#"
        fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/fib" { return fib(10) } }
    "#,
        "GET",
        "/fib",
        None,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(55.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// MULTIPLE ROUTES IN SERVER
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn execute_multiple_routes_selects_correct() {
    let src = r#"
        server {
            get "/a" { return text("route a") }
            get "/b" { return text("route b") }
        }
    "#;

    let val_a = exec_route(src, "GET", "/a", None).unwrap();
    let val_b = exec_route(src, "GET", "/b", None).unwrap();

    let r_a = val_a.as_response().expect("Expected Response");
    assert_eq!(r_a.body, "route a");
    let r_b = val_b.as_response().expect("Expected Response");
    assert_eq!(r_b.body, "route b");
}

#[test]
fn execute_different_methods_same_path() {
    let src = r#"
        server {
            get "/data" { return text("get data") }
            post "/data" { return text("post data") }
        }
    "#;

    let get_val = exec_route(src, "GET", "/data", None).unwrap();
    let post_val = exec_route(src, "POST", "/data", None).unwrap();

    let r_get = get_val.as_response().expect("Expected Response");
    assert_eq!(r_get.body, "get data");
    let r_post = post_val.as_response().expect("Expected Response");
    assert_eq!(r_post.body, "post data");
}

// ═══════════════════════════════════════════════════════════════════════════
// FULL PIPELINE: LEX → PARSE → RESOLVE CONSISTENCY
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pipeline_lex_parse_resolve_simple() {
    let src = r#"server { get "/" { return 42 } }"#;
    let tokens = lex_all(src).expect("Lex failed");
    assert!(!tokens.is_empty());

    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    assert_eq!(program.server.routes.len(), 1);

    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
}

#[test]
fn pipeline_with_functions() {
    let src = r#"
        fn add(a, b) { return a + b }
        fn mul(a, b) { return a * b }
        server { get "/" { return add(1, mul(2, 3)) } }
    "#;
    let (program, resolver) = compile(src);
    assert_eq!(program.functions.len(), 2);
    assert_eq!(program.server.routes.len(), 1);
    // Should have resolved the two function calls
    assert!(!resolver.call_resolutions.is_empty());
}

#[test]
fn pipeline_pretty_print_roundtrip() {
    let src = r#"
        fn greet(name) { return "hi" }
        server { get "/" { return greet("world") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    let output = format_program(&program);

    // Verify the pretty print contains expected structure
    assert!(output.contains("Program"));
    assert!(output.contains("FnDecl greet(name)"));
    assert!(output.contains("ServerDecl"));
    assert!(output.contains("Route GET /"));
}

#[test]
fn pipeline_resolver_populates_resolutions() {
    let src = r#"
        fn use_var() {
            let x = 10
            return x
        }
        server { get "/" { return use_var() } }
    "#;
    let (_, resolver) = compile(src);
    // If resolution happened, the Ident(x) in the return should be mapped
    assert!(!resolver.resolutions.is_empty());
}

#[test]
fn pipeline_resolver_populates_call_resolutions() {
    let src = r#"
        fn foo() { return 42 }
        server { get "/" { return foo() } }
    "#;
    let (_, resolver) = compile(src);
    assert!(!resolver.call_resolutions.is_empty());
}

// ═══════════════════════════════════════════════════════════════════════════
// FUNCTION REGISTRY
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn fn_registry_build() {
    let (program, _) = compile(
        r#"
        fn foo() { return 1 }
        fn bar(x) { return x }
        server { get "/" { return null } }
    "#,
    );
    let registry = build_registry(&program, &std::collections::HashSet::new());
    assert!(registry.get_index("foo").is_some());
    assert!(registry.get_index("bar").is_some());
    assert!(registry.get_index("baz").is_none());
}

#[test]
fn fn_registry_get_by_index() {
    let (program, _) = compile(
        r#"
        fn hello(name) { return name }
        server { get "/" { return null } }
    "#,
    );
    let registry = build_registry(&program, &std::collections::HashSet::new());
    let idx = registry.get_index("hello").expect("hello not found");
    let f = registry.get(idx);
    assert_eq!(f.name, "hello");
    assert_eq!(f.params.len(), 1);
    assert_eq!(f.params[0].name, "name");
}

#[test]
fn fn_registry_preserves_order() {
    let (program, _) = compile(
        r#"
        fn aaa() { return 1 }
        fn bbb() { return 2 }
        fn ccc() { return 3 }
        server { get "/" { return null } }
    "#,
    );
    let registry = build_registry(&program, &std::collections::HashSet::new());
    let a = registry.get_index("aaa").unwrap();
    let b = registry.get_index("bbb").unwrap();
    let c = registry.get_index("ccc").unwrap();
    assert!(a < b && b < c);
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTOR CONSTRUCTION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn executor_new_empty() {
    let (program, resolver) = compile(r#"server { get "/" { return null } }"#);
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    // Just verifying construction doesn't panic
    drop(exec);
}

#[test]
fn executor_define_path_param() {
    let (program, resolver) = compile(r#"server { get "/users/{id}" { return text(id) } }"#);
    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    exec.define_path_param("id", "42");

    let route = &program.server.routes[0];
    let result = futures::executor::block_on(exec.execute_fn(&route.handler)).unwrap();
    let r = result.as_response().expect("Expected Response");
    assert_eq!(r.body, "42");
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX END-TO-END SCENARIOS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn e2e_rest_api_like() {
    let val = exec_route(
        r#"
        fn make_user(name, age) {
            return { name: name, age: age }
        }
        server {
            get "/users" {
                let users = [
                    make_user("Ada", 30),
                    make_user("Bob", 25)
                ]
                return json({ users: users, count: 2 })
            }
        }
    "#,
        "GET",
        "/users",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.content_type, "application/json");
    assert!(r.body.contains("Ada"));
    assert!(r.body.contains("Bob"));
    assert!(r.body.contains("\"count\""));
}

#[test]
fn e2e_computation_heavy() {
    let val = exec_route(
        r#"
        fn sum_to(n) {
            let total = 0
            let i = 1
            while i <= n {
                total = total + i
                i = i + 1
            }
            return total
        }
        server { get "/sum" { return sum_to(100) } }
    "#,
        "GET",
        "/sum",
        None,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5050.0));
}

#[test]
fn e2e_match_in_route() {
    let val = exec_route(
        r#"
        fn classify(n) {
            return match n {
                1 => "one"
                2 => "two"
                3 => "three"
                _ => "many"
            }
        }
        server { get "/" { return text(classify(2)) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "two");
}

#[test]
fn e2e_coalesce_with_map() {
    let val = exec_route(
        r#"
        server { get "/" {
            let user = { name: "Ada" }
            let nickname = user.nickname ?? "none"
            return text(nickname)
        } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "none");
}

#[test]
fn e2e_string_interpolation_in_response() {
    let val = exec_route(
        r#"
        fn greet(name) {
            return $"Hello, {name}!"
        }
        server { get "/" { return text(greet("world")) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "Hello, world!");
}

#[test]
fn e2e_for_in_accumulation() {
    let val = exec_route(
        r#"
        fn join_names(users) {
            let result = ""
            let first = true
            for user in users {
                if !first {
                    result = result + ", "
                }
                result = result + user.name
                first = false
            }
            return result
        }
        server { get "/" {
            let users = [{ name: "A" }, { name: "B" }, { name: "C" }]
            return text(join_names(users))
        } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "A, B, C");
}

#[test]
fn e2e_nested_function_calls() {
    let val = exec_route(
        r#"
        fn inc(x) { return x + 1 }
        fn dbl(x) { return x * 2 }
        fn compute(x) { return dbl(inc(x)) }
        server { get "/" { return compute(4) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    // inc(4) = 5, dbl(5) = 10
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn e2e_recursive_power() {
    let val = exec_route(
        r#"
        fn power(base, exp) {
            if exp == 0 { return 1 }
            return base * power(base, exp - 1)
        }
        server { get "/" { return power(2, 10) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1024.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// PIPELINE ERROR PROPAGATION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn lex_error_propagation() {
    // Invalid character that the lexer can't handle
    let result = lex_all("let x = `backtick`");
    assert!(result.is_err(), "Expected lex error for backtick character");
}

#[test]
fn parse_error_propagation() {
    let tokens = lex_all(r#"server { get { return text("x") } }"#).expect("Lex should succeed");
    let mut parser = Parser::new(tokens);
    let result = parser.parse_program();
    assert!(
        result.is_err(),
        "Expected parse error for missing route path"
    );
}

#[test]
fn resolve_error_on_reserved_name() {
    let tokens = lex_all(
        r#"
        fn text() { return 1 }
        server { get "/" { return null } }
    "#,
    )
    .expect("Lex should succeed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse should succeed");
    let mut resolver = Resolver::new();
    let result = resolver.resolve(&mut program);
    assert!(result.is_err(), "Should fail on reserved name 'text'");
}

// ═══════════════════════════════════════════════════════════════════════════
// HTTP METHOD ALL VARIANTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn all_http_methods_compile() {
    let methods = vec![
        ("get", "Get"),
        ("post", "Post"),
        ("put", "Put"),
        ("patch", "Patch"),
        ("delete", "Delete"),
        ("head", "Head"),
        ("options", "Options"),
    ];
    for (method_kw, _) in &methods {
        let src = format!(
            r#"server {{ {} "/test" {{ return text("ok") }} }}"#,
            method_kw
        );
        let tokens = lex_all(&src).unwrap_or_else(|_| panic!("Lex failed for {}", method_kw));
        let mut parser = Parser::new(tokens);
        let program = parser
            .parse_program()
            .unwrap_or_else(|_| panic!("Parse failed for {}", method_kw));
        assert_eq!(program.server.routes.len(), 1);
    }
}

#[test]
fn all_http_methods_execute() {
    let methods = vec![
        ("get", "GET"),
        ("post", "POST"),
        ("put", "PUT"),
        ("patch", "PATCH"),
        ("delete", "DELETE"),
        ("head", "HEAD"),
        ("options", "OPTIONS"),
    ];
    for (ryo_kw, http_method) in &methods {
        let src = format!(r#"server {{ {} "/test" {{ return text("ok") }} }}"#, ryo_kw);
        let result = exec_route(&src, http_method, "/test", None)
            .unwrap_or_else(|_| panic!("Failed to execute {} route", http_method));

        let r = result.as_response().unwrap_or_else(|| {
            panic!(
                "Expected Response for method {}, got {:?}",
                http_method, result
            )
        });
        assert_eq!(r.status, 200, "Expected 200 for method {}", http_method);
        assert_eq!(
            r.content_type, "text/plain",
            "Expected text/plain for method {}",
            http_method
        );
        assert_eq!(r.body, "ok", "Expected body ok for method {}", http_method);
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// TYPED PARAMETER RUNTIME CHECKS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn typed_param_str_accepts_string() {
    let val = exec_route(
        r#"
        fn greet(name: str) { return text("hello " + name) }
        server { get "/" { return greet("Ada") } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "hello Ada");
}

#[test]
fn typed_param_str_rejects_number() {
    let result = exec_route(
        r#"
        fn greet(name: str) { return text(name) }
        server { get "/" { return greet(42) } }
    "#,
        "GET",
        "/",
        None,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Type error"));
}

#[test]
fn typed_param_int_accepts_integer() {
    let val = exec_route(
        r#"
        fn double(n: int) { return n * 2 }
        server { get "/" { return json({ result: double(5) }) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("10"));
}

#[test]
fn typed_param_int_rejects_float() {
    let result = exec_route(
        r#"
        fn double(n: int) { return n * 2 }
        server { get "/" { return double(3.5) } }
    "#,
        "GET",
        "/",
        None,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Type error"));
}

#[test]
fn typed_param_null_passes_any_type() {
    let val = exec_route(
        r#"
        fn safe(name: str) { return text(name ?? "default") }
        server { get "/" { return safe(null) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "default");
}

#[test]
fn typed_param_untyped_accepts_anything() {
    let val = exec_route(
        r#"
        fn identity(x) { return json({ result: x }) }
        server { get "/" { return identity(42) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("42"));
}

#[test]
fn typed_param_bool_check() {
    let val = exec_route(
        r#"
        fn toggle(flag: bool) { return json({ flag: flag }) }
        server { get "/" { return toggle(true) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("true"));
}

#[test]
fn typed_param_list_check() {
    let val = exec_route(
        r#"
        fn first(items: list) { return json({ first: items[0] }) }
        server { get "/" { return first([10, 20, 30]) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("10"));
}

#[test]
fn typed_param_map_check() {
    let val = exec_route(
        r#"
        fn get_name(user: map) { return text(user.name) }
        server { get "/" { return get_name({ name: "Ada" }) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.body, "Ada");
}

#[test]
fn typed_param_bytes_accepts_bytes() {
    let val = exec_route(
        r#"
        fn accept(data: bytes) { return json({ ok: true }) }
        server { get "/" { return accept(bytes([1, 2, 3])) } }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("\"ok\":true"));
}

#[test]
fn typed_param_bytes_rejects_string() {
    let result = exec_route(
        r#"
        fn accept(data: bytes) { return json({ ok: true }) }
        server { get "/" { return accept("abc") } }
    "#,
        "GET",
        "/",
        None,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Type error"));
}

#[test]
fn let_type_annotation_accepts_matching_value() {
    let val = exec_route(
        r#"
        server {
            get "/" {
                let x: int = 1
                return json({ x: x })
            }
        }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("\"x\":1"));
}

#[test]
fn let_type_annotation_rejects_mismatch() {
    let result = exec_route(
        r#"
        server {
            get "/" {
                let x: int = "oops"
                return text("ok")
            }
        }
    "#,
        "GET",
        "/",
        None,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Type error"));
}

#[test]
fn fn_return_type_annotation_accepts_matching_value() {
    let val = exec_route(
        r#"
        fn id(n: int): int { return n }
        server {
            get "/" {
                return json({ value: id(7) })
            }
        }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("\"value\":7"));
}

#[test]
fn fn_return_type_annotation_rejects_mismatch() {
    let result = exec_route(
        r#"
        fn bad(): int { return "wrong" }
        server {
            get "/" {
                return bad()
            }
        }
    "#,
        "GET",
        "/",
        None,
    );
    assert!(result.is_err());
    assert!(result.unwrap_err().contains("Type error"));
}

#[test]
fn fn_return_float_accepts_whole_number() {
    let val = exec_route(
        r#"
        fn val(): float { return 2 }
        server {
            get "/" {
                return json({ value: val() })
            }
        }
    "#,
        "GET",
        "/",
        None,
    )
    .unwrap();
    let r = val.as_response().expect("Expected Response");
    assert!(r.body.contains("\"value\":2"));
}

#[test]
fn execute_route_typed_body_coerces_scalar_fields() {
    let mut payload = std::collections::HashMap::new();
    payload.insert(std::sync::Arc::<str>::from("name"), Value::str("Ada"));
    payload.insert(std::sync::Arc::<str>::from("age"), Value::str("42"));
    payload.insert(std::sync::Arc::<str>::from("active"), Value::str("true"));

    let val = exec_route_with_body_value(
        r#"
        type CreateUser {
            name: string,
            age: int,
            active: boolean?
        }

        server {
            post "/users" body: CreateUser {
                return json(body)
            }
        }
    "#,
        "POST",
        "/users",
        None,
        Some(Value::map(payload)),
    )
    .unwrap();

    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.status, 200);
    assert!(r.body.contains("\"name\":\"Ada\""));
    assert!(r.body.contains("\"age\":42"));
    assert!(r.body.contains("\"active\":true"));
}

#[test]
fn execute_route_typed_body_validates_nested_types_and_arrays() {
    let mut address = std::collections::HashMap::new();
    address.insert(std::sync::Arc::<str>::from("zip"), Value::str("75001"));

    let mut payload = std::collections::HashMap::new();
    payload.insert(std::sync::Arc::<str>::from("name"), Value::str("Ada"));
    payload.insert(std::sync::Arc::<str>::from("address"), Value::map(address));
    payload.insert(
        std::sync::Arc::<str>::from("scores"),
        Value::list(vec![Value::str("1"), Value::str("2.5")]),
    );

    let val = exec_route_with_body_value(
        r#"
        type Address {
            zip: int
        }

        type CreateUser {
            name: string,
            address: Address,
            scores: [number]
        }

        server {
            post "/users" body: CreateUser {
                return json(body)
            }
        }
    "#,
        "POST",
        "/users",
        None,
        Some(Value::map(payload)),
    )
    .unwrap();

    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.status, 200);
    assert!(r.body.contains("\"zip\":75001"));
    assert!(r.body.contains("\"scores\":[1,2.5]"));
}

#[test]
fn execute_route_typed_body_returns_400_on_validation_failure() {
    let mut payload = std::collections::HashMap::new();
    payload.insert(std::sync::Arc::<str>::from("age"), Value::str("oops"));

    let val = exec_route_with_body_value(
        r#"
        type CreateUser {
            name: string,
            age: int
        }

        server {
            post "/users" body: CreateUser {
                return json(body)
            }
        }
    "#,
        "POST",
        "/users",
        None,
        Some(Value::map(payload)),
    )
    .unwrap();

    let r = val.as_response().expect("Expected Response");
    assert_eq!(r.status, 400);
    assert_eq!(r.content_type, "application/json");
    assert!(r.body.contains("validation_failed"));
    assert!(r.body.contains("\"field\":\"name\""));
    assert!(r.body.contains("required field missing"));
    assert!(r.body.contains("\"field\":\"age\""));
}
