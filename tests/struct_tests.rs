use ryo::compiler::ast::*;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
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
    parse(src).unwrap_or_else(|_| panic!("Parse failed for: {}", src))
}

fn resolve_ok(src: &str) -> (Program, Resolver) {
    let tokens = lex_all(src).expect("Lex failed");
    let mut p = Parser::new(tokens);
    let mut program = p.parse_program().expect("Parse failed");
    let mut res = Resolver::new();
    res.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);
    (program, res)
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

fn eval_json(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        _ => panic!("Expected Response, got {:?}", val),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — Struct declaration
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_struct_decl_basic() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        server { }
    "#,
    );
    assert_eq!(prog.structs.len(), 1);
    let s = &prog.structs[0];
    assert_eq!(s.name, "Point");
    assert_eq!(s.fields.len(), 2);
    assert_eq!(s.fields[0].name, "x");
    assert_eq!(s.fields[0].type_ann, Some(TypeAnnotation::Num));
    assert_eq!(s.fields[1].name, "y");
    assert_eq!(s.fields[1].type_ann, Some(TypeAnnotation::Num));
}

#[test]
fn parse_struct_decl_mixed_types() {
    let prog = parse_ok(
        r#"
        struct User { name: str, age: num, active: bool }
        server { }
    "#,
    );
    let s = &prog.structs[0];
    assert_eq!(s.name, "User");
    assert_eq!(s.fields.len(), 3);
    assert_eq!(s.fields[0].type_ann, Some(TypeAnnotation::Str));
    assert_eq!(s.fields[1].type_ann, Some(TypeAnnotation::Num));
    assert_eq!(s.fields[2].type_ann, Some(TypeAnnotation::Bool));
}

#[test]
fn parse_struct_decl_no_type_annotation() {
    let prog = parse_ok(
        r#"
        struct Bag { items, count }
        server { }
    "#,
    );
    let s = &prog.structs[0];
    assert_eq!(s.fields.len(), 2);
    assert_eq!(s.fields[0].name, "items");
    assert!(s.fields[0].type_ann.is_none());
}

#[test]
fn parse_multiple_structs() {
    let prog = parse_ok(
        r#"
        struct A { x: num }
        struct B { y: str }
        server { }
    "#,
    );
    assert_eq!(prog.structs.len(), 2);
    assert_eq!(prog.structs[0].name, "A");
    assert_eq!(prog.structs[1].name, "B");
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — Method declaration
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_method_decl_no_params() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) display(): any { return self.x }
        server { }
    "#,
    );
    assert_eq!(prog.methods.len(), 1);
    let m = &prog.methods[0];
    assert_eq!(m.receiver_name, "self");
    assert_eq!(m.receiver_type, "Point");
    assert_eq!(m.name, "display");
    assert!(m.params.is_empty());
}

#[test]
fn parse_method_decl_with_params() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        server { }
    "#,
    );
    let m = &prog.methods[0];
    assert_eq!(m.name, "translate");
    assert_eq!(m.params.len(), 2);
    assert_eq!(m.params[0].name, "dx");
    assert_eq!(m.params[1].name, "dy");
}

#[test]
fn parse_method_with_struct_param() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) distance_to(other: Point): any {
            return self.x - other.x
        }
        server { }
    "#,
    );
    let m = &prog.methods[0];
    assert_eq!(m.params.len(), 1);
    assert_eq!(m.params[0].name, "other");
    assert_eq!(
        m.params[0].type_ann,
        Some(TypeAnnotation::Struct("Point".into()))
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — Struct initialisation expression
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_struct_init_in_let() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return text("ok")
        } }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    // First stmt is a Let binding
    match &stmts[0] {
        Stmt::Let { init, .. } => match &init.kind {
            ExprKind::StructInit(name, fields) => {
                assert_eq!(name, "Point");
                assert_eq!(fields.len(), 2);
                assert_eq!(fields[0].0, "x");
                assert_eq!(fields[1].0, "y");
            }
            other => panic!("Expected StructInit, got {:?}", other),
        },
        other => panic!("Expected Let, got {:?}", other),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// PARSER — Field assignment
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_field_assign() {
    let prog = parse_ok(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            p.x = 10
            return text("ok")
        } }
    "#,
    );
    let stmts = &prog.server.routes[0].handler.body.stmts;
    match &stmts[1] {
        Stmt::Expr { expr, .. } => match &expr.kind {
            ExprKind::FieldAssign(obj, field, _val) => {
                assert_eq!(field, "x");
                // obj should be an Ident "p"
                match &obj.kind {
                    ExprKind::Ident(name) => assert_eq!(name, "p"),
                    other => panic!("Expected Ident, got {:?}", other),
                }
            }
            other => panic!("Expected FieldAssign, got {:?}", other),
        },
        other => panic!("Expected Expr stmt, got {:?}", other),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// RESOLVER — Struct names are registered
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn resolve_struct_and_method() {
    let (_prog, _res) = resolve_ok(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) get_x(): any { return self.x }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return text("ok")
        } }
    "#,
    );
    // Should resolve without error
}

