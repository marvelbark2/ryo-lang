//! The typed contents of `ryo.toml`.

use super::literal::format_duration;
use ryo_base::{Diagnostic, FileId, Span};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// A value of `ryo.toml` with where it is written. Only this module makes
/// one, so it may gain fields without breaking its users.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Located<T> {
    /// The value.
    pub value: T,
    /// Where the value itself is written in `ryo.toml` (a string with its
    /// quotes; an item of a list, that item; a name that is a key, such as a
    /// queue's, that key); `None` for a default.
    pub span: Option<Span>,
    /// The key the value is written under (the last segment of a dotted
    /// key; for an item of a list, the list's key); `None` for a default and
    /// for a value that is itself a key. A diagnostic about the value starts
    /// here: see [`Located::report_span`].
    pub key: Option<Span>,
    /// The primary range of a diagnostic about the value, as the reader
    /// reports one: from the key through the whole value written under it.
    report: Option<Span>,
    /// Whether the value is one item of a list written under
    /// [`Located::key`], so that a diagnostic about it marks the item.
    pub(super) in_list: bool,
}

impl<T> Located<T> {
    pub(super) fn new(value: T, span: Option<Span>) -> Located<T> {
        Located {
            value,
            span,
            key: None,
            report: None,
            in_list: false,
        }
    }

    pub(super) fn default_value(value: T) -> Located<T> {
        Located::new(value, None)
    }

    /// This value, written under the key at `key`, reported over `report`,
    /// and one item of a list when `in_list`.
    pub(super) fn under(
        self,
        key: Option<Span>,
        report: Option<Span>,
        in_list: bool,
    ) -> Located<T> {
        Located {
            key,
            report,
            in_list,
            ..self
        }
    }

    /// The range a diagnostic about the value covers, as the reader's do:
    /// from its key through the value (`listen = "env:LISTEN"`); for an item
    /// of a list, from the list's key through the whole list, the item being
    /// marked by a related range at [`Located::span`]. For a value that is
    /// itself a key, its own range; `None` for a default.
    #[must_use]
    pub fn report_span(&self) -> Option<Span> {
        self.report.or(self.span)
    }
}

/// A setting that may be read from the environment at startup.
///
/// Under §25.2(1), a string `"env:NAME"` takes its value from the
/// environment variable `NAME` when the application starts. `ryo check`
/// knows only the name; [`super::Config::resolve`]
/// reads the variable and validates its text as it would have validated the
/// same text written in the file.
///
/// Only the keys of §25.2 whose type is a string and which are used only
/// when the application runs hold a `Setting`: `app.origin` and
/// `app.secret` (each item of their list form), `server.listen`,
/// `database.url`, `storage.dir`, `mail.url` and `mail.from`. The module
/// documentation of `config` says why the others do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting<T> {
    /// Written in the file, and valid.
    Given(T),
    /// Written `"env:NAME"`.
    Env(EnvName),
}

impl<T> Setting<T> {
    /// The value, if it is written in the file.
    #[must_use]
    pub fn given(&self) -> Option<&T> {
        match self {
            Setting::Given(v) => Some(v),
            Setting::Env(_) => None,
        }
    }

    /// The variable's name, if the value is read from the environment.
    #[must_use]
    pub fn env(&self) -> Option<&EnvName> {
        match self {
            Setting::Given(_) => None,
            Setting::Env(name) => Some(name),
        }
    }
}

/// The name of an environment variable in an `env:` value: upper-case ASCII
/// letters, digits and `_`, not beginning with a digit (the portable names
/// of POSIX; see the module documentation for why no other names).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnvName(String);

impl EnvName {
    /// `name` as an environment variable name, if it is one.
    #[must_use]
    pub fn new(name: &str) -> Option<EnvName> {
        let mut bytes = name.bytes();
        let first_ok = bytes
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_');
        let rest_ok = bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
        (first_ok && rest_ok).then(|| EnvName(name.to_owned()))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EnvName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Text that must not appear in logs or diagnostics: the application secret,
/// and the database and mail addresses, which may hold passwords. Its
/// `Debug` writes no part of it.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretText(String);

impl SecretText {
    pub(super) fn new(text: &str) -> SecretText {
        SecretText(text.to_owned())
    }

    /// The text itself, for the code that uses it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretText(..)")
    }
}

/// The two kinds of package (§25.2, `package.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageKind {
    /// `"app"`: an application.
    App,
    /// `"lib"`: a library, which other packages use as a dependency.
    Lib,
}

