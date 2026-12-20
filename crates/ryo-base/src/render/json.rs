//! The JSON renderer. The schema is documented, with an example, in
//! `crates/ryo-base/docs/diagnostics-json.md`; this module is its
//! implementation and must change only together with that document.

use crate::{Applicability, Diagnostic, Encoding, Severity, SourceDb, Span};
use std::fmt::{self, Write};

/// The value of the document's `format` member.
pub const JSON_FORMAT: &str = "ryo-diagnostics";

/// The version of the schema written by this crate. It changes when a
/// member is removed or its meaning changes; adding a member does not
/// change it, so readers ignore members they do not know.
pub const JSON_VERSION: u32 = 1;

/// Writes `diagnostics` as one JSON document, on one line, followed by a
/// line feed:
///
/// ```text
/// {"format":"ryo-diagnostics","version":1,"summary":{"errors":1,"warnings":0},"diagnostics":[…]}
/// ```
///
/// Diagnostics appear in the order given (sort them first with
/// [`crate::sort_diagnostics`] for deterministic output). Members always
/// appear in the documented order, every member is always present, and
/// nothing depends on the environment, so equal inputs give equal bytes.
///
/// # Errors
///
/// Only those of `out`.
pub fn render_json<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostics: &[Diagnostic],
) -> fmt::Result {
    render_json_as(out, db, diagnostics, Diagnostic::severity)
}

/// [`render_json`] with the severity of each diagnostic given by
/// `severity`, so that tests can render warnings before any warning code is
/// registered.
fn render_json_as<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostics: &[Diagnostic],
    severity: impl Fn(&Diagnostic) -> Severity,
) -> fmt::Result {
    let errors = diagnostics
        .iter()
        .filter(|d| severity(d) == Severity::Error)
        .count();
    let warnings = diagnostics.len() - errors;
    write!(
        out,
        "{{\"format\":\"{JSON_FORMAT}\",\"version\":{JSON_VERSION},\
         \"summary\":{{\"errors\":{errors},\"warnings\":{warnings}}},\"diagnostics\":["
    )?;
    for (i, diagnostic) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        write_diagnostic(out, db, diagnostic, severity(diagnostic))?;
    }
    out.write_str("]}\n")
}

/// Writes one diagnostic as the JSON object that appears in the document's
/// `diagnostics` array, for callers that stream diagnostics one per line.
///
/// # Errors
///
/// Only those of `out`.
pub fn render_json_diagnostic<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostic: &Diagnostic,
) -> fmt::Result {
    write_diagnostic(out, db, diagnostic, diagnostic.severity())
}

fn write_diagnostic<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostic: &Diagnostic,
    severity: Severity,
) -> fmt::Result {
    let code = diagnostic.code();
    write!(out, "{{\"code\":\"{}\",\"rule\":", code.id())?;
    write_str(out, code.rule())?;
    write!(out, ",\"severity\":\"{severity}\",\"message\":")?;
    write_str(out, diagnostic.message())?;
    out.write_str(",\"primary\":")?;
    write_location(out, db, diagnostic.span())?;

    out.write_str(",\"related\":[")?;
    for (i, related) in diagnostic.related().iter().enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        out.write_str("{\"location\":")?;
        write_location(out, db, related.span)?;
        out.write_str(",\"message\":")?;
        write_str(out, &related.message)?;
        out.write_char('}')?;
    }

    out.write_str("],\"hints\":[")?;
    for (i, hint) in diagnostic.hints().iter().enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        write_str(out, hint)?;
    }

    out.write_str("],\"fixes\":[")?;
    for (i, fix) in diagnostic.fixes().iter().enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        out.write_str("{\"title\":")?;
        write_str(out, &fix.title)?;
        let applicability = match fix.applicability {
            Applicability::Automatic => "automatic",
            Applicability::Manual => "manual",
        };
        write!(out, ",\"applicability\":\"{applicability}\",\"edits\":[")?;
        for (j, edit) in fix.edits.iter().enumerate() {
            if j > 0 {
                out.write_char(',')?;
            }
            out.write_str("{\"location\":")?;
            write_location(out, db, edit.span)?;
            out.write_str(",\"replacement\":")?;
            write_str(out, &edit.replacement)?;
            out.write_char('}')?;
        }
        out.write_str("]}")?;
    }
    out.write_str("]}")
}

/// `diagnostics` as a JSON document, as [`render_json`] writes it.
#[must_use]
pub fn json_string(db: &SourceDb, diagnostics: &[Diagnostic]) -> String {
    let mut out = String::new();
    // Writing to a `String` cannot fail.
    let _ = render_json(&mut out, db, diagnostics);
    out
}

