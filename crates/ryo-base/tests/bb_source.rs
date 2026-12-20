//! Black-box tests of the source database and of spans (task T-G-06; spec
//! §2.1(1), §1.4, §29.1(2)).
//!
//! - §2.1(1): a source file is UTF-8; a byte order mark *at the start* is
//!   ignored; invalid UTF-8 is a compile error. So a mark at the start is not
//!   part of the text any tool sees (offsets, lines and columns start after
//!   it), a mark anywhere else is an ordinary character, and every kind of
//!   invalid UTF-8 produces an error diagnostic whose code names rule
//!   `R-2.1-1` (the first numbered item of §2.1, in the identifier scheme of
//!   the level-3 brief).
//! - §1.4: a source file of 4 MiB must be supported.
//! - §29.1(2) and the plan entry: spans name their file, so a span can be
//!   resolved to its file's name without any other context.

#![forbid(unsafe_code)]

use ryo_base::{
    Diagnostic, Encoding, FileId, MAX_FILE_LEN, Position, Severity, SourceDb, SourceError, Span,
    TextRange, codes,
};

const BOM: &str = "\u{FEFF}";

/// The checks every diagnostic for invalid UTF-8 must pass (§2.1(1), §29.1(2)).
fn assert_invalid_utf8_diagnostic(db: &SourceDb, file: FileId, d: &Diagnostic, what: &str) {
    assert_eq!(d.code(), codes::SRC0001, "{what}");
    assert_eq!(d.rule(), "R-2.1-1", "{what}: invalid UTF-8 is §2.1 item 1");
    assert_eq!(d.severity(), Severity::Error, "{what}: a compile error");
    assert!(d.is_error(), "{what}");
    assert_eq!(d.span().file, file, "{what}: the span names the file");
    let source = db.file(file);
    assert!(
        d.span().end() <= source.len(),
        "{what}: span inside the text"
    );
    assert!(
        source.slice(d.span().range).is_some(),
        "{what}: span on character boundaries"
    );
    assert!(!d.message().is_empty(), "{what}: a message (§29.1(2))");
}

// ---------------------------------------------------------------------------
// §2.1(1): UTF-8.
// ---------------------------------------------------------------------------

#[test]
fn valid_utf8_loads_without_diagnostics() {
    let mut db = SourceDb::new();
    let bytes = "let s = \"naïve 🦀\"\r\nlet t = s\n".as_bytes().to_vec();
    let loaded = db.load("src/main.ryo", bytes.clone()).expect("loads");
    assert!(loaded.diagnostics.is_empty());
    let file = db.file(loaded.file);
    assert_eq!(file.text().as_bytes(), &bytes[..]);
    assert!(!file.has_bom());
    assert!(!file.had_invalid_utf8());
    assert_eq!(file.name(), "src/main.ryo");
}

#[test]
fn every_kind_of_invalid_utf8_is_an_error_with_rule_r_2_1_1() {
    let cases: [(&str, &[u8]); 11] = [
        ("a lone 0xFF", b"let x = 1\n\xFF\n"),
        ("a lone continuation byte", b"\x80abc"),
        ("an overlong encoding of '/'", b"a\xC0\xAFb"),
        ("an overlong three-byte encoding", b"\xE0\x80\xAF"),
        ("an encoded surrogate", b"x = \xED\xA0\x80"),
        ("a code point above U+10FFFF", b"\xF4\x90\x80\x80"),
        ("a five-byte form", b"\xF8\x88\x80\x80\x80"),
        ("a sequence cut off at the end of the file", b"abc\xE2\x82"),
        ("a UTF-16 little-endian byte order mark", b"\xFF\xFEa\x00"),
        ("a cut-off UTF-8 byte order mark", b"\xEF\xBBx"),
        (
            "a byte order mark then invalid bytes",
            b"\xEF\xBB\xBFok\xFF",
        ),
    ];
    for (what, bytes) in cases {
        let mut db = SourceDb::new();
        let loaded = db.load("bad.ryo", bytes.to_vec()).expect("always added");
        assert!(
            !loaded.diagnostics.is_empty(),
            "{what}: §2.1(1) makes invalid UTF-8 a compile error"
        );
        for d in &loaded.diagnostics {
            assert_invalid_utf8_diagnostic(&db, loaded.file, d, what);
        }
        assert!(db.file(loaded.file).had_invalid_utf8(), "{what}");
    }
}

