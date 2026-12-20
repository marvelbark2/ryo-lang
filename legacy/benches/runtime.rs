//! Runtime subsystem benchmarks.
//!
//! This suite is intentionally source-agnostic: it measures generic runtime
//! machinery rather than any benchmark application shape.
//!
//! Run locally:
//!
//!     cargo bench --bench runtime

use std::{collections::HashSet, sync::Arc};

use criterion::{
    BatchSize, BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main,
};
use hyper::HeaderMap;

use ryo::{
    compiler::{ast::HttpMethod, lexer::lex_all, optimize, parser::Parser, resolver::Resolver},
    runtime::{
        builtins::{Builtin, bytes, core, encoding, json, math},
        exec::{Executor, PendingEvent, SendValue},
        functions::{FunctionRegistry, build_registry},
        gc,
        value::{FieldStore, GcCell, RcStr, RyoMap, StructInstance, StructLayout, Value},
    },
    server::{query::parse_query, routes::Router},
};

use ryo_jit::runtime_calls;

const RUNTIME_SOURCE: &str = r#"
fn add(a, b) {
  return a + b
}

fn make_numbers(n) {
  return range(0, n)
}

server {
  get "/json" {
    return json({ ok: true, answer: add(40, 2), nums: make_numbers(8) })
  }

  get "/item/{id}" {
    return json({ id: id })
  }
}
"#;

struct PreparedRuntime {
    program: ryo::compiler::ast::Program,
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<ryo::runtime::exec::VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
}

fn prepare_runtime(source: &str) -> PreparedRuntime {
    let tokens = lex_all(source).expect("runtime benchmark source should lex");
    let mut parser = Parser::new(tokens);
    let mut program = parser
        .parse_program()
        .expect("runtime benchmark source should parse");
    optimize::optimize_program(&mut program);

    let mut resolver = Resolver::new();
    resolver
        .resolve(&mut program)
        .expect("runtime benchmark source should resolve");
    let (resolutions, call_resolutions) = resolver.build_flat_arrays();
    let funcs = build_registry(&program, &resolver.blocking_fn_names);

    PreparedRuntime {
        program,
        funcs,
        resolutions,
        call_resolutions,
    }
}

fn executor(prepared: &PreparedRuntime) -> Executor {
    Executor::new_fast(
        Arc::clone(&prepared.funcs),
        Arc::clone(&prepared.resolutions),
        Arc::clone(&prepared.call_resolutions),
    )
}

fn arc_str(s: &str) -> RcStr {
    Arc::<str>::from(s)
}

fn small_row_map() -> RyoMap {
    let mut map = RyoMap::with_capacity(3);
    map.insert_new(arc_str("id"), Value::number(42.0));
    map.insert_new(arc_str("name"), Value::str("Ada"));
    map.insert_new(arc_str("active"), Value::bool_(true));
    map
}

fn large_map(fields: usize) -> RyoMap {
    let mut map = RyoMap::with_capacity(fields);
    for index in 0..fields {
        map.insert_new(
            Arc::<str>::from(format!("field_{index}").as_str()),
            Value::number(index as f64),
        );
    }
    map
}

fn json_fixture(rows: usize) -> Value {
    let mut out = Vec::with_capacity(rows);
    for index in 0..rows {
        let mut row = RyoMap::with_capacity(4);
        row.insert_new(arc_str("id"), Value::number(index as f64));
        row.insert_new(arc_str("name"), Value::str(format!("item-{index}")));
        row.insert_new(arc_str("ok"), Value::bool_(index % 2 == 0));
        row.insert_new(arc_str("score"), Value::number((index * 3) as f64));
        out.push(Value::map(row));
    }
    Value::list(out)
}

fn make_list_cycle() {
    let list = Value::list(Vec::new());
    {
        let mut guard = list.as_list_mut().expect("cycle fixture should be a list");
        guard.push(list.clone());
    }
    list.gc_promote();
    drop(list);
}

