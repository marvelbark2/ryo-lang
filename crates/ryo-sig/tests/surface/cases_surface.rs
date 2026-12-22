//! Case-writer tests (T-SL-01) of the library-surface lint on an invented
//! chapter and an invented manifest: exactly the expected gaps, both ways,
//! and the ratchet against a gap file. The keys are those of
//! `std/sig/README.md` section 12; the reading rules are those documented in
//! `crate::lint`. Nothing below is taken from the
//! specification.
//!
//! Corrected by the implementer after the second review, which made a
//! module hold functions only (README section 4): `fn Fruit.peel` moved from
//! the module `orchard` to the prelude part `food`. Its key, and every
//! expected name and gap, are unchanged. Corrected again when members came
//! to count (D-48): the chapter's `t.height` is the member key `.height`.

use crate::lint::{Lint, chapter, extract, gap_file, manifest_names, parse_gap_file};
use ryo_sig::Library;
use std::collections::BTreeSet;

const DOC: &str = r#"# An invented document

## 12. Elsewhere

`outside.call(x)` and `Outside` are in another chapter.

## 26. An invented orchard library

The preamble uses `q.f(a)` and `Preamble` as notation only.

### 26.1 Kinds

| Type | What | Where |
|---|---|---|
| `Tree`, `Basket<T>` | Things | §1 |
| `Fruit` | Food | §2 |

### 26.2 Trees

`t` is a `Tree`.

| Function | Result |
|---|---|
| `t.prune()`, `t.water(litres: int = 2)` | `void`. Throws `Drowned` |
| `t.height` | `int` |
| `harvest(t, ripe: bool = true) { f => … }` | A `Basket<T>`: what `pack(x)` gives |
| `orchard.plant(kind: str)`, `orchard.fence("gate(open)")` | A `Tree` |
| `rest { … }` | Waits |
| `Tree.graft(a: Tree, b: Tree)` | A new tree |

### 26.3 Prose

`Fruit.peel(f)` peels. If the bark is wet it throws `Rotten`; otherwise `shake(t)` does nothing.

The functions for grading are: `grade` and `orchard.weigh`.

```ryo
fenced.call(x)
```

## 27. After

`after.call()` and `After`.
"#;

const MODULES: &[&str] = &["orchard"];

/// Prelude part: some of the chapter's names, and two it does not have.
const TREES: &str = "prelude trees
type Tree
    kind handle
    native trees_tree
type Ladder
    kind handle
    native trees_ladder
fn prune(t: Tree) -> void
    effects none
    errors none
    native trees_prune
fn water(t: Tree, litres: int = 2) -> void
    effects none
    errors Drowned
    native trees_water
fn harvest<T>(t: Tree, ripe: bool = true, pick: (Fruit) -> T) -> Basket<T>
    effects none
    errors none
    native trees_harvest
fn Tree.graft(a: Tree, b: Tree) -> Tree
    effects none
    errors none
    native trees_graft
fn shake(t: Tree) -> void
    effects none
    errors none
    prelude
fn climb(t: Tree) -> void
    effects none
    errors none
    prelude
";

/// Module: `rest` here is `orchard.rest`, not the prelude's `rest`.
const ORCHARD: &str = "module std.orchard
fn plant(kind: str) -> Tree
    effects none
    errors none
    native orchard_plant
fn weigh(f: Fruit) -> decimal
    effects none
    errors none
    native orchard_weigh
fn dig() -> void
    effects none
    errors none
    native orchard_dig
fn rest(body: () -> void) -> void
    effects none
    errors none
    native orchard_rest
";

/// Prelude part: types, and a type's function, keyed by their names.
const FOOD: &str = "prelude food
type Fruit
    kind data
    native food_fruit
type Drowned
    kind data
    native food_drowned
fn Fruit.peel(f: Fruit) -> Fruit
    effects none
    errors none
    native orchard_peel
";

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn library() -> Library<'static> {
    Library::parse([
        ("trees.sig", TREES),
        ("orchard.sig", ORCHARD),
        ("food.sig", FOOD),
    ])
    .unwrap_or_else(|e| panic!("{e}"))
}

fn chapter_26() -> &'static str {
    chapter(DOC, "26").expect("chapter 26")
}

#[test]
fn the_chapter_is_cut_at_its_heading_and_the_next() {
    let c = chapter_26();
    assert!(c.starts_with("## 26. An invented orchard library\n"));
    assert!(!c.contains("outside.call") && !c.contains("after.call"));
    assert!(c.contains("fenced.call"));
    assert_eq!(chapter(DOC, "2"), None);
    assert_eq!(chapter(DOC, "13"), None);
}