#[test]
fn separate_invalid_runs_are_each_reported_and_the_rest_is_kept() {
    // §29.1(3): a check reports every error it can find. Two invalid bytes
    // separated by valid text are two places, each with its diagnostic, and
    // the valid text around them is kept so the rest of the file can be
    // checked.
    let mut db = SourceDb::new();
    let loaded = db
        .load("two.ryo", b"a\xFFb\nc\xFEd\n".to_vec())
        .expect("added");
    assert_eq!(loaded.diagnostics.len(), 2);
    let file = db.file(loaded.file);
    let (first, second) = (&loaded.diagnostics[0], &loaded.diagnostics[1]);
    assert!(first.span().end() <= second.span().start());
    for d in &loaded.diagnostics {
        assert_invalid_utf8_diagnostic(&db, loaded.file, d, "two runs");
        assert_eq!(file.slice(d.span().range), Some("\u{FFFD}"));
    }
    assert_eq!(file.line_count(), 3);
    assert_eq!(file.line_text(0), Some("a\u{FFFD}b"));
    assert_eq!(file.line_text(1), Some("c\u{FFFD}d"));
    assert_eq!(file.line_index().line_of(second.span().start()), 1);
}

/// Runs of several adjacent invalid sequences (each byte below is invalid on
/// its own, and nothing valid lies between them).
const RUNS: [&[u8]; 3] = [b"a\xFF\xFEb", b"a\xC0\xAFb", b"a\x80\x80\x80b"];

#[test]
fn a_run_of_adjacent_invalid_bytes_is_one_diagnostic_over_its_replacement() {
    // Documented API contract of `SourceDb::load` (no spec clause fixes the
    // count): one SRC0001 diagnostic per run, whose span covers exactly the
    // replacement characters of the run and nothing valid around them.
    for bytes in RUNS {
        let mut db = SourceDb::new();
        let loaded = db.load("run.ryo", bytes.to_vec()).expect("added");
        assert_eq!(loaded.diagnostics.len(), 1, "{bytes:?}");
        let file = db.file(loaded.file);
        let span = loaded.diagnostics[0].span();
        let covered = file.slice(span.range).expect("on boundaries");
        assert!(
            !covered.is_empty() && covered.chars().all(|c| c == '\u{FFFD}'),
            "{bytes:?}: the span covers {covered:?}"
        );
        assert_eq!(span.start(), 1, "{bytes:?}: starts after `a`");
        assert_eq!(&file.text()[span.end() as usize..], "b", "{bytes:?}");
    }
}

#[test]
fn a_run_of_adjacent_invalid_bytes_becomes_one_replacement_character() {
    // Documented API contract of `SourceDb::load`, not a spec clause: "Each
    // run of invalid UTF-8 becomes one U+FFFD in the text and one SRC0001
    // diagnostic on it" (also `SourceFile`: "Each run of invalid UTF-8 is
    // replaced by U+FFFD"). Either the documentation or the decoding must
    // change so that they agree.
    let mut wrong = Vec::new();
    for bytes in RUNS {
        let mut db = SourceDb::new();
        let loaded = db.load("run.ryo", bytes.to_vec()).expect("added");
        let text = db.file(loaded.file).text().to_owned();
        if text != "a\u{FFFD}b" {
            wrong.push(format!("{bytes:?} -> {text:?}"));
        }
    }
    assert!(wrong.is_empty(), "not one U+FFFD per run: {wrong:?}");
}

// ---------------------------------------------------------------------------
// §2.1(1): a byte order mark at the start is ignored.
// ---------------------------------------------------------------------------

