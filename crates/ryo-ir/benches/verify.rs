//! The time to verify an image, and to write its functions as text and read
//! them back.
//!
//! The program is that of `image.rs` (`program/mod.rs`): 50,000 lines in
//! 5,000 functions, with 10 instructions a line or 20. No function of it can
//! wait, so there is no map of what is read after a wait; in a second pair of
//! images every fourth function can.
//!
//! An image is verified after `Image::read`, on one thread. The aim is 200 ms
//! at most for each of the four. For the text there is no bound: it is for
//! tests, which have small functions.
//!
//! Beside what criterion measures, a table of medians is printed. The hash
//! in it is the one that the image states, so two runs can be seen to have
//! measured the same program.
//!
//! Run it with `cargo bench -p ryo-ir --bench verify`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_ir::image::Image;
use ryo_ir::text::{parse, print};
use ryo_ir::verify::verify;

#[allow(dead_code)]
mod program;

use program::{FUNCTIONS, LINES, program, program_that_waits};

/// The median of a few runs, in milliseconds.
fn median(times: usize, mut run: impl FnMut()) -> f64 {
    let mut all: Vec<Duration> = (0..times)
        .map(|_| {
            let start = Instant::now();
            run();
            start.elapsed()
        })
        .collect();
    all.sort_unstable();
    all[times / 2].as_secs_f64() * 1e3
}

fn text_of(image: &Image) -> String {
    let mut text = String::new();
    print(&mut text, image).expect("a string takes everything");
    text
}

fn report(name: &str, image: &Image, bytes: &[u8], sites: usize) {
    let mib = |n: usize| n as f64 / (1 << 20) as f64;
    let insts: usize = image.functions().iter().map(instructions).sum();
    let waits: usize = image.functions().iter().map(|f| f.live().len()).sum();
    let hash: String = bytes[44..76].iter().map(|b| format!("{b:02x}")).collect();
    println!("\n{name}: {} lines, image {hash}", FUNCTIONS * LINES);
    println!("  {insts} instructions, {sites} of them sites, {waits} of these wait");
    let time = median(31, || verify(black_box(image)).expect("a program is right"));
    println!("  verify {time:8.2} ms of 200");
    let text = text_of(image);
    let time = median(5, || drop(black_box(text_of(image))));
    println!("  print  {time:8.2} ms, {:.1} MiB", mib(text.len()));
    let time = median(5, || {
        drop(black_box(parse(&text, image)).expect("what was printed"));
    });
    println!("  parse  {time:8.2} ms");
}

fn instructions(f: &ryo_ir::lir::func::Function) -> usize {
    let blocks = (0..f.blocks()).map(ryo_ir::lir::id::BlockId);
    blocks.map(|b| f.code(b).count()).sum()
}

fn verifying(c: &mut Criterion) {
    let programs = [
        ("direct", program as fn(usize) -> (Image, usize)),
        ("waiting", program_that_waits),
    ];
    for (kind, program) in programs {
        for size in [10, 20] {
            let (image, sites) = program(size);
            let bytes = image.to_bytes();
            let image = Image::read(&bytes).expect("what was written");
            let name = format!("{kind}/{size}");
            report(&name, &image, &bytes, sites);
            let mut g = c.benchmark_group(format!("verify/{name}"));
            g.sample_size(20);
            g.bench_function("verify", |b| b.iter(|| verify(&image)));
            g.finish();
        }
    }
}

criterion_group!(benches, verifying);
criterion_main!(benches);
