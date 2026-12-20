//! Integration tests of `spec-rules` (task T-G-03, plan ch. 6.1; integrator
//! decisions for level 3). They run the binary, never its code, against the
//! fixture specification `tests/fixtures/spec-rules/mini-spec.md`, whose
//! expected outputs were derived by hand from the brief:
//!
//! - `expected-rules.json`: the registry, compared byte for byte;
//! - `expected-rules-text.json`: the `--text` sidecar, compared structurally
//!   (ids in order, `heading` and `excerpt` per id), because the brief fixes
//!   its content but not its key order or top-level shape.
//!
//! # Contract the tests rely on
//!
//! - The command is `spec-rules <spec.md> [--check] [--grammar <out>] [--text <out>]`.
//! - The registry path `spec/rules.json` is resolved against the **current
//!   directory**, like the specification path. Every test runs the binary in
//!   a fresh temporary directory holding an empty `spec/`, so no test can
//!   touch the repository's own `spec/rules.json`. Run from the repository
//!   root, as documented, the command behaves the same.
//! - A run without `--check` writes `spec/rules.json`; `--grammar` and
//!   `--text` write their files in addition. `--check` writes nothing.
//! - A failed run writes no registry.
//! - Inside a chapter of §1 to §29, a heading other than a `#` heading,
//!   `## N.` (N from 1 to 29) or `### N.M` of the open chapter fails the run
//!   with a message that names the heading's line as `line <n>:`.
//! - In §1 to §29 outside code, each of these also fails the run and names
//!   its line as `line <n>:`: a line that starts with a list number (digits,
//!   then `.` or `)`, then white space or the end of the line) and is not a
//!   column-0 `N. ` item; a line written like a lettered sub-item (`-`, `*`
//!   or `+`, then `(x)`) that is not an indented `- (x) ` directly under an
//!   item; an indented heading; a line of only `=` or `-` directly under a
//!   line of text; a code fence whose language is `ebnf` in another case.
//! - In §1 to §29 outside code, a code fence after `>` or bullet markers or
//!   after a numbered item's number on the same line, and a table delimiter
//!   row (`--- | ---`) on a line that does not start with `|` (no leading
//!   pipe, or after `>` or bullet markers), each fail the run and name their
//!   line as `line <n>:`.
//! - Once §1 has begun, text under a `#` heading that a chapter `## N.` of
//!   §1 to §29 follows fails the run, and the message names the text's first
//!   line.
//! - Once §1 has begun, a `#` heading ends §1 to §29 only if it is a Part
//!   heading `# Part …` whose next chapter heading is `## N.` with N from 30
//!   (the fixture's `# Part VI.`), or the heading `# Annexes`, after which no
//!   `#` heading or numbered chapter heading may come. Any other `#` heading
//!   that no chapter `## N.` of §1 to §29 follows (a stray heading in the
//!   last section of §29, for example) fails the run, and the message names
//!   the `#` heading's line. After the end, a chapter heading of §1 to §29
//!   fails the run and the message names it.
//! - `--check` together with `--grammar` or `--text` is a usage error: exit
//!   status 2, no file written, and `--help` says so.
//! - The `--grammar` file is the `ebnf` blocks, verbatim, after a header that
//!   names the specification's SHA-256. Its header and separators are free,
//!   but no line outside the blocks may look like a production (`name = ...`
//!   at column 0), so write the header as an EBNF comment `(* ... *)`.
//!
//! # How the goldens were derived (decisions the brief leaves open)
//!
//! Scope is §1 to §29: headings `## N. Title` (section `N`) and
//! `### N.M Title` (section `N.M`) with N from 1 to 29. Front matter, `# Part`
//! headings, sections from 30 on and annexes yield nothing.
//!
//! A rule's **text** is the source lines that belong to it, joined, with every
//! run of white space collapsed to one space and the ends trimmed. Nothing
//! else is removed: list markers (`1. `, `- (a) `), table pipes, code fences
//! and Markdown emphasis stay in the text. The lines of each kind:
//!
//! - `item`: a line `N. ...` at column 0 and the lines indented under it
//!   (continuation paragraphs, unlettered bullets, fenced code), up to the
//!   next item, heading, or column-0 line after a blank line. It excludes the
//!   lines of its lettered sub-items and of tables nested in it, which are
//!   rules of their own, so that one changed word changes one hash.
//!   `N` in the id is the item's position among the numbered items of its
//!   section, so a list that restarts at `1.` continues the count (§2.7 and
//!   §2.10 of the specification do this).
//! - lettered sub-item (`kind` `item`, id `R-<s>-<n><letter>`): an indented
//!   line `- (a) ...` under item `n`.
//! - `row`: one line of a table other than its header and separator lines.
//!   Tables are counted in order of appearance in the section, nested ones
//!   included (the plan's own example `R-17.8-T2-3` is a nested table).
//! - `production`: in an `ebnf` block of §2 or §3, a line `name = ...` and its
//!   continuation lines, up to the next such line, a blank line, or the end
//!   of the block.
//! - `paragraph`: a top-level paragraph whose first word is not `*Note`,
//!   `*Example`, `*Rationale` or `*Recommendation`; `P` counts normative
//!   paragraphs only. A `---` rule, a heading, a table, a code block and an
//!   informative paragraph are not paragraphs.
//! - Each top-level bullet item is one `paragraph`, with its `- ` marker kept
//!   in its text; each block quote is one `paragraph`, with its `> ` markers
//!   kept. A lazy (unindented) continuation line belongs to the paragraph,
//!   bullet, quote or item it continues. This is the reading of format 1 for
//!   these constructs, settled by the integrator (SF candidate 2 of T-G-03);
//!   §1.3 of the fixture exercises each of them.
//!
//! Rules are ordered by section, numerically, then by the position of the
//! rule's first line. `heading` is the section's heading line without its `#`
//! marks (`2.10 Tags`, `29. Tools`). `excerpt` is the normalised text cut
//! after 160 Unicode scalar values, with nothing appended. Hashes are the
//! lower-case hex SHA-256 of the UTF-8 text.
//!
//! §1.3 of the fixture holds: a two-line top-level paragraph (`R-1.3-P1`); a
//! bullet list whose first bullet continues on an indented line
//! (`R-1.3-P2`), whose second continues on a lazy line (`R-1.3-P3`), and
//! whose third is one line (`R-1.3-P4`); a block quote of two `>` lines and a
//! lazy line (`R-1.3-P5`); an item continued by a lazy line (`R-1.3-1`); and
//! an item with an indented paragraph after a blank line, continued by a lazy
//! line (`R-1.3-2`).
//!
//! # Running
//!
//! `cargo test -p xtask --test spec_rules`. The test on the real
//! specification is ignored by default:
//! `RYO_SPEC="$PWD/.local/ryo-language-specification.md" cargo test -p xtask --test spec_rules -- --ignored --nocapture`,
//! from the repository root. Give an absolute path: Cargo runs integration
//! tests in the package directory (`xtask/`), so a relative path would be
//! resolved against `xtask/`.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::{
    Registry, Rule, check_registry, first_difference, fixture, fixture_text, parse_registry,
    parse_sidecar_golden, section_key, sha256_hex,
};

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_spec-rules");

/// The `ebnf` blocks of §2 and §3 of the fixture, in document order, exactly
/// as written. `--grammar` must reproduce each one verbatim.
const GRAMMAR_BLOCKS: &[&str] = &[
    r#"KEY     = capital { capital | numeral } ;
key     = small { small | numeral | "_" } ;
small   = "a" … "z" ;
capital = "A" … "Z" ;
numeral = "0" … "9" ;"#,
    r#"TAG = small { small | numeral | "-" } ;"#,
    r#"file     = { line } ;
line     = [ entry ] line_end ;
line_end = NEWLINE | ";" ;
entry    = key "=" value
         | "[" KEY "]" ;"#,
    r#"value      = TEXT | list_value ;
list_value = "[" [ value { "," value } ] "]" ;"#,
];

/// Lines of the fixture that must never reach the `--grammar` output: an
/// `ebnf` block of §1, an `ebnf` block of an annex, and code blocks of other
/// languages.
const NOT_GRAMMAR: &[&str] = &[
    r#"notation_demo = "<" { "-" } ">" ;"#,
    r#"key = "annex" small ;"#,
    "looks_like = a production ;",
    r#"let colour = "blue""#,
    "<dt>KEY</dt><dd>VALUE</dd>",
];

// ── Harness ────────────────────────────────────────────────────────────────

