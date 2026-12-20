use ryo::compiler::ast::*;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::core::error::SemanticErrorCode;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::{Value, ValueKind};

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

fn parse(src: &str) -> Result<Program, ryo::core::error::ParseError> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut p = Parser::new(tokens);
    p.parse_program()
}

fn parse_ok(src: &str) -> Program {
    parse(src).unwrap_or_else(|_| panic!("Parse failed for: {src}"))
}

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
    resolve(src).unwrap_or_else(|_| panic!("Resolve failed for: {src}"))
}

fn resolve_err(src: &str) -> ryo::core::error::SemanticError {
    resolve(src).unwrap_err()
}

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

fn eval_text(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        ValueKind::Str(s) => s.to_string(),
        _ => panic!("Expected Response or Str, got {:?}", val),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — interface declaration
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_interface_decl_basic() {
    let prog = parse_ok(
        r#"
        interface Logger {
            write(msg)
            info(msg)
        }
        server { }
    "#,
    );
    assert_eq!(prog.interfaces.len(), 1);
    let iface = &prog.interfaces[0];
    assert_eq!(iface.name, "Logger");
    assert_eq!(iface.methods.len(), 2);
    assert_eq!(iface.methods[0].name, "write");
    assert_eq!(iface.methods[0].params.len(), 1);
    assert_eq!(iface.methods[0].params[0].name, "msg");
    assert!(iface.methods[0].default_body.is_none());
    assert_eq!(iface.methods[1].name, "info");
    assert!(iface.methods[1].default_body.is_none());
}

#[test]
fn typed_method_signatures_parse() {
    // Increment 2: interface method params + return type, and struct method
    // return type, all populate the AST (types still optional pre-enforcement).
    let prog = parse_ok(
        r#"
        interface Priced { price(rate: num): num }
        struct Order { subtotal: num }
        fn (self: Order) total(rate: num): num { return self.subtotal * rate }
        "#,
    );

    let im = &prog.interfaces[0].methods[0];
    assert_eq!(im.name, "price");
    assert_eq!(im.params[0].name, "rate");
    assert_eq!(im.params[0].type_ann, Some(TypeAnnotation::Num));
    assert_eq!(im.return_type, Some(TypeAnnotation::Num));

    let sm = &prog.methods[0];
    assert_eq!(sm.name, "total");
    assert_eq!(sm.params[0].type_ann, Some(TypeAnnotation::Num));
    assert_eq!(sm.return_type, Some(TypeAnnotation::Num));
}

#[test]
fn parse_interface_no_params() {
    let prog = parse_ok(
        r#"
        interface Serializable { to_json() }
        server { }
    "#,
    );
    let iface = &prog.interfaces[0];
    assert_eq!(iface.methods[0].name, "to_json");
    assert!(iface.methods[0].params.is_empty());
    assert!(iface.methods[0].default_body.is_none());
}

#[test]
fn parse_interface_with_default_method() {
    let prog = parse_ok(
        r#"
        interface Logger {
            write(msg)
            info(msg) { self.write($"[INFO] {msg}") }
        }
        server { }
    "#,
    );
    let iface = &prog.interfaces[0];
    assert_eq!(iface.methods.len(), 2);
    // first method: abstract
    assert!(iface.methods[0].default_body.is_none());
    // second method: has a default body
    assert!(iface.methods[1].default_body.is_some());
}

#[test]
fn parse_multiple_interfaces() {
    let prog = parse_ok(
        r#"
        interface Logger { write(msg) }
        interface Serializable { to_json() }
        server { }
    "#,
    );
    assert_eq!(prog.interfaces.len(), 2);
    assert_eq!(prog.interfaces[0].name, "Logger");
    assert_eq!(prog.interfaces[1].name, "Serializable");
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — struct implements clause
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_struct_implements_single() {
    let prog = parse_ok(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        server { }
    "#,
    );
    let s = &prog.structs[0];
    assert_eq!(s.name, "User");
    assert_eq!(s.implements, vec!["Logger".to_string()]);
}

#[test]
fn parse_struct_implements_multiple() {
    let prog = parse_ok(
        r#"
        interface Logger { write(msg) }
        interface Serializable { to_json() }
        struct User: Logger, Serializable { id: num }
        server { }
    "#,
    );
    let s = &prog.structs[0];
    assert_eq!(
        s.implements,
        vec!["Logger".to_string(), "Serializable".to_string()]
    );
}

#[test]
fn parse_struct_no_implements() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        server { }
    "#,
    );
    assert!(prog.structs[0].implements.is_empty());
}