#[test]
fn the_chapter_names_exactly_these_functions_and_types() {
    let s = extract(chapter_26(), MODULES);
    assert_eq!(
        s.types,
        set(&["Basket", "Drowned", "Fruit", "Rotten", "Tree"]),
        "the Type table and the errors after `throws`"
    );
    assert_eq!(
        s.functions,
        set(&[
            "Fruit.peel",
            "Tree.graft",
            "grade",
            "harvest",
            "orchard.fence",
            "orchard.plant",
            "orchard.weigh",
            "prune",
            "rest",
            "shake",
            "water",
        ]),
        "not `q.f`, `pack`, `gate`, `fenced.call`, `outside.call`, `after.call`"
    );
    assert_eq!(s.members, set(&[".height"]));
    assert_eq!(s.modules_used, set(&["orchard"]));
    assert!(s.unused_modules.is_empty());
}

#[test]
fn the_manifest_keys_follow_readme_section_12() {
    assert_eq!(
        manifest_names(&library()),
        set(&[
            "Drowned",
            "Fruit",
            "Fruit.peel",
            "Ladder",
            "Tree",
            "Tree.graft",
            "climb",
            "harvest",
            "orchard.dig",
            "orchard.plant",
            "orchard.rest",
            "orchard.weigh",
            "prune",
            "shake",
            "water",
        ])
    );
}

#[test]
fn the_lint_reports_exactly_the_gaps_both_ways() {
    let lint = Lint::run(chapter_26(), MODULES, &library(), &BTreeSet::new());
    assert_eq!(
        lint.gaps.missing,
        strings(&[
            ".height",
            "Basket",
            "Rotten",
            "grade",
            "orchard.fence",
            "rest"
        ])
    );
    assert_eq!(
        lint.gaps.extra,
        strings(&["Ladder", "climb", "orchard.dig", "orchard.rest"])
    );
    assert!(!lint.passes());
    // The report lists every gap, both ways.
    let report = lint.report();
    for name in lint.gaps.missing.iter().chain(&lint.gaps.extra) {
        assert!(
            report.lines().any(|l| l.trim() == name),
            "`{name}` in the report:\n{report}"
        );
    }
    assert_eq!(report, lint.report(), "deterministic");
}

#[test]
fn the_ratchet_rejects_new_gaps_stale_entries_and_extras() {
    let expected = set(&["Basket", "Rotten", "grade", "older"]);
    let lint = Lint::run(chapter_26(), MODULES, &library(), &expected);
    assert_eq!(
        lint.ratchet.new_gaps,
        strings(&[".height", "orchard.fence", "rest"])
    );
    assert_eq!(lint.ratchet.stale, strings(&["older"]));
    assert_eq!(
        lint.ratchet.extra,
        strings(&["Ladder", "climb", "orchard.dig", "orchard.rest"])
    );
    assert!(!lint.ratchet.passes());
}

#[test]
fn a_manifest_that_matches_the_gap_file_and_has_no_extra_passes() {
    let trees = TREES
        .replace(
            "type Ladder\n    kind handle\n    native trees_ladder\n",
            "",
        )
        .replace(
            "fn climb(t: Tree) -> void\n    effects none\n    errors none\n    prelude\n",
            "",
        );
    let orchard = ORCHARD
        .replace(
            "fn dig() -> void\n    effects none\n    errors none\n    native orchard_dig\n",
            "",
        )
        .replace(
            "fn rest(body: () -> void) -> void\n    effects none\n    errors none\n    native orchard_rest\n",
            "",
        );
    let lib = Library::parse([
        ("trees.sig", trees.as_str()),
        ("orchard.sig", orchard.as_str()),
        ("food.sig", FOOD),
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    let file = gap_file(&strings(&[
        "rest",
        "Basket",
        "orchard.fence",
        ".height",
        "grade",
        "Rotten",
    ]));
    assert_eq!(
        file,
        ".height\nBasket\nRotten\ngrade\norchard.fence\nrest\n"
    );
    let expected = parse_gap_file(&file).unwrap();
    let lint = Lint::run(chapter_26(), MODULES, &lib, &expected);
    assert!(lint.gaps.extra.is_empty(), "{:?}", lint.gaps.extra);
    assert!(lint.passes(), "{}", lint.report());
}

#[test]
fn a_module_name_the_chapter_never_uses_fails_the_lint() {
    let lint = Lint::run(
        chapter_26(),
        &["orchard", "cellar"],
        &library(),
        &BTreeSet::new(),
    );
    assert_eq!(lint.surface.unused_modules, set(&["cellar"]));
    assert!(!lint.passes());
}

#[test]
fn the_gap_file_is_sorted_one_name_per_line() {
    assert_eq!(parse_gap_file("").unwrap(), BTreeSet::new());
    assert_eq!(parse_gap_file("A\nb\n").unwrap(), set(&["A", "b"]));
    for bad in ["b\na\n", "a\na\n", "a", "a b\n", " a\n", "\n", "a\n\nb\n"] {
        assert!(parse_gap_file(bad).is_err(), "{bad:?}");
    }
}
