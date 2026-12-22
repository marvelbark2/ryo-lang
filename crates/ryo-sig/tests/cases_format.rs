//! Case-writer tests (T-SL-01) of one manifest file: the round trip of the
//! sample and of invented fixture modules, and the rejection of each fault
//! with its kind, file, line and column.
//!
//! Expectations come from `std/sig/README.md` (sections 2 to 11), the closed
//! effect set of §10.2, the name grammar of §2.4 and the signature shape of
//! §3.3 and §3.4. Every module, function and type name below is invented.
//!
//! Corrected by the implementer after the second review, which made a
//! module hold functions only (README section 4) and a type with a
//! definition `prelude` only (README section 6): the orchard fixture's type
//! function and types moved, unchanged but for `Tree`'s implementation line,
//! to the prelude fixture `grove.sig`, and its assertions moved with them;
//! the sample's type moved to `fixtures/sample/parcels.sig`; and the type
//! entries whose subject is their detail line stand in a prelude part (`P`)
//! instead of a module. Every expected kind, line and column is unchanged.
//!
//! Extended in the fix round that settled the contract (D-45): the parameter
//! split and the library-only forms, the two sorts of type entries, marks,
//! kinds, doc blocks and the order of the checks, one case for each cause
//! README section 9 names. The cases that the older grammar accepted were
//! changed to the new one.

use ryo_sig::{
    Definition, Detail, DuplicateKind, Effect, Effects, Entry, Function, Implementation, Kind,
    ManifestError, ManifestErrorKind as K, Mark, Module, NameKind, Namespace, ParamForm, Type,
    parse,
};

const SAMPLE_HTTP: &str = include_str!("fixtures/sample/http.sig");
const SAMPLE_IDENTITY: &str = include_str!("fixtures/sample/identity.sig");
const SAMPLE_PARCELS: &str = include_str!("fixtures/sample/parcels.sig");
const ORCHARD: &str = include_str!("cases_fixtures/orchard.sig");
const GROVE: &str = include_str!("cases_fixtures/grove.sig");
const GARDEN: &str = include_str!("cases_fixtures/garden.sig");
const EMPTY: &str = include_str!("cases_fixtures/empty.sig");
const LOOM: &str = include_str!("fixtures/forms/loom.sig");

/// The effects of §10.2, in the order of its table.
const EFFECTS_10_2: [&str; 14] = [
    "db.read",
    "db.write",
    "emit",
    "publish",
    "net.read",
    "net.idem",
    "net.write",
    "state.read",
    "state.write",
    "time",
    "fs.read",
    "fs.write",
    "sh",
    "env",
];

const H: &str = "module std.orchard\n";
/// A header of a prelude part, where a type entry may stand.
const P: &str = "prelude orchard\n";

fn ok<'a>(text: &'a str) -> Module<'a> {
    parse("orchard.sig", text).unwrap_or_else(|e| panic!("rejected: {e}\n{text}"))
}

fn fault(text: &str) -> ManifestError {
    match parse("orchard.sig", text) {
        Ok(m) => panic!("accepted:\n{text}\nas {m:?}"),
        Err(e) => e,
    }
}

/// Asserts the fault's place, in the error and in its display.
#[track_caller]
fn at(e: &ManifestError, line: u32, column: u32) {
    assert_eq!(
        (e.file(), e.line(), e.column()),
        ("orchard.sig", line, column),
        "{e}"
    );
    let prefix = format!("orchard.sig:{line}:{column}: ");
    let shown = e.to_string();
    assert!(
        shown.starts_with(&prefix) && shown.len() > prefix.len(),
        "displayed as `file:line:column: message`: {shown}"
    );
}

/// A function entry with the given detail lines after `fn pick() -> int`.
fn pick(details: &str) -> String {
    format!("{H}fn pick() -> int\n{details}")
}

fn functions<'m, 'a>(m: &'m Module<'a>) -> Vec<&'m ryo_sig::Function<'a>> {
    m.functions().collect()
}

// ── Round trip (README §10) ─────────────────────────────────────────────────

#[test]
fn the_sample_and_the_fixtures_print_back_byte_for_byte() {
    for (name, text) in [
        ("http.sig", SAMPLE_HTTP),
        ("identity.sig", SAMPLE_IDENTITY),
        ("parcels.sig", SAMPLE_PARCELS),
        ("orchard.sig", ORCHARD),
        ("grove.sig", GROVE),
        ("garden.sig", GARDEN),
        ("empty.sig", EMPTY),
        ("loom.sig", LOOM),
    ] {
        let m = parse(name, text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.to_string(), text, "{name} prints back exactly");
        let again = m.to_string();
        let m2 = parse(name, &again).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            m2.to_string(),
            text,
            "{name}: print, parse, print is stable"
        );
        assert_eq!(m2.entries().len(), m.entries().len());
    }
}

#[test]
fn crlf_files_are_read_like_lf_files_and_print_with_lf() {
    for (name, text) in [
        ("orchard.sig", ORCHARD),
        ("grove.sig", GROVE),
        ("garden.sig", GARDEN),
        ("empty.sig", EMPTY),
        ("loom.sig", LOOM),
    ] {
        let crlf = text.replace('\n', "\r\n");
        let lf = parse(name, text).unwrap_or_else(|e| panic!("{e}"));
        let m = parse(name, &crlf).unwrap_or_else(|e| panic!("{name} with CRLF: {e}"));
        assert_eq!(m.to_string(), text, "{name}: CRLF prints with LF only");
        assert_eq!(m.namespace(), lf.namespace());
        let a: Vec<String> = m.entries().iter().map(ToString::to_string).collect();
        let b: Vec<String> = lf.entries().iter().map(ToString::to_string).collect();
        assert_eq!(a, b, "{name}: the same entries");
    }
}

#[test]
fn the_orchard_fixture_is_read_completely() {
    let m = ok(ORCHARD);
    assert_eq!(
        m.namespace(),
        Namespace::Module {
            path: "std.orchard"
        }
    );
    assert_eq!(m.namespace().file_stem(), "orchard");
    assert_eq!(&m.text()[m.namespace_range().to_usize()], "std.orchard");
    assert!(m.leading().starts_with("# Invented fixture"));
    assert!(m.trailing().contains("# Trailing comment."));

    let fns = functions(&m);
    let names: Vec<&str> = fns.iter().map(|f| f.full_name()).collect();
    assert_eq!(names, ["pick", "label", "first", "rest"]);
    assert_eq!(m.types().count(), 0, "a module holds functions only");

    let pick = fns[0];
    assert_eq!(pick.name(), "pick");
    assert_eq!(pick.owner(), None);
    assert_eq!(pick.signature(), "(tree: Tree, count: int = 1) -> [Fruit]");
    assert_eq!(
        pick.effects().iter().collect::<Vec<_>>(),
        [Effect::DbRead, Effect::Time]
    );
    assert_eq!(
        pick.errors().iter().collect::<Vec<_>>(),
        ["Bruised", "Fallen10", "Fallen2"],
        "byte order: `Fallen10` sorts before `Fallen2`"
    );
    assert_eq!(
        pick.implementation(),
        Implementation::Native {
            symbol: "orchard_pick"
        }
    );
    assert!(pick.leading().contains("# Picking."));

    let label = fns[1];
    assert_eq!(
        label.signature(),
        "(tree: Tree, text: str = \"# not a comment {x} ü\") -> str",
        "a `#` inside a signature is text"
    );
    assert_eq!(label.effects(), Effects::NONE);
    assert!(label.errors().is_empty());
    assert_eq!(label.implementation(), Implementation::Prelude);

    let first = fns[2];
    assert_eq!(first.signature(), "<T>(rows: [T], keep: (T) -> bool) -> T?");

    let rest = fns[3];
    assert_eq!(
        rest.signature(),
        "() -> void",
        "README §5: the result is always written"
    );

    // The orchard's types and type function, in the prelude part `grove`.
    let m = ok(GROVE);
    assert_eq!(m.namespace(), Namespace::Prelude { label: "grove" });
    assert!(m.trailing().contains("# Trailing comment."));
    let fns = functions(&m);
    let names: Vec<&str> = fns.iter().map(|f| f.full_name()).collect();
    assert_eq!(names, ["Tree.plant"]);
    let plant = fns[0];
    assert_eq!(plant.owner(), Some("Tree"));
    assert_eq!(plant.name(), "plant");
    assert_eq!(plant.effects().len(), 14, "every effect of §10.2");
    assert_eq!(
        plant.effects().iter().map(Effect::name).collect::<Vec<_>>(),
        EFFECTS_10_2
    );

    let types: Vec<_> = m.types().collect();
    let tnames: Vec<&str> = types.iter().map(|t| t.name()).collect();
    assert_eq!(tnames, ["Tree", "Basket", "Fruit"]);
    assert_eq!(
        types[0].declaration(),
        "type Tree = { kind: str, age: int(0..), fruit: [Fruit]? }"
    );
    assert_eq!(types[0].definition(), Definition::Alias);
    assert!(types[0].params().is_empty());
    assert_eq!(types[0].implementation(), None, "README §3: a definition");
    assert_eq!(types[1].params().iter().collect::<Vec<_>>(), ["T", "Size"]);
    assert_eq!(
        types[1].definition(),
        Definition::Opaque(Kind::Data { encodable: true })
    );
    assert_eq!(
        types[1].implementation(),
        Some(Implementation::Native {
            symbol: "grove_basket"
        })
    );
    assert_eq!(
        types[2].definition(),
        Definition::Opaque(Kind::Data { encodable: false })
    );
}

