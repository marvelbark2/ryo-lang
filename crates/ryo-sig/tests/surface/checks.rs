//! Tests of the lint's outside rows, member keys and checks (the rules are
//! in the documentation of `crate::lint`; D-48). The specification below is
//! made-up text in the shape of the real one; it is not taken from it. The
//! tests of the module `real_specification` read the real one.

use crate::lint::{
    ChapterSurface, Finding, Lint, Outside, OutsideKey, Reading, Reference, SPEC_FIXED_NAMES,
    check_fixed_names, extract, extract_spec, gap_file, manifest_counts, parse_gap_file,
};
use ryo_sig::{Library, ManifestErrorKind, NameKind};
use std::collections::{BTreeMap, BTreeSet};

const HARBOUR: &str = r#"# Invented harbour specification

## 4. Names

### 4.7 Fixed

| Name | Use |
|---|---|
| `children` | one |
| `req` | two |
| `std` | three |
| `_` | four |

## 7. Elsewhere

### 7.1 Buoys

1. `buoy(mark)` places a buoy, and `b.ring()` sounds
   it; `quay.open(berth: int)` opens a quay.
2. A `Beacon` has `colour: str` and `depth: int`, and `b.lit` says if it burns.

   ```text
   3. fenced(x)
   ```

   | Tag | Shows |
   |---|---|
   | `<Flag of={b} />` | a flag |

3. `b.sink()` ends it, and `u.stow(where)` stores it.

### 7.10 Signals

`flare(colour)` and `<Lantern />`.

## 26. Invented harbour

### 26.1 Kinds

| Type | What |
|---|---|
| `Boat` | Floats |

### 26.2 Boats

The updating calls are in Annex B.1.

| Function | Result |
|---|---|
| `b.ring()` | rings |
| `b.name`, `b.crew()` | who |
| `u.stow(where: str)` | stored |

### 26.15 Drills

The functions of a drill are those of §29.6: `expect`, `rehearse`, `bell.rung` and `bell.toll`.

## 29. Drills

### 29.6 Drills

3. The bell writes to `bell.rung`.
4. The drill's functions:

   | Function | Result |
   |---|---|
   | `r.crew()`, `r.name` | a report |
   | `rehearse(plan)` | A `Rehearsal`. `s.lit` says if it runs, and `s.ring()` rings |

## Annex B. Tables

### B.1 Updating

| Call | Change |
|---|---|
| `xs.load(x)` | grows |
| `xs.empty()` | the empty list |
| `m.empty()` | the empty map |
"#;

const MODULES: &[&str] = &["bell", "quay"];

const REFERENCES: &[Reference] = &[
    Reference::new("26.2", "B.1", Reading::Table("Call")),
    Reference::new("26.15", "29.6", Reading::Table("Function")),
];

const OUTSIDE: &[Outside] = &[
    // Not in the order of their numbers: the report sorts them.
    Outside::new(
        "29.6(4)",
        &[
            OutsideKey::name("Rehearsal"),
            OutsideKey::name("s.lit"),
            OutsideKey::call("s.ring"),
        ],
    ),
    Outside::new("29.6(3)", &[OutsideKey::name("bell.rung").same_as("26.15")]),
    Outside::new(
        "7.10",
        &[OutsideKey::call("flare"), OutsideKey::component("Lantern")],
    ),
    Outside::new(
        "7.1(1)",
        &[
            OutsideKey::call("buoy"),
            OutsideKey::call("b.ring"),
            OutsideKey::call("quay.open"),
        ],
    ),
    Outside::new(
        "7.1(2)",
        &[
            OutsideKey::name("Beacon"),
            OutsideKey::field("colour"),
            OutsideKey::field("depth"),
            OutsideKey::name("b.lit"),
            OutsideKey::component("Flag"),
        ],
    ),
    Outside::new("7.1(3)", &[OutsideKey::call("u.stow").same_as("26.2")]),
];

fn surface_of(spec: &str) -> ChapterSurface {
    extract_spec(spec, MODULES, REFERENCES, OUTSIDE).expect("a chapter 26")
}

