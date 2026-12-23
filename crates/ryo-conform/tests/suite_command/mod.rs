//! The body of the suite command, shared by `suite.rs`, the command, and
//! `suite_exit.rs`, which tests its exit statuses against a temporary
//! workspace. `suite.rs` documents the command.

use std::io::Write;
use std::path::{Path, PathBuf};

use ryo_conform::case::{Driver, Mode, ModeSet, NotYet, RunOptions, Suite, run_suite};
use ryo_conform::report::{Report, RuleRegistry};

const USAGE: &str = "usage: cargo test -p ryo-conform --test suite -- [--root DIR] [--only PART] [--mode MODE]... [--rules FILE] [--json FILE]";

/// Runs the suite command with `args` (the program's name left out),
/// taking relative paths from `workspace` and answers from `driver`. The
/// report goes to `out`, usage and other errors to `err`. Returns the exit status: 0, 1 or 2, as
/// `suite.rs` documents.
///
/// # Errors
///
/// An error writing to `out` or `err`.
pub fn run(
    args: impl IntoIterator<Item = String>,
    workspace: &Path,
    driver: &dyn Driver,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> std::io::Result<u8> {
    let mut root = workspace.join("conformance");
    let mut rules = workspace.join("spec/rules.json");
    let mut json: Option<PathBuf> = None;
    let mut only: Option<String> = None;
    let mut root_given = false;
    let mut modes = ModeSet::EMPTY;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let slot = match arg.as_str() {
            "--root" => {
                root_given = true;
                &mut root
            }
            "--only" => {
                let Some(part) = args.next() else {
                    writeln!(err, "`--only` needs a value\n{USAGE}")?;
                    return Ok(2);
                };
                let part = part.trim_matches('/');
                if part.is_empty() {
                    writeln!(
                        err,
                        "`--only` needs a part's name, not an empty one\n{USAGE}"
                    )?;
                    return Ok(2);
                }
                only = Some(part.to_owned());
                continue;
            }
            "--mode" => {
                let mode = args.next().ok_or("`--mode` needs a value".to_owned());
                match mode.and_then(|name| name.parse::<Mode>()) {
                    Ok(mode) => modes = modes.with(mode),
                    Err(problem) => {
                        writeln!(err, "{problem}\n{USAGE}")?;
                        return Ok(2);
                    }
                }
                continue;
            }
            "--rules" => &mut rules,
            "--json" => json.insert(PathBuf::new()),
            "--help" | "-h" => {
                writeln!(out, "{USAGE}")?;
                return Ok(0);
            }
            other => {
                writeln!(err, "unknown argument `{other}`\n{USAGE}")?;
                return Ok(2);
            }
        };
        match args.next() {
            Some(value) => *slot = workspace.join(value),
            None => {
                writeln!(err, "`{arg}` needs a value\n{USAGE}")?;
                return Ok(2);
            }
        }
    }

    if root_given && !root.is_dir() {
        writeln!(err, "{} is not a directory", root.display())?;
        return Ok(1);
    }
    // A root inside the suite is a part of it, so that its cases keep their
    // ids (and seeds).
    let mut part = only.unwrap_or_default();
    if root_given
        && let (Ok(suite_root), Ok(given)) = (
            workspace.join("conformance").canonicalize(),
            root.canonicalize(),
        )
        && let Ok(rel) = given.strip_prefix(&suite_root)
        && !rel.as_os_str().is_empty()
    {
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        part = if part.is_empty() {
            rel
        } else {
            format!("{rel}/{part}")
        };
        root = suite_root;
    }
    let registry = match RuleRegistry::load(&rules) {
        Ok(r) => r,
        Err(e) => {
            writeln!(err, "{e}")?;
            return Ok(1);
        }
    };
    let loaded = Suite::load_part(&root, &part, &registry);
    if let Err(e) = &loaded
        && e.kind() == std::io::ErrorKind::InvalidInput
    {
        writeln!(err, "--only: {e}\n{USAGE}")?;
        return Ok(2);
    }
    // `Suite::load_part` reads a missing part as an empty suite; a part
    // asked for by name must exist, or a misspelt one would check nothing
    // and pass. (A link on the way to it is a case error of the suite.)
    if !part.is_empty() {
        let at = root.join(&part);
        let found =
            std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir() || m.file_type().is_symlink());
        if !found {
            writeln!(
                err,
                "`{part}` is not a directory of the suite at {}; no case would be checked",
                root.display()
            )?;
            return Ok(1);
        }
    }
    let suite = match loaded {
        Ok(s) => s,
        Err(e) => {
            writeln!(err, "reading {}: {e}", root.display())?;
            return Ok(1);
        }
    };
    let not_yet = match NotYet::load(&root) {
        Ok(listed) => listed,
        Err(e) => {
            writeln!(err, "{e}")?;
            return Ok(1);
        }
    };
    if modes.is_empty() {
        modes = ModeSet::ALL;
    }
    let options = RunOptions {
        modes,
        ..RunOptions::default()
    };
    let mut results = run_suite(&suite, driver, &options);
    not_yet.settle(&mut results);
    let report = Report::new(&registry, &suite, modes, Some(&results));
    write!(out, "{}", report.to_text())?;
    if let Some(path) = json
        && let Err(e) = std::fs::write(&path, report.to_json())
    {
        writeln!(err, "writing {}: {e}", path.display())?;
        return Ok(1);
    }
    writeln!(
        out,
        "\n{} cases loaded, {} case errors",
        report.cases.len(),
        report.case_errors.len()
    )?;
    // The CI job reads these lines: how many cases each mode executed, and
    // whether anything speaks against the implementation there.
    for mode in modes.iter() {
        let verdict = match report.holds_in(mode) {
            true => "holds",
            false if report.executed_in(mode) == 0 => "FAILS: no case was executed in it",
            false => "FAILS",
        };
        writeln!(
            out,
            "mode {mode}: {} cases executed: {verdict}",
            report.executed_in(mode)
        )?;
    }
    Ok(if report.holds() { 0 } else { 1 })
}
