//! The time to lower two programs.
//!
//! Each has 50,000 lines in 5,000 functions of ten lines. In the first one there
//! are a loop, a branch, two calls and two texts in each function, and in the
//! second one a `catch`, a `defer` and a `require`. It is read, checked and
//! completed once, by the front end of the tests (`tests/lower/programs`). What is
//! measured is what `lower` does with it: from `functions` to the end of `close`,
//! on one thread, into an image that was empty. The aim is 500 ms at most for each.
//!
//! Beside what criterion measures, a median is printed, with the size of the
//! code, so two runs can be seen to have measured the same.
//!
//! Run it with `cargo bench -p ryo-ir --bench lower`.

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_ir::image::ImageBuilder;
use ryo_ir::lir::id::FuncId;
use ryo_ir::lower::call::{close, functions};
use ryo_sema::calls::Calls;

#[path = "../tests/lower/programs/mod.rs"]
mod programs;

const FUNCTIONS: usize = 5_000;
const LINES: usize = 10;

fn plain() -> String {
    let mut text = String::new();
    for n in 0..FUNCTIONS {
        let before = n
            .checked_sub(1)
            .map_or("name".into(), |n| format!("f{n}(xs, label)"));
        writeln!(
            text,
            r#"fn f{n}(xs: [int], name: str) -> str {{
  var sum = {n}
  for x in xs {{
    if x > {bound} {{ sum += x * 2 }} else {{ sum -= 1 }}
  }}
  let label = "{{name}}: {{sum}}"
  log.info("{{label}}!")
  if sum > {most} {{ return label }}
  {before}
}}"#,
            bound = n % 7,
            most = n % 1_000,
        )
        .expect("a string takes everything");
    }
    assert_eq!(text.lines().count(), FUNCTIONS * LINES);
    text
}

/// With each way to handle a failure in each function.
fn failing() -> String {
    let mut text = String::new();
    for n in 0..FUNCTIONS {
        let before = n
            .checked_sub(1)
            .map_or("name".into(), |n| format!("f{n}(xs, name)"));
        writeln!(
            text,
            r#"fn f{n}(xs: [int], name: str) -> str {{
  require xs.len() > {least} else "{{name}} has too few"
  var sum = {n}
  defer log.info("{{sum}}")
  for x in xs {{ sum += x }}
  let label = {before} catch {{
    Invalid(status) if status > {n} => "{{status}}",
    Fault(name) => name }}
  "{{label}}: {{sum}}"
}}"#,
            least = n % 7,
        )
        .expect("a string takes everything");
    }
    assert_eq!(text.lines().count(), FUNCTIONS * LINES);
    text
}

fn lowering(c: &mut Criterion) {
    for (name, text) in [("50,000 lines", plain()), ("failures", failing())] {
        measure(c, name, &text);
    }
}

fn measure(c: &mut Criterion, name: &str, text: &str) {
    let fixture = programs::program("lines", text);
    let library = programs::library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    let once = || {
        let mut image = ImageBuilder::new([0; 32]);
        let mut whole = programs::lowering(&fixture, &calls, &mut image);
        let start = Instant::now();
        functions(&mut whole).expect("a checked program");
        close(&mut whole).expect("no plans");
        let time = start.elapsed();
        assert_eq!(whole.missing, []);
        drop(whole);
        (time, image)
    };

    let (_, image) = once();
    let made = (0..).map_while(|n| image.function(FuncId(n)));
    let (count, bytes) = made.fold((0, 0), |(n, bytes), f| (n + 1, bytes + f.code_len()));
    assert!(count >= FUNCTIONS, "{count} functions");
    let mut all: Vec<Duration> = (0..15).map(|_| once().0).collect();
    all.sort_unstable();
    let median = all[all.len() / 2].as_secs_f64() * 1e3;
    println!(
        "{name}: {} lines, {count} functions, {bytes} bytes of code",
        FUNCTIONS * LINES
    );
    println!("  lower {median:8.2} ms of 500");

    let mut group = c.benchmark_group("lower");
    group.sample_size(10);
    group.bench_function(name, |b| {
        b.iter_custom(|times| (0..times).map(|_| black_box(once()).0).sum());
    });
    group.finish();
}

criterion_group!(benches, lowering);
criterion_main!(benches);
