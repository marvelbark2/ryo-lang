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

fn eval_list(src: &str) -> Vec<f64> {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::List(list) => list
            .iter()
            .map(|v| v.as_number().expect("Expected number in list"))
            .collect(),
        _ => panic!("Expected List, got {:?}", val),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// STREAM BASICS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_simple_emit() {
    let src = r#"
fn nums() {
  return stream {
    emit 1
    emit 2
    emit 3
  }
}
server {
  get "/test" {
    let result = []
    for n in nums() {
      result.push(n)
    }
    return result
  }
}
"#;
    assert_eq!(eval_list(src), vec![1.0, 2.0, 3.0]);
}

#[test]
fn stream_while_emit() {
    let src = r#"
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    let result = []
    for n in counter(5) {
      result.push(n)
    }
    return result
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn stream_fibonacci() {
    let src = r#"
fn fib() {
  return stream {
    let a = 0
    let b = 1
    let count = 0
    while count < 10 {
      emit a
      let temp = a
      a = b
      b = temp + b
      count = count + 1
    }
  }
}
server {
  get "/test" {
    let result = []
    for n in fib() {
      result.push(n)
    }
    return result
  }
}
"#;
    assert_eq!(
        eval_list(src),
        vec![0.0, 1.0, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0, 21.0, 34.0]
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// TAKE BUILTIN
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_take() {
    let src = r#"
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    return take(counter(100), 5)
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
}

// ═══════════════════════════════════════════════════════════════════════════
// PIPE OPERATOR |>
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_pipe_take() {
    let src = r#"
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    return counter(100) |> take(5)
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn stream_pipe_chain() {
    let src = r#"
fn counter(max) {
  return stream {
    let i = 0
    while i < max {
      emit i
      i = i + 1
    }
  }
}
fn only_even(source) {
  return stream {
    for n in source {
      if n % 2 == 0 {
        emit n
      }
    }
  }
}
server {
  get "/test" {
    return counter(20) |> only_even |> take(5)
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 2.0, 4.0, 6.0, 8.0]);
}

// ═══════════════════════════════════════════════════════════════════════════
// LOOP IN STREAM
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_loop_with_break() {
    let src = r#"
fn counting() {
  return stream {
    let i = 1
    loop {
      emit i
      i = i + 1
      if i > 5 {
        break
      }
    }
  }
}
server {
  get "/test" {
    let result = []
    for n in counting() {
      result.push(n)
    }
    return result
  }
}
"#;
    assert_eq!(eval_list(src), vec![1.0, 2.0, 3.0, 4.0, 5.0]);
}

#[test]
fn stream_loop_with_take() {
    let src = r#"
fn infinite() {
  return stream {
    let i = 0
    loop {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    return infinite() |> take(3)
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 1.0, 2.0]);
}

#[test]
fn for_in_stream_breaks_without_materializing() {
    let src = r#"
fn infinite() {
  return stream {
    let i = 0
    loop {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    let result = []
    for n in infinite() {
      if n >= 5 {
        break
      }
      result.push(n)
    }
    return result
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn for_in_lazy_pipeline_breaks_without_materializing() {
    let src = r#"
fn infinite() {
  return stream {
    let i = 0
    loop {
      emit i
      i = i + 1
    }
  }
}
server {
  get "/test" {
    let result = []
    let seen = 0
    for n in infinite() |> filter(x => x % 2 == 0) {
      result.push(n)
      seen = seen + 1
      if seen >= 4 {
        break
      }
    }
    return result
  }
}
"#;
    assert_eq!(eval_list(src), vec![0.0, 2.0, 4.0, 6.0]);
}

// ═══════════════════════════════════════════════════════════════════════════
// FIBONACCI WITH PIPE + TAKE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_fib_pipe_take() {
    let src = r#"
fn fib() {
  return stream {
    let a = 0
    let b = 1
    let count = 0
    while count < 100 {
      emit a
      let temp = a
      a = b
      b = temp + b
      count = count + 1
    }
  }
}
server {
  get "/test" {
    return fib() |> take(8)
  }
}
"#;
    assert_eq!(
        eval_list(src),
        vec![0.0, 1.0, 1.0, 2.0, 3.0, 5.0, 8.0, 13.0]
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// RETRY DELAYS PATTERN
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn stream_retry_delays() {
    let src = r#"
fn retry_delays() {
  return stream {
    let delay = 100
    let max = 5000
    let count = 0
    while count < 20 {
      emit delay
      let next = delay * 2
      if next > max {
        delay = max
      } else {
        delay = next
      }
      count = count + 1
    }
  }
}
server {
  get "/test" {
    return retry_delays() |> take(6)
  }
}
"#;
    assert_eq!(
        eval_list(src),
        vec![100.0, 200.0, 400.0, 800.0, 1600.0, 3200.0]
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// PIPE ON LISTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pipe_take_on_list() {
    let src = r#"
server {
  get "/test" {
    return [10, 20, 30, 40, 50] |> take(3)
  }
}
"#;
    assert_eq!(eval_list(src), vec![10.0, 20.0, 30.0]);
}

// ═══════════════════════════════════════════════════════════════════════════
// PLUS EQUALS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn plus_equals_operator() {
    let src = r#"
fn add_up() {
  let x = 0
  x += 10
  x += 5
  return x
}
server {
  get "/test" {
    let result = add_up()
    return result
  }
}
"#;
    let val = run_route(src).expect("Route execution failed");
    assert_eq!(val.as_number(), Some(15.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// LAMBDA / ARROW FUNCTION BASICS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn lambda_single_param() {
    let src = r#"
fn apply(f, x) {
  return f
}
server { get "/test" {
  let double = x => x * 2
  return double
} }
"#;
    let val = run_route(src).unwrap();
    // Lambda is a value — stringify returns "<lambda>"
    assert_eq!(val.stringify(), "<lambda>");
}

#[test]
fn lambda_map_list_eager() {
    let nums = eval_list(
        r#"
server { get "/test" {
  let items = [1, 2, 3, 4, 5]
  return map(items, x => x * 10)
} }
"#,
    );
    assert_eq!(nums, vec![10.0, 20.0, 30.0, 40.0, 50.0]);
}

#[test]
fn lambda_filter_then_collect() {
    let nums = eval_list(
        r#"
server { get "/test" {
  let items = [1, 2, 3, 4, 5, 6, 7, 8]
  let evens = filter(items, x => x % 2 == 0)
  return collect(evens)
} }
"#,
    );
    assert_eq!(nums, vec![2.0, 4.0, 6.0, 8.0]);
}

#[test]
fn lambda_multi_param() {
    let src = r#"
server { get "/test" {
  let items = [1, 2, 3, 4]
  return reduce(items, (acc, x) => acc + x, 0)
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn lambda_sum_builtin() {
    let src = r#"
server { get "/test" {
  let items = [10, 20, 30]
  return sum(items)
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(60.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// PIPE + LAMBDA PIPELINES (eager on lists)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pipe_map_list() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return [1, 2, 3] |> map(x => x + 100)
} }
"#,
    );
    assert_eq!(nums, vec![101.0, 102.0, 103.0]);
}

#[test]
fn pipe_filter_take_list() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]
    |> filter(x => x % 3 == 0)
    |> take(2)
} }
"#,
    );
    assert_eq!(nums, vec![3.0, 6.0]);
}

#[test]
fn pipe_map_filter_collect() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return [1, 2, 3, 4, 5]
    |> map(x => x * 2)
    |> filter(x => x > 4)
    |> collect()
} }
"#,
    );
    // map → [2, 4, 6, 8, 10], filter > 4 → [6, 8, 10]
    assert_eq!(nums, vec![6.0, 8.0, 10.0]);
}

#[test]
fn async_method_maps_list() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return [1, 2, 3, 4].async(x => x * 10, 2)
} }
"#,
    );
    assert_eq!(nums, vec![10.0, 20.0, 30.0, 40.0]);
}

#[test]
fn pipe_async_maps_list() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return [1, 2, 3, 4] |> async(x => x + 100, 3)
} }
"#,
    );
    assert_eq!(nums, vec![101.0, 102.0, 103.0, 104.0]);
}