/// A fresh working directory with an empty `spec/`, in which the binary runs.
struct WorkDir {
    tmp: tempfile::TempDir,
}

impl WorkDir {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("create a temporary directory");
        fs::create_dir(tmp.path().join("spec")).expect("create spec/");
        WorkDir { tmp }
    }

    fn path(&self) -> &Path {
        self.tmp.path()
    }

    fn registry_path(&self) -> PathBuf {
        self.path().join("spec").join("rules.json")
    }

    /// Runs `spec-rules` with `args`, in this directory.
    fn run<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(BIN)
            .args(args)
            .current_dir(self.path())
            .output()
            .expect("run spec-rules")
    }

    /// Writes a specification file into this directory and returns its path.
    fn write_spec(&self, contents: &str) -> PathBuf {
        let path = self.path().join("spec-under-test.md");
        fs::write(&path, contents).expect("write the specification copy");
        path
    }

    /// The bytes of `spec/rules.json`, which the run must have written here.
    fn registry_bytes(&self) -> Vec<u8> {
        let path = self.registry_path();
        fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "cannot read {} ({e}). spec-rules must write `spec/rules.json` relative to the \
                 current directory",
                path.display()
            )
        })
    }

    fn registry(&self) -> Registry {
        parse_registry(&self.registry_bytes(), "spec/rules.json")
    }
}

/// Runs the command on `spec` in a fresh directory and returns the directory.
fn generate(spec: &Path, extra: &[&OsStr]) -> WorkDir {
    let dir = WorkDir::new();
    let mut args: Vec<&OsStr> = vec![spec.as_os_str()];
    args.extend_from_slice(extra);
    let out = dir.run(&args);
    assert_success(&out, &format!("spec-rules {}", spec.display()));
    dir
}

fn assert_success(out: &Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} failed with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_failure(out: &Output, what: &str) {
    assert!(
        !out.status.success(),
        "{what} should have failed but exited with {}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_same_text(actual: &[u8], expected: &[u8], what: &str) {
    if actual != expected {
        let (a, e) = (
            String::from_utf8_lossy(actual),
            String::from_utf8_lossy(expected),
        );
        panic!(
            "{what} differs from the golden; {}",
            first_difference(&a, &e)
        );
    }
}

/// The fixture with `needle`, which must occur exactly once, replaced.
fn mutated_fixture(needle: &str, replacement: &str) -> String {
    let spec = fixture_text("mini-spec.md");
    let count = spec.matches(needle).count();
    assert_eq!(
        count, 1,
        "`{needle}` must occur exactly once in mini-spec.md, found {count}"
    );
    spec.replacen(needle, replacement, 1)
}

/// A line that defines a production: a name at column 0 followed by `=`.
fn defines_production(line: &str) -> bool {
    let name_len = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(line.len());
    name_len > 0
        && common::production_name(&line[..name_len])
        && line[name_len..].trim_start().starts_with('=')
        && !line[name_len..].trim_start().starts_with("==")
}

// ── The registry ───────────────────────────────────────────────────────────

/// Golden output: the registry of the fixture is exactly
/// `expected-rules.json` (every identifier kind, scope §1–§29, ordering,
/// `text_sha256` of the normalised text, format 1, pretty-printed with a
/// trailing newline).
#[test]
fn registry_of_the_fixture_matches_the_golden() {
    let dir = generate(&fixture("mini-spec.md"), &[]);
    let expected = fs::read(fixture("expected-rules.json")).expect("read expected-rules.json");
    assert_same_text(&dir.registry_bytes(), &expected, "spec/rules.json");
}

/// "Running the command twice gives identical output" (T-G-03, Done when):
/// two runs in different directories give byte-identical registry, sidecar
/// and grammar files.
#[test]
fn two_runs_give_byte_identical_output() {
    let outputs = |dir: &WorkDir| {
        let text = dir.path().join("rules-text.json");
        let grammar = dir.path().join("grammar.ebnf");
        let out = dir.run([
            fixture("mini-spec.md").as_os_str(),
            OsStr::new("--text"),
            text.as_os_str(),
            OsStr::new("--grammar"),
            grammar.as_os_str(),
        ]);
        assert_success(&out, "spec-rules --text --grammar");
        (
            dir.registry_bytes(),
            fs::read(&text).expect("read the sidecar"),
            fs::read(&grammar).expect("read the grammar"),
        )
    };
    let (first, second) = (WorkDir::new(), WorkDir::new());
    let (a, b) = (outputs(&first), outputs(&second));
    assert!(a.0 == b.0, "spec/rules.json differs between two runs");
    assert!(a.1 == b.1, "the --text sidecar differs between two runs");
    assert!(a.2 == b.2, "the --grammar output differs between two runs");
}

/// `--text` and `--grammar` add files; they do not change the registry.
#[test]
fn registry_is_the_same_with_and_without_options() {
    let plain = generate(&fixture("mini-spec.md"), &[]);
    let with = WorkDir::new();
    let text = with.path().join("rules-text.json");
    let grammar = with.path().join("grammar.ebnf");
    let out = with.run([
        fixture("mini-spec.md").as_os_str(),
        OsStr::new("--grammar"),
        grammar.as_os_str(),
        OsStr::new("--text"),
        text.as_os_str(),
    ]);
    assert_success(&out, "spec-rules --grammar --text");
    assert!(
        plain.registry_bytes() == with.registry_bytes(),
        "spec/rules.json depends on --text or --grammar"
    );
}

/// Identifiers are unique and well formed (`R-<s>-<n>`, `R-<s>-<n><letter>`,
/// `R-<s>-T<t>-<r>`, `R-<s>-P<p>`, `G-<name>`), each `kind` is one of the four
/// and agrees with its id, and each id carries its own `section`.
#[test]
fn ids_are_unique_and_well_formed() {
    let registry = generate(&fixture("mini-spec.md"), &[]).registry();
    let problems = check_registry(&registry);
    assert!(
        problems.is_empty(),
        "registry problems:\n{}",
        problems.join("\n")
    );
}

/// Rules are sorted by section number, numerically (2.10 after 2.9, 29 after
/// 3.3), then by order of appearance; the fixture is built so that a textual
/// sort would give a different order.
#[test]
fn rules_are_ordered_numerically_by_section() {
    let registry = generate(&fixture("mini-spec.md"), &[]).registry();
    let problems = check_registry(&registry);
    assert!(
        problems.is_empty(),
        "registry problems:\n{}",
        problems.join("\n")
    );

    let sections: Vec<&str> = registry.rules.iter().map(|r| r.section.as_str()).collect();
    let last = |s: &str| {
        sections
            .iter()
            .rposition(|x| *x == s)
            .expect("section present")
    };
    let first = |s: &str| {
        sections
            .iter()
            .position(|x| *x == s)
            .expect("section present")
    };
    assert!(last("2.9") < first("2.10"), "2.10 must come after 2.9");
    assert!(last("3.3") < first("29"), "29 must come after 3.3");
    assert!(
        last("2") < first("2.1"),
        "a chapter's own rules come before its subsections"
    );

    let mut textual = sections.clone();
    textual.sort_unstable();
    assert_ne!(
        textual, sections,
        "the fixture no longer tells numeric from textual order"
    );

    // Within a section, rules keep their order of appearance.
    let golden = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    );
    let ids: Vec<&str> = registry.rules.iter().map(|r| r.id.as_str()).collect();
    let expected: Vec<&str> = golden.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, expected, "rules are not in the expected order");
}

// ── One word, one hash ─────────────────────────────────────────────────────

struct Mutation {
    what: &'static str,
    needle: &'static str,
    replacement: &'static str,
    /// The one rule whose `text_sha256` must change, or `None` when the edit
    /// is to informative or out-of-scope text and no rule may change.
    changed: Option<&'static str>,
}