#[test]
fn every_range_points_at_its_text() {
    for text in [
        ORCHARD,
        GROVE,
        GARDEN,
        SAMPLE_HTTP,
        SAMPLE_IDENTITY,
        SAMPLE_PARCELS,
        LOOM,
    ] {
        let m = ok(text);
        for e in m.entries() {
            assert_eq!(&text[e.name_range().to_usize()], e.full_name());
            assert!(
                ["fn ", "type ", "enum ", "error "]
                    .iter()
                    .any(|k| text[e.range().to_usize()].starts_with(k))
            );
            assert_eq!(&text[e.declaration_range().to_usize()], e.declaration());
            assert!(!text[e.range().to_usize()].ends_with('\n'));
            match e {
                Entry::Function(f) => {
                    assert_eq!(&text[f.signature_range().to_usize()], f.signature());
                    assert_eq!(&text[f.effects_range().to_usize()], f.effects().to_string());
                    let errors = &text[f.errors_range().to_usize()];
                    if f.errors().is_empty() {
                        assert_eq!(errors, "none");
                    } else {
                        let joined: Vec<&str> = f.errors().iter().collect();
                        assert_eq!(errors, joined.join(", "));
                    }
                    assert_eq!(
                        &text[f.implementation_range().to_usize()],
                        f.implementation().to_string()
                    );
                }
                Entry::Type(t) => {
                    assert_eq!(&text[t.declaration_range().to_usize()], t.declaration());
                    assert_eq!(
                        t.implementation_range().map(|r| &text[r.to_usize()]),
                        t.implementation().map(|i| i.to_string()).as_deref()
                    );
                    if let Some(r) = t.params_range() {
                        assert!(
                            text[r.to_usize()].starts_with('<')
                                && text[r.to_usize()].ends_with('>')
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_garden_prelude_part_holds_overloads_and_type_functions() {
    let m = ok(GARDEN);
    assert_eq!(m.namespace(), Namespace::Prelude { label: "garden" });
    let fns = functions(&m);
    assert_eq!(fns[0].full_name(), "sow");
    assert_eq!(fns[1].full_name(), "sow");
    assert_ne!(fns[0].signature(), fns[1].signature());
    assert_eq!(fns[2].owner(), Some("Seed"));
    assert_eq!(fns[2].errors().iter().collect::<Vec<_>>(), ["Dormant"]);
}

#[test]
fn a_file_may_hold_a_header_only() {
    let m = ok(EMPTY);
    assert_eq!(m.namespace(), Namespace::Prelude { label: "empty" });
    assert!(m.entries().is_empty());
    assert_eq!(
        ok("module std.orchard\n").to_string(),
        "module std.orchard\n"
    );
}

// ── The effects of §10.2 (README §7.1) ──────────────────────────────────────

#[test]
fn the_effect_set_is_exactly_the_fourteen_of_section_10_2_in_order() {
    assert_eq!(Effect::ALL.len(), 14);
    let names: Vec<&str> = Effect::ALL.iter().map(|e| e.name()).collect();
    assert_eq!(names, EFFECTS_10_2);
    for (i, name) in EFFECTS_10_2.iter().enumerate() {
        assert_eq!(Effect::from_name(name), Some(Effect::ALL[i]));
        assert_eq!(Effect::ALL[i].to_string(), *name);
        let m = ok_owned(pick(&format!(
            "    effects {name}\n    errors none\n    native orchard_pick\n"
        )));
        assert_eq!(m, vec![Effect::ALL[i]], "`{name}` alone is accepted");
    }
    let all: Effects = Effect::ALL.into_iter().collect();
    assert_eq!(all.len(), 14);
    assert_eq!(all.to_string(), EFFECTS_10_2.join(", "));
    assert_eq!(Effects::NONE.to_string(), "none");
    for e in Effect::ALL {
        assert!(all.contains(e));
        assert!(!Effects::NONE.contains(e));
    }
}

fn ok_owned(text: String) -> Vec<Effect> {
    let m = parse("orchard.sig", &text).unwrap_or_else(|e| panic!("{e}\n{text}"));
    m.functions().next().unwrap().effects().iter().collect()
}

#[test]
fn a_name_outside_section_10_2_is_not_an_effect() {
    // §10.2 excludes logging and metrics from the effects.
    for bad in [
        "log",
        "metrics",
        "db",
        "net",
        "state",
        "fs",
        "DB.READ",
        "Time",
        "io",
        "random",
        "db.delete",
        "net.connect",
        "env.read",
        "db.read.all",
    ] {
        assert_eq!(Effect::from_name(bad), None, "{bad}");
        let e = fault(&pick(&format!("    effects {bad}\n")));
        assert!(
            matches!(e.kind(), K::UnknownEffect { found } if found == bad),
            "{bad}: {e}"
        );
        at(&e, 3, 13);
    }
    // In second place, the item is reported.
    let e = fault(&pick("    effects db.read, log\n"));
    assert!(matches!(e.kind(), K::UnknownEffect { found } if found == "log"));
    at(&e, 3, 22);
}

#[test]
fn effects_follow_the_order_of_section_10_2_once_each() {
    let e = fault(&pick("    effects time, db.read\n"));
    assert!(
        matches!(e.kind(), K::OutOfOrder { detail: Detail::Effects, item, previous }
            if item == "db.read" && previous == "time"),
        "{e}"
    );
    at(&e, 3, 19);

    let e = fault(&pick("    effects net.write, net.read\n"));
    assert!(matches!(e.kind(), K::OutOfOrder { item, .. } if item == "net.read"));
    at(&e, 3, 24);

    let e = fault(&pick("    effects env, sh\n"));
    assert!(matches!(e.kind(), K::OutOfOrder { item, .. } if item == "sh"));
    at(&e, 3, 18);

    let e = fault(&pick("    effects time, time\n"));
    assert!(
        matches!(e.kind(), K::Repeated { detail: Detail::Effects, item } if item == "time"),
        "{e}"
    );
    at(&e, 3, 19);
}

#[test]
fn effects_none_stands_alone_and_an_empty_line_is_an_error() {
    let e = fault(&pick("    effects none, time\n"));
    assert!(matches!(
        e.kind(),
        K::NoneNotAlone {
            detail: Detail::Effects
        }
    ));
    at(&e, 3, 13);
    let e = fault(&pick("    effects time, none\n"));
    assert!(matches!(e.kind(), K::NoneNotAlone { .. }), "{e}");
    at(&e, 3, 19);
    let e = fault(&pick("    effects\n"));
    assert!(matches!(
        e.kind(),
        K::EmptyList {
            detail: Detail::Effects
        }
    ));
    at(&e, 3, 12);
}

// ── Errors (README §7.2) ────────────────────────────────────────────────────

const EFFECTS_NONE: &str = "    effects none\n";

#[test]
fn errors_are_upper_case_names_in_byte_order_once_each() {
    let ok_errors = |list: &str| -> Vec<String> {
        let text = pick(&format!(
            "{EFFECTS_NONE}    errors {list}\n    native orchard_pick\n"
        ));
        let m = parse("orchard.sig", &text).unwrap_or_else(|e| panic!("{e}"));
        m.functions()
            .next()
            .unwrap()
            .errors()
            .iter()
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(ok_errors("APPLE, Apple"), ["APPLE", "Apple"]);
    assert_eq!(ok_errors("A1, A10, A2"), ["A1", "A10", "A2"]);
    assert_eq!(ok_errors("none"), Vec::<String>::new());

    for (list, item, column) in [
        ("Fallen2, Fallen10", "Fallen10", 21),
        ("Bruised, Apple", "Apple", 21),
        ("Apple, APPLE", "APPLE", 19),
    ] {
        let e = fault(&pick(&format!("{EFFECTS_NONE}    errors {list}\n")));
        assert!(
            matches!(e.kind(), K::OutOfOrder { detail: Detail::Errors, item: i, .. } if i == item),
            "{list}: {e}"
        );
        at(&e, 4, column);
    }

    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors Bruised, Bruised\n"
    )));
    assert!(matches!(e.kind(), K::Repeated { detail: Detail::Errors, item } if item == "Bruised"));
    at(&e, 4, 21);

    for (list, found, column) in [
        ("bruised", "bruised", 12),
        ("Not_Found", "Not_Found", 12),
        ("Bruised, fallen", "fallen", 21),
        ("Brüised", "Brüised", 12),
    ] {
        let e = fault(&pick(&format!("{EFFECTS_NONE}    errors {list}\n")));
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::Error, found: f } if f == found),
            "{list}: {e}"
        );
        at(&e, 4, column);
    }

    let e = fault(&pick(&format!("{EFFECTS_NONE}    errors none, Bruised\n")));
    assert!(matches!(
        e.kind(),
        K::NoneNotAlone {
            detail: Detail::Errors
        }
    ));
    at(&e, 4, 12);

    let e = fault(&pick(&format!("{EFFECTS_NONE}    errors\n")));
    assert!(matches!(
        e.kind(),
        K::EmptyList {
            detail: Detail::Errors
        }
    ));
    at(&e, 4, 11);
}

#[test]
fn list_items_are_separated_by_a_comma_and_one_space() {
    let e = fault(&pick("    effects db.read,db.write\n"));
    assert!(matches!(e.kind(), K::Separator), "{e}");
    at(&e, 3, 20);
    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors Bruised,  Fallen\n"
    )));
    assert!(matches!(e.kind(), K::Separator), "{e}");
    at(&e, 4, 19);
    let e = fault(&format!("{H}type Pair<A,B>\n    prelude\n"));
    assert!(matches!(e.kind(), K::Separator), "{e}");
    at(&e, 2, 12);
}

/// A tab in place of the one space after a comma, or beside it, is the same
/// fault at the same comma.
#[test]
fn a_tab_never_separates_list_items() {
    let entry = |lists: &str| format!("{C}fn f(x: int) -> int\n{lists}");
    for gap in ["\t", " \t", "\t "] {
        refused(
            &entry(&format!("    effects time‸,{gap}env\n")),
            "Separator",
        );
        refused(
            &entry(&format!("{EFFECTS_NONE}    errors Bruised‸,{gap}Fallen\n")),
            "Separator",
        );
        refused(&format!("{C}type Pair<A‸,{gap}B>\n"), "Separator");
    }
}

// ── Detail lines and their order (README §3, §7) ───────────────────────────

#[test]
fn a_function_entry_needs_its_three_detail_lines_in_order() {
    let e = fault(&format!("{H}fn pick() -> int\n\n    effects none\n"));
    assert!(
        matches!(
            e.kind(),
            K::MissingDetail {
                expected: Detail::Effects
            }
        ),
        "a blank line inside an entry: {e}"
    );
    at(&e, 3, 1);

    let e = fault(&format!("{H}fn pick() -> int\n# note\n    effects none\n"));
    assert!(matches!(e.kind(), K::MissingDetail { .. }), "{e}");
    at(&e, 3, 1);

    let e = fault(&pick(EFFECTS_NONE));
    assert!(
        matches!(
            e.kind(),
            K::MissingDetail {
                expected: Detail::Errors
            }
        ),
        "the end of the text: {e}"
    );
    at(&e, 4, 1);

    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors none\nfn other() -> int\n"
    )));
    assert!(matches!(
        e.kind(),
        K::MissingDetail {
            expected: Detail::Implementation
        }
    ));
    at(&e, 5, 1);

    let e = fault(&pick("    errors none\n"));
    assert!(
        matches!(
            e.kind(),
            K::UnexpectedDetail {
                expected: Some(Detail::Effects),
                ..
            }
        ),
        "{e}"
    );
    at(&e, 3, 5);

    let e = fault(&pick(&format!("{EFFECTS_NONE}    native orchard_pick\n")));
    assert!(
        matches!(
            e.kind(),
            K::UnexpectedDetail {
                expected: Some(Detail::Errors),
                ..
            }
        ),
        "{e}"
    );
    at(&e, 4, 5);

    let e = fault(&pick("    effect none\n"));
    assert!(matches!(
        e.kind(),
        K::UnexpectedDetail {
            expected: Some(Detail::Effects),
            ..
        }
    ));
    at(&e, 3, 5);
}