#[test]
fn parse_interface_name_as_type_annotation() {
    // Interface names should be valid type annotations in function params
    let prog = parse_ok(
        r#"
        interface Logger { write(msg) }
        fn do_log(logger: Logger) { logger.write("hi") }
        server { }
    "#,
    );
    // If parse succeeds without error, the test passes.
    // The parameter type should be resolved as Struct("Logger") at parse time.
    let _ = prog;
}

// ═══════════════════════════════════════════════════════════════════════════
// RESOLVER — compliance passes
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn resolve_compliance_full_implementation() {
    // Struct provides all abstract methods → resolves cleanly
    resolve_ok(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { }
        server { }
    "#,
    );
}

#[test]
fn resolve_compliance_with_default_method_injected() {
    // Struct provides only the abstract method; default is auto-injected
    let (prog, _res) = resolve_ok(
        r#"
        interface Logger {
            write(msg)
            info(msg) { self.write($"[INFO] {msg}") }
        }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { }
        server { }
    "#,
    );
    // After resolution, the injected default should appear in prog.methods
    let has_info = prog
        .methods
        .iter()
        .any(|m| m.receiver_type == "User" && m.name == "info");
    assert!(
        has_info,
        "Expected 'info' default method to be injected for User"
    );
}

#[test]
fn resolve_compliance_two_interfaces_no_overlap() {
    // Struct implements two separate interfaces with no shared method names
    resolve_ok(
        r#"
        interface Logger { write(msg) }
        interface Serializable { to_json() }
        struct User: Logger, Serializable { name: str }
        fn (self: User) write(msg: any): any { }
        fn (self: User) to_json(): any { return "{}" }
        server { }
    "#,
    );
}

