//! Random programs against a model.
//!
//! A program is drawn from a list of numbers (`draw`), written as text (`text`)
//! and read, lowered and run like any other of these tests. The same tree is
//! evaluated over plain values (`eval`). What has to be the same is the end:
//! the value as text, or the fault with every place on the way to it; what was
//! written down on the way; and that nothing is left behind.
//!
//! What fails is made smaller by making the list of numbers smaller: runs of
//! them are left out, long ones first, and then each is made less.
//!
//! ## Alternatives rejected
//!
//! - **The lists of `proptest`**: they get shorter by one number at a time, and
//!   a try takes as long as reading, lowering and running a program.
//! - **Comparing with another way to run the same code**: that is for the tests
//!   of the interpreter. Here the lowering is asked, so the model knows nothing
//!   of it.

mod draw;
mod eval;
mod text;
mod tree;

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use ryo_ir::lir::abi::FaultKind::{Conversion, DivisionByZero, Index, Overflow, Refinement};

use crate::cases;
use crate::programs;

/// Where the numbers of the first program begin; each other one has the next
/// seed.
const SEED: u64 = 20_261_226;
/// How many programs are drawn: in a debug build, half a minute's worth. Miri has
/// time for a few.
const CASES: u64 = if cfg!(miri) { 3 } else { 500 };
/// For how many seconds a program is made smaller.
const PATIENCE: u64 = 20;

/// A number from the environment.
fn number(name: &str, other: u64) -> u64 {
    std::env::var(name).map_or(other, |n| n.parse().expect("a number"))
}

/// Splitmix64: the same numbers for the same seed, everywhere.
fn numbers(seed: u64) -> Vec<u32> {
    let mut state = seed.wrapping_mul(0x2545_f491_4f6c_dd1d);
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 32) as u32
    };
    let count = next() % 2_500;
    (0..count).map(|_| next()).collect()
}

/// A smaller list that is still wrong, and what is wrong then.
fn smaller(mut numbers: Vec<u32>, mut why: String) -> (Vec<u32>, String) {
    let patience = Duration::from_secs(number("RYO_PATIENCE", PATIENCE));
    let begin = Instant::now();
    let mut length = numbers.len().div_ceil(2).max(1);
    loop {
        let before = numbers.clone();
        let mut at = 0;
        while at < numbers.len() {
            if begin.elapsed() > patience {
                return (numbers, why);
            }
            let end = (at + length).min(numbers.len());
            let mut fewer = numbers.clone();
            fewer.drain(at..end);
            let mut less = numbers.clone();
            less[at..end].iter_mut().for_each(|n| *n = 0);
            let mut halved = numbers.clone();
            halved[at] /= 2;
            let tries = [Some(fewer), Some(less), (length == 1).then_some(halved)];
            let tries = tries.into_iter().flatten();
            let mut wrong = tries
                .filter(|other| *other != numbers)
                .filter_map(|other| Some((compare(&other).err()?, other)));
            match wrong.next() {
                Some(found) => (why, numbers) = found,
                None => at = end,
            }
        }
        if length == 1 && numbers == before {
            return (numbers, why);
        }
        length = (length / 2).max(1);
    }
}

fn at((line, column): tree::At) -> String {
    format!("{line}:{column}")
}

/// What this gives, or what it says when it panics.
fn quietly<T>(what: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(what)).map_err(|cause| {
        let told = cause.downcast_ref::<String>().cloned();
        let told = told.or_else(|| cause.downcast_ref::<&str>().map(|text| (*text).to_owned()));
        format!("it panics: {}", told.unwrap_or_default())
    })
}