const MUTATIONS: &[Mutation] = &[
    Mutation {
        what: "a numbered item",
        needle: "1. A Mini file is UTF-8 text.",
        replacement: "1. A Mini file is UTF-16 text.",
        changed: Some("R-2.1-1"),
    },
    Mutation {
        what: "the indented continuation paragraph of an item",
        needle: "`id owner version`",
        replacement: "`id owner revision`",
        changed: Some("R-2.1-2"),
    },
    Mutation {
        what: "a lettered sub-item (its parent keeps its hash)",
        needle: "it opens a list.",
        replacement: "it opens a tuple.",
        changed: Some("R-2.3-1b"),
    },
    Mutation {
        what: "the parent of lettered sub-items (they keep theirs)",
        needle: "1. **What a `[` opens.**",
        replacement: "1. **What a `[` starts.**",
        changed: Some("R-2.3-1"),
    },
    Mutation {
        what: "a row of a table nested in an item (the item keeps its hash)",
        needle: "| `label` | `string` |",
        replacement: "| `label` | `text` |",
        changed: Some("R-2.2-T2-2"),
    },
    Mutation {
        what: "the text of an item after its nested table (the rows keep theirs)",
        needle: "A missing value is stored as `none`.",
        replacement: "A missing value is stored as `null`.",
        changed: Some("R-2.2-1"),
    },
    Mutation {
        what: "a row of a section's first table",
        needle: "| Key | Before the equals sign |",
        replacement: "| Key | Preceding the equals sign |",
        changed: Some("R-2.2-T1-1"),
    },
    Mutation {
        what: "a row of a chapter-level table",
        needle: "| `mini fmt` | Rewrites a file",
        replacement: "| `mini fmt` | Reformats a file",
        changed: Some("R-29-T1-2"),
    },
    Mutation {
        what: "a production",
        needle: "KEY     = capital { capital | numeral } ;",
        replacement: "KEY     = capital { small | numeral } ;",
        changed: Some("G-KEY"),
    },
    Mutation {
        what: "the continuation line of a production",
        needle: r#""[" KEY "]""#,
        replacement: r#""[" TEXT "]""#,
        changed: Some("G-entry"),
    },
    Mutation {
        what: "a paragraph written over two lines",
        needle: "wins over any earlier setting",
        replacement: "prevails over any earlier setting",
        changed: Some("R-1.1-P2"),
    },
    Mutation {
        what: "a paragraph directly under a chapter heading",
        needle: "before it is parsed",
        replacement: "before it is checked",
        changed: Some("R-2-P1"),
    },
    Mutation {
        what: "a paragraph between two numbered lists",
        needle: "**Long values.**",
        replacement: "**Wrapped values.**",
        changed: Some("R-2.5-P1"),
    },
    Mutation {
        what: "an item of a list that restarts at 1",
        needle: "1. Remove the line break",
        replacement: "1. Delete the line break",
        changed: Some("R-2.5-3"),
    },
    Mutation {
        what: "a code block nested in an item",
        needle: "<dd>VALUE</dd>",
        replacement: "<dd>CONTENT</dd>",
        changed: Some("R-2.6-1"),
    },
    Mutation {
        what: "a word after the 160th character of a rule",
        needle: "wherever it is written",
        replacement: "wherever it is found",
        changed: Some("R-2.7-1"),
    },
    Mutation {
        what: "the second (unindented) line of a top-level paragraph",
        needle: "these habits:",
        replacement: "these customs:",
        changed: Some("R-1.3-P1"),
    },
    Mutation {
        what: "the first line of a bullet item",
        needle: "- Group related settings",
        replacement: "- Gather related settings",
        changed: Some("R-1.3-P2"),
    },
    Mutation {
        what: "the indented continuation line of a bullet item",
        needle: "between the groups.",
        replacement: "between the blocks.",
        changed: Some("R-1.3-P2"),
    },
    Mutation {
        what: "the lazy continuation line of a bullet item",
        needle: "it heads a section.",
        replacement: "it heads a table.",
        changed: Some("R-1.3-P3"),
    },
    Mutation {
        what: "a one-line bullet item after a lazy line",
        needle: "- Keep comments short.",
        replacement: "- Keep comments terse.",
        changed: Some("R-1.3-P4"),
    },
    Mutation {
        what: "the first line of a block quote",
        needle: "> Habits are advice",
        replacement: "> Habits are guidance",
        changed: Some("R-1.3-P5"),
    },
    Mutation {
        what: "the second `>` line of a block quote",
        needle: "accepts a file that ignores them",
        replacement: "accepts a file that skips them",
        changed: Some("R-1.3-P5"),
    },
    Mutation {
        what: "the lazy continuation line of a block quote",
        needle: "warns about none of them",
        replacement: "complains about none of them",
        changed: Some("R-1.3-P5"),
    },
    Mutation {
        what: "the lazy continuation line of a numbered item",
        needle: "a file means.",
        replacement: "a file says.",
        changed: Some("R-1.3-1"),
    },
    Mutation {
        what: "a paragraph indented under an item after a blank line",
        needle: "Such a report gives the line",
        replacement: "Such a report shows the line",
        changed: Some("R-1.3-2"),
    },
    Mutation {
        what: "the lazy continuation line of a paragraph indented under an item",
        needle: "where the habit is broken.",
        replacement: "where the habit is ignored.",
        changed: Some("R-1.3-2"),
    },
    Mutation {
        what: "a table's header row (no rule)",
        needle: "| Mode | Where |",
        replacement: "| Mode | Place |",
        changed: None,
    },
    Mutation {
        what: "a section heading (no rule)",
        needle: "### 2.3 Brackets",
        replacement: "### 2.3 Braces",
        changed: None,
    },
    Mutation {
        what: "a Note paragraph",
        needle: "Nothing in Mini is meant to be used.",
        replacement: "Nothing in Mini is meant to be run.",
        changed: None,
    },
    Mutation {
        what: "a Rationale paragraph",
        needle: "keeps the scope short",
        replacement: "keeps the scope small",
        changed: None,
    },
    Mutation {
        what: "a `ryo` code block",
        needle: r#"let colour = "blue""#,
        replacement: r#"let colour = "green""#,
        changed: None,
    },
    Mutation {
        what: "a `text` code block whose lines look like rules",
        needle: "looks_like = a production ;",
        replacement: "looks_like = a rule ;",
        changed: None,
    },
    Mutation {
        what: "an `ebnf` block of §1",
        needle: r#"notation_demo = "<" { "-" } ">" ;"#,
        replacement: r#"notation_demo = "<" { "=" } ">" ;"#,
        changed: None,
    },
    Mutation {
        what: "an item of §30",
        needle: "An item after §29 gets",
        replacement: "An entry after §29 gets",
        changed: None,
    },
    Mutation {
        what: "an item of an annex",
        needle: "An item in an annex gets",
        replacement: "An entry in an annex gets",
        changed: None,
    },
    Mutation {
        what: "an `ebnf` block of an annex",
        needle: r#"key = "annex" small ;"#,
        replacement: r#"key = "annex" capital ;"#,
        changed: None,
    },
    Mutation {
        what: "the front matter",
        needle: "A paragraph in the front matter is not a rule.",
        replacement: "A paragraph in the front matter is not a requirement.",
        changed: None,
    },
];