#[test]
fn a_type_entry_needs_its_implementation_line() {
    let e = fault(&format!("{P}type Fruit\n"));
    assert!(matches!(
        e.kind(),
        K::MissingDetail {
            expected: Detail::Kind
        }
    ));
    at(&e, 3, 1);
    let e = fault(&format!("{P}type Fruit\n    kind data\n"));
    assert!(matches!(
        e.kind(),
        K::MissingDetail {
            expected: Detail::Implementation
        }
    ));
    at(&e, 4, 1);
    let e = fault(&format!("{P}type Fruit\n    effects none\n"));
    assert!(
        matches!(
            e.kind(),
            K::UnexpectedDetail {
                expected: Some(Detail::Kind),
                ..
            }
        ),
        "{e}"
    );
    at(&e, 3, 5);
    let e = fault(&format!("{P}type Fruit\n    prelude now\n"));
    assert!(matches!(e.kind(), K::UnexpectedDetail { .. }), "{e}");
    at(&e, 3, 5);
    let e = fault(&format!(
        "{P}type Fruit\n    kind data\n    native orchard_fruit\n    native more\n"
    ));
    assert!(matches!(e.kind(), K::DetailOutsideEntry), "{e}");
    at(&e, 5, 1);
}

#[test]
fn an_unexpected_detail_names_the_first_word_of_the_line_found() {
    // `ManifestErrorKind::UnexpectedDetail::found` is documented as "the
    // first word of the line found".
    for (details, word) in [
        ("    errors none\n", "errors"),
        ("    effect none\n", "effect"),
        ("    effects none\n    native orchard_pick\n", "native"),
    ] {
        let e = fault(&pick(details));
        assert!(
            matches!(e.kind(), K::UnexpectedDetail { found, .. } if found == word),
            "{details:?}: {e:?}"
        );
    }
}

#[test]
fn native_symbols_are_lower_case_names() {
    for (symbol, found) in [("Orchard", "Orchard"), ("orchard-pick", "orchard-pick")] {
        let e = fault(&pick(&format!(
            "{EFFECTS_NONE}    errors none\n    native {symbol}\n"
        )));
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::NativeSymbol, found: f } if f == found),
            "{symbol}: {e}"
        );
        at(&e, 5, 12);
    }
}

#[test]
fn a_native_line_without_a_symbol_is_rejected() {
    // README §7.3: `native <symbol>`. Which fault kind is not stated; the
    // place must be on line 5.
    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors none\n    native\n"
    )));
    assert_eq!(e.line(), 5, "{e}");
}

// ── Lines (README §2) ───────────────────────────────────────────────────────

#[test]
fn line_faults_are_reported_where_the_readme_says() {
    let e = fault("\u{FEFF}module std.orchard\n");
    assert!(matches!(e.kind(), K::ByteOrderMark));
    at(&e, 1, 1);

    let e = fault(&format!("{H}# note\rmore\n"));
    assert!(matches!(e.kind(), K::CarriageReturn), "{e}");
    at(&e, 2, 7);

    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors none\n    native orchard_pick"
    )));
    assert!(matches!(e.kind(), K::MissingFinalNewline), "{e}");
    at(&e, 5, 24);

    let e = fault("module std.orchard");
    assert!(matches!(e.kind(), K::MissingFinalNewline));
    at(&e, 1, 19);

    // The line feed is checked before carriage returns.
    let e = fault(&format!("{H}# note\r"));
    assert!(matches!(e.kind(), K::MissingFinalNewline), "{e}");
    assert_eq!(e.line(), 2);
}

#[test]
fn trailing_white_space_is_found_at_its_first_character_counted_in_characters() {
    let e = fault(&format!("{H}fn pick() -> int \n"));
    assert!(matches!(e.kind(), K::TrailingWhitespace));
    at(&e, 2, 17);

    // `é` is two bytes and one character: the column is 30, not 31.
    let e = fault(&format!("{H}fn label(s: str = \"é\") -> str\t\n"));
    assert!(matches!(e.kind(), K::TrailingWhitespace), "{e}");
    at(&e, 2, 30);

    let e = fault(&format!("{H}# note \n"));
    assert!(matches!(e.kind(), K::TrailingWhitespace));
    at(&e, 2, 7);

    let e = fault(&format!("{H}   \n"));
    assert!(
        matches!(e.kind(), K::TrailingWhitespace),
        "checked before the line's kind: {e}"
    );
    at(&e, 2, 1);

    let e = fault(&pick("    effects none \n"));
    assert!(matches!(e.kind(), K::TrailingWhitespace));
    at(&e, 3, 17);
}

#[test]
fn a_detail_line_is_indented_by_exactly_four_spaces() {
    for indent in ["  ", "\t", "     ", "    \t", "   \t"] {
        let e = fault(&pick(&format!("{indent}effects none\n")));
        assert!(matches!(e.kind(), K::Indentation), "{indent:?}: {e}");
        at(&e, 3, 1);
    }
}

#[test]
fn a_line_that_begins_in_no_known_way_is_rejected() {
    for line in [
        "func pick() -> int",
        "Fn pick() -> int",
        "%%",
        "typeset Fruit",
    ] {
        let e = fault(&format!("{H}{line}\n"));
        assert!(matches!(e.kind(), K::UnknownLine), "{line:?}: {e}");
        at(&e, 2, 1);
    }
    let e = fault("Module std.orchard\n");
    assert!(matches!(e.kind(), K::UnknownLine), "{e}");
    at(&e, 1, 1);
}

#[test]
fn a_bare_entry_keyword_is_an_unknown_line() {
    // README §2 rule 4: an entry line begins with `fn `, `type `, `enum ` or
    // `error `, a space included; a line beginning in any other way is
    // `UnknownLine` (§9).
    let wrong: Vec<String> = ["fn", "type", "enum", "error"]
        .into_iter()
        .map(|line| (line, fault(&format!("{H}{line}\n"))))
        .filter(|(_, e)| !(matches!(e.kind(), K::UnknownLine) && e.line() == 2 && e.column() == 1))
        .map(|(line, e)| format!("{line:?}: {e}"))
        .collect();
    assert!(wrong.is_empty(), "not `UnknownLine` at 2:1: {wrong:#?}");
}

#[test]
fn indented_lines_outside_an_entry_are_rejected() {
    for line in ["    effects none", "  # comment", "\tnative x"] {
        let e = fault(&format!("{H}{line}\n"));
        assert!(matches!(e.kind(), K::DetailOutsideEntry), "{line:?}: {e}");
        at(&e, 2, 1);
    }
}

// ── The header (README §4) ──────────────────────────────────────────────────

#[test]
fn the_header_comes_first_and_once() {
    for (text, line) in [
        ("fn pick() -> int\n", 1),
        ("type Fruit\n", 1),
        ("enum Mood { calm }\n", 1),
        ("error Gone -> 410\n", 1),
        ("    effects none\n", 1),
        ("# a comment\n\n  # indented\n", 3),
    ] {
        let e = fault(text);
        assert!(matches!(e.kind(), K::MissingHeader), "{text:?}: {e}");
        at(&e, line, 1);
    }
    for (text, line) in [("", 1), ("# only\n\n", 3)] {
        let e = fault(text);
        assert!(
            matches!(e.kind(), K::MissingHeader),
            "the end of the text: {e}"
        );
        at(&e, line, 1);
    }
    let e = fault(&format!("{H}prelude garden\n"));
    assert!(matches!(e.kind(), K::MisplacedHeader));
    at(&e, 2, 1);
    let e = fault(&pick(&format!(
        "{EFFECTS_NONE}    errors none\n    prelude\nmodule std.grove\n"
    )));
    assert!(matches!(e.kind(), K::MisplacedHeader));
    at(&e, 6, 1);
    // Comments and blank lines may stand before the header.
    let m = ok("# c\n\n# d\nprelude garden\n");
    assert_eq!(m.leading(), "# c\n\n# d\n");
}

#[test]
fn module_paths_have_one_segment_after_std() {
    // README §4 and §8 (a lower-case name does not begin with `_` or a digit).
    for bad in [
        "orchard",
        "std",
        "std.",
        "std.or.chard",
        "std.Orchard",
        "ryo.orchard",
        "std._orchard",
        "std.9orchard",
        "std.örchard",
    ] {
        let e = fault(&format!("module {bad}\n"));
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::ModulePath, found } if found == bad),
            "{bad}: {e}"
        );
        at(&e, 1, 8);
    }
    for bad in ["Garden", "garden.beds", "std.garden", "_garden"] {
        let e = fault(&format!("prelude {bad}\n"));
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::PreludeLabel, found } if found == bad),
            "{bad}: {e}"
        );
        at(&e, 1, 9);
    }
    assert_eq!(
        ok("module std.orchard2_x\n").namespace().file_stem(),
        "orchard2_x"
    );
}

// ── Function and type lines (README §5, §6, §8; §2.4) ───────────────────