fn bench_values(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/values");

    group.bench_function("scalar_construct_and_access", |b| {
        b.iter(|| {
            let number = Value::number(black_box(1234.5));
            let flag = Value::bool_(black_box(true));
            black_box((number.as_number(), flag.as_bool(), Value::null().is_null()))
        });
    });

    group.bench_function("string_construct_clone_access", |b| {
        b.iter(|| {
            let value = Value::str(black_box("runtime-hot-string"));
            let cloned = value.clone();
            black_box((
                value.as_str_val().map(str::len),
                cloned.as_str_val().map(str::len),
            ))
        });
    });

    group.bench_function("small_map_insert_lookup", |b| {
        b.iter(|| {
            let map = small_row_map();
            black_box((
                map.get("id").and_then(Value::as_number),
                map.get("name").and_then(Value::as_str_val).map(str::len),
            ))
        });
    });

    group.bench_function("large_map_insert_lookup", |b| {
        b.iter(|| {
            let map = large_map(black_box(24));
            black_box(map.get("field_17").and_then(Value::as_number))
        });
    });

    let map_value = Value::map(small_row_map());
    group.bench_function("value_map_lock_lookup", |b| {
        b.iter(|| {
            let guard = map_value.as_map().expect("fixture should be a map");
            black_box(guard.get("name").and_then(Value::as_str_val).map(str::len))
        });
    });

    let stringify_value = Value::map(small_row_map());
    group.bench_function("stringify_small_map", |b| {
        b.iter(|| black_box(stringify_value.stringify()));
    });

    // Mimics the ORM projection per-row cost: create a struct instance reusing an
    // already-interned model name. Measures the `type_name` allocation per row.
    let model_name = arc_str("OrderRow");
    group.bench_function("struct_instance_project_row", |b| {
        b.iter(|| {
            let inst = Value::struct_instance(StructInstance {
                type_name: model_name.clone(),
                fields: GcCell::new(small_row_map().into()),
            });
            black_box(inst)
        });
    });

    // Slot-backed construction (#3): the same 3-field row, but the shared layout
    // is built once and each row stores only a `[Value]` slot array (no per-row
    // key allocations). This is the projection's per-row cost after slot-indexing.
    let slot_layout = StructLayout::new(
        arc_str("OrderRow"),
        [arc_str("id"), arc_str("name"), arc_str("active")],
    );
    group.bench_function("struct_instance_from_slots", |b| {
        b.iter(|| {
            let vals: Box<[Value]> = vec![
                Value::number(42.0),
                Value::str("Ada"),
                Value::bool_(true),
            ]
            .into_boxed_slice();
            let inst = Value::struct_instance(StructInstance {
                type_name: model_name.clone(),
                fields: GcCell::new(FieldStore::from_slots(slot_layout.clone(), vals)),
            });
            black_box(inst)
        });
    });

    group.finish();
}

fn bench_gc_values(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/gc_values");

    group.bench_function("collect_empty", |b| {
        b.iter(|| black_box(gc::collect_cycles()));
    });

    group.bench_function("leaf_containers_create", |b| {
        b.iter(|| {
            let mut values = Vec::with_capacity(black_box(64));
            for index in 0..64 {
                values.push(Value::list(vec![Value::number(index as f64)]));
            }
            black_box(values)
        });
    });

    group.bench_function("cycles_create_and_collect", |b| {
        b.iter(|| {
            for _ in 0..64 {
                make_list_cycle();
            }
            black_box(gc::collect_cycles())
        });
    });

    group.bench_function("container_count", |b| {
        b.iter(|| black_box(gc::container_count()));
    });

    group.finish();
}

