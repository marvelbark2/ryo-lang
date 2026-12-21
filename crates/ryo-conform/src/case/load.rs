//! Reading cases from disk: `case.toml`, the package and expectation files.
//!
//! `case.toml` is read into private "raw" types that mirror the file, with
//! every table refusing unknown keys, and then validated into the public
//! model of [`super::model`]. Everything the runner would otherwise discover
//! late is checked here: rule ids against the registry, template syntax,
//! variables used before they are bound, labels, connection names, methods,
//! and expectations that would constrain what §1.3 lists as
//! implementation-defined.
//!
//! **When a capture binds.** A variable captured by an expectation is bound
//! once that expectation has matched: it may be used by the steps after the
//! step that captures it and, in a list of journal entries or socket
//! messages matched in order, by the entries after the one that captures it.
//! It may not be used elsewhere in the expectation that captures it (a header
//! captured and the body of the same response, the URL and the body of one
//! outbound request), because the runner matches every part of one
//! expectation against the variables bound before it. The loader and the
//! runner thus apply one rule, and a template the runner matches never
//! names an unbound variable.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path};
use std::time::Duration;

use serde::Deserialize;
use toml::value::{Datetime, Offset};

use super::driver::{ConnKind, HttpVersion, Input};
use super::mode::{Mode, ModeSet, Need};
use super::model::*;
use super::program::Program;
use super::template::Template;
use super::time::Instant;
use crate::report::RuleRegistry;

/// The value of `format` this loader reads (the default when it is absent).
pub const CASE_FORMAT: i64 = 1;

/// A case that could not be loaded. A case error is never a pass: the run
/// that meets one fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseError {
    /// The case's id (its directory relative to the suite root).
    pub case: String,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for CaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.case, self.message)
    }
}

impl std::error::Error for CaseError {}

/// The cases under a directory, and those that could not be loaded.
#[derive(Debug, Clone, Default)]
pub struct Suite {
    /// The loaded cases, by id.
    pub cases: Vec<Case>,
    /// The cases that could not be loaded, by id.
    pub errors: Vec<CaseError>,
}

impl Suite {
    /// Loads every case under `root`: every directory holding a `case.toml`,
    /// skipping directories whose names begin with `.`. The search does not
    /// go on inside a case: a `case.toml` below a case's own (outside its
    /// `package/`) makes that case a case error, a case inside a case. A
    /// missing `root` is an empty suite.
    ///
    /// # Errors
    ///
    /// An I/O error while walking the tree. Problems of single cases are
    /// [`Suite::errors`].
    pub fn load(root: &Path, registry: &RuleRegistry) -> std::io::Result<Suite> {
        Suite::load_part(root, "", registry)
    }

    /// Loads the cases under `root/part`, as [`Suite::load`] does, but with
    /// ids relative to `root`: a case has the same id, and so the same seed
    /// (see [`super::Setup::seed`]), whether the whole suite or a part of
    /// it is loaded. `part` is a relative path written with `/`, such as
    /// `24-codecs/json`; empty for the whole suite. Its names may not begin
    /// with `.` (such directories are skipped). A missing `root/part` is an
    /// empty suite; a symbolic link on the way to it is a case error.
    ///
    /// # Errors
    ///
    /// An I/O error while walking the tree, or [`std::io::ErrorKind::InvalidInput`]
    /// if `part` is not a relative path of plain names.
    pub fn load_part(root: &Path, part: &str, registry: &RuleRegistry) -> std::io::Result<Suite> {
        let plain = part.is_empty()
            || part
                .split('/')
                .all(|c| !c.is_empty() && !c.starts_with('.') && !c.contains('\\'));
        if !plain {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("`{part}` is not a relative path of plain names joined by `/`"),
            ));
        }
        let mut suite = Suite::default();
        let mut start = root.to_path_buf();
        let mut dirs = Vec::new();
        let mut links = Vec::new();
        for c in part.split('/').filter(|c| !c.is_empty()) {
            start.push(c);
            match fs::symlink_metadata(&start) {
                Err(_) => return Ok(suite),
                Ok(m) if m.file_type().is_symlink() => {
                    links.push(rel_id(root, &start));
                    break;
                }
                Ok(_) => {}
            }
        }
        if links.is_empty() {
            if !start.exists() {
                return Ok(suite);
            }
            find_cases(root, &start, &mut dirs, &mut links)?;
        }
        dirs.sort();
        links.sort();
        // A link where cases are searched for could hide cases or bring in
        // directories from elsewhere on the machine: refused, not skipped.
        for id in links {
            suite.errors.push(CaseError {
                case: id,
                message: "a symbolic link where cases are searched for; symbolic links are not allowed in the suite".into(),
            });
        }
        for id in dirs {
            let dir = if id == "." {
                root.to_path_buf()
            } else {
                root.join(&id)
            };
            match load_case(&dir, &id, registry) {
                Ok(case) => suite.cases.push(case),
                Err(e) => suite.errors.push(e),
            }
        }
        Ok(suite)
    }
}

/// The id of `dir` under `root`: its components joined with `/`, or `.`.
fn rel_id(root: &Path, dir: &Path) -> String {
    let rel = dir.strip_prefix(root).unwrap_or(dir);
    let id = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if id.is_empty() { ".".to_owned() } else { id }
}

/// Collects the case directories under `dir` into `cases`, and the symbolic
/// links met on the way (outside cases and `.` directories) into `links`.
fn find_cases(
    root: &Path,
    dir: &Path,
    cases: &mut Vec<String>,
    links: &mut Vec<String>,
) -> std::io::Result<()> {
    // `symlink_metadata`, not `is_file`: a linked `case.toml` still marks a
    // case, which its loading then refuses.
    if fs::symlink_metadata(dir.join("case.toml")).is_ok() {
        cases.push(rel_id(root, dir));
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            links.push(rel_id(root, &entry.path()));
        } else if ty.is_dir() {
            find_cases(root, &entry.path(), cases, links)?;
        }
    }
    Ok(())
}

/// Loads the case in `dir`, naming it `id`.
///
/// # Errors
///
/// A [`CaseError`] for anything that makes the case unusable.
pub fn load_case(dir: &Path, id: &str, registry: &RuleRegistry) -> Result<Case, CaseError> {
    let err = |message: String| CaseError {
        case: id.to_owned(),
        message,
    };
    refuse_links(dir, "").map_err(err)?;
    let text =
        fs::read_to_string(dir.join("case.toml")).map_err(|e| err(format!("case.toml: {e}")))?;
    let raw: RawCase = toml::from_str(&text)
        .map_err(|e| err(format!("case.toml: {}", e.to_string().trim_end())))?;
    let mut cx = Cx {
        dir,
        bound: BTreeSet::new(),
        pending: BTreeSet::new(),
        labels: BTreeSet::new(),
        conns: BTreeMap::new(),
    };
    validate(raw, id, registry, &mut cx).map_err(err)
}

/// Whether `i` names a specification issue: `SF-` and two digits or more,
/// as plan ch. 19 numbers them (`SF-07`), or `SFI-` and one digit or more,
/// as the implementation's issue ledger numbers the issues found during
/// implementation (`SFI-6`, `SFI-32`).
fn issue_id(i: &str) -> bool {
    let digits = |n: &str, least: usize| n.len() >= least && n.bytes().all(|b| b.is_ascii_digit());
    if let Some(n) = i.strip_prefix("SFI-") {
        // The ledger numbers SFI issues from 1, without leading zeros.
        digits(n, 1) && !n.starts_with('0')
    } else {
        i.strip_prefix("SF-").is_some_and(|n| digits(n, 2))
    }
}

/// Validation state: the case directory, and what earlier steps defined.
struct Cx<'a> {
    dir: &'a Path,
    /// Variables bound: captured by an earlier step, or by an earlier entry
    /// of the list matched in order being read.
    bound: BTreeSet<String>,
    /// Variables captured by the expectation being read, bound when it ends
    /// (see the module documentation).
    pending: BTreeSet<String>,
    labels: BTreeSet<String>,
    conns: BTreeMap<String, ConnKind>,
}

type R<T> = Result<T, String>;

