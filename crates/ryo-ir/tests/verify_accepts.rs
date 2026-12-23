//! What the verifier accepts: shapes that look wrong and are not, the
//! examples, and whatever the builder makes. All of it goes through a file
//! and through text too. And that a map of those is refused as soon as one
//! register of it is another.

#[path = "lir_gen.rs"]
mod programs;
#[path = "text/world.rs"]
mod world;

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ryo_ir::image::Image;
use ryo_ir::lir::examples;
use ryo_ir::lir::func::Function;
use ryo_ir::lir::id::{BlockId, FuncId, Reg};
use ryo_ir::lir::reg::Hold;
use ryo_ir::text;
use ryo_ir::verify::{Reason, verify, verify_function};

/// Verifies an image, and again what a file and what a text make of it.
fn accept(what: &str, image: &Image) {
    let verified = |image: &Image| {
        verify(image).unwrap_or_else(|r| panic!("{what}: {r}\n{}", world::print(image)));
    };
    verified(image);
    let read = Image::read(&image.to_bytes()).expect("what was written");
    verified(&read);
    let text = world::there_and_back(image);
    for (id, f) in text::parse(&text, image).expect("what was printed") {
        verify_function(image, id, &f).unwrap_or_else(|r| panic!("{what}: {r}"));
    }
}

/// The same for what the builder made. Its text without the maps gives the
/// builder the same function again.
fn accept_built(what: &str, image: &Image) {
    accept(what, image);
    let text = world::without_maps(&world::print(image));
    let again = text::assemble(&text, image).unwrap_or_else(|e| panic!("{what}: {e}\n{text}"));
    assert_eq!(again.len(), image.functions().len());
    for (id, f) in &again {
        assert!(image.function(*id) == Some(f), "{what}: {id}\n{text}");
    }
}

/// Code without maps, by the builder. What it makes is printed and read, so
/// the parser has the maps from the text.
fn accept_text(what: &str, code: &str) -> String {
    let image = world::assembled(code);
    accept_built(what, &image);
    let mut text = String::new();
    let id = FuncId(5);
    let f = image.function(id).expect("the function of the text");
    text::print_function(&mut text, &image, id, f).unwrap();
    text
}

#[test]
fn a_function_without_a_return() {
    let code = r#"
fn f5 "serve" function src0:9:0 suspending () -> ()
b0:
  jump b1
b1:
  signal_check deliver @ src0:9:1
  call_wait f3, () @ src0:9:2
  jump b1
"#;
    accept_text("an endless loop", code);
}

/// The code that the handler goes on to releases it. The builder says that
/// the handler keeps it.
#[test]
fn a_kept_register_that_is_released_after_the_handler() {
    let code = r#"
fn f5 "goes on" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: t1
  r3: own failure
  h0: catch faults b1 r3
b0:
  r1 = retain r0
  r2 = call f0, (r1) @ src0:9:1 h0
  jump b2
b1:
  release r3
  r2 = const k1
  jump b2
b2:
  release r1
  return (r2)
"#;
    let text = accept_text("released later", code);
    assert!(text.contains("h0: catch faults b1 r3 keeps (r1)"), "{text}");
}

/// Nothing after the handler names it, and the unwinding releases it: the
/// builder would not keep it, a pass may.
#[test]
fn a_kept_register_that_the_unwinding_releases() {
    let code = r#"
fn f5 "unwinds" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: t1
  r3: own failure
  h0: cleanup b1 r3 keeps (r1)
b0:
  r1 = retain r0
  r2 = call f0, (r1) @ src0:9:1 h0 owned (r1)
  release r1
  return (r2)
b1:
  rethrow r3 @ src0:9:2 owned (r1)
"#;
    accept("released by the unwinding", &world::image(code));
}

/// The failure of a call is still there when the next call fails into the
/// same handler: the unwinding releases it, and the new one takes its place.
#[test]
fn a_failure_register_that_is_full_inside_its_own_protection() {
    let code = r#"
fn f5 "again" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own failure
  h0: catch faults b2 r2
b0:
  r2 = no_failure
  jump b1
b1:
  signal_check deliver @ src0:9:1
  r1 = call f0, (r0) @ src0:9:2 h0
  release r2
  return (r1)
b2:
  jump b1
"#;
    let text = accept_text("a failure that is still there", code);
    let call = "r1 = call f0, (r0) @ src0:9:2 h0 owned (r2)";
    assert!(text.contains(call), "{text}");
}

