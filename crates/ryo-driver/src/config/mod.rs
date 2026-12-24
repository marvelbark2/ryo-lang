//! Owned by T-TL-02 (`ryo.toml`); T-TL-06 (`env`, the application secret and configuration at startup).
//!
//! The reader of `ryo.toml`, the file that describes a package (§25.1,
//! §25.2, §25.6): every key of §25.2 read into a typed model, the edition
//! check, and the reading of `env:NAME` values at startup.
//!
//! # Use
//!
//! ```
//! use ryo_base::SourceDb;
//! use ryo_driver::config::{self, MapEnvironment, PackageKind};
//!
//! let mut db = SourceDb::new();
//! let file = db
//!     .add(
//!         "ryo.toml",
//!         "[package]\nedition = \"1\"\nname = \"inventory\"\n\n\
//!          [app]\nsecret = \"env:INVENTORY_KEY\"\norigin = \"https://stock.inventory.test\"\n",
//!     )
//!     .unwrap();
//!
//! // What `ryo check` does: no environment is read, and the facts the
//! // check of the sources needs come back even when other keys are bad.
//! let reading = config::read_for_check(&db, file);
//! assert!(reading.diagnostics.is_empty());
//! assert_eq!(reading.outline.kind.unwrap().value, PackageKind::App);
//!
//! // The whole configuration, which exists only for a clean file.
//! let config = config::read(&db, file).unwrap();
//! assert_eq!(config.package().kind.value, PackageKind::App);
//!
//! // What a starting application does.
//! let env = MapEnvironment::new()
//!     .with("INVENTORY_KEY", "a test secret, not a real one, 32+ bytes");
//! let resolved = config.resolve(&env).unwrap();
//! assert_eq!(resolved.secrets[0].expose(), "a test secret, not a real one, 32+ bytes");
//! ```
//!
//! # Design
//!
//! **Two phases.** [`read_for_check`] checks the file as `ryo check` sees
//! it, with no environment: every key's type and form, unknown keys
//! (§25.2(2)), the edition, the keys an application must have. An
//! `"env:NAME"` value is kept as [`Setting::Env`] with its position. It
//! returns a [`Reading`]: every diagnostic; the [`Outline`], the facts the
//! check of the sources needs (package name, kind and edition, engine,
//! assets directory, dependencies, queues, whether `database.url` and
//! `mail.url` are written), each present when its key is valid, whatever
//! else is bad (§29.1(3)); and the whole [`Config`] when the file is clean.
//! [`read`] is the same reading for a caller that needs the whole
//! configuration or nothing, such as a starting application.
//! [`Config::resolve`] runs at startup: it reads each variable through an
//! [`Environment`] the caller passes (never the process's directly, so tests
//! do not depend on it) and validates the text with the same function that
//! validates a value written in the file. Both phases report every problem
//! together (§29.1(3), §25.3(3)); the suite cannot yet observe that a
//! startup report lists every variable, so its cases assert only the rule
//! that fails (SFI-37).
//!
//! **Spans.** The file is parsed with the `toml` crate into a tree that keeps
//! the byte range of every key and value (`node.rs` explains how), so each
//! diagnostic points at a key of `ryo.toml`: an unknown or misnamed key at
//! the key; a bad value from its key through the value (`listen =
//! "nowhere"`; the key is the value's own, the last segment of a dotted
//! key); a bad item of an array from the key through the whole array, with
//! a related range at the item; a missing key at the key of its section
//! (`package` in `[package]`); and something with no position at the empty
//! range at the start of the file. A [`Located`] value keeps its own range
//! and its key's apart; the diagnostics of [`Config::resolve`] run from the
//! key through the `"env:NAME"` value ([`Located::report_span`]; for an item
//! of a list, through the whole list, with the item marked), as the
//! reader's do.
//! The text parsed is [`ryo_base::SourceFile::text`], so offsets agree with
//! every other tool even when the file begins with a byte order mark.
//!
//! **Diagnostics** carry codes of the area `CFG` (`crates/ryo-base/codes/cfg.toml`),
//! each naming the rule that rejects: `CFG0001` not TOML, `CFG0002` an
//! unknown key, `CFG0008` a section that is not a table, `CFG0009` no file at
//! all (reported by [`check`](crate::check::check)), `CFG0003` a bad
//! duration, `CFG0004`–`CFG0007` `env:` values, `CFG01nn` a bad value of
//! row *nn* of §25.2, `CFG02nn` a missing one, `CFG0301` `[app]` in a
//! library. A message never quotes a value read from the environment, and
//! the types that hold secrets ([`SecretText`]) do not print them.
//!
//! **Checks that need the program** (`database.url` when something needs
//! the database, SF-07 and SF-20; `mail.url` when the application sends
//! mail; a job's queue, SF-08) are methods of [`Outline`] that the checker
//! calls with what it found: [`Outline::check_database`],
//! [`Outline::check_mail`], [`Outline::check_job_queue`]. The checker
//! passes the *application's* outline with the declarations of the
//! application and of its dependencies (SFI-36: row 12 says only what "the
//! application declares"); for a library each returns `None`.
//!
//! **Cost.** Reading is linear in the size of the file: one pass of the
//! `toml` parser, one walk of the tree; each table's keys are found by a
//! linear scan, which for the few keys of a section beats a map. Resolving
//! is one lookup per `env:` value.
//!
//! **Rejected alternatives.** Deriving `serde::Deserialize` for the model
//! with `deny_unknown_fields` stops at the first problem and gives no
//! position for most of them; `toml::Spanned<T>` cannot wrap a table the
//! file does not write (`app` in `app.origin = …`). A whole configuration
//! returned alongside its errors, with defaults in place of bad values, was
//! rejected: a caller could run with a value the user did not write. So the
//! [`Config`] exists only for a clean file, and what survives errors is the
//! [`Outline`], which holds only check-time facts and has no value at all,
//! never a default, for a bad key. Returning nothing when any key is bad was
//! rejected too: one bad `mail.from` would stop the sources from being
//! checked in the same run, against §29.1(3). Resolving `env:` values while
//! reading was rejected because `ryo check` must not depend on the machine
//! it runs on.
//!
//! # Readings of points the specification leaves open
//!
//! Where §25.2 is silent, the reader takes the reading that accepts fewer
//! files (plan ch. 19, interim behaviour), so that a later resolution can
//! only widen what is accepted. Each names its entry among the
//! specification issues found during implementation (`SFI-NN`).
//!
//! - **Where `env:` applies (SFI-24).** §25.2(1) reads `env:NAME` for a
//!   string value; the reader takes that to mean a value of a key whose
//!   type in the table of §25.2 is a string, the narrower of the two readings (the
//!   other being any value written as a TOML string, durations included).
//!   One rule follows, for every key:
//!   - a string key that only the running application uses is read at
//!     startup: `app.origin` and `app.secret` (each item of their list
//!     form, a list of that key's strings, §25.4(2)), `server.listen`,
//!     `database.url`, `storage.dir`, `mail.url`, `mail.from`;
//!   - a string key that `ryo check` needs before any startup is refused
//!     (`CFG0005`, citing R-25.2-1, which no item states as a prohibition:
//!     SFI-33): `package.name`, `package.kind`, `package.edition`
//!     (which decides how the source is read), `database.engine` (§17.9(3)
//!     rejects query forms at compile time), `assets.dir` (§14.9(2),
//!     §25.1), and the fields of a dependency (§25.5(2));
//!   - in every other key `env:` does not apply, and `"env:…"` is judged as
//!     the text it is, under the key's own code, with a hint about `env:`:
//!     a string in a boolean or integer key (`app.debug_errors`,
//!     `database.pool`, the counts of `jobs.queues`), text that is not a
//!     duration literal in a duration key (`server.shutdown_grace`,
//!     `events.retention`; `CFG0003`, R-25.2-2, as for any malformed
//!     duration), and a value refused in the list `server.trusted_proxies`
//!     and in the table `server.headers`.
//!
//!   A later resolution that widens §25.2(1) to durations must also say
//!   what text the variable holds: a §2.6 literal, or the §24.2 text that
//!   `env()` decodes (§25.3(1)).
//! - **Environment variable names (SFI-25)** are the portable names of
//!   POSIX: upper-case ASCII letters, digits and `_`, not beginning with a
//!   digit (`CFG0004`).
//! - **A duration or size literal out of range (SFI-26)** (a duration
//!   beyond the 64 bits of microseconds of §6.8(3), a size beyond `int`) is
//!   refused; §2.6 states the range only for `INT` and `DECIMAL`.
//! - **`[app]` in a library (SFI-27)** is refused (`CFG0301`): its settings
//!   configure what an application serves, which a library does not
//!   (§25.5(4)). The other sections stay open to a library, whose own
//!   `ryo check` and `ryo test` may need them (a library may declare
//!   tables, §25.5(4), and tests run against a database, §29.6(1)).
//! - **`jobs.queues` replaces its default (SFI-28)** rather than adding to
//!   it, so a table that leaves out `default` leaves no `default` queue; a
//!   count is at least 1 (a count of 0 is what SF-08's proposed resolution
//!   would give a meaning).
//! - **Value forms (SFI-29)** the table does not state: an origin is in the
//!   serialised form a browser sends (lower case, no default port, no path,
//!   no duplicates); `server.listen` is an IP address and a non-zero port, no
//!   host name; `server.trusted_proxies` is IP addresses or ranges with zero
//!   host bits, no duplicates; a `server.headers` value is visible ASCII,
//!   not empty; `database.url` begins `postgres://` or `postgresql://`;
//!   `database.pool` is 1 to 2³² − 1;
//!   `assets.dir` is a relative path inside the package; `mail.url` begins
//!   `smtp://` or `smtps://`; `mail.from` is `address` or `Name <address>`;
//!   a queue's name is not empty and has no white space; a dependency's name
//!   is a `LOWER` that is not a reserved word, since the source reaches it
//!   as `name.declaration` (§25.5(3); SFI-30).
//! - **`server.headers` names (SFI-32).** Row 10 gives the table the role
//!   of replacing headers the runtime adds, and nothing says it may add
//!   others, so a name must be one of the headers of §13.4's table,
//!   compared without case and not written twice. Every other name is
//!   refused under row 10 (`CFG0110`), `set-cookie` (owned by the runtime,
//!   §13.2) and `content-security-policy` included; the hint points at
//!   `cookies.set` (§13.3) or `r.with_header` (§13.2) instead.
//! - **The lock reading (SFI-34).** A dependency entry with a key outside
//!   §25.5(1) is unreadable as a whole, as one with a bad source is: it is
//!   left out of [`Outline::dependencies`] (so out of the lock check and the
//!   loading of surfaces that consume the outline), and
//!   [`Outline::dependencies_complete`] is `false`. The lock check that
//!   T-TL-16 adds refuses a readable entry with no lock entry under
//!   R-25.5-2.
//! - **`package.name` is a usable name (SFI-30)**: a `LOWER` other than `_`
//!   alone (§2.4(1)) and other than a reserved word (§2.5(1)), although the
//!   table says only "a `LOWER`".
//! - **Rule attributions (SFI-33).** No item states some refusals, so the
//!   rule each cites is a choice: not TOML (`CFG0001`, R-25.1-T1-1); `env:`
//!   in a key `ryo check` needs (`CFG0005`, R-25.2-1); a section that is not
//!   a table (`CFG0008`, R-25.2-2); `[app]` in a library (`CFG0301`,
//!   R-25.2-T1-2); an empty `git`, `tag`, `rev` or `path` of a dependency
//!   (`CFG0121`, R-25.5-1); a dependency name the source cannot use
//!   (`CFG0122`, R-25.5-3). The suite also fixes these: a malformed
//!   duration under R-25.2-2, an unknown edition under R-25.2-T1-3, an
//!   empty secret list under row 5, a dependency with neither form of
//!   source under R-25.5-1, a job in an unlisted queue under R-25.2-T1-15.
//! - **Cascades (SFI-35).** A check that depends on another key is not run
//!   when that key is bad, since the first diagnostic already says what is
//!   wrong: with `package.kind` bad, `[app]` is read for its own errors but
//!   not required; with `jobs.queues` bad, no job's queue is checked; with
//!   a section that is not a table, none of its keys is read or required,
//!   and the checks that need the program return nothing for it.
//! - **No `migrations` key (SFI-31).** The last item of §25.1 refers to a
//!   migrations directory that `ryo.toml` names, but §25.2 lists a key only
//!   for the assets directory, so `migrations.dir` is an unknown key.
//!
//! What this module leaves to other tasks: the strength of `app.secret`
//! (§25.4(1), T-TL-06); the forms of a dependency's `git`, `tag`, `rev` and
//! `path`, beyond being non-empty text, and everything about fetching and
//! locking (§25.5, T-TL-16).