fn validate(raw: RawCase, id: &str, registry: &RuleRegistry, cx: &mut Cx<'_>) -> R<Case> {
    if let Some(f) = raw.format
        && f != CASE_FORMAT
    {
        return Err(format!(
            "format {f} is not understood (this runner reads format {CASE_FORMAT})"
        ));
    }
    let kind = match raw.kind.as_str() {
        "accept" => Kind::Accept,
        "reject" => Kind::Reject,
        "vectors" => Kind::Vectors,
        "script" => Kind::Script,
        other => {
            return Err(format!(
                "kind `{other}` is not one of accept, reject, vectors, script"
            ));
        }
    };
    if let Some(t) = &raw.title {
        title(t)?;
    }
    if raw.rules.is_empty() {
        return Err("rules: a case names at least one rule it tests".into());
    }
    let rules = rule_list("rules", &raw.rules, registry)?;
    let mut issues = Vec::new();
    for i in &raw.issues {
        if !issue_id(i) {
            return Err(format!(
                "issues: `{i}` is not an issue id: SF-NN for an issue of the specification (plan ch. 19), or SFI-NN for one found during implementation, numbered as in the implementation's issue ledger (SFI-6)"
            ));
        }
        if issues.contains(i) {
            return Err(format!("issues: `{i}` is listed twice"));
        }
        issues.push(i.clone());
    }
    let mut needs = Vec::new();
    for n in &raw.needs {
        let need: Need = n.parse().map_err(|e| format!("needs: {e}"))?;
        if needs.contains(&need) {
            return Err(format!("needs: `{n}` is listed twice"));
        }
        needs.push(need);
    }
    needs.sort();
    let database = needs.contains(&Need::Database);
    let program = Program::new(read_package(&cx.dir.join("package"))?, database);

    let executes = match kind {
        Kind::Accept => raw.expect.as_ref().is_some_and(|e| e.tests.is_some()),
        Kind::Reject => false,
        Kind::Vectors | Kind::Script => true,
    };
    let modes = match &raw.modes {
        None => ModeSet::ALL,
        Some(_) if !executes => {
            return Err(format!(
                "modes: this {kind} case does not execute the program, so it has no modes"
            ));
        }
        Some(list) if list.is_empty() => {
            return Err("modes: list at least one mode, or leave the key out".into());
        }
        Some(list) => {
            let mut set = ModeSet::EMPTY;
            for m in list {
                let mode: Mode = m.parse().map_err(|e| format!("modes: {e}"))?;
                if set.contains(mode) {
                    return Err(format!("modes: `{m}` is listed twice"));
                }
                set = set.with(mode);
            }
            set
        }
    };
    if raw.setup.is_some() && !executes {
        return Err(format!(
            "setup: this {kind} case does not execute the program"
        ));
    }
    let raw_setup = raw.setup.unwrap_or_default();
    let setup = SetupSpec {
        clock: match raw_setup.clock {
            None => Instant::DEFAULT_CLOCK,
            Some(dt) => instant("setup.clock", &dt)?,
        },
        env: {
            for name in raw_setup.env.keys() {
                if name.is_empty() || name.contains(['=', '\0']) {
                    return Err(format!("setup.env: `{name}` is not a variable name"));
                }
                if name == "DATABASE_URL" {
                    return Err(
                        "setup.env: DATABASE_URL belongs to the driver (needs = [\"database\"])"
                            .into(),
                    );
                }
            }
            raw_setup.env.into_iter().collect()
        },
    };
    if raw_setup.start_fails.is_some() && kind != Kind::Script {
        return Err("setup.start_fails: only a script case may expect its startup to fail".into());
    }

    let forbid = |present: bool, what: &str| -> R<()> {
        if present {
            Err(format!("{what} does not belong in a case of kind {kind}"))
        } else {
            Ok(())
        }
    };
    forbid(raw.vectors.is_some() && kind != Kind::Vectors, "[vectors]")?;
    forbid(
        !raw.vector.is_empty() && kind != Kind::Vectors,
        "[[vector]]",
    )?;
    forbid(!raw.step.is_empty() && kind != Kind::Script, "[[step]]")?;
    forbid(
        raw.expect.is_some() && matches!(kind, Kind::Vectors | Kind::Script),
        "[expect]",
    )?;

    let body = match kind {
        Kind::Reject => {
            let e = raw.expect.unwrap_or_default();
            forbid(e.surface.is_some(), "expect.surface")?;
            forbid(e.tests.is_some(), "expect.tests")?;
            let rejected = e
                .rejected_by
                .ok_or("expect.rejected_by: a reject case lists the rules that reject it")?;
            if rejected.is_empty() {
                return Err("expect.rejected_by: list at least one rule".into());
            }
            let mut rejected_by = rule_list("expect.rejected_by", &rejected, registry)?;
            rejected_by.sort();
            CaseBody::Reject(Reject {
                rejected_by,
                warnings: sorted_rules("expect.warnings", e.warnings, registry)?,
            })
        }
        Kind::Accept => {
            let e = raw.expect.unwrap_or_default();
            forbid(e.rejected_by.is_some(), "expect.rejected_by")?;
            let surface = match &e.surface {
                None => None,
                Some(path) => Some(read_file(cx.dir, path, "expect.surface")?),
            };
            let tests = e.tests.map(tests_expect).transpose()?;
            CaseBody::Accept(Accept {
                warnings: sorted_rules("expect.warnings", e.warnings, registry)?,
                surface,
                tests,
            })
        }
        Kind::Vectors => {
            let subject = raw.vectors.and_then(|v| v.subject);
            if raw.vector.is_empty() {
                return Err("a vectors case has at least one [[vector]]".into());
            }
            let mut names = BTreeSet::new();
            let mut vectors = Vec::new();
            for (i, v) in raw.vector.into_iter().enumerate() {
                let at = format!("vector {} ({:?})", i + 1, v.name);
                if !names.insert(v.name.clone()) {
                    return Err(format!("{at}: the name is used twice"));
                }
                let call = v.call.clone().or_else(|| subject.clone()).ok_or_else(|| {
                    format!("{at}: name a function with `call`, or set [vectors] subject")
                })?;
                function_name(&at, &call)?;
                let input = v
                    .input
                    .as_ref()
                    .map(|p| input(cx, &format!("{at}.input"), p))
                    .transpose()?;
                let outcome = RawOutcome {
                    returns: v.returns,
                    returns_nothing: v.returns_nothing,
                    throws: v.throws,
                    error: v.error,
                    faults: v.faults,
                    agrees_with: v.agrees_with,
                };
                let expect = call_expect(cx, &at, outcome, true)?.ok_or_else(|| {
                    format!(
                        "{at}: give one of returns, returns_nothing, throws, faults, agrees_with"
                    )
                })?;
                vectors.push(Vector {
                    name: v.name,
                    call,
                    input,
                    expect,
                });
            }
            CaseBody::Vectors(Vectors { vectors })
        }
        Kind::Script => {
            let start_fails = raw_setup.start_fails.unwrap_or(false);
            if start_fails && !raw.step.is_empty() {
                return Err("setup.start_fails: a script whose startup fails has no steps".into());
            }
            if !start_fails && raw.step.is_empty() {
                return Err("a script case has at least one [[step]]".into());
            }
            let mut steps = Vec::new();
            for (i, s) in raw.step.into_iter().enumerate() {
                let action = step(cx, s, database).map_err(|e| format!("step {}: {e}", i + 1))?;
                cx.bind_pending();
                steps.push(Step {
                    index: i + 1,
                    action,
                });
            }
            CaseBody::Script(Script { start_fails, steps })
        }
    };
    Ok(Case {
        id: id.to_owned(),
        title: raw.title,
        rules,
        issues,
        modes,
        needs,
        program,
        setup,
        body,
    })
}

fn rule_list(what: &str, ids: &[String], registry: &RuleRegistry) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for r in ids {
        if !registry.contains(r) {
            return Err(format!(
                "{what}: `{r}` is not a rule of spec/rules.json (spec {})",
                registry.spec_sha256_short()
            ));
        }
        if out.contains(r) {
            return Err(format!("{what}: `{r}` is listed twice"));
        }
        out.push(r.clone());
    }
    Ok(out)
}

fn sorted_rules(
    what: &str,
    ids: Option<Vec<String>>,
    registry: &RuleRegistry,
) -> R<Option<Vec<String>>> {
    ids.map(|ids| {
        let mut v = rule_list(what, &ids, registry)?;
        v.sort();
        Ok(v)
    })
    .transpose()
}

/// `title` is one line of text: no line break or other control character.
fn title(t: &str) -> R<()> {
    if t.trim().is_empty() {
        return Err("title: an empty title says nothing; leave the key out".into());
    }
    match t
        .chars()
        .find(|&c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        Some(c) => Err(format!(
            "title: a title is one line, without line breaks or other control characters (it holds U+{:04X})",
            u32::from(c)
        )),
        None => Ok(()),
    }
}

