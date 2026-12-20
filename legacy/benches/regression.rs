//! Regression benchmarks (roadmap #58).
//!
//! Criterion benches for hot compiler/runtime paths. CI compares the
//! current run against a committed baseline in
//! `benches/baseline.json` and fails if any bench regresses by more
//! than the configured threshold (see `scripts/check_bench_regression.sh`).
//!
//! Run locally:
//!
//!     cargo bench --bench regression
//!
//! Update the baseline after an intentional perf change:
//!
//!     cargo bench --bench regression -- --save-baseline main

use criterion::{BenchmarkId, Criterion, Throughput, black_box, criterion_group, criterion_main};

use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::orm::OrmModelMeta;
use ryo::runtime::orm::sql::{build_insert, build_select};
use ryo::runtime::value::Value;
use ryo::server::multipart::parse_multipart;
use ryo::server::query::parse_query;

// ── Parser ────────────────────────────────────────────────────

const SOURCE_SMALL: &str = r#"
    server {
        get "/ping" {
            return text("pong")
        }
    }
"#;

const SOURCE_MEDIUM: &str = r#"
    fn fib(n) {
        if n <= 1 { return n }
        return fib(n - 1) + fib(n - 2)
    }
    server {
        get "/json" {
            return json({ ok: true, service: "ryo" })
        }
        get "/fib" (req) {
            let k = to_number(req.query.n ?? "20") catch => 20
            return json({ n: k, result: fib(k) })
        }
    }
"#;

fn bench_lexer(c: &mut Criterion) {
    let mut g = c.benchmark_group("lexer");
    for (name, src) in &[("small", SOURCE_SMALL), ("medium", SOURCE_MEDIUM)] {
        g.throughput(Throughput::Bytes(src.len() as u64));
        g.bench_with_input(BenchmarkId::from_parameter(name), src, |b, &src| {
            b.iter(|| lex_all(black_box(src)).unwrap());
        });
    }
    g.finish();
}

fn bench_parser(c: &mut Criterion) {
    let mut g = c.benchmark_group("parser");
    for (name, src) in &[("small", SOURCE_SMALL), ("medium", SOURCE_MEDIUM)] {
        let tokens = lex_all(src).unwrap();
        g.bench_with_input(BenchmarkId::from_parameter(name), &tokens, |b, toks| {
            b.iter(|| {
                let mut p = Parser::new(toks.clone());
                p.parse_program().unwrap()
            });
        });
    }
    g.finish();
}

fn bench_full_frontend(c: &mut Criterion) {
    c.bench_function("frontend/full_medium", |b| {
        b.iter(|| {
            let tokens = lex_all(black_box(SOURCE_MEDIUM)).unwrap();
            let mut parser = Parser::new(tokens);
            let mut program = parser.parse_program().unwrap();
            optimize::optimize_program(&mut program);
            let mut resolver = Resolver::new();
            resolver.resolve(&mut program).unwrap();
        });
    });
}

// ── Query string ──────────────────────────────────────────────

fn bench_query_parse(c: &mut Criterion) {
    let mut g = c.benchmark_group("query");
    let short = "a=1&b=2&c=3";
    let long = "name=Ada%20Lovelace&age=42&tags=rust&tags=fuzz&offset=100&limit=25&filter=active";
    for (name, src) in &[("short", short), ("long", long)] {
        g.throughput(Throughput::Bytes(src.len() as u64));
        g.bench_with_input(BenchmarkId::from_parameter(name), src, |b, &src| {
            b.iter(|| parse_query(black_box(src)));
        });
    }
    g.finish();
}

// ── Multipart ─────────────────────────────────────────────────

fn bench_multipart(c: &mut Criterion) {
    let boundary = "TESTBOUNDARY";
    let body = format!(
        "--{b}\r\n\
         Content-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         hello world\r\n\
         --{b}--\r\n",
        b = boundary
    );
    c.bench_function("multipart/small_text", |b| {
        b.iter(|| parse_multipart(black_box(body.as_bytes()), boundary, None).ok());
    });
}

// ── ORM SQL builders ──────────────────────────────────────────

fn bench_orm_sql(c: &mut Criterion) {
    let meta = OrmModelMeta {
        table: "users".into(),
        primary_key: "id".into(),
        auto_increment_pk: true,
        fields: vec!["id".into(), "name".into(), "email".into(), "age".into()],
        relations: vec![],
        cache: None,
        version_field: None,
    };
    let name = Value::str("Ada");
    let email = Value::str("ada@example.com");
    let age = Value::number(36.0);

    c.bench_function("orm/build_insert", |b| {
        b.iter(|| {
            let fields = [("name", &name), ("email", &email), ("age", &age)];
            build_insert(black_box(&meta), black_box(&fields))
        });
    });

    c.bench_function("orm/build_select_no_where", |b| {
        b.iter(|| build_select(black_box(&meta), &[], None, None, None));
    });
}

criterion_group!(
    benches,
    bench_lexer,
    bench_parser,
    bench_full_frontend,
    bench_query_parse,
    bench_multipart,
    bench_orm_sql,
);
criterion_main!(benches);