#[test]
fn async_function_maps_list() {
    let nums = eval_list(
        r#"
server { get "/test" {
  return async([1, 2, 3], x => x * x, 2)
} }
"#,
    );
    assert_eq!(nums, vec![1.0, 4.0, 9.0]);
}

#[test]
fn async_maps_lazy_stream_after_filter() {
    let nums = eval_list(
        r#"
fn nums() {
  return stream {
    let i = 1
    while i <= 6 {
      emit i
      i = i + 1
    }
  }
}

server { get "/test" {
  return nums()
    |> filter(x => x % 2 == 0)
    |> async(x => x * 5, 3)
} }
"#,
    );
    assert_eq!(nums, vec![10.0, 20.0, 30.0]);
}

#[test]
fn async_maps_taken_infinite_stream() {
    let nums = eval_list(
        r#"
fn nums() {
  return stream {
    let i = 1
    loop {
      emit i
      i = i + 1
    }
  }
}

server { get "/test" {
  return nums()
    |> take(4)
    |> async(x => x + 10, 2)
} }
"#,
    );
    assert_eq!(nums, vec![11.0, 12.0, 13.0, 14.0]);
}

#[test]
fn discarded_pipe_async_still_executes_and_propagates_errors() {
    let err = run_route(
        r#"
  server { get "/test" {
    [1, 2, 3] |> async(x => 10 / (x - x), 2)
    return "ok"
  } }
  "#,
    )
    .expect_err("discarded async should still execute its lambda");

    assert!(err.contains("Division by zero"), "unexpected error: {err}");
}

