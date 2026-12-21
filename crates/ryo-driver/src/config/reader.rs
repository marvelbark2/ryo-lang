//! The walk over the parsed tree that checks every key of §25.2 and builds
//! the [`Config`].
//!
//! Every problem is reported, not only the first (§29.1(3)): a bad value is
//! reported and the walk goes on. The configuration is returned only when
//! nothing was reported; the [`Outline`] records each check-time fact as
//! soon as its key is read, so it survives a bad key elsewhere.
//!
//! **Where a diagnostic points.** A bad value is reported from its key
//! through its value (`listen = "nowhere"`), so that the diagnostic points
//! at the key and shows what is wrong with it. For one bad item of an array
//! the primary range is the key through the whole array, and a related range
//! marks the item, so that two bad items of one array stay distinct. An
//! unknown key points at the key alone, and a missing key at the key of its
//! section.

use super::forms;
use super::literal::parse_duration;
use super::model::{
    App, Assets, Config, Database, Dependency, DependencySource, Edition, Engine, EnvName, Events,
    GitPin, Header, IpRange, Jobs, Located, Mail, Outline, Package, PackageKind, Queue, Reading,
    Server, Setting, Storage, Written, toml_key,
};
use super::node::{self, Entry, Kind, Node};
use ryo_base::{Code, Diagnostic, FileId, SourceDb, Span, TextRange, codes, sort_diagnostics};
use std::time::Duration;

/// The sections of `ryo.toml`, in the order of §25.2.
const SECTIONS: [&str; 10] = [
    "package",
    "app",
    "server",
    "database",
    "assets",
    "jobs",
    "events",
    "storage",
    "mail",
    "dependencies",
];

/// The hint of a diagnostic about `env:` in a key whose type is not a
/// string.
const ENV_ONLY_STRINGS: &str = "`env:` applies only to the keys whose type in §25.2 is a string \
     (§25.2(1)); write this key's value itself";

/// Whether a string value may be `"env:NAME"` (the module documentation of
/// `config` gives the readings).
#[derive(Clone, Copy)]
enum EnvUse {
    /// Read at startup (§25.2(1)): a key whose type is a string and which
    /// only the running application uses.
    Read,
    /// Refused (`CFG0005`), for the reason given: a key whose type is a
    /// string but which `ryo check` needs before any startup.
    Refused(&'static str),
    /// Not applicable: the key's type is not a string, so `"env:…"` is
    /// reported under the key's own code, as any other bad text there.
    NotString,
}

/// The keys of `[package]`, each `None` when missing or bad.
struct PackageKeys {
    name: Option<Located<String>>,
    kind: Option<Located<PackageKind>>,
    edition: Option<Located<Edition>>,
}

/// Reads `ryo.toml` from `file` of `db`.
pub(super) fn read(db: &SourceDb, file: FileId) -> Reading {
    let text = db.file(file).text();
    let mut reader = Reader {
        file,
        diagnostics: Vec::new(),
        outline: Outline::unknown(file),
    };
    let config = match node::parse(text) {
        Ok(root) => reader.root(&root),
        Err(e) => {
            let message = format!("ryo.toml is not valid TOML: {}", one_line(&e.message));
            reader.error(codes::CFG0001, e.span, message);
            None
        }
    };
    let Reader {
        mut diagnostics,
        outline,
        ..
    } = reader;
    let config = match config {
        Some(config) if diagnostics.is_empty() => {
            debug_assert_eq!(config.outline(), outline, "the outline of a clean file");
            Some(config)
        }
        _ => {
            debug_assert!(
                !diagnostics.is_empty(),
                "a configuration was refused without a diagnostic"
            );
            sort_diagnostics(&mut diagnostics, db);
            None
        }
    };
    Reading {
        diagnostics,
        outline,
        config,
    }
}

/// The parser's message on one line, as a diagnostic's message must be.
fn one_line(message: &str) -> String {
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A section of the file: its entries, and where it is written.
struct Section<'n> {
    entries: &'n [Entry],
    /// The section's key (`package` in `[package]` or in `package.name`);
    /// `None` when absent. A table's own span would cover its whole body.
    at: Option<TextRange>,
}

impl Section<'_> {
    const ABSENT: Section<'static> = Section {
        entries: &[],
        at: None,
    };
}

/// A value of the file with the key it is written under, so that a
/// diagnostic about it can run from the key through the value.
#[derive(Clone, Copy)]
struct At<'n> {
    /// The key's range: the value's own key (the last segment of a dotted
    /// key), never the key of its section.
    key: Option<TextRange>,
    /// The value written under the key.
    value: &'n Node,
    /// For one item of an array value, the item.
    item: Option<&'n Node>,
}

