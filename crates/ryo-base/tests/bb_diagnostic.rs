//! Black-box tests of diagnostics, codes and edits (task T-G-06; spec
//! §29.1(2), §1.3(1); level-3 brief, "The diagnostic code format").
//!
//! - §29.1(2): every diagnostic has a stable code, a severity (error or
//!   warning), a primary source range and a message; the code identifies the
//!   rule of the specification that produced it.
//! - Level-3 brief: a code is three upper-case ASCII letters and four digits;
//!   its rule is an id of `spec/rules.json`, whose identifiers have the forms
//!   `R-<section>-<n>` (with a letter for nested items), `R-<section>-T<t>-<r>`,
//!   `R-<section>-P<p>` and `G-<production>`.
//! - Plan entry: a diagnostic also carries related ranges and edits; `ryo fix`
//!   applies edits (§29.2), so applying them must be exact and must refuse
//!   what cannot be applied.

#![forbid(unsafe_code)]

use ryo_base::{
    Applicability, Code, Diagnostic, Edit, EditError, Fix, Related, Severity, SourceDb, Span,
    TextRange, apply_edits, codes, sort_diagnostics,
};

/// The code form of the level-3 brief.
fn is_code_form(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 7
        && b[..3].iter().all(u8::is_ascii_uppercase)
        && b[3..].iter().all(u8::is_ascii_digit)
}

