//! `spec-rules`: the rule registry of the Ryo specification (task T-G-03,
//! plan ch. 6.1; integrator decisions for level 3).
//!
//! ```text
//! cargo run -p xtask --bin spec-rules -- <spec.md> [--check] [--grammar <out>] [--text <out>]
//! ```
//!
//! Reads the specification (which stays untracked, owner decision OD-1) and
//! writes `spec/rules.json`, resolved against the current directory, so the
//! command is run from the repository root. The registry gives every numbered
//! item, table row, grammar production and normative paragraph of §1 to §29 an
//! identifier and the SHA-256 of its normalised text; see [`parse`] for the
//! reading rules and [`output`] for the formats.
//!
//! - `--check` writes nothing and exits non-zero if `spec/rules.json` is
//!   missing or differs in any byte from what the command would write. It
//!   cannot be combined with `--grammar` or `--text`: that is a usage error
//!   (exit status 2), because a check writes no file.
//! - `--grammar <out>` also writes every `ebnf` block of §2 and §3, in order,
//!   after a header naming the specification's hash (untracked; the
//!   integrator uses `.local/ryo-grammar.ebnf`).
//! - `--text <out>` also writes the sidecar with each rule's section heading
//!   and an excerpt of its text (untracked; `.local/rules-text.json`).
//!
//! Every output depends on the specification's bytes only. A run that fails
//! writes no registry. Exit status: 0 on success; 2 on a usage error; 1 on any
//! other failure (a failed check, a specification that cannot be read or that
//! leaves the known layout, a production defined twice, an unwritable file).

#![forbid(unsafe_code)]

mod output;
mod parse;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use parse::{Kind, Parsed};

/// Where the registry lives, relative to the current directory (the
/// repository root).
const REGISTRY: &str = "spec/rules.json";

const USAGE: &str = "usage: spec-rules <spec.md> [--check] [--grammar <out>] [--text <out>]\n\
     \n\
     Writes spec/rules.json (relative to the current directory) from the specification.\n\
     \x20 --check           write nothing; fail if spec/rules.json is missing or differs\n\
     \x20 --grammar <out>   also write the ebnf blocks of sections 2 and 3 to <out>\n\
     \x20 --text <out>      also write the sidecar with headings and excerpts to <out>\n\
     \n\
     --check cannot be combined with --grammar or --text: that is a usage error.\n\
     Exit status: 0 on success, 1 on a failed check or any other failure, 2 on a usage error.";

/// The command line.
#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    spec: PathBuf,
    check: bool,
    grammar: Option<PathBuf>,
    text: Option<PathBuf>,
}

/// Reads the arguments. `Ok(None)` asks for the help text.
fn parse_args(args: Vec<OsString>) -> Result<Option<Options>, String> {
    let mut spec: Option<PathBuf> = None;
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--check") => {
                if options.check {
                    return Err("`--check` is given twice".into());
                }
                options.check = true;
            }
            Some(flag @ ("--grammar" | "--text")) => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("`{flag}` needs an output path"))?;
                let slot = if flag == "--grammar" {
                    &mut options.grammar
                } else {
                    &mut options.text
                };
                if slot.replace(PathBuf::from(value)).is_some() {
                    return Err(format!("`{flag}` is given twice"));
                }
            }
            Some(other) if other.starts_with('-') && other.len() > 1 => {
                return Err(format!("unknown option `{other}`"));
            }
            _ => {
                if spec.replace(PathBuf::from(&arg)).is_some() {
                    return Err("more than one specification path".into());
                }
            }
        }
    }
    options.spec = spec.ok_or("the path of the specification is missing")?;
    if options.check && (options.grammar.is_some() || options.text.is_some()) {
        return Err(
            "`--check` writes nothing, so it cannot be combined with `--grammar` or `--text`"
                .into(),
        );
    }
    Ok(Some(options))
}