#[test]
fn resolve_method_params_have_slots() {
    let (prog, _res) = resolve_ok(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return text("ok")
        } }
    "#,
    );
    // Method should have local_count >= 3 (self + dx + dy)
    let m = &prog.methods[0];
    assert!(
        m.local_count >= 3,
        "Expected at least 3 locals in method, got {}",
        m.local_count
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// SEALING + COMPILE-TIME SLOTS (roadmap #3, Moves 1 & 2)
// ═══════════════════════════════════════════════════════════════════════════

/// Resolve `src`, returning the resolver on success or the error message.
fn resolve_result(src: &str) -> Result<Resolver, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut p = Parser::new(tokens);
    let mut program = p.parse_program().expect("Parse failed");
    let mut res = Resolver::new();
    match res.resolve(&mut program) {
        Ok(()) => Ok(res),
        Err(e) => Err(e.message),
    }
}

/// All resolved (layout_id, slot) pairs in the field-slot table, sorted.
fn slot_pairs(res: &Resolver) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = res
        .field_slots
        .values()
        .map(|fs| (fs.layout_id, fs.slot))
        .collect();
    v.sort_unstable();
    v
}

#[test]
fn seal_struct_init_unknown_field_errors() {
    let err = resolve_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2, z: 3 }
            return text("ok")
        } }
    "#,
    )
    .expect_err("unknown field z should be a sealing error");
    assert!(err.contains('z') && err.contains("Point"), "got: {err}");
}

#[test]
fn seal_struct_init_missing_field_errors() {
    let err = resolve_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1 }
            return text("ok")
        } }
    "#,
    )
    .expect_err("missing field y should be a sealing error");
    assert!(err.contains('y'), "got: {err}");
}

#[test]
fn seal_struct_init_exact_fields_ok() {
    // Order-independence: declared x,y but provided y,x — still valid.
    resolve_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { y: 2, x: 1 }
            return text("ok")
        } }
    "#,
    )
    .expect("exact fields (any order) must resolve");
}

#[test]
fn seal_undeclared_field_write_on_self_errors() {
    let err = resolve_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) bad(): any { self.z = 5 }
        server { get "/" { return text("ok") } }
    "#,
    )
    .expect_err("assigning undeclared field self.z must error");
    assert!(err.contains('z'), "got: {err}");
}

#[test]
fn seal_declared_field_write_on_self_ok() {
    resolve_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) shift(d: num): any { self.x = self.x + d }
        server { get "/" { return text("ok") } }
    "#,
    )
    .expect("writing a declared field must resolve");
}

#[test]
fn seal_method_call_on_self_not_flagged() {
    // `self.scaled()` is a method call, not a field — must NOT be flagged, and
    // nested access `self.x` through the chain must not false-positive either.
    resolve_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) scaled(): any { return self.x }
        fn (self: Point) caller(): any { return self.scaled() }
        server { get "/" { return text("ok") } }
    "#,
    )
    .expect("method calls through self must not trip sealing");
}