#[test]
fn a_leading_byte_order_mark_is_not_part_of_the_text() {
    let mut db = SourceDb::new();
    let loaded = db
        .load("a.ryo", b"\xEF\xBB\xBFlet x\nlet y".to_vec())
        .expect("added");
    assert!(loaded.diagnostics.is_empty(), "a mark is not an error");
    let file = db.file(loaded.file);
    assert!(file.has_bom());
    assert_eq!(file.text(), "let x\nlet y");
    assert_eq!(file.len(), 11);
    assert_eq!(file.slice(TextRange::new(0, 3)), Some("let"));
    for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
        assert_eq!(file.position(0, encoding), Ok(Position::new(0, 0)));
        assert_eq!(file.position(6, encoding), Ok(Position::new(1, 0)));
        assert_eq!(file.offset(Position::new(0, 0), encoding), Ok(0));
    }
    assert_eq!(file.full_span().range, TextRange::new(0, 11));

    // The same through `add` and `set_text`.
    let added = db.add("b.ryo", format!("{BOM}let x")).expect("added");
    assert!(db.file(added).has_bom());
    assert_eq!(db.file(added).text(), "let x");
    db.set_text(added, format!("{BOM}let z")).expect("set");
    assert!(db.file(added).has_bom());
    assert_eq!(db.file(added).text(), "let z");
    db.set_text(added, "let w").expect("set");
    assert!(!db.file(added).has_bom());
    assert_eq!(db.file(added).text(), "let w");
}

#[test]
fn a_byte_order_mark_alone_gives_an_empty_text() {
    let mut db = SourceDb::new();
    let loaded = db.load("a.ryo", b"\xEF\xBB\xBF".to_vec()).expect("added");
    assert!(loaded.diagnostics.is_empty());
    let file = db.file(loaded.file);
    assert!(file.has_bom());
    assert!(file.is_empty());
    assert_eq!(file.line_count(), 1);
    assert_eq!(file.position(0, Encoding::Utf16), Ok(Position::new(0, 0)));
}

#[test]
fn a_byte_order_mark_that_is_not_at_the_start_is_kept() {
    // Only a mark *at the start* is ignored: one anywhere else, including a
    // second mark right after the first, is a character of the text (that the
    // lexer then judges).
    let mut db = SourceDb::new();
    let loaded = db
        .load("mid.ryo", b"x\xEF\xBB\xBFy".to_vec())
        .expect("added");
    assert!(loaded.diagnostics.is_empty());
    let file = db.file(loaded.file);
    assert!(!file.has_bom());
    assert_eq!(file.text(), "x\u{FEFF}y");
    assert_eq!(file.position(4, Encoding::Utf8), Ok(Position::new(0, 4)));
    assert_eq!(file.position(4, Encoding::Utf16), Ok(Position::new(0, 2)));

    let twice = db
        .load("twice.ryo", b"\xEF\xBB\xBF\xEF\xBB\xBFx".to_vec())
        .expect("added");
    let file = db.file(twice.file);
    assert!(file.has_bom());
    assert_eq!(file.text(), "\u{FEFF}x");

    let added = db.add("twice2.ryo", format!("{BOM}{BOM}x")).expect("added");
    assert_eq!(db.file(added).text(), "\u{FEFF}x");

    let later_line = db
        .load("line2.ryo", b"a\n\xEF\xBB\xBFb".to_vec())
        .expect("added");
    let file = db.file(later_line.file);
    assert!(!file.has_bom());
    assert_eq!(file.line_text(1), Some("\u{FEFF}b"));
}

#[test]
fn offsets_of_an_invalid_file_with_a_mark_exclude_the_mark() {
    let mut db = SourceDb::new();
    let loaded = db
        .load("m.ryo", b"\xEF\xBB\xBFab\xFFc".to_vec())
        .expect("added");
    let file = db.file(loaded.file);
    assert!(file.has_bom());
    assert!(!file.text().starts_with(BOM));
    assert_eq!(loaded.diagnostics.len(), 1);
    let span = loaded.diagnostics[0].span();
    assert_eq!(span.start(), 2, "offsets count from after the mark");
    assert_eq!(file.slice(span.range), Some("\u{FFFD}"));
}

