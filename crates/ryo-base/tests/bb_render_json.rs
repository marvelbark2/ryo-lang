//! Black-box tests of the JSON renderer against its documented schema (task
//! T-G-06: "the JSON form has a documented schema"; spec §29.1(2), §1.3(1)).
//!
//! The schema is read from `docs/diagnostics-json.md` itself: every member
//! table of the document (Document, Diagnostic, Related, Fix, Edit, Location,
//! Point) is parsed, and every object the renderer writes must have exactly
//! the documented members, in the documented order, with the documented
//! types. So a member that is written but not documented, or documented but
//! not written, fails here. Semantic checks follow the document's prose:
//! lines and columns from 1, columns in Unicode scalar values, offsets as
//! recorded, `null` only for a file the database does not hold, one line of
//! output, RFC 8259 escaping, and §2.1's line terminators and byte order mark.

#![forbid(unsafe_code)]

use ryo_base::render::{JSON_FORMAT, JSON_VERSION, json_string, render_json_diagnostic};
use ryo_base::{Code, Diagnostic, Edit, FileId, Fix, SourceDb, Span, TextRange, codes};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use std::fmt;

// ---------------------------------------------------------------------------
// JSON that keeps the order of members.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum J {
    Null,
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl<'de> Deserialize<'de> for J {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<J, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = J;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_none<E>(self) -> Result<J, E> {
                Ok(J::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<J, E> {
                Ok(J::Bool(v))
            }
            fn visit_u64<E>(self, v: u64) -> Result<J, E> {
                Ok(J::Int(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<J, E> {
                Ok(J::Int(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<J, E> {
                Ok(J::Float(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<J, E> {
                Ok(J::Str(v.to_owned()))
            }
            fn visit_string<E>(self, v: String) -> Result<J, E> {
                Ok(J::Str(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = a.next_element()? {
                    items.push(item);
                }
                Ok(J::Arr(items))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<J, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = a.next_entry::<String, J>()? {
                    members.push(member);
                }
                Ok(J::Obj(members))
            }
        }
        d.deserialize_any(V)
    }
}

impl J {
    fn get(&self, key: &str) -> &J {
        match self {
            J::Obj(members) => members
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v)
                .unwrap_or_else(|| panic!("no member {key:?} in {self:?}")),
            _ => panic!("{self:?} is not an object"),
        }
    }
    fn at(&self, i: usize) -> &J {
        match self {
            J::Arr(items) => &items[i],
            _ => panic!("{self:?} is not an array"),
        }
    }
    fn items(&self) -> &[J] {
        match self {
            J::Arr(items) => items,
            _ => panic!("{self:?} is not an array"),
        }
    }
    fn str(&self) -> &str {
        match self {
            J::Str(s) => s,
            _ => panic!("{self:?} is not a string"),
        }
    }
    fn int(&self) -> i128 {
        match self {
            J::Int(n) => *n,
            _ => panic!("{self:?} is not an integer"),
        }
    }
    /// A copy without the member `key` of any object, at any depth.
    fn without(&self, key: &str) -> J {
        match self {
            J::Arr(items) => J::Arr(items.iter().map(|i| i.without(key)).collect()),
            J::Obj(members) => J::Obj(
                members
                    .iter()
                    .filter(|(k, _)| k != key)
                    .map(|(k, v)| (k.clone(), v.without(key)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }
}

fn parse(text: &str) -> J {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

// ---------------------------------------------------------------------------
// The schema, read from the document.
// ---------------------------------------------------------------------------

const DOC: &str = include_str!("../docs/diagnostics-json.md");

#[derive(Debug)]
struct Member {
    name: String,
    ty: String,
    meaning: String,
}

#[derive(Debug)]
struct Table {
    name: String,
    members: Vec<Member>,
}

/// Every member table of the document, by the heading above it.
fn schema() -> Vec<Table> {
    let mut tables: Vec<Table> = Vec::new();
    let mut heading = String::new();
    for line in DOC.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            heading = h.trim().to_owned();
            continue;
        }
        let Some(row) = line.strip_prefix('|') else {
            continue;
        };
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        if cells.len() < 3 || cells[0] == "Member" || cells[0].starts_with("---") {
            continue;
        }
        let name = cells[0].trim_matches('`').to_owned();
        let member = Member {
            name,
            ty: cells[1].to_owned(),
            meaning: cells[2].to_owned(),
        };
        match tables.last_mut() {
            Some(t) if t.name == heading => t.members.push(member),
            _ => tables.push(Table {
                name: heading.clone(),
                members: vec![member],
            }),
        }
    }
    tables
}

/// The members of an object documented inline in a meaning cell, as
/// "`errors`: …; `warnings`: …".
fn inline_members(meaning: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = meaning;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        let name = &after[..close];
        let tail = &after[close + 1..];
        if tail.starts_with(':') {
            out.push(name.to_owned());
        }
        rest = tail;
    }
    out
}

/// Checks `value` against the documented type `ty`, collecting every
/// departure from the schema.
fn validate(tables: &[Table], ty: &str, value: &J, path: &str, problems: &mut Vec<String>) {
    let ty = ty.trim();
    if let Some(element) = ty.strip_prefix("array of ") {
        match value {
            J::Arr(items) => {
                for (i, item) in items.iter().enumerate() {
                    validate(tables, element, item, &format!("{path}[{i}]"), problems);
                }
            }
            other => problems.push(format!("{path}: expected an array, got {other:?}")),
        }
        return;
    }
    let ok = match ty {
        "string" => matches!(value, J::Str(_)),
        "integer" => matches!(value, J::Int(_)),
        "string or null" => matches!(value, J::Str(_) | J::Null),
        "integer or null" => matches!(value, J::Int(_) | J::Null),
        _ => {
            let Some(table) = tables.iter().find(|t| t.name == ty) else {
                problems.push(format!("{path}: the schema names no type {ty:?}"));
                return;
            };
            validate_object(tables, table, value, path, problems);
            return;
        }
    };
    if !ok {
        problems.push(format!("{path}: expected {ty}, got {value:?}"));
    }
}

fn validate_object(
    tables: &[Table],
    table: &Table,
    value: &J,
    path: &str,
    problems: &mut Vec<String>,
) {
    let J::Obj(members) = value else {
        problems.push(format!(
            "{path}: expected a {} object, got {value:?}",
            table.name
        ));
        return;
    };
    let written: Vec<&str> = members.iter().map(|(k, _)| k.as_str()).collect();
    let documented: Vec<&str> = table.members.iter().map(|m| m.name.as_str()).collect();
    if written != documented {
        problems.push(format!(
            "{path}: members {written:?}, but the schema of {} documents {documented:?} in that order",
            table.name
        ));
    }
    for member in &table.members {
        let Some((_, v)) = members.iter().find(|(k, _)| *k == member.name) else {
            continue;
        };
        let here = format!("{path}.{}", member.name);
        if member.ty == "object" {
            // An object documented inline in the meaning cell (`summary`).
            let inner = inline_members(&member.meaning);
            match v {
                J::Obj(m) => {
                    let keys: Vec<&str> = m.iter().map(|(k, _)| k.as_str()).collect();
                    if keys != inner {
                        problems.push(format!("{here}: members {keys:?}, documented {inner:?}"));
                    }
                    for (k, x) in m {
                        if !matches!(x, J::Int(n) if *n >= 0) {
                            problems.push(format!("{here}.{k}: expected a count, got {x:?}"));
                        }
                    }
                }
                other => problems.push(format!("{here}: expected an object, got {other:?}")),
            }
        } else {
            validate(tables, &member.ty, v, &here, problems);
        }
    }
}

/// Validates a whole document against the schema and the prose of the
/// document, panicking with every problem found.
fn assert_conforms(db: &SourceDb, diagnostics: &[Diagnostic], text: &str) {
    let tables = schema();
    let mut problems = Vec::new();

    // Output: UTF-8, one document on one line, followed by a line feed.
    if !text.ends_with('\n') || text.matches('\n').count() != 1 {
        problems.push("the document is not one line followed by one line feed".to_owned());
    }
    if text.bytes().filter(|&b| b < 0x20).any(|b| b != b'\n') {
        problems.push("a raw control character is written".to_owned());
    }

    let document = parse(text);
    let Some(top) = tables.iter().find(|t| t.name == "Document") else {
        panic!("the schema has no Document table");
    };
    validate_object(&tables, top, &document, "$", &mut problems);

    // Values the document fixes.
    if document.get("format") != &J::Str(JSON_FORMAT.to_owned()) || JSON_FORMAT != "ryo-diagnostics"
    {
        problems.push("format is not \"ryo-diagnostics\"".to_owned());
    }
    if document.get("version") != &J::Int(i128::from(JSON_VERSION)) || JSON_VERSION != 1 {
        problems.push("version is not 1".to_owned());
    }
    let list = document.get("diagnostics").items();
    if list.len() != diagnostics.len() {
        problems.push(format!(
            "{} diagnostics written for {}",
            list.len(),
            diagnostics.len()
        ));
    }
    let errors = diagnostics.iter().filter(|d| d.is_error()).count() as i128;
    let summary = document.get("summary");
    if summary.get("errors").int() != errors
        || summary.get("warnings").int() != diagnostics.len() as i128 - errors
    {
        problems.push(format!(
            "summary {summary:?} does not count the diagnostics"
        ));
    }

    for (i, (written, d)) in list.iter().zip(diagnostics).enumerate() {
        let path = format!("$.diagnostics[{i}]");
        let code = written.get("code").str();
        if Code::from_id(code) != Some(d.code()) {
            problems.push(format!("{path}.code {code:?} is not {}", d.code()));
        }
        if written.get("rule").str() != d.rule() {
            problems.push(format!("{path}.rule is not {}", d.rule()));
        }
        if written.get("severity").str() != d.severity().as_str() {
            problems.push(format!("{path}.severity is not {}", d.severity()));
        }
        if written.get("message").str() != d.message() {
            problems.push(format!("{path}.message is not the message"));
        }
        check_location(
            db,
            d.span(),
            written.get("primary"),
            &format!("{path}.primary"),
            &mut problems,
        );
        for (j, r) in d.related().iter().enumerate() {
            let w = written.get("related").at(j);
            check_location(
                db,
                r.span,
                w.get("location"),
                &format!("{path}.related[{j}]"),
                &mut problems,
            );
            if w.get("message").str() != r.message {
                problems.push(format!("{path}.related[{j}].message differs"));
            }
        }
        let hints: Vec<&str> = written.get("hints").items().iter().map(J::str).collect();
        if hints != d.hints() {
            problems.push(format!("{path}.hints {hints:?}"));
        }
        for (j, fix) in d.fixes().iter().enumerate() {
            let w = written.get("fixes").at(j);
            if w.get("title").str() != fix.title {
                problems.push(format!("{path}.fixes[{j}].title differs"));
            }
            let applicability = match fix.applicability {
                ryo_base::Applicability::Automatic => "automatic",
                ryo_base::Applicability::Manual => "manual",
            };
            if w.get("applicability").str() != applicability {
                problems.push(format!(
                    "{path}.fixes[{j}].applicability is not {applicability}"
                ));
            }
            for (k, edit) in fix.edits.iter().enumerate() {
                let e = w.get("edits").at(k);
                check_location(
                    db,
                    edit.span,
                    e.get("location"),
                    &format!("{path}.fixes[{j}].edits[{k}]"),
                    &mut problems,
                );
                if e.get("replacement").str() != edit.replacement {
                    problems.push(format!("{path}.fixes[{j}].edits[{k}].replacement differs"));
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "the JSON does not conform to docs/diagnostics-json.md:\n  - {}\n{text}",
        problems.join("\n  - ")
    );
}

/// The prose of the Location and Point tables: the file's name or `null`;
/// offsets as recorded; line and column from 1, the column in scalar values,
/// computed after clamping to the text and back to a character start; both
/// `null` exactly when the file is.
fn check_location(db: &SourceDb, span: Span, written: &J, path: &str, problems: &mut Vec<String>) {
    let file = db.get(span.file);
    match (file, written.get("file")) {
        (Some(f), J::Str(name)) if name == f.name() => {}
        (None, J::Null) => {}
        (_, other) => problems.push(format!("{path}.file is {other:?}")),
    }
    for (key, offset) in [("start", span.start()), ("end", span.end())] {
        let point = written.get(key);
        if point.get("offset") != &J::Int(offset.into()) {
            problems.push(format!("{path}.{key}.offset is not the recorded {offset}"));
        }
        let expected = file.map(|f| {
            let text = f.text();
            let mut o = (offset as usize).min(text.len());
            while !text.is_char_boundary(o) {
                o -= 1;
            }
            let before = &text[..o];
            let line = before.matches('\n').count() + 1;
            let start = before.rfind('\n').map_or(0, |i| i + 1);
            let column = text[start..o].chars().count() + 1;
            (line as i128, column as i128)
        });
        let got = (point.get("line"), point.get("column"));
        match (expected, got) {
            (Some((line, column)), (J::Int(l), J::Int(c))) if *l == line && *c == column => {}
            (None, (J::Null, J::Null)) => {}
            (e, g) => problems.push(format!(
                "{path}.{key}: expected (line, column) {e:?}, got {g:?}"
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// Fixtures.
// ---------------------------------------------------------------------------

const MAIN: &str = "fn main() {\r\n  let s = \"😀é\"\r\n}\n";

fn foreign_file() -> FileId {
    let mut other = SourceDb::new();
    for i in 0..8 {
        other.add(format!("other{i}.ryo"), "").expect("added");
    }
    other.find("other7.ryo").expect("there")
}

/// A database and diagnostics that reach every object kind of the schema
/// and every edge case its prose names.
fn fixture() -> (SourceDb, Vec<Diagnostic>) {
    let mut db = SourceDb::new();
    let main = db.add("src/main.ryo", MAIN).expect("main");
    let toml = db
        .add("ryo.toml", "\u{FEFF}[package]\nname = \"x\"\n")
        .expect("toml");
    let odd = db.add("src/odd \"name\" \\ é.ryo", "a\rb").expect("odd");
    let foreign = foreign_file();
    let at = |needle: &str| {
        let start = MAIN.find(needle).expect("needle") as u32;
        Span::new(main, TextRange::at(start, needle.len() as u32))
    };
    let name = Span::new(toml, TextRange::new(10, 14));

    let full = Diagnostic::new(codes::SRC0001, at("\"😀é\""), "a full diagnostic")
        .with_related(name, "the name is set here")
        .with_related(at("main"), "in `main`")
        .with_hint("first hint")
        .with_hint("a hint with \"quotes\", a \\ and a\ttab")
        .with_fix(Fix::automatic(
            "quote it",
            vec![
                Edit::insert(main, at("let").start(), "// "),
                Edit::delete(at("😀")),
            ],
        ))
        .with_fix(Fix::manual(
            "rename the package",
            vec![Edit::replace(name, "app"), Edit::insert(toml, 0, "# x\n")],
        ))
        .with_fix(Fix::manual("nothing to edit", vec![]));
    let lone_cr = Diagnostic::new(
        codes::SRC0002,
        Span::new(odd, TextRange::new(2, 3)),
        "after a lone CR",
    );
    let unknown = Diagnostic::new(
        codes::SRC0001,
        Span::new(foreign, TextRange::new(3, 9)),
        "a file the database does not hold",
    )
    .with_related(Span::new(main, TextRange::new(999, 1000)), "past the end")
    .with_related(
        Span::new(main, TextRange::new(25, 26)),
        "inside a character",
    );
    let mut control = String::new();
    for c in (0u8..0x20).map(char::from) {
        control.push(c);
    }
    let escapes = Diagnostic::new(
        codes::SRC0001,
        Span::new(toml, TextRange::new(0, 0)),
        format!("controls {control} quote \" backslash \\ delete \u{7F} é😀 \u{2028} end"),
    );
    (db, vec![full, lone_cr, unknown, escapes])
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[test]
fn the_schema_document_has_every_table() {
    let names: Vec<String> = schema().into_iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        [
            "Document",
            "Diagnostic",
            "Related",
            "Fix",
            "Edit",
            "Location",
            "Point"
        ]
    );
}

#[test]
fn a_full_document_conforms_to_the_schema() {
    let (db, diagnostics) = fixture();
    let text = json_string(&db, &diagnostics);
    assert_conforms(&db, &diagnostics, &text);
}

#[test]
fn points_follow_section_2_1_and_the_document_s_units() {
    let (db, diagnostics) = fixture();
    let doc = parse(&json_string(&db, &diagnostics));
    let point = |d: usize, path: &[&str]| {
        let mut v = doc.get("diagnostics").at(d);
        for p in path {
            v = match p.parse::<usize>() {
                Ok(i) => v.at(i),
                Err(_) => v.get(p),
            };
        }
        (
            v.get("offset").int(),
            v.get("line").clone(),
            v.get("column").clone(),
        )
    };
    let some = |l: i128, c: i128| (J::Int(l), J::Int(c));
    let (o, l, c) = point(0, &["primary", "start"]);
    // `"😀é"` starts on line 2 (after CRLF) at character 11 of the line.
    assert_eq!((o, (l, c)), (23, some(2, 11)));
    let (o, l, c) = point(0, &["primary", "end"]);
    // Four characters later, although eight bytes later: columns count scalars.
    assert_eq!((o, (l, c)), (31, some(2, 15)));
    // ryo.toml starts with a byte order mark, which is not counted (§2.1(1)).
    let (o, l, c) = point(0, &["related", "0", "location", "start"]);
    assert_eq!((o, (l, c)), (10, some(2, 1)));
    // A lone U+000D does not end a line (§2.1(2)).
    let (o, l, c) = point(1, &["primary", "start"]);
    assert_eq!((o, (l, c)), (2, some(1, 3)));
    // A file the database does not hold.
    let (o, l, c) = point(2, &["primary", "start"]);
    assert_eq!((o, (l, c)), (3, (J::Null, J::Null)));
    assert_eq!(
        doc.get("diagnostics").at(2).get("primary").get("file"),
        &J::Null
    );
    // Past the end: the offset as recorded; line and column of the end of the text.
    let (o, l, c) = point(2, &["related", "0", "location", "start"]);
    assert_eq!((o, (l, c)), (999, some(4, 1)));
    // Inside 😀 (bytes 24..28): back to the start of the character.
    let (o, l, c) = point(2, &["related", "1", "location", "end"]);
    assert_eq!((o, (l, c)), (26, some(2, 12)));
}

#[test]
fn strings_are_escaped_as_rfc_8259_requires_and_otherwise_written_as_themselves() {
    let (db, diagnostics) = fixture();
    let text = json_string(&db, &diagnostics);
    let doc = parse(&text);
    // Everything round-trips exactly through a conforming parser.
    assert_eq!(
        doc.get("diagnostics").at(3).get("message").str(),
        diagnostics[3].message()
    );
    assert_eq!(
        doc.get("diagnostics")
            .at(1)
            .get("primary")
            .get("file")
            .str(),
        "src/odd \"name\" \\ é.ryo"
    );
    assert_eq!(
        doc.get("diagnostics").at(0).get("hints").at(1).str(),
        diagnostics[0].hints()[1]
    );
    // Non-ASCII characters are written as themselves, not as \u escapes.
    assert!(text.contains("é😀"), "{text}");
    assert!(text.contains("\u{2028}"), "{text}");
    // Control characters are escaped (no raw byte below 0x20 but the final LF).
    assert!(text.bytes().filter(|&b| b < 0x20).eq(*b"\n"), "{text:?}");
    for escape in ["\\n", "\\r", "\\t", "\\b", "\\f", "\\\"", "\\\\"] {
        assert!(text.contains(escape), "{escape} missing");
    }
}

#[test]
fn an_empty_run_is_a_complete_document() {
    let db = SourceDb::new();
    let text = json_string(&db, &[]);
    assert_conforms(&db, &[], &text);
    assert_eq!(
        text,
        "{\"format\":\"ryo-diagnostics\",\"version\":1,\"summary\":{\"errors\":0,\"warnings\":0},\"diagnostics\":[]}\n"
    );
}

#[test]
fn a_streamed_diagnostic_is_the_object_of_the_document() {
    let (db, diagnostics) = fixture();
    let doc = parse(&json_string(&db, &diagnostics));
    let tables = schema();
    let table = tables
        .iter()
        .find(|t| t.name == "Diagnostic")
        .expect("table");
    for (i, d) in diagnostics.iter().enumerate() {
        let mut line = String::new();
        render_json_diagnostic(&mut line, &db, d).expect("a String never fails");
        assert!(!line.contains('\n'), "one object per line: {line:?}");
        let streamed = parse(&line);
        let mut problems = Vec::new();
        validate_object(&tables, table, &streamed, "$", &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(&streamed, doc.get("diagnostics").at(i));
    }
}

#[test]
fn equal_inputs_give_equal_bytes() {
    let (db, mut diagnostics) = fixture();
    ryo_base::sort_diagnostics(&mut diagnostics, &db);
    let first = json_string(&db, &diagnostics);
    let (db2, mut again) = fixture();
    again.reverse();
    ryo_base::sort_diagnostics(&mut again, &db2);
    assert_eq!(json_string(&db2, &again), first);
    assert_eq!(json_string(&db, &diagnostics), first);
}

#[test]
fn the_documented_example_is_what_the_renderer_writes() {
    // The example of docs/diagnostics-json.md: byte 0xE9 at offset 12 of
    // `src/bad.ryo`. The message's wording is implementation-defined (§1.3),
    // so it is left out of the comparison.
    let start = DOC
        .find("```json\n")
        .expect("the document has a JSON example")
        + 8;
    let end = start + DOC[start..].find("```").expect("closed");
    let example = parse(&DOC[start..end]);
    let mut db = SourceDb::new();
    let loaded = db
        .load("src/bad.ryo", b"let s = \"caf\xE9\"\n".to_vec())
        .expect("added");
    let text = json_string(&db, &loaded.diagnostics);
    assert_conforms(&db, &loaded.diagnostics, &text);
    assert_eq!(parse(&text).without("message"), example.without("message"));
}