#[test]
fn a_plain_register_that_is_written_again() {
    let code = r#"
fn f5 "sum" function src0:9:0 direct (t4 borrow, t0 borrow) -> (t1)
  r0: ref t4
  r1: t0
  r2: t1
  r3: ref t4
b0:
  r2 = const k1
  r2 = len r0
  r2 = int_add r2, r2 @ src0:9:1
  r3 = const k0
  r3 = copy r0
  branch r1, b1, b2
b1:
  r2 = len r3
  jump b2
b2:
  return (r2)
"#;
    accept_text("a plain register", code);
}

/// A loop over a list that grows in it: the element is gone each time, and
/// the next step of the loop borrows another.
#[test]
fn an_element_of_a_list_that_grows_in_its_loop() {
    let code = r#"
fn f5 "grow" function src0:9:0 direct (t13 move, t1 borrow) -> (t1)
  r0: own t13
  r1: t1
  r2: t1
  r3: ref(r0) t4
  r4: own t4
b0:
  r2 = copy r1
  jump b1
b1:
  r3 = list_next r0, r2, b2, b3
b2:
  signal_check deliver @ src0:9:1
  r4 = retain r3
  list_append r0, r4 @ src0:9:2
  jump b1
b3:
  release r0
  return (r2)
"#;
    accept_text("a list that grows", code);
}

/// The list that could not grow is the list it was, so the handler may read
/// the element that was borrowed from it.
#[test]
fn an_element_of_a_list_that_could_not_grow() {
    let code = r#"
fn f5 "grow" function src0:9:0 direct (t13 move, t1 borrow, t4 borrow) -> (t1)
  r0: own t13
  r1: t1
  r2: ref t4
  r3: ref(r0) t4
  r4: own t4
  r5: t1
  r6: own failure
  h0: catch faults b1 r6
b0:
  r3 = list_get r0, r1, proved=false @ src0:9:1
  r4 = retain r2
  list_append r0, r4 @ src0:9:2 h0
  release r0
  return (r1)
b1:
  release r6
  r5 = len r3
  release r0
  return (r5)
"#;
    let text = accept_text("a list that could not grow", code);
    assert!(text.contains("h0: catch faults b1 r6 keeps (r0)"), "{text}");

    // Had it grown, the element would be gone.
    let after = text.replace(
        "  release r0\n  return (r1)\n",
        "  r5 = len r3\n  release r0\n  return (r1)\n",
    );
    let r = verify(&world::image(&after)).expect_err("the list has grown");
    let gone = Reason::Borrowed {
        owner: Reg(0),
        by: Reg(3),
    };
    assert_eq!((r.place, r.reason), (Some((BlockId(0), 3)), gone));
}

/// As many parameters as a function can have, all of them moved, and used and
/// released in a loop that waits in many places and fails into a handler,
/// with as many registers more.
#[test]
fn many_parameters_and_many_sites_that_wait() {
    let n = 255;
    let params = vec!["t4 move"; n].join(", ");
    let mut code = format!("fn f5 \"many\" function src0:9:0 suspending ({params}) -> (t1)\n");
    (0..2 * n).for_each(|r| code += &format!("  r{r}: own t4\n"));
    let [flag, sum, failure] = [2 * n, 2 * n + 1, 2 * n + 2];
    code += &format!("  r{flag}: t0\n  r{sum}: t1\n  r{failure}: own failure\n");
    code += &format!("  h0: cleanup b3 r{failure}\nb0:\n");
    (n..2 * n).for_each(|r| code += &format!("  r{r} = retain r{}\n", r - n));
    code += &format!("  r{sum} = const k1\n  jump b1\nb1:\n");
    code += "  signal_check deliver @ src0:9:1 h0\n";
    for r in 0..2 * n {
        code += &format!("  r{flag} = le r{sum}, r{sum}\n");
        code += "  call_wait f3, () @ src0:9:2 h0\n";
        // Half of them are given away and come back.
        if r % 2 == 0 {
            code += &format!("  call f1, (move r{r}) @ src0:9:3 h0\n");
            code += &format!("  r{r} = retain r{}\n", r + 1);
        }
    }
    code += &format!("  branch r{flag}, b1, b2\nb2:\n");
    (0..2 * n).for_each(|r| code += &format!("  release r{r}\n"));
    code += &format!("  return (r{sum})\nb3:\n");
    // The handler releases some of those that are never away itself, the
    // unwinding the others.
    (0..2 * n).filter(|r| r % 6 == 1).for_each(|r| {
        code += &format!("  release r{r}\n");
    });
    code += &format!("  rethrow r{failure} @ src0:9:4\n");
    let text = accept_text("many parameters", &code);
    assert!(
        text.contains("h0: cleanup b3 r512 keeps (r1, r7, r13, "),
        "{text}"
    );
}

