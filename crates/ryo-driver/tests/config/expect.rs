//! Typed values of `ryo.toml`: as a case expects them (`expect/config.toml`)
//! and as the reader gives them ([`Config`], [`Resolved`]), both brought to
//! one form, [`Val`], so that they compare with `==`.
//!
//! The vocabulary of the expectations, by key of §25.2:
//!
//! | Key | Expected as |
//! |---|---|
//! | `package.name`, `package.kind`, `package.edition`, `database.engine`, `assets.dir` | a string |
//! | `storage.dir`, `database.url`, `mail.url` | a string, `{ env = "NAME" }` or `{ absent = true }` |
//! | `app.origin`, `app.secret` | a list of strings and `{ env = "NAME" }`, in order; or `{ absent = true }` |
//! | `app.debug_errors` | a boolean |
//! | `server.listen` | `"address:port"` or `{ env = "NAME" }` |
//! | `server.trusted_proxies` | a list of `"address"` or `"address/bits"`, in any order |
//! | `server.shutdown_grace`, `events.retention` | `{ ms = N }` (milliseconds, §2.6(4)) |
//! | `server.headers` | a table of name to string; names without case |
//! | `database.pool` | an integer |
//! | `jobs.queues` | a table of queue name to integer |
//! | `mail.from` | `"address"`, `{ name = "…", address = "…" }`, `{ env = "NAME" }` or `{ absent = true }` |
//! | `dependencies.<name>` | `{ git = "…", tag = "…" }`, `{ git = "…", rev = "…" }` or `{ path = "…" }` |
//! | `dependencies` | a table of every dependency, as above |
//!
//! At startup (`[startup.values]`) the same, without `env`. Only the keys
//! that the reader lets be `env:NAME` accept `{ env = "NAME" }` here.

use ryo_driver::config::{
    Config, DependencySource, Edition, Engine, GitPin, Mailbox, PackageKind, Resolved, Setting,
};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// A value of `ryo.toml` in a form both sides share.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Val {
    /// No value and no default.
    Absent,
    /// Text.
    Text(String),
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A duration in microseconds (§6.8(3)).
    Micros(u128),
    /// `"env:NAME"`, read at startup.
    Env(String),
    /// A list, in order.
    List(Vec<Val>),
    /// A table.
    Map(BTreeMap<String, Val>),
    /// An address and port.
    Socket(SocketAddr),
    /// An address range: its first address and fixed bits.
    Range(IpAddr, u8),
    /// A mailbox: display name and address.
    Mailbox(Option<String>, String),
}

/// The row of §25.2 (1 to 20) that `key` belongs to, if any.
pub fn row_of(key: &str) -> Option<u8> {
    const ROWS: [&str; 19] = [
        "package.name",
        "package.kind",
        "package.edition",
        "app.origin",
        "app.secret",
        "app.debug_errors",
        "server.listen",
        "server.trusted_proxies",
        "server.shutdown_grace",
        "server.headers",
        "database.engine",
        "database.url",
        "database.pool",
        "assets.dir",
        "jobs.queues",
        "events.retention",
        "storage.dir",
        "mail.url",
        "mail.from",
    ];
    if key.starts_with("dependencies.") {
        return Some(20);
    }
    ROWS.iter()
        .position(|k| *k == key)
        .map(|i| u8::try_from(i + 1).expect("19 rows"))
}

/// The value `v`, written in `expect/config.toml` for `key`. With
/// `startup`, `{ env = … }` is refused: values at startup are resolved.
pub fn expected(key: &str, v: &toml::Value, startup: bool) -> Result<Val, String> {
    let val = parse(key, v)?;
    if startup && contains_env(&val) {
        return Err(format!("{key}: a value at startup is resolved, not env"));
    }
    Ok(val)
}

fn contains_env(v: &Val) -> bool {
    match v {
        Val::Env(_) => true,
        Val::List(items) => items.iter().any(contains_env),
        Val::Map(map) => map.values().any(contains_env),
        _ => false,
    }
}

