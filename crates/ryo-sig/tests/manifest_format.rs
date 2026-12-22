//! Black-box tests of one manifest file's format, derived from
//! `std/sig/README.md` (sections 1 to 11).

use ryo_sig::{
    Definition, Detail, DuplicateKind, Effect, Effects, Entry, Implementation, Kind, Library,
    ManifestErrorKind as K, Mark, NameKind, Namespace, ParamForm, parse,
};

const HTTP: &str = include_str!("fixtures/sample/http.sig");
const IDENTITY: &str = include_str!("fixtures/sample/identity.sig");
const PARCELS: &str = include_str!("fixtures/sample/parcels.sig");
const FORMS: &str = include_str!("fixtures/forms/loom.sig");

/// The fault of `text`, as (kind, line, column).
fn fault(text: &str) -> (K, u32, u32) {
    match parse("t.sig", text) {
        Ok(m) => panic!("accepted:\n{text}\nas {m:?}"),
        Err(e) => (e.kind().clone(), e.line(), e.column()),
    }
}

/// `text` after the header of a prelude part, where every kind of entry may
/// stand (a module holds functions only, README section 4).
fn entry(text: &str) -> String {
    format!("prelude x\n{text}")
}

const FN_OK: &str = "fn f(x: int) -> int\n    effects none\n    errors none\n    native f_sym\n";

// ── Round trip and canonical form (README §10) ──────────────────────────────

