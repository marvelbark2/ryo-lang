//! The cases of `conformance/02-lexical` and `conformance/03-grammar` against
//! the loader of source files and the parser alone (§1.3(1), §29.8).
//!
//! A reject case names the rules that refuse its program. The parser must
//! report exactly those, or none of them where a later part of the compiler
//! is the judge; such cases are listed in [`LATER`] and must stay silent
//! here, so that the list cannot keep a case that the parser has come to
//! refuse. The program of a case of any other kind must parse without an
//! error. Of what else a case expects (warnings, results, responses) nothing
//! is looked at: the suite command of `ryo-conform` runs whole cases once
//! `ryo-driver` can check a program.
//!
//! The cases of `conformance/29-tools/fmt` are here too, against the formatter
//! alone, since each holds the files of its program as they are to be laid out
//! (§29.2): see [`layout_cases`].
//!
//! The manifests are read here with `toml`, not with the loader of
//! `ryo-conform`: that crate stands above this one.

#[path = "fmt/steps.rs"]
mod steps;

use ryo_base::SourceDb;
use ryo_syntax::parse::decl;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Reject cases whose rule is not the parser's to judge, each with the reason.
const LATER: &[(&str, &str)] = &[
    ("02-lexical/numbers/reject-binary-too-large", VALUE),
    ("02-lexical/numbers/reject-decimal-19-digits", VALUE),
    ("02-lexical/numbers/reject-decimal-19-zeros", VALUE),
    ("02-lexical/numbers/reject-decimal-out-of-range", VALUE),
    ("02-lexical/numbers/reject-hexadecimal-too-large", VALUE),
    ("02-lexical/numbers/reject-int-too-large", VALUE),
    (
        "02-lexical/numbers/reject-int-too-large-behind-a-minus",
        VALUE,
    ),
    ("03-grammar/decl/error/reject-status-above-599", STATUS),
    ("03-grammar/decl/error/reject-status-below-400", STATUS),
];
const VALUE: &str = "the checker works out the value of a literal";
const STATUS: &str = "the checker compares the status with its range";

fn suite() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

/// The files below `dir` that `wanted` accepts, in the order of their paths.
fn files(dir: &Path, wanted: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut paths: Vec<PathBuf> = entries.map(|e| e.expect("an entry").path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            files(&path, wanted, out);
        } else if wanted(&path) {
            out.push(path);
        }
    }
}

struct Case {
    /// The path of its directory below `conformance/`.
    id: String,
    kind: String,
    rejected_by: BTreeSet<String>,
    /// The rules reported over all files of the program.
    found: BTreeSet<String>,
    /// The same reports, for a message.
    reports: Vec<String>,
}

fn read(manifest: &Path) -> Case {
    let dir = manifest.parent().expect("a case directory");
    let id = dir.strip_prefix(suite()).expect("a path below the suite");
    let id = id.to_str().expect("a UTF-8 path").replace('\\', "/");
    let text = fs::read_to_string(manifest).expect("a manifest");
    let table: toml::Table = text.parse().unwrap_or_else(|e| panic!("{id}: {e}"));
    let rejected_by = table
        .get("expect")
        .and_then(|e| e.get("rejected_by"))
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
        .map(|r| r.as_str().expect("a rule id").to_owned())
        .collect();
    let mut sources = Vec::new();
    files(
        dir,
        &|p| p.extension().is_some_and(|e| e == "ryo"),
        &mut sources,
    );
    assert!(!sources.is_empty(), "{id}: no source file");
    let (mut found, mut reports) = (BTreeSet::new(), Vec::new());
    for path in sources {
        let name = path.strip_prefix(dir).expect("a file of the case");
        let name = name.to_str().expect("a UTF-8 path");
        let mut db = SourceDb::new();
        let bytes = fs::read(&path).expect("a source file");
        let loaded = db.load(name, bytes).expect("a first file");
        let text = db.get(loaded.file).expect("the file just loaded").text();
        let parse = decl::parse(text, loaded.file);
        assert_eq!(parse.syntax().full_text(), text, "{id}: {name} lost text");
        let all = loaded.diagnostics.iter().chain(&parse.diagnostics);
        for d in all.filter(|d| d.is_error()) {
            reports.push(format!("{name}: {d:?}"));
            found.insert(d.rule().to_owned());
        }
    }
    let kind = table
        .get("kind")
        .and_then(|k| k.as_str())
        .expect("a kind")
        .to_owned();
    Case {
        id,
        kind,
        rejected_by,
        found,
        reports,
    }
}

