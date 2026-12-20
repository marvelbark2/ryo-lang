//! Black-box tests of the terminal renderer (task T-G-06: "a terminal
//! renderer that keeps the 0.1 look"; "snapshot tests cover the renderer").
//!
//! Three kinds of evidence, none taken from the renderer's own output:
//!
//! 1. **The 0.1 look, byte for byte.** The expected strings of
//!    `the_0_1_look_*` were written by hand from Ryo 0.1's
//!    `print_diagnostic_full` (`legacy/crates/ryo-core/src/diagnostic.rs`):
//!    header, `-->` line, gutter of at least four columns, carets, `= hint:`
//!    line, final empty line, and the 0.1 colours. The one documented
//!    departure, `:column` after the line on the `-->` line, is isolated in
//!    `the_location_line_adds_the_column`.
//! 2. **Inline snapshots written by hand** (insta, `@"…"`) for what 0.1 did not
//!    have: ranges over several lines, related ranges in the same and in other
//!    files, fixes, clamped ranges, wide gutters. Each expectation follows the
//!    layout documented on `ryo_base::render::render_terminal`; lines and
//!    columns are counted by hand from the fixture text (from 1, columns in
//!    characters, §2.1(2) line terminators).
//! 3. **Invariants**: colour adds only SGR sequences to the plain output;
//!    neither form lets a control character, an escape or a bidirectional
//!    control from a source line, message or file name reach the terminal
//!    raw (§2.1(3) makes those characters errors, so the renderer must show
//!    the very lines that hold them); every diagnostic ends with an empty
//!    line; the renderer never panics on any span.
//!
//! Message wording is implementation-defined (§1.3); the messages here are
//! the test's own.

#![forbid(unsafe_code)]

use ryo_base::render::{TerminalOptions, render_terminal, render_terminal_all, terminal_string};
use ryo_base::{Diagnostic, Edit, FileId, Fix, SourceDb, Span, TextRange, codes};

const MAIN: &str = "\
package app

fn total(n: int) -> int {
  let x = n + \"tax\"
  let é = x
  return x
}
";

const TOML: &str = "[package]\r\nname = \"app\"\r\nedition = \"1\"\r\n";

fn plain(db: &SourceDb, d: &Diagnostic) -> String {
    terminal_string(db, d, TerminalOptions::plain())
}

fn colour(db: &SourceDb, d: &Diagnostic) -> String {
    terminal_string(db, d, TerminalOptions::colored())
}

/// ESC made visible, for colour snapshots.
fn visible(s: &str) -> String {
    s.replace('\x1b', "␛")
}

