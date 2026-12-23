//! The verifier against a machine that runs what it judges
//! (`text/machine.rs`).
//!
//! Nothing that is accepted goes wrong in any run. And what is refused for
//! something that happens in a run does go wrong in one. The functions are
//! those of the builder, those of `text/shapes.rs`, and what comes of either
//! by a change or two in the text.
//!
//! A change of the code makes the maps wrong too, and they would be all that
//! is ever spoken of. So the maps are mended as the verifier asks, one
//! register after the other, until it accepts the function or says something
//! else. Then the machine says whether the maps are the truth.

#[path = "text/machine.rs"]
mod machine;
#[path = "lir_gen.rs"]
mod programs;
#[path = "text/shapes.rs"]
mod shapes;
#[path = "text/world.rs"]
mod world;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use machine::{Random, Way, Wrong};
use ryo_ir::image::Image;
use ryo_ir::lir::func::Function;
use ryo_ir::lir::id::{BlockId, FuncId, Reg};
use ryo_ir::text;
use ryo_ir::verify::{Reason, verify, verify_function};

/// The text of a function by its lines, without comments.
type Lines = Vec<String>;

fn lines_of(image: &Image, id: FuncId, f: &Function) -> Lines {
    let mut text = String::new();
    text::print_function(&mut text, image, id, f).unwrap();
    without_comments(&text)
}

fn without_comments(text: &str) -> Lines {
    let lines = text.lines().map(|l| l.split(" ;").next().unwrap_or(l));
    let lines = lines.filter(|l| !l.trim().is_empty());
    lines.map(str::to_string).collect()
}

/// The line of an instruction.
fn line_of(lines: &Lines, (b, i): (BlockId, u32)) -> usize {
    let label = format!("{b}:");
    let label = lines.iter().position(|l| *l == label).expect("a block");
    label + 1 + i as usize
}

/// Puts a register into a set of a line, or takes it out.
fn toggle(line: &mut String, name: &str, r: Reg) {
    let mark = format!(" {name} (");
    let mut set = Vec::new();
    let mut at = line.len();
    if let Some(from) = line.find(&mark) {
        let end = from + line[from..].find(')').expect("its end");
        let regs = line[from + mark.len()..end].split(", ");
        set = regs.map(|r| r[1..].parse().expect("a number")).collect();
        line.replace_range(from..=end, "");
        at = from;
    } else if name == "owned"
        && let Some(live) = line.find(" live (")
    {
        at = live;
    }
    match set.binary_search(&r.0) {
        Ok(i) => drop(set.remove(i)),
        Err(i) => set.insert(i, r.0),
    }
    if !set.is_empty() {
        let set: Vec<String> = set.iter().map(|r| format!("r{r}")).collect();
        line.insert_str(at, &format!("{mark}{})", set.join(", ")));
    }
}

/// Mends the maps until the verifier says nothing of them, and gives the
/// function and what is said of it then. None if it cannot be read.
fn mend(image: &Image, id: FuncId, lines: &mut Lines) -> Option<(Function, Option<Wrong>)> {
    for _ in 0..2_000 {
        let text = lines.join("\n") + "\n";
        let (_, f) = text::parse(&text, image).ok()?.pop()?;
        let Err(r) = verify_function(image, id, &f) else {
            return Some((f, None));
        };
        let (name, reg) = match r.reason {
            Reason::OwnedMap { reg, .. } => ("owned", reg),
            Reason::LiveMap { reg, .. } => ("live", reg),
            reason => return Some((f, Some((r.place, reason)))),
        };
        let line = line_of(lines, r.place.expect("a site"));
        toggle(&mut lines[line], name, reg);
    }
    panic!("the maps do not come to an end\n{}", lines.join("\n"));
}

/// Whether a run can show it. Two edges that disagree show as something else
/// later on, and so nothing of them is asked here but that something does.
fn is_seen_in_a_run(reason: &Reason) -> bool {
    match reason {
        Reason::NoCheck(_)
        | Reason::WaitInDirect
        | Reason::Empty(_)
        | Reason::Full(_)
        | Reason::Twice(_)
        | Reason::MovedAndRead(_)
        | Reason::NoOwner { .. }
        | Reason::Borrowed { .. }
        | Reason::LostCount(_)
        | Reason::EdgesDisagree { .. }
        | Reason::EmptyInHandler { .. }
        | Reason::OwnedMap { .. }
        | Reason::LiveMap { .. } => true,
        Reason::Register(..)
        | Reason::Param(_)
        | Reason::FailureRegister(_)
        | Reason::SharedEntry(_)
        | Reason::FailureKept(_)
        | Reason::ToStart
        | Reason::IntoHandler(_)
        | Reason::Unreached(_)
        | Reason::Rollback
        | Reason::Rule(_) => false,
    }
}