#[test]
fn function_names_follow_the_grammar_of_section_2_4() {
    // `_pick` is a `LOWER` of §2.4, but README §8 is narrower: a lower-case
    // name of the manifest does not begin with `_`.
    for bad in ["_pick", "9pick", "pick.up", "Tree.Plant", "Tree_x.plant"] {
        let e = fault(&format!("{H}fn {bad}() -> int\n"));
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::Function, found } if found == bad),
            "{bad}: {e}"
        );
        at(&e, 2, 4);
    }
    // An upper-case name is a component's, in a part of the prelude only
    // (README §5).
    let e = fault(&format!("{H}fn Pick() -> int\n"));
    assert!(
        matches!(e.kind(), K::UpperNameInModule { name } if name == "Pick"),
        "{e}"
    );
    at(&e, 2, 4);
    // A character no name may hold, inside the name: rejected on its line,
    // as a bad name (at the name) or as a bad signature start (at the
    // character); README §5 and §8 do not say which.
    for (bad, column) in [("bäume", 5), ("pickUp", 8), ("pick-up", 8)] {
        let e = fault(&format!("{H}fn {bad}() -> int\n"));
        let as_name = matches!(
            e.kind(),
            K::InvalidName {
                kind: NameKind::Function,
                ..
            }
        ) && e.column() == 4;
        let as_start = matches!(e.kind(), K::SignatureStart { .. }) && e.column() == column;
        assert!(e.line() == 2 && (as_name || as_start), "{bad}: {e}");
    }
}

#[test]
fn a_signature_follows_the_name_at_once() {
    let e = fault(&format!("{H}fn pick\n"));
    assert!(matches!(e.kind(), K::MissingSignature), "{e}");
    at(&e, 2, 8);
    let e = fault(&format!("{H}fn pick -> int\n"));
    assert!(matches!(e.kind(), K::SignatureStart { found: ' ' }), "{e}");
    at(&e, 2, 8);
    let e = fault(&format!("{H}fn pick[T]() -> int\n"));
    assert!(matches!(e.kind(), K::SignatureStart { found: '[' }), "{e}");
    at(&e, 2, 8);
}

#[test]
fn type_lines_take_parameters_then_a_definition_only() {
    let e = fault(&format!("{H}type fruit\n"));
    assert!(matches!(e.kind(), K::InvalidName { kind: NameKind::Type, found } if found == "fruit"));
    at(&e, 2, 6);
    let e = fault(&format!("{H}type Basket<t>\n"));
    assert!(
        matches!(e.kind(), K::InvalidName { kind: NameKind::TypeParameter, found } if found == "t"),
        "{e}"
    );
    at(&e, 2, 13);
    for (line, column) in [
        ("type Fruit extra", 11),
        ("type Fruit=Apple", 11),
        ("type Fruit<T", 11),
        ("type Fruit<T> extra", 14),
    ] {
        let e = fault(&format!("{H}{line}\n"));
        assert!(matches!(e.kind(), K::MalformedTypeLine), "{line}: {e}");
        at(&e, 2, column);
    }
    let e = fault(&format!("{H}type Pair<A, A>\n"));
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::TypeParameter, name, .. } if name == "A"),
        "{e}"
    );
    at(&e, 2, 14);
    // `<>` and a definition beginning with white space are errors, also in a
    // part of the prelude, where a type may stand.
    let e = fault(&format!("{P}type Fruit<>\n"));
    assert!(
        matches!(e.kind(), K::InvalidName { kind: NameKind::TypeParameter, found } if found.is_empty()),
        "{e}"
    );
    at(&e, 2, 12);
    for line in ["type Fruit =  { a: int }", "type Fruit = \t{ a: int }"] {
        let e = fault(&format!("{P}{line}\n"));
        assert!(matches!(e.kind(), K::MalformedTypeLine), "{line}: {e}");
        at(&e, 2, 11);
    }
}

#[test]
fn the_first_fault_from_the_top_is_reported() {
    let e = fault(&format!("{H}fn Pick() -> int\n    effects log\n"));
    assert!(matches!(e.kind(), K::UpperNameInModule { .. }), "{e}");
    at(&e, 2, 4);
    let e = fault(&format!("{H}fn _pick() -> int\n    effects log\n"));
    assert!(matches!(e.kind(), K::InvalidName { .. }), "{e}");
    at(&e, 2, 4);
}

// ── The contract's additions: helpers ───────────────────────────────────────

/// A header of a part of the prelude, and one of a module, for the cases
/// below.
const C: &str = "prelude coll\n";
const M: &str = "module std.math\n";
/// Full detail lines of a function.
const D: &str = "    effects none\n    errors none\n    native f_sym\n";

/// The name of a fault's kind, without its fields.
fn kind_name(kind: &K) -> String {
    let shown = format!("{kind:?}");
    shown
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Parses a text that holds one `‸`, the place just before which README
/// section 9 reports the fault, and asserts the kind and that place.
#[track_caller]
fn refused(marked: &str, kind: &str) -> ManifestError {
    let place = marked.find('‸').expect("a marked place");
    let text = marked.replacen('‸', "", 1);
    let before = &text[..place];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    let e = match parse("t.sig", &text) {
        Ok(m) => panic!("accepted:\n{text}\nas {m:?}"),
        Err(e) => e,
    };
    assert_eq!(
        (
            kind_name(e.kind()).as_str(),
            e.line() as usize,
            e.column() as usize
        ),
        (kind, line, column),
        "{e}\n{text}"
    );
    e
}

/// Asserts that a function line in a part of the prelude is refused, with
/// full detail lines after it.
#[track_caller]
fn refused_fn(marked: &str, kind: &str) -> ManifestError {
    refused(&format!("{C}{marked}\n{D}"), kind)
}

/// Asserts that a type, enum or error line in a part of the prelude is
/// refused.
#[track_caller]
fn refused_type(marked: &str, kind: &str) -> ManifestError {
    refused(&format!("{C}{marked}\n"), kind)
}

/// The `found` and the `expected` of an `UnexpectedDetail`.
#[track_caller]
fn unexpected(e: &ManifestError) -> (Option<Detail>, &str) {
    match e.kind() {
        K::UnexpectedDetail { expected, found } => (*expected, found),
        other => panic!("not an unexpected detail: {other:?}"),
    }
}

#[track_caller]
fn parsed(text: &str) -> Module<'_> {
    parse("t.sig", text).unwrap_or_else(|e| panic!("rejected: {e}\n{text}"))
}

/// The only function of a text.
#[track_caller]
fn one_fn<'a>(text: &'a str) -> Function<'a> {
    let m = parsed(text);
    assert_eq!(m.functions().count(), 1, "{text}");
    m.functions().next().unwrap().clone()
}

/// The only type of a text.
#[track_caller]
fn one_type<'a>(text: &'a str) -> Type<'a> {
    let m = parsed(text);
    assert_eq!(m.types().count(), 1, "{text}");
    m.types().next().unwrap().clone()
}

/// Each parameter's text and form.
#[track_caller]
fn params(line: &str) -> Vec<(String, ParamForm)> {
    let text = format!("{C}{line}\n{D}");
    let f = one_fn(&text);
    f.params()
        .iter()
        .map(|p| (text[p.range.to_usize()].to_owned(), p.form))
        .collect()
}

#[track_caller]
fn assert_params(line: &str, want: &[(&str, ParamForm)]) {
    let got = params(line);
    let got: Vec<(&str, ParamForm)> = got.iter().map(|(t, f)| (t.as_str(), *f)).collect();
    assert_eq!(got, want, "{line}");
}

// ── Signatures: refusals (README §5, §5.1, §9.3) ────────────────────────────

#[test]
fn a_result_is_always_written() {
    for line in [
        "fn f(x: int)‸",
        "fn f(x: int)‸ ->",
        "fn f(x: int)‸->int",
        "fn f(x: int)‸ ->  int",
        "fn f(x: int)‸ -> \tint",
        "fn f(x: int)‸ ->\tint",
        "fn f(x: int)‸\t-> int",
        "fn f(x: int)‸ int",
        "fn f<T>()‸",
    ] {
        refused_fn(line, "MissingResult");
    }
}

#[test]
fn a_signature_missing_after_its_type_parameters() {
    refused_fn("fn f<T>‸", "MissingSignature");
    refused_fn("fn f‸", "MissingSignature");
    let e = refused_fn("fn f<T>‸ -> void", "SignatureStart");
    assert!(matches!(e.kind(), K::SignatureStart { found: ' ' }), "{e}");
    let e = refused_fn("fn f<T>‸[x: int] -> void", "SignatureStart");
    assert!(matches!(e.kind(), K::SignatureStart { found: '[' }), "{e}");
}

#[test]
fn an_upper_case_function_name_stands_in_the_prelude_only() {
    let e = refused(
        &format!("{M}fn ‸Card(x: int) -> html\n{D}"),
        "UpperNameInModule",
    );
    assert!(
        matches!(e.kind(), K::UpperNameInModule { name } if name == "Card"),
        "{e}"
    );
    // A function with an owner is `TypeInModule`, after its whole line.
    refused(
        &format!("module std.auth\nfn ‸Password.hash(s: secret) -> Password\n{D}"),
        "TypeInModule",
    );
    // The name comes before the signature, and `TypeInModule` after it.
    refused(&format!("{M}fn ‸Card\n{D}"), "UpperNameInModule");
    refused(
        &format!("{M}fn Password.hash(s: secret)‸\n{D}"),
        "MissingResult",
    );
    let text = format!("prelude ui\nfn Card(x: int) -> html\n{D}");
    let f = one_fn(&text);
    assert_eq!((f.name(), f.owner(), f.full_name()), ("Card", None, "Card"));
}

#[test]
fn the_updating_receiver_is_the_first_parameter_of_a_prelude_function() {
    refused_fn(
        "fn push<T>(x: T, ‸var xs: [T]) -> void",
        "UpdatingReceiverNotFirst",
    );
    refused_fn(
        "fn push<T>(var ys: [T], ‸var xs: [T]) -> void",
        "UpdatingReceiverNotFirst",
    );
    refused(
        &format!("{M}fn bump(‸var x: int) -> void\n{D}"),
        "UpdatingReceiverInModule",
    );
    // On a later parameter in a module: the place in the list comes first.
    refused(
        &format!("{M}fn bump(y: int, ‸var x: int) -> void\n{D}"),
        "UpdatingReceiverNotFirst",
    );
}

