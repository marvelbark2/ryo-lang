//! What the parser refuses: for each thing a text, with the place and the
//! kind of the error.
//!
//! The place is marked in the text with `¦`, which is taken out before the
//! text is read.

#[path = "text/world.rs"]
mod world;

use ryo_ir::image::{Image, ImageBuilder, ImageErrorKind};
use ryo_ir::lir::builder::BuildErrorKind;
use ryo_ir::lir::func::{Function, Param, Signature};
use ryo_ir::lir::id::{BlockId, FuncId, Reg, TypeId};
use ryo_ir::lir::ty::TyRef;
use ryo_ir::text::{ParseError, ParseErrorKind as K, assemble, parse};
use ryo_ir::verify::verify;

/// A function with one of everything that a text can have.
const RIGHT: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow, t4 move) -> (t1, t0)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
  r4: t0
  r5: own failure
  r6: own failure
  r7: own t4
  r8: own t14
  i0: f0 @ src0:8:1
  i1: f1 @ src0:8:2@i0
  h0: cleanup b3 r5
  h1: catch faults b4 r6 outer h0 keeps (r1)
b0:
  r3 = const k1
  r2 = copy r1
  switch r3, [b1, b2], b2
b1:
  r3 = call f0, (r2) @ src0:9:1@i1 h1 owned (r1)
  signal_check deliver @ src0:9:2 owned (r1) live (r1, r3)
  r7 = text_build [k0, r3] @ src0:9:3 owned (r1)
  r8 = new_object t14, {r7, r3, absent}
  r4 = field_present r8, .2
  release r8
  release r1
  return (r3, r4)
b2:
  fault internal, r2 @ src0:9:4 h1 owned (r1)
b3:
  rethrow r5 @ src0:9:5
b4:
  release r6
  release r1
  r3 = const k1
  r4 = le r3, r3
  return (r3, r4)
"#;

/// Takes the mark out of a text: the text, and the line and the column of
/// the mark, both from 1.
fn marked(text: &str) -> (String, u32, u32) {
    let (mut line, mut column) = (1, 1);
    let mut place = None;
    let mut out = String::new();
    for c in text.chars() {
        if c == '¦' {
            assert!(place.is_none(), "two marks: {text}");
            place = Some((line, column));
            continue;
        }
        out.push(c);
        if c == '\n' {
            (line, column) = (line + 1, 1);
        } else {
            column += 1;
        }
    }
    let (line, column) = place.unwrap_or_else(|| panic!("no mark: {text}"));
    (out, line, column)
}

type Parsed = Result<Vec<(FuncId, Function)>, ParseError>;

#[track_caller]
fn refused(by: impl Fn(&str, &ImageBuilder) -> Parsed, env: &ImageBuilder, text: &str, kind: K) {
    let (text, line, column) = marked(text);
    let e = match by(&text, env) {
        Ok(_) => panic!("{kind:?}: this is taken\n{text}"),
        Err(e) => e,
    };
    assert_eq!((e.line, e.column, &e.kind), (line, column, &kind), "{text}");
    let shown = e.to_string();
    let place = format!("line {line}, column {column}: ");
    assert!(
        shown.len() > place.len() && shown.starts_with(&place),
        "{shown}"
    );
}

fn world() -> ImageBuilder {
    world::world(&[world::HELPERS, RIGHT])
}

#[test]
fn the_function_that_is_changed_is_right() {
    verify(&world::image(RIGHT)).unwrap();
}