/// The text with other numbers for all registers but the four parameters of
/// the shapes: far from each other, with registers between them that nothing
/// names, so that the sets have more than one level. `mark` stands before
/// each number.
fn renumbered(text: &str, mark: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(mark) {
        let alone = !rest[..at].ends_with(|c: char| c.is_ascii_alphanumeric());
        let (before, after) = rest.split_at(at + mark.len());
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        out += before;
        rest = &after[digits..];
        match after[..digits].parse() {
            Ok(r) if alone => out += &far(r).to_string(),
            _ => out += &after[..digits],
        }
    }
    out + rest
}

const fn far(r: u32) -> u32 {
    if r < 4 { r } else { r * 97 }
}

/// What the verifier says does not hang on how many registers there are.
fn judge_from_afar(image: &Image, id: FuncId, lines: &Lines, said: Option<&Wrong>) {
    let mut text = String::new();
    let mut regs = 0;
    for line in lines {
        if line.starts_with("  r") && line.split(' ').nth(2).is_some_and(|r| r.ends_with(':')) {
            let next = regs;
            regs += 1;
            for r in far(next.max(1) - 1) + 1..far(next) {
                text += &format!("  r{r}: t1\n");
            }
        }
        text += &renumbered(line, "r");
        text.push('\n');
    }
    let (_, f) = text::parse(&text, image)
        .unwrap_or_else(|e| panic!("{e}\n{text}"))
        .pop()
        .expect("a function");
    assert!(f.regs().len() > 1_024);
    let said = said.map(|w| renumbered(&format!("{w:?}"), "Reg("));
    let now = verify_function(image, id, &f).err();
    let now = now.map(|r| format!("{:?}", (r.place, r.reason)));
    assert_eq!(now, said, "{}", lines.join("\n"));
}

/// How often the verifier said what, to see that all of it was tried.
type Tally = Mutex<BTreeMap<String, usize>>;

fn name(reason: &Reason) -> String {
    let text = format!("{reason:?}");
    let end = text.find(|c: char| !c.is_ascii_alphanumeric());
    text[..end.unwrap_or(text.len())].to_string()
}

/// Asks the verifier and the machine.
fn judge(image: &Image, id: FuncId, mut lines: Lines, random: &mut Random, tally: &Tally) {
    let Some((f, said)) = mend(image, id, &mut lines) else {
        return;
    };
    let is_accepted = said.is_none();
    judge_it(&f, said, random, tally, &lines);
    if is_accepted {
        change_a_map(image, id, lines, random);
    }
}

/// A map of one site with one register more or less is refused at this site,
/// for this register. The one that need not be: a live map can hold more than
/// what is read later, if it is what is owned there. So such a register can
/// come in, and one that nothing reads can go. That nothing does is asked of
/// the machine, for which what the map does not have is lost after the wait.
fn change_a_map(image: &Image, id: FuncId, mut lines: Lines, random: &mut Random) {
    let sites = (0..lines.len()).filter(|l| lines[*l].contains(" @ src"));
    let sites: Vec<usize> = sites.collect();
    if sites.is_empty() {
        return;
    }
    let decls: Vec<&String> = lines.iter().filter(|l| l.starts_with("  r")).collect();
    let regs = decls.iter().take_while(|l| l.contains(": ")).count();
    let (site, reg) = (*random.of(&sites), Reg(random.below(regs) as u32));
    let before = lines[site].clone();
    let name = *random.of(&["owned", "live"]);
    toggle(&mut lines[site], name, reg);
    let is_more = lines[site].len() > before.len();
    let text = lines.join("\n") + "\n";
    // Not one that is owned, or a site that does not wait.
    let Ok(mut functions) = text::parse(&text, image) else {
        return;
    };
    let (_, f) = functions.pop().expect("a function");
    let (missing, said) = (!is_more, verify_function(image, id, &f));
    let owned = before.split(" live (").next().unwrap_or_default();
    let owned = owned.split(" owned (").nth(1).unwrap_or_default();
    let is_owned = owned.split([',', ')', ' ']).any(|r| *r == *reg.to_string());
    if name == "live" && is_owned && (is_more || said.is_ok()) {
        assert_eq!(said, Ok(()), "{text}");
        let mut wrong = Vec::new();
        for i in 0..200 {
            let to = BlockId(random.below(f.blocks() as usize) as u32);
            let way = (i % 2 == 0).then(|| Way::to(&f, to));
            machine::run(&f, random, way.as_ref(), 300, &mut wrong);
            assert!(wrong.is_empty(), "accepted, but {wrong:?}\n{text}");
        }
        return;
    }
    let refusal = said.expect_err(&text);
    let expected = match name {
        "owned" => Reason::OwnedMap { reg, missing },
        _ => Reason::LiveMap { reg, missing },
    };
    // A live map may have held it only because it is owned.
    let or = Reason::LiveMap {
        reg,
        missing: false,
    };
    assert!(
        refusal.reason == expected || (name == "owned" && missing && refusal.reason == or),
        "{refusal}\n{text}"
    );
    assert_eq!(line_of(&lines, refusal.place.expect("a site")), site);
}