/// Removes every SGR sequence (`ESC [ digits/semicolons m`).
fn strip_sgr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("\x1b[") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let len = after
            .find(|c: char| !(c.is_ascii_digit() || c == ';'))
            .unwrap_or(after.len());
        if after[len..].starts_with('m') {
            rest = &after[len + 1..];
        } else {
            // Not SGR: keep it, so the caller sees the raw escape.
            out.push_str("\x1b[");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

struct Fixture {
    db: SourceDb,
    main: FileId,
    toml: FileId,
}

impl Fixture {
    fn new() -> Fixture {
        let mut db = SourceDb::new();
        let main = db.add("src/main.ryo", MAIN).expect("main");
        let toml = db.add("ryo.toml", TOML).expect("toml");
        Fixture { db, main, toml }
    }

    /// The span of the first occurrence of `needle` in `MAIN`.
    fn at(&self, needle: &str) -> Span {
        let start = MAIN.find(needle).unwrap_or_else(|| panic!("{needle:?}")) as u32;
        Span::new(self.main, TextRange::at(start, needle.len() as u32))
    }

    fn in_toml(&self, needle: &str) -> Span {
        let start = TOML.find(needle).unwrap_or_else(|| panic!("{needle:?}")) as u32;
        Span::new(self.toml, TextRange::at(start, needle.len() as u32))
    }

    /// Every diagnostic of the snapshots, for the invariant tests.
    fn all(&self) -> Vec<Diagnostic> {
        vec![
            self.single_line_with_everything(),
            self.two_lines(),
            self.five_lines(),
            self.related_in_another_file(),
            self.non_ascii(),
            self.whole_line_with_terminator(),
        ]
    }

    fn single_line_with_everything(&self) -> Diagnostic {
        Diagnostic::new(
            codes::SRC0001,
            self.at("\"tax\""),
            "cannot add `str` to `int`",
        )
        .with_related(self.at("n: int"), "`n` is an `int` here")
        .with_hint("convert with `str(n)`")
        .with_fix(Fix::automatic(
            "quote the sum",
            vec![
                Edit::insert(self.main, self.at("n + ").start(), "\""),
                Edit::insert(self.main, self.at("n + ").end(), "\""),
            ],
        ))
        .with_fix(Fix::manual(
            "remove the string",
            vec![Edit::delete(self.at(" + \"tax\""))],
        ))
    }

    fn two_lines(&self) -> Diagnostic {
        let start = MAIN.find("(n: int)").expect("(") as u32;
        let end = MAIN.find("x = n").expect("x") as u32 + 1;
        Diagnostic::new(
            codes::SRC0002,
            Span::new(self.main, TextRange::new(start, end)),
            "a range over two lines",
        )
    }

    fn five_lines(&self) -> Diagnostic {
        let start = MAIN.find("fn total").expect("fn") as u32;
        let end = MAIN.rfind('}').expect("}") as u32 + 1;
        Diagnostic::new(
            codes::SRC0001,
            Span::new(self.main, TextRange::new(start, end)),
            "a body over five lines",
        )
    }

    fn related_in_another_file(&self) -> Diagnostic {
        Diagnostic::new(
            codes::SRC0001,
            self.at("return"),
            "`return` needs edition 2",
        )
        .with_related(self.in_toml("edition = \"1\""), "the edition is set here")
    }

    fn non_ascii(&self) -> Diagnostic {
        let x = MAIN.find("= x\n").expect("x") as u32 + 2;
        Diagnostic::new(codes::SRC0002, self.at("é"), "a name with an accent")
            .with_related(Span::new(self.main, TextRange::at(x, 1)), "read here")
    }

    fn whole_line_with_terminator(&self) -> Diagnostic {
        Diagnostic::new(
            codes::SRC0001,
            Span::new(self.main, TextRange::new(0, 12)),
            "a whole line",
        )
    }
}

// ---------------------------------------------------------------------------
// 1. The 0.1 look.
// ---------------------------------------------------------------------------

const SIMPLE: &str = "let s = 1\nlet t = s + true\n";

fn simple(hint: bool) -> (SourceDb, Diagnostic) {
    let mut db = SourceDb::new();
    let f = db.add("src/main.ryo", SIMPLE).expect("f");
    let start = SIMPLE.find("true").expect("true") as u32;
    let mut d = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::at(start, 4)),
        "cannot add `bool` to `int`",
    );
    if hint {
        d = d.with_hint("convert one side");
    }
    (db, d)
}

/// Splits off the `-->` line (the second), which 0.1 wrote without a column.
fn without_location(s: &str) -> (String, String) {
    let mut lines: Vec<&str> = s.split_inclusive('\n').collect();
    let location = lines.remove(1).to_owned();
    (lines.concat(), location)
}

#[test]
fn the_0_1_look_plain() {
    // print_diagnostic_full(filename, source, span, message, "SRC0001", Some(hint))
    // without colour, the `-->` line aside.
    let expected = "\
error[SRC0001]: cannot add `bool` to `int`
     |
   2 | let t = s + true
     |             ^^^^
     |
     = hint: convert one side

";
    let (db, d) = simple(true);
    let (rest, location) = without_location(&plain(&db, &d));
    assert_eq!(rest, expected);
    assert!(
        location.starts_with("     --> src/main.ryo:2"),
        "0.1 wrote `     --> file:line`: {location:?}"
    );
}

#[test]
fn the_0_1_look_in_colour() {
    let expected = "\x1b[1;31merror[SRC0001]\x1b[0m\x1b[1m: cannot add `bool` to `int`\x1b[0m\n\
                    \x1b[1;36m     |\x1b[0m\n\
                    \x1b[1;36m   2 | \x1b[0mlet t = s + true\n\
                    \x1b[1;36m     | \x1b[0m\x1b[1;31m            ^^^^\x1b[0m\n\
                    \x1b[1;36m     |\x1b[0m\n     \
                    \x1b[2m= \x1b[1;33mhint\x1b[0m\x1b[2m: convert one side\x1b[0m\n\
                    \n";
    let (db, d) = simple(true);
    let (rest, location) = without_location(&colour(&db, &d));
    assert_eq!(visible(&rest), visible(expected));
    assert!(
        location.starts_with("    \x1b[1;36m --> \x1b[0msrc/main.ryo:2"),
        "{:?}",
        visible(&location)
    );
}

