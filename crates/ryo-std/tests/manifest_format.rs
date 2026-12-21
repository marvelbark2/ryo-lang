//! Black-box tests of one manifest file's format, derived from
//! `std/sig/README.md` (sections 1 to 10).

use ryo_std::manifest::{
    Detail, DuplicateKind, Effect, Effects, Entry, Implementation, ManifestErrorKind as K,
    NameKind, Namespace, parse,
};

const HTTP: &str = include_str!("fixtures/sample/http.sig");
const IDENTITY: &str = include_str!("fixtures/sample/identity.sig");

/// The fault of `text`, as (kind, line, column).
fn fault(text: &str) -> (K, u32, u32) {
    match parse("t.sig", text) {
        Ok(m) => panic!("accepted:\n{text}\nas {m:?}"),
        Err(e) => (e.kind().clone(), e.line(), e.column()),
    }
}

fn entry(text: &str) -> String {
    format!("module std.x\n{text}")
}

const FN_OK: &str = "fn f(x: int) -> int\n    effects none\n    errors none\n    native f_sym\n";

// ── Round trip and canonical form (README §10) ──────────────────────────────

#[test]
fn the_samples_round_trip_byte_for_byte() {
    for (name, text) in [("http.sig", HTTP), ("identity.sig", IDENTITY)] {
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
            .ends_with("manifest: the entries under std/sig/ are.\n\n")
    );
    assert_eq!(
        m.trailing(),
        "\n\n# A comment after the last entry, and a blank line after it.\n\n"
    );
    assert_eq!(m.entries().len(), 3);
    let fns: Vec<_> = m.functions().collect();
    assert_eq!(fns.len(), 2);
    let get = fns[0];
    assert_eq!(get.name(), "get");
    assert_eq!(get.owner(), None);
    assert_eq!(get.full_name(), "get");
    assert!(
        get.signature()
            .starts_with("(url: Url, headers: map<str, str> = [:]")
    );
    assert!(get.signature().ends_with(") -> HttpResponse"));
    assert_eq!(get.effects(), Effects::NONE.with(Effect::NetRead));
    assert_eq!(
        get.errors().iter().collect::<Vec<_>>(),
        ["Forbidden", "Timeout", "Upstream"]
    );
    assert_eq!(get.errors().len(), 3);
    assert!(get.errors().contains("Timeout"));
    assert!(!get.errors().contains("Time"));
    assert_eq!(
        get.implementation(),
        Implementation::Native {
            symbol: "std_http_get"
        }
    );
    // The blank line after the header belongs to the first entry.
    assert_eq!(get.leading(), "\n# Outbound requests.\n");
    // An entry directly after another has no leading lines.
    let ty = m.types().next().unwrap();
    assert_eq!(ty.leading(), "");
    assert_eq!(ty.name(), "HttpResponse");
    assert!(ty.params().is_empty());
    assert_eq!(
        ty.definition(),
        Some("{ status: int, headers: map<str, str>, body: bytes }")
    );
}

#[test]
fn the_sample_prelude_part_is_read_completely() {
    let m = parse("identity.sig", IDENTITY).unwrap();
    assert_eq!(m.namespace(), Namespace::Prelude { label: "identity" });
    assert_eq!(m.leading(), "");
    assert_eq!(m.trailing(), "");
    let hash = m.functions().find(|f| f.name() == "hash").unwrap();
    assert_eq!(hash.owner(), Some("Password"));
    assert_eq!(hash.full_name(), "Password.hash");
    assert_eq!(hash.effects(), Effects::NONE);
    assert!(hash.errors().is_empty());
    let current = m.functions().find(|f| f.name() == "current").unwrap();
    assert!(current.signature().starts_with("<U>("));
    assert_eq!(
        current.effects().iter().collect::<Vec<_>>(),
        [Effect::DbRead]
    );
    let login = m.functions().find(|f| f.name() == "login").unwrap();
    assert_eq!(login.implementation(), Implementation::Prelude);
    let all = m.functions().find(|f| f.name() == "every_effect").unwrap();
    assert_eq!(all.effects().len(), 14);
    assert_eq!(all.effects().iter().collect::<Vec<_>>(), Effect::ALL);
    let sessions = m.types().find(|t| t.name() == "Sessions").unwrap();
    assert_eq!(sessions.params().iter().collect::<Vec<_>>(), ["U"]);
    assert_eq!(sessions.definition(), None);
    let civil = m.types().find(|t| t.name() == "Civil").unwrap();
    assert_eq!(civil.implementation(), Implementation::Prelude);
}