/// "Changing one word of a rule changes exactly one hash" (T-G-03, Done
/// when): for each edit of one word in a copy of the fixture, the ids,
/// sections, kinds and order are unchanged and exactly the named rule's
/// `text_sha256` changes; an edit to informative or out-of-scope text changes
/// none. `spec_sha256` always changes.
#[test]
fn one_word_changes_exactly_one_hash() {
    let base = generate(&fixture("mini-spec.md"), &[]).registry();
    let mut failures = Vec::new();
    for m in MUTATIONS {
        let dir = WorkDir::new();
        let spec = dir.write_spec(&mutated_fixture(m.needle, m.replacement));
        let out = dir.run([spec.as_os_str()]);
        assert_success(
            &out,
            &format!("spec-rules on the fixture with {} changed", m.what),
        );
        let changed = dir.registry();

        let shape = |r: &Registry| -> Vec<(String, String, String)> {
            r.rules
                .iter()
                .map(|x| (x.id.clone(), x.section.clone(), x.kind.clone()))
                .collect()
        };
        if shape(&changed) != shape(&base) {
            failures.push(format!(
                "{}: the ids, sections, kinds or order changed",
                m.what
            ));
            continue;
        }
        let differing: Vec<&str> = base
            .rules
            .iter()
            .zip(&changed.rules)
            .filter(|(a, b)| a.text_sha256 != b.text_sha256)
            .map(|(a, _)| a.id.as_str())
            .collect();
        let expected: Vec<&str> = m.changed.into_iter().collect();
        if differing != expected {
            failures.push(format!(
                "{}: changed hashes {differing:?}, expected {expected:?}",
                m.what
            ));
        }
        if changed.spec_sha256 == base.spec_sha256 {
            failures.push(format!("{}: spec_sha256 did not change", m.what));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// ── --check ────────────────────────────────────────────────────────────────

/// `--check` exits 0 when `spec/rules.json` is what the command would write:
/// both the hand-derived golden put in place and the command's own output.
/// It does not rewrite the file.
#[test]
fn check_passes_when_the_registry_matches() {
    let spec = fixture("mini-spec.md");
    let golden = fs::read(fixture("expected-rules.json")).expect("read expected-rules.json");

    let dir = WorkDir::new();
    fs::write(dir.registry_path(), &golden).expect("place the golden");
    let out = dir.run([spec.as_os_str(), OsStr::new("--check")]);
    assert_success(&out, "spec-rules --check on the golden");
    assert!(
        dir.registry_bytes() == golden,
        "--check changed spec/rules.json"
    );

    let dir = generate(&spec, &[]);
    let out = dir.run([spec.as_os_str(), OsStr::new("--check")]);
    assert_success(&out, "spec-rules --check after spec-rules");
}

/// `--check` exits non-zero when `spec/rules.json` differs in any byte or is
/// missing, and leaves the file as it was (it never repairs it).
#[test]
fn check_fails_when_the_registry_differs() {
    let spec = fixture("mini-spec.md");
    let golden = fixture_text("expected-rules.json");
    let first_hash = parse_registry(golden.as_bytes(), "golden").rules[0]
        .text_sha256
        .clone();
    let flipped_hash = {
        let mut h = first_hash.clone().into_bytes();
        h[0] = if h[0] == b'0' { b'1' } else { b'0' };
        String::from_utf8(h).expect("hex")
    };
    let other_spec_registry = {
        let dir = WorkDir::new();
        let copy = dir.write_spec(&mutated_fixture("A tab counts", "A tab stands"));
        assert_success(&dir.run([copy.as_os_str()]), "spec-rules on a changed copy");
        String::from_utf8(dir.registry_bytes()).expect("UTF-8 registry")
    };
    let stale: [(&str, String); 4] = [
        (
            "one hash digit changed",
            golden.replacen(&first_hash, &flipped_hash, 1),
        ),
        (
            "the final newline missing",
            golden.trim_end_matches('\n').to_string(),
        ),
        (
            "an extra space in the indentation",
            golden.replacen("\n  \"rules\"", "\n   \"rules\"", 1),
        ),
        ("generated from another specification", other_spec_registry),
    ];
    for (what, contents) in &stale {
        assert_ne!(contents, &golden, "{what}: the stale registry must differ");
        let dir = WorkDir::new();
        fs::write(dir.registry_path(), contents).expect("place the stale registry");
        let out = dir.run([spec.as_os_str(), OsStr::new("--check")]);
        assert_failure(&out, &format!("spec-rules --check with {what}"));
        assert!(
            dir.registry_bytes() == contents.as_bytes(),
            "--check with {what} rewrote spec/rules.json"
        );
    }

    let dir = WorkDir::new();
    let out = dir.run([spec.as_os_str(), OsStr::new("--check")]);
    assert_failure(&out, "spec-rules --check with no spec/rules.json");
    assert!(
        !dir.registry_path().exists(),
        "--check created spec/rules.json"
    );
}

// ── Duplicate productions ──────────────────────────────────────────────────

/// "Production names are unique; a duplicate definition is a hard error":
/// the run fails, its message names the production, and no registry is
/// written. Covered for a duplicate in another block of another section
/// (§2.10 against §3.3) and in the same block.
#[test]
fn duplicate_production_is_a_hard_error() {
    let cases = [
        (
            "list_value",
            "TAG = small { small | numeral | \"-\" } ;\n",
            "TAG = small { small | numeral | \"-\" } ;\nlist_value = \"(\" \")\" ;\n",
        ),
        (
            "line_end",
            "line_end = NEWLINE | \";\" ;\n",
            "line_end = NEWLINE | \";\" ;\nline_end = NEWLINE ;\n",
        ),
    ];
    for (name, needle, replacement) in cases {
        let dir = WorkDir::new();
        let spec = dir.write_spec(&mutated_fixture(needle, replacement));
        let out = dir.run([spec.as_os_str()]);
        assert_failure(&out, &format!("spec-rules with `{name}` defined twice"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(name),
            "the error for a duplicate `{name}` must name it; stderr was:\n{stderr}"
        );
        assert!(
            !dir.registry_path().exists(),
            "a failed run with a duplicate `{name}` wrote spec/rules.json"
        );
    }
}

// ── Headings that leave the layout ─────────────────────────────────────────

/// Inside a chapter of §1 to §29, the only headings that may follow are a `#`
/// heading, a chapter heading `## N.` with N from 1 to 29, and a section
/// heading `### N.M` of the open chapter. Any other `##` or `###` heading
/// would leave the text after it, up to the next section heading, without an
/// identifier. So the run fails, names the heading's own line, and writes no
/// registry. Each case puts at least one rule between the bad heading and the
/// next section heading.
#[test]
fn unknown_heading_inside_a_chapter_is_a_hard_error() {
    let tag_item = "1. A tag name is written in lower case.";
    let cases = [
        (
            "a `###` heading below a section, at the end of a chapter",
            tag_item,
            "### 2.10.1 Extra",
            format!("### 2.10.1 Extra\n\n{tag_item}"),
        ),
        (
            "a `##` heading that is not a chapter, at the end of a chapter",
            tag_item,
            "## Interlude",
            format!("## Interlude\n\n{tag_item}"),
        ),
        (
            "a `###` heading that is not a section, in the middle of a chapter",
            "### 2.3 Brackets",
            "### Aside",
            "### Aside\n\nA stray paragraph.\n\n### 2.3 Brackets".to_string(),
        ),
        (
            "a chapter after §29 with no `#` heading before it",
            "2. Every test cites the requirement it checks.",
            "## 30. Early",
            "2. Every test cites the requirement it checks.\n\n## 30. Early\n\n1. An early item."
                .to_string(),
        ),
    ];
    for (what, needle, heading, replacement) in &cases {
        let mutated = mutated_fixture(needle, replacement);
        let line = mutated
            .lines()
            .position(|l| l == *heading)
            .map(|i| i + 1)
            .expect("the inserted heading is in the mutated fixture");
        let dir = WorkDir::new();
        let spec = dir.write_spec(&mutated);
        let out = dir.run([spec.as_os_str()]);
        assert_failure(&out, &format!("spec-rules with {what}"));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!("line {line}:")),
            "the error for {what} must name line {line}, where `{heading}` is; stderr was:\n{stderr}"
        );
        assert!(
            !dir.registry_path().exists(),
            "a failed run with {what} wrote spec/rules.json"
        );
    }
}

/// Runs the command on the fixture with `needle` (which must occur once)
/// replaced by `replacement`, and asserts that the run fails, that its error
/// names the line holding `planted` (the first such line at or after the
/// start of the replacement, counted in the mutated text), and that it writes
/// no registry.
fn assert_refused(what: &str, needle: &str, replacement: &str, planted: &str) {
    let base = fixture_text("mini-spec.md");
    let start = base.find(needle).expect("the needle is in mini-spec.md");
    let first = base[..start].matches('\n').count();
    let mutated = mutated_fixture(needle, replacement);
    let line = mutated
        .lines()
        .enumerate()
        .skip(first)
        .find(|(_, l)| *l == planted)
        .map(|(i, _)| i + 1)
        .unwrap_or_else(|| panic!("{what}: `{planted}` is not in the mutated fixture"));
    let dir = WorkDir::new();
    let spec = dir.write_spec(&mutated);
    let out = dir.run([spec.as_os_str()]);
    assert_failure(&out, &format!("spec-rules with {what}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("line {line}:")),
        "the error for {what} must name line {line}, `{planted}`; stderr was:\n{stderr}"
    );
    assert!(
        !dir.registry_path().exists(),
        "a failed run with {what} wrote spec/rules.json"
    );
}

/// The fixture's lines that the item-like cases below attach to.
const ITEM: &str = "1. A Mini file is UTF-8 text.";
const LAST_ITEM: &str = "3. A tab counts as one space.";
const SUB_ITEM: &str = "   - (b) After an equals sign, it opens a list.";
const LAST_SUB_ITEM: &str = "   - (c) Inside a quoted value, it is plain text.";
const PARAGRAPH: &str = "A bracket is classified from the token before it.";
const BEFORE_TABLE: &str = "The reader switches between two modes.";

/// Lines written like an item that are not read as one, each planted after a
/// line of the fixture: (what, the fixture line, the planted lines, the line
/// the error must name). A numbered item is a line `N. ` at column 0, and a
/// lettered sub-item an indented `- (x) ` line directly under one; a line in
/// §1 to §29, outside code, that starts with a list number or a lettered
/// marker in any other way would be folded into another rule's text or read
/// as a paragraph, and so get no item identifier of its own.
const ITEM_LIKE_LINES: &[(&str, &str, &str, &str)] = &[
    (
        "an indented `N.` line directly under an item",
        ITEM,
        "\n   2. A nested numbered line.",
        "   2. A nested numbered line.",
    ),
    (
        "an indented `N.` line after a blank line under an item",
        ITEM,
        "\n\n   1. A nested line after a blank.",
        "   1. A nested line after a blank.",
    ),
    (
        "an indented `N)` line under an item",
        ITEM,
        "\n   2) A nested line with a parenthesis.",
        "   2) A nested line with a parenthesis.",
    ),
    (
        "an indented `N.` line under a lettered sub-item",
        SUB_ITEM,
        "\n     1. Under a lettered sub-item.",
        "     1. Under a lettered sub-item.",
    ),
    (
        "an indented `N.` line under a top-level bullet",
        BEFORE_TABLE,
        "\n\n- A top-level bullet.\n  1. Under a bullet.",
        "  1. Under a bullet.",
    ),
    (
        "an indented `N.` line continuing a paragraph",
        PARAGRAPH,
        "\n   2. Continuing a paragraph.",
        "   2. Continuing a paragraph.",
    ),
    (
        "a column-0 `N)` line after a blank line",
        LAST_ITEM,
        "\n\n4) A parenthesised item.",
        "4) A parenthesised item.",
    ),
    (
        "a column-0 `N)` line directly after an item",
        LAST_ITEM,
        "\n4) Directly after an item.",
        "4) Directly after an item.",
    ),
    (
        "a column-0 `N)` line directly after a lettered sub-item",
        LAST_SUB_ITEM,
        "\n1) Directly after a sub-item.",
        "1) Directly after a sub-item.",
    ),
    (
        "a column-0 `N)` line continuing a paragraph",
        PARAGRAPH,
        "\n2) Continuing a paragraph.",
        "2) Continuing a paragraph.",
    ),
    (
        "a column-0 `N.` followed by a tab",
        LAST_ITEM,
        "\n\n4.\tA tabbed item.",
        "4.\tA tabbed item.",
    ),
    (
        "a numbered line inside a block quote",
        BEFORE_TABLE,
        "\n\n> 1. Inside a quote.",
        "> 1. Inside a quote.",
    ),
    (
        "a numbered line inside a top-level bullet",
        BEFORE_TABLE,
        "\n\n- 1. Inside a bullet.",
        "- 1. Inside a bullet.",
    ),
    (
        "a lettered line at column 0 directly after an item",
        LAST_ITEM,
        "\n- (a) A lettered line at column 0.",
        "- (a) A lettered line at column 0.",
    ),
    (
        "a lettered line continuing a paragraph",
        PARAGRAPH,
        "\n   - (a) Under a paragraph.",
        "   - (a) Under a paragraph.",
    ),
    (
        "a lettered line under a top-level bullet",
        BEFORE_TABLE,
        "\n\n- A top-level bullet.\n  - (a) Under a bullet.",
        "  - (a) Under a bullet.",
    ),
    (
        "a lettered line with a `*` marker under an item",
        ITEM,
        "\n   * (a) With a star.",
        "   * (a) With a star.",
    ),
];

/// Every case of [`ITEM_LIKE_LINES`] fails, names the planted line, and
/// writes no registry.
#[test]
fn item_like_line_outside_the_item_layout_is_a_hard_error() {
    for (what, anchor, planted, line) in ITEM_LIKE_LINES {
        assert_refused(what, anchor, &format!("{anchor}{planted}"), line);
    }
}

/// Layouts that Markdown reads differently from the identifier scheme: a
/// setext heading underline (a line of only `=` or only `-` directly under a
/// text line), an indented heading, and a code fence whose language is
/// `ebnf` in another case, whose productions would otherwise be read as
/// informative code. Each fails, names its line, and writes no registry. (A
/// `---` after a blank line is a thematic break, as in §29.1 of the fixture,
/// and yields nothing.)
#[test]
fn setext_underlines_indented_headings_and_miscased_ebnf_fences_are_hard_errors() {
    let production_text = "Each production is written as a name, `=`, its body and `;`.";
    let item_text = "   A missing value is stored as `none`.";
    let cases = [
        (
            "a `===` underline under a paragraph line",
            BEFORE_TABLE,
            format!("{BEFORE_TABLE}\n====="),
            "=====",
        ),
        (
            "a `---` underline under a paragraph line",
            production_text,
            format!("{production_text}\n---"),
            "---",
        ),
        (
            "a `---` underline under the indented text of an item",
            item_text,
            format!("{item_text}\n   ---"),
            "   ---",
        ),
        (
            "an indented heading under an item",
            ITEM,
            format!("{ITEM}\n  ## 3. An indented heading"),
            "  ## 3. An indented heading",
        ),
        (
            "an `EBNF` fence in §2",
            "```ebnf\nTAG",
            "```EBNF\nTAG".to_string(),
            "```EBNF",
        ),
        (
            "an `Ebnf` fence nested in an item",
            "   ```html",
            "   ```Ebnf".to_string(),
            "   ```Ebnf",
        ),
    ];
    for (what, needle, replacement, planted) in &cases {
        assert_refused(what, needle, replacement, planted);
    }
}

/// Once §1 has begun, the text under a `#` heading belongs to no section, so
/// it gets no identifier. When a chapter heading `## N.` of §1 to §29
/// follows, that text was meant to be inside §1 to §29: the run fails and
/// names the text's first line. A `#` heading directly followed by a chapter
/// heading (a Part heading) changes no rule.
#[test]
fn text_under_a_stray_hash_heading_inside_the_chapters_is_a_hard_error() {
    let tag_item = "1. A tag name is written in lower case.";
    let forms = "Rules on these forms:";
    assert_refused(
        "an item under a stray `#` heading before §3",
        tag_item,
        &format!("# Interlude\n\n{tag_item}"),
        tag_item,
    );
    assert_refused(
        "a paragraph under a stray `#` heading before §29",
        forms,
        &format!("# Interlude\n\n{forms}"),
        forms,
    );

    let golden = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    );
    let dir = WorkDir::new();
    let spec = dir.write_spec(&mutated_fixture(
        "## 29. Tools",
        "# Part V. Tools\n\n## 29. Tools",
    ));
    let out = dir.run([spec.as_os_str()]);
    assert_success(&out, "spec-rules with a Part heading before §29");
    assert_eq!(
        dir.registry().rules,
        golden.rules,
        "a Part heading directly before a chapter heading changed the rules"
    );
}

/// A code fence after `>` markers (a code block inside a block quote) would
/// be read as the text of the quote's paragraph, so in §2 and §3 an `ebnf`
/// block there would define no production; the same holds for a fence after
/// a bullet marker or a numbered item's number on the same line. Each fails,
/// names the opening fence's line, and writes no registry, as a fence nested
/// in a bullet does.
#[test]
fn code_fence_after_quote_or_bullet_markers_is_a_hard_error() {
    let quote_line = "> accepts a file that ignores them";
    let cases = [
        (
            "a fence inside the block quote of §1.3",
            quote_line,
            format!("> ```text\n{quote_line}\n> ```"),
            "> ```text",
        ),
        (
            "a quoted `ebnf` block in §2",
            BEFORE_TABLE,
            format!("{BEFORE_TABLE}\n\n> ```ebnf\n> mode = \"key\" ;\n> ```"),
            "> ```ebnf",
        ),
        (
            "a fence after a bullet marker in §2",
            BEFORE_TABLE,
            format!("{BEFORE_TABLE}\n\n- ```ebnf\nmode = \"key\" ;\n```"),
            "- ```ebnf",
        ),
        (
            "a fence after an item number in §2",
            BEFORE_TABLE,
            format!("{BEFORE_TABLE}\n\n1. ```ebnf\nmode = \"key\" ;\n```"),
            "1. ```ebnf",
        ),
        (
            "a fence after a bullet marker nested in an item, closed indented",
            ITEM,
            format!("{ITEM}\n   - ```text\n     plain\n     ```"),
            "   - ```text",
        ),
    ];
    for (what, needle, replacement, planted) in &cases {
        assert_refused(what, needle, replacement, planted);
    }
}

/// A table delimiter row on a line that does not start with `|` (a table
/// written without leading pipes, or one inside a block quote) would make
/// Markdown read a table whose rows the command would read as the text of one
/// paragraph, without row identifiers. Each fails, names the delimiter row's
/// line, and writes no registry.
#[test]
fn table_delimiter_row_outside_a_table_line_is_a_hard_error() {
    let cases = [
        (
            "a table without leading pipes",
            format!("{BEFORE_TABLE}\n\nMode | Where\n--- | ---\nKey | Before"),
            "--- | ---",
        ),
        (
            "a delimiter row with outer pipes only on the right",
            format!("{BEFORE_TABLE}\n\nMode | Where |\n:-- | --: |"),
            ":-- | --: |",
        ),
        (
            "a table inside a block quote",
            format!("{BEFORE_TABLE}\n\n> | Mode | Where |\n> |---|---|\n> | Key | Before |"),
            "> |---|---|",
        ),
    ];
    for (what, replacement, planted) in &cases {
        assert_refused(what, BEFORE_TABLE, replacement, planted);
    }
}

/// No text of §1 to §29 is dropped without an error: once §1 has begun, a `#`
/// heading must start a Part (a chapter `## N.` of §1 to §29 follows it, with
/// no text between) or end §1 to §29, which happens only at a Part heading
/// `# Part …` followed by a chapter `## N.` with N from 30 (the fixture's
/// `# Part VI.`) or at `# Annexes`, after which no `#` heading or numbered
/// chapter may come. A stray `#` heading in the last section of §29 (a stray
/// `# Annexes` included), and a non-Part heading where the fixture's Part VI
/// heading is, fail the run and name the heading's line; a chapter of §1 to
/// §29 after the end fails and names its heading.
#[test]
fn stray_hash_heading_in_the_last_section_of_29_is_a_hard_error() {
    let last = "2. Every test cites the requirement it checks.";
    assert_refused(
        "a stray `# Annexes` heading and a paragraph in §29.1, the last section",
        last,
        &format!("{last}\n\n# Annexes\n\nA stray paragraph."),
        "# Annexes",
    );
    assert_refused(
        "a stray `#` heading and a paragraph in §29.1, the last section",
        last,
        &format!("{last}\n\n# Interlude\n\nA stray paragraph."),
        "# Interlude",
    );
    assert_refused(
        "a stray `#` heading and an item in §29.1, the last section",
        last,
        &format!("{last}\n\n# Interlude\n\n3. A stray item."),
        "# Interlude",
    );
    assert_refused(
        "a stray `#` heading alone at the end of §29.1",
        last,
        &format!("{last}\n\n# Interlude"),
        "# Interlude",
    );
    assert_refused(
        "a `#` heading that is not a Part heading before §30",
        "# Part VI. Worked examples",
        "# Worked examples",
        "# Worked examples",
    );
    assert_refused(
        "a chapter of §1 to §29 after the end of §1 to §29",
        "## 30. An example",
        "## 30. An example\n\n## 5. Late\n\n1. A late item.",
        "## 5. Late",
    );
}

/// The ends of §1 to §29 that the specification and the fixture use are
/// accepted and change no rule: the fixture's own `# Part VI.` heading before
/// §30 (with text between them), and `# Annexes` directly after §29 when Parts
/// VI and VII are left out.
#[test]
fn the_end_of_the_chapters_changes_no_rule() {
    let golden = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    );
    let spec = fixture_text("mini-spec.md");
    let part_vi = spec
        .find("# Part VI. Worked examples")
        .expect("the fixture has a Part VI heading");
    let annexes = spec
        .find("# Annexes")
        .expect("the fixture has an Annexes heading");
    assert!(part_vi < annexes);
    let without_parts = mutated_fixture(&spec[part_vi..annexes], "");
    for (what, text) in [
        ("the fixture", spec.clone()),
        ("the fixture without Parts VI and VII", without_parts),
    ] {
        let dir = WorkDir::new();
        let path = dir.write_spec(&text);
        let out = dir.run([path.as_os_str()]);
        assert_success(&out, &format!("spec-rules on {what}"));
        assert_eq!(dir.registry().rules, golden.rules, "{what}: the rules");
    }
}

// ── Usage ──────────────────────────────────────────────────────────────────

/// `--check` writes nothing, so combining it with `--grammar` or `--text` is a
/// usage error: exit status 2, no file written, and `--help` says so.
#[test]
fn check_with_grammar_or_text_is_a_usage_error() {
    let spec = fixture("mini-spec.md");
    for option in ["--grammar", "--text"] {
        let dir = WorkDir::new();
        let out_path = dir.path().join("side-output");
        let out = dir.run([
            spec.as_os_str(),
            OsStr::new("--check"),
            OsStr::new(option),
            out_path.as_os_str(),
        ]);
        assert_eq!(
            out.status.code(),
            Some(2),
            "--check {option} must exit with status 2; stderr was:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out_path.exists(), "--check {option} wrote {option}'s file");
        assert!(
            !dir.registry_path().exists(),
            "--check {option} wrote spec/rules.json"
        );
    }
    let help = WorkDir::new().run(["--help"]);
    assert_success(&help, "spec-rules --help");
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(
        help.contains("--check cannot be combined with --grammar or --text"),
        "--help must say that --check cannot be combined with --grammar or --text:\n{help}"
    );
}

// ── --grammar ──────────────────────────────────────────────────────────────

/// `--grammar <out>` writes every `ebnf` block of §2–§3 in document order,
/// each verbatim, after a header that names the specification's SHA-256; no
/// `ebnf` block of another section or annex and no other code block appears.
#[test]
fn grammar_option_writes_the_ebnf_of_sections_2_and_3() {
    let dir = WorkDir::new();
    let path = dir.path().join("grammar.ebnf");
    let out = dir.run([
        fixture("mini-spec.md").as_os_str(),
        OsStr::new("--grammar"),
        path.as_os_str(),
    ]);
    assert_success(&out, "spec-rules --grammar");
    let grammar = fs::read_to_string(&path).expect("read the --grammar output");
    let spec_hash = sha256_hex(&fs::read(fixture("mini-spec.md")).expect("read the fixture"));
    check_grammar_output(&grammar, &spec_hash, GRAMMAR_BLOCKS);

    let g_ids = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    )
    .rules
    .iter()
    .filter(|r| r.kind == "production")
    .count();
    let defined = grammar.lines().filter(|l| defines_production(l)).count();
    assert_eq!(
        defined, g_ids,
        "the grammar defines {defined} productions, the registry has {g_ids}"
    );
}

/// Checks a `--grammar` output: header naming `spec_hash` before the first
/// block; `blocks` verbatim, contiguous and in order; nothing from
/// [`NOT_GRAMMAR`]; no code fence; no production defined outside the blocks.
fn check_grammar_output(grammar: &str, spec_hash: &str, blocks: &[&str]) {
    assert!(
        grammar.ends_with('\n'),
        "the grammar output must end with a newline"
    );
    let lines: Vec<&str> = grammar.lines().collect();
    let mut covered = vec![false; lines.len()];
    let mut from = 0;
    for (i, block) in blocks.iter().enumerate() {
        let want: Vec<&str> = block.lines().collect();
        let at = (from..=lines.len().saturating_sub(want.len()))
            .find(|&k| k + want.len() <= lines.len() && lines[k..k + want.len()] == want[..])
            .unwrap_or_else(|| {
                panic!(
                    "ebnf block {} is missing, altered or out of order in the grammar output:\n{block}\n--- output ---\n{grammar}",
                    i + 1
                )
            });
        if i == 0 {
            let header = lines[..at].join("\n");
            assert!(
                header.contains(spec_hash),
                "the grammar header must name the specification hash {spec_hash}; header was:\n{header}"
            );
        }
        covered[at..at + want.len()].fill(true);
        from = at + want.len();
    }
    for (line, covered) in lines.iter().zip(&covered) {
        assert!(
            !line.trim_start().starts_with("```"),
            "code fence in the grammar output: {line}"
        );
        for bad in NOT_GRAMMAR {
            assert!(
                !line.contains(bad),
                "out-of-scope line in the grammar output: {line}"
            );
        }
        assert!(
            *covered || !defines_production(line),
            "a production outside the ebnf blocks of §2–§3: {line}"
        );
    }
}

// ── --text ─────────────────────────────────────────────────────────────────

/// `--text <out>` writes the sidecar: the registry's ids in the same order,
/// each with `heading` (its section's heading) and `excerpt` (its normalised
/// text cut at 160 characters), pretty-printed with two-space indentation and
/// a trailing newline. The tracked `spec/rules.json` written in the same run
/// holds no `heading` or `excerpt` (owner decision OD-1).
#[test]
fn text_option_writes_the_sidecar_and_keeps_words_out_of_the_registry() {
    let dir = WorkDir::new();
    let path = dir.path().join("rules-text.json");
    let out = dir.run([
        fixture("mini-spec.md").as_os_str(),
        OsStr::new("--text"),
        path.as_os_str(),
    ]);
    assert_success(&out, "spec-rules --text");

    // The registry: byte-identical to the golden, so no extra field.
    let registry_bytes = dir.registry_bytes();
    let expected = fs::read(fixture("expected-rules.json")).expect("read expected-rules.json");
    assert_same_text(
        &registry_bytes,
        &expected,
        "spec/rules.json written with --text",
    );
    let registry_text = String::from_utf8_lossy(&registry_bytes);
    assert!(
        !registry_text.contains("\"heading\"") && !registry_text.contains("\"excerpt\""),
        "spec/rules.json must not hold heading or excerpt"
    );

    // The sidecar.
    let text = fs::read_to_string(&path).expect("read the sidecar");
    assert!(text.ends_with('\n'), "the sidecar must end with a newline");
    assert!(
        text.starts_with("{\n  \""),
        "the sidecar must be pretty-printed with two-space indentation"
    );
    assert!(
        !text.contains('\t'),
        "the sidecar must be indented with spaces"
    );
    let sidecar: serde_json::Value = serde_json::from_str(&text).expect("the sidecar is JSON");
    let golden = parse_sidecar_golden();
    let top = sidecar.as_object().expect("the sidecar is a JSON object");
    for key in top.keys() {
        assert!(
            ["format", "spec_sha256", "rules"].contains(&key.as_str()),
            "unexpected top-level sidecar field `{key}`"
        );
    }
    if let Some(format) = top.get("format") {
        assert_eq!(format.as_u64(), Some(1), "sidecar format");
    }
    if let Some(hash) = top.get("spec_sha256") {
        assert_eq!(
            hash.as_str(),
            Some(golden.spec_sha256.as_str()),
            "sidecar spec_sha256"
        );
    }
    let rules = top
        .get("rules")
        .and_then(|r| r.as_array())
        .expect("the sidecar has a `rules` array");
    let ids: Vec<&str> = rules
        .iter()
        .map(|r| r["id"].as_str().unwrap_or("<no id>"))
        .collect();
    let expected_ids: Vec<&str> = golden.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids, expected_ids,
        "the sidecar must list the registry's ids in its order"
    );

    for (rule, want) in rules.iter().zip(&golden.rules) {
        let rule = rule.as_object().expect("each sidecar rule is an object");
        let id = &want.id;
        for key in rule.keys() {
            assert!(
                ["id", "section", "kind", "text_sha256", "heading", "excerpt"]
                    .contains(&key.as_str()),
                "{id}: unexpected sidecar field `{key}`"
            );
        }
        assert_eq!(
            rule.get("heading").and_then(|v| v.as_str()),
            Some(want.heading.as_str()),
            "{id}: heading"
        );
        assert_eq!(
            rule.get("excerpt").and_then(|v| v.as_str()),
            Some(want.excerpt.as_str()),
            "{id}: excerpt"
        );
        for (key, value) in [
            ("section", &want.section),
            ("kind", &want.kind),
            ("text_sha256", &want.text_sha256),
        ] {
            if let Some(v) = rule.get(key) {
                assert_eq!(v.as_str(), Some(value.as_str()), "{id}: {key}");
            }
        }
    }
}