fn bench_gc_pauses(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/gc_pauses");

    // Hot path: LOCAL_ALLOCS < GC_THRESHOLD → pure thread-local load, ~2 ns.
    // This check runs after every request; keeping it noise-free is critical.
    group.bench_function("collect_if_needed_noop", |b| {
        b.iter(|| black_box(gc::collect_if_needed()));
    });

    // Pause scanning N already-dead weak entries (Arc freed before collection).
    // Represents the common fast path: short-lived containers freed before GC fires.
    for &n in &[64usize, 256, 1024] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("pause_dead_entries", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let items: Vec<Value> = (0..n)
                        .map(|_| Value::list(vec![Value::number(1.0)]))
                        .collect();
                    for v in &items {
                        v.gc_promote();
                    }
                    drop(items); // Weaks in GEN0 are now dead
                },
                |_| black_box(gc::collect_cycles()),
                BatchSize::SmallInput,
            );
        });
    }

    // Pause scanning N live non-cyclic survivors (all promoted to GEN1).
    // Represents long-lived containers that survive every collection round.
    for &n in &[64usize, 256, 1024] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("pause_live_survivors", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    let items: Vec<Value> = (0..n)
                        .map(|_| Value::list(vec![Value::number(1.0)]))
                        .collect();
                    for v in &items {
                        v.gc_promote();
                    }
                    items
                },
                |items| {
                    let freed = black_box(gc::collect_cycles());
                    drop(items);
                    freed
                },
                BatchSize::SmallInput,
            );
        });
    }

    // Pause breaking N reference cycles (worst case: O(N) pointer-graph walk).
    // Each cycle is a self-referential list — the minimal possible cycle.
    for &n in &[16usize, 64, 256] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("pause_break_cycles", n), &n, |b, &n| {
            b.iter_batched(
                || {
                    for _ in 0..n {
                        make_list_cycle();
                    }
                },
                |_| black_box(gc::collect_cycles()),
                BatchSize::SmallInput,
            );
        });
    }

    group.finish();
}

fn bench_builtin_values(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/builtins_values");

    let number_text = [Value::str("12345.25")];
    group.bench_function("core_to_number", |b| {
        b.iter(|| black_box(core::call(Builtin::ToNumber, black_box(&number_text))));
    });

    let range_args = [Value::number(0.0), Value::number(256.0)];
    group.throughput(Throughput::Elements(256));
    group.bench_function("core_range_256", |b| {
        b.iter(|| black_box(core::call(Builtin::Range, black_box(&range_args))));
    });

    let json_value = json_fixture(16);
    group.bench_function("core_json_response_16_rows", |b| {
        b.iter(|| black_box(core::call(Builtin::Json, black_box(&[json_value.clone()]))));
    });

    let math_args = [Value::number(144.0)];
    group.bench_function("math_sqrt", |b| {
        b.iter(|| black_box(math::call("__math_sqrt", black_box(&math_args))));
    });

    let bytes_arg = [Value::str("hello runtime")];
    group.bench_function("bytes_from_str", |b| {
        b.iter(|| black_box(bytes::call("__bytes_from_str", black_box(&bytes_arg))));
    });

    let encoding_arg = [Value::str("hello runtime")];
    group.bench_function("encoding_b64_encode", |b| {
        b.iter(|| {
            black_box(encoding::call(
                "__encoding_b64_encode",
                black_box(&encoding_arg),
            ))
        });
    });

    group.finish();
}

fn bench_json_runtime(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/json");
    for rows in [1usize, 16, 128] {
        let value = json_fixture(rows);
        group.throughput(Throughput::Elements(rows as u64));
        group.bench_with_input(
            BenchmarkId::new("to_json_rows", rows),
            &value,
            |b, value| {
                b.iter(|| black_box(json::to_json(black_box(value)).unwrap()));
            },
        );

        group.bench_with_input(
            BenchmarkId::new("write_json_rows", rows),
            &value,
            |b, value| {
                let mut buffer = String::with_capacity(rows * 48);
                b.iter(|| {
                    buffer.clear();
                    json::write_json(black_box(value), black_box(&mut buffer)).unwrap();
                    black_box(buffer.len())
                });
            },
        );
    }
    group.finish();
}