impl PackageKind {
    /// The kind as `ryo.toml` writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            PackageKind::App => "app",
            PackageKind::Lib => "lib",
        }
    }
}

/// An edition of the language (§25.6). This implementation knows edition
/// `"1"`, the one the specification defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Edition {
    /// Edition `"1"`.
    One,
}

impl Edition {
    /// Every edition this implementation accepts, oldest first.
    pub const KNOWN: &'static [Edition] = &[Edition::One];

    /// The edition named `text`, if this implementation knows it.
    #[must_use]
    pub fn parse(text: &str) -> Option<Edition> {
        Edition::KNOWN.iter().copied().find(|e| e.as_str() == text)
    }

    /// The edition as `ryo.toml` writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Edition::One => "1",
        }
    }
}

/// A database engine (§17.9). PostgreSQL is the only engine of 1.0;
/// §17.9(3) leaves any other to a later release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Engine {
    /// `"postgres"`: the reference engine (§17.9(2)).
    Postgres,
}

impl Engine {
    /// The engine as `ryo.toml` writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Engine::Postgres => "postgres",
        }
    }
}

/// One of the application's origins, as browsers see it (§12.11): `http` or
/// `https`, a host and an optional port, in the serialised form a browser
/// sends in an `Origin` header (lower case, no default port, no path).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    text: String,
    https: bool,
}

impl Origin {
    pub(super) fn new(text: &str, https: bool) -> Origin {
        Origin {
            text: text.to_owned(),
            https,
        }
    }

    /// The origin as written, which is its serialised form.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Whether the scheme is `https` (§13.4, `strict-transport-security`).
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.https
    }
}

/// A range of addresses in `server.trusted_proxies`: an address and the
/// number of leading bits that are fixed. A bare address is a range of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IpRange {
    addr: IpAddr,
    prefix: u8,
}

impl IpRange {
    pub(super) fn new(addr: IpAddr, prefix: u8) -> IpRange {
        IpRange { addr, prefix }
    }

    /// The first address of the range (its host bits are zero).
    #[must_use]
    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    /// The number of fixed leading bits.
    #[must_use]
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    /// Whether `ip` lies in the range. An IPv4 address never lies in an IPv6
    /// range, nor the reverse.
    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

impl fmt::Display for IpRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let full = if self.addr.is_ipv4() { 32 } else { 128 };
        if self.prefix == full {
            write!(f, "{}", self.addr)
        } else {
            write!(f, "{}/{}", self.addr, self.prefix)
        }
    }
}

/// A mail sender, `address` or `Display Name <address>` (§25.2, `mail.from`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mailbox {
    /// The display name, if one is written.
    pub display_name: Option<String>,
    /// The address, `local@domain`.
    pub address: String,
}

impl fmt::Display for Mailbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.display_name {
            Some(name) => write!(f, "{name} <{}>", self.address),
            None => f.write_str(&self.address),
        }
    }
}

/// `[package]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Package {
    /// `package.name`: a `LOWER` name.
    pub name: Located<String>,
    /// `package.kind`, by default [`PackageKind::App`].
    pub kind: Located<PackageKind>,
    /// `package.edition`.
    pub edition: Located<Edition>,
}

/// `[app]`, which an application must have and a library must not.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct App {
    /// `app.origin`, as a list; the first is the canonical origin. Never
    /// empty.
    pub origins: Vec<Located<Setting<Origin>>>,
    /// `app.secret`, as a list (§25.4(2)): the first signs, every one
    /// verifies. Never empty.
    pub secrets: Vec<Located<Setting<SecretText>>>,
    /// `app.debug_errors`, by default `false`.
    pub debug_errors: Located<bool>,
}