#![warn(missing_docs)]

mod env;
mod forms;
mod literal;
mod model;
pub mod natives;
mod need;
mod node;
mod reader;

#[cfg(test)]
mod tests;

pub use env::{Environment, MapEnvironment, ProcessEnvironment};
pub use model::{
    App, Assets, Config, Database, Dependency, DependencySource, Edition, Engine, EnvName, Events,
    GitPin, Header, IpRange, Jobs, Located, Mail, Mailbox, Origin, Outline, Package, PackageKind,
    Queue, Reading, Resolved, SecretText, Server, Setting, Storage, Written,
};
pub use need::{DatabaseUse, Need, POSTGRES_CONTAINER_COMMAND, POSTGRES_CONTAINER_URL};

use crate::check::View;
use ryo_base::{Diagnostic, FileId, SourceDb};

/// Reads and checks `ryo.toml`, which `file` of `db` holds, as `ryo check`
/// does: without reading the environment, reporting every problem, and
/// keeping the facts the check of the sources needs whatever else is bad
/// (§29.1(3)). See [`Reading`] and [`Outline`].
///
/// Cost: linear in the size of the file (the module documentation says
/// more).
///
/// # Panics
///
/// If `file` was not issued by `db`.
#[must_use]
pub fn read_for_check(db: &SourceDb, file: FileId) -> Reading {
    reader::read(db, file)
}

/// Reads and checks `ryo.toml` as [`read_for_check`] does, for a caller that
/// needs the whole configuration or nothing.
///
/// # Errors
///
/// Every problem found, sorted with [`ryo_base::sort_diagnostics`]. The
/// configuration is returned only when there is none.
///
/// # Panics
///
/// If `file` was not issued by `db`.
pub fn read(db: &SourceDb, file: FileId) -> Result<Config, Vec<Diagnostic>> {
    let reading = reader::read(db, file);
    reading.config.ok_or(reading.diagnostics)
}

/// The pass over the places in which `env` stands (§25.3(2)). Nothing is
/// looked at yet.
pub fn check_env(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}

/// The pass that collects what a program needs of `ryo.toml` and asks
/// [`Outline::check_database`], [`Outline::check_mail`] and
/// [`Outline::check_job_queue`]. Nothing is looked at yet.
pub fn check_needs(_view: &View<'_>, _found: &mut Vec<Diagnostic>) {}