impl<'n> At<'n> {
    fn entry(entry: &'n Entry) -> At<'n> {
        At {
            key: entry.key_span,
            value: &entry.value,
            item: None,
        }
    }

    /// One item of this array value.
    fn item(self, item: &'n Node) -> At<'n> {
        At {
            item: Some(item),
            ..self
        }
    }

    /// What is checked: the item, or the value.
    fn node(self) -> &'n Node {
        self.item.unwrap_or(self.value)
    }

    /// Where the checked value itself is, for [`Located`].
    fn value_range(self) -> Option<TextRange> {
        self.node().span
    }

    /// The primary range of a diagnostic about the value: from the key
    /// through the whole value, or whichever of the two is known.
    fn range(self) -> Option<TextRange> {
        match (self.key, self.value.span) {
            (Some(key), Some(value)) => Some(key.cover(value)),
            (key, value) => value.or(key),
        }
    }
}

struct Reader {
    file: FileId,
    diagnostics: Vec<Diagnostic>,
    /// The check-time facts, recorded as each is read.
    outline: Outline,
}

impl Reader {
    /// The span of `range` in `ryo.toml`, or the empty span at its start for
    /// something the file does not write (SFI-6).
    fn span(&self, range: Option<TextRange>) -> Span {
        match range {
            Some(r) => Span::new(self.file, r),
            None => Span::empty(self.file, 0),
        }
    }

    fn located<T>(&self, value: T, range: Option<TextRange>) -> Located<T> {
        Located::new(value, range.map(|r| Span::new(self.file, r)))
    }

    /// `value`, located at the value at `at` and under its key.
    fn located_at<T>(&self, value: T, at: At<'_>) -> Located<T> {
        let span = |r: TextRange| Span::new(self.file, r);
        self.located(value, at.value_range()).under(
            at.key.map(span),
            at.range().map(span),
            at.item.is_some(),
        )
    }

    fn error(&mut self, code: Code, range: Option<TextRange>, message: impl Into<String>) {
        let d = Diagnostic::new(code, self.span(range), message);
        self.diagnostics.push(d);
    }

    fn error_hint(
        &mut self,
        code: Code,
        range: Option<TextRange>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) {
        let d = Diagnostic::new(code, self.span(range), message).with_hint(hint);
        self.diagnostics.push(d);
    }

    /// A diagnostic about the value at `at`: from its key through the value,
    /// with the item marked when it is one item of an array.
    fn value_diagnostic(&self, code: Code, at: At<'_>, message: impl Into<String>) -> Diagnostic {
        let d = Diagnostic::new(code, self.span(at.range()), message);
        match at.item.and_then(|item| item.span) {
            Some(item) => d.with_related(Span::new(self.file, item), "this item"),
            None => d,
        }
    }

    fn value_error(&mut self, code: Code, at: At<'_>, message: impl Into<String>) {
        let d = self.value_diagnostic(code, at, message);
        self.diagnostics.push(d);
    }

    fn value_error_hint(
        &mut self,
        code: Code,
        at: At<'_>,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) {
        let d = self.value_diagnostic(code, at, message).with_hint(hint);
        self.diagnostics.push(d);
    }

    /// Finds the known keys of a table and reports every other key.
    fn fields<'n, const N: usize>(
        &mut self,
        table: &str,
        entries: &'n [Entry],
        known: &[&str; N],
    ) -> [Option<&'n Entry>; N] {
        let mut found = [None; N];
        for entry in entries {
            match known.iter().position(|k| *k == entry.key) {
                Some(i) => found[i] = Some(entry),
                None => self.unknown_key(table, entry, known),
            }
        }
        found
    }

    fn unknown_key(&mut self, table: &str, entry: &Entry, known: &[&str]) {
        let path = path_of(table, &entry.key);
        let message = format!("unknown key `{path}` in ryo.toml");
        let hint = match closest(&entry.key, known) {
            Some(near) => format!("did you mean `{}`?", path_of(table, near)),
            None if table.is_empty() => format!("the sections of ryo.toml are {}", ticked(known)),
            None => format!("the keys of `[{table}]` are {}", ticked(known)),
        };
        self.error_hint(codes::CFG0002, entry.key_span, message, hint);
    }