/// One entry of `server.headers`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Header {
    /// The header's name, in lower case (names are compared without case):
    /// one of the headers of §13.4's table, the only names the reader
    /// accepts here (SFI-32).
    pub name: Located<String>,
    /// The value, written in the file (`env:` does not apply to it: the
    /// module documentation of `config` says why).
    pub value: Located<String>,
}

/// `[server]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Server {
    /// `server.listen`, by default `0.0.0.0:8080`.
    pub listen: Located<Setting<SocketAddr>>,
    /// `server.trusted_proxies`, by default empty.
    pub trusted_proxies: Vec<Located<IpRange>>,
    /// `server.shutdown_grace`, by default 30 seconds (§11.8(2)). A
    /// duration of `ryo.toml` is at most `i64::MAX` microseconds, so it
    /// converts without loss to the runtime's `duration` (§6.8(3)).
    pub shutdown_grace: Located<Duration>,
    /// `server.headers`, sorted by name; by default empty.
    pub headers: Vec<Header>,
}

/// `[database]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Database {
    /// `database.engine`, by default PostgreSQL.
    pub engine: Located<Engine>,
    /// `database.url`, if written. Whether the application needs it depends
    /// on the program: see [`Outline::check_database`].
    pub url: Option<Located<Setting<SecretText>>>,
    /// `database.pool`, connections for each instance, by default 10.
    pub pool: Located<u32>,
    /// The key `database` (in `[database]` or a dotted key), if written.
    pub section: Option<Span>,
}

/// `[assets]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Assets {
    /// `assets.dir`, a directory of the package, by default `assets`.
    pub dir: Located<String>,
}

/// One queue of `jobs.queues`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Queue {
    /// The queue's name.
    pub name: Located<String>,
    /// The number of this queue's runs that one instance executes
    /// concurrently; at least 1.
    pub concurrency: Located<u32>,
}

/// `[jobs]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Jobs {
    /// `jobs.queues`, sorted by name; by default the one queue `default`
    /// with 10 runs at a time. A table written in the file replaces the
    /// default rather than adding to it.
    pub queues: Vec<Queue>,
    /// The key `queues`, if written.
    pub queues_at: Option<Span>,
}

impl Jobs {
    /// The concurrency of the queue `name`, if the configuration lists it.
    #[must_use]
    pub fn concurrency(&self, name: &str) -> Option<u32> {
        self.queues
            .binary_search_by(|q| q.name.value.as_str().cmp(name))
            .ok()
            .map(|i| self.queues[i].concurrency.value)
    }
}

/// `[events]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Events {
    /// `events.retention`, by default 7 days (§22.4(4)); at most `i64::MAX`
    /// microseconds, as every duration of `ryo.toml`.
    pub retention: Located<Duration>,
}

/// `[storage]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Storage {
    /// `storage.dir`, by default `storage`.
    pub dir: Located<Setting<String>>,
}

/// `[mail]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Mail {
    /// `mail.url`, an SMTP address, if written. Whether the application
    /// needs it depends on the program: see [`Outline::check_mail`].
    pub url: Option<Located<Setting<SecretText>>>,
    /// `mail.from`, if written.
    pub from: Option<Located<Setting<Mailbox>>>,
    /// The key `mail` (in `[mail]` or a dotted key), if written.
    pub section: Option<Span>,
}

/// How a dependency at a `git` address is pinned (§25.5(1)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPin {
    /// `tag = "..."`.
    Tag(Located<String>),
    /// `rev = "..."`.
    Rev(Located<String>),
}

/// Where a dependency comes from (§25.5(1)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencySource {
    /// `git = "..."` with a `tag` or a `rev`.
    Git {
        /// The `git` address.
        url: Located<String>,
        /// The tag or revision.
        pin: GitPin,
    },
    /// `path = "..."`, a local directory.
    Path(Located<String>),
}

/// One entry of `[dependencies]`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Dependency {
    /// The name the source uses for the dependency (§25.5(3)).
    pub name: Located<String>,
    /// Where it comes from.
    pub source: DependencySource,
}

/// Whether `ryo.toml` writes a key, for the checks that need the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Written {
    /// The key is written. Its value may be bad, which is then reported on
    /// its own; the key is not also reported as missing.
    Yes,
    /// The key is not written.
    No,
    /// Not known: the key's section is not a table, which is reported on its
    /// own.
    Unknown,
}