/// Each change of the function, and what is said of it.
#[test]
fn each_wrong_thing_is_refused_where_it_stands() {
    let expected = K::Expected;
    let index = |what, found| K::Index { what, found };
    let next = |what, expected| K::Next { what, expected };
    let cases: &[(&str, &str, K)] = &[
        // The first line.
        ("fn f5", "¦foo f5", expected("a function")),
        ("fn f5", "fn ¦5", expected("function")),
        ("fn f5", "fn ¦f9", index("function", 9)),
        ("fn f5", "fn f¦05", K::Number),
        ("\"it\"", "¦it", expected("a name in quotes")),
        ("\"it\"", "¦\"it", K::OpenQuote),
        ("\"it\"", "\"i¦\\q\"", K::Escape),
        ("\"it\"", "\"i¦\\u{110000}\"", K::Escape),
        ("\"it\"", "\"i¦\\u{0000041}\"", K::Escape),
        ("\"it\"", "\"é¦\u{7}t\"", K::Escape),
        (
            "function src0",
            "¦method src0",
            expected("a kind of function"),
        ),
        ("src0:9:0 sus", "¦0:9:0 sus", expected("file")),
        (
            "src0:9:0 sus",
            "src0:9 ¦:0 sus",
            expected("a line and a column"),
        ),
        (
            "src0:9:0 sus",
            "¦src4294967295:9:0 sus",
            index("file", u32::MAX),
        ),
        ("src0:9:0 sus", "src0:¦4294967296:0 sus", K::Number),
        (
            "suspending",
            "¦waiting",
            expected("`direct` or `suspending`"),
        ),
        ("(t4 borrow", "¦t4 borrow", expected("(")),
        ("t4 borrow,", "t4 ¦read,", expected("`borrow` or `move`")),
        ("t4 borrow,", "¦t99 borrow,", index("type", 99)),
        ("t4 borrow, t4", "t4 borrow ¦t4", expected(")")),
        (") -> (t1", ") ¦(t1", expected("->")),
        ("(t1, t0)", "¦(t1, t0, t0)", K::TooMany("results")),
        ("(t1, t0)", "(t1, t0) ¦x", expected("the end of the line")),
        // Another signature than the declared one, in each of its parts.
        ("suspending", "¦direct", K::Signature),
        (
            "suspending (t4 borrow",
            "¦suspending (t4 move",
            K::Signature,
        ),
        (
            "suspending (t4 borrow",
            "¦suspending (t4? borrow",
            K::Signature,
        ),
        (
            "suspending (t4 borrow, t4 move)",
            "¦suspending (t4 borrow)",
            K::Signature,
        ),
        (
            "suspending (t4 borrow, t4 move) -> (t1, t0)",
            "¦suspending (t4 borrow, t4 move) -> (t1)",
            K::Signature,
        ),
        // Registers.
        ("r3: t1", "¦r4: t1", next("register", 3)),
        ("r3: t1", "¦r2: t1", next("register", 3)),
        ("r3: t1", "r3 ¦t1", expected(":")),
        ("r3: t1", "r3: ¦int", expected("type")),
        ("r3: t1", "r3: ¦t99", index("type", 99)),
        ("r3: t1", "r3: t1 ¦?", expected("the end of the line")),
        ("r3: t1", "r3: reader ¦t1", expected("(")),
        ("r3: t1", "r3: reader(¦t99)", index("type", 99)),
        ("ref(r1) t4", "ref(¦r9) t4", index("register", 9)),
        ("ref(r1) t4", "ref(¦k1) t4", expected("a register")),
        ("r0: ref t4", "¦r0: ref t9", K::ParamRegister(Reg(0))),
        ("r1: own t4", "¦r1: own failure", K::ParamRegister(Reg(1))),
        // Inlined calls: the function, and the call around it.
        ("i1: f1", "¦i2: f1", next("inlined call", 1)),
        ("i1: f1", "i1: ¦f9", index("function", 9)),
        (
            "f1 @ src0:8:2@i0",
            "f1 @ src0:8:2@¦i1",
            index("inlined call", 1),
        ),
        ("f1 @ src0:8:2@i0", "f1 ¦src0:8:2@i0", expected("@")),
        // Handlers.
        ("h1: catch", "¦h2: catch", next("handler", 1)),
        ("h1: catch", "h1: ¦finally", expected("a kind of handler")),
        ("cleanup b3 r5", "cleanup ¦b5 r5", index("block", 5)),
        ("cleanup b3 r5", "cleanup b3 ¦r9", index("register", 9)),
        ("cleanup b3 r5", "cleanup b3¦", expected("register")),
        ("outer h0", "outer ¦h1", index("handler", 1)),
        ("keeps (r1)", "keeps (¦r0)", K::NotOwned(Reg(0))),
        ("keeps (r1)", "keeps (¦r9)", index("register", 9)),
        ("keeps (r1)", "keeps (r1, ¦r1)", K::Unordered(Reg(1))),
        // Blocks.
        ("b1:\n", "¦b3:\n", next("block", 1)),
        ("b0:\n", "¦r9 = const k1\nb0:\n", expected("a block")),
        ("b0:\n", "¦release r1\nb0:\n", expected("a block")),
        // Names of blocks that are not there.
        ("[b1, b2], b2", "[b1, ¦b7], b2", index("block", 7)),
        ("[b1, b2], b2", "[b1, b2], ¦b5", index("block", 5)),
        // Instructions.
        ("copy r1", "¦copies r1", K::Instruction),
        ("copy r1", "¦", K::Instruction),
        ("r2 = copy r1", "¦copy r1", K::Results),
        ("r2 = copy r1", "¦r2, r3 = copy r1", K::Results),
        ("r2 = copy r1", "¦r9 = copy r1", index("register", 9)),
        ("r2 = copy r1", "r2 ¦copy r1", expected("=")),
        ("release r8", "¦r3 = release r8", K::Results),
        ("copy r1", "copy ¦k0", expected("register")),
        ("copy r1", "copy r1¦, r2", expected("the end of the line")),
        ("switch r3, [b1", "switch r3 ¦[b1", expected(",")),
        ("switch r3, [b1", "switch r3, ¦b1", expected("[")),
        ("const k1\n  r2", "const ¦k77\n  r2", index("constant", 77)),
        ("new_object t14", "new_object ¦t77", index("type", 77)),
        ("call f0", "call ¦f77", index("function", 77)),
        ("[k0, r3]", "[k0, r3:¦256]", K::Number),
        (
            "[k0, r3]",
            "[k0, ¦h1]",
            expected("a constant or a register"),
        ),
        ("absent}", "¦null}", expected("a register or `absent`")),
        ("r8, .2", "r8, ¦2", expected("a field")),
        ("deliver", "¦later", expected("`deliver` or `hold`")),
        (
            "fault internal",
            "fault ¦external",
            expected("a kind of fault"),
        ),
        // Sites, and what is none.
        ("(r2) @ src0:9:1@i1 h1 owned (r1)", "(r2)¦", K::NoPosition),
        ("(r2) @ src0:9:1@i1 h1", "(r2) ¦h1", K::NoPosition),
        ("(r2) @ src0:9:1@i1", "(r2) ¦at src0:9:1@i1", expected("@")),
        ("src0:9:1@i1", "src0:9:1@¦i2", index("inlined call", 2)),
        ("@i1 h1", "@i1 ¦h2", index("handler", 2)),
        ("copy r1", "copy r1 ¦@ src0:9:9", K::NotASite),
        ("copy r1", "copy r1 ¦h1", K::NotASite),
        ("copy r1", "copy r1 ¦owned (r1)", K::NotASite),
        ("copy r1", "copy r1 ¦live (r1)", K::NotASite),
        // Maps.
        (
            "h1 owned (r1)\n  sig",
            "h1 owned (¦r0)\n  sig",
            K::NotOwned(Reg(0)),
        ),
        (
            "h1 owned (r1)\n  sig",
            "h1 owned (r1, ¦r1)\n  sig",
            K::Unordered(Reg(1)),
        ),
        (
            "h1 owned (r1)\n  sig",
            "h1 owned (r7, ¦r1)\n  sig",
            K::Unordered(Reg(1)),
        ),
        (
            "h1 owned (r1)\n  sig",
            "h1 owned (r1 ¦r7)\n  sig",
            expected(")"),
        ),
        (
            "h1 owned (r1)\n  sig",
            "h1 owned (r1) ¦live (r3)\n  sig",
            K::NotWaiting,
        ),
        ("live (r1, r3)", "live (r1, r3, ¦r0)", K::Unordered(Reg(0))),
        ("live (r1, r3)", "live (¦r9)", index("register", 9)),
        (
            "owned (r1) live (r1, r3)",
            "live (r1, r3) ¦owned (r1)",
            expected("the end of the line"),
        ),
    ];
    let env = world();
    for (from, to, kind) in cases {
        assert!(RIGHT.contains(from), "{from}");
        refused(parse, &env, &RIGHT.replacen(from, to, 1), kind.clone());
    }
}