// ── The real specification ─────────────────────────────────────────────────

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Counts {
    items: usize,
    rows: usize,
    productions: usize,
}

/// The section of a heading line, if it is a section of §1 to §29.
fn heading_section(line: &str) -> Option<String> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    let rest = line[hashes..].strip_prefix(' ')?;
    let number = rest.split(' ').next()?;
    let section = match hashes {
        2 => number.strip_suffix('.')?,
        3 if number.contains('.') => number,
        _ => return None,
    };
    let key = section_key(section)?;
    ((1..=29).contains(&key[0]) && key.len() <= 2).then(|| section.to_string())
}

/// Whether a line is a numbered item or a lettered sub-item of any form.
/// After its indentation and any `>`, `-`, `*` or `+` markers, a numbered one
/// starts with a number, then `.` or `)`, then white space or the end of the
/// line; a lettered one has a `-`, `*` or `+` marker followed by `(x)` (a
/// lower-case letter) and white space or the end of the line. Only a column-0
/// `N. ` and an indented `- (x) ` under it are items of the specification's
/// layout, and the command refuses the other forms; counting them as well
/// means that an item written in another form, were the command ever to
/// accept it without an identifier, makes this count exceed the registry's.
fn is_item_line(line: &str) -> bool {
    let mut rest = line.trim_start();
    let mut lettered = false;
    loop {
        rest = match rest.as_bytes() {
            [b'>', ..] => rest[1..].trim_start(),
            [b'-' | b'*' | b'+', b' ' | b'\t', ..] => {
                let after = rest[2..].trim_start();
                lettered |= matches!(
                    after.as_bytes(),
                    [b'(', x, b')'] | [b'(', x, b')', b' ' | b'\t', ..] if x.is_ascii_lowercase()
                );
                after
            }
            _ => break,
        };
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let numbered = digits > 0
        && matches!(
            &rest.as_bytes()[digits..],
            [b'.' | b')'] | [b'.' | b')', b' ' | b'\t', ..]
        );
    numbered || lettered
}

/// Counts, per section of §1 to §29, the numbered items and lettered
/// sub-items (see [`is_item_line`]), table rows (table lines minus header and
/// separator) and production lines of `ebnf` blocks of §2–§3, by a line scan
/// independent of `spec-rules`.
///
/// Fails on a `##` (or deeper) heading inside a section of §1 to §29 that it
/// cannot read as a section of §1 to §29, rather than skip the text under it:
/// a skipped section would hide the same rules from the scan as from a reader
/// that drops them.
fn independent_counts(spec: &str) -> Result<BTreeMap<String, Counts>, String> {
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    let mut section: Option<String> = None;
    let mut fence: Option<String> = None;
    let mut table_lines = 0usize;
    for (no, line) in spec.lines().enumerate() {
        let no = no + 1;
        let trimmed = line.trim_start();
        if let Some(lang) = &fence {
            if trimmed.starts_with("```") {
                fence = None;
            } else if lang == "ebnf"
                && defines_production(line)
                && let Some(s) = &section
                && section_key(s).is_some_and(|k| (2..=3).contains(&k[0]))
            {
                counts.entry(s.clone()).or_default().productions += 1;
            }
            continue;
        }
        if !trimmed.starts_with('|') && table_lines > 0 {
            if let Some(s) = &section {
                counts.entry(s.clone()).or_default().rows += table_lines.saturating_sub(2);
            }
            table_lines = 0;
        }
        if let Some(lang) = trimmed.strip_prefix("```") {
            fence = Some(lang.trim().to_string());
            continue;
        }
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        if hashes > 0 && line[hashes..].starts_with(' ') {
            let next = heading_section(line);
            if let Some(open) = &section
                && hashes >= 2
                && next.is_none()
            {
                return Err(format!(
                    "line {no}: the heading `{line}` inside §{open} is not a section of §1 to §29"
                ));
            }
            section = next;
            continue;
        }
        let Some(s) = &section else { continue };
        if trimmed.starts_with('|') {
            table_lines += 1;
            continue;
        }
        if is_item_line(line) {
            counts.entry(s.clone()).or_default().items += 1;
        }
    }
    if table_lines > 0
        && let Some(s) = &section
    {
        counts.entry(s.clone()).or_default().rows += table_lines.saturating_sub(2);
    }
    Ok(counts)
}

/// The number of numbered items and lettered sub-items (see
/// [`is_item_line`]) outside code blocks between the line `# Part I. …` and
/// the line `# Part VI. …`, which bound §1 to §29. No other heading is read,
/// so a heading that hides the text under it from a reader cannot hide it
/// from this count.
fn heading_free_item_total(spec: &str) -> Result<usize, String> {
    let mut in_code = false;
    let mut start = None;
    let mut total = 0usize;
    for (no, line) in spec.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        if line.starts_with("# Part I.") {
            if start.is_some() {
                return Err(format!("line {}: a second `# Part I.`", no + 1));
            }
            start = Some(no + 1);
            continue;
        }
        if line.starts_with("# Part VI.") {
            return match start {
                Some(_) => Ok(total),
                None => Err(format!("line {}: `# Part VI.` before `# Part I.`", no + 1)),
            };
        }
        if start.is_some() && is_item_line(line) {
            total += 1;
        }
    }
    Err("no `# Part I.` … `# Part VI.` region found".to_string())
}