/// What `ryo check` needs from `ryo.toml` before it checks the sources, read
/// even when other keys of the file are bad, so that one bad setting does
/// not stop the sources from being checked in the same run (§29.1(3)).
///
/// A field holds a key's value when the key is valid, its default when the
/// file does not write it, and `None` when the key, or its section, is bad.
/// It never holds a default in place of a bad value. Settings read only at
/// startup are not here: they are in [`Config`], which exists only for a
/// clean file.
///
/// The checks that depend on the program ([`Outline::check_database`],
/// [`Outline::check_mail`], [`Outline::check_job_queue`]) are methods of
/// this type, so that they run whether or not the rest of the file is clean.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outline {
    /// The file `ryo.toml` was read from.
    pub file: FileId,
    /// `package.name`; `None` when missing or bad.
    pub name: Option<Located<String>>,
    /// `package.kind`, by default [`PackageKind::App`]; `None` when bad or
    /// when `[package]` is not a table.
    pub kind: Option<Located<PackageKind>>,
    /// `package.edition`; `None` when missing or bad.
    pub edition: Option<Located<Edition>>,
    /// `database.engine`, by default PostgreSQL; `None` when bad.
    pub engine: Option<Located<Engine>>,
    /// `assets.dir`, by default `assets`; `None` when bad.
    pub assets_dir: Option<Located<String>>,
    /// The valid entries of `[dependencies]`, sorted by name.
    pub dependencies: Vec<Dependency>,
    /// Whether [`Outline::dependencies`] holds every entry the file writes:
    /// `false` when an entry cannot be read (a bad name, a bad source, or a
    /// key other than those of §25.5(1), which leaves what the entry means
    /// unknown), or the section is not a table. An entry that cannot be
    /// read is never in [`Outline::dependencies`], so nothing that consumes
    /// the outline (the lock check, the loading of a dependency's surface)
    /// sees it. When `false`, the checker should not report a name of the
    /// source as unknown merely because it is not among the dependencies.
    pub dependencies_complete: bool,
    /// `[jobs]`, with its default queues when the file does not write
    /// `jobs.queues`; `None` when it is bad.
    pub jobs: Option<Jobs>,
    /// Whether the file writes `database.url`.
    pub database_url: Written,
    /// The key `database` (in `[database]` or a dotted key), if written.
    pub database_at: Option<Span>,
    /// Whether the file writes `mail.url`.
    pub mail_url: Written,
    /// The key `mail` (in `[mail]` or a dotted key), if written.
    pub mail_at: Option<Span>,
}

impl Outline {
    /// An outline in which nothing is known yet.
    pub(super) fn unknown(file: FileId) -> Outline {
        Outline {
            file,
            name: None,
            kind: None,
            edition: None,
            engine: None,
            assets_dir: None,
            dependencies: Vec::new(),
            dependencies_complete: false,
            jobs: None,
            database_url: Written::Unknown,
            database_at: None,
            mail_url: Written::Unknown,
            mail_at: None,
        }
    }

    /// Whether the package is known to be an application.
    pub(super) fn is_app(&self) -> bool {
        self.kind
            .as_ref()
            .is_some_and(|k| k.value == PackageKind::App)
    }
}

/// Everything one reading of `ryo.toml` gives `ryo check`: every problem,
/// the facts the check needs (each present when valid), and the whole
/// configuration when the file is clean. See [`super::read_for_check`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    /// Every problem found, sorted with [`ryo_base::sort_diagnostics`].
    pub diagnostics: Vec<Diagnostic>,
    /// What the check of the sources needs, read whatever else is bad.
    pub outline: Outline,
    /// The whole configuration: `Some` exactly when `diagnostics` is empty.
    pub config: Option<Config>,
}