fn judge_it(f: &Function, said: Option<Wrong>, random: &mut Random, tally: &Tally, lines: &Lines) {
    let kind = said.as_ref().map_or("accepted".into(), |(_, r)| name(r));
    *tally.lock().unwrap().entry(kind).or_default() += 1;
    let show = || lines.join("\n");
    let mut wrong = Vec::new();
    match said {
        None => {
            for _ in 0..40 {
                machine::run(f, random, None, 300, &mut wrong);
                assert!(wrong.is_empty(), "accepted, but {wrong:?}\n{}", show());
            }
        }
        // In a long function a way found by chance may never come there.
        Some((place, reason)) if is_seen_in_a_run(&reason) && f.blocks() <= 24 => {
            let is_it = |w: &Wrong| match reason {
                // Of a cycle any block may be named, and edges that disagree
                // are found where that does harm.
                Reason::NoCheck(_) => matches!(w.1, Reason::NoCheck(_)),
                Reason::EdgesDisagree { .. } => true,
                _ => *w == (place, reason.clone()),
            };
            // Every other run is drawn there, and the rest go by chance: the
            // shortest way need not be one on which it goes wrong.
            let way = place.map(|(b, _)| Way::to(f, b));
            for i in 0..40_000 {
                let way = way.as_ref().filter(|_| i % 2 == 0);
                machine::run(f, random, way, 300, &mut wrong);
                if wrong.iter().any(is_it) {
                    return;
                }
                wrong.clear();
            }
            panic!("no run shows {place:?} {reason:?}\n{}", show());
        }
        Some((_, Reason::Unreached(b))) => {
            for _ in 0..100 {
                let begun = machine::run(f, random, None, 300, &mut wrong);
                assert!(!begun[b.index()], "a run comes to {b}\n{}", show());
            }
        }
        Some(_) => {}
    }
}

