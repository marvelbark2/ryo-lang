//! Case-writer tests (T-SL-01) of the checks between manifest files
//! (`std/sig/README.md` section 9, second table), and of the fixed names of
//! §4.7. Every name below is invented.
//!
//! Corrected by the implementer after the second review, which made a
//! module hold functions only (README section 4): the duplicate types of one
//! file stand in a prelude part, and the case that accepted one type name in
//! two modules now expects `TypeInModule`.
//!
//! Extended in the fix round that settled the contract (D-45): the name a
//! type and a function may not share, the rule on functions without
//! parameters as the parameter split decides it, and the stable ids of
//! entries.

use ryo_sig::{
    DuplicateKind, Entry, EntryId, Library, ManifestError, ManifestErrorKind as K, NameKind,
    Namespace, parse,
};

const ORCHARD: &str = include_str!("cases_fixtures/orchard.sig");
const GARDEN: &str = include_str!("cases_fixtures/garden.sig");
const EMPTY: &str = include_str!("cases_fixtures/empty.sig");

fn lib<'a>(files: &[(&'a str, &'a str)]) -> Result<Library<'a>, ManifestError> {
    Library::parse(files.iter().copied())
}

fn fault(files: &[(&str, &str)]) -> ManifestError {
    match lib(files) {
        Ok(l) => panic!("accepted: {:?}", l.modules().len()),
        Err(e) => e,
    }
}

#[track_caller]
fn at(e: &ManifestError, file: &str, line: u32, column: u32) {
    assert_eq!(
        (e.file(), e.line(), e.column()),
        (file, line, column),
        "{e}"
    );
    assert!(
        e.to_string()
            .starts_with(&format!("{file}:{line}:{column}: ")),
        "{e}"
    );
}

/// The earlier place a `Duplicate` names, as (file, line, column).
fn first(e: &ManifestError) -> (String, u32, u32) {
    match e.kind() {
        K::Duplicate { first, .. } => (first.file.to_string(), first.line, first.column),
        other => panic!("not a duplicate: {other:?}"),
    }
}

fn func(name: &str, sig: &str, symbol: &str) -> String {
    format!("fn {name}{sig}\n    effects none\n    errors none\n    native {symbol}\n")
}

fn ty(name: &str, symbol: &str) -> String {
    format!("type {name}\n    kind handle\n    native {symbol}\n")
}

