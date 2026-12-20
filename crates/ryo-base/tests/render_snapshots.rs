//! Snapshot tests of the renderers (task T-G-06: "snapshot tests cover the
//! renderer"). Each snapshot was read and checked against the layout of Ryo
//! 0.1 (`legacy/crates/ryo-core/src/diagnostic.rs`) and the JSON schema of
//! `docs/diagnostics-json.md` before it was committed; the exact-string
//! tests in `src/render/` are their hand-written counterparts.

#![forbid(unsafe_code)]

use ryo_base::render::{TerminalOptions, json_string, render_terminal_all};
use ryo_base::{Diagnostic, Edit, Fix, SourceDb, Span, TextRange, codes};

const MAIN: &str = "\
package app

fn total(items: [Item]) -> int {
\tlet sum = items.map(i => i.price).sum()
  return sum + \"tax\"
}
";

/// A small package and a varied set of diagnostics over it.
fn fixture() -> (SourceDb, Vec<Diagnostic>) {
    let mut db = SourceDb::new();
    let main = db.add("src/main.ryo", MAIN).expect("main");
    let toml = db
        .add(
            "ryo.toml",
            "[package]\nname = \"app\"\r\nedition = \"1\"\r\n",
        )
        .expect("toml");
    let loaded = db
        .load("src/bad.ryo", b"let s = \"caf\xE9\"\n".to_vec())
        .expect("bad");
    let at = |needle: &str| {
        let start = MAIN.find(needle).expect("needle") as u32;
        Span::new(main, TextRange::at(start, needle.len() as u32))
    };
    let body_start = MAIN.find('{').expect("brace") as u32;
    let body = Span::new(main, TextRange::new(body_start, MAIN.len() as u32 - 1));
    let mut diagnostics = vec![
        Diagnostic::new(codes::SRC0001, at("\"tax\""), "cannot add `str` to `int`")
            .with_related(at("sum ="), "`sum` is an `int` from here")
            .with_hint("convert with `int.parse`, or remove the string")
            .with_fix(Fix::manual(
                "remove `+ \"tax\"`",
                vec![Edit::delete(at(" + \"tax\""))],
            )),
        Diagnostic::new(codes::SRC0002, at("i.price"), "tab-indented line"),
        Diagnostic::new(codes::SRC0001, body, "a body over several lines"),
        Diagnostic::new(
            codes::SRC0001,
            Span::new(toml, TextRange::new(10, 14)),
            "a key in a file with CRLF line ends",
        )
        .with_fix(Fix::automatic(
            "rename to `title`",
            vec![Edit::replace(
                Span::new(toml, TextRange::new(10, 14)),
                "title",
            )],
        )),
    ];
    diagnostics.extend(loaded.diagnostics);
    ryo_base::sort_diagnostics(&mut diagnostics, &db);
    (db, diagnostics)
}

fn terminal(color: bool) -> String {
    let (db, diagnostics) = fixture();
    let mut out = String::new();
    let options = if color {
        TerminalOptions::colored()
    } else {
        TerminalOptions::plain()
    };
    render_terminal_all(&mut out, &db, &diagnostics, options).expect("write to String");
    out
}

#[test]
fn terminal_plain() {
    insta::assert_snapshot!("terminal_plain", terminal(false));
}

#[test]
fn terminal_colour() {
    // Escape characters made visible, so the snapshot reads as text.
    insta::assert_snapshot!("terminal_colour", terminal(true).replace('\x1b', "<ESC>"));
}

#[test]
fn colour_differs_from_plain_only_by_escape_sequences() {
    let coloured = terminal(true);
    let mut stripped = String::new();
    let mut rest = coloured.as_str();
    while let Some(i) = rest.find('\x1b') {
        stripped.push_str(&rest[..i]);
        let end = rest[i..].find('m').expect("an SGR sequence ends with m");
        rest = &rest[i + end + 1..];
    }
    stripped.push_str(rest);
    assert_eq!(stripped, terminal(false));
}

#[test]
fn json_document() {
    let (db, diagnostics) = fixture();
    insta::assert_snapshot!("json_document", json_string(&db, &diagnostics));
}