fn harbour() -> ChapterSurface {
    let s = surface_of(HARBOUR);
    assert!(s.reference_faults.is_empty(), "{:?}", s.reference_faults);
    assert!(s.unused_modules.is_empty(), "{:?}", s.unused_modules);
    s
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn counts(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
    pairs.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
}

/// A function entry with the marks `marks` (none if empty).
fn function(line: &str, marks: &str) -> String {
    let marks = if marks.is_empty() {
        String::new()
    } else {
        format!("    marks {marks}\n")
    };
    format!("{line}\n    effects none\n    errors none\n{marks}    prelude\n")
}

/// Runs the lint on `surface` and a library of a prelude part with
/// `prelude` and a module `std.bell` with `bell`, with exactly its gaps in
/// the gap file.
fn lint(surface: ChapterSurface, prelude: &str, bell: &str) -> Lint {
    let prelude = format!("prelude harbour\n{prelude}");
    let bell = format!("module std.bell\n{bell}");
    let library = Library::parse([
        ("harbour.sig", prelude.as_str()),
        ("bell.sig", bell.as_str()),
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    let gaps = Lint::new(surface.clone(), &library, &BTreeSet::new()).gaps;
    let expected = gaps.missing.into_iter().collect();
    Lint::new(surface, &library, &expected)
}

// ── Outside rows ───────────────────────────────────────────────────────────

#[test]
fn outside_rows_give_their_keys() {
    let s = harbour();
    assert_eq!(s.types, set(&["Beacon", "Boat", "Rehearsal"]));
    assert_eq!(s.members, set(&[".colour", ".depth", ".lit", ".name"]));
    assert_eq!(
        s.functions,
        set(&[
            "Flag",
            "Lantern",
            "bell.rung",
            "bell.toll",
            "buoy",
            "crew",
            "empty",
            "expect",
            "flare",
            "load",
            "quay.open",
            "rehearse",
            "ring",
            "stow",
        ])
    );
    let rows: Vec<(&str, Vec<&str>)> = s
        .outside
        .iter()
        .map(|(label, keys)| (label.as_str(), keys.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        rows,
        [
            ("29.6(3)", vec!["bell.rung"]),
            ("29.6(4)", vec![".lit", "Rehearsal", "ring"]),
            ("7.1(1)", vec!["buoy", "quay.open", "ring"]),
            (
                "7.1(2)",
                vec![".colour", ".depth", ".lit", "Beacon", "Flag"]
            ),
            ("7.1(3)", vec!["stow"]),
            ("7.10", vec!["Lantern", "flare"]),
        ]
    );
    assert_eq!(
        s.occurrences.keys().cloned().collect::<BTreeSet<_>>(),
        s.names(),
        "every key has its occurrences"
    );
}

#[test]
fn a_new_key_needs_an_entry_on_top_of_the_chapters() {
    let s = harbour();
    let several: BTreeMap<String, usize> =
        s.required().into_iter().filter(|(_, n)| *n > 1).collect();
    assert_eq!(
        several,
        counts(&[
            // A beacon's and a rehearsal's, each of an outside row.
            (".lit", 2),
            // A boat's and a report's, both of the chapter.
            (".name", 2),
            ("crew", 2),
            ("empty", 2),
            // A boat's, a buoy's and a rehearsal's.
            ("ring", 3),
        ]),
        "`stow` and `bell.rung` are the chapter's own"
    );
    // The same holds where neither place gives a receiver.
    let spec = HARBOUR.replace("| `b.ring()` | rings |", "| `flare(b)` | rings |");
    assert_eq!(surface_of(&spec).required()["flare"], 2);
}

#[test]
fn what_a_row_needs_is_counted_under_its_label_only() {
    let s = harbour();
    assert_eq!(s.required_within(&["26.2"])["ring"], 1);
    assert_eq!(
        s.required_within(&["7.1(1)"]),
        counts(&[("buoy", 1), ("quay.open", 1), ("ring", 1)])
    );
    assert_eq!(s.required_within(&["26.2", "7.1(1)", "29.6(4)"])["ring"], 3);
    // A key that is the same as one of the chapter's is a gap of its row
    // too, but one entry fills both.
    assert_eq!(s.required_within(&["7.1(3)"]), counts(&[("stow", 1)]));
    assert_eq!(s.required_within(&["26.2", "7.1(3)"])["stow"], 1);
    assert_eq!(s.required_within(&["29.6(3)"]), counts(&[("bell.rung", 1)]));

    let ring = function("fn ring(b: Boat) -> void", "");
    let l = lint(harbour(), &ring, "");
    assert!(l.gaps.missing.contains(&"ring".to_owned()), "1 of 3");
    assert!(!l.gaps_within(&["26.2"]).contains(&"ring".to_owned()));
    assert_eq!(l.gaps_within(&["7.1(1)"]), strings(&["buoy", "quay.open"]));
    assert_eq!(l.gaps_within(&["7.1(3)"]), strings(&["stow"]));
    let stow = function("fn stow(u: Boat, where: str) -> void", "");
    let l = lint(harbour(), &stow, "");
    assert!(l.gaps_within(&["7.1(3)"]).is_empty());
    assert!(!l.gaps.missing.contains(&"stow".to_owned()));
}

#[test]
fn the_report_lists_the_outside_rows_after_the_subsections() {
    let l = lint(harbour(), "", "");
    let report = l.report();
    assert!(l.passes(), "{report}");
    assert!(
        report.starts_with(
            "library surface: the chapter names 21 (14 functions, 4 members, 3 types); the manifest names 0\n"
        ),
        "{report}"
    );
    assert!(
        report.contains(
            "gaps by subsection: 9\n    §26.1: Boat\n    §26.2: .name, crew, empty, load, ring, stow\n    §26.15: .name, bell.rung, bell.toll, crew, expect, rehearse\n    §7.1(1): buoy, quay.open, ring\n    §7.1(2): .colour, .depth, .lit, Beacon, Flag\n    §7.1(3): stow\n    §7.10: Lantern, flare\n    §29.6(3): bell.rung\n    §29.6(4): .lit, Rehearsal, ring\n"
        ),
        "{report}"
    );
    assert!(
        report.contains("    ring: 0 of 3 (§26.2 b, §7.1(1) b, §29.6(4) s)\n"),
        "{report}"
    );
    assert!(
        report.contains("outside rows: 6\n    §29.6(3): bell.rung\n"),
        "{report}"
    );
}

#[test]
fn a_row_that_does_not_match_the_specification_fails_the_lint() {
    const ROWS: &[(Outside, &str)] = &[
        (
            Outside::new("7.2", &[OutsideKey::call("buoy")]),
            "§7.2: the specification has no §7.2",
        ),
        (
            Outside::new("7.1(4)", &[OutsideKey::call("buoy")]),
            "§7.1(4): the specification has no §7.1(4)",
        ),
        // One case for each form: a key that its place does not write.
        (
            Outside::new("7.1(1)", &[OutsideKey::call("b.sing")]),
            "§7.1(1): it does not write `b.sing()`",
        ),
        (
            Outside::new("7.1(2)", &[OutsideKey::name("Beaco")]),
            "§7.1(2): it does not write `Beaco`",
        ),
        (
            Outside::new("7.1(2)", &[OutsideKey::field("colou")]),
            "§7.1(2): it does not write `colou:`",
        ),
        (
            Outside::new("7.10", &[OutsideKey::component("Lamp")]),
            "§7.10: it does not write `<Lamp>`",
        ),
        // A tag's name is read whole.
        (
            Outside::new("7.10", &[OutsideKey::component("Lan")]),
            "§7.10: it does not write `<Lan>`",
        ),
        // Written by the section, but in another item, or in fenced code.
        (
            Outside::new("7.1(1)", &[OutsideKey::call("b.sink")]),
            "§7.1(1): it does not write `b.sink()`",
        ),
        (
            Outside::new("7.1", &[OutsideKey::call("fenced")]),
            "§7.1: it does not write `fenced()`",
        ),
        // Written, but on another receiver, or without a call.
        (
            Outside::new("7.1(1)", &[OutsideKey::call("ring")]),
            "§7.1(1): it does not write `ring()`",
        ),
        (
            Outside::new("7.1(2)", &[OutsideKey::call("b.lit")]),
            "§7.1(2): it does not write `b.lit()`",
        ),
        // The same as a key that the chapter lacks, or has elsewhere.
        (
            Outside::new("7.1(3)", &[OutsideKey::call("b.sink").same_as("26.2")]),
            "§7.1(3): `b.sink()` is the same as a key of §26.2, which does not give `sink`",
        ),
        (
            Outside::new("7.1(3)", &[OutsideKey::call("u.stow").same_as("26.15")]),
            "§7.1(3): `u.stow()` is the same as a key of §26.15, which does not give `stow`",
        ),
    ];
    for (row, fault) in ROWS {
        let s = extract_spec(HARBOUR, &["bell"], REFERENCES, &[*row]).unwrap();
        assert_eq!(s.reference_faults, set(&[fault]), "{row:?}");
        let l = lint(s, "", "");
        assert!(l.ratchet.passes() && l.findings.is_empty());
        assert!(!l.passes(), "{row:?}");
        assert!(
            l.report()
                .contains(&format!("reference faults: 1\n    {fault}\n")),
            "{}",
            l.report()
        );
    }
    // A key that an earlier row gives is not the chapter's.
    const TWICE: &[Outside] = &[
        Outside::new("7.10", &[OutsideKey::call("flare")]),
        Outside::new("7.10", &[OutsideKey::call("flare").same_as("7.10")]),
    ];
    let s = extract_spec(HARBOUR, &["bell"], REFERENCES, TWICE).unwrap();
    assert_eq!(
        s.reference_faults,
        set(&["§7.10: `flare()` is the same as a key of §7.10, which does not give `flare`"])
    );
}

// ── Member keys ────────────────────────────────────────────────────────────

#[test]
fn only_a_member_entry_meets_a_member_key() {
    let name = |marks| function("fn name(b: Boat) -> str", marks);
    let with_member = lint(harbour(), &name("member"), "");
    assert_eq!(with_member.manifest, counts(&[(".name", 1)]));
    assert!(with_member.gaps.extra.is_empty());
    let with_function = lint(harbour(), &name(""), "");
    assert_eq!(with_function.manifest, counts(&[("name", 1)]));
    assert_eq!(with_function.gaps.extra, strings(&["name"]));
    // Both in one library are two keys.
    let both = format!(
        "prelude harbour\n{}{}",
        name("member"),
        function("fn name(b: Boat, short: bool) -> str", "")
    );
    let library = Library::parse([("harbour.sig", both.as_str())]).unwrap();
    assert_eq!(
        manifest_counts(&library),
        counts(&[(".name", 1), ("name", 1)])
    );
}

#[test]
fn a_modules_member_keeps_its_key() {
    let rung = function("fn rung() -> [str]", "member test");
    let l = lint(harbour(), "", &rung);
    assert_eq!(l.manifest, counts(&[("bell.rung", 1)]));
    assert!(!l.gaps.missing.contains(&"bell.rung".to_owned()));
    assert!(l.passes(), "{}", l.report());
}

// ── Updating functions ─────────────────────────────────────────────────────

fn updating(l: &Lint) -> Vec<(&str, usize, usize)> {
    l.findings
        .iter()
        .map(|f| match f {
            Finding::Updating { key, entries, rows } => (key.as_str(), *entries, *rows),
            Finding::TestMarks { .. } => panic!("{f}"),
        })
        .collect()
}

#[test]
fn the_entries_with_var_are_those_of_the_annex() {
    assert_eq!(
        harbour().updating,
        Some(counts(&[("empty", 2), ("load", 1)]))
    );
    let load = function("fn load(var xs: [int], x: int) -> void", "");
    let empty_list = function("fn empty(var xs: [int]) -> void", "");
    let empty_map = function("fn empty(var m: map<str, int>) -> void", "");
    let all = format!("{load}{empty_list}{empty_map}");
    let l = lint(harbour(), &all, "");
    assert!(l.passes(), "{}", l.report());

    // An entry with `var` that the annex does not have, whether the chapter
    // names it or not.
    let ring = function("fn ring(var b: Boat) -> void", "");
    let l = lint(harbour(), &ring, "");
    assert_eq!(updating(&l), [("ring", 1, 0)]);
    assert!(l.ratchet.passes() && !l.passes());
    assert!(
        l.report().contains(
            "refused by the checks: 1\n    Updating: `ring` has 1 `var` entry, and Annex B.1 has 0 rows for it\n"
        ),
        "{}",
        l.report()
    );

    // Entries enough for the key, but not all with `var`.
    let plain = function("fn empty(m: map<str, int>) -> void", "");
    let l = lint(harbour(), &format!("{empty_list}{plain}"), "");
    assert_eq!(updating(&l), [("empty", 1, 2)]);
    let l = lint(harbour(), &function("fn load(xs: [int]) -> void", ""), "");
    assert_eq!(updating(&l), [("load", 0, 1)]);
    // More than the annex has.
    let more = function("fn empty(var b: Boat) -> void", "");
    let l = lint(harbour(), &format!("{all}{more}"), "");
    assert_eq!(updating(&l), [("empty", 3, 2)]);
}

#[test]
fn a_missing_updating_function_is_a_gap_and_no_finding() {
    // One of the two entries of `empty`, and none of `load`.
    let empty_list = function("fn empty(var xs: [int]) -> void", "");
    let l = lint(harbour(), &empty_list, "");
    assert!(l.gaps.missing.contains(&"empty".to_owned()));
    assert!(l.gaps.missing.contains(&"load".to_owned()));
    assert!(l.findings.is_empty(), "{:?}", l.findings);
    assert!(l.passes(), "{}", l.report());
}

#[test]
fn without_the_annex_there_is_nothing_to_compare_var_with() {
    let s = extract_spec(HARBOUR, &["bell"], &[], &[]).unwrap();
    assert_eq!(s.updating, None);
    let l = lint(s, &function("fn ring(var b: Boat) -> void", ""), "");
    assert!(l.findings.is_empty(), "{:?}", l.findings);
}

// ── Test marks ─────────────────────────────────────────────────────────────

fn marks(l: &Lint) -> Vec<(&str, usize, usize)> {
    l.findings
        .iter()
        .map(|f| match f {
            Finding::TestMarks {
                key,
                marked,
                needed,
            } => (key.as_str(), *marked, *needed),
            Finding::Updating { .. } => panic!("{f}"),
        })
        .collect()
}

#[test]
fn the_functions_of_tests_are_marked_and_no_others() {
    // `rehearse` stands under §26.15 and in the table of §29.6(4), which is
    // one function.
    let rehearse = |marks| function("fn rehearse(plan: str) -> Rehearsal", marks);
    assert!(lint(harbour(), &rehearse("test"), "").passes());
    let l = lint(harbour(), &rehearse(""), "");
    assert_eq!(marks(&l), [("rehearse", 0, 1)]);
    assert!(l.ratchet.passes() && !l.passes());
    assert!(
        l.report().contains(
            "refused by the checks: 1\n    TestMarks: `rehearse` has 0 entries marked `test`, and needs 1\n"
        ),
        "{}",
        l.report()
    );
    // A mark on a function of the chapter, on one of an outside row that is
    // not for tests, and on one that nothing names.
    for line in [
        "fn stow(u: Boat, where: str) -> void",
        "fn flare(colour: str) -> void",
        "fn sail(b: Boat) -> void",
    ] {
        let l = lint(harbour(), &function(line, "test"), "");
        assert_eq!(l.findings.len(), 1, "{line}");
        assert!(
            l.findings[0]
                .to_string()
                .ends_with("has 1 entry marked `test`, and may have none"),
            "{}",
            l.findings[0]
        );
        assert!(!l.passes(), "{line}");
    }
    // A module's function is checked by its key.
    let l = lint(harbour(), "", &function("fn toll() -> void", ""));
    assert_eq!(marks(&l), [("bell.toll", 0, 1)]);
}

#[test]
fn a_key_with_entries_of_both_kinds_is_counted() {
    let ring = |receiver: &str, marks| function(&format!("fn ring(x: {receiver}) -> void"), marks);
    // Three entries, of which the rehearsal's is for tests.
    let library = |a, b, c| {
        format!(
            "{}{}{}",
            ring("Boat", a),
            ring("Beacon", b),
            ring("Rehearsal", c)
        )
    };
    assert!(lint(harbour(), &library("", "", "test"), "").passes());
    let l = lint(harbour(), &library("", "", ""), "");
    assert_eq!(marks(&l), [("ring", 0, 1)]);
    // Two of three entries: the key is a gap, and nothing is said of marks.
    let two = format!("{}{}", ring("Boat", ""), ring("Beacon", ""));
    let l = lint(harbour(), &two, "");
    assert!(l.gaps.missing.contains(&"ring".to_owned()));
    assert!(l.findings.is_empty(), "{:?}", l.findings);
    // A member is checked as a function is: a rehearsal's `lit` is for
    // tests, a beacon's is not.
    let lit = |receiver: &str, marks| function(&format!("fn lit(x: {receiver}) -> bool"), marks);
    let good = format!(
        "{}{}",
        lit("Beacon", "member"),
        lit("Rehearsal", "member test")
    );
    assert!(lint(harbour(), &good, "").passes());
    let bad = format!("{}{}", lit("Beacon", "member"), lit("Rehearsal", "member"));
    let l = lint(harbour(), &bad, "");
    assert_eq!(marks(&l), [(".lit", 0, 1)]);
}

#[test]
fn a_type_needs_no_test_mark() {
    let l = lint(
        harbour(),
        "type Rehearsal\n    kind handle\n    builtin\n",
        "",
    );
    assert!(!l.gaps.missing.contains(&"Rehearsal".to_owned()));
    assert!(l.passes(), "{}", l.report());
}

#[test]
fn expect_has_no_test_mark() {
    let expect = |marks| function("fn expect(cond: bool) -> void", marks);
    assert!(lint(harbour(), &expect(""), "").passes());
    let l = lint(harbour(), &expect("test"), "");
    assert_eq!(marks(&l), [("expect", 1, 0)]);
    assert!(!l.passes());
}

#[test]
fn a_list_of_test_functions_without_expect_fails_the_lint() {
    let fault = "§26.15: it does not name `expect`, the function that needs no `test` mark";
    let without = HARBOUR.replace("`expect`, ", "");
    let s = surface_of(&without);
    assert_eq!(s.reference_faults, set(&[fault]));
    assert!(!lint(s, "", "").passes());
    // The chapter's own text is checked as well.
    let own = |spec: &str| {
        let text = crate::lint::chapter(spec, "26").unwrap();
        extract(text, &["bell"]).reference_faults
    };
    assert_eq!(own(&without), set(&[fault]));
    assert!(own(HARBOUR).is_empty());
    // `expect` elsewhere in the chapter does not do.
    let moved = without.replace("| `b.ring()` |", "| `expect(b)` |");
    assert!(own(&moved).contains(fault));
    // A chapter with no such subsection has nothing to check.
    let none = HARBOUR.replace("### 26.15 Drills", "### 26.14 Drills");
    assert!(own(&none).is_empty());
}

// ── Fixed names ────────────────────────────────────────────────────────────

#[test]
fn no_entry_can_have_a_fixed_name() {
    for name in SPEC_FIXED_NAMES {
        let text = format!(
            "prelude harbour\n{}",
            function(&format!("fn {name}() -> void"), "")
        );
        let error = Library::parse([("harbour.sig", text.as_str())]).unwrap_err();
        let expected = if *name == "_" {
            ManifestErrorKind::InvalidName {
                kind: NameKind::Function,
                found: "_".to_owned(),
            }
        } else {
            ManifestErrorKind::FixedName {
                kind: NameKind::Function,
                name: (*name).to_owned(),
            }
        };
        assert_eq!(error.kind(), &expected);
    }
}

#[test]
fn a_change_of_the_fixed_names_is_found() {
    assert_eq!(check_fixed_names(HARBOUR), Ok(()));
    let renamed = HARBOUR.replace("| `req` |", "| `harbour` |");
    assert_eq!(
        check_fixed_names(&renamed).unwrap_err(),
        "§4.7 lists [\"harbour\"], which the lint does not know, and lacks [\"req\"]"
    );
    let added = HARBOUR.replace("| `req` | two |", "| `req` | two |\n| `quay` | new |");
    assert_eq!(
        check_fixed_names(&added).unwrap_err(),
        "§4.7 lists [\"quay\"], which the lint does not know, and lacks []"
    );
    let other = HARBOUR.replace("| Name | Use |", "| Word | Use |");
    assert!(check_fixed_names(&other).is_err(), "no such table");
    let none = HARBOUR.replace("### 4.7 Fixed", "### 4.8 Fixed");
    assert_eq!(
        check_fixed_names(&none).unwrap_err(),
        "the specification has no §4.7"
    );
}

// ── The gap file ───────────────────────────────────────────────────────────

#[test]
fn a_stale_finding_prints_the_lines_to_delete() {
    let empty = lint(harbour(), "", "");
    let file = gap_file(&empty.gaps.missing);
    assert!(file.starts_with(".colour\n.depth\n.lit\n.name\nBeacon\n"));
    // A task writes the entry of `flare`, the only one of `.colour`, and
    // two of the three of `ring`.
    let written = [
        function("fn flare(colour: str) -> void", ""),
        function("fn colour(b: Beacon) -> str", "member"),
        function("fn ring(b: Boat) -> void", ""),
        function("fn ring(b: Beacon) -> void", ""),
    ]
    .concat();
    let text = format!("prelude harbour\n{written}");
    let library = Library::parse([("harbour.sig", text.as_str())]).unwrap();
    let l = Lint::new(harbour(), &library, &parse_gap_file(&file).unwrap());
    assert!(!l.passes());
    let report = l.report();
    let title = "stale gap-file entries, lines to delete from the gap file: 2\n";
    let (_, printed) = report
        .split_once(title)
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(printed, "    .colour\n    flare\n", "the end of the report");
    // Deleting exactly those lines makes the lint pass.
    let stale: Vec<&str> = printed.lines().map(str::trim_start).collect();
    let kept: String = file
        .split_inclusive('\n')
        .filter(|line| !stale.contains(&line.trim_end()))
        .collect();
    let l = Lint::new(harbour(), &library, &parse_gap_file(&kept).unwrap());
    assert!(l.passes(), "{}", l.report());
}

/// Every test reads the specification: ignored without `--ignored`, and
/// skipped by name in the gate's long job when `RYO_SPEC` is unset.
mod real_specification {
    use super::*;
    use crate::lint::{SPEC_MODULES, SPEC_OUTSIDE, SPEC_REFERENCES};
    use crate::spec_path::spec_path_from;

    fn spec() -> String {
        let path = spec_path_from(std::env::var_os("RYO_SPEC"));
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("reading RYO_SPEC ({}): {e}", path.display()))
    }

    fn surface() -> ChapterSurface {
        extract_spec(&spec(), SPEC_MODULES, SPEC_REFERENCES, SPEC_OUTSIDE).unwrap()
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_fixed_names_are_those_of_section_4_7() {
        assert_eq!(check_fixed_names(&spec()), Ok(()));
    }

    /// The members of a request (§12.7), an upload (§15.5), a date (§26.5),
    /// a test response and a test socket (§29.6).
    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_members_are_exactly_these() {
        assert_eq!(
            surface().members,
            set(&[
                ".method",
                ".path",
                ".host",
                ".scheme",
                ".ip",
                ".id", // §12.7
                ".filename",
                ".media",
                ".size", // §15.5(2)
                ".year",
                ".month",
                ".day", // §26.5
                ".status",
                ".headers",
                ".body", // §29.6(4), the response
            ])
        );
    }

    /// What each outside row needs by itself.
    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_outside_rows_need_these_entries() {
        let s = surface();
        assert!(s.reference_faults.is_empty(), "{:?}", s.reference_faults);
        for (label, keys) in [
            ("11.7", &["atom", "get", "set", "update"][..]),
            ("14.6", &["Field", "Json"]),
            (
                "15.5(2)",
                &[".filename", ".media", ".size", "bytes", "save", "stream"],
            ),
            ("20.6", &["db.open"]),
            ("23.2", &["api_key", "basic", "bearer"]),
            ("25.3", &["env"]),
            ("29.6(3)", &["mail.sent"]),
            (
                "29.6(4)",
                &[
                    ".status",
                    "TestResponse",
                    "TestSocket",
                    "close",
                    "received",
                    "send",
                ],
            ),
        ] {
            let needed = s.required_within(&[label]);
            assert!(needed.values().all(|n| *n == 1), "{label}: {needed:?}");
            assert_eq!(
                needed.into_keys().collect::<BTreeSet<_>>(),
                set(keys),
                "{label}"
            );
        }
        assert_eq!(s.outside.len(), 8);
        // The same as a key of the chapter: no entry on top of its own.
        assert_eq!(s.required()["save"], 1);
        assert_eq!(s.required()["mail.sent"], 1);
    }

    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn the_updating_functions_are_those_of_annex_b_1() {
        assert_eq!(
            surface().updating,
            Some(counts(&[
                ("clear", 2),
                ("extend", 1),
                ("insert", 1),
                ("pop", 1),
                ("push", 1),
                ("remove", 1),
                ("remove_at", 1),
                ("reverse", 1),
                ("sort", 1),
                ("sort_by", 1),
            ]))
        );
    }

    /// Names that come from constructs of the language are never entries.
    #[test]
    #[ignore = "needs RYO_SPEC=<path to the specification>; run with --ignored"]
    fn no_construct_is_read_as_a_name() {
        let names = surface().names();
        for construct in [
            "Deferred", "E.cases", "E.parse", "T.parse", "all", "cases", "one", "parse", "scalar",
        ] {
            assert!(!names.contains(construct), "`{construct}`");
        }
    }
}