// ---------------------------------------------------------------------------
// §1.4: a source file of at least 4 MiB.
// ---------------------------------------------------------------------------

#[test]
fn a_four_mebibyte_file_is_accepted() {
    const LEN: usize = 4 * 1024 * 1024;
    const { assert!(MAX_FILE_LEN as usize >= LEN) };
    let mut bytes = b"let x = 1\n".repeat(LEN / 10);
    bytes.resize(LEN, b'a');
    let mut db = SourceDb::new();
    let loaded = db.load("big.ryo", bytes).expect("added");
    assert!(
        loaded.diagnostics.is_empty(),
        "§1.4: a 4 MiB file must be supported"
    );
    let file = db.file(loaded.file);
    assert_eq!(file.len() as usize, LEN);
    assert_eq!(file.line_count() as usize, LEN / 10 + 1);
    let last = file.line_count() - 1;
    let end = file
        .position(file.len(), Encoding::Utf16)
        .expect("in range");
    assert_eq!(end.line, last);
}

// ---------------------------------------------------------------------------
// File identity.
// ---------------------------------------------------------------------------

#[test]
fn file_ids_are_stable_and_names_are_unique() {
    let mut db = SourceDb::new();
    assert!(db.is_empty());
    let a = db.add("src/a.ryo", "a").expect("a");
    let b = db.add("src/b.ryo", "b").expect("b");
    let toml = db.add("ryo.toml", "[package]\n").expect("toml");
    assert_eq!((a.index(), b.index(), toml.index()), (0, 1, 2));
    assert_eq!(db.len(), 3);
    assert_eq!(db.find("src/b.ryo"), Some(b));
    assert_eq!(db.find("src/c.ryo"), None);
    assert_eq!(
        db.iter().map(|f| f.name()).collect::<Vec<_>>(),
        ["src/a.ryo", "src/b.ryo", "ryo.toml"]
    );

    // Replacing a text keeps the id and the name; other ids are unaffected.
    db.set_text(b, "bb\nbb").expect("set");
    assert_eq!(db.find("src/b.ryo"), Some(b));
    assert_eq!(db.file(b).id(), b);
    assert_eq!(db.file(b).text(), "bb\nbb");
    assert_eq!(
        db.file(b).line_count(),
        2,
        "the line index follows the text"
    );
    assert_eq!(db.file(a).text(), "a");

    // A name is taken once, through `add` and through `load`.
    assert!(matches!(
        db.add("src/a.ryo", "again"),
        Err(SourceError::DuplicateName { existing, .. }) if existing == a
    ));
    assert!(matches!(
        db.load("ryo.toml", b"x".to_vec()),
        Err(SourceError::DuplicateName { existing, .. }) if existing == toml
    ));
    assert_eq!(db.len(), 3, "a refused file is not added");
}

#[test]
fn a_file_id_from_another_database_is_not_resolved() {
    let mut big = SourceDb::new();
    for i in 0..5 {
        big.add(format!("f{i}.ryo"), "").expect("added");
    }
    let foreign = big.find("f4.ryo").expect("there");
    let mut small = SourceDb::new();
    small.add("only.ryo", "x").expect("added");
    assert!(small.get(foreign).is_none());
    assert!(matches!(
        small.set_text(foreign, "y"),
        Err(SourceError::UnknownFile { file }) if file == foreign
    ));
}

#[test]
#[should_panic]
fn asking_for_a_foreign_file_panics() {
    let mut big = SourceDb::new();
    big.add("a.ryo", "").expect("added");
    let foreign = big.add("b.ryo", "").expect("added");
    let small = SourceDb::new();
    let _ = small.file(foreign);
}

#[test]
fn set_text_takes_valid_text_so_the_file_is_no_longer_invalid() {
    let mut db = SourceDb::new();
    let loaded = db.load("x.ryo", b"\xFF".to_vec()).expect("added");
    assert!(db.file(loaded.file).had_invalid_utf8());
    db.set_text(loaded.file, "fixed").expect("set");
    assert!(!db.file(loaded.file).had_invalid_utf8());
}