/// The scans that check the real specification, run on the fixture, where
/// their answer is known. They agree with the golden, and they refuse or
/// expose what a reader could drop: a heading the per-section scan cannot read
/// is an error, and an item hidden under a stray `#` heading still counts in
/// the heading-free total.
#[test]
fn independent_scans_agree_with_the_golden_and_expose_dropped_items() {
    let spec = fixture_text("mini-spec.md");
    let golden = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    );
    let golden_items = golden.rules.iter().filter(|r| r.kind == "item").count();
    assert_eq!(
        independent_counts(&spec),
        Ok(registry_counts(&golden.rules)),
        "the per-section scan of the fixture"
    );
    assert_eq!(
        heading_free_item_total(&spec),
        Ok(golden_items),
        "the heading-free total of the fixture"
    );

    let tag_item = "1. A tag name is written in lower case.";
    for heading in [
        "### 2.10.1 Extra",
        "## Interlude",
        "#### Deeper",
        "## 30. Early",
    ] {
        let bad = mutated_fixture(tag_item, &format!("{heading}\n\n{tag_item}"));
        let result = independent_counts(&bad);
        assert!(
            result.as_ref().is_err_and(|e| e.contains(heading)),
            "the per-section scan must refuse `{heading}` inside §2.10, got {result:?}"
        );
    }

    // A stray `#` heading closes §1 to §29 for the per-section scan; the
    // heading-free total still counts the item under it. The command refuses
    // this mutation (a chapter of §1 to §29 follows it), and it refuses a
    // stray `#` heading in the last section too (see
    // `stray_hash_heading_in_the_last_section_of_29_is_a_hard_error`); the
    // heading-free total is a second, independent guard should either
    // refusal ever be lost.
    let stray = mutated_fixture(tag_item, &format!("# Interlude\n\n{tag_item}"));
    let per_section: usize = independent_counts(&stray)
        .expect("a `#` heading is readable")
        .values()
        .map(|c| c.items)
        .sum();
    assert_eq!(
        per_section,
        golden_items - 1,
        "the per-section scan does not see an item under a stray `#` heading"
    );
    assert_eq!(
        heading_free_item_total(&stray),
        Ok(golden_items),
        "the heading-free total counts an item under a stray `#` heading"
    );
}