#[test]
fn the_0_1_look_without_a_hint_ends_after_the_carets() {
    let (db, d) = simple(false);
    let (rest, _) = without_location(&plain(&db, &d));
    assert_eq!(
        rest,
        "error[SRC0001]: cannot add `bool` to `int`\n     |\n   2 | let t = s + true\n     |             ^^^^\n\n"
    );
}

/// The departure from 0.1 that the renderer documents: `file:line:column`
/// (column from 1, in characters). Kept apart so that a ruling on "keeps the
/// 0.1 look" changes this test only.
#[test]
fn the_location_line_adds_the_column() {
    let (db, d) = simple(true);
    let (_, location) = without_location(&plain(&db, &d));
    assert_eq!(location, "     --> src/main.ryo:2:13\n");
}

#[test]
fn the_gutter_widens_past_four_digits_as_in_0_1() {
    let mut db = SourceDb::new();
    let f = db.add("big.ryo", "x\n".repeat(12_345)).expect("big");
    let d = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::at(24_688, 1)),
        "deep",
    );
    insta::assert_snapshot!(plain(&db, &d), @r"
error[SRC0001]: deep
      --> big.ryo:12345:1
      |
12345 | x
      | ^
");
}

// ---------------------------------------------------------------------------
// 2. Hand-written snapshots of the extended layout.
// ---------------------------------------------------------------------------

#[test]
fn snapshot_single_line_with_related_hint_and_fixes() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.single_line_with_everything()), @r#"
error[SRC0001]: cannot add `str` to `int`
     --> src/main.ryo:4:15
     |
   4 |   let x = n + "tax"
     |               ^^^^^
     |
     ::: src/main.ryo:3:10
     |
   3 | fn total(n: int) -> int {
     |          ------ `n` is an `int` here
     |
     = hint: convert with `str(n)`
     = fix: quote the sum
     = suggestion: remove the string
"#);
}