/// Changes one thing in the text of a function.
fn change(lines: &mut Lines, random: &mut Random) {
    let code = lines.iter().position(|l| l == "b0:").expect("a block") + 1;
    let any = code + random.below(lines.len() - code);
    let regs = lines[..code].iter().filter(|l| l.starts_with("  r"));
    let decls: Vec<String> = regs
        .map(|l| l.split_once(": ").expect("a declaration").1.to_string())
        .collect();
    let handlers = lines[..code]
        .iter()
        .filter(|l| l.starts_with("  h"))
        .count();
    let blocks = lines.iter().filter(|l| l.starts_with('b')).count();
    let is_label = lines[any].starts_with('b');
    let alike = |random: &mut Random, r: usize| {
        if random.one_in(30) {
            return random.below(decls.len());
        }
        let alike: Vec<usize> = (0..decls.len()).filter(|a| decls[*a] == decls[r]).collect();
        *random.of(&alike)
    };
    let one = |random: &mut Random, is_it: &dyn Fn(&str) -> bool| {
        let found: Vec<usize> = (0..decls.len()).filter(|r| is_it(&decls[*r])).collect();
        if found.is_empty() {
            0
        } else {
            *random.of(&found)
        }
    };
    match random.below(20) {
        0 | 1 if !is_label => drop(lines.remove(any)),
        2 if !is_label => {
            let line = lines.remove(any);
            let to = code + random.below(lines.len() - code + 1);
            lines.insert(to, line);
        }
        3 => lines.insert(any, lines[code + random.below(lines.len() - code)].clone()),
        4 => {
            let next = (any + 1).min(lines.len() - 1);
            lines.swap(any, next);
        }
        5 | 6 => {
            let owned = one(random, &|d| d.starts_with("own "));
            let text = one(random, &|d| d.ends_with(" t4"));
            let own_text = one(random, &|d| d == "own t4");
            let other = one(random, &|d| d == "own t4");
            let borrowed = one(random, &|d| d.starts_with("ref") && d.ends_with(" t4"));
            let from_list = one(random, &|d| d == "ref(r3) t4");
            let new = [
                format!("  release r{owned}"),
                format!("  r{own_text} = retain r{text}"),
                format!("  r{borrowed} = copy r{text}"),
                format!("  r1 = len r{text}"),
                format!("  r{from_list} = copy r{text}"),
                format!("  call f1, (move r{own_text}) @ src0:9:9"),
                format!("  call f4, (move r{own_text}, move r{other}) @ src0:9:9"),
                "  signal_check hold @ src0:9:9".to_string(),
            ];
            lines.insert(any, random.of(&new).clone());
        }
        7 if handlers > 0 => {
            // Another handler for a site, or none.
            let h = random.below(handlers);
            let line = &mut lines[any];
            if let Some((from, to)) = pick(line, 'h', random) {
                if random.one_in(3) {
                    line.replace_range(from - 1..to, "");
                } else {
                    line.replace_range(from..to, &format!("h{h}"));
                }
            } else if let Some(at) = line.find(" @ src") {
                let rest = at + 3 + line[at + 3..].find(' ').unwrap_or(line.len() - at - 3);
                line.insert_str(rest, &format!(" h{h}"));
            }
        }
        8 | 9 if handlers > 0 => {
            let h = lines.iter().position(|l| l.starts_with("  h0:")).unwrap();
            let r = random.below(decls.len());
            let line = h + random.below(handlers);
            if decls[r].starts_with("own ") {
                toggle(&mut lines[line], "keeps", Reg(r as u32));
            }
        }
        10 | 11 => {
            let goes = |l: &String| l.contains(" b") && !l.starts_with("  h");
            let lines: Vec<&mut String> = lines[code..].iter_mut().filter(|l| goes(l)).collect();
            if lines.is_empty() {
                return;
            }
            let i = random.below(lines.len());
            let line = lines.into_iter().nth(i).unwrap();
            if let Some((from, to)) = pick(line, 'b', random) {
                line.replace_range(from..to, &format!("b{}", random.below(blocks)));
            }
        }
        _ => {
            let line = &mut lines[any];
            // Not one of a map, which is mended.
            let end = line.find(" owned (").or(line.find(" live ("));
            let mut code = line[..end.unwrap_or(line.len())].to_string();
            if let Some((from, to)) = pick(&code, 'r', random) {
                let old: usize = code[from + 1..to].parse().expect("a number");
                code.replace_range(from..to, &format!("r{}", alike(random, old)));
                line.replace_range(..end.unwrap_or(line.len()), &code);
            }
        }
    }
}

/// One of the places in a line where an index with this prefix stands.
fn pick(line: &str, prefix: char, random: &mut Random) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let starts = line.char_indices().filter(|(i, c)| {
        let alone = *i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        *c == prefix && alone && bytes.get(i + 1).is_some_and(u8::is_ascii_digit)
    });
    let places: Vec<(usize, usize)> = starts
        .map(|(i, _)| {
            let digits = bytes[i + 1..].iter().take_while(|b| b.is_ascii_digit());
            (i, i + 1 + digits.count())
        })
        .collect();
    (!places.is_empty()).then(|| *random.of(&places))
}

fn on_four_threads(run: impl Fn(u64) + Sync) {
    std::thread::scope(|s| {
        for t in 0..4 {
            let run = &run;
            s.spawn(move || run(t));
        }
    });
}