/// Each line of [`ITEM_LIKE_LINES`], which the command refuses, counts as one
/// more item in both independent scans. So if that refusal were ever lost and
/// the line folded into another rule, `real_specification` would find one
/// item more than the registry.
#[test]
fn independent_scans_count_item_like_lines_the_reader_refuses() {
    let golden = parse_registry(
        &fs::read(fixture("expected-rules.json")).expect("read expected-rules.json"),
        "expected-rules.json",
    );
    let golden_items = golden.rules.iter().filter(|r| r.kind == "item").count();
    for (what, anchor, planted, _) in ITEM_LIKE_LINES {
        let spec = mutated_fixture(anchor, &format!("{anchor}{planted}"));
        let per_section: usize = independent_counts(&spec)
            .unwrap_or_else(|e| panic!("{what}: {e}"))
            .values()
            .map(|c| c.items)
            .sum();
        assert_eq!(
            per_section,
            golden_items + 1,
            "{what}: the per-section scan"
        );
        assert_eq!(
            heading_free_item_total(&spec),
            Ok(golden_items + 1),
            "{what}: the heading-free total"
        );
    }
}

fn registry_counts(rules: &[Rule]) -> BTreeMap<String, Counts> {
    let mut counts: BTreeMap<String, Counts> = BTreeMap::new();
    for rule in rules {
        let counter: fn(&mut Counts) = match rule.kind.as_str() {
            "item" => |c: &mut Counts| c.items += 1,
            "row" => |c: &mut Counts| c.rows += 1,
            "production" => |c: &mut Counts| c.productions += 1,
            _ => continue,
        };
        counter(counts.entry(rule.section.clone()).or_default());
    }
    counts
}

