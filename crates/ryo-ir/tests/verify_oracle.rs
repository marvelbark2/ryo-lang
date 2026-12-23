//! The verifier against a second one, which is slow and simple
//! (`text/oracle.rs`), on programs of the builder that are changed at random
//! in their text.
//!
//! The second one gives everything that is wrong with a function. The
//! verifier accepts exactly what it finds nothing wrong with, and what the
//! verifier says is among what it finds.

#[path = "text/oracle.rs"]
mod oracle;
#[path = "lir_gen.rs"]
mod programs;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use ryo_ir::image::Image;
use ryo_ir::lir::examples;
use ryo_ir::lir::id::FuncId;
use ryo_ir::text;
use ryo_ir::verify::{Reason, verify_function};

/// Numbers that look like any (splitmix64).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
}

/// The places in a line where an index with this prefix stands.
fn indices(line: &str, prefix: char) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let starts = line.char_indices().filter(|(i, c)| {
        let alone = *i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        *c == prefix && alone && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
    });
    let ends = starts.map(|(i, _)| {
        let digits = bytes[i + 1..].iter().take_while(|b| b.is_ascii_digit());
        (i, i + 1 + digits.count())
    });
    ends.collect()
}

/// Changes the lines of a function at one place. Not everything that comes
/// of it is a function that can be read.
fn change(lines: &mut Vec<String>, random: &mut Random) {
    let code = lines.iter().position(|l| l == "b0:").expect("a block") + 1;
    let any = code + random.below(lines.len() - code);
    let count = |mark: &str| lines[..code].iter().filter(|l| l.starts_with(mark)).count();
    let (regs, handlers) = (count("  r"), count("  h"));
    let blocks = lines.iter().filter(|l| l.starts_with('b')).count();
    let first_reg = 1;
    // One of the lines that have this in them, or any.
    let with = |random: &mut Random, mark: &str| {
        let has = |(_, l): &(usize, &String)| l.contains(mark);
        let lines: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(has)
            .map(|(i, _)| i)
            .collect();
        lines.get(random.below(lines.len())).copied().unwrap_or(any)
    };
    let kind = random.below(16);
    let (line, prefix, n) = match kind {
        // An instruction less, one twice, two in the other order.
        0 | 1 if !lines[any].starts_with('b') => {
            lines.remove(any);
            return;
        }
        2 => {
            lines.insert(any, lines[any].clone());
            return;
        }
        3 | 4 => {
            let next = (any + 1).min(lines.len() - 1);
            lines.swap(any, next);
            return;
        }
        // Without what a handler keeps, or a map.
        5 => {
            let mark = [" keeps (", " owned (", " live ("][random.below(3)];
            let line = with(random, mark);
            if let Some(from) = lines[line].find(mark) {
                let to = lines[line][from..].find(')').map_or(from, |n| from + n + 1);
                lines[line].replace_range(from..to, "");
            }
            return;
        }
        // Another block or handler.
        6 => (with(random, " jump b"), 'b', blocks),
        7 => (with(random, " h"), 'h', handlers),
        8 => (with(random, " keeps ("), 'r', regs),
        // Another register.
        _ => (any, 'r', regs),
    };
    let places = indices(&lines[line], prefix);
    let Some(&(from, to)) = places.get(random.below(places.len())) else {
        return;
    };
    let mut new = random.below(n);
    if prefix == 'r' {
        // Most often one that is declared alike, so that the rules hold.
        let declared = |r: usize| lines[first_reg + r].split_once(": ").map(|(_, d)| d);
        let old: usize = lines[line][from + 1..to].parse().expect("a number");
        let alike: Vec<usize> = (0..regs)
            .filter(|r| declared(*r) == declared(old))
            .collect();
        if random.below(8) > 0 {
            new = alike[random.below(alike.len())];
        }
    }
    lines[line].replace_range(from..to, &format!("{prefix}{new}"));
}

/// Asks both of them.
fn compare(image: &Image, id: FuncId, text: &str, found: &Mutex<BTreeMap<u8, usize>>) -> bool {
    let Ok(functions) = text::parse(text, image) else {
        return false;
    };
    let f = &functions[0].1;
    let wrong = oracle::wrong(image, f);
    match verify_function(image, id, f) {
        Ok(()) => {
            assert!(wrong.is_empty(), "accepted, but {wrong:?}\n{text}");
            *found.lock().unwrap().entry(0).or_default() += 1;
        }
        Err(r) => {
            let said = (r.place, r.reason.clone());
            assert!(
                wrong.contains(&said),
                "{r}\nand not one of {wrong:?}\n{text}"
            );
            *found.lock().unwrap().entry(number(&r.reason)).or_default() += 1;
        }
    }
    true
}