/// The whole of `ryo.toml`, checked: every key of §25.2 with its value or
/// default. Settings that may be read from the environment hold
/// [`Setting::Env`] until [`Config::resolve`] reads them at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub(super) file: FileId,
    pub(super) package: Package,
    pub(super) app: Option<App>,
    pub(super) server: Server,
    pub(super) database: Database,
    pub(super) assets: Assets,
    pub(super) jobs: Jobs,
    pub(super) events: Events,
    pub(super) storage: Storage,
    pub(super) mail: Mail,
    pub(super) dependencies: Vec<Dependency>,
}

impl Config {
    /// The file `ryo.toml` was read from.
    #[must_use]
    pub fn file(&self) -> FileId {
        self.file
    }

    /// `[package]`.
    #[must_use]
    pub fn package(&self) -> &Package {
        &self.package
    }

    /// `[app]`: `Some` exactly when the package is an application.
    #[must_use]
    pub fn app(&self) -> Option<&App> {
        self.app.as_ref()
    }

    /// `[server]`.
    #[must_use]
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// `[database]`.
    #[must_use]
    pub fn database(&self) -> &Database {
        &self.database
    }

    /// `[assets]`.
    #[must_use]
    pub fn assets(&self) -> &Assets {
        &self.assets
    }

    /// `[jobs]`.
    #[must_use]
    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// `[events]`.
    #[must_use]
    pub fn events(&self) -> &Events {
        &self.events
    }

    /// `[storage]`.
    #[must_use]
    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// `[mail]`.
    #[must_use]
    pub fn mail(&self) -> &Mail {
        &self.mail
    }

    /// `[dependencies]`, sorted by name.
    #[must_use]
    pub fn dependencies(&self) -> &[Dependency] {
        &self.dependencies
    }

    /// The check-time facts of this configuration: the same [`Outline`] that
    /// [`super::read_for_check`] gives for the clean file it was read from.
    #[must_use]
    pub fn outline(&self) -> Outline {
        let written = |present: bool| if present { Written::Yes } else { Written::No };
        Outline {
            file: self.file,
            name: Some(self.package.name.clone()),
            kind: Some(self.package.kind.clone()),
            edition: Some(self.package.edition.clone()),
            engine: Some(self.database.engine.clone()),
            assets_dir: Some(self.assets.dir.clone()),
            dependencies: self.dependencies.clone(),
            dependencies_complete: true,
            jobs: Some(self.jobs.clone()),
            database_url: written(self.database.url.is_some()),
            database_at: self.database.section,
            mail_url: written(self.mail.url.is_some()),
            mail_at: self.mail.section,
        }
    }

    /// Every setting with its effective value, as `(key, value)` pairs sorted
    /// by key, each value written as a TOML value. Defaults are included;
    /// keys with no value and no default (`database.url`, `mail.url`,
    /// `mail.from` when absent, `app.*` in a library) are left out. A secret
    /// written in the file is shown as `"(secret)"`, and a value read from the
    /// environment as `"env:NAME"`.
    ///
    /// This is the configuration as the program will see it, for tests, for
    /// conformance cases that expect values, and for a tool that shows it.
    #[must_use]
    pub fn settings(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut put = |key: &str, value: String| out.push((key.to_owned(), value));

        let p = &self.package;
        put("package.name", quote(&p.name.value));
        put("package.kind", quote(p.kind.value.as_str()));
        put("package.edition", quote(p.edition.value.as_str()));

        if let Some(app) = &self.app {
            put(
                "app.origin",
                list(
                    app.origins
                        .iter()
                        .map(|o| setting(&o.value, |v| quote(v.as_str()))),
                ),
            );
            put(
                "app.secret",
                list(
                    app.secrets
                        .iter()
                        .map(|s| setting(&s.value, |_| quote("(secret)"))),
                ),
            );
            put("app.debug_errors", app.debug_errors.value.to_string());
        }

        let s = &self.server;
        put(
            "server.listen",
            setting(&s.listen.value, |v| quote(&v.to_string())),
        );
        put(
            "server.trusted_proxies",
            list(
                s.trusted_proxies
                    .iter()
                    .map(|r| quote(&r.value.to_string())),
            ),
        );
        put("server.shutdown_grace", duration(&s.shutdown_grace.value));
        put(
            "server.headers",
            inline_table(
                s.headers
                    .iter()
                    .map(|h| (h.name.value.as_str(), quote(&h.value.value))),
            ),
        );

        let d = &self.database;
        put("database.engine", quote(d.engine.value.as_str()));
        if let Some(url) = &d.url {
            put("database.url", setting(&url.value, |_| quote("(secret)")));
        }
        put("database.pool", d.pool.value.to_string());

        put("assets.dir", quote(&self.assets.dir.value));
        put(
            "jobs.queues",
            inline_table(
                self.jobs
                    .queues
                    .iter()
                    .map(|q| (q.name.value.as_str(), q.concurrency.value.to_string())),
            ),
        );
        put("events.retention", duration(&self.events.retention.value));
        put(
            "storage.dir",
            setting(&self.storage.dir.value, |v| quote(v)),
        );

        if let Some(url) = &self.mail.url {
            put("mail.url", setting(&url.value, |_| quote("(secret)")));
        }
        if let Some(from) = &self.mail.from {
            put("mail.from", setting(&from.value, |v| quote(&v.to_string())));
        }

        for dep in &self.dependencies {
            let fields = match &dep.source {
                DependencySource::Git { url, pin } => {
                    let pin = match pin {
                        GitPin::Tag(t) => ("tag", quote(&t.value)),
                        GitPin::Rev(r) => ("rev", quote(&r.value)),
                    };
                    vec![("git", quote(&url.value)), pin]
                }
                DependencySource::Path(path) => vec![("path", quote(&path.value))],
            };
            put(
                &format!("dependencies.{}", dep.name.value),
                inline_table(fields.into_iter()),
            );
        }

        out.sort();
        out
    }
}