/// An index of each table that an instruction can name an entry of: the last
/// one that is there, then one more. Registers, blocks, handlers and inlined
/// calls stand above.
#[test]
fn each_index_is_compared_with_its_table() {
    let head = "fn f5 \"it\" function src0:9:0 direct () -> ()\n";
    let head = format!("{head}  r0: t0\n  r1: ref t4\n  r2: t1\nb0:\n");
    let env = world::world(&[world::HELPERS, &head]);
    for (what, last, before, after) in [
        ("let", "let0", "r1 = let_get ", ""),
        ("context", "ctx0", "r1 = context_get ", " @ src0:9:1"),
        ("native", "n0", "call_native ", ", <>, () @ src0:9:1"),
        ("pattern", "re0", "r0 = matches r1, ", ""),
        ("plan", "p0", "r1 = run_plan ", ", (r2) @ src0:9:1"),
        ("type", "t18", "r0 = is_type r1, ", ""),
        ("function", "f5", "call ", ", () @ src0:9:1"),
        ("constant", "k1", "r2 = const ", ""),
    ] {
        let text = |of: &str| format!("{head}  {before}{of}{after}\n  return ()\n");
        let digits = last.trim_start_matches(|c: char| c.is_ascii_lowercase());
        let n: u32 = digits.parse().unwrap();
        let there = text(last);
        parse(&there, &env).unwrap_or_else(|e| panic!("{e}\n{there}"));
        let prefix = &last[..last.len() - digits.len()];
        for found in [n + 1, u32::MAX] {
            let text = text(&format!("¦{prefix}{found}"));
            refused(parse, &env, &text, K::Index { what, found });
        }
    }
}

