//! The size of an image, and the time to write and to read one.
//!
//! There is no front end yet, so the program is generated, from a fixed
//! seed: 5,000 functions of 10 lines in 100 files, 60,000 constants and
//! 10,000 types. A line is made of statements in the shapes of the examples
//! (`ryo_ir::lir::examples`) and has 10 instructions, or 20 in the second
//! program; one in five is a site, with a position of its own. What a
//! statement names is drawn from the whole program. The code of a real one
//! names what is near, so an index takes as many bytes here as it can.
//!
//! The sections that belong to other parts of the system (plans, surface,
//! tables, `sql`, assets) are empty: `read` does not look into them, so they
//! cost what it costs to hash and to copy their bytes.
//!
//! Beside what criterion measures, a table is printed for each program: the
//! MiB, the bytes for an instruction, and the median times to write and to
//! read, the latter in its three parts. The hash is part of every read.
//!
//! Run it with `cargo bench -p ryo-ir --bench image`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_ir::image::{Image, ReadTimes, Section};

mod program;

use program::{FUNCTIONS, LINES, program};

/// The length of each section, from the head of the file.
fn sections(bytes: &[u8]) -> Vec<(Section, u64)> {
    let entry = |i| {
        let at = 80 + 12 * i;
        let len = bytes[at + 4..at + 12].try_into().expect("eight bytes");
        (Section::ALL[i], u64::from_le_bytes(len))
    };
    (0..Section::ALL.len()).map(entry).collect()
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e3
}

fn report(size: usize, image: &Image, sites: usize) {
    const TIMES: usize = 31;
    let bytes = image.to_bytes();
    let insts = FUNCTIONS * LINES * size;
    let mib = |n: u64| n as f64 / (1 << 20) as f64;
    println!("\n{} lines, {size} instructions a line", FUNCTIONS * LINES);
    println!("  {insts} instructions, {sites} of them sites");
    println!("  image {:8.2} MiB", mib(bytes.len() as u64));
    for (section, len) in sections(&bytes).into_iter().filter(|(_, len)| *len > 1) {
        println!("    {:<12}{:8.2} MiB", format!("{section:?}"), mib(len));
        if section == Section::Functions {
            let code: usize = image.functions().iter().map(|f| f.code_len()).sum();
            let each = |n: usize| n as f64 / insts as f64;
            println!("      {:.2} bytes an instruction", each(len as usize));
            println!("      {:.2} of them code", each(code));
        }
    }
    let writes = (0..TIMES).map(|_| {
        let start = Instant::now();
        black_box(image.to_bytes());
        start.elapsed()
    });
    println!("  write {:8.2} ms", median(writes.collect()));
    let reads = (0..TIMES).map(|_| {
        let start = Instant::now();
        let (image, times) = Image::read_timed(&bytes).expect("what was written");
        let all = start.elapsed();
        black_box(image);
        (all, times)
    });
    let reads: Vec<(Duration, ReadTimes)> = reads.collect();
    let part = |f: fn(&(Duration, ReadTimes)) -> Duration| median(reads.iter().map(f).collect());
    println!("  read  {:8.2} ms", part(|(all, _)| *all));
    println!("    hash   {:8.2} ms", part(|(_, t)| t.hash));
    println!("    decode {:8.2} ms", part(|(_, t)| t.decode));
    println!("    check  {:8.2} ms", part(|(_, t)| t.check));
}

fn image(c: &mut Criterion) {
    for size in [10, 20] {
        let (image, sites) = program(size);
        let bytes = image.to_bytes();
        assert!(Image::read(&bytes).expect("what was written").to_bytes() == bytes);
        report(size, &image, sites);
        let mut g = c.benchmark_group(format!("image/{size}"));
        g.sample_size(20);
        g.bench_function("write", |b| b.iter(|| image.to_bytes()));
        g.bench_function("read", |b| {
            b.iter_with_large_drop(|| Image::read(&bytes).expect("what was written"));
        });
        g.finish();
    }
}

criterion_group!(benches, image);
criterion_main!(benches);