fn parse(key: &str, v: &toml::Value) -> Result<Val, String> {
    match key {
        "package.name" | "package.kind" | "package.edition" | "database.engine" | "assets.dir" => {
            text(v)
        }
        "storage.dir" | "database.url" | "mail.url" => absent_or(v, |v| env_or(v, text)),
        "app.origin" | "app.secret" => absent_or(v, |v| list(v, |e| env_or(e, text))),
        "app.debug_errors" => v
            .as_bool()
            .map(Val::Bool)
            .ok_or_else(|| format!("{key}: expected a boolean")),
        "server.listen" => env_or(v, socket),
        "server.trusted_proxies" => {
            let mut ranges = match list(v, range)? {
                Val::List(items) => items,
                _ => unreachable!("list gives a list"),
            };
            ranges.sort();
            Ok(Val::List(ranges))
        }
        "server.shutdown_grace" | "events.retention" => millis(v),
        "server.headers" => map(v, |name| name.to_ascii_lowercase(), text),
        "database.pool" => int(v),
        "jobs.queues" => map(v, str::to_owned, int),
        "mail.from" => absent_or(v, |v| env_or(v, mailbox)),
        "dependencies" => map(v, str::to_owned, dependency),
        k if k.starts_with("dependencies.") => dependency(v),
        _ => Err(format!("`{key}` is not a key of §25.2")),
    }
    .map_err(|e| format!("{key}: {e}"))
}

/// `{ absent = true }`, or what `f` reads.
fn absent_or(
    v: &toml::Value,
    f: impl Fn(&toml::Value) -> Result<Val, String>,
) -> Result<Val, String> {
    if let Some(t) = v.as_table()
        && t.len() == 1
        && let Some(a) = t.get("absent")
    {
        return match a.as_bool() {
            Some(true) => Ok(Val::Absent),
            _ => Err("write { absent = true }".into()),
        };
    }
    f(v)
}

/// `{ env = "NAME" }`, or what `f` reads.
fn env_or(v: &toml::Value, f: impl Fn(&toml::Value) -> Result<Val, String>) -> Result<Val, String> {
    if let Some(t) = v.as_table()
        && t.len() == 1
        && let Some(name) = t.get("env")
    {
        return name
            .as_str()
            .map(|n| Val::Env(n.to_owned()))
            .ok_or_else(|| "env names a variable as a string".into());
    }
    f(v)
}

fn text(v: &toml::Value) -> Result<Val, String> {
    v.as_str()
        .map(|s| Val::Text(s.to_owned()))
        .ok_or_else(|| format!("expected a string, found {v}"))
}

fn int(v: &toml::Value) -> Result<Val, String> {
    v.as_integer()
        .map(Val::Int)
        .ok_or_else(|| format!("expected an integer, found {v}"))
}

fn list(v: &toml::Value, f: impl Fn(&toml::Value) -> Result<Val, String>) -> Result<Val, String> {
    v.as_array()
        .ok_or_else(|| format!("expected a list, found {v}"))?
        .iter()
        .map(f)
        .collect::<Result<Vec<_>, _>>()
        .map(Val::List)
}

fn map(
    v: &toml::Value,
    name: impl Fn(&str) -> String,
    f: impl Fn(&toml::Value) -> Result<Val, String>,
) -> Result<Val, String> {
    let table = v
        .as_table()
        .ok_or_else(|| format!("expected a table, found {v}"))?;
    let mut out = BTreeMap::new();
    for (k, v) in table {
        if out.insert(name(k), f(v)?).is_some() {
            return Err(format!("`{k}` is given twice"));
        }
    }
    Ok(Val::Map(out))
}

fn socket(v: &toml::Value) -> Result<Val, String> {
    let s = v
        .as_str()
        .ok_or_else(|| format!("expected \"address:port\", found {v}"))?;
    s.parse()
        .map(Val::Socket)
        .map_err(|e| format!("`{s}`: {e}"))
}

fn range(v: &toml::Value) -> Result<Val, String> {
    let s = v
        .as_str()
        .ok_or_else(|| format!("expected an address range, found {v}"))?;
    let (addr, bits) = match s.split_once('/') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    };
    let addr: IpAddr = addr.parse().map_err(|e| format!("`{s}`: {e}"))?;
    let full = if addr.is_ipv4() { 32 } else { 128 };
    let bits = match bits {
        None => full,
        Some(b) => b.parse().map_err(|e| format!("`{s}`: {e}"))?,
    };
    if bits > full {
        return Err(format!("`{s}`: too many bits"));
    }
    Ok(Val::Range(addr, bits))
}