#[test]
fn a_malformed_parameter_is_reported_at_its_first_character() {
    for line in [
        "fn f(‸var) -> void",
        "fn f(‸: int) -> void",
        "fn f(‸x int) -> void",
        "fn f(‸x) -> void",
        "fn f(‸x:) -> void",
        "fn f(‸9x: int) -> void",
        "fn f(‸_x: int) -> void",
        // An upper-case name, but for a type argument.
        "fn f(‸X: int) -> void",
        "fn f(‸xY: type<T>) -> void",
        // The spacing.
        "fn f(‸x:int) -> void",
        "fn f(‸x : int) -> void",
        "fn f(‸x:  int) -> void",
        "fn f(x: int,‸y: int) -> void",
        "fn f(x: int,  ‸y: int) -> void",
        "fn f(‸x: int , y: int) -> void",
        "fn f( ‸x: int ) -> void",
        "fn f(‸x: int ) -> void",
        // A tab is no space, wherever one stands.
        "fn f(‸\tx: int) -> void",
        "fn f(‸x:\tint) -> void",
        "fn f(‸x: \tint) -> void",
        "fn f(‸x: int\t) -> void",
        "fn f(‸x: int\t, y: int) -> void",
        "fn f(x: int,‸\ty: int) -> void",
        "fn f(x: int, ‸\ty: int) -> void",
        "fn f(‸x: int\t = 3) -> void",
        "fn f(‸x: int\t= 3) -> void",
        "fn f(‸x: int =\t3) -> void",
        "fn f(‸x: int = \t3) -> void",
        "fn f(‸x: int = 3\t) -> void",
        "fn f(‸var\txs: [int]) -> void",
        // A default without its spaces, or without a value.
        "fn f(‸x: int=3) -> void",
        "fn f(‸x: int =3) -> void",
        "fn f(‸x: int= 3) -> void",
        "fn f(‸x: int =  3) -> void",
        "fn f(‸x: int  = 3) -> void",
        "fn f(‸x: int = 3 ) -> void",
        "fn f(‸x: int = ) -> void",
        "fn f(‸x: int =) -> void",
        // `var` with another form, and with two spaces.
        "fn f<T>(‸var t: type<T>) -> void",
        "fn f(‸var j: job) -> void",
        "fn f(‸var ...job) -> void",
        "fn f(‸var  xs: [int]) -> void",
        // Another rest.
        "fn f(‸...xs) -> void",
        "fn f(‸...jobs) -> void",
        "fn f(‸...) -> void",
        // The second parameter's faults stand after the first's.
        "fn f(a: int, ‸X: int) -> void",
    ] {
        refused_fn(line, "MalformedParameter");
    }
}

#[test]
fn an_empty_parameter_is_reported_where_it_ends() {
    for line in [
        "fn f( ‸) -> void",
        "fn f(  ‸) -> void",
        "fn f(x: int,‸) -> void",
        "fn f(x: int, ‸) -> void",
        "fn f(‸, x: int) -> void",
        "fn f(x: int,‸, y: int) -> void",
    ] {
        refused_fn(line, "MalformedParameter");
    }
}

#[test]
fn brackets_and_strings_balance_in_a_signature() {
    for line in [
        // A closing bracket that does not match the innermost open one, or
        // that closes nothing.
        "fn f(m: map<str, int‸) -> void",
        "fn f(m: [int‸) -> void",
        "fn f(x: int)‸) -> void",
        "fn f(x: int) -> int‸>",
        // Left open at the end of the line: the innermost.
        "fn f(m: ‸[int",
        "fn f(m: map‸<str, int",
        "fn f‸<T",
        "fn f‸(x: int",
        "fn f(x: int) -> ‸[int",
        "fn f(s: str = ‸\"a) -> void",
        "fn f(s: str = ‸\"a\\\") -> void",
    ] {
        refused_fn(line, "UnbalancedSignature");
    }
    // The balance of the whole text comes before any parameter's fault.
    refused_fn("fn f(X: int) -> ‸[int", "UnbalancedSignature");
    refused_fn("fn f<T -> void‸)", "UnbalancedSignature");
}

#[test]
fn a_type_argument_has_a_lower_case_name() {
    let e = refused_fn("fn all<T>(‸T: type<T>) -> [T]", "TypeArgumentNameNotLower");
    assert!(
        matches!(e.kind(), K::TypeArgumentNameNotLower { name } if name == "T"),
        "{e}"
    );
    refused_fn(
        "fn all<T>(x: int, ‸T: type<T>?) -> [T]",
        "TypeArgumentNameNotLower",
    );
}

#[test]
fn a_rest_is_last_or_before_a_final_function() {
    for line in [
        "fn go(‸...job, x: int) -> void",
        "fn go(‸...job, ...context) -> void",
        // The first one from the left.
        "fn go(‸...job, ...context, x: int) -> void",
        "fn go(‸...context, ...context, body: () -> int) -> void",
        "fn go(j: job, ‸...job, x: int, body: () -> int) -> void",
        "fn go(‸...job, body: (() -> int)?) -> void",
        "fn go(‸...job, body: [() -> int]) -> void",
    ] {
        refused_fn(line, "MisplacedRest");
    }
    // Every parameter's own fault comes first, and the result last.
    refused_fn("fn go(...job, ‸X: int) -> void", "MalformedParameter");
    refused_fn("fn go(‸...job, x: int)", "MisplacedRest");
}

// ── Signatures: the split (README §5.1) ─────────────────────────────────────

#[test]
fn ordinary_parameters_are_split_at_the_outer_commas() {
    use ParamForm::Ordinary;
    assert_params("fn f() -> void", &[]);
    assert_params("fn f<T, K>() -> void", &[]);
    assert_params("fn f(x: int) -> int", &[("x: int", Ordinary)]);
    assert_params(
        "fn f(tags: map<str, str> = [:], note: str = \"a, \\\") b\", make: () -> str) -> void",
        &[
            ("tags: map<str, str> = [:]", Ordinary),
            ("note: str = \"a, \\\") b\"", Ordinary),
            ("make: () -> str", Ordinary),
        ],
    );
    // The range operator opens no bracket.
    assert_params(
        "fn f(x: float(0..<1), n: int) -> float(0..<1)",
        &[("x: float(0..<1)", Ordinary), ("n: int", Ordinary)],
    );
    assert_params(
        "fn f(at: { row: int, col: int }, xs: [(int, str) -> bool]) -> void",
        &[
            ("at: { row: int, col: int }", Ordinary),
            ("xs: [(int, str) -> bool]", Ordinary),
        ],
    );
    // Inside a type or a default no spacing is checked.
    assert_params(
        "fn f(m: map<str,int>, xs: [ int ] = [1,2]) -> [ int ]",
        &[
            ("m: map<str,int>", Ordinary),
            ("xs: [ int ] = [1,2]", Ordinary),
        ],
    );
}

#[test]
fn the_library_only_forms_are_found() {
    use ParamForm::{ContextRest, Job, JobRest, Ordinary, TypeArgument, UpdatedReceiver};
    assert_params(
        "fn push<T>(var xs: [T], x: T) -> void",
        &[("var xs: [T]", UpdatedReceiver), ("x: T", Ordinary)],
    );
    assert_params(
        "fn all<T>(t: type<T>, n: int = 3) -> [T]",
        &[("t: type<T>", TypeArgument), ("n: int = 3", Ordinary)],
    );
    assert_params(
        "fn later(j: job, delay: duration, ...job) -> void",
        &[
            ("j: job", Job),
            ("delay: duration", Ordinary),
            ("...job", JobRest),
        ],
    );
    assert_params(
        "fn set<T>(...context, body: () -> T) -> T",
        &[("...context", ContextRest), ("body: () -> T", Ordinary)],
    );
    // A rest before a final function whose own types hold a comma.
    assert_params(
        "fn set(j: job, ...job, body: (int, str) -> bool) -> void",
        &[
            ("j: job", Job),
            ("...job", JobRest),
            ("body: (int, str) -> bool", Ordinary),
        ],
    );
    // A choice is one ordinary parameter, whole.
    assert_params(
        "fn Seal.stamp(s: Seal, mark: bytes | str) -> Seal",
        &[("s: Seal", Ordinary), ("mark: bytes | str", Ordinary)],
    );
}

/// What README section 5.1 leaves to the signature reader parses here.
#[test]
fn what_the_reader_refuses_is_accepted_here() {
    use ParamForm::{JobRest, Ordinary, TypeArgument};
    for (line, want) in [
        // A choice: at the first parameter, with a list, inside another
        // type, without its spaces.
        ("fn f(x: bytes | str) -> void", vec![Ordinary]),
        ("fn f(a: int, x: [int] | str) -> void", vec![Ordinary; 2]),
        ("fn f(a: int, x: [bytes | str]) -> void", vec![Ordinary; 2]),
        ("fn f(a: int, x: bytes|str) -> void", vec![Ordinary; 2]),
        // A bound that is none of the seven words.
        ("fn f<T: shiny>(x: T) -> void", vec![Ordinary]),
        // A type argument of no type parameter, a rest without its job.
        ("fn f(t: type<Q>) -> void", vec![TypeArgument]),
        ("fn f(...job) -> void", vec![JobRest]),
        // The spelling of the type parameters.
        ("fn f<>(x: int) -> void", vec![Ordinary]),
        ("fn f<T,K>(x: T, y: K) -> void", vec![Ordinary; 2]),
        ("fn f< T >(x: T) -> void", vec![Ordinary]),
        ("fn f<T:number>(x: T) -> void", vec![Ordinary]),
        // Forms 2 and 3 with something after their type.
        ("fn f(j: job?) -> void", vec![Ordinary]),
        ("fn f<T>(t: type<T>?) -> void", vec![Ordinary]),
        ("fn f(j: job = null) -> void", vec![Ordinary]),
        ("fn f<T>(t: type<T> = null) -> void", vec![Ordinary]),
    ] {
        let got: Vec<ParamForm> = params(line).into_iter().map(|(_, f)| f).collect();
        assert_eq!(got, want, "{line}");
    }
}

/// README section 8: which names pass although the language, or another name
/// of the same list, has taken them.
#[test]
fn names_that_are_not_compared_here() {
    use ParamForm::Ordinary;
    for (line, want) in [
        ("fn if() -> void", vec![]),
        ("fn f(var: int) -> void", vec![Ordinary]),
        ("fn f(x: int, x: int) -> void", vec![Ordinary; 2]),
        ("fn f<T, T>(x: T) -> void", vec![Ordinary]),
    ] {
        let got: Vec<ParamForm> = params(line).into_iter().map(|(_, f)| f).collect();
        assert_eq!(got, want, "{line}");
    }
}