/// The name of a TOML value's type, for errors.
fn toml_type(v: &toml::Value) -> &'static str {
    match v {
        toml::Value::String(_) => "a string",
        toml::Value::Integer(_) => "an integer",
        toml::Value::Float(_) => "a float",
        toml::Value::Boolean(_) => "a boolean",
        toml::Value::Datetime(_) => "a date-time",
        toml::Value::Array(_) => "an array",
        toml::Value::Table(_) => "a table",
    }
}

/// `expect.tests`: `"pass"`, or a table naming every test. Read by hand
/// rather than through an untagged enum, so that an error names the test
/// and the key at fault.
fn tests_expect(v: toml::Value) -> R<TestsExpect> {
    const FORMS: &str = "pass, fail, expectation, { throws = \"Error\" } or { fault = \"name\" }";
    let map = match v {
        toml::Value::String(w) if w == "pass" => return Ok(TestsExpect::AllPass),
        toml::Value::String(w) => {
            return Err(format!(
                "expect.tests: `{w}`: write \"pass\" or a table of tests"
            ));
        }
        toml::Value::Table(map) => map,
        other => {
            return Err(format!(
                "expect.tests: write \"pass\" or a table of tests, not {}",
                toml_type(&other)
            ));
        }
    };
    if map.is_empty() {
        return Err("expect.tests: the table lists no test".into());
    }
    let mut each = BTreeMap::new();
    for (name, t) in map {
        let at = format!("expect.tests.\"{name}\"");
        let expect = match t {
            toml::Value::String(w) => match w.as_str() {
                "pass" => TestExpect::Pass,
                "fail" => TestExpect::Fail,
                "expectation" => TestExpect::Expectation,
                _ => return Err(format!("{at}: `{w}` is not one of {FORMS}")),
            },
            toml::Value::Table(table) => {
                let (mut throws, mut fault) = (None, None);
                for (key, value) in table {
                    let slot = match key.as_str() {
                        "throws" => &mut throws,
                        "fault" => &mut fault,
                        _ => {
                            return Err(format!(
                                "{at}: `{key}` is not a key of a test's outcome (write {{ throws = \"Error\" }} or {{ fault = \"name\" }})"
                            ));
                        }
                    };
                    match value {
                        toml::Value::String(n) if !n.is_empty() => *slot = Some(n),
                        toml::Value::String(_) => {
                            return Err(format!("{at}.{key}: the name is empty"));
                        }
                        other => {
                            return Err(format!(
                                "{at}.{key}: write a name as a string, not {}",
                                toml_type(&other)
                            ));
                        }
                    }
                }
                match (throws, fault) {
                    (Some(e), None) => TestExpect::Throws(e),
                    (None, Some(f)) => TestExpect::Fault(f),
                    _ => return Err(format!("{at}: give exactly one of throws, fault")),
                }
            }
            other => {
                return Err(format!(
                    "{at}: write one of {FORMS}, not {}",
                    toml_type(&other)
                ));
            }
        };
        each.insert(name, expect);
    }
    Ok(TestsExpect::Each(each))
}

fn instant(what: &str, dt: &Datetime) -> R<Instant> {
    let (Some(date), Some(time), Some(offset)) = (dt.date, dt.time, dt.offset) else {
        return Err(format!(
            "{what}: `{dt}` must be a date-time with an offset, such as 2026-01-01T09:00:00Z"
        ));
    };
    if time.nanosecond % 1_000 != 0 {
        return Err(format!("{what}: `{dt}` is finer than a microsecond (§6.8)"));
    }
    let offset_minutes = match offset {
        Offset::Z => 0,
        Offset::Custom { minutes } => i64::from(minutes),
    };
    Instant::from_civil(
        i32::from(date.year),
        date.month,
        date.day,
        time.hour,
        time.minute,
        time.second,
        time.nanosecond / 1_000,
    )
    .and_then(|i| i.offset_by(-offset_minutes * 60_000_000))
    .ok_or_else(|| format!("{what}: `{dt}` is not a valid instant"))
}

/// Refuses a symbolic link anywhere in the case directory, whether or not
/// the case uses the file: a link would make the case depend on files
/// outside it, which differ from one machine to the next. Refuses as well a
/// `case.toml` below the case's own, outside `package/`: the search for
/// cases stops at a case, so the case below would silently drop out of the
/// suite and its coverage (a stray `case.toml` at a group's level would
/// swallow the whole group). Entries are visited in name order, so the
/// error names the same entry on every run. Inside `package/` the check is
/// [`read_tree`]'s, which walks it anyway; a `case.toml` there is a file of
/// the program.
fn refuse_links(dir: &Path, prefix: &str) -> R<()> {
    let at = |e: std::io::Error| {
        if prefix.is_empty() {
            format!("the case directory: {e}")
        } else {
            format!("{prefix}: {e}")
        }
    };
    let mut entries = fs::read_dir(dir)
        .map_err(at)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(at)?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let rel = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let ty = entry.file_type().map_err(|e| format!("{rel}: {e}"))?;
        if ty.is_symlink() {
            return Err(format!(
                "`{rel}` is a symbolic link; symbolic links are not allowed in a case"
            ));
        }
        if !prefix.is_empty() && entry.file_name() == "case.toml" {
            return Err(format!(
                "`{rel}`: a case inside a case; the search for cases stops at this case's `case.toml`, so that case would never load. Move one of the two"
            ));
        }
        if ty.is_dir() && rel != "package" {
            refuse_links(&entry.path(), &format!("{rel}/"))?;
        }
    }
    Ok(())
}

/// Reads the package: every file under `dir`, by path relative to it.
fn read_package(dir: &Path) -> R<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    if dir.exists() {
        read_tree(dir, "", &mut files)?;
    }
    Ok(files)
}

fn read_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> R<()> {
    let mut entries = fs::read_dir(dir)
        .map_err(|e| format!("package/{prefix}: {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("package/{prefix}: {e}"))?;
    // In name order, so that an error names the same file on every run.
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let name = entry.file_name().into_string().map_err(|n| {
            format!(
                "package/{prefix}{}: a file name must be UTF-8",
                n.to_string_lossy()
            )
        })?;
        // Finder metadata: never part of a package written for a case.
        if name == ".DS_Store" {
            continue;
        }
        let path = format!("{prefix}{name}");
        let ty = entry
            .file_type()
            .map_err(|e| format!("package/{path}: {e}"))?;
        if ty.is_symlink() {
            return Err(format!(
                "package/{path}: symbolic links are not allowed in a case"
            ));
        } else if ty.is_dir() {
            read_tree(&entry.path(), &format!("{path}/"), files)?;
        } else {
            let bytes = fs::read(entry.path()).map_err(|e| format!("package/{path}: {e}"))?;
            files.insert(path, bytes);
        }
    }
    Ok(())
}

/// Reads a file named by `case.toml`, relative to the case directory.
fn read_file(dir: &Path, rel: &str, what: &str) -> R<Vec<u8>> {
    let p = Path::new(rel);
    if rel.is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!(
            "{what}: `{rel}` must be a relative path inside the case directory"
        ));
    }
    if rel == "case.toml" {
        return Err(format!("{what}: `case.toml` cannot be an expectation file"));
    }
    fs::read(dir.join(p)).map_err(|e| format!("{what}: `{rel}`: {e}"))
}

fn read_text(dir: &Path, rel: &str, what: &str) -> R<String> {
    String::from_utf8(read_file(dir, rel, what)?)
        .map_err(|_| format!("{what}: `{rel}` is not UTF-8"))
}

fn hex(what: &str, text: &str) -> R<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !digits.len().is_multiple_of(2) {
        return Err(format!("{what}: hex text has an odd number of digits"));
    }
    let val = |b: u8| -> R<u8> {
        (b as char)
            .to_digit(16)
            .map(|d| d as u8)
            .ok_or_else(|| format!("{what}: `{}` is not a hex digit", b as char))
    };
    digits
        .chunks(2)
        .map(|p| Ok(val(p[0])? << 4 | val(p[1])?))
        .collect()
}

fn function_name(at: &str, name: &str) -> R<()> {
    let ok = !name.is_empty()
        && name.split('.').all(|part| {
            part.chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{at}: `{name}` is not a function name (`f`, or `module.f`)"
        ))
    }
}

