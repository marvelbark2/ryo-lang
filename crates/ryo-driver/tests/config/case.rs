//! Reading the cases of `conformance/25-config/toml/` for `tests/config.rs`.
//!
//! A case is a directory in the format of `conformance/README.md`: a
//! `case.toml`, the program in `package/` (here always with its own
//! `ryo.toml`), and, for this test only, `expect/config.toml`, which the
//! suite's runner ignores. That file holds what the format has no place for
//! because the runner looks only at what a program does:
//!
//! - `[values]`: the typed values the reader must give, keyed as in the
//!   table of §25.2 (see `expect.rs` for the vocabulary);
//! - `[program]`: what the package's sources declare that needs a setting,
//!   given by hand because the reader does not see the sources;
//! - `[reader]`: for a package that is refused by what the reader does not
//!   see, such as its `ryo.lock`: `rejected_by`, the rules by which the reader
//!   alone refuses it, and the `reason`;
//! - `[startup]` and `[startup.values]`: what reading the environment at
//!   startup gives, with the variables of `case.toml`'s `[setup] env`.
//!
//! Every table refuses keys it does not know, as the format does.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The directory of the cases, from the workspace root.
pub const ROOT: &str = "conformance/25-config/toml";

/// The workspace root, two levels above this crate's manifest.
pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The kinds of case this directory uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `ryo check` accepts the package.
    Accept,
    /// `ryo check` rejects it by exactly `rejected_by`.
    Reject,
    /// The package is started (and either fails to start or is driven).
    Script,
}

/// What the package's sources declare that makes a setting required.
#[derive(Debug, Clone, Default)]
pub struct Program {
    /// `(kind, name)` of each declaration or use that needs the database:
    /// `kind` is `table`, `job`, `event`, `session`, `shared_rate`,
    /// `idempotent_route`, `once`, `topic` or `mail_queue`.
    pub database_uses: Vec<(String, String)>,
    /// `(job, queue)` of each job.
    pub jobs: Vec<(String, String)>,
    /// How many calls send mail.
    pub mail_senders: usize,
}

impl Program {
    /// Whether the sources declare nothing that needs a setting.
    pub fn is_empty(&self) -> bool {
        self.database_uses.is_empty() && self.jobs.is_empty() && self.mail_senders == 0
    }
}

/// `expect/config.toml`.
#[derive(Debug, Clone, Default)]
pub struct Lane {
    /// `[values]`, in the order written.
    pub values: Vec<(String, toml::Value)>,
    /// `[program]`.
    pub program: Program,
    /// `[reader] rejected_by`, sorted, if the reader does not see all that is
    /// wrong.
    pub reader_rejected_by: Option<Vec<String>>,
    /// `[startup] rejected_by`.
    pub startup_rejected_by: Option<Vec<String>>,
    /// `[startup.values]`, in the order written.
    pub startup_values: Vec<(String, toml::Value)>,
}

/// One case.
#[derive(Debug, Clone)]
pub struct Case {
    /// The case's id, its path under `conformance/`.
    pub id: String,
    /// `kind`.
    pub kind: Kind,
    /// `rules`.
    pub rules: Vec<String>,
    /// `issues`.
    pub issues: Vec<String>,
    /// `expect.rejected_by`, sorted (empty unless a reject case).
    pub rejected_by: Vec<String>,
    /// `setup.env`.
    pub env: BTreeMap<String, String>,
    /// `setup.start_fails`.
    pub start_fails: bool,
    /// The number of `[[step]]`s (their contents are the runner's business).
    pub steps: usize,
    /// `package/ryo.toml`.
    pub manifest: String,
    /// The `.ryo` files of `package/`, by path, sorted.
    pub sources: Vec<(String, String)>,
    /// `expect/config.toml`, or empty.
    pub lane: Lane,
}

/// Every case, sorted by id.
///
/// # Panics
///
/// If a case cannot be read, with the case's id and what is wrong.
pub fn all() -> Vec<Case> {
    let root = workspace().join(ROOT);
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .unwrap_or_else(|e| panic!("cannot list {ROOT}: {e}"))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            let hidden = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| n.starts_with('.'));
            !hidden && path.is_dir()
        })
        .collect();
    dirs.sort();
    dirs.iter().map(|dir| load(dir)).collect()
}