#[test]
fn slots_resolved_for_struct_init_and_self_reads() {
    let res = resolve_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) sum(): any { return self.x + self.y }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return text("ok")
        } }
    "#,
    )
    .expect("resolve");

    // Layout 0 = Point with fields [x, y].
    assert_eq!(res.struct_layouts.len(), 1);
    assert_eq!(res.struct_layouts[0].name, "Point");
    assert_eq!(res.struct_layouts[0].fields, vec!["x", "y"]);

    // StructInit fields x→slot0, y→slot1; self.x→slot0, self.y→slot1.
    let pairs = slot_pairs(&res);
    assert!(pairs.contains(&(0, 0)), "expected x→slot0, got {pairs:?}");
    assert!(pairs.contains(&(0, 1)), "expected y→slot1, got {pairs:?}");
    // Every resolved slot is in range for the layout.
    assert!(pairs.iter().all(|&(lid, slot)| (slot as usize) < res.struct_layouts[lid as usize].fields.len()));
}

#[test]
fn slots_resolved_for_typed_param() {
    let res = resolve_result(
        r#"
        struct Point { x: num, y: num }
        fn dist(p: Point): any { return p.x + p.y }
        server { get "/" { return text("ok") } }
    "#,
    )
    .expect("resolve");
    // p.x and p.y resolve against Point's layout via the typed param.
    let pairs = slot_pairs(&res);
    assert!(pairs.contains(&(0, 0)) && pairs.contains(&(0, 1)), "got {pairs:?}");
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Struct creation & field access
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_create_and_field_access() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 42, y: 7 }
            return p.x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn exec_struct_access_second_field() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 99 }
            return p.y
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn exec_struct_string_field() {
    let result = eval_text(
        r#"
        struct User { name: str, age: num }
        server { get "/" {
            let u = User { name: "Alice", age: 30 }
            return text(u.name)
        } }
    "#,
    );
    assert_eq!(result, "Alice");
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Field assignment (mutation)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_field_assign() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            p.x = 100
            return p.x
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(100.0));
}

#[test]
fn exec_struct_field_assign_preserves_other_fields() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            p.x = 100
            return p.y
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Method calls
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_method_returns_value() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) sum(): any { return self.x + self.y }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.sum()
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(7.0));
}

#[test]
fn exec_struct_method_with_params() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) add(dx: num, dy: num): any {
            return self.x + dx + self.y + dy
        }
        server { get "/" {
            let p = Point { x: 10, y: 20 }
            return p.add(5, 3)
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(38.0));
}

#[test]
fn exec_struct_method_mutates_fields() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            p.translate(10, 20)
            return p.x + p.y
        } }
    "#,
    )
    .unwrap();
    // After translate: x=11, y=22 → sum=33
    assert_eq!(val.as_number(), Some(33.0));
}

#[test]
fn exec_struct_method_with_struct_param() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) distance_sq(other: Point): any {
            let dx = self.x - other.x
            let dy = self.y - other.y
            return dx * dx + dy * dy
        }
        server { get "/" {
            let p1 = Point { x: 3, y: 4 }
            let p2 = Point { x: 0, y: 0 }
            return p1.distance_sq(p2)
        } }
    "#,
    )
    .unwrap();
    // 3^2 + 4^2 = 25
    assert_eq!(val.as_number(), Some(25.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — JSON serialisation
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_json_serialisation() {
    let result = eval_json(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return json(p)
        } }
    "#,
    );
    // Should contain the struct fields as JSON
    assert!(result.contains("\"x\""), "JSON missing 'x': {}", result);
    assert!(result.contains("\"y\""), "JSON missing 'y': {}", result);
}

