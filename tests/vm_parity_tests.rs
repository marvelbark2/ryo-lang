use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::Value;
use ryo_lang::runtime::vm::Vm;

fn run_exec(src: &str) -> Result<Value, String> {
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

async fn run_vm(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");

    // Build the function registry so named functions are available to the VM.
    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut vm = Vm::with_functions(funcs);
    vm.execute_fn_expr(&route.handler)
        .await
        .map_err(|e| e.to_string())
}

async fn assert_same_result(src: &str) {
    let exec_out = run_exec(src);
    let vm_out = run_vm(src).await;

    match (exec_out, vm_out) {
        (Ok(exec_val), Ok(vm_val)) => {
            assert_eq!(
                exec_val.stringify(),
                vm_val.stringify(),
                "Executor/VM mismatch for source:\n{}",
                src
            );
        }
        (Err(exec_err), Err(vm_err)) => {
            // Keep this check loose to avoid coupling to exact error phrasing.
            assert!(
                !exec_err.is_empty() && !vm_err.is_empty(),
                "Both backends should provide non-empty error messages"
            );
        }
        (left, right) => {
            panic!(
                "Executor/VM result kind mismatch. exec={:?}, vm={:?}\nsource:\n{}",
                left, right, src
            );
        }
    }
}

#[tokio::test]
async fn vm_exec_parity_arithmetic() {
    assert_same_result(
        r#"
        server { get "/" { return (2 + 3) * 4 - 1 } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_for_in_sum() {
    assert_same_result(
        r#"
        server { get "/" {
            let total = 0
            for x in [1, 2, 3, 4] {
                total = total + x
            }
            return total
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_while_break_continue() {
    assert_same_result(
        r#"
        server {
          get "/" {
            let i = 0
            let sum = 0
            while i < 10 {
              i = i + 1
              if i == 5 { continue }
              if i == 8 { break }
              sum = sum + i
            }
            return sum
          }
        }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_while_simple() {
    assert_same_result(
        r#"
                server {
                    get "/" {
                        let i = 0
                        while i < 5 {
                            i = i + 1
                        }
                        return i
                    }
                }
        "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_coalesce_false_is_not_null() {
    assert_same_result(
        r#"
        server { get "/" {
            let x = false
            return x ?? true
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_logical_rhs_side_effect_case() {
    assert_same_result(
        r#"
        server { get "/" {
            return false && (1 / 0)
        } }
    "#,
    )
    .await;
}

// ── Phase 1 parity tests ───────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_map_field_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let obj = { x: 1, y: 2 }
            obj.x = 99
            return obj.x
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_list_index_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let arr = [10, 20, 30]
            arr[1] = 99
            return arr[1]
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_map_index_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let m = { a: 1 }
            m["b"] = 42
            return m["b"]
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_throw_uncaught_error() {
    // Both backends should fail — just verify they both report an error.
    assert_same_result(
        r#"
        server { get "/" {
            throw "something went wrong"
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_catch_runtime_error() {
    // catch wraps expression errors — the handler receives { code, message }
    assert_same_result(
        r#"
        server { get "/" {
            let result = (1 / 0) catch => "caught"
            return result
        } }
    "#,
    )
    .await;
}

// ── Phase 2 parity tests ───────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_init_and_member() {
    assert_same_result(
        r#"
        struct Point { x: number, y: number }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.x + p.y
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_field_assign() {
    assert_same_result(
        r#"
        struct Counter { value: number }
        server { get "/" {
            let c = Counter { value: 0 }
            c.value = 42
            return c.value
        } }
    "#,
    )
    .await;
}

// ── Phase 3: Lambda / Closure ──────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_lambda_basic_call() {
    assert_same_result(
        r#"
        server { get "/" {
            let double = x => x * 2
            return double(7)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_no_capture() {
    assert_same_result(
        r#"
        server { get "/" {
            let add = (a, b) => a + b
            return add(3, 5)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_captures_outer() {
    assert_same_result(
        r#"
        server { get "/" {
            let n = 10
            let add_n = x => x + n
            return add_n(5)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_capture_multiple() {
    assert_same_result(
        r#"
        server { get "/" {
            let a = 2
            let b = 3
            let f = x => x * a + b
            return f(4)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_higher_order_fn_returns_lambda() {
    assert_same_result(
        r#"
        fn make_adder(n) {
            return x => x + n
        }
        server { get "/" {
            let add5 = make_adder(5)
            return add5(10)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_iife() {
    // Immediately-invoked lambda expression
    assert_same_result(
        r#"
        server { get "/" {
            return (x => x * x)(9)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_in_condition() {
    assert_same_result(
        r#"
        server { get "/" {
            let is_even = x => x % 2 == 0
            let result = is_even(4)
            return result
        } }
    "#,
    )
    .await;
}

// ══════════════════════════════════════════════════════════════════════════════
// Struct parity tests — creation, field access, mutation, and method dispatch.
//
// Tests marked "method call" exercise `CallNative` → `value_methods::call_method`
// which must handle user-defined struct methods to pass. Any regression in that
// path will show up here as a result-kind mismatch (exec=Ok, vm=Err).
// ══════════════════════════════════════════════════════════════════════════════

// ── Field access ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_string_field() {
    assert_same_result(
        r#"
        struct User { name: str, age: num }
        server { get "/" {
            let u = User { name: "Alice", age: 30 }
            return u.name
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_bool_field() {
    assert_same_result(
        r#"
        struct Flag { active: bool }
        server { get "/" {
            let f = Flag { active: true }
            return f.active
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_null_optional_field() {
    assert_same_result(
        r#"
        struct Thing { val }
        server { get "/" {
            let t = Thing { val: null }
            return t.val ?? 42
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_computed_fields() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let a = 5
            let p = Point { x: a * 2, y: a + 3 }
            return p.x + p.y
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_three_fields() {
    assert_same_result(
        r#"
        struct Color { r: num, g: num, b: num }
        server { get "/" {
            let c = Color { r: 255, g: 128, b: 0 }
            return c.r + c.g + c.b
        } }
    "#,
    )
    .await;
}

// ── Field mutation ────────────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_multiple_field_assigns() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            p.x = 10
            p.y = 20
            return p.x + p.y
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_field_assign_in_if() {
    assert_same_result(
        r#"
        struct Counter { v: num }
        server { get "/" {
            let c = Counter { v: 0 }
            if true { c.v = 99 }
            return c.v
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_field_assign_in_loop() {
    assert_same_result(
        r#"
        struct Acc { total: num }
        server { get "/" {
            let a = Acc { total: 0 }
            let i = 0
            while i < 5 {
                a.total = a.total + i
                i = i + 1
            }
            return a.total
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_field_assign_preserves_others() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 99 }
            p.x = 42
            return p.y
        } }
    "#,
    )
    .await;
}

// ── Method calls — user-defined struct methods ────────────────────────────────
// These require the VM to dispatch user methods through the function registry,
// not just built-in value methods. Failures here mean method dispatch is broken.

#[tokio::test]
async fn vm_exec_parity_struct_method_no_params() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) sum() { return self.x + self.y }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.sum()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_with_num_params() {
    assert_same_result(
        r#"
        struct Rect { w: num, h: num }
        fn (self: Rect) scale(factor: num) { return self.w * factor + self.h * factor }
        server { get "/" {
            let r = Rect { w: 4, h: 3 }
            return r.scale(2)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_mutates_self() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num) {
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
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_returns_bool() {
    assert_same_result(
        r#"
        struct Counter { val: num }
        fn (self: Counter) is_zero() { return self.val == 0 }
        server { get "/" {
            let c = Counter { val: 0 }
            return c.is_zero()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_returns_str() {
    assert_same_result(
        r#"
        struct Person { name: str }
        fn (self: Person) tag() { return self.name }
        server { get "/" {
            let p = Person { name: "Bob" }
            return p.tag()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_multiple_methods() {
    assert_same_result(
        r#"
        struct Rect { w: num, h: num }
        fn (self: Rect) area() { return self.w * self.h }
        fn (self: Rect) perimeter() { return 2 * (self.w + self.h) }
        server { get "/" {
            let r = Rect { w: 5, h: 3 }
            return r.area() + r.perimeter()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_call_another_method() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) magnitude_sq() { return self.x * self.x + self.y * self.y }
        fn (self: Point) bigger_than(threshold: num) { return self.magnitude_sq() > threshold }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.bigger_than(20)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_counter_inc() {
    assert_same_result(
        r#"
        struct Counter { val: num }
        fn (self: Counter) inc() { self.val = self.val + 1 }
        server { get "/" {
            let c = Counter { val: 0 }
            c.inc()
            c.inc()
            c.inc()
            return c.val
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_receives_struct_param() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) dist_sq(other: Point) {
            let dx = self.x - other.x
            let dy = self.y - other.y
            return dx * dx + dy * dy
        }
        server { get "/" {
            let p1 = Point { x: 3, y: 4 }
            let p2 = Point { x: 0, y: 0 }
            return p1.dist_sq(p2)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_with_string_interpolation() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) label() {
            return $"({self.x},{self.y})"
        }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.label()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_with_local_var() {
    assert_same_result(
        r#"
        struct Rect { w: num, h: num }
        fn (self: Rect) area_times(factor: num) {
            let area = self.w * self.h
            return area * factor
        }
        server { get "/" {
            let r = Rect { w: 4, h: 5 }
            return r.area_times(3)
        } }
    "#,
    )
    .await;
}

// ── Named functions involving structs ────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_named_fn_returning_struct() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn make_point(x, y) { return Point { x: x, y: y } }
        server { get "/" {
            let p = make_point(7, 8)
            return p.x + p.y
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_named_fn_taking_struct_param() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn sum_point(p: Point) { return p.x + p.y }
        server { get "/" {
            let pt = Point { x: 10, y: 20 }
            return sum_point(pt)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_named_fn_returning_struct_field() {
    assert_same_result(
        r#"
        struct Box { value: num }
        fn unbox(b: Box) { return b.value }
        server { get "/" {
            let b = Box { value: 42 }
            return unbox(b)
        } }
    "#,
    )
    .await;
}

// ── Struct in containers ──────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_in_list() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 5, y: 10 }
            let items = [p, p]
            return items[0].x
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_in_map_value() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 7, y: 3 }
            let m = { origin: p }
            return m.origin.x
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_list_of_structs_field_sum() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn sum_xs(pts) {
            let total = 0
            for p in pts { total = total + p.x }
            return total
        }
        server { get "/" {
            let pts = [
                Point { x: 1, y: 0 },
                Point { x: 2, y: 0 },
                Point { x: 3, y: 0 }
            ]
            return sum_xs(pts)
        } }
    "#,
    )
    .await;
}

// ── Multiple struct types ─────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_two_struct_types_independent() {
    assert_same_result(
        r#"
        struct Vec2 { x: num, y: num }
        struct Color { r: num, g: num, b: num }
        server { get "/" {
            let v = Vec2 { x: 3, y: 4 }
            let c = Color { r: 255, g: 0, b: 128 }
            return v.x + c.r
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_two_struct_types_with_methods() {
    assert_same_result(
        r#"
        struct Rect { w: num, h: num }
        fn (self: Rect) area() { return self.w * self.h }
        struct Circle { r: num }
        fn (self: Circle) diam() { return self.r * 2 }
        server { get "/" {
            let rect = Rect { w: 4, h: 5 }
            let circ = Circle { r: 3 }
            return rect.area() + circ.diam()
        } }
    "#,
    )
    .await;
}

// ── Struct in control flow ────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_in_if_condition() {
    assert_same_result(
        r#"
        struct Flag { active: bool }
        server { get "/" {
            let f = Flag { active: true }
            if f.active {
                return 1
            }
            return 0
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_created_in_if_branch() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let cond = true
            let x = 0
            if cond {
                let p = Point { x: 42, y: 0 }
                x = p.x
            }
            return x
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_used_across_if_else() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 10, y: 20 }
            let result = 0
            if p.x > 5 {
                result = p.x
            } else {
                result = p.y
            }
            return result
        } }
    "#,
    )
    .await;
}

// ── Optional member access ────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_optional_member_on_null() {
    assert_same_result(
        r#"
        struct Node { val: num }
        server { get "/" {
            let n = null
            return n?.val ?? 99
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_optional_member_on_struct() {
    assert_same_result(
        r#"
        struct Node { val: num }
        server { get "/" {
            let n = Node { val: 7 }
            return n?.val ?? 99
        } }
    "#,
    )
    .await;
}

// ── JSON serialisation ────────────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_json_serialization() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 1, y: 2 }
            return json(p)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_in_json_object() {
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        server { get "/" {
            let p = Point { x: 5, y: 10 }
            return json({ point: p, label: "origin" })
        } }
    "#,
    )
    .await;
}

// ── Full integration scenario ─────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_full_lifecycle() {
    // Create → read → mutate via method → read → compare field
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num) {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        fn (self: Point) magnitude_sq() { return self.x * self.x + self.y * self.y }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            p.translate(1, 0)
            p.x = p.x + 1
            return p.magnitude_sq()
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_two_types_full_scenario() {
    // Full structs.ryo style: two struct types, multiple methods, mutation
    assert_same_result(
        r#"
        struct Point { x: num, y: num }
        fn (self: Point) translate(dx: num, dy: num) {
            self.x = self.x + dx
            self.y = self.y + dy
        }
        fn (self: Point) sum() { return self.x + self.y }
        struct User { name: str, age: num }
        fn (self: User) adult() { return self.age >= 18 }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            p.translate(2, 1)
            let u = User { name: "Alice", age: 25 }
            return p.sum() + u.age
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_with_conditional_logic() {
    assert_same_result(
        r#"
        struct Range { lo: num, hi: num }
        fn (self: Range) contains(v: num) {
            return v >= self.lo && v <= self.hi
        }
        server { get "/" {
            let r = Range { lo: 10, hi: 20 }
            return r.contains(15)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_with_loop() {
    assert_same_result(
        r#"
        struct Acc { total: num }
        fn (self: Acc) add_up_to(n: num) {
            let i = 1
            while i <= n {
                self.total = self.total + i
                i = i + 1
            }
        }
        server { get "/" {
            let a = Acc { total: 0 }
            a.add_up_to(5)
            return a.total
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_method_if_else_branch() {
    assert_same_result(
        r#"
        struct Score { value: num }
        fn (self: Score) grade() {
            if self.value >= 90 {
                return "A"
            }
            if self.value >= 70 {
                return "B"
            }
            return "C"
        }
        server { get "/" {
            let s = Score { value: 85 }
            return s.grade()
        } }
    "#,
    )
    .await;
}