fn load(dir: &Path) -> Case {
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .expect("a UTF-8 directory name");
    let id = format!("25-config/toml/{name}");
    let fail = |what: &str| -> ! { panic!("{id}: {what}") };
    let read = |path: &Path| {
        fs::read_to_string(path).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())))
    };
    let parse = |path: &Path| -> toml::Table {
        read(path)
            .parse()
            .unwrap_or_else(|e| fail(&format!("{} is not TOML: {e}", path.display())))
    };

    let case_toml = dir.join("case.toml");
    if !case_toml.is_file() {
        fail("no case.toml");
    }
    let table = parse(&case_toml);
    only(
        &table,
        &[
            "kind", "title", "rules", "issues", "expect", "setup", "step",
        ],
        "case.toml",
        &id,
    );
    let kind = match table.get("kind").and_then(toml::Value::as_str) {
        Some("accept") => Kind::Accept,
        Some("reject") => Kind::Reject,
        Some("script") => Kind::Script,
        other => fail(&format!("kind {other:?} is not accept, reject or script")),
    };
    let rules = strings(table.get("rules"), "rules", &id);
    if rules.is_empty() {
        fail("rules is empty");
    }
    let issues = strings(table.get("issues"), "issues", &id);

    let mut rejected_by = Vec::new();
    if let Some(expect) = table.get("expect") {
        let expect = expect
            .as_table()
            .unwrap_or_else(|| fail("[expect] is not a table"));
        only(expect, &["rejected_by"], "[expect]", &id);
        rejected_by = strings(expect.get("rejected_by"), "expect.rejected_by", &id);
        rejected_by.sort();
    }
    if (kind == Kind::Reject) == rejected_by.is_empty() {
        fail("a reject case, and only a reject case, lists expect.rejected_by");
    }

    let mut env = BTreeMap::new();
    let mut start_fails = false;
    if let Some(setup) = table.get("setup") {
        let setup = setup
            .as_table()
            .unwrap_or_else(|| fail("[setup] is not a table"));
        only(setup, &["env", "start_fails"], "[setup]", &id);
        if let Some(vars) = setup.get("env") {
            let vars = vars
                .as_table()
                .unwrap_or_else(|| fail("setup.env is not a table"));
            for (k, v) in vars {
                let v = v
                    .as_str()
                    .unwrap_or_else(|| fail(&format!("setup.env.{k} is not a string")));
                env.insert(k.clone(), v.to_owned());
            }
        }
        start_fails = match setup.get("start_fails") {
            None => false,
            Some(v) => v
                .as_bool()
                .unwrap_or_else(|| fail("setup.start_fails is not a boolean")),
        };
    }
    let steps = match table.get("step") {
        None => 0,
        Some(v) => v
            .as_array()
            .unwrap_or_else(|| fail("[[step]] is not an array of tables"))
            .len(),
    };
    if kind == Kind::Script && start_fails == (steps > 0) {
        fail("a script either fails to start (start_fails, no steps) or has steps");
    }
    if kind != Kind::Script && (table.contains_key("setup") || steps > 0) {
        fail("only a script case here has [setup] or [[step]]");
    }

    let package = dir.join("package");
    let manifest_path = package.join("ryo.toml");
    if !manifest_path.is_file() {
        fail("package/ryo.toml is missing: every case here is about its own ryo.toml");
    }
    let manifest = read(&manifest_path);
    let mut sources = Vec::new();
    for entry in fs::read_dir(&package).expect("package/ is a directory") {
        let path = entry.expect("a directory entry").path();
        if path.extension().is_some_and(|e| e == "ryo") {
            let file = path
                .file_name()
                .and_then(|n| n.to_str())
                .expect("a UTF-8 file name")
                .to_owned();
            sources.push((file, read(&path)));
        }
    }
    sources.sort();

    let lane_path = dir.join("expect/config.toml");
    let lane = if lane_path.is_file() {
        lane(&parse(&lane_path), &id)
    } else {
        Lane::default()
    };

    // The lane file must agree with case.toml.
    if kind == Kind::Accept && lane.values.is_empty() {
        fail("an accept case states the values it expects in expect/config.toml [values]");
    }
    if kind == Kind::Script && start_fails != lane.startup_rejected_by.is_some() {
        fail("a script that fails to start, and only one, lists [startup] rejected_by");
    }
    if kind == Kind::Script && !start_fails && lane.startup_values.is_empty() {
        fail("a script that starts states the values it reads at startup in [startup.values]");
    }
    if kind != Kind::Script
        && (lane.startup_rejected_by.is_some() || !lane.startup_values.is_empty())
    {
        fail("only a script case has [startup]");
    }
    if let Some(seen) = &lane.reader_rejected_by {
        let fewer = seen.len() < rejected_by.len();
        if !fewer || !seen.iter().all(|rule| rejected_by.contains(rule)) {
            fail("[reader] rejected_by is some of expect.rejected_by, and not all");
        }
    }
    if lane.program.is_empty() != sources.is_empty() {
        fail("a case has .ryo sources exactly when expect/config.toml has [program]");
    }

    Case {
        id,
        kind,
        rules,
        issues,
        rejected_by,
        env,
        start_fails,
        steps,
        manifest,
        sources,
        lane,
    }
}