fn main() -> ExitCode {
    match parse_args(std::env::args_os().skip(1).collect()) {
        Ok(Some(options)) => match run(&options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("error: {message}");
                ExitCode::FAILURE
            }
        },
        Ok(None) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("error: {message}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(options: &Options) -> Result<(), String> {
    let spec_path = &options.spec;
    let bytes = fs::read(spec_path)
        .map_err(|e| format!("cannot read the specification {}: {e}", spec_path.display()))?;
    let source = std::str::from_utf8(&bytes).map_err(|e| {
        format!(
            "the specification {} is not UTF-8: {e}",
            spec_path.display()
        )
    })?;
    let parsed = parse::parse(source).map_err(|e| format!("{}: {e}", spec_path.display()))?;
    let spec_sha256 = output::sha256_hex(&bytes);
    let registry = output::registry(&spec_sha256, &parsed.rules);

    for note in restart_notes(&parsed.renumbered) {
        eprintln!("note: {note}");
    }

    if options.check {
        return check(&registry, &spec_sha256, spec_path);
    }

    if !Path::new("spec").is_dir() {
        return Err(format!(
            "there is no `spec/` directory here; run spec-rules from the repository root, \
             where it writes {REGISTRY}"
        ));
    }
    // The side outputs first, so that a run which fails writes no registry.
    if let Some(path) = &options.grammar {
        write_atomically(path, &output::grammar(&spec_sha256, &parsed.grammar))?;
    }
    if let Some(path) = &options.text {
        write_atomically(path, &output::sidecar(&spec_sha256, &parsed.rules))?;
    }
    write_atomically(Path::new(REGISTRY), &registry)?;
    println!("{REGISTRY}: {}", summary(&parsed));
    Ok(())
}

/// One note for each list whose items are numbered by position rather than
/// as written, because it restarts at `1.` after another list of its section:
/// a citation `§s(n)` that uses the written number names another item there.
fn restart_notes(renumbered: &[parse::Renumbered]) -> Vec<String> {
    renumbered
        .chunk_by(|a, b| a.section == b.section && b.written == a.written + 1)
        .map(|run| {
            let (first, last) = (&run[0], &run[run.len() - 1]);
            format!(
                "§{}: a list restarts its numbering, so the items written `{}.` to `{}.` \
                 (lines {} to {}) are {} to {}",
                first.section,
                first.written,
                last.written,
                first.line,
                last.line,
                first.id,
                last.id
            )
        })
        .collect()
}

/// `N rules: a item, b row, c production, d paragraph`.
fn summary(parsed: &Parsed) -> String {
    let count = |kind: Kind| parsed.rules.iter().filter(|r| r.kind == kind).count();
    let kinds: Vec<String> = Kind::ALL
        .iter()
        .map(|&k| format!("{} {}", count(k), k.as_str()))
        .collect();
    format!("{} rules: {}", parsed.rules.len(), kinds.join(", "))
}

/// `--check`: compares `spec/rules.json` with `expected`, byte for byte.
fn check(expected: &str, spec_sha256: &str, spec_path: &Path) -> Result<(), String> {
    let regenerate = format!(
        "regenerate it with `cargo run -p xtask --bin spec-rules -- {}`",
        spec_path.display()
    );
    let on_disk = match fs::read(REGISTRY) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(format!("{REGISTRY} does not exist; {regenerate}"));
        }
        Err(e) => return Err(format!("cannot read {REGISTRY}: {e}")),
    };
    if on_disk == expected.as_bytes() {
        println!("{REGISTRY} is up to date (specification {spec_sha256})");
        return Ok(());
    }
    Err(format!(
        "{REGISTRY} is not what spec-rules writes for this specification ({spec_sha256}):\n{}\n{regenerate}",
        describe_difference(&on_disk, expected)
    ))
}

