//! Tests of the library-surface lint on an invented chapter and manifest
//! (the rules are in the documentation of `ryo_std::manifest::surface`).
//! The chapter below is made-up text in the shape of a specification
//! chapter; it is not taken from the specification.

use ryo_std::manifest::Library;
use ryo_std::manifest::surface::{
    Gaps, Lint, chapter, extract, gap_file, gaps, manifest_names, parse_gap_file, ratchet,
};
use std::collections::BTreeSet;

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
    native t_gadget
type Widget<T>
    native t_widget
type Jammed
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
    assert_eq!(s.properties, set(&["g.size"]));
    assert_eq!(
        s.other_type_like,
        set(&["Bent", "Fragile", "Ignored", "Shiny"])
    );
    assert_eq!(s.receivers, set(&["g", "w"]));
    assert_eq!(s.modules_used, set(&["alarm", "gear", "probe"]));
    assert_eq!(s.unused_modules, set(&["unused"]));
    assert_eq!(s.unread_tables, set(&["Note"]));
    assert_eq!(s.names().len(), 21);
}

#[test]
fn without_module_names_every_qualifier_is_a_receiver() {
    let s = extract(chapter(SPEC, "26").unwrap(), &[]);
    assert!(s.functions.contains("turn") && s.functions.contains("mesh"));
    assert!(!s.functions.contains("gear.turn"));
    // `alarm.ring` without a call is then a property.
    assert!(s.properties.contains("alarm.ring"));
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
    // A type and a type's function keep their own name in a module too.
    let m = Library::parse([(
        "gear.sig",
        "module std.gear\ntype Cog\n    native cog\nfn Cog.new() -> Cog\n    effects none\n    errors none\n    native cog_new\n",
    )])
    .unwrap();
    assert_eq!(manifest_names(&m), set(&["Cog", "Cog.new"]));
}

#[test]
fn gaps_both_ways() {
    let s = extract(chapter(SPEC, "26").unwrap(), MODULES);
    let g = gaps(&s.names(), &manifest_names(&fixture_library()));
    assert_eq!(
        g.missing,
        strings(&[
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
    let g = gaps(&set(&["a", "b", "c"]), &set(&["x"]));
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
    gaps(&set(missing), &BTreeSet::new())
}

#[test]
fn a_full_run() {
    let chapter_text = chapter(SPEC, "26").unwrap();
    let lib = fixture_library();
    let expected = set(&[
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
        "library surface: the chapter names 21 (15 functions, 6 types); the manifest names 15"
    );
    assert!(report.contains("named by the chapter, missing from the manifest: 9\n    Snapped\n"));
    assert!(report.contains("in the manifest, not named by the chapter: 3\n    Orphan\n    alarm.loud\n    extra_thing\n"));
    assert!(report.contains("    properties: g.size\n"));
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
        parse_gap_file("A\nB\na.b\nb\n").unwrap(),
        set(&["A", "B", "a.b", "b"])
    );
    for bad in ["b\na\n", "a\na\n", "a\n\nb\n", " a\n", "a b\n", "a", "a\nb"] {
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
