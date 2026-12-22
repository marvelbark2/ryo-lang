//! Tests of the library-surface lint on an invented chapter and manifest
//! (the rules are in the documentation of `crate::lint`).
//! The chapter below is made-up text in the shape of a specification
//! chapter; it is not taken from the specification.

use crate::lint::{
    Gaps, Lint, Reading, Reference, chapter, extract, extract_spec, gap_file, gaps,
    manifest_counts, manifest_names, parse_gap_file, ratchet, section,
};
use ryo_sig::Library;
use std::collections::{BTreeMap, BTreeSet};

const SPEC: &str = r#"# Invented specification

## 25. Before

Outside the chapter: `before.call(x)` and `Before`.

## 26. Invented gadgets

The preamble uses `q.f(a)` and `f(q, a)` as notation only, and `Preamble`.

### 26.1 Kinds

| Type | Meaning | Where |
|---|---|---|
| `Gadget`, `Widget<T>`, and the faults of §9 | Things | §1 |
| `Spring<In, Out>` | Coils | §2 |

### 26.2 Gadgets

`g` is a `Gadget`.

| Function | Result |
|---|---|
| `g.spin()`, `g.stop(force: bool = false)` | `bool`. Throws `Jammed` |
| `g.size`, `g.weight()` | `int` |
| `tune(g, pitch: int = 440) { note => … }` | A `Widget<T>`: whatever `f(x)` gives |
| `gear.turn(n: int)`, `gear.mesh(a, b)` | Effect `motion`. Throw `Stuck`; else `ok(x)` |
| `hush { … }` | Runs quietly |
| `alarm.ring`, `alarm.mute`, each `(volume: int)` | Rings |
| `Gadget.make(kind: str)` | A new gadget |
| `g + h`, `g[i]` | §3 |

### 26.3 Prose

1. **`Widget`** holds a part. `w.fit(into: Gadget)` places it; `"quoted(text)"` is not a call. It is `Shiny` and `Fragile`.
2. When the coil snaps it throws `Snapped`; a bent one is returned, not thrown. Later `Bent` is named without that word.

   | Note | Value |
   |---|---|
   | `ignored.call(x)` | `Ignored` |

### 26.4 Checks

The functions available in `check` bodies are given in §9.9: `verify`, `verify_eq`, `probe.reset` and `freeze`. Outside a check only `verify` may be used.

```text
fenced.call(x)
## not a heading
```

## 27. After

`after.call(x)`
"#;

const MODULES: &[&str] = &["alarm", "gear", "probe", "unused"];