/// What differs between the registry on disk and the expected one, in terms
/// of rules where both parse.
fn describe_difference(on_disk: &[u8], expected: &str) -> String {
    fn rules(value: &serde_json::Value) -> Option<BTreeMap<String, String>> {
        value["rules"]
            .as_array()?
            .iter()
            .map(|r| {
                Some((
                    r["id"].as_str()?.to_string(),
                    r["text_sha256"].as_str()?.to_string(),
                ))
            })
            .collect()
    }
    let Ok(disk) = serde_json::from_slice::<serde_json::Value>(on_disk) else {
        return "  the file on disk is not valid JSON".to_string();
    };
    let want: serde_json::Value =
        serde_json::from_str(expected).unwrap_or_else(|e| unreachable!("we wrote it: {e}"));
    let (Some(old), Some(new)) = (rules(&disk), rules(&want)) else {
        return "  the file on disk is not a format-1 registry".to_string();
    };
    let header = (disk["spec_sha256"] != want["spec_sha256"]).then(|| {
        format!(
            "  spec_sha256 on disk is {}",
            disk["spec_sha256"].as_str().unwrap_or("missing")
        )
    });
    let mut lines = Vec::new();
    let mut list = |what: &str, ids: Vec<&String>| {
        if !ids.is_empty() {
            let shown: Vec<&str> = ids.iter().take(10).map(|s| s.as_str()).collect();
            let more = if ids.len() > 10 { ", …" } else { "" };
            lines.push(format!(
                "  {} {what}: {}{more}",
                ids.len(),
                shown.join(", ")
            ));
        }
    };
    list(
        "added",
        new.keys().filter(|k| !old.contains_key(*k)).collect(),
    );
    list(
        "removed",
        old.keys().filter(|k| !new.contains_key(*k)).collect(),
    );
    list(
        "with changed text",
        new.iter()
            .filter(|(k, v)| old.get(*k).is_some_and(|o| o != *v))
            .map(|(k, _)| k)
            .collect(),
    );
    if lines.is_empty() {
        lines.push(if header.is_some() {
            "  no rule was added, removed or changed".to_string()
        } else {
            "  the rules agree; the files differ in order or layout".to_string()
        });
    }
    header
        .into_iter()
        .chain(lines)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Writes `contents` to `path` through a temporary file in the same directory
/// and a rename, so that no reader sees a half-written file.
fn write_atomically(path: &Path, contents: &str) -> Result<(), String> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} does not name a file", path.display()))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    fs::write(&tmp, contents).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("cannot write {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Result<Option<Options>, String> {
        parse_args(list.iter().map(OsString::from).collect())
    }

    #[test]
    fn options_in_any_order() {
        let o = args(&["--text", "t.json", "s.md", "--grammar", "g.ebnf"])
            .expect("valid")
            .expect("not help");
        assert_eq!(
            o,
            Options {
                spec: "s.md".into(),
                check: false,
                grammar: Some("g.ebnf".into()),
                text: Some("t.json".into()),
            }
        );
        assert!(
            args(&["s.md", "--check"])
                .expect("valid")
                .expect("not help")
                .check
        );
        assert_eq!(args(&["--help"]), Ok(None));
    }

    #[test]
    fn check_names_what_differs() {
        let reg = |spec: &str, rules: &[(&str, &str)]| {
            let rules: Vec<String> = rules
                .iter()
                .map(|(id, h)| format!("{{\"id\":\"{id}\",\"text_sha256\":\"{h}\"}}"))
                .collect();
            format!(
                "{{\"spec_sha256\":\"{spec}\",\"rules\":[{}]}}",
                rules.join(",")
            )
        };
        let want = reg("new", &[("R-1-1", "a"), ("R-1-2", "b"), ("R-1-3", "c")]);
        let disk = reg("old", &[("R-1-1", "a"), ("R-1-2", "x"), ("R-1-9", "z")]);
        assert_eq!(
            describe_difference(disk.as_bytes(), &want),
            "  spec_sha256 on disk is old\n  1 added: R-1-3\n  1 removed: R-1-9\n  \
             1 with changed text: R-1-2"
        );
        let same_rules = reg("old", &[("R-1-1", "a"), ("R-1-2", "b"), ("R-1-3", "c")]);
        assert_eq!(
            describe_difference(same_rules.as_bytes(), &want),
            "  spec_sha256 on disk is old\n  no rule was added, removed or changed"
        );
        assert_eq!(
            describe_difference(b"{", &want),
            "  the file on disk is not valid JSON"
        );
    }

    #[test]
    fn usage_errors() {
        for bad in [
            &[][..],
            &["--check"],
            &["s.md", "t.md"],
            &["s.md", "--grammar"],
            &["s.md", "--text", "a", "--text", "b"],
            &["s.md", "--check", "--check"],
            &["s.md", "--check", "--text", "t.json"],
            &["s.md", "--grammar", "g.ebnf", "--check"],
            &["s.md", "--verbose"],
        ] {
            assert!(args(bad).is_err(), "{bad:?} must be a usage error");
        }
    }
}