fn bench_executor(c: &mut Criterion) {
    let prepared = prepare_runtime(RUNTIME_SOURCE);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime should build");
    let add_idx = prepared
        .funcs
        .get_index("add")
        .expect("add function should exist");
    let make_numbers_idx = prepared
        .funcs
        .get_index("make_numbers")
        .expect("make_numbers function should exist");
    let json_route = prepared
        .program
        .server
        .routes
        .iter()
        .find(|route| route.path == "/json")
        .expect("json route should exist")
        .handler
        .clone();

    let mut group = c.benchmark_group("runtime/executor");

    group.bench_function("construct_executor", |b| {
        b.iter(|| black_box(executor(black_box(&prepared))));
    });

    // Warm pool-cycle: acquire an Executor from the thread-local pool then
    // release it back. This exercises the acquire_fast → release hot path
    // that event_bus.rs and scheduler.rs both use after the runtime-reuse patch.
    group.bench_function("acquire_fast_release_cycle", |b| {
        b.iter(|| {
            let exec = Executor::acquire_fast(
                Arc::clone(&prepared.funcs),
                Arc::clone(&prepared.resolutions),
                Arc::clone(&prepared.call_resolutions),
            );
            black_box(&exec);
            exec.release();
        });
    });

    group.bench_function("execute_user_fn_add", |b| {
        b.iter(|| {
            let mut exec = executor(&prepared);
            runtime
                .block_on(exec.execute_user_fn(
                    add_idx,
                    black_box(&[Value::number(40.0), Value::number(2.0)]),
                ))
                .unwrap()
        });
    });

    group.bench_function("execute_user_fn_range", |b| {
        b.iter(|| {
            let mut exec = executor(&prepared);
            runtime
                .block_on(exec.execute_user_fn(make_numbers_idx, black_box(&[Value::number(64.0)])))
                .unwrap()
        });
    });

    group.bench_function("execute_route_json", |b| {
        b.iter(|| {
            let mut exec = executor(&prepared);
            runtime
                .block_on(exec.execute_fn(black_box(&json_route)))
                .unwrap()
        });
    });

    group.finish();
}

fn bench_requests(c: &mut Criterion) {
    let prepared = prepare_runtime(RUNTIME_SOURCE);
    let router = Router::compile(&prepared.program);

    let mut group = c.benchmark_group("runtime/requests");

    group.bench_function("router_exact_match", |b| {
        b.iter(|| {
            black_box(
                router
                    .find_for_host(HttpMethod::Get, black_box("/json"), None)
                    .unwrap(),
            )
        });
    });

    group.bench_function("router_param_match", |b| {
        b.iter(|| {
            black_box(
                router
                    .find_for_host(HttpMethod::Get, black_box("/item/42"), None)
                    .unwrap(),
            )
        });
    });

    let query = "name=Ada%20Lovelace&active=true&limit=25&offset=100&tag=runtime";
    group.throughput(Throughput::Bytes(query.len() as u64));
    group.bench_function("query_parse_common", |b| {
        b.iter(|| black_box(parse_query(black_box(query))));
    });

    let mut headers = HeaderMap::new();
    headers.insert("x-request-id", "bench-123".parse().unwrap());
    headers.insert("content-type", "application/json".parse().unwrap());
    group.bench_function("headers_iterate_normalize", |b| {
        b.iter(|| {
            // Mirrors the production path in routing.rs: RyoMap + stack-buffer
            // normalization (no per-header String alloc for names ≤ 64 bytes).
            let mut map = RyoMap::with_capacity(headers.len());
            for (name, value) in headers.iter() {
                if let Ok(s) = value.to_str() {
                    let name_bytes = name.as_str().as_bytes();
                    let key: Arc<str> = if name_bytes.len() <= 64 {
                        let mut key_buf = [0u8; 64];
                        for (i, &b) in name_bytes.iter().enumerate() {
                            key_buf[i] = if b == b'-' { b'_' } else { b };
                        }
                        // SAFETY: '-'→'_' preserves ASCII/UTF-8
                        Arc::from(unsafe {
                            std::str::from_utf8_unchecked(&key_buf[..name_bytes.len()])
                        })
                    } else {
                        Arc::from(name.as_str().replace('-', "_").as_str())
                    };
                    map.insert(key, Value::str(s));
                }
            }
            black_box(map)
        });
    });

    group.finish();
}

fn setup_sqlite_plan_db(runtime: &tokio::runtime::Runtime) -> String {
    let path = std::env::temp_dir()
        .join(format!("ryo-runtime-bench-{}.sqlite", std::process::id()))
        .to_string_lossy()
        .into_owned();
    let _ = std::fs::remove_file(&path);

    runtime.block_on(async {
        ryo::runtime::sqlite::config_execute(
            "runtime_bench",
            &path,
            "create table items (id integer primary key, name text not null, score real not null)",
            &[],
            None,
        )
        .await
        .expect("benchmark sqlite table should be created");

        for id in 1..=128 {
            let params = [
                Value::number(id as f64),
                Value::str(format!("item-{id}")),
                Value::number((id * 7) as f64),
            ];
            ryo::runtime::sqlite::config_execute_plan(
                "runtime_bench",
                &path,
                "insert into items (id, name, score) values (?, ?, ?)",
                &params,
                None,
            )
            .await
            .expect("benchmark sqlite row should insert");
        }
    });

    path
}