#[test]
fn every_range_covers_exactly_its_text() {
    for (name, text) in [("http.sig", HTTP), ("identity.sig", IDENTITY)] {
        let m = parse(name, text).unwrap();
        let at = |r: ryo_base::TextRange| &text[r.to_usize()];
        for e in m.entries() {
            assert_eq!(at(e.name_range()), e.full_name());
            assert_eq!(
                at(e.range()),
                e.to_string(),
                "an entry's range is its lines"
            );
            assert_eq!(at(e.implementation_range()), e.implementation().to_string());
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
                }
                Entry::Type(t) => {
                    if let Some(r) = t.params_range() {
                        let inner: Vec<_> = t.params().iter().collect();
                        assert_eq!(at(r), format!("<{}>", inner.join(", ")));
                    }
                    assert_eq!(t.definition_range().map(at), t.definition());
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
        "()",
        "(x: str(/a#b/), y: [int](1..3)) -> {a: int}",
        "<T>(xs: [T]) -> T?",
        "(s: str, fill: str = \" \") -> str",
        "(x)  ->  odd   spacing\tand tab",
        "(é: ü) -> …",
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
    for (line, params, def) in [
        ("type A", vec![], None),
        ("type Topic<T, K>", vec!["T", "K"], None),
        ("type Socket<In, Out>", vec!["In", "Out"], None),
        ("type M = { a: int }", vec![], Some("{ a: int }")),
        (
            "type P<T> = { items: [T], next: str? }",
            vec!["T"],
            Some("{ items: [T], next: str? }"),
        ),
        ("type E = a = b", vec![], Some("a = b")),
    ] {
        let text = entry(&format!("{line}\n    prelude\n"));
        let m = parse("t.sig", &text).unwrap_or_else(|e| panic!("{line}: {e}"));
        let t = m.types().next().unwrap();
        assert_eq!(t.params().iter().collect::<Vec<_>>(), params, "{line}");
        assert_eq!(t.definition(), def, "{line}");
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
    let text = "\n# a\nmodule std.x\n# b\n\n".to_owned()
        + FN_OK
        + "#c\n#\n"
        + "type T\n    native t_sym\n"
        + "\n"
        + "type U\n    native u_sym\n";
    let m = parse("t.sig", &text).unwrap();
    assert_eq!(m.leading(), "\n# a\n");
    assert_eq!(m.entries()[0].leading(), "# b\n\n");
    assert_eq!(m.entries()[1].leading(), "#c\n#\n");
    assert_eq!(m.entries()[2].leading(), "\n");
    assert_eq!(m.to_string(), text);
}

#[test]
fn a_hash_after_the_start_of_a_line_is_text() {
    let text = entry("type T = { a: int } # not a comment\n    prelude\n");
    let m = parse("t.sig", &text).unwrap();
    assert_eq!(
        m.types().next().unwrap().definition(),
        Some("{ a: int } # not a comment")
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
    assert_eq!(fault("module\n"), (path(""), 1, 7));
    assert_eq!(fault("module std.9\n"), (path("std.9"), 1, 8));
    assert_eq!(fault("prelude Text\n"), (label("Text"), 1, 9));
    assert_eq!(fault("prelude a.b\n"), (label("a.b"), 1, 9));
    assert_eq!(fault("prelude\n"), (label(""), 1, 8));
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
    let text = entry("type T\n    prelude\n    prelude\n");
    assert_eq!(fault(&text), (K::DetailOutsideEntry, 4, 1));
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
    assert_eq!(fault(&entry("type T\n")), (implementation.clone(), 3, 1));
    assert_eq!(
        fault(&entry("type T\nmodule std.y\n")),
        (implementation.clone(), 3, 1)
    );
    assert_eq!(fault(&entry("type T\nwhatever\n")), (implementation, 3, 1));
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
        (unexpected(Detail::Effects, "errors none"), 3, 5)
    );
    assert_eq!(
        fault(&entry("fn f() -> int\n    effects none\n    native f\n")),
        (unexpected(Detail::Errors, "native f"), 4, 5)
    );
    assert_eq!(
        fault(&entry(
            "fn f() -> int\n    effects none\n    errors none\n    effects none\n"
        )),
        (unexpected(Detail::Implementation, "effects none"), 5, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    effects none\n")),
        (unexpected(Detail::Implementation, "effects none"), 3, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    prelude x\n")),
        (unexpected(Detail::Implementation, "prelude x"), 3, 5)
    );
    assert_eq!(
        fault(&entry("type T\n    effects\n")),
        (unexpected(Detail::Implementation, "effects"), 3, 5)
    );
    assert_eq!(
        fault(&entry("fn f() -> int\n    effect none\n")),
        (unexpected(Detail::Effects, "effect none"), 3, 5)
    );
}

#[test]
fn function_lines() {
    let name = |found: &str| K::InvalidName {
        kind: NameKind::Function,
        found: found.to_owned(),
    };
    for (bad, column) in [
        ("Foo", 4),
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
    assert_eq!(fault(&entry("fn (x)\n")), (name(""), 2, 4));
    assert_eq!(fault(&entry("fn\n")), (name(""), 2, 3));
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
    assert_eq!(fault(&entry("type\n")), (name(NameKind::Type, ""), 2, 5));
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
    assert_eq!(fault(&at(" time ,env")), (unknown("time "), 3, 13));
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
    let at = |rest: &str| entry(&format!("type T\n    native{rest}\n"));
    assert_eq!(fault(&at("")), (symbol(""), 3, 11));
    assert_eq!(fault(&at(" Foo")), (symbol("Foo"), 3, 12));
    assert_eq!(fault(&at(" a b")), (symbol("a b"), 3, 12));
    assert_eq!(fault(&at(" a::b")), (symbol("a::b"), 3, 12));
    assert_eq!(fault(&at(" _a")), (symbol("_a"), 3, 12));
    assert!(parse("t.sig", &at(" std_x9_y")).is_ok());
}

#[test]
fn the_first_fault_from_the_top_is_reported() {
    let text = "module std.x\nfn F()\n \nfn f\n";
    let (kind, line, _) = fault(text);
    assert!(matches!(kind, K::InvalidName { .. }));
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
    // A message never runs into another line, so a report stays one line.
    let texts = [
        "\u{FEFF}module std.x\n",
        "module std.x",
        "module std.x\n\rx\n",
        "module std.x \n",
        "x\n",
        "",
        "module std.x\nmodule std.y\n",
        "module std.x\n  y\n",
        "module std.x\nfn f\n",
        "module std.x\nfn f x\n",
        "module std.x\ntype T x\n",
    ];
    for t in texts {
        let e = parse("t.sig", t).unwrap_err();
        let s = e.to_string();
        assert!(!s.contains('\n'), "{s}");
        assert!(s.starts_with("t.sig:"), "{s}");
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