#[test]
fn discarded_pipe_async_stream_source_still_executes_and_propagates_errors() {
    let err = run_route(
        r#"
fn nums() {
  return stream {
    let i = 1
    loop {
      emit i
      i = i + 1
    }
  }
}

server { get "/test" {
  nums()
    |> take(4)
    |> async(x => 10 / (x - x), 2)
  return "ok"
} }
"#,
    )
    .expect_err("discarded async over streams should still execute its lambda");

    assert!(err.contains("Division by zero"), "unexpected error: {err}");
}

#[test]
fn pipe_reduce_over_list() {
    let src = r#"
server { get "/test" {
  return [1, 2, 3, 4, 5] |> reduce((acc, x) => acc + x, 0)
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(15.0));
}

#[test]
fn pipe_sum_over_list() {
    let src = r#"
server { get "/test" {
  return [10, 20, 30] |> sum()
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(60.0));
}

// ═══════════════════════════════════════════════════════════════════════════
// LAZY STREAM PIPELINES — prove laziness
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn lazy_stream_filter_take() {
    // Infinite stream → filter → take(5) must terminate and be fast.
    // Only ~5000 items should be generated (not infinite!).
    let nums = eval_list(
        r#"
fn naturals() {
  return stream {
    let i = 0
    loop {
      emit i
      i = i + 1
    }
  }
}
server { get "/test" {
  return naturals()
    |> filter(x => x % 1000 == 0)
    |> take(5)
} }
"#,
    );
    // 0, 1000, 2000, 3000, 4000
    assert_eq!(nums, vec![0.0, 1000.0, 2000.0, 3000.0, 4000.0]);
}

#[test]
fn lazy_stream_map_take() {
    // Infinite stream → map → take(3)
    let nums = eval_list(
        r#"
fn counter() {
  return stream {
    let i = 1
    loop {
      emit i
      i = i + 1
    }
  }
}
server { get "/test" {
  return counter()
    |> map(x => x * x)
    |> take(5)
} }
"#,
    );
    assert_eq!(nums, vec![1.0, 4.0, 9.0, 16.0, 25.0]);
}

#[test]
fn lazy_stream_map_filter_take() {
    // Infinite stream → map → filter → take  (chained lazy ops)
    let nums = eval_list(
        r#"
fn naturals() {
  return stream {
    let i = 0
    loop {
      emit i
      i = i + 1
    }
  }
}
server { get "/test" {
  return naturals()
    |> map(x => x * 2)
    |> filter(x => x > 100)
    |> take(4)
} }
"#,
    );
    // naturals: 0,1,2,... → map *2: 0,2,4,...  → filter >100: 102,104,106,108
    assert_eq!(nums, vec![102.0, 104.0, 106.0, 108.0]);
}

#[test]
fn lazy_stream_collect_finite() {
    // Finite stream → filter → collect()
    let nums = eval_list(
        r#"
fn small() {
  return stream {
    emit 1
    emit 2
    emit 3
    emit 4
    emit 5
  }
}
server { get "/test" {
  return small()
    |> filter(x => x > 2)
    |> collect()
} }
"#,
    );
    assert_eq!(nums, vec![3.0, 4.0, 5.0]);
}

#[test]
fn lazy_stream_sum_finite() {
    let src = r#"
fn nums() {
  return stream {
    emit 10
    emit 20
    emit 30
  }
}
server { get "/test" {
  return nums()
    |> map(x => x + 1)
    |> sum()
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(63.0)); // 11 + 21 + 31
}

#[test]
fn lazy_stream_reduce_finite() {
    let src = r#"
fn nums() {
  return stream {
    emit 1
    emit 2
    emit 3
  }
}
server { get "/test" {
  return nums()
    |> map(x => x * 10)
    |> reduce((acc, x) => acc + x, 0)
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(60.0)); // 10 + 20 + 30
}

#[test]
fn lazy_large_list_filter_take_is_fast() {
    // range(0, 1_000_000) |> filter |> take(3) — proves laziness on list source.
    // filter returns a lazy stream, take materializes only 3 items.
    let nums = eval_list(
        r#"
server { get "/test" {
  return range(0, 1000000)
    |> filter(x => x % 100000 == 0)
    |> take(3)
} }
"#,
    );
    assert_eq!(nums, vec![0.0, 100000.0, 200000.0]);
}

#[test]
fn lazy_stream_fn_sugar_pipeline() {
    // Test stream fn sugar with lazy pipeline
    let nums = eval_list(
        r#"
stream fn fib_stream() {
  let a = 0
  let b = 1
  loop {
    emit a
    let temp = a + b
    a = b
    b = temp
  }
}
server { get "/test" {
  return fib_stream()
    |> filter(x => x > 10)
    |> take(5)
} }
"#,
    );
    // Fibonacci: 0,1,1,2,3,5,8,13,21,34,55,89,...
    // filter >10: 13, 21, 34, 55, 89
    assert_eq!(nums, vec![13.0, 21.0, 34.0, 55.0, 89.0]);
}

#[test]
fn lazy_pipeline_count() {
    let src = r#"
server { get "/test" {
  return [1, 2, 3, 4, 5]
    |> filter(x => x > 2)
    |> count()
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn pipeline_group_by_list() {
    let src = r#"
server { get "/test" {
  let grouped = [1, 2, 3, 4, 5]
    |> group_by(x => x % 2)
  return grouped.get_key("0").len() * 10 + grouped.get_key("1").len()
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(23.0));
}

#[test]
fn list_stream_pipe_filter_map_group_by() {
    let src = r#"
server { get "/test" {
  let rows = [["alpha", 1], ["beta", 2], ["alpha", 3]]
  let grouped = rows.stream()
    |> filter(row => row[1] != 2)
    |> group_by(row => row[0])

  return grouped.get_key("alpha").len()
} }
"#;
    let val = run_route(src).unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn lambda_captures_closure() {
    // Lambda should capture variables from enclosing scope
    let nums = eval_list(
        r#"
server { get "/test" {
  let multiplier = 7
  return [1, 2, 3] |> map(x => x * multiplier)
} }
"#,
    );
    assert_eq!(nums, vec![7.0, 14.0, 21.0]);
}

#[test]
#[ignore = "Not decided if lambda fn will be globally usable or only as inline expressions. If global, this should work; if not, this test can be removed."]
fn lambda_capture_write_back_spec() {
    let val = run_route(
        r#"
  server { get "/test" {
    let acc = 1
    let f = x => acc = acc + x
    // Calling lambda by variable is expected to mutate acc in-place.
    // This currently does not work with snapshot capture semantics.
    f(5)
    return acc
  } }
  "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(6.0));
}

#[test]
#[ignore = "Not decided if lambda fn will be globally usable or only as inline expressions. If global, this should work; if not, this test can be removed."]
fn lambda_first_class_invocation_spec() {
    let val = run_route(
        r#"
  server { get "/test" {
    let double = x => x * 2
    return double(21)
  } }
  "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}