/// The kinds of payload table, and which keys each context accepts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pk {
    Text,
    Json,
    Html,
    Hex,
    Form,
    TextFile,
    JsonFile,
    HtmlFile,
    BytesFile,
}

impl Pk {
    fn key(self) -> &'static str {
        match self {
            Pk::Text => "text",
            Pk::Json => "json",
            Pk::Html => "html",
            Pk::Hex => "hex",
            Pk::Form => "form",
            Pk::TextFile => "text_file",
            Pk::JsonFile => "json_file",
            Pk::HtmlFile => "html_file",
            Pk::BytesFile => "bytes_file",
        }
    }
}

/// The one key set in a payload table, if it is among `allowed`.
fn payload_kind(what: &str, p: &RawPayload, allowed: &[Pk]) -> R<Pk> {
    let set: Vec<Pk> = [
        (p.text.is_some(), Pk::Text),
        (p.json.is_some(), Pk::Json),
        (p.html.is_some(), Pk::Html),
        (p.hex.is_some(), Pk::Hex),
        (p.form.is_some(), Pk::Form),
        (p.text_file.is_some(), Pk::TextFile),
        (p.json_file.is_some(), Pk::JsonFile),
        (p.html_file.is_some(), Pk::HtmlFile),
        (p.bytes_file.is_some(), Pk::BytesFile),
    ]
    .into_iter()
    .filter_map(|(on, k)| on.then_some(k))
    .collect();
    let keys = allowed
        .iter()
        .map(|k| k.key())
        .collect::<Vec<_>>()
        .join(", ");
    match set.as_slice() {
        [k] if allowed.contains(k) => Ok(*k),
        [k] => Err(format!(
            "{what}: `{}` is not accepted here (use one of {keys})",
            k.key()
        )),
        _ => Err(format!("{what}: give exactly one of {keys}")),
    }
}

/// The text of a text-like payload (inline or from a file).
fn payload_text(cx: &Cx<'_>, what: &str, p: &RawPayload, kind: Pk) -> R<String> {
    let inline = match kind {
        Pk::Text => &p.text,
        Pk::Json => &p.json,
        Pk::Html => &p.html,
        Pk::TextFile => return read_text(cx.dir, p.text_file.as_deref().unwrap_or_default(), what),
        Pk::JsonFile => return read_text(cx.dir, p.json_file.as_deref().unwrap_or_default(), what),
        Pk::HtmlFile => return read_text(cx.dir, p.html_file.as_deref().unwrap_or_default(), what),
        Pk::Hex | Pk::Form | Pk::BytesFile => unreachable!("not text"),
    };
    Ok(inline.clone().unwrap_or_default())
}

fn payload_bytes(cx: &Cx<'_>, what: &str, p: &RawPayload, kind: Pk) -> R<Vec<u8>> {
    match kind {
        Pk::Hex => hex(what, p.hex.as_deref().unwrap_or_default()),
        Pk::BytesFile => read_file(cx.dir, p.bytes_file.as_deref().unwrap_or_default(), what),
        _ => unreachable!("not bytes"),
    }
}

/// A template that may hold holes; its captures bind variables when the
/// expectation it belongs to ends, its variable uses must be bound already.
/// With `captures` false, capturing is refused.
fn expect_template(cx: &mut Cx<'_>, what: &str, text: &str, captures: bool) -> R<Template> {
    let t = Template::parse(text).map_err(|e| format!("{what}: {e}"))?;
    for v in t.variables() {
        cx.check_bound(what, v)?;
    }
    let names: Vec<String> = t.captures().map(str::to_owned).collect();
    if !names.is_empty() && !captures {
        return Err(format!(
            "{what}: a capture is not allowed here (it would depend on which entry matched); capture in an ordered or single expectation"
        ));
    }
    for n in names {
        if cx.bound.contains(&n) || !cx.pending.insert(n.clone()) {
            return Err(format!("{what}: variable `{n}` is captured twice"));
        }
    }
    Ok(t)
}

impl Cx<'_> {
    /// Refuses a use of `v` where it is not bound.
    fn check_bound(&self, what: &str, v: &str) -> R<()> {
        if self.bound.contains(v) {
            Ok(())
        } else if self.pending.contains(v) {
            Err(format!(
                "{what}: variable `{v}` is captured by this same expectation; a capture is bound once its expectation has matched, so use it from the next step on (or in a later entry of a list matched in order)"
            ))
        } else {
            Err(format!(
                "{what}: variable `{v}` is used before a step captures it"
            ))
        }
    }

    /// Binds the captures of the expectation that has just been read.
    fn bind_pending(&mut self) {
        self.bound.append(&mut self.pending);
    }
}

/// A template used to build something: variables, no holes.
fn build_template(cx: &Cx<'_>, what: &str, text: &str) -> R<Template> {
    let t = Template::parse(text).map_err(|e| format!("{what}: {e}"))?;
    if t.has_holes() {
        return Err(format!(
            "{what}: holes are for expectations; here only {{{{name}}}} variables may be used"
        ));
    }
    for v in t.variables() {
        cx.check_bound(what, v)?;
    }
    Ok(t)
}

fn input(cx: &Cx<'_>, what: &str, p: &RawPayload) -> R<Input> {
    let k = payload_kind(what, p, &[Pk::Text, Pk::Hex, Pk::TextFile, Pk::BytesFile])?;
    Ok(match k {
        Pk::Text | Pk::TextFile => Input::Text(payload_text(cx, what, p, k)?),
        _ => Input::Bytes(payload_bytes(cx, what, p, k)?),
    })
}

/// An expected body: a template (holes allowed) or exact bytes.
fn expect_body(cx: &mut Cx<'_>, what: &str, p: &RawPayload, captures: bool) -> R<Template> {
    let k = payload_kind(
        what,
        p,
        &[
            Pk::Text,
            Pk::Json,
            Pk::Html,
            Pk::Hex,
            Pk::TextFile,
            Pk::JsonFile,
            Pk::HtmlFile,
            Pk::BytesFile,
        ],
    )?;
    match k {
        Pk::Hex | Pk::BytesFile => Ok(Template::exact(payload_bytes(cx, what, p, k)?)),
        _ => {
            let text = payload_text(cx, what, p, k)?;
            expect_template(cx, what, &text, captures)
        }
    }
}

struct RawOutcome {
    returns: Option<RawPayload>,
    returns_nothing: Option<bool>,
    throws: Option<String>,
    error: Option<RawPayload>,
    faults: Option<String>,
    agrees_with: Option<String>,
}

/// The expected outcome of a call; `None` when no outcome key is given.
fn call_expect(cx: &mut Cx<'_>, at: &str, o: RawOutcome, vector: bool) -> R<Option<CallExpect>> {
    let given = [
        o.returns.is_some(),
        o.returns_nothing.is_some(),
        o.throws.is_some(),
        o.faults.is_some(),
        o.agrees_with.is_some(),
    ]
    .iter()
    .filter(|&&b| b)
    .count();
    if given > 1 {
        return Err(format!(
            "{at}: give only one of returns, returns_nothing, throws, faults, agrees_with"
        ));
    }
    if o.error.is_some() && o.throws.is_none() {
        return Err(format!(
            "{at}: `error` describes a thrown error, so it needs `throws`"
        ));
    }
    if let Some(p) = o.returns {
        let what = format!("{at}.returns");
        let k = payload_kind(
            &what,
            &p,
            &[
                Pk::Json,
                Pk::Html,
                Pk::Hex,
                Pk::JsonFile,
                Pk::HtmlFile,
                Pk::BytesFile,
            ],
        )?;
        let out = match k {
            Pk::Hex | Pk::BytesFile => OutputExpect::Bytes(payload_bytes(cx, &what, &p, k)?),
            Pk::Json | Pk::JsonFile => {
                let text = payload_text(cx, &what, &p, k)?;
                OutputExpect::Json(expect_template(cx, &what, &text, !vector)?)
            }
            _ => {
                let text = payload_text(cx, &what, &p, k)?;
                OutputExpect::Html(expect_template(cx, &what, &text, !vector)?)
            }
        };
        return Ok(Some(CallExpect::Returns(out)));
    }
    if let Some(b) = o.returns_nothing {
        if !b {
            return Err(format!(
                "{at}: returns_nothing = false says nothing; leave it out"
            ));
        }
        return Ok(Some(CallExpect::ReturnsNothing));
    }
    if let Some(name) = o.throws {
        let error = match o.error {
            None => None,
            Some(p) => {
                let what = format!("{at}.error");
                let k = payload_kind(&what, &p, &[Pk::Json, Pk::JsonFile])?;
                let text = payload_text(cx, &what, &p, k)?;
                Some(expect_template(cx, &what, &text, !vector)?)
            }
        };
        return Ok(Some(CallExpect::Throws { name, error }));
    }
    if let Some(name) = o.faults {
        return Ok(Some(CallExpect::Faults(name)));
    }
    if let Some(f) = o.agrees_with {
        if !vector {
            return Err(format!("{at}: agrees_with belongs to vectors"));
        }
        function_name(at, &f)?;
        return Ok(Some(CallExpect::AgreesWith(f)));
    }
    Ok(None)
}