/// Every list that an instruction can have, without elements.
#[test]
fn lists_without_elements() {
    let code = r#"
fn f5 "nothing" function src0:9:0 suspending (t1 borrow) -> ()
  r0: t1
  r1: own t13
  r2: own t15
  r3: own t4
b0:
  r1 = new_list ()
  r2 = new_map {}
  r3 = text_build [] @ src0:9:1
  parallel [] @ src0:9:2
  release r1
  release r2
  release r3
  call_wait f3, () @ src0:9:3
  switch r0, [], b1
b1:
  return ()
"#;
    accept_text("empty lists", code);
}

#[test]
fn the_examples() {
    for e in examples::all() {
        accept_built(e.name, &e.image);
    }
}

#[test]
fn what_the_builder_makes() {
    programs::for_each_program(|_, image| accept_built("a program", image));
}

/// A site in the text of a function: where it stands, and its line.
struct Site<'t> {
    place: (BlockId, u32),
    /// The number of the line in the text.
    line: usize,
    text: &'t str,
}

fn sites(text: &str) -> Vec<Site<'_>> {
    let mut place = (BlockId(0), 0);
    let mut sites = Vec::new();
    let blocks = text.lines().position(|l| l == "b0:").expect("a block");
    for (line, text) in text.lines().enumerate().skip(blocks + 1) {
        if text.starts_with('b') {
            place = (BlockId(place.0.0 + 1), 0);
            continue;
        }
        let code = text.split(" ;").next().expect("a line");
        if code.contains(" @ src") {
            sites.push(Site {
                place,
                line,
                text: code,
            });
        }
        place.1 += 1;
    }
    sites
}

/// The registers of a map of a site.
fn map(line: &str, name: &str) -> Vec<Reg> {
    let Some((_, set)) = line.split_once(&format!(" {name} (")) else {
        return Vec::new();
    };
    let set = set.split(')').next().expect("an end");
    let numbers = set.split(", ").map(|r| r[1..].parse().expect("a number"));
    numbers.map(Reg).collect()
}

/// The line with another map.
fn with_map(line: &str, name: &str, set: &[Reg]) -> String {
    let set: Vec<String> = set.iter().map(Reg::to_string).collect();
    let [mut owned, mut live] = ["owned", "live"].map(|n| {
        let set = map(line, n);
        let set: Vec<String> = set.iter().map(Reg::to_string).collect();
        set.join(", ")
    });
    *(if name == "owned" {
        &mut owned
    } else {
        &mut live
    }) = set.join(", ");
    let start = [" owned (", " live ("].iter().filter_map(|m| line.find(m));
    let start = start.min().unwrap_or(line.len());
    format!("{} owned ({owned}) live ({live})", &line[..start]).replace(" live ()", "")
}

/// Changes one register of a map in the text, and gives what the verifier
/// says of the function.
fn changed(
    image: &Image,
    id: FuncId,
    text: &str,
    site: &Site<'_>,
    name: &str,
    set: &[Reg],
) -> Result<(), (Option<(BlockId, u32)>, Reason)> {
    let line = with_map(site.text, name, set);
    let lines = text.lines().enumerate();
    let lines = lines.map(|(i, l)| if i == site.line { &line } else { l });
    let text = lines.flat_map(|l| [l, "\n"]).collect::<String>();
    let functions = text::parse(&text, image).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let (read, f) = &functions[0];
    assert_eq!(*read, id);
    let result = verify_function(image, id, f);
    result.map_err(|r| (r.place, r.reason))
}