/// Each name with a count of one.
fn ones(names: &[&str]) -> BTreeMap<String, usize> {
    names.iter().map(|n| ((*n).to_owned(), 1)).collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

const GADGETS: &str = "prelude gadgets
fn spin(g: Gadget) -> bool
    effects none
    errors Jammed
    native g_spin
fn stop(g: Gadget, force: bool = false) -> bool
    effects none
    errors Jammed
    native g_stop
fn weight(g: Gadget) -> int
    effects none
    errors none
    native g_weight
fn tune(g: Gadget, pitch: int = 440, body: (int) -> void) -> Widget
    effects none
    errors none
    prelude
fn hush(body: () -> void) -> void
    effects none
    errors none
    prelude
fn Gadget.make(kind: str) -> Gadget
    effects none
    errors none
    native g_make
fn extra_thing() -> void
    effects none
    errors none
    prelude
type Gadget
    kind handle
    native t_gadget
type Widget<T>
    kind handle
    native t_widget
type Jammed
    kind data
    native t_jammed
";

const GEAR: &str = "module std.gear
fn turn(n: int) -> void
    effects none
    errors Stuck
    native gear_turn
";

const ALARM: &str = "module std.alarm
fn ring(volume: int) -> void
    effects none
    errors none
    native alarm_ring
fn loud() -> void
    effects none
    errors none
    native alarm_loud
";

const MISC: &str = "prelude misc
fn verify(c: bool) -> void
    effects none
    errors none
    native misc_verify
type Orphan
    kind handle
    native t_orphan
";

fn fixture_library() -> Library<'static> {
    Library::parse([
        ("gadgets.sig", GADGETS),
        ("gear.sig", GEAR),
        ("alarm.sig", ALARM),
        ("misc.sig", MISC),
    ])
    .unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn the_chapter_runs_from_its_heading_to_the_next_chapter() {
    let c = chapter(SPEC, "26").unwrap();
    assert!(c.starts_with("## 26. Invented gadgets\n"));
    assert!(c.ends_with("```\n\n"), "ends before `## 27.`: {c:?}");
    assert!(
        c.contains("## not a heading"),
        "a fenced `## ` line is not a heading"
    );
    assert!(!c.contains("after.call"));
    assert!(!c.contains("before.call"));
    assert_eq!(
        chapter(SPEC, "25").unwrap().lines().next(),
        Some("## 25. Before")
    );
    assert!(
        chapter(SPEC, "27").unwrap().ends_with("`after.call(x)`\n"),
        "the last chapter runs to the end"
    );
    assert_eq!(
        chapter(SPEC, "2"),
        None,
        "`## 25.` does not start with `## 2.`"
    );
    assert_eq!(chapter(SPEC, "28"), None);
    let crlf = SPEC.replace('\n', "\r\n");
    let c = chapter(&crlf, "26").unwrap();
    assert!(c.starts_with("## 26. Invented gadgets\r\n"));
    assert!(!c.contains("## 27."));
}

#[test]
fn a_heading_must_start_the_line() {
    let spec = "text ## 26. not a heading\n### 26. a section, not a chapter\n";
    assert_eq!(chapter(spec, "26"), None);
}

#[test]
fn the_rules_take_exactly_these_names() {
    let s = extract(chapter(SPEC, "26").unwrap(), MODULES);
    assert_eq!(
        s.types,
        set(&["Gadget", "Jammed", "Snapped", "Spring", "Stuck", "Widget"])
    );
    assert_eq!(
        s.functions,
        set(&[
            "Gadget.make",
            "alarm.mute",
            "alarm.ring",
            "fit",
            "freeze",
            "gear.mesh",
            "gear.turn",
            "hush",
            "probe.reset",
            "spin",
            "stop",
            "tune",
            "verify",
            "verify_eq",
            "weight",
        ])
    );
    assert_eq!(s.members, set(&[".size"]));
    assert_eq!(
        s.other_type_like,
        set(&["Bent", "Fragile", "Ignored", "Shiny"])
    );
    assert_eq!(s.receivers, set(&["g", "w"]));
    assert_eq!(s.modules_used, set(&["alarm", "gear", "probe"]));
    assert_eq!(s.unused_modules, set(&["unused"]));
    assert_eq!(s.unread_tables, set(&["Note"]));
    assert_eq!(s.names().len(), 22);
}

#[test]
fn without_module_names_every_qualifier_is_a_receiver() {
    let s = extract(chapter(SPEC, "26").unwrap(), &[]);
    assert!(s.functions.contains("turn") && s.functions.contains("mesh"));
    assert!(!s.functions.contains("gear.turn"));
    // `alarm.ring` without a call is then a member.
    assert!(s.members.contains(".ring") && !s.functions.contains("alarm.ring"));
    assert!(
        s.functions.contains("Gadget.make"),
        "an upper-case qualifier is a type"
    );
    assert!(s.unused_modules.is_empty());
}

#[test]
fn manifest_keys() {
    let lib = fixture_library();
    assert_eq!(
        manifest_names(&lib),
        set(&[
            "Gadget",
            "Gadget.make",
            "Jammed",
            "Orphan",
            "Widget",
            "alarm.loud",
            "alarm.ring",
            "extra_thing",
            "gear.turn",
            "hush",
            "spin",
            "stop",
            "tune",
            "verify",
            "weight",
        ])
    );
    // A type and a type's function are keyed by their own names; they stand
    // only in a prelude part, never in a module (README section 4).
    let cog = "type Cog\n    kind handle\n    native cog\nfn Cog.new() -> Cog\n    effects none\n    errors none\n    native cog_new\n";
    let in_prelude = format!("prelude gear\n{cog}");
    let m = Library::parse([("gear.sig", in_prelude.as_str())]).unwrap();
    assert_eq!(manifest_names(&m), set(&["Cog", "Cog.new"]));
    let in_module = format!("module std.gear\n{cog}");
    let e = Library::parse([("gear.sig", in_module.as_str())]).unwrap_err();
    assert_eq!(
        e.kind(),
        &ryo_sig::ManifestErrorKind::TypeInModule {
            name: "Cog".to_owned()
        }
    );
}

#[test]
fn gaps_both_ways() {
    let s = extract(chapter(SPEC, "26").unwrap(), MODULES);
    let g = gaps(&s.required(), &manifest_counts(&fixture_library()));
    assert_eq!(
        g.missing,
        strings(&[
            ".size",
            "Snapped",
            "Spring",
            "Stuck",
            "alarm.mute",
            "fit",
            "freeze",
            "gear.mesh",
            "probe.reset",
            "verify_eq",
        ])
    );
    assert_eq!(g.extra, strings(&["Orphan", "alarm.loud", "extra_thing"]));
}

#[test]
fn the_ratchet() {
    let g = gaps(&ones(&["a", "b", "c"]), &ones(&["x"]));
    assert_eq!(g.missing, strings(&["a", "b", "c"]));
    // The file lists exactly the gaps: only the extra fails.
    let r = ratchet(&g, &set(&["a", "b", "c"]));
    assert!(r.new_gaps.is_empty() && r.stale.is_empty());
    assert_eq!(r.extra, strings(&["x"]));
    assert!(!r.passes());
    // A new gap and a stale entry (filled in the manifest, or gone from the
    // chapter: the ratchet cannot tell, and needs not).
    let r = ratchet(&gaps_only(&["a", "c"]), &set(&["a", "b"]));
    assert_eq!(r.new_gaps, strings(&["c"]));
    assert_eq!(r.stale, strings(&["b"]));
    assert!(!r.passes());
    assert!(ratchet(&gaps_only(&[]), &BTreeSet::new()).passes());
}

fn gaps_only(missing: &[&str]) -> Gaps {
    gaps(&ones(missing), &BTreeMap::new())
}

#[test]
fn a_full_run() {
    let chapter_text = chapter(SPEC, "26").unwrap();
    let lib = fixture_library();
    let expected = set(&[
        ".size",
        "Snapped",
        "Spring",
        "Stuck",
        "alarm.mute",
        "fit",
        "freeze",
        "gear.mesh",
        "probe.reset",
        "verify_eq",
    ]);
    let lint = Lint::run(chapter_text, &["alarm", "gear", "probe"], &lib, &expected);
    assert_eq!(
        lint.ratchet.extra,
        strings(&["Orphan", "alarm.loud", "extra_thing"])
    );
    assert!(lint.ratchet.new_gaps.is_empty() && lint.ratchet.stale.is_empty());
    assert!(!lint.passes(), "the extras fail");

    let report = lint.report();
    assert_eq!(
        report,
        Lint::run(chapter_text, &["alarm", "gear", "probe"], &lib, &expected).report()
    );
    let first = report.lines().next().unwrap();
    assert_eq!(
        first,
        "library surface: the chapter names 22 (15 functions, 1 member, 6 types); the manifest names 15"
    );
    assert!(
        report.contains(
            "named by the chapter, missing from the manifest: 10\n    .size\n    Snapped\n"
        )
    );
    assert!(report.contains("in the manifest, not named by the chapter: 3\n    Orphan\n    alarm.loud\n    extra_thing\n"));
    assert!(!report.contains("properties"));
    assert!(report.contains("    other upper-case names: Bent, Fragile, Ignored, Shiny\n"));
    assert!(report.contains("    tables not read (first header cell): Note\n"));
    assert!(report.contains("    module names never used: (none)\n"));
    assert!(report.contains("ratchet: 0 new gaps, 0 stale gap-file entries, 3 extra\n"));

    // An unused module name fails the run even when the ratchet passes.
    let only_gadgets = Library::parse([("gadgets.sig", "prelude gadgets\n")]).unwrap();
    let all = extract(chapter_text, &["alarm", "gear", "probe", "nothing"]).names();
    let lint = Lint::run(
        chapter_text,
        &["alarm", "gear", "probe", "nothing"],
        &only_gadgets,
        &all,
    );
    assert!(lint.ratchet.passes());
    assert!(!lint.passes());
}

#[test]
fn gap_files() {
    assert_eq!(parse_gap_file("").unwrap(), BTreeSet::new());
    assert_eq!(
        parse_gap_file(".b\nA\nB\na.b\nb\n").unwrap(),
        set(&[".b", "A", "B", "a.b", "b"])
    );
    for bad in [
        "b\na\n", "a\n.a\n", "a\na\n", "a\n\nb\n", " a\n", "a b\n", "a", "a\nb",
    ] {
        assert!(parse_gap_file(bad).is_err(), "{bad:?}");
    }
    let names = strings(&["b", "a", "B", "a"]);
    assert_eq!(gap_file(&names), "B\na\nb\n");
    assert_eq!(gap_file(&Vec::<String>::new()), "");
    let round: Vec<String> = parse_gap_file(&gap_file(&names))
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(round, strings(&["B", "a", "b"]));
}

// ── References (the module documentation's "References") ───────────────────

/// An invented specification whose chapter 26 takes names from other
/// sections by citing them.
const KITCHEN: &str = r#"# Invented kitchen specification

## 9. Elsewhere

### 9.4 Mishaps

1. The library declares these mishaps.

   | Mishap | Code |
   |---|---|
   | `Spill` | 1 |
   | `Crack`, `T` | 2 |

### 9.5 Kettles

The kettle boils with `kettle.boil(water: int)` and pours with
`kettle.pour()`; `kettle.lid` is no call, and it throws `Scald`.

| Function | Result |
|---|---|
| `steam(t)` | not prose |

## 26. Invented kitchen

The preamble cites §4.6.

### 26.1 Kinds

| Type | What | Where |
|---|---|---|
| `Pot`, and the mishaps of §9.4 | Things | §9 |

### 26.2 Pots

| Function | Result |
|---|---|
| `p.stir()` | `void` |

The kettle is in §9.5, and the drawer in Annex Z.1. See also §12.3.

### 26.3 Listing

The functions of the drawer are listed: `drawer` and `ladle`.

### 26.10 Later

Nothing here cites §9.4.

## Annex Z. Tables

### Z.1 Drawer

| Call | Effect |
|---|---|
| `d.open()` | opens |
| `d.shut()`, `d.knob` | shuts |
| `Drawer.make(n)` | a drawer |
"#;

const KITCHEN_MODULES: &[&str] = &["drawer", "kettle", "unused"];

const KITCHEN_REFERENCES: &[Reference] = &[
    Reference::new("26.1", "9.4", Reading::Table("Mishap")),
    Reference::new("26.2", "9.5", Reading::Prose),
    Reference::new("26.2", "Z.1", Reading::Table("Call")).leaving_out(&["shut"]),
];

#[test]
fn sections_run_from_their_heading_to_the_next_heading() {
    let s = section(KITCHEN, "9.4").unwrap();
    assert!(s.starts_with("### 9.4 Mishaps\n"));
    assert!(s.ends_with("| 2 |\n\n"), "{s:?}");
    assert!(
        section(KITCHEN, "9.5")
            .unwrap()
            .ends_with("| not prose |\n\n")
    );
    assert!(section(KITCHEN, "Z.1").unwrap().ends_with("| a drawer |\n"));
    assert_eq!(section(KITCHEN, "9"), None, "a chapter is not a section");
    assert_eq!(section(KITCHEN, "9.45"), None);
    let c = chapter(KITCHEN, "26").unwrap();
    assert!(section(c, "26.1").unwrap().starts_with("### 26.1 Kinds\n"));
    assert!(
        section(c, "26.10")
            .unwrap()
            .starts_with("### 26.10 Later\n")
    );
    assert!(!section(c, "26.1").unwrap().contains("Later"));
}

#[test]
fn references_take_in_the_names_of_the_sections_cited() {
    let s = extract_spec(KITCHEN, KITCHEN_MODULES, KITCHEN_REFERENCES, &[]).unwrap();
    assert!(s.reference_faults.is_empty(), "{:?}", s.reference_faults);
    assert_eq!(
        s.types,
        set(&["Crack", "Pot", "Spill"]),
        "`T` names nothing; `Scald` is not read in a cited section (no rule 2)"
    );
    assert_eq!(
        s.functions,
        set(&[
            "Drawer.make",
            "kettle.boil",
            "kettle.pour",
            "ladle",
            "open",
            "stir"
        ]),
        "not `steam` (a table, read as prose), `shut` (left out), `drawer` (a module)"
    );
    let refs: Vec<(&str, Vec<&str>)> = s
        .references
        .iter()
        .map(|(k, v)| (k.as_str(), v.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        refs,
        [
            ("§26.1 -> §9.4", vec!["Crack", "Spill"]),
            ("§26.2 -> Annex Z.1", vec![".knob", "Drawer.make", "open"]),
            ("§26.2 -> §9.5", vec!["kettle.boil", "kettle.pour"]),
        ]
    );
    assert_eq!(s.members, set(&[".knob"]));
    assert_eq!(
        s.citations_not_followed,
        set(&[
            "§26 -> §4.6",
            "§26.1 -> §9",
            "§26.10 -> §9.4",
            "§26.2 -> §12.3"
        ])
    );
    // `kettle` is used only in a cited section, `drawer` only standing alone.
    assert_eq!(s.modules_used, set(&["drawer", "kettle"]));
    assert_eq!(s.unused_modules, set(&["unused"]));
    // Without references the chapter's own text gives only its own names.
    let own = extract(chapter(KITCHEN, "26").unwrap(), KITCHEN_MODULES);
    assert_eq!(own.names(), set(&["Pot", "ladle", "stir"]));
    assert!(own.references.is_empty() && own.citations_not_followed.is_empty());
    assert_eq!(extract_spec("## 25. No chapter 26\n", &[], &[], &[]), None);
}

#[test]
fn a_reference_that_cannot_be_followed_fails_the_lint() {
    for (reference, fault) in [
        (
            Reference::new("26.4", "9.4", Reading::Prose),
            "§26.4 -> §9.4: the chapter has no §26.4",
        ),
        (
            Reference::new("26.3", "9.4", Reading::Prose),
            "§26.3 -> §9.4: §26.3 does not cite §9.4",
        ),
        (
            Reference::new("26.1", "9", Reading::Prose),
            "§26.1 -> §9: the specification has no §9",
        ),
        (
            Reference::new("26.1", "9.4", Reading::Table("Error")),
            "§26.1 -> §9.4: §9.4 has no table whose first header cell is `Error`",
        ),
        (
            Reference::new("26.2", "Z.1", Reading::Prose),
            "§26.2 -> Annex Z.1: Annex Z.1 gives no name",
        ),
        (
            Reference::new("26.2", "9.5", Reading::Prose).leaving_out(&["kettle.fill"]),
            "§26.2 -> §9.5: `kettle.fill` is left out, but §9.5 does not give it",
        ),
    ] {
        let s = extract_spec(KITCHEN, &[], &[reference], &[]).unwrap();
        assert_eq!(s.reference_faults, set(&[fault]), "{reference:?}");
        let empty = Library::parse(std::iter::empty()).unwrap();
        let lint = Lint::new(s.clone(), &empty, &s.names());
        assert!(lint.ratchet.passes() && s.unused_modules.is_empty());
        assert!(!lint.passes(), "{reference:?}");
        assert!(
            lint.report()
                .contains(&format!("reference faults: 1\n    {fault}\n"))
        );
    }
}

#[test]
fn the_report_lists_the_references_followed() {
    let s = extract_spec(KITCHEN, &["drawer", "kettle"], KITCHEN_REFERENCES, &[]).unwrap();
    let empty = Library::parse(std::iter::empty()).unwrap();
    let lint = Lint::new(s.clone(), &empty, &s.names());
    assert!(lint.passes(), "{}", lint.report());
    let report = lint.report();
    assert!(report.contains(
        "references followed: 3\n    §26.1 -> §9.4: Crack, Spill\n    §26.2 -> Annex Z.1: .knob, Drawer.make, open\n    §26.2 -> §9.5: kettle.boil, kettle.pour\nreference faults: 0\n"
    ));
    assert!(report.contains(
        "    citations not followed: §26 -> §4.6, §26.1 -> §9, §26.10 -> §9.4, §26.2 -> §12.3\n"
    ));
}

// ── Overloads (the module documentation's "Overloads") ─────────────────────

/// An invented specification in which one name stands for several
/// functions.
const WORKSHOP: &str = r#"# Invented workshop specification

## 9. Elsewhere

### 9.1 Growing

| Function | Result |
|---|---|
| `xs.size()`, `xs.grow(n)` | repeated here |

## 26. Invented workshop

### 26.1 Kinds

| Type | What |
|---|---|
| `Bolt`, `Nut` | Parts |

### 26.2 Lists

`xs` is a list and `m` a map; growing is in §9.1.

| Function | Result |
|---|---|
| `xs.size()`, `m.size()` | `int` |
| `xs.trim(n)` | the first `n` |
| `smallest(a, b)`, `xs.smallest()` | the least. Throws `Worn` |

### 26.3 Words

| Function | Result |
|---|---|
| `w.size()`, `w.trim(n)` | text |
| `shop.cut(x)` | Throws `Worn` |

### 26.4 Belts

| Function | Result |
|---|---|
| `w.trim(n)` | for a belt, a new belt |
| `shop.cut(y)` | again |

### 26.10 Later

| Function | Result |
|---|---|
| `polish(x)` | shines |
"#;

const WORKSHOP_REFERENCES: &[Reference] =
    &[Reference::new("26.2", "9.1", Reading::Table("Function"))];

const WORKSHOP_PRELUDE: &str = "prelude parts
type Bolt
    kind handle
    native parts_bolt
error Worn(part: str) -> 500
fn size<T>(xs: [T]) -> int
    effects none
    errors none
    native parts_size_list
fn size<K, V>(m: map<K, V>) -> int
    effects none
    errors none
    native parts_size_map
fn trim<T>(xs: [T], n: int) -> [T]
    effects none
    errors none
    native parts_trim_list
fn smallest<T>(xs: [T]) -> T?
    effects none
    errors Worn
    native parts_smallest_list
fn smallest<T>(a: T, b: T) -> T
    effects none
    errors Worn
    native parts_smallest
fn grow<T>(xs: [T], n: int) -> [T]
    effects none
    errors none
    native parts_grow
fn polish(x: int) -> int
    effects none
    errors none
    native parts_polish
";

const WORKSHOP_SHOP: &str = "module std.shop
fn cut(x: int) -> int
    effects none
    errors Worn
    native shop_cut
";

fn workshop() -> (crate::lint::ChapterSurface, Library<'static>) {
    let s = extract_spec(WORKSHOP, &["shop"], WORKSHOP_REFERENCES, &[]).unwrap();
    assert!(s.reference_faults.is_empty(), "{:?}", s.reference_faults);
    let lib = Library::parse([("parts.sig", WORKSHOP_PRELUDE), ("shop.sig", WORKSHOP_SHOP)])
        .unwrap_or_else(|e| panic!("{e}"));
    (s, lib)
}

fn counts(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
    pairs.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
}

#[test]
fn each_key_records_its_subsections_and_receivers() {
    let (s, _) = workshop();
    let places =
        |key: &str| -> Vec<String> { s.occurrences[key].iter().map(|o| o.label()).collect() };
    assert_eq!(places("size"), ["§26.2 m", "§26.2 xs", "§26.3 w"]);
    assert_eq!(places("trim"), ["§26.2 xs", "§26.3 w", "§26.4 w"]);
    // `smallest(a, b)` stands in the third row of §26.2's table.
    assert_eq!(places("smallest"), ["§26.2 table 1 row 3", "§26.2 xs"]);
    assert_eq!(places("Worn"), ["§26.2", "§26.3"]);
    assert_eq!(places("shop.cut"), ["§26.3", "§26.4"]);
    assert_eq!(places("Nut"), ["§26.1"]);
    // A name taken in through a reference is an occurrence of the citing
    // subsection; the cited section's `xs.size()` repeats the chapter's.
    assert_eq!(places("grow"), ["§26.2 xs"]);
    assert_eq!(
        s.occurrences.keys().cloned().collect::<BTreeSet<_>>(),
        s.names(),
        "every key has its occurrences"
    );
    assert_eq!(s.sections(), ["26.1", "26.2", "26.3", "26.4", "26.10"]);
}

#[test]
fn a_key_needs_an_entry_for_each_receiver_in_each_subsection() {
    let (s, _) = workshop();
    assert_eq!(
        s.required(),
        counts(&[
            ("Bolt", 1),
            ("Nut", 1),
            ("Worn", 1),
            ("grow", 1),
            ("polish", 1),
            ("shop.cut", 1),
            // xs and m in §26.2, w in §26.3.
            ("size", 3),
            // Called without a receiver once, on xs once.
            ("smallest", 2),
            // w in §26.3 and again in §26.4: two functions.
            ("trim", 3),
        ])
    );
    assert_eq!(
        s.required_within(&["26.2"]),
        counts(&[
            ("Worn", 1),
            ("grow", 1),
            ("size", 2),
            ("smallest", 2),
            ("trim", 1)
        ])
    );
    assert_eq!(
        s.required_within(&["26.3", "26.4"]),
        counts(&[("Worn", 1), ("shop.cut", 1), ("size", 1), ("trim", 2)])
    );
    assert!(s.required_within(&["26.9"]).is_empty());
}

#[test]
fn too_few_overloads_are_a_gap_and_subsections_are_checked_alone() {
    let (s, lib) = workshop();
    assert_eq!(
        manifest_counts(&lib),
        counts(&[
            ("Bolt", 1),
            ("Worn", 1),
            ("grow", 1),
            ("polish", 1),
            ("shop.cut", 1),
            ("size", 2),
            ("smallest", 2),
            ("trim", 1),
        ])
    );
    let lint = Lint::new(s, &lib, &set(&["Nut", "size", "trim"]));
    assert_eq!(
        lint.gaps.missing,
        strings(&["Nut", "size", "trim"]),
        "`size` has 2 entries of 3, `trim` 1 of 3"
    );
    assert!(lint.gaps.extra.is_empty());
    assert!(lint.passes(), "{}", lint.report());
    // A subsection is complete when the entries cover its own occurrences.
    assert!(lint.gaps_within(&["26.2"]).is_empty());
    assert!(lint.gaps_within(&["26.3"]).is_empty());
    assert_eq!(lint.gaps_within(&["26.1"]), strings(&["Nut"]));
    assert_eq!(lint.gaps_within(&["26.3", "26.4"]), strings(&["trim"]));
    assert_eq!(
        lint.gaps_within(&["26.1", "26.2", "26.3", "26.4", "26.10"]),
        lint.gaps.missing
    );
    // Filling an overload in, without changing the gap file, leaves a
    // stale gap-file entry; dropping one adds a new gap.
    let more = WORKSHOP_PRELUDE.to_owned()
        + "fn size(w: str) -> int\n    effects none\n    errors none\n    native parts_size_str\n";
    let lib = Library::parse([("parts.sig", more.as_str()), ("shop.sig", WORKSHOP_SHOP)])
        .unwrap_or_else(|e| panic!("{e}"));
    let lint = Lint::new(workshop().0, &lib, &set(&["Nut", "size", "trim"]));
    assert_eq!(lint.ratchet.stale, strings(&["size"]));
    let fewer = WORKSHOP_PRELUDE.replace(
        "fn smallest<T>(a: T, b: T) -> T\n    effects none\n    errors Worn\n    native parts_smallest\n",
        "",
    );
    let lib = Library::parse([("parts.sig", fewer.as_str()), ("shop.sig", WORKSHOP_SHOP)])
        .unwrap_or_else(|e| panic!("{e}"));
    let lint = Lint::new(workshop().0, &lib, &set(&["Nut", "size", "trim"]));
    assert_eq!(lint.ratchet.new_gaps, strings(&["smallest"]));
    assert_eq!(lint.gaps_within(&["26.2"]), strings(&["smallest"]));
}

#[test]
fn the_report_lists_overloads_and_gaps_by_subsection() {
    let (s, lib) = workshop();
    let report = Lint::new(s, &lib, &set(&["Nut", "size", "trim"])).report();
    assert!(
        report.contains(
            "keys that need more than one entry (entries in the manifest of entries needed): 3\n    size: 2 of 3 (§26.2 m, §26.2 xs, §26.3 w)\n    smallest: 2 of 2 (§26.2 table 1 row 3, §26.2 xs)\n    trim: 1 of 3 (§26.2 xs, §26.3 w, §26.4 w)\n"
        ),
        "{report}"
    );
    // Each subsection alone: §26.4's `w.trim` is covered by the one `trim`
    // entry, as §26.3's is; only the two together lack one (above).
    assert!(
        report.contains(
            "gaps by subsection: 5\n    §26.1: Nut\n    §26.2: (none)\n    §26.3: (none)\n    §26.4: (none)\n    §26.10: (none)\n"
        ),
        "{report}"
    );
}

// ── Rows (the module documentation's "Overloads") ───────────────────────────

/// An invented specification in which functions of the prelude are written
/// without a receiver in several rows.
const FORGE: &str = r#"# Invented forge specification

## 9. Elsewhere

### 9.3 Shaping

| Function | Result |
|---|---|
| `bend(bar: Bar)` | a bent bar |
| `bend(wire: Wire)` | a bent wire |
| `quench(x)` | cooled |

## 26. Invented forge

### 26.1 Kinds

| Type | What |
|---|---|
| `Bar` | Stock |
| `Bar` | Stock, again |

### 26.2 Heat

The shaping functions are in §9.3.

| Function | Result |
|---|---|
| `heat(b: Bar)` | hot |
| `heat(w: Wire)` | a hot wire |
| `heat(p: Plate)` | a hot plate |
| `quench(x)` | written here and in §9.3 |
| `anvil.strike(b: Bar)` | struck |
| `anvil.strike(w: Wire)` | struck again |
| `Bar.cast(n: int)` | a bar |
| `Bar.cast(s: str)` | a bar from text |

`temper(x)` and `heat(x)` are named in prose too.

### 26.3 Cool

| Function | Result |
|---|---|
| `heat(c: Coal)` | again, in another table |
| `x.rest()`, `rest(x)` | rested |
"#;

#[test]
fn a_prelude_function_needs_an_entry_for_each_row_of_one_table() {
    let s = extract_spec(
        FORGE,
        &["anvil"],
        &[Reference::new("26.2", "9.3", Reading::Table("Function"))],
        &[],
    )
    .unwrap();
    assert!(s.reference_faults.is_empty(), "{:?}", s.reference_faults);
    assert_eq!(
        s.required(),
        counts(&[
            // A type, a module's function and a type's function: one each,
            // however many rows name them.
            ("Bar", 1),
            ("Bar.cast", 1),
            ("anvil.strike", 1),
            // Two rows of the cited table.
            ("bend", 2),
            // Three rows of §26.2's table; the row of §26.3's table and the
            // prose add none.
            ("heat", 3),
            // A row of the chapter's table and one of the cited table: one
            // function, not two.
            ("quench", 1),
            // Called on `x`, and named without a receiver in a row.
            ("rest", 2),
            ("temper", 1),
        ])
    );
    assert_eq!(
        s.required_within(&["26.3"]),
        counts(&[("heat", 1), ("rest", 2)])
    );
    let places =
        |key: &str| -> Vec<String> { s.occurrences[key].iter().map(|o| o.label()).collect() };
    assert_eq!(
        places("heat"),
        [
            "§26.2",
            "§26.2 table 1 row 1",
            "§26.2 table 1 row 2",
            "§26.2 table 1 row 3",
            "§26.3 table 1 row 1",
        ]
    );
    assert_eq!(
        places("bend"),
        ["§26.2 (§9.3 table 1 row 1)", "§26.2 (§9.3 table 1 row 2)"]
    );
    assert_eq!(
        places("quench"),
        ["§26.2 table 1 row 4", "§26.2 (§9.3 table 1 row 3)"]
    );
    assert_eq!(places("anvil.strike"), ["§26.2"]);
    assert_eq!(places("Bar.cast"), ["§26.2"]);
    assert_eq!(places("Bar"), ["§26.1"]);

    // Two entries for `heat` leave it a gap; three fill it.
    let entries = |n: usize| -> String {
        let mut text = "prelude forge\n".to_owned();
        for i in 0..n {
            text += &format!(
                "fn heat(x{i}: int) -> int\n    effects none\n    errors none\n    native forge_heat_{i}\n"
            );
        }
        text
    };
    for (n, gap) in [(2, true), (3, false)] {
        let text = entries(n);
        let lib = Library::parse([("forge.sig", text.as_str())]).unwrap();
        let lint = Lint::new(s.clone(), &lib, &BTreeSet::new());
        assert_eq!(
            lint.gaps.missing.contains(&"heat".to_owned()),
            gap,
            "{n} entries"
        );
    }
}