/// Tells the reasons apart.
fn number(reason: &Reason) -> u8 {
    match reason {
        Reason::Register(..) => 1,
        Reason::Param(_) => 2,
        Reason::FailureRegister(_) => 3,
        Reason::SharedEntry(_) => 4,
        Reason::ToStart => 5,
        Reason::IntoHandler(_) => 6,
        Reason::Unreached(_) => 7,
        Reason::NoCheck(_) => 8,
        Reason::Rule(_) => 9,
        Reason::WaitInDirect => 10,
        Reason::Rollback => 11,
        Reason::Empty(_) => 12,
        Reason::Full(_) => 13,
        Reason::Twice(_) => 14,
        Reason::MovedAndRead(_) => 15,
        Reason::NoOwner { .. } => 16,
        Reason::Borrowed { .. } => 17,
        Reason::LostCount(_) => 18,
        Reason::EdgesDisagree { .. } => 19,
        Reason::EmptyInHandler { .. } => 20,
        Reason::FailureKept(_) => 21,
        Reason::OwnedMap { .. } => 22,
        Reason::LiveMap { .. } => 23,
    }
}

/// The same function with `gap` registers that nothing names before each of
/// its own, but for the parameters. The verifier has other sets where there
/// are many, and these are far from each other in them.
fn spread(lines: &[String], params: usize, gap: usize) -> Vec<String> {
    let place = |r: usize| match r.checked_sub(params) {
        Some(r) => params + r * (gap + 1) + gap,
        None => r,
    };
    let code = lines.iter().position(|l| l == "b0:").expect("a block");
    let mut out: Vec<String> = Vec::new();
    // As many as were written: the first line is that of the function.
    let mut regs = 0;
    for (i, line) in lines.iter().enumerate() {
        let mut line = line.clone();
        for (from, to) in indices(&line, 'r').into_iter().rev() {
            let r: usize = line[from + 1..to].parse().expect("a number");
            line.replace_range(from..to, &format!("r{}", place(r)));
        }
        if i < code && line.starts_with("  r") {
            while !line.starts_with(&format!("  r{regs}:")) {
                let held = ["t1", "own t4", "ref t4"][regs % 3];
                out.push(format!("  r{regs}: {held}"));
                regs += 1;
            }
            regs += 1;
        }
        out.push(line);
    }
    out
}

/// Changes each function of an image `times` times, by one change or two.
fn try_image(
    image: &Image,
    seed: u64,
    times: usize,
    gap: usize,
    found: &Mutex<BTreeMap<u8, usize>>,
) {
    let mut random = Random(seed);
    for (i, f) in image.functions().iter().enumerate() {
        let id = FuncId(i as u32);
        assert_eq!(oracle::wrong(image, f), []);
        let mut text = String::new();
        text::print_function(&mut text, image, id, f).unwrap();
        // Without the comments, in which nothing is to be changed.
        let lines = text
            .lines()
            .map(|l| l.split(" ;").next().unwrap_or(l).to_string());
        let lines: Vec<String> = lines.collect();
        for _ in 0..times {
            let mut lines = lines.clone();
            for _ in 0..=random.below(2) {
                change(&mut lines, &mut random);
            }
            let lines = spread(&lines, f.signature().params.len(), gap);
            compare(image, id, &(lines.join("\n") + "\n"), found);
        }
    }
}

#[test]
fn both_say_the_same_of_changed_programs() {
    let found = Mutex::new(BTreeMap::new());
    let seed = AtomicU64::new(1);
    programs::for_each_program(|_, image| {
        try_image(image, seed.fetch_add(1, Relaxed), 4, 0, &found);
    });
    let found = found.into_inner().unwrap();
    println!("{found:?}");
    // What random changes of such programs come to.
    for reason in [0, 7, 9, 12, 13, 17, 18, 19, 20, 22, 23] {
        assert!(
            found.get(&reason).is_some_and(|n| *n > 0),
            "{reason}: {found:?}"
        );
    }
}

#[test]
fn both_say_the_same_of_changed_examples() {
    let found = Mutex::new(BTreeMap::new());
    for (i, e) in examples::all().iter().enumerate() {
        try_image(&e.image, i as u64, 100, 0, &found);
    }
    println!("{:?}", found.into_inner().unwrap());
}

/// Two sizes: more registers than the smallest sets have room for, and more
/// than fit into one leaf of the others.
#[test]
fn both_say_the_same_with_many_registers() {
    let found = Mutex::new(BTreeMap::new());
    for (i, e) in examples::all().iter().enumerate() {
        let regs = e.image.functions().iter().map(|f| f.regs().len());
        let most = regs.max().unwrap_or(1);
        for (k, size) in [400, 1_500].into_iter().enumerate() {
            let seed = (100 + 2 * i + k) as u64;
            try_image(&e.image, seed, 20, size / most, &found);
        }
    }
    let found = found.into_inner().unwrap();
    println!("{found:?}");
    for reason in [0, 7, 9, 12, 13, 22, 23] {
        assert!(
            found.get(&reason).is_some_and(|n| *n > 0),
            "{reason}: {found:?}"
        );
    }
}