fn bench_db_plans(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime should build");
    let db_path = setup_sqlite_plan_db(&runtime);
    let mut group = c.benchmark_group("runtime/db_plans");

    let one_param = [Value::number(42.0)];
    group.bench_function("sqlite_query_one_plan", |b| {
        b.iter(|| {
            runtime
                .block_on(ryo::runtime::sqlite::config_query_one_plan(
                    "runtime_bench",
                    black_box(&db_path),
                    black_box("select id, name, score from items where id = ?"),
                    black_box(&one_param),
                    None,
                ))
                .unwrap()
        });
    });

    let limit_param = [Value::number(16.0)];
    group.throughput(Throughput::Elements(16));
    group.bench_function("sqlite_query_plan_limit_16", |b| {
        b.iter(|| {
            runtime
                .block_on(ryo::runtime::sqlite::config_query_plan(
                    "runtime_bench",
                    black_box(&db_path),
                    black_box("select id, name, score from items order by id limit ?"),
                    black_box(&limit_param),
                    None,
                ))
                .unwrap()
        });
    });

    let _ = std::fs::remove_file(&db_path);
    group.finish();
}

fn bench_event_bus(c: &mut Criterion) {
    let prepared = prepare_runtime(RUNTIME_SOURCE);
    let shared = Arc::new(ryo::runtime::event_bus::SharedExecutorState {
        funcs: Arc::clone(&prepared.funcs),
        resolutions: Arc::clone(&prepared.resolutions),
        call_resolutions: Arc::clone(&prepared.call_resolutions),
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("benchmark runtime should build");
    let bus = runtime.block_on(async { ryo::runtime::event_bus::EventBus::start(shared) });

    let mut group = c.benchmark_group("runtime/event_bus");
    group.bench_function("subscribe", |b| {
        b.iter(|| black_box(bus.subscribe(black_box("BenchEvent"))));
    });

    // Emit into a bus with no subscribers — pure channel enqueue cost.
    group.bench_function("emit_no_subscriber", |b| {
        b.iter(|| {
            bus.emit(PendingEvent {
                event_name: black_box("BenchNoSub").to_string(),
                fields: vec![],
            });
        });
    });

    // Emit into a bus with one active SSE subscriber — exercises the
    // broadcast + try_send path added alongside the runtime-reuse patch.
    group.bench_function("emit_with_subscriber", |b| {
        let _rx = bus.subscribe("BenchWithSub");
        b.iter(|| {
            bus.emit(PendingEvent {
                event_name: black_box("BenchWithSub").to_string(),
                fields: vec![
                    ("id".to_string(), SendValue::Number(black_box(1.0))),
                    ("tag".to_string(), SendValue::Str("bench".to_string())),
                ],
            });
        });
    });

    group.finish();
}

fn bench_jit_runtime_calls(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/jit_trampolines");
    let lhs = Value::number(40.0).to_bits();
    let rhs = Value::number(2.0).to_bits();
    let list = Value::list((0..32).map(|index| Value::number(index as f64)).collect());

    group.bench_function("rt_value_add_numbers", |b| {
        b.iter(|| unsafe {
            black_box(runtime_calls::rt_value_add(
                std::ptr::null_mut(),
                black_box(lhs),
                black_box(rhs),
            ))
        });
    });

    group.bench_function("rt_value_eq_numbers", |b| {
        b.iter(|| unsafe {
            black_box(runtime_calls::rt_value_eq(
                std::ptr::null_mut(),
                black_box(lhs),
                black_box(rhs),
            ))
        });
    });

    group.bench_function("rt_iter_len_list", |b| {
        b.iter(|| unsafe {
            black_box(runtime_calls::rt_iter_len(
                std::ptr::null_mut(),
                black_box(list.to_bits()),
            ))
        });
    });

    group.finish();
}

fn bench_registry_and_resolver(c: &mut Criterion) {
    let tokens = lex_all(RUNTIME_SOURCE).expect("benchmark source should lex");
    let mut parser = Parser::new(tokens);
    let mut program = parser
        .parse_program()
        .expect("benchmark source should parse");
    optimize::optimize_program(&mut program);
    let mut resolver = Resolver::new();
    resolver
        .resolve(&mut program)
        .expect("benchmark source should resolve");

    let mut group = c.benchmark_group("runtime/registry_resolver");
    group.bench_function("build_function_registry", |b| {
        let blocking = HashSet::new();
        b.iter(|| black_box(build_registry(black_box(&program), black_box(&blocking))));
    });
    group.bench_function("build_flat_resolution_arrays", |b| {
        b.iter(|| black_box(resolver.build_flat_arrays()));
    });
    group.finish();
}

/// Ryo source that exercises the hot path seen in the profiler:
///
///   execute_block_collecting_emits          (parallel worker, iter.rs)
///     → execute_user_fn / execute_user_fn_inner  (call.rs)
///       → eval_expr pipeline expression          (eval.rs)
///         → handle_pipeline_builtin / reduce     (eval.rs)
///           → reduce_iterable_with_ops           (stream.rs)
///             → call_lambda_inner / eval_expr    (stream.rs / eval.rs)
///               → Env::get → Value::clone        (env.rs / value/mod.rs)
///
/// Two flavours:
///  • pure_reduce — `execute_user_fn` calling `reduce_sum` directly.
///    Isolates the `handle_pipeline_builtin → Value::clone` hot path.
///  • parallel_reduce — route handler with `parallel { i => emit reduce_sum(...) }`.
///    Exercises the full stack-trace path including `execute_block_collecting_emits`.
const REDUCE_PIPELINE_SOURCE: &str = r#"
fn reduce_sum(arr) {
  return arr |> reduce((acc, x) => acc + x, 0)
}

server {
  get "/par_reduce" {
    let result = parallel(range(0, 4), limit: 4, keep_order: false) { i =>
      emit reduce_sum(range(0, 64))
    }
    return json({ total: result })
  }
}
"#;

fn bench_reduce_pipeline(c: &mut Criterion) {
    let prepared = prepare_runtime(REDUCE_PIPELINE_SOURCE);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("reduce pipeline benchmark runtime should build");

    let reduce_sum_idx = prepared
        .funcs
        .get_index("reduce_sum")
        .expect("reduce_sum function should exist in REDUCE_PIPELINE_SOURCE");

    let par_reduce_route = prepared
        .program
        .server
        .routes
        .iter()
        .find(|r| r.path == "/par_reduce")
        .expect("/par_reduce route should exist in REDUCE_PIPELINE_SOURCE")
        .handler
        .clone();

    let mut group = c.benchmark_group("runtime/reduce_pipeline");

    // ── Pure reduce: execute_user_fn → handle_pipeline_builtin → Value::clone ──
    for &n in &[16usize, 64, 256] {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("pure_reduce", n), &n, |b, &n| {
            b.iter(|| {
                let mut exec = executor(&prepared);
                runtime
                    .block_on(exec.execute_user_fn(
                        reduce_sum_idx,
                        black_box(&[Value::list(
                            (0..n).map(|i| Value::number(i as f64)).collect(),
                        )]),
                    ))
                    .unwrap()
            });
        });
    }

    // ── Parallel reduce: full stack-trace path ────────────────────────────────
    // parallel(range(0,4), limit:4) { i => emit reduce_sum(range(0,64)) }
    // Each call spawns 4 blocking workers; each worker runs
    // execute_block_collecting_emits → execute_user_fn → reduce → Value::clone.
    group.throughput(Throughput::Elements(4 * 64));
    group.bench_function("parallel_reduce_4x64", |b| {
        b.iter(|| {
            let mut exec = executor(&prepared);
            runtime
                .block_on(exec.execute_fn(black_box(&par_reduce_route)))
                .unwrap()
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_values,
    bench_gc_values,
    bench_gc_pauses,
    bench_builtin_values,
    bench_json_runtime,
    bench_executor,
    bench_requests,
    bench_db_plans,
    bench_event_bus,
    bench_jit_runtime_calls,
    bench_registry_and_resolver,
    bench_reduce_pipeline,
);
criterion_main!(benches);