/// A section number such as `2.1` or `12.10`.
fn is_section(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

fn is_positive(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0')
}

/// The identifier forms of the level-3 brief.
fn is_rule_form(rule: &str) -> bool {
    if let Some(production) = rule.strip_prefix("G-") {
        let mut chars = production.chars();
        return chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    }
    let Some(rest) = rule.strip_prefix("R-") else {
        return false;
    };
    let Some((section, tail)) = rest.split_once('-') else {
        return false;
    };
    if !is_section(section) {
        return false;
    }
    if let Some(table) = tail.strip_prefix('T') {
        return table
            .split_once('-')
            .is_some_and(|(t, r)| is_positive(t) && is_positive(r));
    }
    if let Some(p) = tail.strip_prefix('P') {
        return is_positive(p);
    }
    // `n` or `n` followed by one lower-case letter (`R-3.9-1a`).
    let digits = tail.trim_end_matches(|c: char| c.is_ascii_lowercase());
    is_positive(digits) && tail.len() - digits.len() <= 1
}

// ---------------------------------------------------------------------------
// Codes.
// ---------------------------------------------------------------------------

#[test]
fn every_registered_code_has_the_brief_s_form_a_rule_and_a_title() {
    assert!(Code::all().len() > 0, "ryo-base registers its own codes");
    let mut previous: Option<&str> = None;
    for code in Code::all() {
        let id = code.id();
        assert!(
            is_code_form(id),
            "{id}: three upper-case letters, four digits"
        );
        assert!(
            is_rule_form(code.rule()),
            "{id}: rule {:?} is not a rule identifier of the level-3 scheme",
            code.rule()
        );
        assert!(matches!(
            code.severity(),
            Severity::Error | Severity::Warning
        ));
        assert!(!code.title().trim().is_empty(), "{id}: a title");
        assert!(!code.title().contains('\n'), "{id}: one line");
        assert!(code.registry_file().ends_with(".toml"), "{id}");
        assert_eq!(code.to_string(), id);
        assert_eq!(Code::from_id(id), Some(code), "{id}: found by its id");
        if let Some(previous) = previous {
            assert!(previous < id, "ids are unique and listed in order");
        }
        previous = Some(id);
    }
}

#[test]
fn codes_are_found_only_by_their_exact_id() {
    for id in [
        "", "SRC", "src0001", "SRC001", "SRC00001", "SRC0001 ", " SRC0001", "SRC9999", "R-2.1-1",
    ] {
        assert_eq!(Code::from_id(id), None, "{id:?}");
    }
}

#[test]
fn the_code_for_invalid_utf8_names_section_2_1_item_1() {
    // §2.1(1) "Invalid UTF-8 is a compile error" is the first numbered item
    // of §2.1, so its identifier is `R-2.1-1` in the brief's scheme.
    assert_eq!(codes::SRC0001.id(), "SRC0001");
    assert_eq!(codes::SRC0001.rule(), "R-2.1-1");
    assert_eq!(codes::SRC0001.severity(), Severity::Error);
    // A file longer than the documented limit breaks §1.4.
    assert!(codes::SRC0002.rule().starts_with("R-1.4-"));
    assert_eq!(codes::SRC0002.severity(), Severity::Error);
}

// ---------------------------------------------------------------------------
// Diagnostics.
// ---------------------------------------------------------------------------

#[test]
fn a_diagnostic_has_the_four_parts_of_section_29_1_2() {
    let mut db = SourceDb::new();
    let f = db.add("src/main.ryo", "let x = 1\n").expect("f");
    let span = db.file(f).span(TextRange::new(4, 5));
    let d = Diagnostic::new(codes::SRC0001, span, "a message");
    assert_eq!(d.code(), codes::SRC0001);
    assert_eq!(
        d.severity(),
        codes::SRC0001.severity(),
        "severity from the code"
    );
    assert!(d.is_error());
    assert_eq!(d.span(), span);
    assert_eq!(d.span().file, f, "the primary range names its file");
    assert_eq!(d.message(), "a message");
    assert_eq!(d.rule(), codes::SRC0001.rule(), "the code names the rule");
    assert!(d.related().is_empty() && d.hints().is_empty() && d.fixes().is_empty());
}

#[test]
fn related_ranges_hints_and_fixes_keep_their_order() {
    let mut db = SourceDb::new();
    let a = db.add("a.ryo", "0123456789").expect("a");
    let b = db.add("b.ryo", "0123456789").expect("b");
    let fix1 = Fix::automatic("first", vec![Edit::insert(a, 0, "x")]);
    let fix2 = Fix::manual(
        "second",
        vec![Edit::delete(Span::new(b, TextRange::new(1, 2)))],
    );
    let mut d = Diagnostic::new(codes::SRC0002, Span::new(a, TextRange::new(1, 2)), "m")
        .with_related(Span::new(b, TextRange::new(3, 4)), "in another file")
        .with_hint("hint one")
        .with_fix(fix1.clone());
    d.push_related(Related::new(
        Span::new(a, TextRange::new(5, 6)),
        "same file",
    ));
    d.push_hint("hint two");
    d.push_fix(fix2.clone());
    let related: Vec<(Span, &str)> = d
        .related()
        .iter()
        .map(|r| (r.span, r.message.as_str()))
        .collect();
    assert_eq!(
        related,
        [
            (Span::new(b, TextRange::new(3, 4)), "in another file"),
            (Span::new(a, TextRange::new(5, 6)), "same file"),
        ]
    );
    assert_eq!(d.hints(), ["hint one", "hint two"]);
    assert_eq!(d.fixes(), [fix1, fix2]);
    assert_eq!(d.fixes()[0].applicability, Applicability::Automatic);
    assert_eq!(d.fixes()[1].applicability, Applicability::Manual);
}

#[test]
fn sorting_orders_by_file_name_then_range_then_code_then_message() {
    let mut db = SourceDb::new();
    // Added in the opposite order of their names.
    let z = db.add("z.ryo", "0123456789").expect("z");
    let a = db.add("a.ryo", "0123456789").expect("a");
    let mut foreign_db = SourceDb::new();
    for i in 0..4 {
        foreign_db.add(format!("{i}"), "").expect("added");
    }
    let foreign = foreign_db.find("3").expect("there");
    let d = |file, start, end, code, message: &str| {
        Diagnostic::new(code, Span::new(file, TextRange::new(start, end)), message)
    };
    let expected = vec![
        d(a, 0, 5, codes::SRC0001, "m"),
        d(a, 1, 2, codes::SRC0001, "b"),
        d(a, 1, 2, codes::SRC0002, "a"),
        d(a, 1, 3, codes::SRC0001, "a"),
        d(z, 0, 1, codes::SRC0001, "a"),
        d(z, 0, 1, codes::SRC0001, "b"),
        d(foreign, 0, 0, codes::SRC0001, "unknown files last"),
    ];
    // Several shuffles of the same set sort to the same order (determinism).
    for rotation in 0..expected.len() {
        let mut shuffled = expected.clone();
        shuffled.rotate_left(rotation);
        shuffled.reverse();
        sort_diagnostics(&mut shuffled, &db);
        assert_eq!(shuffled, expected, "rotation {rotation}");
    }
}

// ---------------------------------------------------------------------------
// Edits.
// ---------------------------------------------------------------------------

#[test]
fn edits_apply_in_text_order_whatever_order_they_come_in() {
    let text = "let x = 1 + 2";
    let edits = [
        (TextRange::new(12, 13), "3"),     // 2 -> 3
        (TextRange::new(0, 3), "var"),     // let -> var
        (TextRange::new(8, 9), ""),        // delete 1
        (TextRange::empty(13), " // sum"), // append
        (TextRange::new(4, 5), "total"),   // x -> total
    ];
    assert_eq!(
        apply_edits(text, &edits),
        Ok("var total =  + 3 // sum".to_owned())
    );
    assert_eq!(apply_edits(text, &[]), Ok(text.to_owned()));
}

#[test]
fn insertions_at_one_offset_keep_the_order_given() {
    let text = "ab";
    assert_eq!(
        apply_edits(
            text,
            &[
                (TextRange::empty(1), "1"),
                (TextRange::empty(1), "2"),
                (TextRange::empty(1), "3")
            ]
        ),
        Ok("a123b".to_owned())
    );
    // An insertion at the start of a replaced range goes before the replacement.
    assert_eq!(
        apply_edits(
            "abcd",
            &[(TextRange::new(1, 3), "X"), (TextRange::empty(1), "<")]
        ),
        Ok("a<Xd".to_owned())
    );
    // An insertion at the end of a replaced range goes after it: they touch.
    assert_eq!(
        apply_edits(
            "abcd",
            &[(TextRange::empty(3), ">"), (TextRange::new(1, 3), "X")]
        ),
        Ok("aX>d".to_owned())
    );
}

#[test]
fn touching_edits_apply_and_overlapping_edits_are_refused() {
    assert_eq!(
        apply_edits(
            "abcdef",
            &[(TextRange::new(2, 4), "-"), (TextRange::new(0, 2), "+")]
        ),
        Ok("+-ef".to_owned())
    );
    let overlap = apply_edits(
        "abcdef",
        &[(TextRange::new(1, 4), "x"), (TextRange::new(3, 5), "y")],
    );
    assert!(
        matches!(overlap, Err(EditError::Overlap { .. })),
        "{overlap:?}"
    );
    let inside = apply_edits(
        "abcdef",
        &[(TextRange::new(1, 4), "x"), (TextRange::empty(2), "y")],
    );
    assert!(
        matches!(inside, Err(EditError::Overlap { .. })),
        "an insertion strictly inside a replaced range: {inside:?}"
    );
    let same = apply_edits(
        "abcdef",
        &[(TextRange::new(1, 3), "x"), (TextRange::new(1, 3), "y")],
    );
    assert!(matches!(same, Err(EditError::Overlap { .. })), "{same:?}");
}

#[test]
fn edits_outside_the_text_or_inside_a_character_are_refused() {
    assert!(matches!(
        apply_edits("abc", &[(TextRange::new(2, 4), "x")]),
        Err(EditError::OutOfBounds { len: 3, .. })
    ));
    assert!(matches!(
        apply_edits("abc", &[(TextRange::empty(9), "x")]),
        Err(EditError::OutOfBounds { .. })
    ));
    // 'é' occupies bytes 1..3; '😀' 3..7.
    for range in [
        TextRange::new(2, 3),
        TextRange::new(1, 2),
        TextRange::empty(4),
        TextRange::new(3, 6),
    ] {
        assert!(
            matches!(
                apply_edits("aé😀b", &[(range, "x")]),
                Err(EditError::NotCharBoundary { .. })
            ),
            "{range:?}"
        );
    }
    assert_eq!(
        apply_edits("aé😀b", &[(TextRange::new(1, 7), "-")]),
        Ok("a-b".to_owned())
    );
}

#[test]
fn edit_constructors_make_the_documented_shapes() {
    let mut db = SourceDb::new();
    let f = db.add("f.ryo", "abc").expect("f");
    let span = Span::new(f, TextRange::new(1, 2));
    assert_eq!(Edit::insert(f, 2, "x").span, Span::empty(f, 2));
    assert_eq!(Edit::insert(f, 2, "x").replacement, "x");
    assert_eq!(Edit::delete(span).replacement, "");
    assert_eq!(Edit::delete(span).span, span);
    assert_eq!(Edit::replace(span, "y").replacement, "y");
    let fix = Fix::automatic("t", vec![Edit::delete(span)]);
    assert_eq!(
        (fix.title.as_str(), fix.applicability, fix.edits.len()),
        ("t", Applicability::Automatic, 1)
    );
    assert_eq!(
        Fix::manual("t", vec![]).applicability,
        Applicability::Manual
    );
}

#[test]
fn the_database_applies_edits_across_files_without_changing_itself() {
    let mut db = SourceDb::new();
    let a = db.add("a.ryo", "let old = 1\nuse(old)\n").expect("a");
    let b = db.add("b.ryo", "old()").expect("b");
    let c = db.add("c.ryo", "untouched").expect("c");
    // A rename touching two files, edits given in no particular order.
    let edits = vec![
        Edit::replace(Span::new(b, TextRange::new(0, 3)), "new"),
        Edit::replace(Span::new(a, TextRange::new(16, 19)), "new"),
        Edit::replace(Span::new(a, TextRange::new(4, 7)), "new"),
    ];
    let out = db.apply_edits(&edits).expect("applies");
    assert_eq!(
        out,
        [
            (a, "let new = 1\nuse(new)\n".to_owned()),
            (b, "new()".to_owned())
        ],
        "one text per touched file, ordered by file id"
    );
    assert_eq!(db.file(a).text(), "let old = 1\nuse(old)\n", "unchanged");
    assert_eq!(db.file(b).text(), "old()");
    assert!(out.iter().all(|(f, _)| *f != c));

    // Writing the results back keeps the ids.
    for (file, text) in out {
        db.set_text(file, text).expect("set");
    }
    assert_eq!(db.find("a.ryo"), Some(a));
    assert_eq!(db.file(a).line_text(1), Some("use(new)"));
}

#[test]
fn the_database_refuses_edits_it_cannot_apply_and_names_the_file() {
    let mut db = SourceDb::new();
    let a = db.add("a.ryo", "abc").expect("a");
    let b = db.add("b.ryo", "xyz").expect("b");
    let err = db
        .apply_edits(&[
            Edit::insert(a, 0, "ok"),
            Edit::replace(Span::new(b, TextRange::new(0, 2)), "1"),
            Edit::replace(Span::new(b, TextRange::new(1, 3)), "2"),
        ])
        .expect_err("overlap in b");
    assert_eq!(err.file, b);
    assert!(matches!(err.error, EditError::Overlap { .. }));

    let mut other = SourceDb::new();
    for i in 0..5 {
        other.add(format!("{i}"), "").expect("added");
    }
    let foreign = other.find("4").expect("there");
    let err = db
        .apply_edits(&[Edit::insert(foreign, 0, "x")])
        .expect_err("unknown file");
    assert_eq!(err.file, foreign);
    assert_eq!(err.error, EditError::UnknownFile);
}

#[test]
fn edits_to_a_file_with_a_byte_order_mark_count_from_after_the_mark() {
    // §2.1(1) ignores the mark, so offsets (and therefore edits) count in the
    // text without it.
    let mut db = SourceDb::new();
    let loaded = db
        .load("m.ryo", b"\xEF\xBB\xBFlet x".to_vec())
        .expect("added");
    let out = db
        .apply_edits(&[Edit::replace(
            Span::new(loaded.file, TextRange::new(4, 5)),
            "y",
        )])
        .expect("applies");
    assert_eq!(out, [(loaded.file, "let y".to_owned())]);
}