#[test]
fn exec_struct_in_json_object() {
    let result = eval_json(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 5, y: 10 }
            return json({ point: p })
        } }
    "#,
    );
    assert!(
        result.contains("\"point\""),
        "JSON missing 'point': {}",
        result
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Multiple struct types
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_multiple_struct_types() {
    let result = eval_text(
        r#"
        struct Point { x: num, y: num }
        struct User { name: str, age: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            let u = User { name: "Bob", age: 25 }
            return text(u.name)
        } }
    "#,
    );
    assert_eq!(result, "Bob");
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Struct with expressions in field values
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_init_with_expressions() {
    let val = run_route(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let a = 10
            let p = Point { x: a + 5, y: a * 2 }
            return p.x + p.y
        } }
    "#,
    )
    .unwrap();
    // x = 15, y = 20 → 35
    assert_eq!(val.as_number(), Some(35.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Method with return using text()
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_method_returns_text() {
    let result = eval_text(
        r#"
        struct User { name: str, age: num }
        fn (self: User) greet(): any {
            return self.name
        }
        server { get "/" {
            let u = User { name: "Alice", age: 30 }
            return text(u.greet())
        } }
    "#,
    );
    assert_eq!(result, "Alice");
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Chained field access after mutation
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_mutate_then_read() {
    let val = run_route(
        r#"
        struct Counter { val: num }
        fn (self: Counter) inc(): any {
            self.val = self.val + 1
        }
        server { get "/" {
            let c = Counter { val: 0 }
            c.inc()
            c.inc()
            c.inc()
            return c.val
        } }
    "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Multiple methods on same struct
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_multiple_methods() {
    let val = run_route(
        r#"
        struct Rect { w: num, h: num }
        fn (self: Rect) area(): any { return self.w * self.h }
        fn (self: Rect) perimeter(): any { return 2 * (self.w + self.h) }
        server { get "/" {
            let r = Rect { w: 5, h: 3 }
            return r.area() + r.perimeter()
        } }
    "#,
    )
    .unwrap();
    // area = 15, perimeter = 16 → 31
    assert_eq!(val.as_number(), Some(31.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXECUTION — Method with print() and interpolated string (structs.ryo repro)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn exec_struct_method_display_with_distance() {
    // Minimal repro: display + distance_to (3 methods total)
    let result = eval_text(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) display(): any {
            let result = $"Point(x: {self.x}, y: {self.y})"
            print(result)
        }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        fn (self: Point) distance_to(other: Point): any {
            let dx = self.x - other.x
            let dy = self.y - other.y
            dx * dx + dy * dy
        }
        server { get "/" {
            let p1 = Point { x: 3, y: 4 }
            p1.display()
            return text("ok")
        } }
    "#,
    );
    assert_eq!(result, "ok");
}

#[test]
fn exec_struct_two_types_display_bug() {
    // Full method set from structs.ryo, minimal route body
    let result = eval_text(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) display(): any {
            let result = $"Point(x: {self.x}, y: {self.y})"
            print(result)
        }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        fn (self: Point) distance_to(other: Point): any {
            let dx = self.x - other.x
            let dy = self.y - other.y
            dx * dx + dy * dy
        }
        struct User { name: str, age: num }
        fn (self: User) greet(): any {
            let greeting = $"Hello {self.name}"
            print(greeting)
        }
        server { get "/" {
            let p1 = Point { x: 3, y: 4 }
            p1.display()
            return text("ok")
        } }
    "#,
    );
    assert_eq!(result, "ok");
}

#[test]
fn exec_struct_method_with_print_and_interpolation() {
    let result = eval_text(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) display(): any {
            let result = $"Point(x: {self.x}, y: {self.y})"
            print(result)
        }
        fn (self: Point) translate(dx: num, dy: num): any {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        fn (self: Point) distance_to(other: Point): any {
            let dx = self.x - other.x
            let dy = self.y - other.y
            dx * dx + dy * dy
        }
        struct User { name: str, age: num }
        fn (self: User) greet(): any {
            let greeting = $"Hello, my name is {self.name} and I am {self.age} years old."
            print(greeting)
        }
        server { get "/" {
            let p1 = Point { x: 3, y: 4 }
            let p2 = Point { x: 0, y: 0 }
            print("Initial points:")
            p1.display()
            p1.translate(1, 2)
            print("After translate(1,2):")
            p1.display()
            p1.x = 10
            print("After p1.x = 10:")
            p1.display()
            let d = p1.distance_to(p2)
            print($"Distance to origin: ${d}")
            let j = json(p1)
            print($"JSON: ${j}")
            let u = User { name: "Alice", age: 30 }
            u.greet()
            return text("Struct test finished")
        } }
    "#,
    );
    assert_eq!(result, "Struct test finished");
}