/// Header names never compared: implementation-defined (§1.3) or part of
/// the transport, which differs between HTTP versions. `Alt-Svc` advertises
/// other HTTP versions, and which versions are offered is
/// implementation-defined (§1.3) beyond HTTP/1.1 and HTTP/2. The
/// connection-specific fields (RFC 9113 §8.2.2: `Connection`,
/// `Proxy-Connection`, `Keep-Alive`, `Transfer-Encoding`, `Upgrade`) exist
/// only in HTTP/1.1, and the WebSocket handshake's own fields only in its
/// HTTP/1.1 form (RFC 6455; over HTTP/2, RFC 8441, the handshake has no
/// `Sec-WebSocket-Accept`) or describe the frames' compression and
/// protocol version, which belong to the transport as framing does.
pub(crate) fn ignored_header(name: &str) -> Option<&'static str> {
    match name {
        "server" | "date" => Some("is implementation-defined (§1.3)"),
        n if n.starts_with("x-ryo-") => Some("is implementation-defined (§1.3)"),
        "alt-svc" => {
            Some("advertises the HTTP versions offered, which are implementation-defined (§1.3)")
        }
        "content-length" | "transfer-encoding" | "connection" | "proxy-connection"
        | "keep-alive" | "upgrade" | "content-encoding" => Some(
            "belongs to the transport's framing, which varies with the HTTP version and the compression (§1.3)",
        ),
        "sec-websocket-accept" | "sec-websocket-extensions" | "sec-websocket-version" => Some(
            "belongs to the WebSocket handshake's transport, which differs between HTTP/1.1 (RFC 6455) and HTTP/2 (RFC 8441)",
        ),
        _ => None,
    }
}

/// Refuses an expected `Vary` value that could never hold: one naming
/// `Accept-Encoding`, a member that is never compared (compression adds it,
/// §13.4), and one not written in the form observed values are compared in
/// (members joined by `, `, see `compare::vary_members`).
fn vary_value(what: &str, name: &str, value: &str) -> R<()> {
    if name != "vary" {
        return Ok(());
    }
    if value
        .split(',')
        .any(|m| m.trim().eq_ignore_ascii_case("accept-encoding"))
    {
        return Err(format!(
            "{what}: the `Accept-Encoding` member of `vary` belongs to the transport's compression (§1.3, §13.4); it is never compared"
        ));
    }
    match super::compare::vary_members(value) {
        Some(form) if form == value => Ok(()),
        Some(form) => Err(format!(
            "{what}: observed `vary` values are compared with their members joined by `, `; write `{form}`"
        )),
        None => Err(format!(
            "{what}: a `vary` field without members is never observed; leave it out, or list `vary` in headers_absent"
        )),
    }
}

/// A method as written in a case: upper-case ASCII letters, as methods are
/// sent and compared exactly.
fn method(what: &str, m: &str) -> R<()> {
    if m.is_empty() || !m.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(format!("{what}: `{m}` is not an upper-case method"));
    }
    Ok(())
}

fn header_name(what: &str, name: &str) -> R<String> {
    let lower = name.to_ascii_lowercase();
    if lower.is_empty() || !lower.bytes().all(|b| b.is_ascii_graphic() && b != b':') {
        return Err(format!("{what}: `{name}` is not a header name"));
    }
    Ok(lower)
}

fn expected_headers(
    cx: &mut Cx<'_>,
    what: &str,
    list: &[(String, String)],
) -> R<Vec<(String, Template)>> {
    let mut out = Vec::new();
    for (name, value) in list {
        let name = header_name(what, name)?;
        if let Some(why) = ignored_header(&name) {
            return Err(format!("{what}: `{name}` {why}; it is never compared"));
        }
        vary_value(what, &name, value)?;
        let t = expect_template(cx, &format!("{what}.{name}"), value, true)?;
        if name == "etag" && !t.has_holes() {
            return Err(format!(
                "{what}: the text of an ETag is implementation-defined (§1.3); write {{{{*}}}} or a capture"
            ));
        }
        out.push((name, t));
    }
    Ok(out)
}

fn response_expect(
    cx: &mut Cx<'_>,
    what: &str,
    r: RawResponseExpect,
    captures: bool,
) -> R<ResponseExpect> {
    let check_headers =
        |cx: &mut Cx<'_>, w: &str, list: &[(String, String)]| -> R<Vec<(String, Template)>> {
            if captures {
                expected_headers(cx, w, list)
            } else {
                let before = cx.pending.len();
                let h = expected_headers(cx, w, list)?;
                if cx.pending.len() != before {
                    return Err(format!(
                        "{w}: a capture is not allowed in an expectation matched in any order"
                    ));
                }
                Ok(h)
            }
        };
    let headers = match &r.headers {
        None => None,
        Some(list) => Some(check_headers(cx, &format!("{what}.headers"), list)?),
    };
    let headers_include =
        check_headers(cx, &format!("{what}.headers_include"), &r.headers_include)?;
    let mut headers_absent = Vec::new();
    for n in &r.headers_absent {
        let name = header_name(&format!("{what}.headers_absent"), n)?;
        if let Some(why) = ignored_header(&name) {
            return Err(format!(
                "{what}.headers_absent: `{name}` {why}; it is never compared"
            ));
        }
        headers_absent.push(name);
    }
    if headers.is_some() && !r.headers_include.is_empty() {
        return Err(format!(
            "{what}: `headers` already lists every header; leave out headers_include"
        ));
    }
    let body = r
        .body
        .as_ref()
        .map(|p| expect_body(cx, &format!("{what}.body"), p, captures))
        .transpose()?;
    if r.status.is_some_and(|s| !(100..=599).contains(&s)) {
        return Err(format!("{what}.status: not an HTTP status"));
    }
    Ok(ResponseExpect {
        status: r.status,
        headers,
        headers_include,
        headers_absent,
        body,
    })
}

fn label(cx: &mut Cx<'_>, what: &str, l: Option<String>) -> R<Option<String>> {
    if let Some(l) = &l {
        if l.is_empty() {
            return Err(format!("{what}: a label is not empty"));
        }
        if !cx.labels.insert(l.clone()) {
            return Err(format!("{what}: label `{l}` is used twice"));
        }
    }
    Ok(l)
}

fn request_spec(cx: &mut Cx<'_>, what: &str, r: RawRequest) -> R<RequestSpec> {
    let method_name = r.method.unwrap_or_else(|| "GET".to_owned());
    method(&format!("{what}.method"), &method_name)?;
    if !r.target.starts_with('/') {
        return Err(format!("{what}.target: `{}` must begin with `/`", r.target));
    }
    let target = build_template(cx, &format!("{what}.target"), &r.target)?;
    let mut headers = Vec::new();
    for (name, value) in &r.headers {
        let name = header_name(&format!("{what}.headers"), name)?;
        headers.push((
            name.clone(),
            build_template(cx, &format!("{what}.headers.{name}"), value)?,
        ));
    }
    let has_type = headers.iter().any(|(n, _)| n == "content-type");
    let body = match &r.body {
        None => BodySpec::Bytes(Template::exact(Vec::new())),
        Some(p) => {
            let w = format!("{what}.body");
            let k = payload_kind(
                &w,
                p,
                &[
                    Pk::Text,
                    Pk::Json,
                    Pk::Html,
                    Pk::Hex,
                    Pk::Form,
                    Pk::TextFile,
                    Pk::JsonFile,
                    Pk::HtmlFile,
                    Pk::BytesFile,
                ],
            )?;
            let media = match k {
                Pk::Json | Pk::JsonFile => Some("application/json"),
                Pk::Form => Some("application/x-www-form-urlencoded"),
                _ => None,
            };
            if let Some(m) = media
                && !has_type
            {
                headers.push((
                    "content-type".to_owned(),
                    Template::exact(m.as_bytes().to_vec()),
                ));
            }
            match k {
                Pk::Hex | Pk::BytesFile => {
                    BodySpec::Bytes(Template::exact(payload_bytes(cx, &w, p, k)?))
                }
                Pk::Form => {
                    let mut pairs = Vec::new();
                    for (n, v) in p.form.as_deref().unwrap_or_default() {
                        pairs.push((build_template(cx, &w, n)?, build_template(cx, &w, v)?));
                    }
                    BodySpec::Form(pairs)
                }
                _ => {
                    let text = payload_text(cx, &w, p, k)?;
                    BodySpec::Bytes(build_template(cx, &w, &text)?)
                }
            }
        }
    };
    let version = match r.version.as_deref() {
        None => None,
        Some("1.1") => Some(HttpVersion::Http1),
        Some("2") => Some(HttpVersion::Http2),
        Some(v) => return Err(format!("{what}.version: `{v}` is not \"1.1\" or \"2\"")),
    };
    let label = label(cx, &format!("{what}.label"), r.label)?;
    Ok(RequestSpec {
        method: method_name,
        target,
        headers,
        body,
        version,
        label,
    })
}