/// The blocks are divided by the labels, and by the instructions that end
/// one: both have to say the same.
#[test]
fn a_block_has_one_end_and_a_function_a_block() {
    let head = "fn f5 \"it\" function src0:9:0 direct () -> ()\n";
    let env = world::world(&[world::HELPERS, head, "fn f6 function direct () -> ()"]);
    let next = "fn f6 \"next\" function src0:9:0 direct () -> ()\nb0:\n  return ()\n";
    let texts = [
        ("¦HEAD", K::NoBlock),
        ("¦HEAD; nothing\n\nNEXT", K::NoBlock),
        ("HEAD¦b0:\n", K::NoEnd(BlockId(0))),
        ("HEAD¦b0:\nb1:\n  return ()\n", K::NoEnd(BlockId(0))),
        (
            "HEADb0:\n  jump b1\n¦b1:\n  safepoint\nNEXT",
            K::Instruction,
        ),
        ("HEADb0:\n  jump b1\n  ¦b1:\nNEXT", K::NoEnd(BlockId(1))),
        ("HEADb0:\n  return ()\n  ¦return ()\n", K::AfterEnd),
        ("HEADb0:\n  return ()\n¦HEADb0:\n", K::Again(FuncId(5))),
        ("¦r0: t1\nHEAD", K::Expected("a function")),
    ];
    for (text, kind) in texts {
        // What stands for the first line has the mark inside it, or before.
        let text = text.replace("HEAD", head).replace("NEXT", next);
        let text = match &kind {
            K::Instruction => text.replace('¦', "").replace("  safe", "  ¦safe"),
            K::Again(_) => text.replace("¦fn f5", "fn ¦f5"),
            _ => text,
        };
        refused(parse, &env, &text, kind);
    }
    // Both of them together are right.
    let both = format!("{head}b0:\n  return ()\n{next}");
    assert_eq!(parse(&both, &env).unwrap().len(), 2);
    assert_eq!(parse("", &env), Ok(Vec::new()));
    assert_eq!(parse(" \n; only this", &env), Ok(Vec::new()));
}

#[test]
fn each_parameter_has_a_register() {
    let head = "fn f5 \"it\" function src0:9:0 direct (t4 borrow, t1 borrow) -> ()\n";
    let env = world::world(&[world::HELPERS, head]);
    let text = format!("{head}  r0: ref t4\n¦b0:\n  return ()\n");
    refused(parse, &env, &text, K::ParamRegister(Reg(1)));
}