#[test]
fn the_result_and_the_updated_receiver_of_a_function() {
    for (line, result, updates) in [
        ("fn f() -> void", "void", false),
        (
            "fn f(x: float(0..<1)) -> float(0..<1)",
            "float(0..<1)",
            false,
        ),
        ("fn f<T>(var xs: [T]) -> T?", "T?", true),
        ("fn f(x: int) -> (int) -> int", "(int) -> int", false),
    ] {
        let text = format!("{C}{line}\n{D}");
        let f = one_fn(&text);
        assert_eq!(&text[f.result_range().to_usize()], result, "{line}");
        assert_eq!(f.updates_receiver(), updates, "{line}");
    }
}

// ── Type entries (README §6, §9.3) ──────────────────────────────────────────

#[test]
fn a_type_line_that_begins_no_form_is_malformed() {
    for line in [
        "type Point‸{ x: int }",
        "type Point‸  { x: int }",
        "type Point‸ extra",
        "type T‸ =  x",
        "type T‸ = \tx",
        "type T‸ =\tx",
        "type T‸\t= x",
        "type Point‸\t{ x: int }",
        "type T‸ =",
        "type T<A>‸ -> 410",
        "enum Mood‸ extra",
        "enum Mood‸ = calm",
        "enum Mood‸{ calm }",
        "error Gone‸<T> -> 410",
        "error Gone(x: int)‸ 410",
        "error Gone‸ (x: int) -> 410",
        "error Gone‸-> 410",
        "error Gone‸ { x: int }",
        "enum Mood‸<T { calm }",
    ] {
        refused_type(line, "MalformedTypeLine");
    }
}

/// An `enum` line has type parameters as a `type` line has them.
#[test]
fn the_type_parameters_of_an_enum() {
    refused_type("enum Mood<A‸,B> { calm }", "Separator");
    refused_type("enum Mood<A, ‸A> { calm }", "Duplicate");
    refused_type("enum Mood<‸a> { calm }", "InvalidName");
    refused_type("enum Mood<‸> { calm }", "InvalidName");
    let t = one_type("prelude coll\nenum Mood<A, B> { calm }\n");
    assert_eq!(t.params().iter().collect::<Vec<_>>(), ["A", "B"]);
    assert_eq!(t.definition(), Definition::Enum);
}

#[test]
fn a_definition_that_has_begun_is_whole() {
    for line in [
        // A bracket or a string left open, or wrongly closed.
        "type Point ‸{ x: int",
        "type P { x: [int ‸}",
        "type P { x: ‸[int",
        "type S { x: str = ‸\"a }",
        "type A = ‸[int",
        "type A = int‸)",
        "enum Mood { calm‸) }",
        "error Gone‸(x: int -> 410",
        "error Gone(x: [int‸) -> 410",
        // The body or the status is missing: just after what precedes it.
        "enum Mood‸",
        "enum Mood<T>‸",
        "error Gone‸",
        "error Gone(x: int)‸",
        "error Gone ->‸",
        // A status is three digits from 400 to 599.
        "error Gone -> ‸302",
        "error Gone -> ‸399",
        "error Gone -> ‸600",
        "error Gone -> ‸0410",
        "error Gone -> ‸+410",
        "error Gone -> ‸41",
        "error Gone -> ‸4100",
        "error Gone -> ‸410x now",
        // The space after the arrow.
        "error Gone ->‸410",
        "error Gone ->‸  410",
        "error Gone ->‸ \t410",
        "error Gone ->‸\t410",
        "error Gone(x: int) ->‸410",
        // Text after the body or the status.
        "error Gone -> 410 ‸now",
        "error Gone -> 410‸\tnow",
        "type P { x: int } ‸now",
        "type P { x: int }‸}",
        "enum Mood { calm } ‸{",
    ] {
        refused_type(line, "MalformedDefinition");
    }
}

#[test]
fn enum_and_error_names_are_type_names() {
    for (line, name) in [
        ("enum ‸mood { a }", "mood"),
        ("error ‸gone -> 410", "gone"),
        ("error ‸Not_Found -> 404", "Not_Found"),
    ] {
        let e = refused_type(line, "InvalidName");
        assert!(
            matches!(e.kind(), K::InvalidName { kind: NameKind::Type, found } if found == name),
            "{e}"
        );
    }
    for line in ["enum ‸Mood { calm }", "error ‸Gone -> 410"] {
        refused(&format!("{M}{line}\n"), "TypeInModule");
    }
    refused_type("enum Mood<A‸,B> { calm }", "Separator");
    refused_type("enum Mood<A, ‸A> { calm }", "Duplicate");
}

#[test]
fn a_definition_is_one_line_kept_as_text() {
    for (line, name, type_params, definition) in [
        ("type Names = [str]", "Names", vec![], Definition::Alias),
        ("type Rows<T> = [T]", "Rows", vec!["T"], Definition::Alias),
        ("type P { x: int }", "P", vec![], Definition::Record),
        ("type P {}", "P", vec![], Definition::Record),
        (
            "type Pair<A, B> { a: A, b: B? }",
            "Pair",
            vec!["A", "B"],
            Definition::Record,
        ),
        (
            "type Span { low: int, high: int, require low < high else \"empty\" }",
            "Span",
            vec![],
            Definition::Record,
        ),
        (
            "enum Mood { calm, loud(by: int) }",
            "Mood",
            vec![],
            Definition::Enum,
        ),
        ("enum Mood {}", "Mood", vec![], Definition::Enum),
        (
            "enum Tree<T> { leaf(x: T) }",
            "Tree",
            vec!["T"],
            Definition::Enum,
        ),
        ("error Gone -> 410", "Gone", vec![], Definition::Error),
        ("error Gone -> 400", "Gone", vec![], Definition::Error),
        ("error Gone -> 599", "Gone", vec![], Definition::Error),
        ("error Gone() -> 410", "Gone", vec![], Definition::Error),
        (
            "error Gone(at: int, why: str = \")\") -> 410",
            "Gone",
            vec![],
            Definition::Error,
        ),
    ] {
        let text = format!("{C}{line}\n");
        let m = parsed(&text);
        assert_eq!(m.to_string(), text);
        let t = one_type(&text);
        assert_eq!(t.name(), name, "{line}");
        assert_eq!(t.params().iter().collect::<Vec<_>>(), type_params, "{line}");
        assert_eq!(t.definition(), definition, "{line}");
        assert_eq!(t.declaration(), line);
        assert_eq!((t.implementation(), t.implementation_range()), (None, None));
        let entry = &m.entries()[0];
        assert_eq!(entry.implementation(), None, "{line}");
        assert_eq!(entry.implementation_range(), None, "{line}");
        assert_eq!(&text[entry.range().to_usize()], line);
    }
}

#[test]
fn an_opaque_type_has_a_kind_and_an_implementation() {
    let native = Implementation::Native {
        symbol: "std_badge",
    };
    for (kind_text, kind) in [
        ("data", Kind::Data { encodable: true }),
        ("data noencode", Kind::Data { encodable: false }),
        ("handle", Kind::Handle),
        ("function", Kind::Function),
    ] {
        for (line, implementation) in [
            ("native std_badge", native),
            ("builtin", Implementation::Builtin),
        ] {
            let text = format!("{C}type Badge<T>\n    kind {kind_text}\n    {line}\n");
            let m = parsed(&text);
            assert_eq!(m.to_string(), text);
            let t = one_type(&text);
            assert_eq!(t.definition(), Definition::Opaque(kind));
            assert_eq!(t.implementation(), Some(implementation));
            assert_eq!(m.entries()[0].implementation(), Some(implementation));
            assert_eq!(
                t.implementation_range().map(|r| &text[r.to_usize()]),
                Some(line)
            );
            assert_eq!(t.params().iter().collect::<Vec<_>>(), ["T"]);
            assert_eq!(t.declaration(), "type Badge<T>");
        }
    }
}

// ── Detail lines: which may stand, and which is due (README §9.4) ───────────

const FN: &str = "fn f(x: int) -> int\n";
const EFFECTS: &str = "    effects none\n";
const ERRORS: &str = "    errors none\n";
const KIND: &str = "    kind handle\n";

#[test]
fn a_detail_line_that_cannot_stand_under_its_entry() {
    // An opaque type, while its kind is due.
    refused(
        &format!("{C}type Badge\n    ‸native std_badge\n"),
        "KindMissing",
    );
    refused(&format!("{C}type Badge\n    ‸builtin\n"), "KindMissing");
    // A definition: `kind`, `native`, `builtin` and `marks`.
    let moment = "type Moment = { week: int }\n";
    refused(&format!("{C}{moment}    ‸kind data\n"), "KindNotAllowed");
    for line in [
        "native x_moment",
        "native X",
        "native",
        "builtin",
        "builtin now",
    ] {
        let e = refused(&format!("{C}{moment}    ‸{line}\n"), "NativeDefinedType");
        assert!(
            matches!(e.kind(), K::NativeDefinedType { name } if name == "Moment"),
            "{e}"
        );
    }
    refused(&format!("{C}{moment}    ‸marks member\n"), "MarksOnType");
    refused(
        &format!("{C}error Gone -> 410\n    ‸kind data\n"),
        "KindNotAllowed",
    );
    // Marks on an opaque type, wherever they stand.
    refused(
        &format!("{C}type Badge\n{KIND}    ‸marks member\n"),
        "MarksOnType",
    );
    refused(
        &format!("{C}type Badge\n    ‸marks member\n"),
        "MarksOnType",
    );
    // `builtin` under a function, always.
    for before in ["", EFFECTS, &format!("{EFFECTS}{ERRORS}")] {
        refused(
            &format!("{C}{FN}{before}    ‸builtin\n"),
            "BuiltinOnFunction",
        );
    }
}