fn conn<'c>(cx: &'c Cx<'_>, what: &str, name: &str, kind: ConnKind) -> R<&'c str> {
    match cx.conns.get_key_value(name) {
        Some((n, &k)) if k == kind => Ok(n),
        Some(_) => Err(format!(
            "{what}: connection `{name}` is a {}",
            if kind == ConnKind::Socket {
                "stream, not a socket"
            } else {
                "socket, not a stream"
            }
        )),
        None => Err(format!(
            "{what}: no earlier step opened connection `{name}`"
        )),
    }
}

/// The entries of an `expect_…` list. Where the entry an expectation is
/// matched to is not determined (two or more entries, in any order),
/// neither captures nor labels are allowed: either would take its value or
/// position from whichever entry the assignment happened to choose.
fn entries<T, U>(
    cx: &mut Cx<'_>,
    what: &str,
    list: Vec<U>,
    ordered: bool,
    mut each: impl FnMut(&mut Cx<'_>, &str, U, bool) -> R<(Option<String>, T)>,
) -> R<EntriesExpect<T>> {
    let determined = ordered || list.len() == 1;
    let mut out = Vec::new();
    for (i, u) in list.into_iter().enumerate() {
        let w = format!("{what}[{}]", i + 1);
        let (l, expect) = each(cx, &w, u, determined)?;
        // An entry's captures serve the entries after it (matched in order)
        // and the later steps.
        cx.bind_pending();
        if l.is_some() && !determined {
            return Err(format!(
                "{w}.label: in a list of two or more entries matched in any order, which entry a label names is not determined; give the step `ordered = true` (where the specification defines the order) or label a list of one entry"
            ));
        }
        out.push(Labelled {
            label: label(cx, &format!("{w}.label"), l)?,
            expect,
        });
    }
    Ok(EntriesExpect {
        entries: out,
        ordered,
    })
}

fn opt_template(
    cx: &mut Cx<'_>,
    what: &str,
    t: Option<String>,
    captures: bool,
) -> R<Option<Template>> {
    t.map(|t| expect_template(cx, what, &t, captures))
        .transpose()
}

fn step(cx: &mut Cx<'_>, s: RawStep, database: bool) -> R<Action> {
    let actions: Vec<&str> = [
        (s.request.is_some(), "request"),
        (s.concurrent.is_some(), "concurrent"),
        (s.connect.is_some(), "connect"),
        (s.open.is_some(), "open"),
        (s.send.is_some(), "send"),
        (s.close.is_some(), "close"),
        (s.call.is_some(), "call"),
        (s.advance_ms.is_some(), "advance_ms"),
        (s.run_jobs.is_some(), "run_jobs"),
        (s.refuse_commits.is_some(), "refuse_commits"),
        (s.stub.is_some(), "stub"),
        (s.expect_commits.is_some(), "expect_commits"),
        (s.expect_events.is_some(), "expect_events"),
        (s.expect_jobs.is_some(), "expect_jobs"),
        (s.expect_published.is_some(), "expect_published"),
        (s.expect_outbound.is_some(), "expect_outbound"),
        (s.expect_mail.is_some(), "expect_mail"),
        (s.expect_messages.is_some(), "expect_messages"),
        (s.expect_body.is_some(), "expect_body"),
        (s.expect_same_messages.is_some(), "expect_same_messages"),
        (s.expect_table.is_some(), "expect_table"),
        (s.expect_order.is_some(), "expect_order"),
    ]
    .into_iter()
    .filter_map(|(on, k)| on.then_some(k))
    .collect();
    let action = match actions.as_slice() {
        [a] => *a,
        [] => {
            let modifiers: Vec<&str> = [
                (s.expect.is_some(), "expect"),
                (s.expect_any_order.is_some(), "expect_any_order"),
                (s.ordered.is_some(), "ordered"),
                (s.input.is_some(), "input"),
                (s.returns.is_some(), "returns"),
                (s.returns_nothing.is_some(), "returns_nothing"),
                (s.throws.is_some(), "throws"),
                (s.error.is_some(), "error"),
                (s.faults.is_some(), "faults"),
            ]
            .into_iter()
            .filter_map(|(on, k)| on.then_some(k))
            .collect();
            return Err(if modifiers.is_empty() {
                "a step does exactly one thing, but this one is empty".into()
            } else {
                format!(
                    "a step does exactly one thing, but none of its keys is an action; it has only {}",
                    modifiers.join(", ")
                )
            });
        }
        many => {
            return Err(format!(
                "a step does exactly one thing, but this one has {}",
                many.join(", ")
            ));
        }
    };
    // Modifiers, and which actions take them.
    let takes = |key: &str, present: bool, allowed: &[&str]| -> R<()> {
        if present && !allowed.contains(&action) {
            Err(format!("`{key}` does not belong to a `{action}` step"))
        } else {
            Ok(())
        }
    };
    takes(
        "expect",
        s.expect.is_some(),
        &["request", "connect", "open"],
    )?;
    takes(
        "expect_any_order",
        s.expect_any_order.is_some(),
        &["concurrent"],
    )?;
    takes("input", s.input.is_some(), &["call"])?;
    let outcome_given = s.returns.is_some()
        || s.returns_nothing.is_some()
        || s.throws.is_some()
        || s.error.is_some()
        || s.faults.is_some();
    takes(
        "returns, returns_nothing, throws, error or faults",
        outcome_given,
        &["call"],
    )?;
    takes(
        "ordered",
        s.ordered.is_some(),
        &[
            "expect_commits",
            "expect_events",
            "expect_jobs",
            "expect_published",
            "expect_outbound",
            "expect_mail",
            "expect_messages",
        ],
    )?;
    // Journal entries of one kind come from independent turns, so their
    // order is asserted only on request; the messages of one socket arrive
    // in a defined order, so they are compared in order unless the step says
    // `ordered = false`.
    let ordered = s.ordered.unwrap_or(action == "expect_messages");

    Ok(match action {
        "request" => {
            let request = request_spec(cx, "request", s.request.expect("present"))?;
            let expect = s
                .expect
                .map(|e| response_expect(cx, "expect", e, true))
                .transpose()?;
            Action::Request { request, expect }
        }
        "concurrent" => {
            let raw = s.concurrent.expect("present");
            if raw.len() < 2 {
                return Err("concurrent: send at least two requests".into());
            }
            let mut requests = Vec::new();
            for (i, r) in raw.into_iter().enumerate() {
                requests.push(request_spec(cx, &format!("concurrent[{}]", i + 1), r)?);
            }
            let exp = s
                .expect_any_order
                .ok_or("concurrent: give expect_any_order, one expectation per request")?;
            if exp.len() != requests.len() {
                return Err(format!(
                    "expect_any_order: {} expectations for {} requests",
                    exp.len(),
                    requests.len()
                ));
            }
            let mut expect = Vec::new();
            for (i, e) in exp.into_iter().enumerate() {
                expect.push(response_expect(
                    cx,
                    &format!("expect_any_order[{}]", i + 1),
                    e,
                    false,
                )?);
            }
            Action::Concurrent { requests, expect }
        }
        "connect" | "open" => {
            let kind = if action == "connect" {
                ConnKind::Socket
            } else {
                ConnKind::Stream
            };
            let raw = if action == "connect" {
                s.connect
            } else {
                s.open
            }
            .expect("present");
            let name = raw.conn.clone();
            if name.is_empty() {
                return Err(format!("{action}.conn: name the connection"));
            }
            let request = request_spec(
                cx,
                action,
                RawRequest {
                    method: raw.method,
                    target: raw.target,
                    headers: raw.headers,
                    body: raw.body,
                    version: raw.version,
                    label: raw.label,
                },
            )?;
            if cx.conns.insert(name.clone(), kind).is_some() {
                return Err(format!(
                    "{action}.conn: connection `{name}` is opened twice"
                ));
            }
            let expect = s
                .expect
                .map(|e| response_expect(cx, "expect", e, true))
                .transpose()?;
            Action::Open {
                request,
                kind,
                conn: name,
                expect,
            }
        }
        "send" => {
            let r = s.send.expect("present");
            let c = conn(cx, "send.conn", &r.conn, ConnKind::Socket)?.to_owned();
            let message = match (r.text, r.hex) {
                (Some(t), None) => MessageTemplate::Text(build_template(cx, "send.text", &t)?),
                (None, Some(h)) => MessageTemplate::Binary(hex("send.hex", &h)?),
                _ => return Err("send: give exactly one of text, hex".into()),
            };
            Action::Send { conn: c, message }
        }
        "close" => {
            let r = s.close.expect("present");
            let c = conn(cx, "close.conn", &r.conn, ConnKind::Socket)
                .or_else(|_| conn(cx, "close.conn", &r.conn, ConnKind::Stream))?
                .to_owned();
            Action::Close {
                conn: c,
                code: r.code.unwrap_or(1000),
                reason: r.reason.unwrap_or_default(),
            }
        }
        "call" => {
            let function = s.call.expect("present");
            function_name("call", &function)?;
            let input = s
                .input
                .as_ref()
                .map(|p| input(cx, "input", p))
                .transpose()?;
            let outcome = RawOutcome {
                returns: s.returns,
                returns_nothing: s.returns_nothing,
                throws: s.throws,
                error: s.error,
                faults: s.faults,
                agrees_with: None,
            };
            let expect = call_expect(cx, "call", outcome, false)?.unwrap_or(CallExpect::Succeeds);
            Action::Call {
                function,
                input,
                expect,
            }
        }
        "advance_ms" => match s.advance_ms.expect("present") {
            0 => return Err("advance_ms: move the clock by at least 1 ms".into()),
            ms => Action::Advance(Duration::from_millis(ms)),
        },
        "run_jobs" => {
            if !s.run_jobs.expect("present") {
                return Err("run_jobs = false does nothing; leave the step out".into());
            }
            Action::RunJobs
        }
        "refuse_commits" => match s.refuse_commits.expect("present") {
            0 => return Err("refuse_commits: refuse at least one commit".into()),
            n => Action::RefuseCommits(n),
        },
        "stub" => {
            let r = s.stub.expect("present");
            let reply = match (r.failure.as_deref(), r.status) {
                (Some("connection"), None) => StubReply::ConnectionFailed,
                (Some("timeout"), None) => StubReply::TimedOut,
                (Some(f), None) => {
                    return Err(format!(
                        "stub.failure: `{f}` is not \"connection\" or \"timeout\""
                    ));
                }
                (Some(_), Some(_)) => {
                    return Err("stub: give a status or a failure, not both".into());
                }
                (None, None) => {
                    return Err("stub: give a status (and headers and body) or a failure".into());
                }
                (None, Some(status)) => {
                    let mut headers = Vec::new();
                    for (n, v) in &r.headers {
                        let n = header_name("stub.headers", n)?;
                        headers.push((
                            n.clone(),
                            build_template(cx, &format!("stub.headers.{n}"), v)?,
                        ));
                    }
                    let body = match &r.body {
                        None => Template::exact(Vec::new()),
                        Some(p) => {
                            let k = payload_kind(
                                "stub.body",
                                p,
                                &[
                                    Pk::Text,
                                    Pk::Json,
                                    Pk::Html,
                                    Pk::Hex,
                                    Pk::TextFile,
                                    Pk::JsonFile,
                                    Pk::HtmlFile,
                                    Pk::BytesFile,
                                ],
                            )?;
                            match k {
                                Pk::Hex | Pk::BytesFile => {
                                    Template::exact(payload_bytes(cx, "stub.body", p, k)?)
                                }
                                _ => build_template(
                                    cx,
                                    "stub.body",
                                    &payload_text(cx, "stub.body", p, k)?,
                                )?,
                            }
                        }
                    };
                    StubReply::Response {
                        status,
                        headers,
                        body,
                    }
                }
            };
            if r.failure.is_some() && (r.body.is_some() || !r.headers.is_empty()) {
                return Err("stub: a failure has no headers or body".into());
            }
            let url = Template::parse(&r.url).map_err(|e| format!("stub.url: {e}"))?;
            if url.captures().next().is_some() {
                return Err("stub.url: a stub matches with {{*}}; it cannot capture".into());
            }
            for v in url.variables() {
                cx.check_bound("stub.url", v)?;
            }
            if r.times == Some(0) {
                return Err("stub.times: a stub answers at least once".into());
            }
            method("stub.method", &r.method)?;
            Action::Stub(Stub {
                method: r.method,
                url,
                times: r.times,
                reply,
            })
        }
        "expect_commits" => Action::ExpectCommits(entries(
            cx,
            "expect_commits",
            s.expect_commits.expect("present"),
            ordered,
            |_cx, w, c: RawCommit, _cap| {
                let tables = match c.tables {
                    None => None,
                    Some(t) if t.is_empty() => {
                        return Err(format!(
                            "{w}.tables: a commit writes at least one table (§1.3(3)); leave `tables` out to accept any"
                        ));
                    }
                    Some(mut t) => {
                        t.sort();
                        if t.windows(2).any(|p| p[0] == p[1]) {
                            return Err(format!("{w}.tables: a table is listed twice"));
                        }
                        Some(t)
                    }
                };
                Ok((c.label, CommitExpect { tables }))
            },
        )?),
        "expect_events" => Action::ExpectEvents(entries(
            cx,
            "expect_events",
            s.expect_events.expect("present"),
            ordered,
            |cx, w, e: RawEvent, cap| {
                Ok((
                    e.label,
                    EventExpect {
                        name: e.event,
                        value: opt_template(cx, &format!("{w}.value"), e.value, cap)?,
                    },
                ))
            },
        )?),
        "expect_jobs" => Action::ExpectJobs(entries(
            cx,
            "expect_jobs",
            s.expect_jobs.expect("present"),
            ordered,
            |cx, w, j: RawJob, cap| {
                let at =
                    j.at.as_ref()
                        .map(|dt| instant(&format!("{w}.at"), dt))
                        .transpose()?;
                Ok((
                    j.label,
                    JobExpect {
                        name: j.job,
                        args: opt_template(cx, &format!("{w}.args"), j.args, cap)?,
                        at,
                    },
                ))
            },
        )?),
        "expect_published" => Action::ExpectPublished(entries(
            cx,
            "expect_published",
            s.expect_published.expect("present"),
            ordered,
            |cx, w, p: RawPublished, cap| {
                Ok((
                    p.label,
                    PublishedExpect {
                        topic: p.topic,
                        key: opt_template(cx, &format!("{w}.key"), p.key, cap)?,
                        message: opt_template(cx, &format!("{w}.message"), p.message, cap)?,
                    },
                ))
            },
        )?),
        "expect_outbound" => Action::ExpectOutbound(entries(
            cx,
            "expect_outbound",
            s.expect_outbound.expect("present"),
            ordered,
            |cx, w, o: RawOutbound, cap| {
                if let Some(m) = &o.method {
                    method(&format!("{w}.method"), m)?;
                }
                let url = opt_template(cx, &format!("{w}.url"), o.url, cap)?;
                let mut headers_include = Vec::new();
                for (n, v) in &o.headers_include {
                    let n = header_name(&format!("{w}.headers_include"), n)?;
                    headers_include.push((
                        n.clone(),
                        expect_template(cx, &format!("{w}.headers_include.{n}"), v, cap)?,
                    ));
                }
                let body = o
                    .body
                    .as_ref()
                    .map(|p| expect_body(cx, &format!("{w}.body"), p, cap))
                    .transpose()?;
                Ok((
                    o.label,
                    OutboundExpect {
                        method: o.method,
                        url,
                        headers_include,
                        body,
                    },
                ))
            },
        )?),
        "expect_mail" => Action::ExpectMail(entries(
            cx,
            "expect_mail",
            s.expect_mail.expect("present"),
            ordered,
            |cx, w, m: RawMail, cap| {
                Ok((
                    m.label,
                    MailExpect {
                        to: opt_template(cx, &format!("{w}.to"), m.to, cap)?,
                        subject: opt_template(cx, &format!("{w}.subject"), m.subject, cap)?,
                        body: opt_template(cx, &format!("{w}.body"), m.body, cap)?,
                    },
                ))
            },
        )?),
        "expect_messages" => {
            let r = s.expect_messages.expect("present");
            let c = conn(cx, "expect_messages.conn", &r.conn, ConnKind::Socket)?.to_owned();
            let messages = entries(
                cx,
                "expect_messages.messages",
                r.messages,
                ordered,
                |cx, w, m: RawMessage, cap| {
                    let t = match (m.text, m.hex) {
                        (Some(t), None) => MessageTemplate::Text(expect_template(
                            cx,
                            &format!("{w}.text"),
                            &t,
                            cap,
                        )?),
                        (None, Some(h)) => MessageTemplate::Binary(hex(&format!("{w}.hex"), &h)?),
                        _ => return Err(format!("{w}: give exactly one of text, hex")),
                    };
                    Ok((m.label, t))
                },
            )?;
            Action::ExpectMessages {
                conn: c,
                messages,
                closed: r.closed,
            }
        }
        "expect_body" => {
            let r = s.expect_body.expect("present");
            let c = conn(cx, "expect_body.conn", &r.conn, ConnKind::Stream)?.to_owned();
            let body = match &r.body {
                None => Template::parse("{{*}}").expect("valid"),
                Some(p) => expect_body(cx, "expect_body.body", p, true)?,
            };
            Action::ExpectBody {
                conn: c,
                body,
                ended: r.ended.unwrap_or(false),
            }
        }
        "expect_same_messages" => {
            let list = s.expect_same_messages.expect("present");
            if list.len() < 2 {
                return Err("expect_same_messages: name at least two sockets".into());
            }
            let mut names = Vec::new();
            for n in &list {
                let c = conn(cx, "expect_same_messages", n, ConnKind::Socket)?.to_owned();
                if names.contains(&c) {
                    return Err(format!("expect_same_messages: `{c}` is named twice"));
                }
                names.push(c);
            }
            Action::ExpectSameMessages(names)
        }
        "expect_table" => {
            if !database {
                return Err(
                    "expect_table: tables exist only in a case with needs = [\"database\"]".into(),
                );
            }
            let r = s.expect_table.expect("present");
            let mut rows = Vec::new();
            for (i, row) in r.rows.into_iter().enumerate() {
                let mut columns = Vec::new();
                for (name, cell) in row {
                    let w = format!("expect_table.rows[{}].{name}", i + 1);
                    let v = match cell {
                        toml::Value::String(t) => Some(expect_template(cx, &w, &t, false)?),
                        toml::Value::Table(t) => {
                            if let Some(k) = t.keys().find(|k| *k != "null") {
                                return Err(format!(
                                    "{w}: `{k}` is not a key of a cell (write a string, or {{ null = true }})"
                                ));
                            }
                            match t.get("null") {
                                Some(toml::Value::Boolean(true)) => None,
                                _ => {
                                    return Err(format!(
                                        "{w}: write a string, or {{ null = true }}"
                                    ));
                                }
                            }
                        }
                        other => {
                            return Err(format!(
                                "{w}: write a string, or {{ null = true }}, not {}",
                                toml_type(&other)
                            ));
                        }
                    };
                    columns.push((name, v));
                }
                rows.push(RowExpect { columns });
            }
            Action::ExpectTable {
                table: r.table,
                rows,
            }
        }
        "expect_order" => {
            let list = s.expect_order.expect("present");
            if list.len() < 2 {
                return Err("expect_order: name at least two labels".into());
            }
            for l in &list {
                if !cx.labels.contains(l) {
                    return Err(format!("expect_order: no earlier step defines label `{l}`"));
                }
            }
            Action::ExpectOrder(list)
        }
        _ => unreachable!("every action is handled"),
    })
}

// ── The file, as written ────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCase {
    format: Option<i64>,
    kind: String,
    title: Option<String>,
    rules: Vec<String>,
    #[serde(default)]
    issues: Vec<String>,
    modes: Option<Vec<String>>,
    #[serde(default)]
    needs: Vec<String>,
    setup: Option<RawSetup>,
    expect: Option<RawExpect>,
    vectors: Option<RawVectorsHead>,
    #[serde(default)]
    vector: Vec<RawVector>,
    #[serde(default)]
    step: Vec<RawStep>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawSetup {
    clock: Option<Datetime>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    start_fails: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawExpect {
    rejected_by: Option<Vec<String>>,
    warnings: Option<Vec<String>>,
    surface: Option<String>,
    /// `"pass"` or a table of tests: see [`tests_expect`].
    tests: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVectorsHead {
    subject: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawVector {
    name: String,
    call: Option<String>,
    input: Option<RawPayload>,
    returns: Option<RawPayload>,
    returns_nothing: Option<bool>,
    throws: Option<String>,
    error: Option<RawPayload>,
    faults: Option<String>,
    agrees_with: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawPayload {
    text: Option<String>,
    json: Option<String>,
    html: Option<String>,
    hex: Option<String>,
    form: Option<Vec<(String, String)>>,
    text_file: Option<String>,
    json_file: Option<String>,
    html_file: Option<String>,
    bytes_file: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequest {
    method: Option<String>,
    target: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    body: Option<RawPayload>,
    version: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOpen {
    conn: String,
    method: Option<String>,
    target: String,
    #[serde(default)]
    headers: Vec<(String, String)>,
    body: Option<RawPayload>,
    version: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSend {
    conn: String,
    text: Option<String>,
    hex: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClose {
    conn: String,
    code: Option<u16>,
    reason: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStub {
    method: String,
    url: String,
    times: Option<u32>,
    status: Option<u16>,
    #[serde(default)]
    headers: Vec<(String, String)>,
    body: Option<RawPayload>,
    failure: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResponseExpect {
    status: Option<u16>,
    headers: Option<Vec<(String, String)>>,
    #[serde(default)]
    headers_include: Vec<(String, String)>,
    #[serde(default)]
    headers_absent: Vec<String>,
    body: Option<RawPayload>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommit {
    tables: Option<Vec<String>>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEvent {
    event: Option<String>,
    value: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJob {
    job: Option<String>,
    args: Option<String>,
    at: Option<Datetime>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPublished {
    topic: Option<String>,
    key: Option<String>,
    message: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOutbound {
    method: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers_include: Vec<(String, String)>,
    body: Option<RawPayload>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMail {
    to: Option<String>,
    subject: Option<String>,
    body: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessages {
    conn: String,
    #[serde(default)]
    messages: Vec<RawMessage>,
    closed: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    text: Option<String>,
    hex: Option<String>,
    label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBody {
    conn: String,
    body: Option<RawPayload>,
    ended: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTable {
    table: String,
    /// Each cell a string or `{ null = true }`, read by hand so that an
    /// error names the column.
    rows: Vec<BTreeMap<String, toml::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    request: Option<RawRequest>,
    concurrent: Option<Vec<RawRequest>>,
    connect: Option<RawOpen>,
    open: Option<RawOpen>,
    send: Option<RawSend>,
    close: Option<RawClose>,
    call: Option<String>,
    advance_ms: Option<u64>,
    run_jobs: Option<bool>,
    refuse_commits: Option<u32>,
    stub: Option<RawStub>,
    expect_commits: Option<Vec<RawCommit>>,
    expect_events: Option<Vec<RawEvent>>,
    expect_jobs: Option<Vec<RawJob>>,
    expect_published: Option<Vec<RawPublished>>,
    expect_outbound: Option<Vec<RawOutbound>>,
    expect_mail: Option<Vec<RawMail>>,
    expect_messages: Option<RawMessages>,
    expect_body: Option<RawBody>,
    expect_same_messages: Option<Vec<String>>,
    expect_table: Option<RawTable>,
    expect_order: Option<Vec<String>>,
    expect: Option<RawResponseExpect>,
    expect_any_order: Option<Vec<RawResponseExpect>>,
    ordered: Option<bool>,
    input: Option<RawPayload>,
    returns: Option<RawPayload>,
    returns_nothing: Option<bool>,
    throws: Option<String>,
    error: Option<RawPayload>,
    faults: Option<String>,
}