#[test]
fn resolve_only_default_methods_interface() {
    // Interface has only default methods → struct needs no extra declarations
    resolve_ok(
        r#"
        interface Greeter {
            greet() { return "hello" }
        }
        struct Bot: Greeter { name: str }
        server { }
    "#,
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// RESOLVER — compliance errors
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn resolve_error_missing_method() {
    let err = resolve_err(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        server { }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InterfaceComplianceError);
    assert!(
        err.message.contains("write"),
        "Expected error to mention 'write', got: {}",
        err.message
    );
}

#[test]
fn resolve_error_missing_one_of_two_methods() {
    let err = resolve_err(
        r#"
        interface Logger { write(msg) info(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { }
        server { }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InterfaceComplianceError);
    assert!(
        err.message.contains("info"),
        "Error should mention 'info', got: {}",
        err.message
    );
}

#[test]
fn resolve_error_arity_mismatch() {
    let err = resolve_err(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(a: any, b: any): any { }
        server { }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InterfaceComplianceError);
    assert!(
        err.message.contains("write"),
        "Error should mention 'write', got: {}",
        err.message
    );
}

#[test]
fn resolve_error_unknown_interface() {
    let err = resolve_err(
        r#"
        struct User: NonExistent { id: num }
        server { }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InterfaceComplianceError);
    assert!(
        err.message.contains("NonExistent"),
        "Error should mention 'NonExistent', got: {}",
        err.message
    );
}

#[test]
fn resolve_error_ambiguous_abstract_method() {
    // Two interfaces both declare the same abstract method and struct provides none
    let err = resolve_err(
        r#"
        interface A { shared(x) }
        interface B { shared(x) }
        struct Foo: A, B { }
        server { }
    "#,
    );
    assert_eq!(err.code, SemanticErrorCode::InterfaceComplianceError);
    assert!(
        err.message.contains("shared") || err.message.contains("Ambiguous"),
        "Error should mention ambiguity, got: {}",
        err.message
    );
}

#[test]
fn resolve_no_error_when_struct_resolves_ambiguous_method() {
    // Struct explicitly provides the method that would be ambiguous → no error
    resolve_ok(
        r#"
        interface A { shared(x) }
        interface B { shared(x) }
        struct Foo: A, B { }
        fn (self: Foo) shared(x: any): any { }
        server { }
    "#,
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// RUNTIME — FunctionRegistry interface metadata
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn registry_knows_interface() {
    let tokens = lex_all(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { }
        server { }
    "#,
    )
    .expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    let funcs = build_registry(&program, &std::collections::HashSet::new());

    assert!(
        funcs.is_interface("Logger"),
        "Logger should be recognised as an interface"
    );
    assert!(
        !funcs.is_interface("User"),
        "User is a struct, not an interface"
    );
    assert!(
        !funcs.is_interface("Unknown"),
        "Unknown should not be an interface"
    );
}

#[test]
fn registry_knows_struct_implements() {
    let tokens = lex_all(
        r#"
        interface Logger { write(msg) }
        interface Serializable { to_json() }
        struct User: Logger, Serializable { id: num }
        fn (self: User) write(msg: any): any { }
        fn (self: User) to_json(): any { return "{}" }
        server { }
    "#,
    )
    .expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    let funcs = build_registry(&program, &std::collections::HashSet::new());

    assert!(funcs.struct_implements("User", "Logger"));
    assert!(funcs.struct_implements("User", "Serializable"));
    assert!(!funcs.struct_implements("User", "Json"));
    assert!(!funcs.struct_implements("Unknown", "Logger"));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXEC — direct method calls on implementing struct
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_direct_method_call() {
    let result = eval_text(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num, name: str }
        fn (self: User) write(msg: any): any { return msg }
        server {
            get "/" {
                let u = User { id: 1, name: "Alice" }
                return text(u.write("hello"))
            }
        }
    "#,
    );
    assert_eq!(result, "hello");
}

#[test]
fn exec_injected_default_method() {
    // The `info` method is not declared on User — it should be auto-injected from the interface
    let result = eval_text(
        r#"
        interface Logger {
            write(msg)
            info(msg) { return $"[INFO] {msg}" }
        }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { return msg }
        server {
            get "/" {
                let u = User { id: 1 }
                return text(u.info("test"))
            }
        }
    "#,
    );
    assert_eq!(result, "[INFO] test");
}

#[test]
fn exec_polymorphic_param_dispatch() {
    // A function accepting `Logger` interface can receive a `User` struct instance
    let result = eval_text(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { return $"U:{msg}" }
        fn do_log(logger: Logger, msg) { return logger.write(msg) }
        server {
            get "/" {
                let u = User { id: 1 }
                return text(do_log(u, "hi"))
            }
        }
    "#,
    );
    assert_eq!(result, "U:hi");
}

#[test]
fn exec_polymorphic_wrong_type_error() {
    // Passing an unrelated struct to an interface-typed param should fail at runtime
    let result = run_route(
        r#"
        interface Logger { write(msg) }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { return msg }
        struct Bot { name: str }
        fn do_log(logger: Logger, msg) { return logger.write(msg) }
        server {
            get "/" {
                let b = Bot { name: "bot" }
                return text(do_log(b, "hi"))
            }
        }
    "#,
    );
    assert!(
        result.is_err(),
        "Should fail when Bot (non-Logger) is passed as Logger"
    );
}

#[test]
fn exec_default_mixin_calls_concrete_write() {
    // Default `info` calls `self.write` — verifies mixin dispatch reaches the concrete method
    let result = eval_text(
        r#"
        interface Logger {
            write(msg)
            info(msg) { self.write($"[INFO] {msg}") }
        }
        struct User: Logger { id: num }
        fn (self: User) write(msg: any): any { return $"ID={self.id}:{msg}" }
        server {
            get "/" {
                let u = User { id: 42 }
                return text(u.info("ping"))
            }
        }
    "#,
    );
    assert_eq!(result, "ID=42:[INFO] ping");
}

#[test]
fn exec_struct_with_two_interfaces() {
    // Struct implements two interfaces; both methods are callable
    let result = eval_text(
        r#"
        interface Logger { write(msg) }
        interface Serializable { to_str() }
        struct Record: Logger, Serializable { val: num }
        fn (self: Record) write(msg: any): any { return $"LOG:{msg}" }
        fn (self: Record) to_str(): any { return $"Record({self.val})" }
        server {
            get "/" {
                let r = Record { val: 7 }
                let a = r.write("x")
                let b = r.to_str()
                return text($"{a},{b}")
            }
        }
    "#,
    );
    assert_eq!(result, "LOG:x,Record(7)");
}