// ---------------------------------------------------------------------------
// Spans name their file.
// ---------------------------------------------------------------------------

#[test]
fn spans_name_their_file() {
    let mut db = SourceDb::new();
    let a = db.add("a.ryo", "0123456789").expect("a");
    let b = db.add("b.ryo", "0123456789").expect("b");
    let range = TextRange::new(2, 5);
    let in_a = db.file(a).span(range);
    let in_b = db.file(b).span(range);
    assert_eq!(in_a.file, a);
    assert_eq!(in_b.file, b);
    assert_ne!(in_a, in_b, "one range in two files is two spans");
    assert_eq!(in_a.range, in_b.range);
    // From a span alone, through the database, to the file's name and back.
    for span in [in_a, in_b] {
        let name = db.get(span.file).expect("issued here").name();
        assert_eq!(db.find(name), Some(span.file));
        assert_eq!(db.file(span.file).slice(span.range), Some("234"));
    }
    assert_eq!(Span::new(a, range), in_a);
    assert_eq!(Span::empty(b, 3), Span::new(b, TextRange::empty(3)));
    assert!(!in_a.contains_span(in_b), "containment never crosses files");
    assert!(in_a.contains_span(Span::new(a, TextRange::new(3, 4))));
    assert_eq!(
        in_a.cover(Span::new(a, TextRange::new(7, 8))),
        Span::new(a, TextRange::new(2, 8))
    );
    assert_eq!(db.file(a).full_span(), Span::new(a, TextRange::new(0, 10)));
}

#[test]
fn spans_are_small_copy_values() {
    fn copy_send_sync<T: Copy + Send + Sync>() {}
    copy_send_sync::<Span>();
    copy_send_sync::<FileId>();
    // The documented sizes: 12 bytes, and no extra cost for `Option`.
    assert_eq!(std::mem::size_of::<Span>(), 12);
    assert_eq!(std::mem::size_of::<Option<Span>>(), 12);
    assert_eq!(std::mem::size_of::<Option<FileId>>(), 4);
}

#[test]
#[should_panic]
fn covering_spans_of_two_files_panics() {
    let mut db = SourceDb::new();
    let a = db.add("a.ryo", "xx").expect("a");
    let b = db.add("b.ryo", "xx").expect("b");
    let _ = Span::empty(a, 0).cover(Span::empty(b, 0));
}

#[test]
fn spans_order_by_file_then_range() {
    let mut db = SourceDb::new();
    let first = db.add("z.ryo", "0123456789").expect("z");
    let second = db.add("a.ryo", "0123456789").expect("a");
    let mut spans = vec![
        Span::new(second, TextRange::new(0, 1)),
        Span::new(first, TextRange::new(4, 6)),
        Span::new(first, TextRange::new(4, 5)),
        Span::new(first, TextRange::new(1, 9)),
    ];
    spans.sort();
    assert_eq!(
        spans,
        [
            Span::new(first, TextRange::new(1, 9)),
            Span::new(first, TextRange::new(4, 5)),
            Span::new(first, TextRange::new(4, 6)),
            Span::new(second, TextRange::new(0, 1)),
        ]
    );
}

#[test]
fn line_text_and_slice_follow_the_text() {
    let mut db = SourceDb::new();
    let f = db.add("f.ryo", "ab\r\ncé\rd\n").expect("f");
    let file = db.file(f);
    assert_eq!(file.line_count(), 3);
    assert_eq!(file.line_text(0), Some("ab"));
    assert_eq!(file.line_text(1), Some("cé\rd"), "a lone U+000D is content");
    assert_eq!(file.line_text(2), Some(""));
    assert_eq!(file.line_text(3), None);
    assert_eq!(file.slice(TextRange::new(4, 7)), Some("cé"));
    assert_eq!(file.slice(TextRange::new(4, 6)), None, "inside 'é'");
    assert_eq!(file.slice(TextRange::new(0, 99)), None, "past the end");
}