fn write_location<W: Write + ?Sized>(out: &mut W, db: &SourceDb, span: Span) -> fmt::Result {
    let file = db.get(span.file);
    out.write_str("{\"file\":")?;
    match file {
        Some(f) => write_str(out, f.name())?,
        None => out.write_str("null")?,
    }
    for (key, offset) in [("start", span.start()), ("end", span.end())] {
        write!(out, ",\"{key}\":{{\"offset\":{offset},")?;
        match file {
            Some(f) => {
                let index = f.line_index();
                let clamped = index.floor_char_boundary(offset);
                let p = index.position(clamped, Encoding::Utf32).unwrap_or_default();
                write!(out, "\"line\":{},\"column\":{}}}", p.line + 1, p.column + 1)?;
            }
            None => out.write_str("\"line\":null,\"column\":null}")?,
        }
    }
    out.write_char('}')
}

/// Writes `s` as a JSON string: `"` and `\` escaped, control characters as
/// `\n`, `\r`, `\t`, `\b`, `\f` or `\u00XX`, everything else as UTF-8.
fn write_str<W: Write + ?Sized>(out: &mut W, s: &str) -> fmt::Result {
    out.write_char('"')?;
    let mut from = 0;
    for (i, b) in s.bytes().enumerate() {
        let escape = match b {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0x08 => "\\b",
            0x0C => "\\f",
            0x00..=0x1F => "",
            _ => continue,
        };
        out.write_str(&s[from..i])?;
        if escape.is_empty() {
            write!(out, "\\u{b:04x}")?;
        } else {
            out.write_str(escape)?;
        }
        from = i + 1;
    }
    out.write_str(&s[from..])?;
    out.write_char('"')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edit, Fix, TextRange, codes};
    use serde_json::{Value, json};

    #[test]
    fn a_document_written_out() {
        let mut db = SourceDb::new();
        let file = db.add("src/a.ryo", "let é = 1\n").unwrap();
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(file, TextRange::new(4, 6)),
            "say \"why\"",
        )
        .with_related(Span::empty(file, 0), "here")
        .with_hint("h")
        .with_fix(Fix::manual(
            "f",
            vec![Edit::replace(Span::new(file, TextRange::new(4, 6)), "e")],
        ));
        let expected = concat!(
            r#"{"format":"ryo-diagnostics","version":1,"summary":{"errors":1,"warnings":0},"diagnostics":["#,
            r#"{"code":"SRC0001","rule":"R-2.1-1","severity":"error","message":"say \"why\"","#,
            r#""primary":{"file":"src/a.ryo","start":{"offset":4,"line":1,"column":5},"end":{"offset":6,"line":1,"column":6}},"#,
            r#""related":[{"location":{"file":"src/a.ryo","start":{"offset":0,"line":1,"column":1},"end":{"offset":0,"line":1,"column":1}},"message":"here"}],"#,
            r#""hints":["h"],"#,
            r#""fixes":[{"title":"f","applicability":"manual","edits":[{"location":{"file":"src/a.ryo","start":{"offset":4,"line":1,"column":5},"end":{"offset":6,"line":1,"column":6}},"replacement":"e"}]}]}"#,
            "]}\n"
        );
        assert_eq!(json_string(&db, &[d]), expected);
    }

    #[test]
    fn the_output_is_valid_json_with_the_documented_shape() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "x\r\ny\n😀z").unwrap();
        let tricky = "quote \" backslash \\ newline \n tab \t nul \u{0} esc \u{1B} del \u{7F} é";
        let ds = vec![
            Diagnostic::new(codes::SRC0002, Span::new(a, TextRange::new(3, 4)), tricky),
            Diagnostic::new(codes::SRC0001, Span::new(a, TextRange::new(6, 11)), "m")
                .with_fix(Fix::automatic("t", vec![Edit::insert(a, 11, tricky)])),
        ];
        let text = json_string(&db, &ds);
        assert!(text.ends_with("}\n") && !text[..text.len() - 1].contains('\n'));
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["format"], "ryo-diagnostics");
        assert_eq!(v["version"], 1);
        assert_eq!(v["summary"], json!({"errors": 2, "warnings": 0}));
        let first = &v["diagnostics"][0];
        assert_eq!(first["message"], tricky);
        assert_eq!(first["code"], "SRC0002");
        assert_eq!(first["rule"], "R-1.4-P1");
        assert_eq!(first["severity"], "error");
        assert_eq!(
            first["primary"],
            json!({"file": "a.ryo",
                   "start": {"offset": 3, "line": 2, "column": 1},
                   "end": {"offset": 4, "line": 2, "column": 2}})
        );
        assert_eq!(first["related"], json!([]));
        assert_eq!(first["hints"], json!([]));
        assert_eq!(first["fixes"], json!([]));
        let second = &v["diagnostics"][1];
        // The start (inside "😀") is moved back to the character's start,
        // column 1; the end (past the text) is clamped to it: "😀z" is two
        // characters, so column 3.
        assert_eq!(
            second["primary"]["start"],
            json!({"offset": 6, "line": 3, "column": 1})
        );
        assert_eq!(
            second["primary"]["end"],
            json!({"offset": 11, "line": 3, "column": 3})
        );
        assert_eq!(second["fixes"][0]["applicability"], "automatic");
        assert_eq!(second["fixes"][0]["edits"][0]["replacement"], tricky);
        // Members appear in the documented order.
        let keys: Vec<&str> = [
            "\"code\"",
            "\"rule\"",
            "\"severity\"",
            "\"message\"",
            "\"primary\"",
            "\"related\"",
            "\"hints\"",
            "\"fixes\"",
        ]
        .to_vec();
        let mut at = 0;
        for k in keys {
            let found = text[at..].find(k).expect(k);
            at += found;
        }
    }

    #[test]
    fn out_of_range_offsets_are_kept_and_unknown_files_are_null() {
        let mut db = SourceDb::new();
        db.add("a.ryo", "é").unwrap();
        let a = db.find("a.ryo").unwrap();
        let mut other = SourceDb::new();
        other.add("x", "").unwrap();
        let foreign = other.add("y", "").unwrap();
        let ds = [
            Diagnostic::new(codes::SRC0001, Span::new(a, TextRange::new(1, 9)), "m"),
            Diagnostic::new(codes::SRC0001, Span::empty(foreign, 0), "m"),
        ];
        let v: Value = serde_json::from_str(&json_string(&db, &ds)).unwrap();
        assert_eq!(
            v["diagnostics"][0]["primary"],
            json!({"file": "a.ryo",
                   "start": {"offset": 1, "line": 1, "column": 1},
                   "end": {"offset": 9, "line": 1, "column": 2}})
        );
        assert_eq!(
            v["diagnostics"][1]["primary"],
            json!({"file": null,
                   "start": {"offset": 0, "line": null, "column": null},
                   "end": {"offset": 0, "line": null, "column": null}})
        );
    }

    #[test]
    fn the_documented_example_is_what_the_renderer_writes() {
        let doc = include_str!("../../docs/diagnostics-json.md");
        let block = doc
            .split("```json\n")
            .nth(1)
            .and_then(|rest| rest.split("```").next())
            .expect("the schema document has a json example");
        let documented: Value = serde_json::from_str(block).unwrap();
        let mut db = SourceDb::new();
        let loaded = db
            .load("src/bad.ryo", b"let s = \"caf\xE9\"\n".to_vec())
            .unwrap();
        let written: Value = serde_json::from_str(&json_string(&db, &loaded.diagnostics)).unwrap();
        assert_eq!(written, documented);
    }

    #[test]
    fn warnings_are_counted_and_labelled() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "x").unwrap();
        let ds = [
            Diagnostic::new(codes::SRC0001, Span::empty(a, 0), "w"),
            Diagnostic::new(codes::SRC0002, Span::empty(a, 1), "e"),
        ];
        let mut out = String::new();
        let as_warning = |d: &Diagnostic| {
            if d.code() == codes::SRC0001 {
                Severity::Warning
            } else {
                Severity::Error
            }
        };
        render_json_as(&mut out, &db, &ds, as_warning).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["summary"], json!({"errors": 1, "warnings": 1}));
        assert_eq!(v["diagnostics"][0]["severity"], "warning");
        assert_eq!(v["diagnostics"][1]["severity"], "error");
    }

    #[test]
    fn an_empty_list_is_a_valid_document() {
        let db = SourceDb::new();
        assert_eq!(
            json_string(&db, &[]),
            "{\"format\":\"ryo-diagnostics\",\"version\":1,\"summary\":{\"errors\":0,\"warnings\":0},\"diagnostics\":[]}\n"
        );
    }

    #[test]
    fn one_object_per_diagnostic_for_streaming() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "x").unwrap();
        let mut line = String::new();
        render_json_diagnostic(
            &mut line,
            &db,
            &Diagnostic::new(codes::SRC0001, Span::empty(a, 0), "m"),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["code"], "SRC0001");
    }
}