#[test]
fn a_detail_line_that_is_not_the_one_due() {
    let both = format!("{EFFECTS}{ERRORS}");
    for (before, expected, found) in [
        // A function.
        (
            format!("{FN}    ‸errors none"),
            Some(Detail::Effects),
            "errors",
        ),
        (
            format!("{FN}    ‸marks test"),
            Some(Detail::Effects),
            "marks",
        ),
        (format!("{FN}    ‸kind data"), Some(Detail::Effects), "kind"),
        (
            format!("{FN}    ‸native f_sym"),
            Some(Detail::Effects),
            "native",
        ),
        (
            format!("{FN}{EFFECTS}    ‸marks test"),
            Some(Detail::Errors),
            "marks",
        ),
        (
            format!("{FN}{both}    ‸kind data"),
            Some(Detail::Implementation),
            "kind",
        ),
        // After `errors` the implementation is due, not `marks`.
        (
            format!("{FN}{both}    ‸effects none"),
            Some(Detail::Implementation),
            "effects",
        ),
        (
            format!("{FN}{both}    marks test\n    ‸marks test"),
            Some(Detail::Implementation),
            "marks",
        ),
        // An opaque type.
        (
            "type Badge\n    ‸effects none".to_owned(),
            Some(Detail::Kind),
            "effects",
        ),
        (
            "type Badge\n    ‸errors none".to_owned(),
            Some(Detail::Kind),
            "errors",
        ),
        (
            "type Badge\n    ‸prelude".to_owned(),
            Some(Detail::Kind),
            "prelude",
        ),
        (
            "type Badge\n    ‸shape data".to_owned(),
            Some(Detail::Kind),
            "shape",
        ),
        (
            format!("type Badge\n{KIND}    ‸kind handle"),
            Some(Detail::Implementation),
            "kind",
        ),
        (
            format!("type Badge\n{KIND}    ‸effects none"),
            Some(Detail::Implementation),
            "effects",
        ),
        (
            format!("type Badge\n{KIND}    ‸errors none"),
            Some(Detail::Implementation),
            "errors",
        ),
        (
            format!("type Badge\n{KIND}    ‸prelude"),
            Some(Detail::Implementation),
            "prelude",
        ),
        // A definition: none is due.
        ("type A = int\n    ‸prelude".to_owned(), None, "prelude"),
        (
            "type A = int\n    ‸effects none".to_owned(),
            None,
            "effects",
        ),
        ("type A = int\n    ‸errors none".to_owned(), None, "errors"),
        (
            "enum Mood { calm }\n    ‸shape data".to_owned(),
            None,
            "shape",
        ),
    ] {
        let e = refused(&format!("{C}{before}\n"), "UnexpectedDetail");
        assert_eq!(unexpected(&e), (expected, found), "{before}");
        assert!(!e.to_string().contains("nothing may follow"), "{e}");
    }
}

#[test]
fn text_after_prelude_or_builtin() {
    let both = format!("{EFFECTS}{ERRORS}");
    // Where the keyword is the line due and may stand: the whole line.
    for (text, found, keyword) in [
        (
            format!("{FN}{both}    ‸prelude now"),
            "prelude now",
            "prelude",
        ),
        (
            format!("type Badge\n{KIND}    ‸builtin now"),
            "builtin now",
            "builtin",
        ),
        // A tab is text after the keyword too.
        (
            format!("{FN}{both}    ‸prelude\tnow"),
            "prelude\tnow",
            "prelude",
        ),
        (
            format!("type Badge\n{KIND}    ‸builtin\tnow"),
            "builtin\tnow",
            "builtin",
        ),
    ] {
        let e = refused(&format!("{C}{text}\n"), "UnexpectedDetail");
        assert_eq!(unexpected(&e), (Some(Detail::Implementation), found));
        assert!(
            e.to_string()
                .ends_with(&format!("nothing may follow `{keyword}`")),
            "{e}"
        );
    }
    // Everywhere else: the keyword alone, and another message.
    for (text, expected) in [
        (
            format!("type Badge\n{KIND}    ‸prelude now"),
            Some(Detail::Implementation),
        ),
        (format!("{FN}    ‸prelude now"), Some(Detail::Effects)),
        ("type A = int\n    ‸prelude now".to_owned(), None),
    ] {
        let e = refused(&format!("{C}{text}\n"), "UnexpectedDetail");
        assert_eq!(unexpected(&e), (expected, "prelude"), "{text}");
        assert!(!e.to_string().contains("nothing may follow"), "{e}");
        assert!(e.to_string().contains("found `prelude`"), "{e}");
    }
    let e = refused(
        &format!("{C}type A = int\n    ‸prelude now\n"),
        "UnexpectedDetail",
    );
    assert!(e.to_string().contains("a definition"), "{e}");
}

#[test]
fn where_a_line_after_an_entry_belongs() {
    // An opaque type with no detail line ends early.
    let e = refused(&format!("{C}type Badge\n‸"), "MissingDetail");
    assert!(
        matches!(
            e.kind(),
            K::MissingDetail {
                expected: Detail::Kind
            }
        ),
        "{e}"
    );
    refused(&format!("{C}type Badge\n‸\n"), "MissingDetail");
    refused(&format!("{C}type Badge\n‸/// Doc.\n"), "MissingDetail");
    refused(&format!("{C}{FN}{EFFECTS}{ERRORS}‸# c\n"), "MissingDetail");
    // A definition expects none.
    parsed(&format!(
        "{C}type A = int\n\nenum Mood {{ calm }}\nerror Gone -> 410\n"
    ));
    // Directly after it, an indented line is judged against it; after
    // anything else, no entry expects one.
    refused(
        &format!("{C}type A = int\n\n‸    kind data\n"),
        "DetailOutsideEntry",
    );
    refused(
        &format!("{C}type A = int\n# c\n‸  kind data\n"),
        "DetailOutsideEntry",
    );
    refused(
        &format!("{C}type A = int\n/// Doc.\n‸    kind data\n"),
        "DetailOutsideEntry",
    );
    refused(
        &format!("{C}{FN}{EFFECTS}{ERRORS}    prelude\n‸    marks test\n"),
        "DetailOutsideEntry",
    );
    refused(
        &format!("{C}type Badge\n{KIND}    builtin\n‸    marks test\n"),
        "DetailOutsideEntry",
    );
    for indent in ["  ", "     ", "\t", "    \t"] {
        refused(
            &format!("{C}type A = int\n‸{indent}kind data\n"),
            "Indentation",
        );
    }
}

// ── Kinds and marks: content (README §6, §7.4, §9.4) ────────────────────────

/// README sections 7 and 9.4: one space stands between a keyword and its
/// value. A tab in its place is a `Separator`, at the tab.
#[test]
fn one_space_stands_between_a_keyword_and_its_value() {
    let both = format!("{EFFECTS}{ERRORS}");
    for text in [
        format!("{FN}    effects‸\tnone"),
        format!("{FN}    effects‸\t none"),
        format!("{FN}{EFFECTS}    errors‸\tnone"),
        format!("{FN}{both}    marks‸\ttest"),
        format!("{FN}{both}    native‸\tf_sym"),
        "type Badge\n    kind‸\tdata".to_owned(),
        format!("type Badge\n{KIND}    native‸\tstd_badge"),
    ] {
        let e = refused(&format!("{C}{text}\n"), "Separator");
        assert!(
            e.to_string().contains("one space follows the keyword"),
            "{e}"
        );
    }
    // Whether the line may stand and is due comes before it.
    for (text, kind) in [
        (format!("{FN}    ‸errors\tnone"), "UnexpectedDetail"),
        (
            format!("{FN}{both}    marks test\n    ‸marks\ttest"),
            "UnexpectedDetail",
        ),
        (
            "type Badge\n    ‸native\tstd_badge".to_owned(),
            "KindMissing",
        ),
        ("type Badge\n    ‸marks\ttest".to_owned(), "MarksOnType"),
        ("type A = int\n    ‸kind\tdata".to_owned(), "KindNotAllowed"),
        (
            "type A = int\n    ‸native\ta".to_owned(),
            "NativeDefinedType",
        ),
        (
            "type A = int\n    ‸effects\tnone".to_owned(),
            "UnexpectedDetail",
        ),
    ] {
        refused(&format!("{C}{text}\n"), kind);
    }
    // A second space, or a tab after the space, belongs to the value.
    for gap in [" ", "\t"] {
        for (text, kind) in [
            (format!("{FN}    effects ‸{gap}none"), "UnknownEffect"),
            (format!("{FN}{EFFECTS}    errors ‸{gap}none"), "InvalidName"),
            (format!("{FN}{both}    marks ‸{gap}test"), "Separator"),
            (format!("{FN}{both}    native ‸{gap}f_sym"), "InvalidName"),
            (format!("type Badge\n    kind ‸{gap}data"), "UnknownKind"),
        ] {
            refused(&format!("{C}{text}\n"), kind);
        }
    }
}

#[test]
fn a_kind_is_one_of_four_texts() {
    for (line, found) in [
        ("kind ‸value", "value"),
        ("kind ‸ data", " data"),
        ("kind ‸handle noencode", "handle noencode"),
        ("kind ‸data  noencode", "data  noencode"),
        ("kind ‸Data", "Data"),
        ("kind‸", ""),
    ] {
        let e = refused(&format!("{C}type Badge\n    {line}\n"), "UnknownKind");
        assert!(
            matches!(e.kind(), K::UnknownKind { found: f } if f == found),
            "{e}"
        );
    }
}

/// A function of a prelude part with the given marks line and
/// implementation.
fn marked(marks: &str, implementation: &str) -> String {
    format!("{C}{FN}{EFFECTS}{ERRORS}    {marks}\n    {implementation}\n")
}

#[test]
fn marks_are_known_ordered_and_written_once() {
    for (line, kind) in [
        ("marks member ‸quick", "UnknownMark"),
        ("marks ‸Member", "UnknownMark"),
        ("marks ‸none", "UnknownMark"),
        ("marks waits ‸member", "MarkOrder"),
        ("marks member waits ‸test", "MarkOrder"),
        ("marks test ‸test", "DuplicateMark"),
        ("marks member waits ‸member", "DuplicateMark"),
        ("marks‸", "EmptyList"),
        // One space, and nothing else, separates marks.
        ("marks test‸  waits", "Separator"),
        ("marks test‸, waits", "Separator"),
        ("marks test‸,waits", "Separator"),
        ("marks test‸\twaits", "Separator"),
        ("marks ‸ member", "Separator"),
        ("marks ‸, member", "Separator"),
        // From the left: an unknown mark before the separator after it.
        ("marks ‸quick,  waits", "UnknownMark"),
    ] {
        refused(&marked(line, "native f_sym"), kind);
    }
    let e = refused(&marked("marks‸", "native f_sym"), "EmptyList");
    assert!(
        matches!(
            e.kind(),
            K::EmptyList {
                detail: Detail::Marks
            }
        ),
        "{e}"
    );
    assert!(!e.to_string().contains("none"), "marks have no `none`: {e}");
}