/// The command on the real specification (`RYO_SPEC`): ids unique and well
/// formed, every `kind` one of the four, sections within §1–§29 and sorted
/// numerically, `spec_sha256` the file's hash, output deterministic, and the
/// counts of items, rows and productions per section equal to an
/// independent line scan ("every numbered item of §1 to §29 has exactly one
/// identifier", T-G-03 Done when). Ignored unless asked for; fails, never
/// passes, when `RYO_SPEC` is not set.
#[test]
#[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
fn real_specification() {
    let spec = std::env::var_os("RYO_SPEC").unwrap_or_else(|| {
        panic!("set RYO_SPEC to the absolute path of the specification (for example \"$PWD/.local/ryo-language-specification.md\" from the repository root)")
    });
    let spec = PathBuf::from(spec)
        .canonicalize()
        .unwrap_or_else(|e| panic!("RYO_SPEC does not name a readable file: {e}"));
    assert!(spec.is_file(), "RYO_SPEC is not a file: {}", spec.display());
    let bytes = fs::read(&spec).expect("read RYO_SPEC");
    let text = String::from_utf8(bytes.clone()).expect("the specification is UTF-8");

    let run = || {
        let dir = WorkDir::new();
        let grammar = dir.path().join("grammar.ebnf");
        let out = dir.run([
            spec.as_os_str(),
            OsStr::new("--grammar"),
            grammar.as_os_str(),
        ]);
        assert_success(&out, "spec-rules on RYO_SPEC");
        let grammar = fs::read_to_string(&grammar).expect("read the --grammar output");
        (dir.registry_bytes(), grammar)
    };
    let (registry_bytes, grammar) = run();
    let (again, grammar_again) = run();
    assert!(
        registry_bytes == again,
        "spec/rules.json differs between two runs"
    );
    assert!(
        grammar == grammar_again,
        "the --grammar output differs between two runs"
    );

    let registry = parse_registry(&registry_bytes, "spec/rules.json");
    assert_eq!(
        registry.spec_sha256,
        sha256_hex(&bytes),
        "spec_sha256 is not the file's hash"
    );
    let problems = check_registry(&registry);
    assert!(
        problems.is_empty(),
        "registry problems:\n{}",
        problems.join("\n")
    );

    let actual = registry_counts(&registry.rules);
    let expected = independent_counts(&text)
        .unwrap_or_else(|e| panic!("the independent line scan cannot read RYO_SPEC: {e}"));
    let mut differences = Vec::new();
    for section in actual
        .keys()
        .chain(expected.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let (a, e) = (
            actual.get(section).copied().unwrap_or_default(),
            expected.get(section).copied().unwrap_or_default(),
        );
        if a != e {
            differences.push(format!("§{section}: registry {a:?}, line scan {e:?}"));
        }
    }
    assert!(
        differences.is_empty(),
        "items, rows or productions differ from an independent count:\n{}",
        differences.join("\n")
    );
    let items = registry.rules.iter().filter(|r| r.kind == "item").count();
    let total = heading_free_item_total(&text)
        .unwrap_or_else(|e| panic!("the heading-free item count cannot read RYO_SPEC: {e}"));
    assert_eq!(
        items, total,
        "the registry has {items} items, the heading-free count of `# Part I.` to `# Part VI.` \
         finds {total}"
    );

    let productions = registry
        .rules
        .iter()
        .filter(|r| r.kind == "production")
        .count();
    let defined = grammar.lines().filter(|l| defines_production(l)).count();
    assert_eq!(
        defined, productions,
        "the grammar defines {defined} productions, the registry has {productions}"
    );
    let first = grammar
        .lines()
        .position(defines_production)
        .expect("the grammar defines productions");
    let header = grammar.lines().take(first).collect::<Vec<_>>().join("\n");
    assert!(
        header.contains(&registry.spec_sha256),
        "the grammar header must name the specification hash"
    );
    assert!(
        !grammar.lines().any(|l| l.trim_start().starts_with("```")),
        "code fence in the grammar output"
    );

    let count = |kind: &str| registry.rules.iter().filter(|r| r.kind == kind).count();
    eprintln!(
        "real specification: {} rules: {} item, {} row, {} production, {} paragraph",
        registry.rules.len(),
        count("item"),
        count("row"),
        count("production"),
        count("paragraph")
    );
}