/// Of each function of the programs, one site after the other in turn, and
/// one register after the other of all that could stand in its maps.
#[test]
fn one_wrong_register_in_a_map() {
    // How often each change was tried, so that none is left out.
    let tried = [const { AtomicUsize::new(0) }; 5];
    let turn = AtomicUsize::new(0);
    programs::for_each_program(|_, image| {
        for (i, f) in image.functions().iter().enumerate() {
            let id = FuncId(i as u32);
            let mut text = String::new();
            text::print_function(&mut text, image, id, f).unwrap();
            let sites = sites(&text);
            assert_eq!(sites.len(), f.sites().len(), "{text}");
            // One that waits, if there is one, and any other.
            let waits: Vec<_> = sites
                .iter()
                .filter(|s| !map(s.text, "live").is_empty())
                .collect();
            let turn = turn.fetch_add(1, Relaxed);
            let of = |sites: &[&Site<'_>]| sites.get(turn % sites.len().max(1)).map(|s| s.line);
            let chosen = [of(&sites.iter().collect::<Vec<_>>()), of(&waits)];
            for s in sites.iter().filter(|s| chosen.contains(&Some(s.line))) {
                change_owned(image, f, id, &text, s, turn, &tried);
                if !map(s.text, "live").is_empty() {
                    change_live(image, f, id, &text, s, turn, &tried);
                }
            }
        }
    });
    let tried = tried.map(AtomicUsize::into_inner);
    assert!(tried.iter().all(|n| *n > 50), "{tried:?}");
}

type Tried = [AtomicUsize; 5];

/// The set with `r` in it, or without it if it was.
fn toggled(set: &[Reg], r: Reg) -> Vec<Reg> {
    let mut set = set.to_vec();
    match set.binary_search(&r) {
        Ok(at) => drop(set.remove(at)),
        Err(at) => set.insert(at, r),
    }
    set
}

fn change_owned(
    image: &Image,
    f: &Function,
    id: FuncId,
    text: &str,
    s: &Site<'_>,
    turn: usize,
    tried: &Tried,
) {
    let owned = map(s.text, "owned");
    let all = (0..f.regs().len() as u32).map(Reg);
    let all: Vec<Reg> = all
        .filter(|r| f.regs()[r.index()].hold == Hold::Owned)
        .collect();
    if all.is_empty() {
        return;
    }
    let reg = all[turn % all.len()];
    let missing = owned.contains(&reg);
    let result = changed(image, id, text, s, "owned", &toggled(&owned, reg));
    let expected = (Some(s.place), Reason::OwnedMap { reg, missing });
    assert_eq!(result, Err(expected), "{}\n{text}", s.text);
    tried[usize::from(missing)].fetch_add(1, Relaxed);
}

fn change_live(
    image: &Image,
    f: &Function,
    id: FuncId,
    text: &str,
    s: &Site<'_>,
    turn: usize,
    tried: &Tried,
) {
    let (owned, live) = (map(s.text, "owned"), map(s.text, "live"));
    // One that is in it, one that need not be, and one that is full and not
    // read, which may be added.
    let more = owned.iter().copied().find(|r| !live.contains(r));
    let any = Reg((turn % f.regs().len()) as u32);
    for reg in [live[turn % live.len()], any].into_iter().chain(more) {
        let missing = live.contains(&reg);
        let result = changed(image, id, text, s, "live", &toggled(&live, reg));
        if !missing && owned.contains(&reg) {
            assert_eq!(result, Ok(()), "{}\n{text}", s.text);
            tried[4].fetch_add(1, Relaxed);
            continue;
        }
        let expected = (Some(s.place), Reason::LiveMap { reg, missing });
        assert_eq!(result, Err(expected), "{}\n{text}", s.text);
        tried[2 + usize::from(missing)].fetch_add(1, Relaxed);
    }
}