/// Runs a program both ways. `Ok(None)` if the model gives up.
fn compare(numbers: &[u32]) -> Result<Option<eval::Did>, String> {
    let program = quietly(|| draw::program(numbers))?;
    let text = quietly(|| text::written(&program))?;
    let wrong = |what: &str| format!("{what}\n{text}");
    let whole = |what: &str, own: &str, end: &str| {
        let own = own.replace(", enter main:1:1", "");
        wrong(&format!("{what}\n  it: {own}\n  the model: {end}"))
    };
    let Some(did) = quietly(|| eval::run(&program)).map_err(|what| wrong(&what))? else {
        return Ok(None);
    };
    let out = quietly(|| {
        let (image, missing) =
            programs::lower(&programs::program("drawn", &text)).expect("an image");
        // The deferred code is not lowered yet.
        assert!(
            missing.iter().all(|part| part.what == "defer"),
            "{missing:?}"
        );
        let image = image.finish().expect("an image");
        ryo_ir::verify::verify(&image).expect("it holds");
        cases::call(&image, "main", did.kept)
    });
    let out = out.map_err(|what| wrong(&what))?;
    let end = match &did.end {
        Ok(value) => value.clone(),
        Err(failed) => failed.why.told(),
    };
    let trace = out.traces.first().unwrap_or(&out.end);
    if out.said != did.said {
        let what = format!("says {:?} and not {:?}", out.said, did.said);
        return Err(whole(&what, trace, &end));
    }
    if out.end != end {
        return Err(whole("ends in another way", trace, &end));
    }
    if let Err(failed) = &did.end {
        // The lambdas of a function have numbers, and what the compiler adds is
        // in no trace.
        let own = out.traces.iter().map(|own| without_numbers(own));
        let own: Vec<String> = own.collect();
        let chains = failed.traces.iter().map(|trace| {
            let is_shown = |name: &str| !name.contains(".param") || name.ends_with(".lambda");
            let places = trace.iter().filter(|(name, _)| is_shown(name));
            let places = places.map(|(name, place)| format!("{name}:{}", at(*place)));
            format!("{end} at {}", places.collect::<Vec<_>>().join(", "))
        });
        let chains: Vec<String> = chains.collect();
        let last = chains.len() - 1;
        // Where `main` calls the program is not told.
        let end = chains[last].strip_suffix(":0:0").unwrap_or(&chains[last]);
        let holds = own.len() == chains.len()
            && own[..last] == chains[..last]
            && own[last].starts_with(end);
        if !holds {
            return Err(whole(
                "fails elsewhere",
                &own.join("; "),
                &chains.join("; "),
            ));
        }
    }
    Ok(Some(did))
}

fn without_numbers(trace: &str) -> String {
    let mut parts = trace.split(".lambda");
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        text += ".lambda";
        text += part.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    text
}

#[test]
fn drawn_programs_do_what_the_model_does() {
    let (first, cases) = (number("RYO_SEED", SEED), number("RYO_CASES", CASES));
    let mut ends = BTreeMap::<String, u32>::new();
    // What a program that is wrong says is told once, at the end. The tests on
    // other threads are heard.
    let (hook, own) = (std::panic::take_hook(), std::thread::current().id());
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() != own {
            hook(info);
        }
    }));
    let wrong = (first..first + cases).find_map(|seed| {
        let numbers = numbers(seed);
        let end = match compare(&numbers) {
            Err(why) => {
                let (numbers, why) = smaller(numbers, why);
                return Some(format!("RYO_SEED={seed}, {} numbers: {why}", numbers.len()));
            }
            Ok(None) => "given up".into(),
            Ok(Some(did)) => match did.end {
                Ok(_) => "a value".into(),
                Err(failed) => failed.why.told(),
            },
        };
        *ends.entry(end).or_default() += 1;
        None
    });
    drop(std::panic::take_hook());
    if let Some(wrong) = wrong {
        panic!("{wrong}");
    }
    println!("ends: {ends:?}");
    if !cfg!(miri) && cases >= CASES {
        // Enough of them come to their end, and the others fail in every way.
        assert!(u64::from(ends["a value"]) * 5 > cases * 2, "{ends:?}");
        for kind in [Index, Overflow, DivisionByZero, Refinement, Conversion] {
            let end = format!("fault {}", kind.name());
            assert!(ends.contains_key(&end), "none fails by {kind:?}");
        }
        assert!(ends.contains_key("error Invalid"), "no text is wrong");
    }
}