#[test]
fn snapshot_single_line_with_related_hint_and_fixes_in_colour() {
    let fx = Fixture::new();
    insta::assert_snapshot!(visible(&colour(&fx.db, &fx.single_line_with_everything())), @r#"
␛[1;31merror[SRC0001]␛[0m␛[1m: cannot add `str` to `int`␛[0m
    ␛[1;36m --> ␛[0msrc/main.ryo:4:15
␛[1;36m     |␛[0m
␛[1;36m   4 | ␛[0m  let x = n + "tax"
␛[1;36m     | ␛[0m␛[1;31m              ^^^^^␛[0m
␛[1;36m     |␛[0m
    ␛[1;36m ::: ␛[0msrc/main.ryo:3:10
␛[1;36m     |␛[0m
␛[1;36m   3 | ␛[0mfn total(n: int) -> int {
␛[1;36m     | ␛[0m␛[1;36m         ------␛[0m ␛[1;36m`n` is an `int` here␛[0m
␛[1;36m     |␛[0m
     ␛[2m= ␛[1;33mhint␛[0m␛[2m: convert with `str(n)`␛[0m
     ␛[2m= ␛[1;33mfix␛[0m␛[2m: quote the sum␛[0m
     ␛[2m= ␛[1;33msuggestion␛[0m␛[2m: remove the string␛[0m
"#);
}

#[test]
fn snapshot_a_range_over_two_lines() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.two_lines()), @r#"
error[SRC0002]: a range over two lines
     --> src/main.ryo:3:9
     |
   3 | fn total(n: int) -> int {
     |         ^^^^^^^^^^^^^^^^^
   4 |   let x = n + "tax"
     | ^^^^^^^
"#);
}

#[test]
fn snapshot_a_range_over_five_lines_skips_the_middle() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.five_lines()), @r"
error[SRC0001]: a body over five lines
     --> src/main.ryo:3:1
     |
   3 | fn total(n: int) -> int {
     | ^^^^^^^^^^^^^^^^^^^^^^^^^
 ...
   7 | }
     | ^
");
}

#[test]
fn snapshot_a_related_range_in_another_file_with_crlf() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.related_in_another_file()), @r#"
error[SRC0001]: `return` needs edition 2
     --> src/main.ryo:6:3
     |
   6 |   return x
     |   ^^^^^^
     |
     ::: ryo.toml:3:1
     |
   3 | edition = "1"
     | ------------- the edition is set here
"#);
}

#[test]
fn snapshot_columns_and_carets_count_characters_not_bytes() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.non_ascii()), @r"
error[SRC0002]: a name with an accent
     --> src/main.ryo:5:7
     |
   5 |   let é = x
     |       ^
     |
     ::: src/main.ryo:5:11
     |
   5 |   let é = x
     |           - read here
");
}

#[test]
fn snapshot_a_range_ending_with_its_line_terminator_stays_on_its_line() {
    let fx = Fixture::new();
    insta::assert_snapshot!(plain(&fx.db, &fx.whole_line_with_terminator()), @r"
error[SRC0001]: a whole line
     --> src/main.ryo:1:1
     |
   1 | package app
     | ^^^^^^^^^^^
");
}

#[test]
fn snapshot_a_related_range_sets_the_gutter_width() {
    let mut db = SourceDb::new();
    let f = db.add("big.ryo", "x\n".repeat(12_345)).expect("big");
    let d = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::at(0, 1)),
        "near and far",
    )
    .with_related(Span::new(f, TextRange::at(24_688, 1)), "far away");
    insta::assert_snapshot!(plain(&db, &d), @r"
error[SRC0001]: near and far
      --> big.ryo:1:1
      |
    1 | x
      | ^
      |
      ::: big.ryo:12345:1
      |
12345 | x
      | - far away
");
}

#[test]
fn snapshot_ranges_past_the_end_or_inside_a_character_are_clamped() {
    let mut db = SourceDb::new();
    let f = db.add("tiny.ryo", "aé").expect("tiny");
    let past = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::new(1, 10)),
        "past the end",
    );
    insta::assert_snapshot!(plain(&db, &past), @r"
error[SRC0001]: past the end
     --> tiny.ryo:1:2
     |
   1 | aé
     |  ^
");
    let beyond = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::new(5, 9)),
        "entirely past the end",
    );
    insta::assert_snapshot!(plain(&db, &beyond), @r"
error[SRC0001]: entirely past the end
     --> tiny.ryo:1:3
     |
   1 | aé
     |   ^
");
    // 'é' is bytes 1..3; offset 2 is inside it.
    let inside = Diagnostic::new(codes::SRC0001, Span::new(f, TextRange::new(2, 3)), "inside");
    insta::assert_snapshot!(plain(&db, &inside), @r"
error[SRC0001]: inside
     --> tiny.ryo:1:2
     |
   1 | aé
     |  ^
");
}

#[test]
fn snapshot_an_empty_range_gets_one_caret() {
    let mut db = SourceDb::new();
    let f = db.add("e.ryo", "let = 1\n").expect("e");
    let d = Diagnostic::new(codes::SRC0001, Span::empty(f, 4), "a name is missing here").with_fix(
        Fix::automatic("insert a name", vec![Edit::insert(f, 4, "x ")]),
    );
    insta::assert_snapshot!(plain(&db, &d), @r"
error[SRC0001]: a name is missing here
     --> e.ryo:1:5
     |
   1 | let = 1
     |     ^
     |
     = fix: insert a name
");
}

// ---------------------------------------------------------------------------
// 3. Invariants.
// ---------------------------------------------------------------------------

#[test]
fn colour_only_adds_sgr_sequences() {
    let fx = Fixture::new();
    for d in fx.all() {
        let c = colour(&fx.db, &d);
        assert_ne!(c, plain(&fx.db, &d), "colour adds something");
        assert_eq!(strip_sgr(&c), plain(&fx.db, &d));
    }
}

#[test]
fn every_diagnostic_ends_with_an_empty_line() {
    let fx = Fixture::new();
    for d in fx.all() {
        for text in [plain(&fx.db, &d), strip_sgr(&colour(&fx.db, &d))] {
            assert!(text.ends_with("\n\n"), "{text:?}");
            assert!(!text.ends_with("\n\n\n"), "{text:?}");
        }
    }
}

#[test]
fn the_header_is_severity_code_and_message() {
    let fx = Fixture::new();
    for d in fx.all() {
        let text = plain(&fx.db, &d);
        let header = text.lines().next().expect("a header");
        assert_eq!(header, format!("error[{}]: {}", d.code().id(), d.message()));
    }
}

#[test]
fn the_location_lines_name_each_range_s_file() {
    let fx = Fixture::new();
    let text = plain(&fx.db, &fx.related_in_another_file());
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[1].trim_start().starts_with("--> src/main.ryo:"));
    assert!(
        lines
            .iter()
            .any(|l| l.trim_start().starts_with("::: ryo.toml:")),
        "{text}"
    );
}

#[test]
fn rendering_all_is_rendering_each_in_order() {
    let fx = Fixture::new();
    let all = fx.all();
    for options in [TerminalOptions::plain(), TerminalOptions::colored()] {
        let mut together = String::new();
        render_terminal_all(&mut together, &fx.db, &all, options).expect("a String never fails");
        let each: String = all
            .iter()
            .map(|d| terminal_string(&fx.db, d, options))
            .collect();
        assert_eq!(together, each);
        let mut one = String::new();
        render_terminal(&mut one, &fx.db, &all[0], options).expect("a String never fails");
        assert_eq!(one, terminal_string(&fx.db, &all[0], options));
        // Equal inputs, equal bytes.
        assert_eq!(terminal_string(&fx.db, &all[0], options), one);
    }
}

/// §2.1(3) makes control characters compile errors, so the renderer has to
/// print lines that contain them; none may reach the terminal raw, and
/// neither may bidirectional controls ("Trojan Source"), in source lines,
/// messages, hints, related messages, fix titles or file names.
#[test]
fn nothing_from_the_input_reaches_the_terminal_raw() {
    let hostile = "a\x1b[2J\x1b]0;title\x07b\0c\td\x7fe\u{202E}f\u{2066}g\u{85}h\rI";
    let mut db = SourceDb::new();
    let f = db
        .add(
            format!("src/{hostile}.ryo"),
            format!("let s = \"{hostile}\"\nnext\n"),
        )
        .expect("f");
    let d = Diagnostic::new(
        codes::SRC0001,
        Span::new(f, TextRange::new(4, 20)),
        format!("msg {hostile}"),
    )
    .with_related(
        Span::new(f, TextRange::new(9, 12)),
        format!("rel {hostile}"),
    )
    .with_hint(format!("hint {hostile}"))
    .with_fix(Fix::manual(format!("fix {hostile}"), vec![]));
    let forbidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}')
    };
    let p = plain(&db, &d);
    assert!(!p.contains(forbidden), "{p:?}");
    let c = colour(&db, &d);
    let without_sgr = strip_sgr(&c);
    assert!(!without_sgr.contains(forbidden), "{without_sgr:?}");
    assert_eq!(without_sgr, p);
    assert!(p.ends_with("\n\n"));
}

#[test]
fn a_range_in_a_file_the_database_does_not_hold_is_shown_without_source() {
    let mut other = SourceDb::new();
    for i in 0..3 {
        other.add(format!("o{i}.ryo"), "x").expect("added");
    }
    let foreign = other.find("o2.ryo").expect("there");
    let fx = Fixture::new();
    let d = Diagnostic::new(
        codes::SRC0001,
        Span::new(foreign, TextRange::new(0, 1)),
        "lost",
    )
    .with_related(Span::new(foreign, TextRange::new(5, 6)), "also lost")
    .with_hint("still shown");
    for text in [plain(&fx.db, &d), strip_sgr(&colour(&fx.db, &d))] {
        assert!(text.starts_with("error[SRC0001]: lost\n"), "{text}");
        assert!(
            text.lines().nth(1).is_some_and(|l| l.contains("-->")),
            "{text}"
        );
        assert!(text.contains("= hint: still shown"), "{text}");
        assert!(
            !text
                .lines()
                .any(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit())),
            "no numbered source line: {text}"
        );
        assert!(text.ends_with("\n\n"));
    }
}

#[test]
fn no_span_makes_the_renderer_panic() {
    let texts = [
        "",
        "a",
        "\n",
        "a\r\nb",
        "a\rb",
        "é😀\n\t€",
        "x\n\n\ny",
        "😀",
    ];
    let mut db = SourceDb::new();
    let files: Vec<FileId> = texts
        .iter()
        .enumerate()
        .map(|(i, t)| db.add(format!("f{i}.ryo"), *t).expect("added"))
        .collect();
    let mut other = SourceDb::new();
    for i in 0..20 {
        other.add(format!("o{i}"), "").expect("added");
    }
    let foreign = other.find("o19").expect("there");
    for (&file, text) in files.iter().zip(texts).chain([(&foreign, "")]) {
        let max = text.len() as u32 + 3;
        for start in 0..=max {
            for end in start..=max {
                let span = Span::new(file, TextRange::new(start, end));
                let related = Span::new(
                    files[(start as usize) % files.len()],
                    TextRange::new(end, end + 1),
                );
                let d = Diagnostic::new(codes::SRC0002, span, "m").with_related(related, "r");
                let p = plain(&db, &d);
                assert!(p.ends_with("\n\n"));
                assert_eq!(strip_sgr(&colour(&db, &d)), p);
            }
        }
    }
}
