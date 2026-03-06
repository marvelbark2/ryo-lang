use std::sync::Arc;

use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::{Value, ValueKind};
use ryo_lang::server::routes::Router;
use ryo_lang::server::server::{execute_route, string_to_method};

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

/// Full pipeline: source → lex → parse → resolve → execute first route (sync events)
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
    // Sync mode: events dispatch inline
    exec.execute_fn(&route.handler)
}

/// Execute via the server pipeline (async events mode)
fn run_server_route(
    src: &str,
    method: &str,
    path: &str,
) -> (
    Result<Value, String>,
    Vec<ryo_lang::runtime::exec::PendingEvent>,
) {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let program = Arc::new(program);
    let router = Arc::new(Router::compile(&program));
    let resolver = Arc::new(resolver);
    let method_h = string_to_method(method).expect("Invalid method");

    match execute_route(program, router, resolver, path.to_string(), method_h, None) {
        Ok((v, pending)) => (Ok(v), pending),
        Err(e) => (Err(e), Vec::new()),
    }
}

fn eval_text(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("Expected Response or Str, got {:?}", val),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER: EVENT DECLARATIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_event_decl_basic() {
    let src = r#"
        event Alert { level: str, message: str }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    assert_eq!(program.events.len(), 1);
    assert_eq!(program.events[0].name, "Alert");
    assert_eq!(program.events[0].fields.len(), 2);
    assert_eq!(program.events[0].fields[0].name, "level");
    assert_eq!(program.events[0].fields[1].name, "message");
}

#[test]
fn parse_event_decl_optional_field() {
    let src = r#"
        event Alert { level: str, message: str, source: str? }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    assert_eq!(program.events[0].fields.len(), 3);
    assert!(program.events[0].fields[2].optional);
}

#[test]
fn parse_event_with_handler() {
    let src = r#"
        event Alert {
            level: str
            message: str
            handlers {
                (a) { print(a.message) }
            }
        }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    assert_eq!(program.events[0].handlers.len(), 1);
}

#[test]
fn parse_event_with_guarded_handler() {
    let src = r#"
        event Payment {
            amount: num
            handlers {
                (p) where p.amount >= 100 { print("big payment") }
            }
        }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    let handler = &program.events[0].handlers[0];
    match handler {
        ryo_lang::compiler::ast::EventHandler::Block { guard, .. } => {
            assert!(guard.is_some(), "Expected guard on handler");
        }
        _ => panic!("Expected Block handler"),
    }
}

#[test]
fn parse_event_multiple_handlers() {
    let src = r#"
        event Payment {
            amount: num
            currency: str
            handlers {
                (p) { print(p.amount) }
                (p) where p.amount >= 1000 { print("big") }
            }
        }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    assert_eq!(program.events[0].handlers.len(), 2);
}

// ═══════════════════════════════════════════════════════════════════════════
// RESOLVER: EVENT NAMES + HANDLER SLOTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn resolve_event_handlers_get_local_count() {
    let src = r#"
        event Alert {
            message: str
            handlers {
                (a) {
                    let msg = a.message
                    print(msg)
                }
            }
        }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let handler = &program.events[0].handlers[0];
    match handler {
        ryo_lang::compiler::ast::EventHandler::Block { local_count, .. } => {
            // slot 0 = param 'a', slot 1 = 'msg'
            assert!(
                *local_count >= 2,
                "Expected at least 2 local slots, got {}",
                local_count
            );
        }
        _ => panic!("Expected Block handler"),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTOR: SYNCHRONOUS EVENT DISPATCH
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_emit_basic_event_no_error() {
    // Emit an event with a simple handler — should not error
    let src = r#"
        event Alert {
            message: str
            handlers {
                (a) { print(a.message) }
            }
        }
        server {
            get "/" {
                emit Alert { message: "hello" }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_handler_receives_fields() {
    // The handler accesses event fields via member access
    let src = r#"
        fn capture(val) { return val }
        event Order {
            item: str
            qty: num
            handlers {
                (o) { print(o.item) }
            }
        }
        server {
            get "/" {
                emit Order { item: "widget", qty: 5 }
                return text("done")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "done");
}

#[test]
fn exec_emit_event_guard_filters_handler() {
    // Handler with guard: only runs when guard is true
    // We verify no runtime error when guard is false
    let src = r#"
        event Payment {
            amount: num
            handlers {
                (p) where p.amount >= 1000 { print("big") }
            }
        }
        server {
            get "/" {
                emit Payment { amount: 50 }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_guard_passes() {
    // Handler with passing guard runs successfully
    let src = r#"
        event Payment {
            amount: num
            handlers {
                (p) where p.amount >= 1000 { print("big payment detected") }
            }
        }
        server {
            get "/" {
                emit Payment { amount: 2000 }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_multiple_handlers() {
    // Multiple handlers all execute
    let src = r#"
        event Alert {
            level: str
            message: str
            handlers {
                (a) { print(a.level) }
                (a) { print(a.message) }
            }
        }
        server {
            get "/" {
                emit Alert { level: "warn", message: "disk full" }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_no_handlers_no_error() {
    // Emitting an event with no handlers registered shouldn't crash
    let src = r#"
        event Ghost { data: str }
        server {
            get "/" {
                emit Ghost { data: "boo" }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_handler_with_let() {
    // Handler body can declare local variables
    let src = r#"
        event Signup {
            name: str
            handlers {
                (s) {
                    let greeting = "Welcome"
                    print(greeting)
                    print(s.name)
                }
            }
        }
        server {
            get "/" {
                emit Signup { name: "Alice" }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_multiple_emits() {
    // Multiple emits in the same route body
    let src = r#"
        event Log {
            msg: str
            handlers {
                (l) { print(l.msg) }
            }
        }
        server {
            get "/" {
                emit Log { msg: "step 1" }
                emit Log { msg: "step 2" }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

#[test]
fn exec_emit_event_optional_field_null() {
    // Optional field can be null
    let src = r#"
        event Notif {
            title: str
            body: str?
            handlers {
                (n) { print(n.title) }
            }
        }
        server {
            get "/" {
                emit Notif { title: "hi", body: null }
                return text("ok")
            }
        }
    "#;
    let result = eval_text(src);
    assert_eq!(result, "ok");
}

// ═══════════════════════════════════════════════════════════════════════════
// SERVER: ASYNC EVENT DISPATCH
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn server_emit_queues_pending_events() {
    // In server mode, emit should queue events and return response immediately
    let src = r#"
        event Alert {
            message: str
            handlers {
                (a) { print(a.message) }
            }
        }
        server {
            get "/test" {
                emit Alert { message: "hello" }
                return text("ok")
            }
        }
    "#;
    let (result, pending) = run_server_route(src, "GET", "/test");
    let val = result.expect("Route should succeed");
    match val.kind() {
        ValueKind::Response(r) => assert_eq!(r.body, "ok"),
        ValueKind::Str(s) => assert_eq!(s, "ok"),
        _ => panic!("Expected text response"),
    }
    assert_eq!(pending.len(), 1, "Expected 1 pending event");
    assert_eq!(pending[0].event_name, "Alert");
}

#[test]
fn server_emit_multiple_events_queued() {
    let src = r#"
        event Log { msg: str handlers { (l) { print(l.msg) } } }
        server {
            get "/test" {
                emit Log { msg: "a" }
                emit Log { msg: "b" }
                return text("ok")
            }
        }
    "#;
    let (result, pending) = run_server_route(src, "GET", "/test");
    result.expect("Route should succeed");
    assert_eq!(pending.len(), 2, "Expected 2 pending events");
}

#[test]
fn server_emit_event_fields_preserved() {
    // Verify the pending event has the correct field data
    let src = r#"
        event Payment {
            amount: num
            currency: str
            handlers { (p) { print(p.amount) } }
        }
        server {
            get "/pay" {
                emit Payment { amount: 42, currency: "USD" }
                return text("ok")
            }
        }
    "#;
    let (_result, pending) = run_server_route(src, "GET", "/pay");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].event_name, "Payment");

    // Check fields
    let fields = &pending[0].fields;
    assert_eq!(fields.len(), 2);

    let amount_field = fields.iter().find(|(k, _)| k == "amount");
    assert!(
        amount_field.is_some(),
        "Expected 'amount' field in pending event"
    );

    let currency_field = fields.iter().find(|(k, _)| k == "currency");
    assert!(
        currency_field.is_some(),
        "Expected 'currency' field in pending event"
    );
}

#[test]
fn server_no_events_returns_empty_pending() {
    let src = r#"
        server {
            get "/plain" {
                return text("no events")
            }
        }
    "#;
    let (result, pending) = run_server_route(src, "GET", "/plain");
    result.expect("Route should succeed");
    assert!(pending.is_empty(), "Expected no pending events");
}

// ═══════════════════════════════════════════════════════════════════════════
// REGISTRY: EVENT HANDLERS STORED
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn registry_stores_event_handlers() {
    let src = r#"
        event Foo {
            x: num
            handlers {
                (f) { print(f.x) }
                (f) where f.x > 10 { print("big") }
            }
        }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let handlers = funcs.get_event_handlers("Foo");
    assert!(handlers.is_some(), "Expected handlers for 'Foo'");
    assert_eq!(handlers.unwrap().len(), 2);
}

#[test]
fn registry_stores_event_field_names() {
    let src = r#"
        event Order { item: str, qty: num, priority: str? }
        server { get "/" { return text("ok") } }
    "#;
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let fields = funcs.get_event_fields("Order");
    assert!(fields.is_some());
    let fields = fields.unwrap();
    assert_eq!(fields, &["item", "qty", "priority"]);
}

// ═══════════════════════════════════════════════════════════════════════════
// SEND VALUE CONVERSION
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn send_value_roundtrip_number() {
    use ryo_lang::runtime::exec::{SendValue, send_to_value, value_to_send};
    let v = Value::number(42.0);
    let sv = value_to_send(&v);
    assert!(matches!(sv, SendValue::Number(n) if n == 42.0));
    let back = send_to_value(&sv);
    assert_eq!(back.as_number(), Some(42.0));
}

#[test]
fn send_value_roundtrip_string() {
    use ryo_lang::runtime::exec::{SendValue, send_to_value, value_to_send};
    let v = Value::str("hello");
    let sv = value_to_send(&v);
    assert!(matches!(&sv, SendValue::Str(s) if s == "hello"));
    let back = send_to_value(&sv);
    assert_eq!(back.as_str_val(), Some("hello"));
}

#[test]
fn send_value_roundtrip_null() {
    use ryo_lang::runtime::exec::{SendValue, send_to_value, value_to_send};
    let v = Value::null();
    let sv = value_to_send(&v);
    assert!(matches!(sv, SendValue::Null));
    let back = send_to_value(&sv);
    assert!(back.is_null());
}

#[test]
fn send_value_roundtrip_bool() {
    use ryo_lang::runtime::exec::{SendValue, send_to_value, value_to_send};
    let v = Value::bool_(true);
    let sv = value_to_send(&v);
    assert!(matches!(sv, SendValue::Bool(true)));
    let back = send_to_value(&sv);
    assert_eq!(back.as_bool(), Some(true));
}