fn millis(v: &toml::Value) -> Result<Val, String> {
    let t = v
        .as_table()
        .filter(|t| t.len() == 1)
        .ok_or_else(|| format!("expected {{ ms = N }}, found {v}"))?;
    let ms = t
        .get("ms")
        .and_then(toml::Value::as_integer)
        .and_then(|n| u128::try_from(n).ok())
        .ok_or_else(|| format!("expected {{ ms = N }}, found {v}"))?;
    Ok(Val::Micros(ms * 1000))
}

fn mailbox(v: &toml::Value) -> Result<Val, String> {
    if let Some(address) = v.as_str() {
        return Ok(Val::Mailbox(None, address.to_owned()));
    }
    let t = v
        .as_table()
        .ok_or_else(|| format!("expected a mailbox, found {v}"))?;
    let get = |k: &str| t.get(k).and_then(toml::Value::as_str).map(str::to_owned);
    match (get("name"), get("address"), t.len()) {
        (Some(name), Some(address), 2) => Ok(Val::Mailbox(Some(name), address)),
        _ => Err("write { name = \"…\", address = \"…\" }".into()),
    }
}

fn dependency(v: &toml::Value) -> Result<Val, String> {
    let t = v
        .as_table()
        .ok_or_else(|| format!("expected a dependency table, found {v}"))?;
    let mut keys: Vec<&str> = t.keys().map(String::as_str).collect();
    keys.sort_unstable();
    if !matches!(keys.as_slice(), ["git", "tag"] | ["git", "rev"] | ["path"]) {
        return Err(format!(
            "a dependency is git with tag or rev, or path; found {keys:?}"
        ));
    }
    map(v, str::to_owned, text)
}

// ---------------------------------------------------------------- the reader's side

fn setting<T>(s: &Setting<T>, given: impl Fn(&T) -> Val) -> Val {
    match s {
        Setting::Given(v) => given(v),
        Setting::Env(name) => Val::Env(name.as_str().to_owned()),
    }
}

fn micros(d: &Duration) -> Val {
    Val::Micros(d.as_micros())
}

fn mailbox_val(m: &Mailbox) -> Val {
    Val::Mailbox(m.display_name.clone(), m.address.clone())
}

fn dependency_val(source: &DependencySource) -> Val {
    let mut m = BTreeMap::new();
    match source {
        DependencySource::Git { url, pin } => {
            m.insert("git".to_owned(), Val::Text(url.value.clone()));
            match pin {
                GitPin::Tag(t) => m.insert("tag".to_owned(), Val::Text(t.value.clone())),
                GitPin::Rev(r) => m.insert("rev".to_owned(), Val::Text(r.value.clone())),
            };
        }
        DependencySource::Path(p) => {
            m.insert("path".to_owned(), Val::Text(p.value.clone()));
        }
    }
    Val::Map(m)
}