    /// A section: a table, or nothing. Anything else is reported.
    fn section<'n>(&mut self, entry: Option<&'n Entry>) -> Option<Section<'n>> {
        let Some(entry) = entry else {
            return Some(Section::ABSENT);
        };
        match &entry.value.kind {
            Kind::Table(entries) => Some(Section {
                entries,
                at: entry.key_span.or(entry.value.span),
            }),
            other => {
                let message = format!(
                    "`{}` must be a table of settings, written `[{}]`, not {}",
                    entry.key,
                    entry.key,
                    other.describe()
                );
                self.error(codes::CFG0008, entry.key_span, message);
                None
            }
        }
    }

    fn root(&mut self, root: &[Entry]) -> Option<Config> {
        let [
            package,
            app,
            server,
            database,
            assets,
            jobs,
            events,
            storage,
            mail,
            dependencies,
        ] = self.fields("", root, &SECTIONS);

        let package_section = self.section(package);
        let package = package_section.as_ref().map(|s| self.package(s));
        let kind = package.as_ref().and_then(|p| p.kind.clone());

        let app = self.app_section(app, kind);
        let server = self.section(server).and_then(|s| self.server(&s));
        let database = self.section(database).and_then(|s| self.database(&s));
        let assets = self.section(assets).and_then(|s| self.assets(&s));
        let jobs = self.section(jobs).and_then(|s| self.jobs(&s));
        let events = self.section(events).and_then(|s| self.events(&s));
        let storage = self.section(storage).and_then(|s| self.storage(&s));
        let mail = self.section(mail).and_then(|s| self.mail(&s));
        let dependencies = self
            .section(dependencies)
            .and_then(|s| self.dependencies(&s));

        let package = package?;
        Some(Config {
            file: self.file,
            package: Package {
                name: package.name?,
                kind: package.kind?,
                edition: package.edition?,
            },
            app: app?,
            server: server?,
            database: database?,
            assets: assets?,
            jobs: jobs?,
            events: events?,
            storage: storage?,
            mail: mail?,
            dependencies: dependencies?,
        })
    }

    // ── values ───────────────────────────────────────────────────────────

    /// A string value, written in the file or, as `env` allows, `env:NAME`.
    fn setting<T>(
        &mut self,
        path: &str,
        at: At<'_>,
        code: Code,
        env: EnvUse,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Located<Setting<T>>> {
        let node = at.node();
        let Kind::String(text) = &node.kind else {
            let message = format!("`{path}` must be a string, not {}", node.kind.describe());
            self.value_error(code, at, message);
            return None;
        };
        if let Some(name) = text.strip_prefix("env:") {
            return match env {
                EnvUse::Read => self
                    .env_name(path, name, at)
                    .map(|n| self.located_at(Setting::Env(n), at)),
                EnvUse::Refused(why) => {
                    self.env_refused(path, at, why);
                    None
                }
                EnvUse::NotString => {
                    let message = format!(
                        "`env:` does not apply to `{path}`: the type of its key in §25.2 is not \
                         a string"
                    );
                    self.value_error_hint(code, at, message, ENV_ONLY_STRINGS);
                    None
                }
            };
        }
        match parse(text) {
            Ok(v) => Some(self.located_at(Setting::Given(v), at)),
            Err(reason) => {
                self.value_error(code, at, format!("invalid `{path}`: {reason}"));
                None
            }
        }
    }

    /// A string value that is never read from the environment: `env` is
    /// [`EnvUse::Refused`] or [`EnvUse::NotString`].
    fn plain<T>(
        &mut self,
        path: &str,
        at: At<'_>,
        code: Code,
        env: EnvUse,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Located<T>> {
        debug_assert!(!matches!(env, EnvUse::Read), "a plain value is never env:");
        let located = self.setting(path, at, code, env, parse)?;
        match located.value {
            Setting::Given(v) => Some(self.located_at(v, at)),
            // `setting` gives `Env` only for `EnvUse::Read`.
            Setting::Env(_) => None,
        }
    }

    /// A string that `ryo check` needs, which cannot come from the
    /// environment.
    fn fixed<T>(
        &mut self,
        path: &str,
        at: At<'_>,
        code: Code,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Located<T>> {
        let env = EnvUse::Refused("`ryo check` reads it before any startup");
        self.plain(path, at, code, env, parse)
    }

    fn env_refused(&mut self, path: &str, at: At<'_>, why: &str) {
        let message = format!("`{path}` cannot be read from the environment: {why}");
        self.value_error_hint(
            codes::CFG0005,
            at,
            message,
            "write the value itself; `env:` values are read at startup, and only for keys whose \
             type in §25.2 is a string and which only the running application uses",
        );
    }

    fn env_name(&mut self, path: &str, name: &str, at: At<'_>) -> Option<EnvName> {
        let parsed = EnvName::new(name);
        if parsed.is_none() {
            let message = format!(
                "the value of `{path}` begins with `env:` but `{name}` is not an environment \
                 variable name"
            );
            self.value_error_hint(
                codes::CFG0004,
                at,
                message,
                "a name is upper-case ASCII letters, digits and `_`, not beginning with a digit, \
                 as `env:DATABASE_URL`",
            );
        }
        parsed
    }

    /// A value of the wrong TOML type for its key. A string `"env:…"` in a
    /// key that is not a string is the same fault as any other string there,
    /// reported under the key's own code; the hint says why `env:` does not
    /// apply.
    fn wrong_type(&mut self, code: Code, at: At<'_>, message: String) {
        if matches!(&at.node().kind, Kind::String(s) if s.starts_with("env:")) {
            self.value_error_hint(code, at, message, ENV_ONLY_STRINGS);
        } else {
            self.value_error(code, at, message);
        }
    }

    /// A duration written as a literal inside a string (§25.2(2)). The key's
    /// type is a duration, not a string, so `env:` does not apply (the
    /// module documentation of `config` gives the reading): `"env:NAME"` is
    /// text that is not a duration literal, the fault of any such text.
    fn duration(&mut self, path: &str, at: At<'_>) -> Option<Located<Duration>> {
        let Kind::String(text) = &at.node().kind else {
            let message = format!(
                "`{path}` is a duration, written as a literal inside a string such as \"30s\", \
                 not {}",
                at.node().kind.describe()
            );
            self.value_error(codes::CFG0003, at, message);
            return None;
        };
        if text.starts_with("env:") {
            let message = format!(
                "`{path}` is a duration, not a string setting, so `env:` does not read it from \
                 the environment, and the text is not a duration literal of §2.6"
            );
            self.value_error_hint(codes::CFG0003, at, message, ENV_ONLY_STRINGS);
            return None;
        }
        match parse_duration(text) {
            Ok(micros) => {
                let d = Duration::from_micros(micros.unsigned_abs());
                Some(self.located_at(d, at))
            }
            Err(e) => {
                let message = format!("`{path}` is not a duration literal of §2.6: {e}");
                self.value_error_hint(
                    codes::CFG0003,
                    at,
                    message,
                    "a duration is digits followed by one of `ms`, `s`, `m`, `h`, `d`, as \"30s\"",
                );
                None
            }
        }
    }

    fn boolean(&mut self, path: &str, at: At<'_>, code: Code) -> Option<Located<bool>> {
        if let Kind::Boolean(b) = at.node().kind {
            return Some(self.located_at(b, at));
        }
        let message = format!(
            "`{path}` must be a boolean, `true` or `false`, not {}",
            at.node().kind.describe()
        );
        self.wrong_type(code, at, message);
        None
    }

    /// A count of at least 1 that fits in `u32`.
    fn count(&mut self, path: &str, at: At<'_>, code: Code) -> Option<Located<u32>> {
        let Kind::Integer(n) = at.node().kind else {
            let message = format!(
                "`{path}` must be an integer, not {}",
                at.node().kind.describe()
            );
            self.wrong_type(code, at, message);
            return None;
        };
        match u32::try_from(n) {
            Ok(v) if v >= 1 => Some(self.located_at(v, at)),
            Ok(_) => {
                self.value_error(code, at, format!("`{path}` must be at least 1"));
                None
            }
            Err(_) if n < 1 => {
                self.value_error(code, at, format!("`{path}` must be at least 1"));
                None
            }
            Err(_) => {
                let message = format!("`{path}` must be at most {}", u32::MAX);
                self.value_error(code, at, message);
                None
            }
        }
    }

    /// A string or a non-empty array of strings, each a setting.
    fn one_or_many<T>(
        &mut self,
        path: &str,
        at: At<'_>,
        code: Code,
        what: &str,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Vec<Located<Setting<T>>>> {
        match &at.value.kind {
            Kind::String(_) => self
                .setting(path, at, code, EnvUse::Read, &parse)
                .map(|s| vec![s]),
            Kind::Array(items) if items.is_empty() => {
                let message = format!("`{path}` must name at least one {what}");
                self.value_error(code, at, message);
                None
            }
            Kind::Array(items) => self.each_item(at, items, |r, item| {
                r.setting(path, item, code, EnvUse::Read, &parse)
            }),
            other => {
                let message = format!(
                    "`{path}` must be a string or an array of strings, not {}",
                    other.describe()
                );
                self.value_error(code, at, message);
                None
            }
        }
    }

    /// The items of the array at `at`, each read by `each`. All are
    /// checked, so that every bad item is reported.
    fn each_item<'n, X>(
        &mut self,
        at: At<'n>,
        items: &'n [Node],
        mut each: impl FnMut(&mut Self, At<'n>) -> Option<X>,
    ) -> Option<Vec<X>> {
        let mut out = Vec::with_capacity(items.len());
        let mut ok = true;
        for item in items {
            match each(self, at.item(item)) {
                Some(x) => out.push(x),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    /// Reports the second and later of equal values of the array at `at`,
    /// comparing what `given` gives (a value read from the environment
    /// gives nothing: it is compared at startup).
    fn no_duplicates<I, V: PartialEq + ?Sized>(
        &mut self,
        path: &str,
        at: At<'_>,
        items: &[Located<I>],
        given: impl Fn(&I) -> Option<&V>,
        code: Code,
    ) -> bool {
        let mut ok = true;
        for (i, item) in items.iter().enumerate() {
            let Some(v) = given(&item.value) else {
                continue;
            };
            let first = items[..i]
                .iter()
                .find(|earlier| given(&earlier.value) == Some(v));
            if let Some(first) = first {
                let mut d =
                    self.value_diagnostic(code, at, format!("`{path}` lists the same value twice"));
                if let Some(again) = item.span {
                    d = d.with_related(again, "listed again here");
                }
                if let Some(first) = first.span {
                    d = d.with_related(first, "first listed here");
                }
                self.diagnostics.push(d);
                ok = false;
            }
        }
        ok
    }

    // ── sections ─────────────────────────────────────────────────────────

    /// `[package]`: each key's value, or `None` when it is missing or bad
    /// (for the kind, so that the checks that depend on it are skipped).
    fn package(&mut self, section: &Section<'_>) -> PackageKeys {
        let [name, kind, edition] =
            self.fields("package", section.entries, &["name", "kind", "edition"]);

        let name = match name {
            Some(e) => self.fixed("package.name", At::entry(e), codes::CFG0101, |t| {
                forms::lower_name(t).map(|()| t.to_owned())
            }),
            None => {
                self.error_hint(
                    codes::CFG0201,
                    section.at,
                    "`package.name` is missing: every package states its name",
                    "add `name = \"my_app\"` under `[package]`; a name is a `LOWER` (§2.4)",
                );
                None
            }
        };

        let kind = match kind {
            Some(e) => self.fixed("package.kind", At::entry(e), codes::CFG0102, |t| match t {
                "app" => Ok(PackageKind::App),
                "lib" => Ok(PackageKind::Lib),
                _ => Err("a package is an application, \"app\", or a library, \"lib\"".to_owned()),
            }),
            None => Some(Located::default_value(PackageKind::App)),
        };

        let edition = match edition {
            Some(e) => self.edition(At::entry(e)),
            None => {
                self.error_hint(
                    codes::CFG0203,
                    section.at,
                    "`package.edition` is missing: every package states its edition (§25.6(1))",
                    "add `edition = \"1\"` under `[package]`",
                );
                None
            }
        };
        self.outline.name.clone_from(&name);
        self.outline.kind.clone_from(&kind);
        self.outline.edition.clone_from(&edition);
        PackageKeys {
            name,
            kind,
            edition,
        }
    }

    /// The edition check (§25.2, §25.6(1)).
    fn edition(&mut self, at: At<'_>) -> Option<Located<Edition>> {
        let Kind::String(text) = &at.node().kind else {
            let message = format!(
                "`package.edition` is a string, as \"1\", not {}",
                at.node().kind.describe()
            );
            self.value_error(codes::CFG0103, at, message);
            return None;
        };
        if text.starts_with("env:") {
            self.env_refused(
                "package.edition",
                at,
                "the edition decides how the source is read",
            );
            return None;
        }
        match Edition::parse(text) {
            Some(edition) => Some(self.located_at(edition, at)),
            None => {
                let known: Vec<String> = Edition::KNOWN
                    .iter()
                    .map(|e| format!("\"{}\"", e.as_str()))
                    .collect();
                let message = format!(
                    "`package.edition` names an edition this implementation does not know; it \
                     knows {}",
                    known.join(", ")
                );
                self.value_error_hint(
                    codes::CFG0103,
                    at,
                    message,
                    "a package written for a later edition needs a later implementation (§25.6)",
                );
                None
            }
        }
    }

    /// `[app]`, given the package's kind when it is known.
    fn app_section(
        &mut self,
        entry: Option<&Entry>,
        kind: Option<Located<PackageKind>>,
    ) -> Option<Option<App>> {
        let kind_value = kind.as_ref().map(|k| k.value);
        if kind_value == Some(PackageKind::Lib) {
            if let Some(entry) = entry {
                let mut d = Diagnostic::new(
                    codes::CFG0301,
                    self.span(entry.key_span),
                    "a library has no `[app]` settings: they configure an application",
                );
                if let Some(at) = kind.and_then(|k| k.span) {
                    d = d.with_related(at, "the package is a library here");
                }
                self.diagnostics.push(d);
                return None;
            }
            return Some(None);
        }
        let section = self.section(entry)?;
        let app = self.app(&section, kind_value.is_some());
        // With the kind unknown, `[app]` is read for its own errors only.
        kind_value?;
        app.map(Some)
    }

    fn app(&mut self, section: &Section<'_>, require: bool) -> Option<App> {
        let [origin, secret, debug_errors] = self.fields(
            "app",
            section.entries,
            &["origin", "secret", "debug_errors"],
        );

        let origins = match origin {
            Some(e) => self
                .one_or_many(
                    "app.origin",
                    At::entry(e),
                    codes::CFG0104,
                    "origin",
                    forms::origin,
                )
                .filter(|items| {
                    self.no_duplicates(
                        "app.origin",
                        At::entry(e),
                        items,
                        Setting::given,
                        codes::CFG0104,
                    )
                }),
            None => {
                if require {
                    self.error_hint(
                        codes::CFG0204,
                        section.at,
                        "`app.origin` is missing: an application names the origins its pages \
                         are served from (§12.11)",
                        "add `origin = \"https://example.com\"` under `[app]`",
                    );
                }
                None
            }
        };

        let secrets = match secret {
            Some(e) => self.one_or_many(
                "app.secret",
                At::entry(e),
                codes::CFG0105,
                "secret",
                forms::secret,
            ),
            None => {
                if require {
                    self.error_hint(
                        codes::CFG0205,
                        section.at,
                        "`app.secret` is missing: an application needs the key it signs its \
                         tokens and cookies with (§25.4)",
                        "add `secret = \"env:APP_SECRET\"` under `[app]` and set APP_SECRET to \
                         a random value of 32 bytes or more (§25.4(1))",
                    );
                }
                None
            }
        };

        let debug_errors = match debug_errors {
            Some(e) => self.boolean("app.debug_errors", At::entry(e), codes::CFG0106),
            None => Some(Located::default_value(false)),
        };

        Some(App {
            origins: origins?,
            secrets: secrets?,
            debug_errors: debug_errors?,
        })
    }

    fn server(&mut self, section: &Section<'_>) -> Option<Server> {
        let [listen, trusted_proxies, shutdown_grace, headers] = self.fields(
            "server",
            section.entries,
            &["listen", "trusted_proxies", "shutdown_grace", "headers"],
        );

        let listen = match listen {
            Some(e) => self.setting(
                "server.listen",
                At::entry(e),
                codes::CFG0107,
                EnvUse::Read,
                forms::listen,
            ),
            None => Some(Located::default_value(Setting::Given(
                std::net::SocketAddr::from(([0, 0, 0, 0], 8080)),
            ))),
        };

        let trusted_proxies = match trusted_proxies {
            Some(e) => self.trusted_proxies(At::entry(e)),
            None => Some(Vec::new()),
        };

        let shutdown_grace = match shutdown_grace {
            Some(e) => self.duration("server.shutdown_grace", At::entry(e)),
            None => Some(Located::default_value(Duration::from_secs(30))),
        };

        let headers = match headers {
            Some(e) => self.headers(At::entry(e)),
            None => Some(Vec::new()),
        };

        Some(Server {
            listen: listen?,
            trusted_proxies: trusted_proxies?,
            shutdown_grace: shutdown_grace?,
            headers: headers?,
        })
    }

    /// `server.trusted_proxies`, a list (not a string), so `env:` does not
    /// apply to its items.
    fn trusted_proxies(&mut self, at: At<'_>) -> Option<Vec<Located<IpRange>>> {
        const PATH: &str = "server.trusted_proxies";
        let Kind::Array(items) = &at.value.kind else {
            let message = format!(
                "`{PATH}` must be an array of address ranges, as [\"10.0.0.0/8\"], not {}",
                at.value.kind.describe()
            );
            self.value_error(codes::CFG0108, at, message);
            return None;
        };
        self.each_item(at, items, |r, item| {
            r.plain(
                PATH,
                item,
                codes::CFG0108,
                EnvUse::NotString,
                forms::ip_range,
            )
        })
        .filter(|items| self.no_duplicates(PATH, at, items, |r| Some(r), codes::CFG0108))
    }

    /// `server.headers`, a table (not a string), so `env:` does not apply to
    /// its values. Its names are those of §13.4's table only (SFI-32).
    fn headers(&mut self, at: At<'_>) -> Option<Vec<Header>> {
        let Kind::Table(entries) = &at.value.kind else {
            let message = format!(
                "`server.headers` must be a table of header names and values, not {}",
                at.value.kind.describe()
            );
            self.value_error(codes::CFG0110, at, message);
            return None;
        };
        let mut headers: Vec<Header> = Vec::with_capacity(entries.len());
        let mut ok = true;
        for entry in entries {
            let path = path_of("server.headers", &entry.key);
            let name = match forms::header_name(&entry.key) {
                Ok(name) => Some(name),
                Err(refusal) => {
                    let message = format!("invalid `server.headers`: {}", refusal.reason);
                    self.error_hint(codes::CFG0110, entry.key_span, message, refusal.hint);
                    None
                }
            };
            let value = self.plain(
                &path,
                At::entry(entry),
                codes::CFG0110,
                EnvUse::NotString,
                forms::header_value,
            );
            let (Some(name), Some(value)) = (name, value) else {
                ok = false;
                continue;
            };
            if let Some(first) = headers.iter().find(|h| h.name.value == name) {
                let mut d = Diagnostic::new(
                    codes::CFG0110,
                    self.span(entry.key_span),
                    format!(
                        "`server.headers` sets `{name}` twice (header names are compared without \
                         regard to case)"
                    ),
                );
                if let Some(at) = first.name.span {
                    d = d.with_related(at, "first set here");
                }
                self.diagnostics.push(d);
                ok = false;
                continue;
            }
            headers.push(Header {
                name: self.located(name, entry.key_span),
                value,
            });
        }
        headers.sort_by(|a, b| a.name.value.cmp(&b.name.value));
        ok.then_some(headers)
    }

    fn database(&mut self, section: &Section<'_>) -> Option<Database> {
        let [engine, url, pool] =
            self.fields("database", section.entries, &["engine", "url", "pool"]);

        let engine = match engine {
            Some(e) => self.fixed(
                "database.engine",
                At::entry(e),
                codes::CFG0111,
                forms::engine,
            ),
            None => Some(Located::default_value(Engine::Postgres)),
        };

        let url_written = if url.is_some() {
            Written::Yes
        } else {
            Written::No
        };
        let url = match url {
            Some(e) => self
                .setting(
                    "database.url",
                    At::entry(e),
                    codes::CFG0112,
                    EnvUse::Read,
                    forms::database_url,
                )
                .map(Some),
            None => Some(None),
        };

        let pool = match pool {
            Some(e) => self.count("database.pool", At::entry(e), codes::CFG0113),
            None => Some(Located::default_value(10)),
        };

        let section_at = section.at.map(|r| Span::new(self.file, r));
        self.outline.engine.clone_from(&engine);
        self.outline.database_url = url_written;
        self.outline.database_at = section_at;
        Some(Database {
            engine: engine?,
            url: url?,
            pool: pool?,
            section: section_at,
        })
    }

    fn assets(&mut self, section: &Section<'_>) -> Option<Assets> {
        let [dir] = self.fields("assets", section.entries, &["dir"]);
        let dir = match dir {
            Some(e) => self.fixed(
                "assets.dir",
                At::entry(e),
                codes::CFG0114,
                forms::package_dir,
            ),
            None => Some(Located::default_value("assets".to_owned())),
        };
        self.outline.assets_dir.clone_from(&dir);
        Some(Assets { dir: dir? })
    }

    fn jobs(&mut self, section: &Section<'_>) -> Option<Jobs> {
        let jobs = self.jobs_queues(section);
        self.outline.jobs.clone_from(&jobs);
        jobs
    }

    fn jobs_queues(&mut self, section: &Section<'_>) -> Option<Jobs> {
        let [queues] = self.fields("jobs", section.entries, &["queues"]);
        let Some(entry) = queues else {
            return Some(Jobs {
                queues: vec![Queue {
                    name: Located::default_value("default".to_owned()),
                    concurrency: Located::default_value(10),
                }],
                queues_at: None,
            });
        };
        let Kind::Table(entries) = &entry.value.kind else {
            let message = format!(
                "`jobs.queues` must be a table of queue names and counts, as {{ default = 10 }}, \
                 not {}",
                entry.value.kind.describe()
            );
            self.value_error(codes::CFG0115, At::entry(entry), message);
            return None;
        };
        let mut queues = Vec::with_capacity(entries.len());
        let mut ok = true;
        for q in entries {
            let path = path_of("jobs.queues", &q.key);
            let name_ok = match forms::queue_name(&q.key) {
                Ok(()) => true,
                Err(reason) => {
                    let message = format!("invalid `jobs.queues`: {reason}");
                    self.error(codes::CFG0115, q.key_span, message);
                    false
                }
            };
            match (name_ok, self.count(&path, At::entry(q), codes::CFG0115)) {
                (true, Some(concurrency)) => queues.push(Queue {
                    name: self.located(q.key.clone(), q.key_span),
                    concurrency,
                }),
                _ => ok = false,
            }
        }
        queues.sort_by(|a, b| a.name.value.cmp(&b.name.value));
        ok.then(|| Jobs {
            queues,
            queues_at: entry.key_span.map(|r| Span::new(self.file, r)),
        })
    }

    fn events(&mut self, section: &Section<'_>) -> Option<Events> {
        let [retention] = self.fields("events", section.entries, &["retention"]);
        let retention = match retention {
            Some(e) => self.duration("events.retention", At::entry(e)),
            None => Some(Located::default_value(Duration::from_secs(7 * 86_400))),
        };
        Some(Events {
            retention: retention?,
        })
    }

    fn storage(&mut self, section: &Section<'_>) -> Option<Storage> {
        let [dir] = self.fields("storage", section.entries, &["dir"]);
        let dir = match dir {
            Some(e) => self.setting(
                "storage.dir",
                At::entry(e),
                codes::CFG0117,
                EnvUse::Read,
                forms::storage_dir,
            ),
            None => Some(Located::default_value(Setting::Given("storage".to_owned()))),
        };
        Some(Storage { dir: dir? })
    }

    fn mail(&mut self, section: &Section<'_>) -> Option<Mail> {
        let [url, from] = self.fields("mail", section.entries, &["url", "from"]);
        let url_written = if url.is_some() {
            Written::Yes
        } else {
            Written::No
        };
        let url = match url {
            Some(e) => self
                .setting(
                    "mail.url",
                    At::entry(e),
                    codes::CFG0118,
                    EnvUse::Read,
                    forms::mail_url,
                )
                .map(Some),
            None => Some(None),
        };
        let from = match from {
            Some(e) => self
                .setting(
                    "mail.from",
                    At::entry(e),
                    codes::CFG0119,
                    EnvUse::Read,
                    forms::mailbox,
                )
                .map(Some),
            None => Some(None),
        };
        let section_at = section.at.map(|r| Span::new(self.file, r));
        self.outline.mail_url = url_written;
        self.outline.mail_at = section_at;
        Some(Mail {
            url: url?,
            from: from?,
            section: section_at,
        })
    }

    fn dependencies(&mut self, section: &Section<'_>) -> Option<Vec<Dependency>> {
        let mut out = Vec::with_capacity(section.entries.len());
        let mut ok = true;
        for entry in section.entries {
            match self.dependency(entry) {
                Some(d) => out.push(d),
                None => ok = false,
            }
        }
        out.sort_by(|a: &Dependency, b| a.name.value.cmp(&b.name.value));
        self.outline.dependencies.clone_from(&out);
        self.outline.dependencies_complete = ok;
        ok.then_some(out)
    }

    fn dependency(&mut self, entry: &Entry) -> Option<Dependency> {
        let path = path_of("dependencies", &entry.key);
        let name_ok = match forms::lower_name(&entry.key) {
            Ok(()) => true,
            Err(reason) => {
                let message = format!(
                    "`{path}`: a dependency's name is how the source reaches it, as \
                     `name.declaration` (§25.5(3)); {reason}"
                );
                self.error(codes::CFG0122, entry.key_span, message);
                false
            }
        };
        let Kind::Table(fields) = &entry.value.kind else {
            let message = format!(
                "`{path}` must be a table, as {{ git = \"…\", tag = \"…\" }} or {{ path = \"…\" }}, \
                 not {}",
                entry.value.kind.describe()
            );
            self.value_error(codes::CFG0120, At::entry(entry), message);
            return None;
        };
        const KEYS: [&str; 4] = ["git", "tag", "rev", "path"];
        let [git, tag, rev, local] = self.fields(&path, fields, &KEYS);
        // An entry with a key outside §25.5(1) is unreadable, as one with a
        // bad source is: what the key was meant to say is unknown, so the
        // entry is kept out of the outline (and of the lock check that
        // consumes it). The unknown key is reported by `fields`.
        let unknown_key = fields.iter().any(|f| !KEYS.contains(&f.key.as_str()));
        let mut field = |key: &str, e: Option<&Entry>| -> Option<Option<Located<String>>> {
            match e {
                None => Some(None),
                Some(e) => self
                    .fixed(
                        &path_of(&path, key),
                        At::entry(e),
                        codes::CFG0121,
                        forms::dependency_field,
                    )
                    .map(Some),
            }
        };
        let (git, tag, rev, local) = (
            field("git", git),
            field("tag", tag),
            field("rev", rev),
            field("path", local),
        );
        let (Some(git), Some(tag), Some(rev), Some(local)) = (git, tag, rev, local) else {
            return None;
        };
        let source = match (git, tag, rev, local) {
            (Some(url), Some(tag), None, None) => Some(DependencySource::Git {
                url,
                pin: GitPin::Tag(tag),
            }),
            (Some(url), None, Some(rev), None) => Some(DependencySource::Git {
                url,
                pin: GitPin::Rev(rev),
            }),
            (None, None, None, Some(dir)) => Some(DependencySource::Path(dir)),
            (git, tag, rev, local) => {
                let problem = match (git.is_some(), tag.is_some(), rev.is_some(), local.is_some()) {
                    (true, _, _, true) => "names both a `git` address and a `path`",
                    (true, true, true, _) => "names both a `tag` and a `rev`",
                    (true, false, false, _) => "names a `git` address without a `tag` or a `rev`",
                    (false, _, _, true) => "names a `tag` or a `rev` with a local `path`",
                    _ => "names neither a `git` address nor a local `path`",
                };
                self.value_error_hint(
                    codes::CFG0121,
                    At::entry(entry),
                    format!("`{path}` {problem}"),
                    "a dependency is { git = \"…\", tag = \"…\" }, { git = \"…\", rev = \"…\" } or \
                     { path = \"…\" } (§25.5(1))",
                );
                None
            }
        };
        if !name_ok || unknown_key {
            return None;
        }
        Some(Dependency {
            name: self.located(entry.key.clone(), entry.key_span),
            source: source?,
        })
    }
}

/// `table.key`, each part written as TOML writes a key.
fn path_of(table: &str, key: &str) -> String {
    if table.is_empty() {
        toml_key(key)
    } else {
        format!("{table}.{}", toml_key(key))
    }
}

fn ticked(names: &[&str]) -> String {
    let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    names.join(", ")
}

/// The known key nearest to `key`, if one is close enough to be a typo: at
/// most two edits, and fewer than half the key's length.
fn closest<'k>(key: &str, known: &[&'k str]) -> Option<&'k str> {
    known
        .iter()
        .map(|k| (edit_distance(key, k), *k))
        .filter(|(d, _)| *d <= 2 && *d * 2 < key.chars().count().max(1))
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Levenshtein distance over characters; O(len(a) × len(b)), for short keys.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != *cb);
            let next = (row[j] + 1).min(row[j + 1] + 1).min(prev + cost);
            prev = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("listen", "listen"), 0);
        assert_eq!(edit_distance("listn", "listen"), 1);
        assert_eq!(edit_distance("shutdown_grace", "shutdowngrace"), 1);
        assert_eq!(edit_distance("abc", "xyz"), 3);
    }

    #[test]
    fn closest_suggests_only_near_keys() {
        let known = ["listen", "trusted_proxies", "shutdown_grace", "headers"];
        assert_eq!(closest("listn", &known), Some("listen"));
        assert_eq!(closest("header", &known), Some("headers"));
        assert_eq!(closest("port", &known), None);
        assert_eq!(closest("x", &known), None);
    }

    #[test]
    fn paths_quote_keys_that_need_it() {
        assert_eq!(path_of("", "server"), "server");
        assert_eq!(
            path_of("server.headers", "x-frame-options"),
            "server.headers.x-frame-options"
        );
        assert_eq!(
            path_of("jobs.queues", "two words"),
            "jobs.queues.\"two words\""
        );
    }
}