#[test]
fn the_fixtures_form_a_library_in_any_order_sorted_by_file_name() {
    let a = lib(&[
        ("trees/orchard.sig", ORCHARD),
        ("garden.sig", GARDEN),
        ("x/y/empty.sig", EMPTY),
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    let b = lib(&[
        ("x/y/empty.sig", EMPTY),
        ("trees/orchard.sig", ORCHARD),
        ("garden.sig", GARDEN),
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(a, b);
    let files: Vec<&str> = a.modules().iter().map(|m| m.file()).collect();
    assert_eq!(files, ["garden.sig", "trees/orchard.sig", "x/y/empty.sig"]);
    assert!(a.module("std.orchard").is_some());
    assert!(
        a.module("std.garden").is_none(),
        "a prelude label is not a module"
    );
    let prelude: Vec<&str> = a.prelude().map(|m| m.namespace().name()).collect();
    assert_eq!(prelude, ["garden", "empty"]);
    assert!(lib(&[]).unwrap().modules().is_empty());
}

#[test]
fn a_file_is_named_after_its_header_in_any_directory() {
    assert!(lib(&[("deep/er/orchard.sig", ORCHARD)]).is_ok());
    let e = fault(&[("trees/grove.sig", ORCHARD)]);
    assert!(
        matches!(e.kind(), K::FileName { expected } if expected == "orchard.sig"),
        "{e}"
    );
    // At the module path in the header (line 5 of the fixture).
    at(&e, "trees/grove.sig", 5, 8);

    let e = fault(&[("beds.sig", GARDEN)]);
    assert!(matches!(e.kind(), K::FileName { expected } if expected == "garden.sig"));
    at(&e, "beds.sig", 2, 9);

    let e = fault(&[("orchard.txt", ORCHARD)]);
    assert!(matches!(e.kind(), K::FileName { .. }), "{e}");
}

#[test]
fn a_module_is_declared_by_one_file_and_a_label_used_once() {
    let e = fault(&[("b/orchard.sig", ORCHARD), ("a/orchard.sig", ORCHARD)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Module, name, .. } if name == "std.orchard"),
        "{e}"
    );
    at(&e, "b/orchard.sig", 5, 8);
    assert_eq!(first(&e), ("a/orchard.sig".to_owned(), 5, 8));

    let other = "prelude garden\n";
    let e = fault(&[("one/garden.sig", GARDEN), ("two/garden.sig", other)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::PreludePart, name, .. } if name == "garden"),
        "{e}"
    );
    at(&e, "two/garden.sig", 1, 9);
    assert_eq!(first(&e), ("one/garden.sig".to_owned(), 2, 9));
}

#[test]
fn types_are_unique_in_a_namespace_the_prelude_being_one() {
    // Within one file (a prelude part: a module holds no type).
    let text = format!(
        "prelude cellar\n{}{}",
        ty("Barrel", "cellar_barrel"),
        ty("Barrel", "cellar_barrel2")
    );
    let e = fault(&[("cellar.sig", &text)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Type, name, .. } if name == "Barrel"),
        "{e}"
    );
    at(&e, "cellar.sig", 5, 6);
    assert_eq!(first(&e), ("cellar.sig".to_owned(), 2, 6));

    // Across two parts of the prelude: `Seed` is declared by garden.sig.
    let seeds = format!("prelude seeds\n{}", ty("Seed", "seeds_seed"));
    let e = fault(&[("seeds.sig", &seeds), ("garden.sig", GARDEN)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Type, name, .. } if name == "Seed"),
        "{e}"
    );
    at(&e, "seeds.sig", 2, 6);
    assert_eq!(first(&e).0, "garden.sig");

    // A module holds no type, so no type name is declared in two modules.
    let a = format!("module std.alpha\n{}", ty("Barrel", "alpha_barrel"));
    let b = format!("module std.beta\n{}", ty("Barrel", "beta_barrel"));
    let e = fault(&[("alpha.sig", &a), ("beta.sig", &b)]);
    assert_eq!(
        e.kind(),
        &K::TypeInModule {
            name: "Barrel".to_owned()
        }
    );
    at(&e, "alpha.sig", 2, 6);
}

#[test]
fn functions_are_unique_by_name_and_signature_text_in_a_namespace() {
    // garden.sig holds two `sow` with different signatures: accepted.
    assert!(lib(&[("garden.sig", GARDEN)]).is_ok());

    let more = format!(
        "prelude more\n{}",
        func("sow", "(seeds: [Seed]) -> void", "more_sow")
    );
    let e = fault(&[("garden.sig", GARDEN), ("more.sig", &more)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Function, name, .. } if name == "sow"),
        "{e}"
    );
    at(&e, "more.sig", 2, 4);
    assert_eq!(first(&e), ("garden.sig".to_owned(), 7, 4));

    // A type's function is named with its type.
    let a = format!(
        "prelude a\n{}",
        func("Seed.sprout", "(s: Seed) -> Seedling", "a_sprout")
    );
    let e = fault(&[("garden.sig", GARDEN), ("a.sig", &a)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Function, name, .. } if name == "Seed.sprout"),
        "{e}"
    );
    // `a.sig` sorts first, so the later place is in garden.sig.
    at(&e, "garden.sig", 11, 4);
    assert_eq!(first(&e), ("a.sig".to_owned(), 2, 4));

    // The same function in two modules: two namespaces.
    let x = format!("module std.xa\n{}", func("dig", "() -> void", "xa_dig"));
    let y = format!("module std.ya\n{}", func("dig", "() -> void", "ya_dig"));
    assert!(lib(&[("xa.sig", &x), ("ya.sig", &y)]).is_ok());
}

