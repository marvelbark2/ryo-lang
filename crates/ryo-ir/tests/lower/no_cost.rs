//! A `catch` costs nothing where nothing fails: the code of its operand is that of
//! the same expression alone, instruction for instruction.

use crate::programs;
use ryo_ir::lir::id::FuncId;
use ryo_ir::text;
use std::collections::HashMap;

const REST: &str = r#"
error Gone -> 410
error Late -> 503
fn risky(n: int) -> int { if n == 0 { throw Gone() } n }
fn told(n: int) -> str { "{risky(n)}" }
fn say(s: str) { log.info(s) }
"#;

/// The instructions of the first function that a run without a failure can come to,
/// with their positions, each block behind the first one that leads to it.
fn on_the_way(text: &str) -> Vec<String> {
    let (image, missing) = programs::lower(&programs::program("cost", text)).expect("an image");
    assert_eq!(missing, [], "{text}");
    let image = image.finish().expect("an image");
    let function = image.function(FuncId(0)).expect("a function");
    let mut code = String::new();
    text::print_function(&mut code, &image, FuncId(0), function).expect("a text");
    let mut blocks: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut block = None;
    for line in code.lines() {
        match line.strip_suffix(':') {
            Some(name) if !name.starts_with(' ') => block = Some(name),
            _ => blocks
                .entry(block.unwrap_or("before"))
                .or_default()
                .push(line.trim()),
        }
    }
    let (mut way, mut seen, mut next) = (Vec::new(), Vec::new(), vec!["b0"]);
    while let Some(block) = next.pop() {
        if seen.contains(&block) {
            continue;
        }
        seen.push(block);
        for line in &blocks[block] {
            // Where an instruction fails to is what a `catch` changes.
            let line = line.split(" ; ").next().unwrap_or(line);
            let (inst, place) = line.split_once(" @ ").unwrap_or((line, ""));
            let place = place.split(' ').find(|part| part.starts_with("src"));
            way.push(format!("{inst} {}", place.unwrap_or_default()));
            let to = inst.split([' ', ',', '(', ')', '[', ']']);
            next.extend(to.filter(|word| blocks.contains_key(word)));
        }
    }
    way
}

/// With new numbers for registers and blocks, in the order in which they come, and
/// without the jumps, of which it gives the number.
fn in_order(way: &[String]) -> (Vec<String>, usize) {
    let mut known: HashMap<String, String> = HashMap::new();
    let is_name = |word: &str| {
        let number = word.strip_prefix(['r', 'b']).unwrap_or_default();
        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
    };
    let is_jump = |inst: &&String| inst.starts_with("jump ");
    let mut lines = Vec::new();
    for inst in way.iter().filter(|inst| !is_jump(inst)) {
        let words = inst.split_inclusive([' ', ',', '(', ')', '[', ']']);
        let words = words.map(|word| {
            let end = word.trim_end_matches([' ', ',', '(', ')', '[', ']']);
            if !is_name(end) {
                return word.to_owned();
            }
            let (kind, count) = (&end[..1], known.len());
            let new = known.entry(end.to_owned());
            let new = new.or_insert_with(|| format!("{kind}{count}"));
            format!("{new}{}", &word[end.len()..])
        });
        lines.push(words.collect());
    }
    (lines, way.iter().filter(is_jump).count())
}

/// The two registers of an instruction that brings a value from one to another.
fn moved(inst: &str) -> Option<(&str, &str)> {
    let both = inst.split_once(" = copy ");
    let (to, from) = both.or_else(|| inst.split_once(" = move "))?;
    Some((to.trim(), from.trim()))
}

/// Leaves out what brings the value to where the arms bring theirs, if there is
/// such an instruction.
fn without_join(way: &[String], alone: &[String]) -> Vec<String> {
    let moves = |way: &[String]| -> Vec<usize> {
        let moves = way.iter().enumerate();
        let moves = moves.filter(|(_, inst)| moved(inst).is_some());
        moves.map(|(place, _)| place).collect()
    };
    let places = moves(way);
    assert!(places.len() <= moves(alone).len() + 1, "{way:#?}");
    let (wanted, _) = in_order(alone);
    let tries = places.into_iter().map(|place| {
        let (to, from) = moved(&way[place]).expect("two registers");
        let mut rest = way.to_vec();
        rest.remove(place);
        let same = |inst: &String| {
            let words = inst.split_inclusive([' ', ',', '(', ')', '[', ']']);
            let words = words.map(|word| {
                let end = word.trim_end_matches([' ', ',', '(', ')', '[', ']']);
                let new = if end == to { from } else { end };
                format!("{new}{}", &word[end.len()..])
            });
            words.collect::<String>()
        };
        rest.iter().map(same).collect::<Vec<String>>()
    });
    let mut tries = tries.filter(|way| in_order(way).0 == wanted);
    tries.next().unwrap_or_else(|| way.to_vec())
}

#[test]
fn an_operand_has_the_code_that_it_has_alone() {
    let operands = [
        ("int", "risky(n)"),
        ("str", "told(n)"),
        ("str", "s + told(n) + \"{risky(n)}\""),
        ("[str]", "[s, told(n), told(n + 1)]"),
        ("int", "{ let b = risky(n) b + risky(b) }"),
        ("int", "if n > 1 { risky(n) } else { xs[n] }"),
        ("int", "{ var sum = 0 for x in xs { sum += risky(x) } sum }"),
        ("int", "{ if n == 1 { return s } n % risky(n) }"),
        (
            "int",
            "match s { \"a\" => risky(n), \"b\" => 1, _ => 10 % n }",
        ),
        ("int", "(risky(n) catch { Late => 1 })"),
        ("int?", "if n > 1 { risky(n) } else { null }"),
        ("int", "n + 1"),
    ];
    let handlers = [
        "catch _ => throw Late()",
        "catch e => throw e",
        "catch { Gone => throw Late() }",
        "catch { Gone | Late => throw Late(), Fault => { return s } }",
        "catch { Fault(name) if name == s => throw Late(), _ => { return s } }",
    ];
    for (ty, operand) in operands {
        let program = |handler: &str| {
            let head = "fn it(n: int, s: str, xs: [int]) -> str {";
            let line = format!("let a: {ty} = {operand} {handler}");
            let said = match ty {
                "int?" => "\"{a ?? 0}\"",
                "[str]" => "a[0]",
                _ => "\"{a}\"",
            };
            format!("{head}\n  {line}\n  say({said})\n  s\n}}\n{REST}")
        };
        let alone = on_the_way(&program(""));
        let (wanted, jumps) = in_order(&alone);
        for handler in handlers {
            let way = on_the_way(&program(handler));
            let (own, own_jumps) = in_order(&without_join(&way, &alone));
            assert_eq!(own, wanted, "{operand} {handler}");
            assert!(own_jumps <= jumps + 1, "{operand} {handler}: {way:#?}");
        }
    }
}