#[test]
fn a_member_has_one_parameter_in_the_prelude_and_none_in_a_module() {
    let entry = |header: &str, line: &str, marks: &str| {
        format!("{header}{line}\n{EFFECTS}{ERRORS}    marks {marks}\n    native f_sym\n")
    };
    refused(&entry(C, "fn width() -> int", "‸member"), "MemberArity");
    refused(
        &entry(C, "fn width(p: Box, q: Box) -> int", "‸member test"),
        "MemberArity",
    );
    refused(
        &entry(M, "fn sent(x: int) -> int", "‸member"),
        "MemberArity",
    );
    // The list's own faults come first.
    refused(
        &entry(C, "fn width() -> int", "member ‸quick"),
        "UnknownMark",
    );
    parsed(&entry(C, "fn width(p: Box) -> int", "member"));
    parsed(&entry(C, "fn width(p: map<str, [Box]>) -> int", "member"));
    parsed(&entry(M, "fn sent() -> [int]", "member test"));
}

/// README section 7.4: what stands before the dot is one value, so the
/// parameter has the plain form and no default.
#[test]
fn the_parameter_of_a_member_is_plain() {
    let entry =
        |line: &str| format!("{C}{line}\n{EFFECTS}{ERRORS}    marks ‸member\n    native f_sym\n");
    for line in [
        "fn width(var p: Box) -> int",
        "fn width(p: Box = 1) -> int",
        "fn width(p: map<str, int> = [:]) -> int",
        "fn width<T>(t: type<T>) -> int",
        "fn width(j: job) -> int",
        "fn width(...context) -> int",
    ] {
        refused(&entry(line), "MemberArity");
    }
}

/// README section 7.4: `x.name` names a function, never a component.
#[test]
fn a_member_has_a_lower_case_name() {
    let entry = |line: &str, marks: &str| {
        format!("{C}{line}\n{EFFECTS}{ERRORS}    marks {marks}\n    native f_sym\n")
    };
    for line in ["fn Width(p: Box) -> html", "fn Width() -> html"] {
        refused(&entry(line, "‸member"), "MemberNameNotLower");
    }
    // An owner is the first fault, and the list's own faults come before all.
    refused(
        &entry("fn Box.width() -> int", "‸member"),
        "MemberWithOwner",
    );
    refused(&entry("fn Width() -> html", "member ‸quick"), "UnknownMark");
    parsed(&entry("fn Width(p: Box) -> html", "test waits"));
}

/// README section 7.4: a member is read from a value or from a module, never
/// from a type.
#[test]
fn a_member_has_no_owner() {
    let entry = |line: &str, marks: &str| {
        format!("{C}{line}\n{EFFECTS}{ERRORS}    marks {marks}\n    native f_sym\n")
    };
    for line in [
        "fn Box.width(p: Box) -> int",
        // Before the number of its parameters.
        "fn Box.width() -> int",
        "fn Box.width(p: Box, q: Box) -> int",
    ] {
        refused(&entry(line, "‸member"), "MemberWithOwner");
        refused(&entry(line, "‸member waits"), "MemberWithOwner");
    }
    // The list's own faults come first.
    refused(
        &entry("fn Box.width(p: Box) -> int", "member ‸quick"),
        "UnknownMark",
    );
    // The other marks may stand on such a function.
    parsed(&entry("fn Box.width(p: Box) -> int", "toplevel test waits"));
}

#[test]
fn waits_needs_a_native() {
    refused(&marked("marks waits", "‸prelude"), "WaitsWithoutNative");
    refused(
        &marked("marks member test waits", "‸prelude"),
        "WaitsWithoutNative",
    );
    // Whether the line may stand and is due comes before its content.
    refused(&marked("marks waits", "‸prelude now"), "UnexpectedDetail");
    refused(&marked("marks waits", "‸builtin"), "BuiltinOnFunction");
    refused(&marked("marks waits", "native ‸X"), "InvalidName");
    parsed(&marked("marks member test", "prelude"));
}

#[test]
fn the_marks_of_a_function() {
    let all = [Mark::Member, Mark::Toplevel, Mark::Test, Mark::Waits];
    for (line, want) in [
        ("marks member", vec![Mark::Member]),
        ("marks toplevel", vec![Mark::Toplevel]),
        ("marks test", vec![Mark::Test]),
        ("marks waits", vec![Mark::Waits]),
        ("marks member waits", vec![Mark::Member, Mark::Waits]),
        ("marks member toplevel test waits", all.to_vec()),
    ] {
        let text = marked(line, "native f_sym");
        assert_eq!(parsed(&text).to_string(), text);
        let marks = one_fn(&text).marks();
        assert!(!marks.is_empty());
        // Whatever is asked first, the order is the fixed one.
        for mark in all.into_iter().rev() {
            assert_eq!(
                marks.contains(mark),
                want.contains(&mark),
                "{line}: {mark:?}"
            );
        }
        assert_eq!(marks.iter().collect::<Vec<_>>(), want, "{line}");
    }
    let marks = one_fn(&format!("{C}{FN}{D}"))
        .marks()
        .iter()
        .collect::<Vec<_>>();
    assert!(marks.is_empty(), "a function without a marks line");
    assert!(one_fn(&format!("{C}{FN}{D}")).marks().is_empty());
}

// ── Doc blocks (README §2) ──────────────────────────────────────────────────

#[test]
fn a_comment_never_stands_inside_or_directly_after_a_doc_block() {
    let entry = "type A = int\n";
    for text in [
        format!("{C}/// One.\n‸# note\n/// Two.\n{entry}"),
        format!("{C}/// Doc.\n‸# note\n{entry}"),
        format!("{C}/// Doc.\n‸# note\n\n{entry}"),
        // Whatever follows it, and wherever the block stands.
        format!("/// Doc.\n‸# note\n{C}{entry}"),
        format!("{C}{entry}/// Doc.\n‸#\n"),
    ] {
        refused(&text, "CommentInDocBlock");
    }
}

#[test]
fn a_doc_block_belongs_to_the_entry_directly_after_it() {
    let entry = "type A = int\n";
    for (before, doc) in [
        ("/// Doc.\n", Some("/// Doc.")),
        ("/// One.\n/// Two.\n", Some("/// One.\n/// Two.")),
        ("///\n", Some("///")),
        // A fourth slash changes nothing.
        ("//// Four.\n", Some("//// Four.")),
        ("/// One.\n//// Two.\n", Some("/// One.\n//// Two.")),
        // A comment before the block, and an earlier block.
        ("# note\n/// Doc.\n", Some("/// Doc.")),
        ("/// Old.\n\n/// Doc.\n", Some("/// Doc.")),
        ("/// Old.\n\n# note\n/// Doc.\n", Some("/// Doc.")),
        // A blank line detaches it.
        ("/// Doc.\n\n", None),
        ("/// Doc.\n\n# note\n", None),
        ("# note\n", None),
        ("\n", None),
        ("", None),
    ] {
        for line_break in ["\n", "\r\n"] {
            let text = format!("{C}{before}{entry}").replace('\n', line_break);
            let m = parsed(&text);
            let e = &m.entries()[0];
            let want = doc.map(|d| d.replace('\n', line_break));
            assert_eq!(e.doc(), want.as_deref(), "{text:?}");
            assert_eq!(e.leading(), before.replace('\n', line_break));
            assert_eq!(m.to_string(), text.replace("\r\n", "\n"));
        }
    }
    // For a function as for a type.
    let text = format!("{C}/// Doc.\n{FN}{D}");
    assert_eq!(parsed(&text).entries()[0].doc(), Some("/// Doc."));
}

#[test]
fn a_doc_block_without_an_entry_is_a_comment() {
    let text = format!("/// Before the header.\n{C}type A = int\n/// At the end.\n");
    let m = parsed(&text);
    assert_eq!(m.leading(), "/// Before the header.\n");
    assert_eq!(m.trailing(), "/// At the end.\n");
    assert_eq!(m.entries()[0].doc(), None);
    assert_eq!(m.to_string(), text);
    // `//` begins no line.
    refused(&format!("{C}‸// note\n"), "UnknownLine");
}

// ── Declarations (D-45) ─────────────────────────────────────────────────────

#[test]
fn a_declaration_is_the_whole_entry_line() {
    for (line, details) in [
        ("fn f<T>(var xs: [T], x: T) -> void", D),
        ("fn Badge.stamp(s: secret) -> Badge", D),
        ("type Badge<U>", "    kind handle\n    builtin\n"),
        ("type Names = [str]", ""),
        ("type P { x: int }", ""),
        ("enum Mood { calm }", ""),
        ("error Gone(x: int) -> 410", ""),
    ] {
        for line_break in ["\n", "\r\n"] {
            for before in ["", "/// Doc.\n", "\n# note\n/// é\n"] {
                let text = format!("{C}{before}{line}\n{details}").replace('\n', line_break);
                let m = parsed(&text);
                let e = &m.entries()[0];
                assert_eq!(e.declaration(), line);
                assert_eq!(&text[e.declaration_range().to_usize()], line);
                assert_eq!(e.declaration_range().start(), e.range().start());
                let (own, range) = match e {
                    Entry::Function(f) => (f.declaration(), f.declaration_range()),
                    Entry::Type(t) => (t.declaration(), t.declaration_range()),
                };
                assert_eq!((own, range), (e.declaration(), e.declaration_range()));
            }
        }
    }
}

/// The two files of README section 11 parse, print back exactly, and hold
/// what the section says they show.
#[test]
fn the_example_of_the_readme_is_accepted() {
    const README: &str = include_str!("../../../std/sig/README.md");
    let section = README
        .split("\n## ")
        .find(|s| s.starts_with("11. "))
        .expect("section 11");
    let files: Vec<&str> = section
        .split("```text\n")
        .skip(1)
        .map(|block| block.split("```").next().unwrap_or_default())
        .collect();
    assert_eq!(files.len(), 2);
    let mut forms = Vec::new();
    let mut definitions = Vec::new();
    let mut marks = 0;
    for text in files {
        let m = parsed(text);
        assert_eq!(m.to_string(), text);
        for e in m.entries() {
            match e {
                Entry::Function(f) => {
                    forms.extend(f.params().iter().map(|p| p.form));
                    marks += f.marks().iter().count();
                }
                Entry::Type(t) => definitions.push(t.definition()),
            }
        }
    }
    for form in [ParamForm::UpdatedReceiver, ParamForm::TypeArgument] {
        assert!(forms.contains(&form), "{form:?}");
    }
    for definition in [
        Definition::Record,
        Definition::Enum,
        Definition::Error,
        Definition::Opaque(Kind::Handle),
    ] {
        assert!(definitions.contains(&definition), "{definition:?}");
    }
    assert!(marks >= 2);
}