#[test]
fn native_symbols_are_unique_in_the_whole_library() {
    // `garden_seed` is the symbol of `type Seed` in garden.sig (line 17).
    let other = format!(
        "module std.shed\n{}",
        func("rake", "() -> void", "garden_seed")
    );
    let e = fault(&[("garden.sig", GARDEN), ("shed.sig", &other)]);
    assert!(
        matches!(e.kind(), K::Duplicate { kind: DuplicateKind::NativeSymbol, name, .. } if name == "garden_seed"),
        "{e}"
    );
    // At the implementation line, after its indentation.
    at(&e, "shed.sig", 5, 5);
    assert_eq!(first(&e), ("garden.sig".to_owned(), 17, 5));
}

#[test]
fn a_fault_inside_a_file_comes_before_the_checks_between_files() {
    let bad = "module std.orchard\nfn Pick() -> int\n";
    let e = fault(&[("a/orchard.sig", ORCHARD), ("b/orchard.sig", bad)]);
    assert!(matches!(e.kind(), K::UpperNameInModule { .. }), "{e}");
    at(&e, "b/orchard.sig", 2, 4);
}

#[test]
fn library_new_checks_files_parsed_one_by_one() {
    let a = parse("orchard.sig", ORCHARD).unwrap();
    let b = parse("garden.sig", GARDEN).unwrap();
    let l = Library::new(vec![a, b]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(l.modules().len(), 2);
    let c = parse("grove.sig", ORCHARD).unwrap();
    let e = Library::new(vec![c]).unwrap_err();
    assert!(matches!(e.kind(), K::FileName { .. }));
}

// ── Accepted by the format as documented (probes; see the report) ──────────

/// §4.7 forbids a program to declare `children`, `req`, `std` or `_`.
/// README §8 takes the reading that accepts fewer: none of the first three
/// may name a function (in the prelude, in a module, or belonging to a type)
/// or a module (`_` already fails the name grammar). A prelude label is not
/// a name of the language, so a label may be one of them.
///
/// Corrected by the implementer after review: this probe first asserted that
/// the format accepts these names; the review asked for the stricter
/// reading, and the probe now pins it.
#[test]
fn names_with_a_fixed_meaning_are_refused_by_the_format() {
    for name in ["req", "std", "children"] {
        let text = format!("prelude web\n{}", func(name, "() -> void", "web_fixed"));
        let e = fault(&[("web.sig", &text)]);
        assert_eq!(
            e.kind(),
            &K::FixedName {
                kind: NameKind::Function,
                name: name.to_owned()
            },
            "prelude function `{name}`"
        );
        assert_eq!((e.line(), e.column()), (2, 4));

        let text = format!(
            "module std.trellis\n{}",
            func(&format!("Vine.{name}"), "(v: Vine) -> int", "vine_fixed")
        );
        let e = fault(&[("trellis.sig", &text)]);
        assert!(
            matches!(e.kind(), K::FixedName { kind: NameKind::Function, name: n } if n == name),
            "type function `Vine.{name}`: {e}"
        );
        assert_eq!((e.line(), e.column()), (2, 9));

        let text = format!("module std.{name}\n");
        let e = fault(&[(&format!("{name}.sig"), &text)]);
        assert_eq!(
            e.kind(),
            &K::FixedName {
                kind: NameKind::ModulePath,
                name: name.to_owned()
            },
            "module `std.{name}`"
        );
        assert_eq!((e.line(), e.column()), (1, 12));
        assert!(e.to_string().contains("§4.7"), "{e}");

        let text = format!("prelude {name}\n");
        assert!(
            lib(&[(&format!("{name}.sig"), &text)]).is_ok(),
            "prelude label `{name}`"
        );
    }
    // The fourth name of §4.7 breaks the grammar of names (SFI-78).
    let text = format!("prelude web\n{}", func("_", "() -> void", "web_fixed"));
    let e = fault(&[("web.sig", &text)]);
    assert!(
        matches!(e.kind(), K::InvalidName { kind: NameKind::Function, found } if found == "_"),
        "{e}"
    );
    assert_eq!((e.line(), e.column()), (2, 4));
    // Names that merely contain one are ordinary.
    let text = format!(
        "prelude web\n{}",
        func("required", "() -> void", "web_required")
    );
    assert!(lib(&[("web.sig", &text)]).is_ok());
}

/// README §7.2: a name on an `errors` line, and the owner of a function, are
/// entries of the library, but that is no fault of a file or of a set of
/// files: `library_names.rs` checks it over the embedded library.
#[test]
fn an_error_name_need_not_be_declared_by_the_library() {
    let text = "prelude lone\nfn wilt() -> void\n    effects none\n    errors Undeclared\n    native lone_wilt\n";
    assert!(lib(&[("lone.sig", text)]).is_ok());
    let owner = format!(
        "prelude owner\n{}",
        func("Ghost.haunt", "() -> void", "owner_haunt")
    );
    assert!(
        lib(&[("owner.sig", &owner)]).is_ok(),
        "a type's function whose type is declared nowhere"
    );
}

#[test]
fn a_module_and_a_prelude_label_may_share_a_file_stem() {
    let m = "module std.garden\n";
    let p = "prelude garden\n";
    let l = lib(&[("mod/garden.sig", m), ("pre/garden.sig", p)]);
    assert!(l.is_ok(), "{l:?}");
    let l = l.unwrap();
    assert_eq!(
        l.modules()[0].namespace(),
        Namespace::Module { path: "std.garden" }
    );
}

// ── A type and a function of one name (README §9.5, §4.2) ───────────────────

#[test]
fn a_type_and_a_function_do_not_share_a_name_in_the_prelude() {
    let card = "type Card { title: str }\n";
    let component = func("Card", "(x: int) -> html", "ui_card");
    let refused = |files: &[(&str, &str)], file: &str, line: u32, column: u32| {
        let e = fault(files);
        assert!(
            matches!(e.kind(), K::Duplicate { kind: DuplicateKind::TypeAndFunction, name, .. } if name == "Card"),
            "{e}"
        );
        at(&e, file, line, column);
        first(&e)
    };
    // In two parts, the later one's name, whichever it is.
    let types = format!("prelude shapes\n{card}");
    let ui = format!("prelude ui\n{component}");
    assert_eq!(
        refused(&[("shapes.sig", &types), ("ui.sig", &ui)], "ui.sig", 2, 4),
        ("shapes.sig".to_owned(), 2, 6)
    );
    let types = format!("prelude widgets\n{card}");
    assert_eq!(
        refused(
            &[("widgets.sig", &types), ("ui.sig", &ui)],
            "widgets.sig",
            2,
            6
        ),
        ("ui.sig".to_owned(), 2, 4)
    );
    // In one part, and with an enum, an error or an opaque type.
    for ty in [
        card,
        "enum Card { ace }\n",
        "error Card -> 410\n",
        "type Card\n    kind data\n    builtin\n",
    ] {
        let one = format!("prelude ui\n{component}{ty}");
        let column = if ty.starts_with("error") { 7 } else { 6 };
        assert_eq!(
            refused(&[("ui.sig", &one)], "ui.sig", 6, column),
            ("ui.sig".to_owned(), 2, 4)
        );
    }
    // A function of the type has another name.
    let both = format!(
        "prelude ui\n{card}{}",
        func("Card.of", "(x: int) -> Card", "ui_card_of")
    );
    assert!(lib(&[("ui.sig", &both)]).is_ok());
}

// ── Functions without parameters (README §9.5, §4.6(4)) ─────────────────────

#[test]
fn a_function_without_parameters_is_never_overloaded() {
    let two = |a: &str, b: &str| {
        format!(
            "prelude mill\n{}{}",
            func("grind", a, "mill_a"),
            func("grind", b, "mill_b")
        )
    };
    for (a, b) in [
        ("() -> void", "(x: int) -> void"),
        ("(x: int) -> void", "() -> void"),
        ("<T>() -> T", "(x: int) -> void"),
        // A function-typed parameter that holds a comma, and one without
        // parameters of its own, are parameters all the same.
        ("(body: (int, str) -> bool) -> void", "<T, K>() -> T"),
        ("(body: () -> int) -> void", "() -> void"),
    ] {
        let text = two(a, b);
        let e = fault(&[("mill.sig", &text)]);
        assert!(
            matches!(e.kind(), K::OverloadWithoutParameters { name, .. } if name == "grind"),
            "{a} / {b}: {e}"
        );
        at(&e, "mill.sig", 6, 4);
    }
    for (a, b) in [
        ("(body: (int, str) -> bool) -> void", "(x: int) -> void"),
        ("(body: () -> int) -> void", "(x: int) -> void"),
        (
            "<T>(body: () -> T) -> T",
            "<T>(...context, body: () -> T) -> T",
        ),
    ] {
        let text = two(a, b);
        assert!(lib(&[("mill.sig", &text)]).is_ok(), "{a} / {b}");
    }
}

// ── Stable ids (README §8) ──────────────────────────────────────────────────

#[test]
fn an_entry_id_is_its_part_its_name_and_its_place_among_overloads() {
    let more = format!(
        "prelude more\n{}{}type Spade {{ length: int }}\n",
        func("sow", "(rows: int) -> void", "more_sow"),
        func("rake", "() -> void", "more_rake"),
    );
    let shed = format!("module std.shed\n{}", func("sow", "() -> void", "shed_sow"));
    let l = lib(&[
        ("garden.sig", GARDEN),
        ("more.sig", &more),
        ("shed.sig", &shed),
    ])
    .unwrap_or_else(|e| panic!("{e}"));
    let garden = Namespace::Prelude { label: "garden" };
    let more = Namespace::Prelude { label: "more" };
    let shed = Namespace::Module { path: "std.shed" };
    let ids: Vec<EntryId<'_>> = l.entries().map(|(id, _)| id).collect();
    let id = |part, name, overload| EntryId {
        part,
        name,
        overload,
    };
    assert_eq!(
        ids,
        [
            id(garden, "sow", 0),
            id(garden, "sow", 1),
            id(garden, "Seed.sprout", 0),
            id(garden, "Seed", 0),
            id(garden, "Seedling", 0),
            // Each part counts from 0.
            id(more, "sow", 0),
            id(more, "rake", 0),
            id(more, "Spade", 0),
            id(shed, "sow", 0),
        ]
    );
    // Each id stands for its own entry.
    for (id, entry) in l.entries() {
        let found = l.entry(id).unwrap_or_else(|| panic!("{id:?}"));
        assert!(std::ptr::eq(found, entry), "{id:?}");
        assert_eq!(entry.full_name(), id.name);
    }
    let Some(Entry::Function(second)) = l.entry(id(garden, "sow", 1)) else {
        panic!("the second `sow` of garden.sig")
    };
    assert_eq!(second.signature(), "(seeds: [Seed]) -> void");
    for unknown in [
        id(garden, "reap", 0),
        id(Namespace::Prelude { label: "shed" }, "sow", 0),
        id(garden, "sow", 2),
        id(shed, "sow", 1),
    ] {
        assert!(l.entry(unknown).is_none(), "{unknown:?}");
    }
}

// ── Types of every sort are one namespace (README §9.5) ─────────────────────

#[test]
fn two_type_entries_of_one_name_are_refused_whatever_they_declare() {
    let entries = [
        "type Crate = [str]\n",
        "type Crate { of: str }\n",
        "enum Crate { full }\n",
        "error Crate -> 410\n",
        "type Crate\n    kind function\n    builtin\n",
    ];
    for first_entry in entries {
        for second_entry in entries {
            let a = format!("prelude a\n{first_entry}");
            let b = format!("prelude b\n{second_entry}");
            let e = fault(&[("b.sig", &b), ("a.sig", &a)]);
            assert!(
                matches!(e.kind(), K::Duplicate { kind: DuplicateKind::Type, name, .. } if name == "Crate"),
                "{e}"
            );
            let column = |entry: &str| if entry.starts_with("error") { 7 } else { 6 };
            at(&e, "b.sig", 2, column(second_entry));
            assert_eq!(first(&e), ("a.sig".to_owned(), 2, column(first_entry)));
        }
    }
}