/// 255 parameters are the most, and one more if the first is the object of
/// the function itself.
#[test]
fn too_many_parameters() {
    let int = TyRef::of(TypeId::INT);
    let env = |first: TypeId, n: usize| {
        let mut b = world::world(&[world::HELPERS]);
        let mut params = vec![Param::borrowed(int); n];
        params[0] = Param::borrowed(TyRef::of(first));
        b.declare(Signature::direct(params, [int]));
        b
    };
    let text = |first: &str, hold: &str, n: usize| {
        let mut text = format!("fn f5 \"many\" lambda src0:9:0 direct ¦({first} borrow");
        text += &", t1 borrow".repeat(n - 1);
        text += &format!(") -> (t1)\n  r0: {hold}{first}\n");
        (1..n).for_each(|i| text += &format!("  r{i}: t1\n"));
        text + &format!("b0:\n  return (r{})\n", n - 1)
    };
    let refuse = |first, name: &str, hold, n| {
        let too_many = K::TooMany("parameters");
        refused(parse, &env(first, n), &text(name, hold, n), too_many);
    };
    refuse(TypeId::INT, "t1", "", 256);
    refuse(TypeId::INT, "t1", "", 100_000);
    refuse(TypeId(17), "t17", "ref ", 257);

    for (first, name, hold, n) in [
        (TypeId::INT, "t1", "", 255),
        (TypeId(17), "t17", "ref ", 256),
    ] {
        let mut b = env(first, n);
        let (text, ..) = marked(&text(name, hold, n));
        for (id, f) in parse(&(world::HELPERS.to_string() + &text), &b).unwrap() {
            b.define(id, f);
        }
        let image = Image::read(&b.finish().unwrap().to_bytes()).unwrap();
        verify(&image).unwrap_or_else(|r| panic!("{r}"));
        world::there_and_back(&image);
    }
}

/// Code that is written by hand has no maps, and is refused where the
/// builder refuses it.
#[test]
fn code_by_hand() {
    let by_hand = |text: &str, env: &ImageBuilder| assemble(text, env);
    let env = world();
    // The first map in the text is that of a handler.
    let text = RIGHT.replace("keeps (r1)", "¦keeps (r1)");
    refused(by_hand, &env, &text, K::Map);
    let text = RIGHT
        .replace(" keeps (r1)", "")
        .replacen("owned (r1)", "¦owned (r1)", 1);
    refused(by_hand, &env, &text, K::Map);
    let bare = |text: &str| text.replace(" keeps (r1)", "").replace(" owned (r1)", "");
    let text = bare(RIGHT).replace("live (r1, r3)", "¦live (r1, r3)");
    refused(by_hand, &env, &text, K::Map);

    let right = bare(RIGHT).replace(" live (r1, r3)", "");
    // What the builder makes of it is the function with its maps.
    let made = assemble(&right, &env).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(made, parse(RIGHT, &env).unwrap());

    // The builder holds a parameter as it is passed; so must the text.
    let text = right.replace("  r1: own t4", "  ¦r1: ref t4");
    refused(by_hand, &env, &text, K::Held(Reg(1)));
    // The first use of a register that nothing was written to.
    let text = right.replace("  r3 = const k1\n  r2 = copy", "  r2 = copy");
    let (line, column) = (18, 3);
    let e = assemble(&text, &env).expect_err("r3 is empty");
    assert_eq!((e.line, e.column), (line, column), "{e}\n{text}");
    let K::Build(e) = e.kind else { panic!("{e}") };
    assert_eq!(e.kind, BuildErrorKind::Empty(Reg(3)));
    assert_eq!(e.place, Some((BlockId(0), 1)));
    // An error without a place in the code is that of the function.
    let text = right.replace("cleanup b3 r5", "cleanup b3 r1");
    let e = assemble(&text, &env).expect_err("not a failure");
    assert_eq!((e.line, e.column), (2, 1), "{e}");
}

/// Some places by their numbers, and a column that is counted in characters
/// and not in bytes.
#[test]
fn a_place_is_a_line_and_a_column_from_one() {
    let env = world();
    let place = |text: &str| {
        let e = parse(text, &env).expect_err("wrong");
        (e.line, e.column)
    };
    assert_eq!(place("fm f5"), (1, 1));
    assert_eq!(place("\n\n  fm f5"), (3, 3));
    assert_eq!(place(&RIGHT.replace("\"it\"", "\"é→😀\" x")), (2, 13));
    assert_eq!(
        place(&RIGHT.replace("r2 = copy r1", "r2 = copy k1")),
        (18, 13)
    );
    // The ends of lines may be those of another system.
    let other = RIGHT.replace('\n', "\r\n");
    assert_eq!(parse(&other, &env), parse(RIGHT, &env));
    // A text that ends too soon ends in an error, wherever it ends.
    let end = RIGHT.trim_end().len();
    for n in (1..end).filter(|n| RIGHT.is_char_boundary(*n)) {
        let text = &RIGHT[..n];
        let blank = text.trim().is_empty();
        assert_eq!(parse(text, &env).is_err(), !blank, "{text}");
    }
}