/// What the builder takes of these shapes is accepted, and runs, and its maps
/// are what the verifier asks for. What comes of them by changes, and what the
/// builder does not take, is judged.
#[test]
fn shapes_that_no_front_end_makes() {
    let (made, tally) = (AtomicU64::new(0), Tally::default());
    on_four_threads(|t| {
        let direct = world::NOTHING.replace("suspending", "direct");
        let envs = [&direct, world::NOTHING].map(world::image);
        for seed in 0..300 {
            let mut random = Random(4 * seed + t);
            let text = shapes::shape(&mut random);
            let builder = world::world(&[world::HELPERS, &text]);
            let env = &envs[usize::from(text.contains(" suspending "))];
            let mut lines = without_comments(&text);
            if let Ok(mut functions) = text::assemble(&text, &builder) {
                made.fetch_add(1, Relaxed);
                let (id, f) = functions.pop().expect("a function");
                let image = world::assembled(&text);
                verify(&image).unwrap_or_else(|r| panic!("{r}\n{}", world::print(&image)));
                // What the verifier asks for, from no maps at all, is what
                // the builder gives.
                lines = lines_of(&image, id, &f);
                if seed % 4 == 0 {
                    let mut bare = lines.clone();
                    bare.iter_mut().for_each(|l| {
                        let end = l.find(" owned (").or(l.find(" live ("));
                        l.truncate(end.unwrap_or(l.len()));
                    });
                    let (asked, _) = mend(&image, id, &mut bare).expect("a function");
                    assert!(asked == f, "{}", world::print(&image));
                }
            }
            judge(env, FuncId(5), lines.clone(), &mut random, &tally);
            for i in 0..12 {
                let mut lines = lines.clone();
                for _ in 0..=random.below(2) {
                    change(&mut lines, &mut random);
                }
                let mut mended = lines.clone();
                if i % 4 == 0
                    && let Some((_, said)) = mend(env, FuncId(5), &mut mended)
                {
                    judge_from_afar(env, FuncId(5), &mended, said.as_ref());
                }
                judge(env, FuncId(5), lines, &mut random, &tally);
            }
        }
    });
    // Enough of each was tried. These numbers are always the same.
    let (made, tally) = (made.into_inner(), tally.into_inner().unwrap());
    println!("{made} by the builder, {tally:?}");
    assert!(made > 600);
    for name in [
        "accepted",
        "Empty",
        "Full",
        "Borrowed",
        "EdgesDisagree",
        "NoCheck",
    ] {
        assert!(tally[name] >= 100, "{name}: {tally:?}");
    }
    for name in ["EmptyInHandler", "LostCount", "MovedAndRead", "NoOwner"] {
        assert!(tally[name] >= 10, "{name}: {tally:?}");
    }
}

/// A loop without an end releases nothing behind it. So what is owned there
/// can stand in the live map and need not, unless the loop reads it: a change
/// that makes such a loop leaves a map from which it can be taken away.
#[test]
fn what_no_loop_reads_may_leave_its_live_map() {
    let image = world::image(world::NOTHING);
    for (body, live) in [("r4 = len r3", "r3"), ("r4 = copy r4", "r3, r4")] {
        let text = format!(
            r#"fn f5 "it" function src0:9:0 suspending (t4 borrow, t1 borrow, t0 borrow, t13 move) -> (t1)
  r0: ref t4
  r1: t1
  r2: t0
  r3: own t13
  r4: t1
b0:
  r4 = copy r1
  jump b1
b1:
  signal_check deliver @ src0:9:4 owned (r3) live ({live})
  {body}
  jump b1
"#
        );
        let (_, f) = text::parse(&text, &image).unwrap().pop().unwrap();
        assert_eq!(verify_function(&image, FuncId(5), &f), Ok(()));
        let lines: Lines = text.lines().map(Into::into).collect();
        for seed in 0..200 {
            change_a_map(&image, FuncId(5), lines.clone(), &mut Random(seed));
        }
    }
}

/// The programs of the builder, changed.
#[test]
fn programs_that_are_changed() {
    let tally = Tally::default();
    programs::for_each_program(|_, image| {
        // By the program, so that one that fails does so again.
        let bytes = image.to_bytes();
        let sum = |n: u64, b: &u8| n.wrapping_mul(31).wrapping_add(u64::from(*b));
        let mut random = Random(bytes.iter().fold(0, sum));
        for (i, f) in image.functions().iter().enumerate() {
            let id = FuncId(i as u32);
            let lines = lines_of(image, id, f);
            judge(image, id, lines.clone(), &mut random, &tally);
            for _ in 0..3 {
                let mut lines = lines.clone();
                change(&mut lines, &mut random);
                judge(image, id, lines, &mut random, &tally);
            }
        }
    });
    let tally = tally.into_inner().unwrap();
    println!("{tally:?}");
    assert!(tally["accepted"] > 500);
}