#[test]
fn the_samples_round_trip_byte_for_byte() {
    for (name, text) in [
        ("http.sig", HTTP),
        ("identity.sig", IDENTITY),
        ("parcels.sig", PARCELS),
    ] {
        let m = parse(name, text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(m.to_string(), text, "{name}");
        let again = parse(name, text).unwrap();
        assert_eq!(m, again);
    }
}

#[test]
fn crlf_line_breaks_are_accepted_and_printed_as_lf() {
    let crlf = HTTP.replace('\n', "\r\n");
    let m = parse("http.sig", &crlf).unwrap();
    assert_eq!(m.to_string(), HTTP);
    let lf = parse("http.sig", HTTP).unwrap();
    assert_eq!(m.entries().len(), lf.entries().len());
    for (a, b) in m.entries().iter().zip(lf.entries()) {
        assert_eq!(a.to_string(), b.to_string());
    }
}

#[test]
fn the_sample_module_is_read_completely() {
    let m = parse("http.sig", HTTP).unwrap();
    assert_eq!(m.file(), "http.sig");
    assert_eq!(m.namespace(), Namespace::Module { path: "std.http" });
    assert_eq!(&HTTP[m.namespace_range().to_usize()], "std.http");
    assert!(m.leading().starts_with("# A sample module"));
    assert!(
        m.leading()
            .ends_with("library's manifest: the entries under std/sig/ are.\n\n")
    );
    assert_eq!(
        m.trailing(),
        "\n\n# A comment after the last entry, and a blank line after it.\n\n"
    );
    assert_eq!(m.entries().len(), 3);
    let fns: Vec<_> = m.functions().collect();
    assert_eq!(fns.len(), 3, "a module holds functions only");
    let fetch = fns[0];
    assert_eq!(fetch.name(), "fetch");
    assert_eq!(fetch.owner(), None);
    assert_eq!(fetch.full_name(), "fetch");
    assert!(
        fetch
            .signature()
            .starts_with("(target: Url, tags: map<str, str> = [:]")
    );
    assert!(fetch.signature().ends_with(") -> Parcel"));
    assert_eq!(fetch.effects(), Effects::NONE.with(Effect::NetRead));
    assert_eq!(
        fetch.errors().iter().collect::<Vec<_>>(),
        ["Lost", "Slow", "Upstream"]
    );
    assert_eq!(fetch.errors().len(), 3);
    assert!(fetch.errors().contains("Slow"));
    assert!(!fetch.errors().contains("Slo"));
    assert_eq!(
        fetch.implementation(),
        Implementation::Native {
            symbol: "std_http_fetch"
        }
    );
    // The blank line after the header belongs to the first entry.
    assert_eq!(fetch.leading(), "\n# Invented requests.\n");
    // An entry directly after another has no leading lines.
    let ping = fns[2];
    assert_eq!(ping.leading(), "");
    assert_eq!(ping.full_name(), "ping");
    assert_eq!(ping.errors().iter().collect::<Vec<_>>(), ["Slow"]);

    // The module's type is declared in a part of the prelude.
    let m = parse("parcels.sig", PARCELS).unwrap();
    assert_eq!(m.namespace(), Namespace::Prelude { label: "parcels" });
    let ty = m.types().next().unwrap();
    assert_eq!(ty.leading(), "\n");
    assert_eq!(ty.name(), "Parcel");
    assert!(ty.params().is_empty());
    assert_eq!(ty.definition(), Definition::Alias);
    assert_eq!(
        ty.declaration(),
        "type Parcel = { weight: int, labels: [str], content: bytes, sender: str? }"
    );
    assert_eq!(ty.implementation(), None);
}

#[test]
fn the_sample_prelude_part_is_read_completely() {
    let m = parse("identity.sig", IDENTITY).unwrap();
    assert_eq!(m.namespace(), Namespace::Prelude { label: "identity" });
    assert_eq!(m.leading(), "");
    assert_eq!(m.trailing(), "");
    let stamp = m.functions().find(|f| f.name() == "stamp").unwrap();
    assert_eq!(stamp.owner(), Some("Badge"));
    assert_eq!(stamp.full_name(), "Badge.stamp");
    assert_eq!(stamp.effects(), Effects::NONE);
    assert!(stamp.errors().is_empty());
    let present = m.functions().find(|f| f.name() == "present").unwrap();
    assert!(present.signature().starts_with("<U>("));
    assert_eq!(
        present.effects().iter().collect::<Vec<_>>(),
        [Effect::DbRead]
    );
    let enrol = m.functions().find(|f| f.name() == "enrol").unwrap();
    assert_eq!(enrol.implementation(), Implementation::Prelude);
    let all = m.functions().find(|f| f.name() == "every_effect").unwrap();
    assert_eq!(all.effects().len(), 14);
    assert_eq!(all.effects().iter().collect::<Vec<_>>(), Effect::ALL);
    let roster = m.types().find(|t| t.name() == "Roster").unwrap();
    assert_eq!(roster.params().iter().collect::<Vec<_>>(), ["U"]);
    assert_eq!(roster.definition(), Definition::Opaque(Kind::Handle));
    assert_eq!(
        roster.implementation(),
        Some(Implementation::Native {
            symbol: "std_roster"
        })
    );
    let moment = m.types().find(|t| t.name() == "Moment").unwrap();
    assert_eq!(moment.definition(), Definition::Alias);
    assert_eq!(moment.implementation(), None);
}

#[test]
fn every_range_covers_exactly_its_text() {
    for (name, text) in [
        ("http.sig", HTTP),
        ("identity.sig", IDENTITY),
        ("parcels.sig", PARCELS),
        ("loom.sig", FORMS),
    ] {
        let m = parse(name, text).unwrap();
        let at = |r: ryo_base::TextRange| &text[r.to_usize()];
        for e in m.entries() {
            assert_eq!(at(e.name_range()), e.full_name());
            assert_eq!(
                at(e.range()),
                e.to_string(),
                "an entry's range is its lines"
            );
            assert_eq!(
                e.implementation_range().map(at),
                e.implementation().map(|i| i.to_string()).as_deref()
            );
            assert_eq!(at(e.declaration_range()), e.declaration());
            match e {
                Entry::Function(f) => {
                    assert_eq!(at(f.signature_range()), f.signature());
                    assert_eq!(at(f.effects_range()), f.effects().to_string());
                    let errors = if f.errors().is_empty() {
                        "none".to_owned()
                    } else {
                        f.errors().iter().collect::<Vec<_>>().join(", ")
                    };
                    assert_eq!(at(f.errors_range()), errors);
                    assert!(f.signature().ends_with(at(f.result_range())));
                    for p in f.params() {
                        assert!(f.signature_range().contains_range(p.range));
                    }
                }
                Entry::Type(t) => {
                    if let Some(r) = t.params_range() {
                        let inner: Vec<_> = t.params().iter().collect();
                        assert_eq!(at(r), format!("<{}>", inner.join(", ")));
                    }
                    assert_eq!(t.declaration_range(), e.declaration_range());
                }
            }
        }
    }
}

#[test]
fn line_column_counts_lines_and_characters_from_one() {
    let text = "# é\nmodule std.x\n";
    let m = parse("t.sig", text).unwrap();
    assert_eq!(m.line_column(0), (1, 1));
    assert_eq!(m.line_column(2), (1, 3)); // é starts at byte 2
    assert_eq!(m.line_column(3), (1, 3)); // inside é: its start
    assert_eq!(m.line_column(4), (1, 4)); // the line feed
    assert_eq!(m.line_column(5), (2, 1));
    assert_eq!(m.line_column(1000), (3, 1)); // past the end: the end
}

// ── What is accepted (README §2 to §8) ──────────────────────────────────────

#[test]
fn a_header_alone_is_a_file() {
    let m = parse("x.sig", "module std.x\n").unwrap();
    assert!(m.entries().is_empty());
    assert_eq!(m.trailing(), "");
    let m = parse("t.sig", "# c\n\nprelude t\n\n# after\n").unwrap();
    assert_eq!(m.namespace(), Namespace::Prelude { label: "t" });
    assert_eq!(m.leading(), "# c\n\n");
    assert_eq!(m.trailing(), "\n# after\n");
}

#[test]
fn names_follow_their_grammar() {
    for name in ["a", "len", "log10", "hmac_sha256", "a_", "a__b", "z9"] {
        let text = entry(&FN_OK.replacen("fn f(", &format!("fn {name}("), 1));
        assert!(parse("t.sig", &text).is_ok(), "{name}");
    }
    for name in ["Password.hash", "T.x", "HttpResponse.from_parts"] {
        let text = entry(&FN_OK.replacen("fn f(", &format!("fn {name}("), 1));
        let m = parse("t.sig", &text).unwrap();
        assert_eq!(m.entries()[0].full_name(), name);
    }
    for path in ["std.a", "std.math", "std.a_b9"] {
        assert!(
            parse("t.sig", &format!("module {path}\n")).is_ok(),
            "{path}"
        );
    }
}

#[test]
fn signatures_are_kept_as_written() {
    for sig in [
        "() -> void",
        "(x: str(/a#b/), y: [int](1..3)) -> {a: int}",
        "<T>(xs: [T]) -> T?",
        "(s: str, fill: str = \" \") -> str",
        "(x: map<str,  int>) -> odd   spacing\tand tab",
        "(e: ü) -> …",
    ] {
        let text = entry(&FN_OK.replacen("(x: int) -> int", sig, 1));
        let m = parse("t.sig", &text).unwrap_or_else(|e| panic!("{sig}: {e}"));
        let Entry::Function(f) = &m.entries()[0] else {
            panic!("a function")
        };
        assert_eq!(f.signature(), sig);
        assert_eq!(m.to_string(), text);
    }
}

#[test]
fn type_lines_take_parameters_and_a_definition() {
    let opaque = Definition::Opaque(Kind::Data { encodable: true });
    for (line, params, def) in [
        ("type A", vec![], opaque),
        ("type Topic<T, K>", vec!["T", "K"], opaque),
        ("type Socket<In, Out>", vec!["In", "Out"], opaque),
        ("type M = { a: int }", vec![], Definition::Alias),
        (
            "type P<T> = { items: [T], next: str? }",
            vec!["T"],
            Definition::Alias,
        ),
        ("type E = a = b", vec![], Definition::Alias),
        ("type R<T> { items: [T] }", vec!["T"], Definition::Record),
        ("enum C<T> { a, b(x: T) }", vec!["T"], Definition::Enum),
        ("error G(at: int) -> 410", vec![], Definition::Error),
    ] {
        let details = if def == opaque {
            "    kind data\n    builtin\n"
        } else {
            ""
        };
        let text = entry(&format!("{line}\n{details}"));
        let m = parse("t.sig", &text).unwrap_or_else(|e| panic!("{line}: {e}"));
        let t = m.types().next().unwrap();
        assert_eq!(t.params().iter().collect::<Vec<_>>(), params, "{line}");
        assert_eq!(t.definition(), def, "{line}");
        assert_eq!(t.declaration(), line);
        assert_eq!(m.to_string(), text);
    }
}

#[test]
fn errors_and_effects_lists() {
    let text = entry(
        "fn f() -> void\n    effects db.write, net.idem, env\n    errors A, B9, Bz, C\n    prelude\n",
    );
    let m = parse("t.sig", &text).unwrap();
    let f = m.functions().next().unwrap();
    assert_eq!(
        f.effects().iter().collect::<Vec<_>>(),
        [Effect::DbWrite, Effect::NetIdem, Effect::Env]
    );
    assert_eq!(
        f.errors().iter().collect::<Vec<_>>(),
        ["A", "B9", "Bz", "C"]
    );
}

#[test]
fn comments_and_blank_lines_go_anywhere_between_entries() {
    let text = "\n# a\nprelude x\n# b\n\n".to_owned()
        + FN_OK
        + "#c\n#\n"
        + "type T\n    kind data\n    native t_sym\n"
        + "\n"
        + "type U\n    kind handle\n    native u_sym\n";
    let m = parse("t.sig", &text).unwrap();
    assert_eq!(m.leading(), "\n# a\n");
    assert_eq!(m.entries()[0].leading(), "# b\n\n");
    assert_eq!(m.entries()[1].leading(), "#c\n#\n");
    assert_eq!(m.entries()[2].leading(), "\n");
    assert_eq!(m.to_string(), text);
}

#[test]
fn a_hash_after_the_start_of_a_line_is_text() {
    let text = entry("type T = { a: int } # not a comment\n");
    let m = parse("t.sig", &text).unwrap();
    assert_eq!(
        m.types().next().unwrap().declaration(),
        "type T = { a: int } # not a comment"
    );
}

// ── Faults of one file (README §9) ──────────────────────────────────────────

#[test]
fn a_byte_order_mark_is_rejected() {
    assert_eq!(fault("\u{FEFF}module std.x\n"), (K::ByteOrderMark, 1, 1));
}

#[test]
fn line_breaks() {
    assert_eq!(fault("module std.x"), (K::MissingFinalNewline, 1, 13));
    assert_eq!(fault("module std.x\n# c"), (K::MissingFinalNewline, 2, 4));
    assert_eq!(fault("module std.x\n# a\rb\n"), (K::CarriageReturn, 2, 4));
    assert_eq!(fault("module std.x\r\r\n"), (K::CarriageReturn, 1, 13));
    assert_eq!(fault("module std.x\n\r"), (K::MissingFinalNewline, 2, 2));
}

#[test]
fn trailing_white_space() {
    assert_eq!(fault("module std.x \n"), (K::TrailingWhitespace, 1, 13));
    assert_eq!(
        fault("module std.x\n# c\t \n"),
        (K::TrailingWhitespace, 2, 4)
    );
    assert_eq!(fault("module std.x\n \n"), (K::TrailingWhitespace, 2, 1));
    let text = entry("fn f() -> int\n    effects none \n");
    assert_eq!(fault(&text), (K::TrailingWhitespace, 3, 17));
}

#[test]
fn indentation_where_a_detail_line_is_due() {
    for (indent, width) in [("  ", 1), ("     ", 1), ("\t", 1), ("  \t  ", 1)] {
        let text = entry(&format!("fn f() -> int\n{indent}effects none\n"));
        assert_eq!(fault(&text), (K::Indentation, 3, width), "{indent:?}");
    }
    let text = entry("fn f() -> int\n # comment\n");
    assert_eq!(fault(&text), (K::Indentation, 3, 1));
}

#[test]
fn unknown_lines() {
    assert_eq!(fault("module std.x\nfunc f()\n"), (K::UnknownLine, 2, 1));
    assert_eq!(fault("module std.x\nfn\tf()\n"), (K::UnknownLine, 2, 1));
    assert_eq!(fault("modules std.x\n"), (K::UnknownLine, 1, 1));
    assert_eq!(fault("module std.x\n// c\n"), (K::UnknownLine, 2, 1));
}

#[test]
fn the_header_comes_first_and_once() {
    assert_eq!(fault(""), (K::MissingHeader, 1, 1));
    assert_eq!(fault("# only\n\n"), (K::MissingHeader, 3, 1));
    assert_eq!(fault(&format!("# c\n{FN_OK}")), (K::MissingHeader, 2, 1));
    assert_eq!(fault("type T\n"), (K::MissingHeader, 1, 1));
    assert_eq!(fault("    native x\n"), (K::MissingHeader, 1, 1));
    assert_eq!(
        fault("module std.x\n\nprelude y\n"),
        (K::MisplacedHeader, 3, 1)
    );
    assert_eq!(
        fault(&format!("module std.x\n{FN_OK}module std.y\n")),
        (K::MisplacedHeader, 6, 1)
    );
}

#[test]
fn header_names() {
    let path = |found: &str| K::InvalidName {
        kind: NameKind::ModulePath,
        found: found.to_owned(),
    };
    let label = |found: &str| K::InvalidName {
        kind: NameKind::PreludeLabel,
        found: found.to_owned(),
    };
    assert_eq!(fault("module std\n"), (path("std"), 1, 8));
    assert_eq!(fault("module std.Math\n"), (path("std.Math"), 1, 8));
    assert_eq!(fault("module std.a.b\n"), (path("std.a.b"), 1, 8));
    assert_eq!(fault("module core.math\n"), (path("core.math"), 1, 8));
    assert_eq!(fault("module  std.x\n"), (path(" std.x"), 1, 8));
    // A header is its keyword and a space (README section 2, rule 4).
    assert_eq!(fault("module\n"), (K::UnknownLine, 1, 1));
    assert_eq!(fault("module std.9\n"), (path("std.9"), 1, 8));
    assert_eq!(fault("prelude Text\n"), (label("Text"), 1, 9));
    assert_eq!(fault("prelude a.b\n"), (label("a.b"), 1, 9));
    assert_eq!(fault("prelude\n"), (K::UnknownLine, 1, 1));
}

#[test]
fn detail_lines_outside_entries() {
    assert_eq!(
        fault("module std.x\n    effects none\n"),
        (K::DetailOutsideEntry, 2, 1)
    );
    assert_eq!(fault("module std.x\n  x\n"), (K::DetailOutsideEntry, 2, 1));
    let text = entry(&format!("{FN_OK}    native g_sym\n"));
    assert_eq!(fault(&text), (K::DetailOutsideEntry, 6, 1));
    let text = entry("type T\n    kind data\n    builtin\n    builtin\n");
    assert_eq!(fault(&text), (K::DetailOutsideEntry, 5, 1));
}

#[test]
fn an_entry_ends_early() {
    let effects = K::MissingDetail {
        expected: Detail::Effects,
    };
    let errors = K::MissingDetail {
        expected: Detail::Errors,
    };
    let implementation = K::MissingDetail {
        expected: Detail::Implementation,
    };
    assert_eq!(fault(&entry("fn f() -> int\n")), (effects.clone(), 3, 1));
    assert_eq!(fault(&entry("fn f() -> int\n\n")), (effects.clone(), 3, 1));
    assert_eq!(
        fault(&entry("fn f() -> int\n    effects none\n# c\n")),
        (errors.clone(), 4, 1)
    );
    assert_eq!(
        fault(&entry(
            "fn f() -> int\n    effects none\n    errors none\ntype T\n"
        )),
        (implementation.clone(), 5, 1)
    );
    let kind = K::MissingDetail {
        expected: Detail::Kind,
    };
    assert_eq!(fault(&entry("type T\n")), (kind.clone(), 3, 1));
    assert_eq!(
        fault(&entry("type T\nmodule std.y\n")),
        (kind.clone(), 3, 1)
    );
    assert_eq!(fault(&entry("type T\nwhatever\n")), (kind, 3, 1));
    assert_eq!(
        fault(&entry("type T\n    kind data\nwhatever\n")),
        (implementation, 4, 1)
    );
    assert_eq!(
        fault(&entry("fn f() -> int\nfn g() -> int\n")),
        (effects, 3, 1)
    );
}

#[test]
fn detail_lines_come_in_order() {
    let unexpected = |expected, found: &str| K::UnexpectedDetail {
        expected,
        found: found.to_owned(),
    };
    assert_eq!(
        fault(&entry("fn f() -> int\n    errors none\n")),
        (unexpected(Some(Detail::Effects), "errors"), 3, 5)
    );
    assert_eq!(
        fault(&entry("fn f() -> int\n    effects none\n    native f\n")),
        (unexpected(Some(Detail::Errors), "native"), 4, 5)
    );
    assert_eq!(
        fault(&entry(
            "fn f() -> int\n    effects none\n    errors none\n    effects none\n"
        )),
        (unexpected(Some(Detail::Implementation), "effects"), 5, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    effects none\n")),
        (unexpected(Some(Detail::Kind), "effects"), 3, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    prelude x\n")),
        (unexpected(Some(Detail::Kind), "prelude"), 3, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    effects\n")),
        (unexpected(Some(Detail::Kind), "effects"), 3, 5)
    );
    assert_eq!(
        fault(&entry("fn f() -> int\n    effect none\n")),
        (unexpected(Some(Detail::Effects), "effect"), 3, 5)
    );
}

#[test]
fn function_lines() {
    let name = |found: &str| K::InvalidName {
        kind: NameKind::Function,
        found: found.to_owned(),
    };
    for (bad, column) in [
        ("_x", 4),
        ("9a", 4),
        ("foo.bar", 4),
        ("Foo.Bar", 4),
        ("Foo.bar.baz", 4),
        ("Foo_X.bar", 4),
        ("Foo.", 4),
        (".bar", 4),
    ] {
        let text = entry(&format!("fn {bad}(x: int) -> int\n"));
        assert_eq!(fault(&text), (name(bad), 2, column), "{bad}");
    }
    // An upper-case name is a component's, in a part of the prelude only.
    assert!(parse("t.sig", &entry(&FN_OK.replacen("fn f(", "fn Foo(", 1))).is_ok());
    assert_eq!(
        fault("module std.x\nfn Foo(x: int) -> int\n"),
        (
            K::UpperNameInModule {
                name: "Foo".to_owned()
            },
            2,
            4
        )
    );
    assert_eq!(fault(&entry("fn (x)\n")), (name(""), 2, 4));
    // An entry line is its keyword and a space (README section 2, rule 4).
    assert_eq!(fault(&entry("fn\n")), (K::UnknownLine, 2, 1));
    assert_eq!(fault(&entry("fn  f()\n")), (name(""), 2, 4));
    assert_eq!(fault(&entry("fn f\n")), (K::MissingSignature, 2, 5));
    assert_eq!(fault(&entry("fn len\n")), (K::MissingSignature, 2, 7));
    assert_eq!(
        fault(&entry("fn f (x) -> int\n")),
        (K::SignatureStart { found: ' ' }, 2, 5)
    );
    assert_eq!(
        fault(&entry("fn f-g(x) -> int\n")),
        (K::SignatureStart { found: '-' }, 2, 5)
    );
    assert_eq!(
        fault(&entry("fn fé(x) -> int\n")),
        (K::SignatureStart { found: 'é' }, 2, 5)
    );
    assert_eq!(
        fault(&entry("fn f[T](x) -> int\n")),
        (K::SignatureStart { found: '[' }, 2, 5)
    );
}

#[test]
fn type_lines() {
    let name = |kind, found: &str| K::InvalidName {
        kind,
        found: found.to_owned(),
    };
    assert_eq!(
        fault(&entry("type foo\n")),
        (name(NameKind::Type, "foo"), 2, 6)
    );
    assert_eq!(
        fault(&entry("type Foo_Bar\n")),
        (name(NameKind::Type, "Foo_Bar"), 2, 6)
    );
    assert_eq!(fault(&entry("type\n")), (K::UnknownLine, 2, 1));
    assert_eq!(
        fault(&entry("type <T>\n")),
        (name(NameKind::Type, ""), 2, 6)
    );
    assert_eq!(fault(&entry("type 9\n")), (name(NameKind::Type, "9"), 2, 6));
    assert_eq!(
        fault(&entry("type T<a>\n")),
        (name(NameKind::TypeParameter, "a"), 2, 8)
    );
    assert_eq!(
        fault(&entry("type T<>\n")),
        (name(NameKind::TypeParameter, ""), 2, 8)
    );
    assert_eq!(
        fault(&entry("type T<A, , B>\n")),
        (name(NameKind::TypeParameter, ""), 2, 11)
    );
    assert_eq!(fault(&entry("type T<A,B>\n")), (K::Separator, 2, 9));
    assert_eq!(fault(&entry("type T<A,  B>\n")), (K::Separator, 2, 9));
    for (line, column) in [
        ("type T<A", 7),
        ("type T <A>", 7),
        ("type T x", 7),
        ("type T-U", 7),
        ("type T<A> x", 10),
        ("type T<A>= x", 10),
        ("type T =", 7),
        ("type T =x", 7),
        ("type T =  x", 7),
        ("type T  = x", 7),
        ("type T<A><B>", 10),
        ("type T{ a: int }", 7),
    ] {
        let text = entry(&format!("{line}\n"));
        assert_eq!(fault(&text), (K::MalformedTypeLine, 2, column), "{line}");
    }
    let text = entry("type T<K, V, K>\n");
    let (kind, line, column) = fault(&text);
    assert_eq!((line, column), (2, 14));
    let K::Duplicate { kind, name, first } = kind else {
        panic!("{kind:?}")
    };
    assert_eq!((kind, name.as_str()), (DuplicateKind::TypeParameter, "K"));
    assert_eq!((first.line, first.column), (2, 8));
}

#[test]
fn effects_lines() {
    let at = |rest: &str| entry(&format!("fn f() -> int\n    effects{rest}\n"));
    assert_eq!(
        fault(&at("")),
        (
            K::EmptyList {
                detail: Detail::Effects
            },
            3,
            12
        )
    );
    let unknown = |found: &str| K::UnknownEffect {
        found: found.to_owned(),
    };
    assert_eq!(fault(&at(" db.reads")), (unknown("db.reads"), 3, 13));
    assert_eq!(fault(&at(" logging")), (unknown("logging"), 3, 13));
    assert_eq!(fault(&at(" Time")), (unknown("Time"), 3, 13));
    assert_eq!(fault(&at(" time, , env")), (unknown(""), 3, 19));
    // White space before the comma is the separator's fault (README §9).
    assert_eq!(fault(&at(" time ,env")), (K::Separator, 3, 18));
    assert_eq!(fault(&at(" time\t, env")), (K::Separator, 3, 18));
    assert_eq!(fault(&at(" tim ,env")), (unknown("tim"), 3, 13));
    assert_eq!(fault(&at(" time,env")), (K::Separator, 3, 17));
    assert_eq!(fault(&at(" time,  env")), (K::Separator, 3, 17));
    assert_eq!(fault(&at(" time;env")), (unknown("time;env"), 3, 13));
    let none = K::NoneNotAlone {
        detail: Detail::Effects,
    };
    assert_eq!(fault(&at(" none, time")), (none.clone(), 3, 13));
    assert_eq!(fault(&at(" time, none")), (none, 3, 19));
    assert_eq!(
        fault(&at(" time, db.read")),
        (
            K::OutOfOrder {
                detail: Detail::Effects,
                item: "db.read".to_owned(),
                previous: "time".to_owned()
            },
            3,
            19
        )
    );
    let repeated = K::Repeated {
        detail: Detail::Effects,
        item: "time".to_owned(),
    };
    assert_eq!(fault(&at(" time, time")), (repeated.clone(), 3, 19));
    assert_eq!(fault(&at(" time, env, time")), (repeated, 3, 24));
}

#[test]
fn errors_lines() {
    let at = |rest: &str| {
        entry(&format!(
            "fn f() -> int\n    effects none\n    errors{rest}\n    prelude\n"
        ))
    };
    assert_eq!(
        fault(&at("")),
        (
            K::EmptyList {
                detail: Detail::Errors
            },
            4,
            11
        )
    );
    let name = |found: &str| K::InvalidName {
        kind: NameKind::Error,
        found: found.to_owned(),
    };
    assert_eq!(fault(&at(" invalid")), (name("invalid"), 4, 12));
    assert_eq!(fault(&at(" Not_Found")), (name("Not_Found"), 4, 12));
    assert_eq!(fault(&at(" A, b")), (name("b"), 4, 15));
    assert_eq!(fault(&at(" A,B")), (K::Separator, 4, 13));
    assert_eq!(
        fault(&at(" A, none")),
        (
            K::NoneNotAlone {
                detail: Detail::Errors
            },
            4,
            15
        )
    );
    assert_eq!(
        fault(&at(" Timeout, Forbidden")),
        (
            K::OutOfOrder {
                detail: Detail::Errors,
                item: "Forbidden".to_owned(),
                previous: "Timeout".to_owned()
            },
            4,
            21
        )
    );
    // Byte order: upper-case letters before lower-case ones.
    assert!(parse("t.sig", &at(" AZ, Aa")).is_ok());
    assert!(parse("t.sig", &at(" Aa, AZ")).is_err());
    let repeated = K::Repeated {
        detail: Detail::Errors,
        item: "A".to_owned(),
    };
    assert_eq!(fault(&at(" A, A")), (repeated.clone(), 4, 15));
    assert_eq!(fault(&at(" A, B, A")), (repeated, 4, 18));
}

#[test]
fn implementation_lines() {
    let symbol = |found: &str| K::InvalidName {
        kind: NameKind::NativeSymbol,
        found: found.to_owned(),
    };
    let at = |rest: &str| entry(&format!("type T\n    kind data\n    native{rest}\n"));
    assert_eq!(fault(&at("")), (symbol(""), 4, 11));
    assert_eq!(fault(&at(" Foo")), (symbol("Foo"), 4, 12));
    assert_eq!(fault(&at(" a b")), (symbol("a b"), 4, 12));
    assert_eq!(fault(&at(" a::b")), (symbol("a::b"), 4, 12));
    assert_eq!(fault(&at(" _a")), (symbol("_a"), 4, 12));
    assert!(parse("t.sig", &at(" std_x9_y")).is_ok());
}

#[test]
fn the_first_fault_from_the_top_is_reported() {
    let text = "module std.x\nfn F()\n \nfn f\n";
    let (kind, line, _) = fault(text);
    assert!(matches!(kind, K::UpperNameInModule { .. }));
    assert_eq!(line, 2);
}

#[test]
fn an_error_displays_as_file_line_column_message() {
    let e = parse("core/x.sig", "module std.x\n    effects none\n").unwrap_err();
    assert_eq!(e.file(), "core/x.sig");
    assert_eq!(e.range(), ryo_base::TextRange::new(13, 29));
    assert_eq!(e.location().line, 2);
    assert_eq!(
        e.to_string(),
        "core/x.sig:2:1: no entry expects a detail line here"
    );
    let e = parse(
        "t.sig",
        &entry("fn f() -> int\n    effects time, db.read\n"),
    )
    .unwrap_err();
    assert_eq!(
        e.to_string(),
        "t.sig:3:19: effects are listed in the order of §10.2: `db.read` comes before `time`"
    );
}

#[test]
fn every_fault_kind_has_a_message() {
    // Every kind of README sections 9.2 to 9.4 and a part of what its
    // message says, but for `TooLarge`: its text would be longer than 4 GiB,
    // so a unit test beside the parser has it. A message never runs into
    // another line, so a report stays one line.
    let f = "prelude x\nfn f(x: int) -> int\n";
    let lists = "    effects none\n    errors none\n";
    let texts: Vec<(String, &str, &str)> = [
        ("\u{FEFF}module std.x\n", "ByteOrderMark", "byte order mark"),
        ("module std.x", "MissingFinalNewline", "no line break"),
        ("module std.x\n\rx\n", "CarriageReturn", "carriage return"),
        ("module std.x \n", "TrailingWhitespace", "white space"),
        ("module std.x\nx\n", "UnknownLine", "`enum`"),
        ("module std.x\nx\n", "UnknownLine", "`error`"),
        ("module std.x\nx\n", "UnknownLine", "`///`"),
        ("", "MissingHeader", "`prelude <label>`"),
        (
            "module std.x\nmodule std.y\n",
            "MisplacedHeader",
            "one header",
        ),
        ("module std.x\n  y\n", "DetailOutsideEntry", "no entry"),
        ("module x\n", "InvalidName", "`std.`"),
        ("module std.req\n", "FixedName", "§4.7"),
        ("module std.x\nfn f\n", "MissingSignature", "signature"),
        ("module std.x\nfn f<T>\n", "MissingSignature", "signature"),
        ("module std.x\nfn f x\n", "SignatureStart", "`(`"),
        ("module std.x\nfn f<T>x\n", "SignatureStart", "'x'"),
        (
            "module std.x\ntype T x\n",
            "MalformedTypeLine",
            "<parameters>",
        ),
        ("module std.x\nfn f()\n", "MissingResult", "` -> `"),
        ("module std.x\nfn F() -> int\n", "UpperNameInModule", "`F`"),
        (
            "module std.x\ntype T = int\n",
            "TypeInModule",
            "prelude part",
        ),
        (
            "module std.x\nfn f(x: int, var y: int) -> int\n",
            "UpdatingReceiverNotFirst",
            "first",
        ),
        (
            "module std.x\nfn f(var x: int) -> int\n",
            "UpdatingReceiverInModule",
            "prelude part",
        ),
        (
            "module std.x\nfn f(x) -> int\n",
            "MalformedParameter",
            "`name: Type`",
        ),
        (
            "module std.x\nfn f(x: int\n",
            "UnbalancedSignature",
            "bracket",
        ),
        (
            "module std.x\nfn f(T: type<T>) -> int\n",
            "TypeArgumentNameNotLower",
            "`T`",
        ),
        (
            "module std.x\nfn f(...job, x: int) -> int\n",
            "MisplacedRest",
            "last",
        ),
        ("prelude x\nerror G\n", "MalformedDefinition", "status"),
        ("prelude x\ntype T<A,B>\n", "Separator", "one space"),
        ("prelude x\ntype T<A, A>\n", "Duplicate", "`A`"),
        ("prelude x\ntype T\n    native t\n", "KindMissing", "`kind`"),
        (
            "prelude x\ntype T = int\n    kind data\n",
            "KindNotAllowed",
            "definition",
        ),
        (
            "prelude x\ntype T\n    kind value\n",
            "UnknownKind",
            "`value`",
        ),
        (
            "prelude x\ntype T\n    kind\n",
            "UnknownKind",
            "`data noencode`",
        ),
        (
            "prelude x\ntype T\n    marks member\n",
            "MarksOnType",
            "function",
        ),
        (
            "prelude x\ntype T = int\n    native t\n",
            "NativeDefinedType",
            "`T`",
        ),
        ("prelude x\n/// a\n# b\n", "CommentInDocBlock", "doc block"),
    ]
    .into_iter()
    .map(|(text, kind, part)| (text.to_owned(), kind, part))
    .chain(
        [
            ("  effects none", "Indentation", "four spaces"),
            ("type T", "MissingDetail", "`effects`"),
            ("    errors none", "UnexpectedDetail", "found `errors`"),
            ("    effects", "EmptyList", "`none`"),
            ("    effects log", "UnknownEffect", "`log`"),
            ("    effects none, env", "NoneNotAlone", "alone"),
            ("    effects env, time", "OutOfOrder", "`time`"),
            ("    effects env, env", "Repeated", "twice"),
            ("    builtin", "BuiltinOnFunction", "`builtin`"),
        ]
        .into_iter()
        .map(|(line, kind, part)| (format!("{f}{line}\n"), kind, part)),
    )
    .chain(
        [
            ("marks", "EmptyList", "marks"),
            ("marks quick", "UnknownMark", "`quick`"),
            ("marks test member", "MarkOrder", "`member`"),
            ("marks test test", "DuplicateMark", "`test`"),
            ("marks test, waits", "Separator", "marks"),
            ("marks\ttest", "Separator", "follows the keyword"),
            ("prelude now", "UnexpectedDetail", "nothing may follow"),
        ]
        .into_iter()
        .map(|(line, kind, part)| (format!("{f}{lists}    {line}\n"), kind, part)),
    )
    .chain([
        (
            format!("{f}{lists}    marks waits\n    prelude\n"),
            "WaitsWithoutNative",
            "`native`",
        ),
        (
            format!("prelude x\nfn f() -> int\n{lists}    marks member\n"),
            "MemberArity",
            "one parameter",
        ),
        (
            format!("prelude x\nfn T.f(t: T) -> int\n{lists}    marks member\n"),
            "MemberWithOwner",
            "`Type.`",
        ),
        (
            format!("prelude x\nfn F(x: int) -> html\n{lists}    marks member\n"),
            "MemberNameNotLower",
            "lower case",
        ),
    ])
    .collect();
    for (text, kind, part) in &texts {
        let e = parse("t.sig", text).unwrap_err();
        let shown = format!("{:?}", e.kind());
        assert_eq!(
            shown.split(|c: char| !c.is_ascii_alphanumeric()).next(),
            Some(*kind),
            "{text}"
        );
        let s = e.to_string();
        assert!(!s.contains('\n'), "{s}");
        assert!(s.starts_with("t.sig:"), "{s}");
        assert!(s.contains(part), "`{part}` in: {s}");
    }
    let kinds: std::collections::BTreeSet<&str> = texts.iter().map(|(_, kind, _)| *kind).collect();
    // The three left are faults between files (section 9.5) and `TooLarge`.
    assert_eq!(kinds.len(), 47);
}

/// A detail line under a definition, or that is not the one due, has the
/// message of its case (README section 9.4).
#[test]
fn the_messages_of_an_unexpected_detail() {
    let message = |text: &str| parse("t.sig", &entry(text)).unwrap_err().to_string();
    let both = "    effects none\n    errors none\n";
    assert_eq!(
        message(&format!("fn f() -> int\n{both}    prelude now\n")),
        "t.sig:5:5: nothing may follow `prelude`"
    );
    assert_eq!(
        message("type T\n    kind data\n    builtin now\n"),
        "t.sig:4:5: nothing may follow `builtin`"
    );
    // `prelude` alone under an opaque type is another fault.
    let alone = message("type T\n    kind data\n    prelude\n");
    assert!(alone.contains("found `prelude`"), "{alone}");
    assert!(alone.contains("`builtin`"), "{alone}");
    for line in ["prelude", "prelude now", "effects none"] {
        let e = message(&format!("type T = int\n    {line}\n"));
        assert!(e.contains("a definition"), "{e}");
        assert!(!e.contains("nothing may follow"), "{e}");
    }
}

// ── Effects (README §7.1) ───────────────────────────────────────────────────

#[test]
fn the_effects_are_the_closed_set_in_order() {
    let names: Vec<_> = Effect::ALL.iter().map(|e| e.name()).collect();
    assert_eq!(
        names,
        [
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
            "env"
        ]
    );
    for e in Effect::ALL {
        assert_eq!(Effect::from_name(e.name()), Some(e));
        assert_eq!(e.to_string(), e.name());
    }
    assert_eq!(Effect::from_name("log"), None);
    assert_eq!(Effect::from_name("metrics"), None);
    assert!(Effect::ALL.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn effect_sets() {
    let s: Effects = [Effect::Env, Effect::DbRead, Effect::Env]
        .into_iter()
        .collect();
    assert_eq!(s.len(), 2);
    assert!(s.contains(Effect::Env) && s.contains(Effect::DbRead));
    assert!(!s.contains(Effect::Time));
    assert_eq!(s.iter().collect::<Vec<_>>(), [Effect::DbRead, Effect::Env]);
    assert_eq!(s.to_string(), "db.read, env");
    assert_eq!(Effects::NONE.to_string(), "none");
    assert!(Effects::NONE.is_empty());
    assert_eq!(Effects::default(), Effects::NONE);
    let all: Effects = Effect::ALL.into_iter().collect();
    assert_eq!(all.len(), 14);
    assert_eq!(s.union(all), all);
    assert_eq!(format!("{s:?}"), "{DbRead, Env}");
}

/// README section 5.1: the library-only forms are signature text like any
/// other. They parse, keep their text exactly, and print back byte for byte.
#[test]
fn the_library_only_forms_are_kept_as_written() {
    let m = parse("loom.sig", FORMS).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(m.to_string(), FORMS);
    let signatures: Vec<(&str, &str)> = m
        .functions()
        .map(|f| (f.full_name(), f.signature()))
        .collect();
    assert_eq!(
        signatures,
        [
            ("weave", "<T>(times: int = 3, body: () -> T) -> T"),
            ("spin", "<T>(t: type<T>, raw: str) -> T"),
            ("spool", "<T, K>(t: type<T>, key: type<K>) -> Reel<T, K>"),
            ("queue_later", "(j: job, delay: duration, ...job) -> void"),
            ("with_extra", "<T>(...context, body: () -> T) -> T"),
            ("total", "<T: number>(xs: [T]) -> T"),
            ("note", "<T: encodable>(message: str, data: T) -> void"),
            ("least", "<T: ordered>(xs: [T]) -> T?"),
            ("wind", "<T>(var r: Reel<T, T>, x: T) -> void"),
            ("Skein.tag", "(s: Skein, mark: bytes | str) -> Skein"),
            ("length", "(s: Skein) -> int"),
            ("seen", "(s: Skein) -> bool"),
            ("hum", "(s: Skein) -> str"),
            ("Swatch", "(p: Pattern) -> html"),
        ]
    );
    // Each form is told from the ordinary parameters.
    let special: Vec<(&str, &str, ParamForm)> = m
        .functions()
        .flat_map(|f| {
            f.params()
                .iter()
                .filter(|p| p.form != ParamForm::Ordinary)
                .map(|p| (f.name(), &FORMS[p.range.to_usize()], p.form))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        special,
        [
            ("spin", "t: type<T>", ParamForm::TypeArgument),
            ("spool", "t: type<T>", ParamForm::TypeArgument),
            ("spool", "key: type<K>", ParamForm::TypeArgument),
            ("queue_later", "j: job", ParamForm::Job),
            ("queue_later", "...job", ParamForm::JobRest),
            ("with_extra", "...context", ParamForm::ContextRest),
            ("wind", "var r: Reel<T, T>", ParamForm::UpdatedReceiver),
        ]
    );
    let definitions: Vec<(&str, Definition)> =
        m.types().map(|t| (t.name(), t.definition())).collect();
    assert_eq!(
        definitions,
        [
            ("Pattern", Definition::Alias),
            ("Thread", Definition::Record),
            ("Weft", Definition::Enum),
            ("Snag", Definition::Error),
            ("Tangle", Definition::Error),
            ("Reel", Definition::Opaque(Kind::Handle)),
            ("Skein", Definition::Opaque(Kind::Data { encodable: true })),
            ("Dye", Definition::Opaque(Kind::Data { encodable: false })),
            ("Shed", Definition::Opaque(Kind::Function)),
        ]
    );
    let marks: Vec<(&str, Vec<Mark>)> = m
        .functions()
        .filter(|f| !f.marks().is_empty())
        .map(|f| (f.name(), f.marks().iter().collect()))
        .collect();
    assert_eq!(
        marks,
        [
            ("queue_later", vec![Mark::Waits]),
            ("length", vec![Mark::Member]),
            ("seen", vec![Mark::Member, Mark::Test]),
            (
                "hum",
                vec![Mark::Member, Mark::Toplevel, Mark::Test, Mark::Waits]
            ),
        ]
    );
    let docs: Vec<(&str, &str)> = m
        .entries()
        .iter()
        .filter_map(|e| Some((e.full_name(), e.doc()?)))
        .collect();
    assert_eq!(
        docs,
        [
            (
                "Snag",
                "/// The thread broke.\n/// The shuttle stops at the place it had reached."
            ),
            ("length", "/// The length of a skein, read as `s.length`."),
        ]
    );
    let lib = Library::parse([("loom.sig", FORMS)]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(lib.modules().len(), 1);
}

/// README section 4: a module holds functions only. A type, or a function
/// of a type, in a module file is refused at the type's name, once its line
/// has passed its own grammar.
#[test]
fn a_module_holds_no_type_and_no_function_of_a_type() {
    let in_module = |rest: &str| format!("module std.x\n{rest}");
    let refused = |name: &str| K::TypeInModule {
        name: name.to_owned(),
    };
    assert_eq!(
        fault(&in_module("type Topic<T, K>\n    native x_topic\n")),
        (refused("Topic"), 2, 6)
    );
    assert_eq!(
        fault(&in_module("type Span = { a: int }\n    prelude\n")),
        (refused("Span"), 2, 6)
    );
    // At the entry line, before its detail lines are read.
    assert_eq!(fault(&in_module("type T\n")), (refused("T"), 2, 6));
    assert_eq!(
        fault(&in_module(&format!(
            "{FN_OK}\n# c\nfn Badge.stamp(s: secret) -> Badge\n"
        ))),
        (refused("Badge"), 8, 4)
    );
    // The line's own grammar first.
    assert_eq!(fault(&in_module("type T<A,B>\n")), (K::Separator, 2, 9));
    assert_eq!(
        fault(&in_module("type T x\n")),
        (K::MalformedTypeLine, 2, 7)
    );
    assert!(matches!(
        fault(&in_module("fn Badge.req(s: secret) -> Badge\n")).0,
        K::FixedName { .. }
    ));
    assert_eq!(
        fault(&in_module("fn Badge.stamp\n")),
        (K::MissingSignature, 2, 15)
    );
    // In a prelude part, the same entries are accepted; in a module, a
    // function without an owner is.
    let types = "type Topic<T, K>\n    kind handle\n    native x_topic\nfn Topic.open() -> int\n    effects none\n    errors none\n    native x_topic_open\n";
    assert!(parse("t.sig", &entry(types)).is_ok());
    assert!(parse("t.sig", &in_module(FN_OK)).is_ok());
    let e = parse("x.sig", &in_module(types)).unwrap_err();
    assert_eq!(
        e.to_string(),
        "x.sig:2:6: type `Topic` and the functions of a type belong in a prelude part, not in a module"
    );
}

/// README sections 6 and 7.3: a type with a definition is declared by it and
/// has no implementation line; only a type without one may be `native`.
#[test]
fn a_type_with_a_definition_is_never_native() {
    assert_eq!(
        fault(&entry("type Span = { a: int }\n    native x_span\n")),
        (
            K::NativeDefinedType {
                name: "Span".to_owned()
            },
            3,
            5
        )
    );
    assert_eq!(
        fault(&entry(
            "type Pair<A, B> = { left: A, right: B }\n    native x_pair\n"
        )),
        (
            K::NativeDefinedType {
                name: "Pair".to_owned()
            },
            3,
            5
        )
    );
    // Whether the line may stand comes before the symbol's own grammar.
    assert!(matches!(
        fault(&entry("type Span = { a: int }\n    native X\n")).0,
        K::NativeDefinedType { .. }
    ));
    for ok in [
        "type Span = { a: int }\n",
        "type Opaque\n    kind handle\n    native x_opaque\n",
        "type Declared\n    kind data\n    builtin\n",
    ] {
        let text = entry(ok);
        let m = parse("t.sig", &text).unwrap_or_else(|e| panic!("{ok}: {e}"));
        assert_eq!(m.to_string(), text);
    }
    let e = parse(
        "t.sig",
        &entry("type Span = { a: int }\n    native x_span\n"),
    )
    .unwrap_err();
    assert!(
        e.to_string()
            .starts_with("t.sig:3:5: type `Span` has a definition, so it has no implementation"),
        "{e}"
    );
}

/// README section 9: white space before a comma is a fault of the
/// separator, at the comma, in every list.
#[test]
fn white_space_before_a_comma_is_a_separator_fault() {
    let errors = |list: &str| {
        entry(&format!(
            "fn f() -> int\n    effects none\n    errors {list}\n    native f_sym\n"
        ))
    };
    assert_eq!(fault(&errors("Lost ,Slow")), (K::Separator, 4, 17));
    assert_eq!(fault(&errors("Lost , Slow")), (K::Separator, 4, 17));
    assert_eq!(
        fault(&errors("lost ,Slow")),
        (
            K::InvalidName {
                kind: NameKind::Error,
                found: "lost".to_owned()
            },
            4,
            12
        )
    );
    assert_eq!(fault(&entry("type T<A ,B>\n")), (K::Separator, 2, 10));
    // At the end of the list the white space belongs to the item.
    assert_eq!(
        fault(&entry("type T<A, B >\n")),
        (
            K::InvalidName {
                kind: NameKind::TypeParameter,
                found: "B ".to_owned()
            },
            2,
            11
        )
    );
}