/// A setting written as a TOML value: `"env:NAME"` or the given value.
fn setting<T>(s: &Setting<T>, given: impl FnOnce(&T) -> String) -> String {
    match s {
        Setting::Given(v) => given(v),
        Setting::Env(name) => quote(&format!("env:{name}")),
    }
}

fn duration(d: &Duration) -> String {
    let micros = i64::try_from(d.as_micros()).unwrap_or(i64::MAX);
    quote(&format_duration(micros))
}

fn list(items: impl Iterator<Item = String>) -> String {
    let items: Vec<String> = items.collect();
    format!("[{}]", items.join(", "))
}

fn inline_table<'a>(entries: impl Iterator<Item = (&'a str, String)>) -> String {
    let entries: Vec<String> = entries
        .map(|(k, v)| format!("{} = {v}", toml_key(k)))
        .collect();
    if entries.is_empty() {
        "{}".to_owned()
    } else {
        format!("{{ {} }}", entries.join(", "))
    }
}

/// A key as TOML writes it: bare when it can be, quoted otherwise.
pub(super) fn toml_key(key: &str) -> String {
    let bare = !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if bare { key.to_owned() } else { quote(key) }
}

/// A TOML basic string.
pub(super) fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The configuration a starting application runs with: the settings it
/// uses when it runs, each [`Setting::Env`] read from the environment and
/// validated, the others as the file gives them. The settings that only
/// `ryo check` and the runtime's set-up use (the package, the engine, the
/// pool, the assets directory, the queues, `app.debug_errors`, the
/// dependencies) are read from the [`Config`] it was resolved from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resolved {
    /// `app.origin`, the canonical origin first; empty for a library.
    pub origins: Vec<Origin>,
    /// `app.secret`, the signing secret first; empty for a library.
    pub secrets: Vec<SecretText>,
    /// `server.listen`.
    pub listen: SocketAddr,
    /// `server.trusted_proxies`.
    pub trusted_proxies: Vec<IpRange>,
    /// `server.shutdown_grace`.
    pub shutdown_grace: Duration,
    /// `server.headers` as `(lower-case name, value)`, sorted by name.
    pub headers: Vec<(String, String)>,
    /// `database.url`, if set.
    pub database_url: Option<SecretText>,
    /// `events.retention`.
    pub events_retention: Duration,
    /// `storage.dir`.
    pub storage_dir: String,
    /// `mail.url`, if set.
    pub mail_url: Option<SecretText>,
    /// `mail.from`, if set.
    pub mail_from: Option<Mailbox>,
}