/// The value of `key` as the reader gives it in `config` (what `ryo check`
/// knows).
///
/// # Panics
///
/// If `key` is not a key of §25.2 (the expectation was checked first).
pub fn read(config: &Config, key: &str) -> Val {
    let server = config.server();
    let database = config.database();
    let mail = config.mail();
    match key {
        "package.name" => Val::Text(config.package().name.value.clone()),
        "package.kind" => Val::Text(
            match config.package().kind.value {
                PackageKind::App => "app",
                PackageKind::Lib => "lib",
            }
            .to_owned(),
        ),
        "package.edition" => Val::Text(match config.package().edition.value {
            Edition::One => "1".to_owned(),
            other => format!("{other:?}"),
        }),
        "app.origin" => config.app().map_or(Val::Absent, |a| {
            Val::List(
                a.origins
                    .iter()
                    .map(|o| setting(&o.value, |v| Val::Text(v.as_str().to_owned())))
                    .collect(),
            )
        }),
        "app.secret" => config.app().map_or(Val::Absent, |a| {
            Val::List(
                a.secrets
                    .iter()
                    .map(|s| setting(&s.value, |v| Val::Text(v.expose().to_owned())))
                    .collect(),
            )
        }),
        "app.debug_errors" => config
            .app()
            .map_or(Val::Absent, |a| Val::Bool(a.debug_errors.value)),
        "server.listen" => setting(&server.listen.value, |a| Val::Socket(*a)),
        "server.trusted_proxies" => {
            let mut ranges: Vec<Val> = server
                .trusted_proxies
                .iter()
                .map(|r| Val::Range(r.value.addr(), r.value.prefix()))
                .collect();
            ranges.sort();
            Val::List(ranges)
        }
        "server.shutdown_grace" => micros(&server.shutdown_grace.value),
        "server.headers" => Val::Map(
            server
                .headers
                .iter()
                .map(|h| {
                    (
                        h.name.value.to_ascii_lowercase(),
                        Val::Text(h.value.value.clone()),
                    )
                })
                .collect(),
        ),
        "database.engine" => Val::Text(match database.engine.value {
            Engine::Postgres => "postgres".to_owned(),
            other => format!("{other:?}"),
        }),
        "database.url" => database.url.as_ref().map_or(Val::Absent, |u| {
            setting(&u.value, |v| Val::Text(v.expose().to_owned()))
        }),
        "database.pool" => Val::Int(i64::from(database.pool.value)),
        "assets.dir" => Val::Text(config.assets().dir.value.clone()),
        "jobs.queues" => Val::Map(
            config
                .jobs()
                .queues
                .iter()
                .map(|q| {
                    (
                        q.name.value.clone(),
                        Val::Int(i64::from(q.concurrency.value)),
                    )
                })
                .collect(),
        ),
        "events.retention" => micros(&config.events().retention.value),
        "storage.dir" => setting(&config.storage().dir.value, |v| Val::Text(v.clone())),
        "mail.url" => mail.url.as_ref().map_or(Val::Absent, |u| {
            setting(&u.value, |v| Val::Text(v.expose().to_owned()))
        }),
        "mail.from" => mail
            .from
            .as_ref()
            .map_or(Val::Absent, |f| setting(&f.value, mailbox_val)),
        "dependencies" => Val::Map(
            config
                .dependencies()
                .iter()
                .map(|d| (d.name.value.clone(), dependency_val(&d.source)))
                .collect(),
        ),
        k if k.starts_with("dependencies.") => {
            let name = &k["dependencies.".len()..];
            config
                .dependencies()
                .iter()
                .find(|d| d.name.value == name)
                .map_or(Val::Absent, |d| dependency_val(&d.source))
        }
        _ => panic!("`{key}` is not a key of §25.2"),
    }
}

/// The value of `key` as a starting application has it, after reading the
/// environment.
///
/// # Panics
///
/// If `key` is not one of the settings that may be read from the
/// environment (the others are not part of [`Resolved`]).
pub fn resolved(r: &Resolved, key: &str) -> Val {
    let texts = |items: Vec<String>| {
        if items.is_empty() {
            Val::Absent
        } else {
            Val::List(items.into_iter().map(Val::Text).collect())
        }
    };
    match key {
        "app.origin" => texts(r.origins.iter().map(|o| o.as_str().to_owned()).collect()),
        "app.secret" => texts(r.secrets.iter().map(|s| s.expose().to_owned()).collect()),
        "server.listen" => Val::Socket(r.listen),
        "server.trusted_proxies" => {
            let mut ranges: Vec<Val> = r
                .trusted_proxies
                .iter()
                .map(|v| Val::Range(v.addr(), v.prefix()))
                .collect();
            ranges.sort();
            Val::List(ranges)
        }
        "server.shutdown_grace" => micros(&r.shutdown_grace),
        "server.headers" => Val::Map(
            r.headers
                .iter()
                .map(|(n, v)| (n.to_ascii_lowercase(), Val::Text(v.clone())))
                .collect(),
        ),
        "database.url" => r
            .database_url
            .as_ref()
            .map_or(Val::Absent, |u| Val::Text(u.expose().to_owned())),
        "events.retention" => micros(&r.events_retention),
        "storage.dir" => Val::Text(r.storage_dir.clone()),
        "mail.url" => r
            .mail_url
            .as_ref()
            .map_or(Val::Absent, |u| Val::Text(u.expose().to_owned())),
        "mail.from" => r.mail_from.as_ref().map_or(Val::Absent, mailbox_val),
        _ => panic!("`{key}` is not a setting read at startup"),
    }
}