/// Every case of one part is judged; the disagreements are listed together.
fn check(part: &str, at_least: usize) {
    let mut manifests = Vec::new();
    let named = |p: &Path| p.file_name().is_some_and(|n| n == "case.toml");
    files(&suite().join(part), &named, &mut manifests);
    let cases: Vec<Case> = manifests.iter().map(|m| read(m)).collect();
    assert!(
        cases.len() >= at_least,
        "{part}: only {} cases",
        cases.len()
    );

    let later: BTreeMap<_, _> = LATER.iter().copied().collect();
    let mut wrong = Vec::new();
    for case in &cases {
        let expected = match case.kind.as_str() {
            "reject" if later.contains_key(case.id.as_str()) => BTreeSet::new(),
            "reject" => {
                assert!(!case.rejected_by.is_empty(), "{}: names no rule", case.id);
                case.rejected_by.clone()
            }
            _ => BTreeSet::new(),
        };
        if case.found != expected {
            wrong.push(format!(
                "{} ({}): expected {expected:?}, found {:?}\n    {}",
                case.id,
                case.kind,
                case.found,
                case.reports.join("\n    "),
            ));
        }
    }
    for id in later.keys().filter(|id| id.starts_with(part)) {
        let listed = cases.iter().any(|c| c.id == *id && c.kind == "reject");
        assert!(
            listed,
            "{id} is listed as judged later, and is no reject case"
        );
    }
    assert!(
        wrong.is_empty(),
        "{} of {}:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

#[test]
fn lexical_cases() {
    check("02-lexical", 270);
}

#[test]
fn expression_cases() {
    check("03-grammar/expr", 450);
}

#[test]
fn declaration_cases() {
    check("03-grammar/decl", 530);
}

#[test]
fn markup_cases() {
    check("03-grammar/markup", 140);
}

/// The files below `dir` by their paths from there, which `/` divides.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut paths = Vec::new();
    if dir.is_dir() {
        files(dir, &|_| true, &mut paths);
    }
    let read = |path: PathBuf| {
        let name = path.strip_prefix(dir).expect("a path below it");
        let name = name.to_str().expect("a UTF-8 path").replace('\\', "/");
        (name, fs::read(&path).expect("a file"))
    };
    paths.into_iter().map(read).collect()
}

/// `line` for a message: as it is, or quoted if some of it cannot be seen.
fn visible(line: &str) -> String {
    let hidden = |c: char| c.is_control() || c == '\u{feff}';
    if line.contains(hidden) || line.ends_with(' ') {
        format!("{line:?}")
    } else {
        line.to_owned()
    }
}

/// The lines from the first to the last in which two texts differ, those of
/// `expected` after a `-` and those of `found` after a `+`.
fn difference(expected: &[u8], found: &[u8]) -> String {
    let lines = |bytes: &[u8]| -> Vec<String> {
        let text = String::from_utf8_lossy(bytes);
        text.split('\n').map(visible).collect()
    };
    let (expected, found) = (lines(expected), lines(found));
    let pairs = expected.iter().zip(&found);
    let before = pairs.take_while(|(a, b)| a == b).count();
    let (expected, found) = (&expected[before..], &found[before..]);
    let pairs = expected.iter().rev().zip(found.iter().rev());
    let after = pairs.take_while(|(a, b)| a == b).count();
    let mut out = format!("from line {}:", before + 1);
    for (sign, lines) in [('-', expected), ('+', found)] {
        for line in &lines[..lines.len() - after] {
            out.push_str(&format!("\n    {sign} {line}"));
        }
    }
    out
}

/// Each case holds the files of a program twice: in `package/` as somebody
/// wrote them, and in `layout/`, under the same paths, as the formatter must
/// leave them, byte for byte. It must leave those of `layout/` as they are,
/// and change nothing in either that [`same`](ryo_syntax::fmt::same) can see.
#[test]
fn layout_cases() {
    let root = suite().join("29-tools/fmt");
    let named = |p: &Path| p.file_name().is_some_and(|n| n == "case.toml");
    let mut manifests = Vec::new();
    if root.is_dir() {
        files(&root, &named, &mut manifests);
    }
    assert!(manifests.len() >= 80, "only {} cases", manifests.len());

    let mut wrong = Vec::new();
    for manifest in &manifests {
        let dir = manifest.parent().expect("a case directory");
        let id = dir.strip_prefix(&root).expect("a path below the cases");
        let (package, layout) = (tree(&dir.join("package")), tree(&dir.join("layout")));
        let mut failed = |name: &str, what: String| {
            wrong.push(format!("{}: {name}: {what}", id.display()));
        };
        if !package.keys().any(|name| name.ends_with(".ryo")) {
            failed("package", "it holds no source file".to_owned());
        }
        for name in layout.keys().filter(|name| !package.contains_key(*name)) {
            failed(name, "it is in `layout/` only".to_owned());
        }
        for (name, source) in &package {
            let Some(expected) = layout.get(name) else {
                failed(name, "it is in `package/` only".to_owned());
                continue;
            };
            // Only source files are formatted.
            let found = if name.ends_with(".ryo") {
                steps::rewrite(source)
            } else {
                Ok(source.clone())
            };
            match found {
                Ok(found) if found == *expected => {}
                Ok(found) => failed(name, difference(expected, &found)),
                Err(steps::Kept::Refused(refusal)) => failed(name, refusal.to_string()),
                Err(steps::Kept::Wrong(what)) => failed(name, what),
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} cases:\n{}",
        wrong.len(),
        manifests.len(),
        wrong.join("\n")
    );
}