/// An `Env` knows no files. That a text names one that is not there is found
/// when the image is made.
#[test]
fn a_file_is_looked_for_in_the_image() {
    let mut b = world();
    let text = world::HELPERS.to_string() + &RIGHT.replace("@ src0:9:2", "@ src7:9:2");
    for (id, f) in parse(&text, &b).unwrap() {
        b.define(id, f);
    }
    let e = b.finish().expect_err("there is no such file");
    let ImageErrorKind::Index { found: 7, .. } = e.kind else {
        panic!("{e}");
    };
}

/// A character that is part of nothing, in the place of each one of the text
/// by turns, and in front of it: the error stands at it or at the beginning
/// of the thing that it is in, counted in characters.
#[test]
fn a_wrong_character_is_refused_where_it_stands() {
    let env = world();
    let name = "\"é→ 😀 \\u{1f600}\"";
    let text = RIGHT.replace("\"it\"", name);
    let text = text.replacen("r2 = copy r1", "r2 = copy r1 ; é→ 😀", 1);
    parse(&text, &env).unwrap_or_else(|e| panic!("{e}"));
    let chars: Vec<char> = text.chars().collect();
    let (mut line, mut column) = (1, 1);
    let mut seen = 0;
    for (i, &c) in chars.iter().enumerate() {
        for in_place in [true, false] {
            let after = &chars[i + usize::from(in_place)..];
            let wrong = chars[..i].iter().chain(['é'].iter()).chain(after);
            let wrong: String = wrong.collect();
            let before = text.lines().nth(line - 1).unwrap_or_default();
            let before: Vec<char> = before.chars().take(column - 1).collect();
            if before.contains(&';') {
                // A comment; without the end of its line it has the next too.
                let is_read = parse(&wrong, &env).is_ok();
                assert_eq!(is_read, !(in_place && c == '\n'), "{wrong}");
                continue;
            }
            let quotes = before.iter().filter(|c| **c == '"').count();
            let e = match parse(&wrong, &env) {
                Err(e) => e,
                // In a comment, and in a name but for what is escaped there.
                Ok(_) => {
                    assert!(
                        before.contains(&';') || quotes == 1,
                        "{line}:{column}\n{wrong}"
                    );
                    continue;
                }
            };
            seen += 1;
            let found = e.column as usize;
            assert_eq!(e.line as usize, line, "column {column}: {e}\n{wrong}");
            assert!(found <= column, "{line}:{column}: {e}\n{wrong}");
            // From there to the character it is one thing. Only a name has
            // blanks in it.
            let between = &before[found - 1..];
            let is_one = !between.iter().any(|c| " ,()[]{}<>=".contains(*c));
            assert!(is_one || quotes == 1, "{line}:{column}: {e}\n{wrong}");
        }
        (line, column) = if c == '\n' {
            (line + 1, 1)
        } else {
            (line, column + 1)
        };
    }
    assert!(seen > 1_500, "{seen}");
}

/// What `parse` takes has the form that an image asks for: only the number of
/// a file can be wrong. And its text is read as the same function.
fn becomes_an_image(mut functions: Vec<(FuncId, Function)>) {
    let mut b = world();
    functions.extend(parse(world::HELPERS, &b).unwrap());
    for (id, f) in functions {
        b.define(id, f);
    }
    match b.finish() {
        Ok(image) => {
            world::there_and_back(&image);
        }
        Err(e) => {
            let is_file = matches!(e.kind, ImageErrorKind::Index { what: "file", .. });
            assert!(is_file, "{e}");
        }
    }
}

/// Nothing panics, whatever the text is: the right one with something cut
/// out of it, put twice, or put elsewhere, in all places.
#[test]
fn a_damaged_text_is_refused_or_read() {
    let env = world();
    let mut read = 0;
    let pieces = [
        "", " ", "\n", "(", ")", "r1", "b1", "h0", "@", "\"", "é", ";", "0", ",",
    ];
    for at in 0..RIGHT.len() {
        for len in [0, 1, 3] {
            let end = (at + len).min(RIGHT.len());
            for piece in pieces {
                let text = format!("{}{piece}{}", &RIGHT[..at], &RIGHT[end..]);
                read += usize::from(assemble(&text, &env).is_ok());
                if let Ok(functions) = parse(&text, &env) {
                    read += 1;
                    // One without its function has nothing to be put in.
                    if !functions.is_empty() {
                        becomes_an_image(functions);
                    }
                }
            }
        }
    }
    assert!(read > 100, "{read}");
}