fn lane(table: &toml::Table, id: &str) -> Lane {
    let fail = |what: &str| -> ! { panic!("{id}: expect/config.toml: {what}") };
    only(
        table,
        &["values", "program", "reader", "startup"],
        "expect/config.toml",
        id,
    );
    let pairs = |value: Option<&toml::Value>, what: &str| -> Vec<(String, toml::Value)> {
        match value {
            None => Vec::new(),
            Some(v) => v
                .as_table()
                .unwrap_or_else(|| fail(&format!("[{what}] is not a table")))
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        }
    };
    let mut out = Lane {
        values: pairs(table.get("values"), "values"),
        ..Lane::default()
    };
    if let Some(program) = table.get("program") {
        let program = program
            .as_table()
            .unwrap_or_else(|| fail("[program] is not a table"));
        only(
            program,
            &["database_uses", "jobs", "mail_senders"],
            "[program]",
            id,
        );
        let entries = |key: &str, a: &str, b: &str| -> Vec<(String, String)> {
            let Some(list) = program.get(key) else {
                return Vec::new();
            };
            list.as_array()
                .unwrap_or_else(|| fail(&format!("program.{key} is not a list")))
                .iter()
                .map(|e| {
                    let e = e
                        .as_table()
                        .unwrap_or_else(|| fail(&format!("program.{key} holds a non-table")));
                    only(e, &[a, b], &format!("program.{key}"), id);
                    let get = |k: &str| {
                        e.get(k)
                            .and_then(toml::Value::as_str)
                            .unwrap_or_else(|| fail(&format!("program.{key}: `{k}` is missing")))
                            .to_owned()
                    };
                    (get(a), get(b))
                })
                .collect()
        };
        out.program = Program {
            database_uses: entries("database_uses", "kind", "name"),
            jobs: entries("jobs", "name", "queue"),
            mail_senders: match program.get("mail_senders") {
                None => 0,
                Some(v) => v
                    .as_integer()
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or_else(|| fail("program.mail_senders is not a count")),
            },
        };
        if out.program.is_empty() {
            fail("[program] declares nothing");
        }
    }
    if let Some(reader) = table.get("reader") {
        let reader = reader
            .as_table()
            .unwrap_or_else(|| fail("[reader] is not a table"));
        only(reader, &["rejected_by", "reason"], "[reader]", id);
        let reason = reader.get("reason").and_then(toml::Value::as_str);
        if reason.is_none_or(str::is_empty) {
            fail("[reader] gives no reason");
        }
        let mut seen = strings(reader.get("rejected_by"), "reader.rejected_by", id);
        seen.sort();
        out.reader_rejected_by = Some(seen);
    }
    if let Some(startup) = table.get("startup") {
        let startup = startup
            .as_table()
            .unwrap_or_else(|| fail("[startup] is not a table"));
        only(startup, &["rejected_by", "values"], "[startup]", id);
        if startup.contains_key("rejected_by") {
            out.startup_rejected_by = Some(strings(
                startup.get("rejected_by"),
                "startup.rejected_by",
                id,
            ));
        }
        out.startup_values = pairs(startup.get("values"), "startup.values");
    }
    out
}

/// Panics if `table` has a key outside `allowed`.
fn only(table: &toml::Table, allowed: &[&str], what: &str, id: &str) {
    for key in table.keys() {
        assert!(
            allowed.contains(&key.as_str()),
            "{id}: {what}: unknown key `{key}`"
        );
    }
}

/// A list of strings, each once; empty when absent.
fn strings(value: Option<&toml::Value>, what: &str, id: &str) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    let list: Vec<String> = value
        .as_array()
        .unwrap_or_else(|| panic!("{id}: `{what}` is not a list"))
        .iter()
        .map(|v| {
            v.as_str()
                .unwrap_or_else(|| panic!("{id}: `{what}` holds a non-string"))
                .to_owned()
        })
        .collect();
    for (i, s) in list.iter().enumerate() {
        assert!(!list[..i].contains(s), "{id}: `{what}` lists `{s}` twice");
    }
    list
}
