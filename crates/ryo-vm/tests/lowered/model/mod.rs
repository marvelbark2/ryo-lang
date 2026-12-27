//! Random programs against a model.
//!
//! A program is drawn from a list of numbers (`draw`), written as text (`text`)
//! and read, lowered and run like any other of these tests. The same tree is
//! evaluated over plain values (`eval`). What has to be the same:
//!
//! - the end: the value as text, or the error or fault with every place on the way
//!   to it;
//! - what was written down on the way, and each failure that went on behind
//!   another one and was only logged, with its places;
//! - how much of what was sent is not undone, since each program runs in a
//!   transaction.
//!
//! Nothing is left behind, and a program that gives a value has ended every mark
//! that it has begun.
//!
//! Signals unwind some of them. The turn has a time, and a program can wait for
//! longer than that. And while one branch of a `parallel` waits, another one runs,
//! and if it fails, the first one is cancelled. The time is that of the simulation,
//! so nothing here takes as long.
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
use std::slice::from_ref;
use std::time::{Duration, Instant};

use ryo_ir::image::Image;
use ryo_ir::lir::abi::FaultKind::{Conversion, DivisionByZero, Index, Overflow, Refinement};
use ryo_rt::abi::testing::EffectEvent;
use ryo_rt::task::testing::Orders;

use crate::cases;
use crate::natives::NATIVES;
use crate::on_task::{Out, RECORDS, Setup, World};
use crate::programs;

/// Where the numbers of the first program begin; each other one has the next
/// seed. Miri begins with a program that cancels a branch and is short.
const SEED: u64 = if cfg!(miri) { 20_261_228 } else { 20_261_226 };
/// How many programs are drawn: in a debug build, less than a minute's worth. Miri
/// has time for a few.
const CASES: u64 = if cfg!(miri) { 2 } else { 300 };
/// How many stalls the end of a turn has the time for: more than one can have.
const GRACE: u32 = 1_000_000;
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
    let Some(did) = quietly(|| eval::run(&program)).map_err(|what| wrong(&what))? else {
        return Ok(None);
    };
    let out = quietly(|| {
        let (image, missing) =
            programs::lower(&programs::inferred("drawn", &text)).expect("an image");
        assert_eq!(missing, []);
        let image = image.finish().expect("an image");
        ryo_ir::verify::verify(&image).expect("it holds");
        run(&image, &did)
    });
    let (out, sent) = out.map_err(|what| wrong(&what))?;
    let own = |all: &[String]| -> Vec<String> {
        let all = all.iter().map(|own| without_numbers(own));
        all.map(|own| own.replace(", enter main:1:1", "")).collect()
    };
    let same = |what: &str, own: &[String], model: &[String]| {
        let Some(n) = (0..own.len().max(model.len())).find(|&n| own.get(n) != model.get(n)) else {
            return Ok(());
        };
        let last = out.traces.last().unwrap_or(&out.end);
        Err(wrong(&format!(
            "{what}, from number {n} on\n  it: {:?}\n  the model: {:?}\nit ends with {last}, and the model with {}",
            own.get(n),
            model.get(n),
            did.end
        )))
    };
    same("says something else", &out.said, &did.said)?;
    same(
        "ends in another way",
        from_ref(&out.end),
        from_ref(&did.end),
    )?;
    // Where `main` calls the program is not told.
    let (mut traces, chains) = (own(&out.traces), shown(&did.traces));
    if let (Some(own), Some(chain)) = (traces.last_mut(), chains.last())
        && let Some(told) = chain.strip_suffix(":0:0")
        && own.starts_with(told)
    {
        own.clone_from(chain);
    }
    same("fails elsewhere", &traces, &chains)?;
    same(
        "logs something else",
        &own(&out.logged),
        &shown(&did.logged),
    )?;
    same(
        "sends something else",
        &[sent.to_string()],
        &[did.sent.to_string()],
    )?;
    Ok(Some(did))
}

/// Runs the program in a turn with a transaction. Gives what was sent and is not
/// undone, too. Nothing is left behind but the error that comes out, and what the
/// contexts keep; and a program that gives a value has ended all of its marks.
fn run(image: &Image, did: &eval::Did) -> (Out, usize) {
    let func = cases::function(image, "main");
    let world = World::with_natives(image.clone(), func, &[], &[&RECORDS, &NATIVES]);
    let setup = Setup {
        timeout: Some(tree::TIMEOUT),
        marks: Some(Vec::new()),
        ..Setup::default()
    };
    // What unwinds may wait for as long as it likes.
    let sim = world.sim_with(&Orders::first(), |b| b.grace(tree::STALL * GRACE));
    let out = world.run(&sim, &setup);
    let (depth, objects) = world.left.get();
    let is_error = out.end.starts_with("error ");
    assert!(
        depth == 0 && (objects == did.kept || is_error),
        "it leaves {depth} frames and {objects} objects"
    );
    let seen = world.effects.borrow();
    if did.is_value {
        assert_eq!(seen.open, [], "a mark is left");
    }
    let mut sent = 0;
    for event in &seen.events {
        match event {
            EffectEvent::Kept(_) => sent += 1,
            EffectEvent::RollBack { dropped, .. } => sent -= dropped,
            _ => {}
        }
    }
    (out, sent)
}

/// The failures of the model as the tests of the interpreter write them. What the
/// compiler adds is in no trace.
fn shown(failures: &[(String, eval::Trace)]) -> Vec<String> {
    let show = |(end, trace): &(String, eval::Trace)| {
        let is_shown = |name: &str| !name.contains(".param") || name.ends_with(".lambda");
        let places = trace.iter().filter(|(name, _)| is_shown(name));
        let places = places.map(|(name, place)| format!("{name}:{}", at(*place)));
        format!("{end} at {}", places.collect::<Vec<_>>().join(", "))
    };
    failures.iter().map(show).collect()
}

/// The lambdas of a function have numbers, which the model does not know.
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
    let mut cancelled = 0;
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
            Ok(Some(did)) => {
                cancelled += did.cancelled;
                if did.is_value {
                    "a value".into()
                } else {
                    did.end
                }
            }
        };
        *ends.entry(end).or_default() += 1;
        None
    });
    drop(std::panic::take_hook());
    if let Some(wrong) = wrong {
        panic!("{wrong}");
    }
    println!("ends: {ends:?}, {cancelled} branches cancelled");
    if !cfg!(miri) && cases >= CASES {
        // Enough of them come to their end, and the others fail in every way.
        assert!(u64::from(ends["a value"]) * 5 > cases * 2, "{ends:?}");
        for kind in [Index, Overflow, DivisionByZero, Refinement, Conversion] {
            let end = format!("fault {}", kind.name());
            assert!(ends.contains_key(&end), "none fails by {kind:?}");
        }
        assert!(ends.contains_key("signal Deadline"), "none waits too long");
        assert!(cancelled > 0, "no branch is cancelled");
        for name in ["Gone", "Refused", "Invalid", "Forbidden"] {
            let end = format!("error {name}");
            assert!(ends.contains_key(&end), "none throws `{name}`");
        }
    }
}
