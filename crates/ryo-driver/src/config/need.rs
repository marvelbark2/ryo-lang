//! The checks of `ryo.toml` that depend on the program: whether the
//! database and mail settings are present when the program needs them, and
//! whether every job's queue is listed.
//!
//! The reader cannot see the program, so the checker calls these with what
//! it found (tasks T-SE-02 onward, T-DR-04, T-JB-01, T-OT-01). Each returns
//! the diagnostic to report, or `None` when there is nothing to report.
//!
//! They are methods of [`Outline`], which [`super::read_for_check`] gives
//! even when other keys of `ryo.toml` are bad, so that a bad `mail.from`
//! does not hide a missing `database.url` (§29.1(3)).
//!
//! **Which outline, which declarations (SFI-36).** Each setting is
//! required of the *application* (§25.2 rows 12, 15, 18). The checker calls these with the
//! application's outline and with what the application *and its
//! dependencies* declare: a library may declare tables and jobs (§25.5(4)),
//! and the application that uses it provides their database and queues.
//! Called with a library's outline, each returns `None`: a library has no
//! database, queues or mail transport of its own to check. Each also
//! returns `None` when the outline does not know what it needs (the kind,
//! the queues, or the section of the setting is bad), since that is already
//! reported and a second diagnostic would only repeat it (SFI-35).

use super::model::{Outline, Written, toml_key};
use ryo_base::{Diagnostic, Span, codes};

/// The container command offered when `database.url` is missing (SF-20,
/// interim behaviour: the user provides a server, and the diagnostic says
/// how to start one). PostgreSQL's official images are built with ICU, as
/// §17.9(2) requires.
pub const POSTGRES_CONTAINER_COMMAND: &str =
    "docker run --name ryo-postgres -e POSTGRES_PASSWORD=ryo -p 5432:5432 -d postgres:17";

/// The `database.url` that reaches the server [`POSTGRES_CONTAINER_COMMAND`]
/// starts.
pub const POSTGRES_CONTAINER_URL: &str = "postgres://postgres:ryo@localhost:5432/postgres";

/// What in a program needs the database, and so makes `database.url`
/// required.
///
/// §25.2 names tables, jobs, events and sessions. Plan entry SF-07 adds the
/// other features that keep state in the database (§12.14, §19.8, §16.6,
/// §26.13); until the specification resolves it, the interim behaviour
/// requires the setting for each of them too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DatabaseUse {
    /// A `table` declaration (§17).
    Table,
    /// A `job` declaration (§22).
    Job,
    /// An event: an `on` handler or an `emit` (§22.4).
    Event,
    /// A session store, `auth.sessions` (§26.10).
    Session,
    /// A rate limit shared between instances (§12.14). SF-07.
    SharedRate,
    /// An idempotent route (§12.14). SF-07.
    IdempotentRoute,
    /// A `once` block (§19.8). SF-07.
    Once,
    /// A topic that reaches other instances (§16.6). SF-07.
    Topic,
    /// `mail.queue` (§26.13). SF-07.
    MailQueue,
}

impl DatabaseUse {
    /// The use, as a diagnostic names it.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            DatabaseUse::Table => "table",
            DatabaseUse::Job => "job",
            DatabaseUse::Event => "event",
            DatabaseUse::Session => "session store",
            DatabaseUse::SharedRate => "shared rate limit",
            DatabaseUse::IdempotentRoute => "idempotent route",
            DatabaseUse::Once => "`once` block",
            DatabaseUse::Topic => "topic",
            DatabaseUse::MailQueue => "`mail.queue` call",
        }
    }
}

/// A declaration or use in the program that needs a setting: what it is,
/// its name as the program writes it, and where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need<K> {
    /// What it is.
    pub kind: K,
    /// Its name, such as a table's or a job's.
    pub name: String,
    /// Where it is declared or used.
    pub span: Span,
}

impl Outline {
    /// `CFG0212` when `database.url` is missing and the application needs
    /// the database (§25.2 row 12; SF-07, SF-20).
    ///
    /// `uses` are the declarations and uses that need it, of the application
    /// and its dependencies, in the order the checker found them; the
    /// diagnostic names each (SF-07's interim behaviour) as a related range,
    /// and its hints give the container command of SF-20. It points at the
    /// key `database` of `ryo.toml` when the file has that section, else at
    /// the start of the file. `None` when the setting is written (in the
    /// file or as `env:`, valid or not), when nothing needs it, and as the
    /// module documentation says (a library; `[database]` or the kind bad).
    #[must_use]
    pub fn check_database(&self, uses: &[Need<DatabaseUse>]) -> Option<Diagnostic> {
        if !self.is_app() || self.database_url != Written::No {
            return None;
        }
        let first = uses.first()?;
        let at = self.database_at.unwrap_or(Span::empty(self.file, 0));
        let more = match uses.len() {
            1 => String::new(),
            2 => " and one other declaration".to_owned(),
            n => format!(" and {} other declarations", n - 1),
        };
        let mut d = Diagnostic::new(
            codes::CFG0212,
            at,
            format!(
                "`database.url` is not set, and {} `{}`{more} needs the database",
                first.kind.describe(),
                first.name
            ),
        );
        for u in uses {
            d = d.with_related(
                u.span,
                format!("this {} needs the database", u.kind.describe()),
            );
        }
        Some(
            d.with_hint("set `url` under `[database]`, for example `url = \"env:DATABASE_URL\"`")
                .with_hint(format!(
                    "to start a PostgreSQL server for development: `{POSTGRES_CONTAINER_COMMAND}`, \
                 then use `{POSTGRES_CONTAINER_URL}`"
                )),
        )
    }

    /// `CFG0218` when `mail.url` is missing and the application sends mail
    /// (§25.2 row 18). `senders` are the calls that send mail, of the
    /// application and its dependencies, in the order the checker found
    /// them. `None` when the setting is written (valid or not), when nothing
    /// sends mail, and as the module documentation says.
    #[must_use]
    pub fn check_mail(&self, senders: &[Span]) -> Option<Diagnostic> {
        if !self.is_app() || self.mail_url != Written::No {
            return None;
        }
        senders.first()?;
        let at = self.mail_at.unwrap_or(Span::empty(self.file, 0));
        let mut d = Diagnostic::new(
            codes::CFG0218,
            at,
            "`mail.url` is not set, and the application sends mail",
        );
        for s in senders {
            d = d.with_related(*s, "this sends mail");
        }
        Some(d.with_hint(
            "set `url` under `[mail]` to an SMTP address, for example `url = \"env:SMTP_URL\"`",
        ))
    }

    /// `CFG0215` when the job `job`, of the application or of one of its
    /// dependencies, waits in a queue that the application's `jobs.queues`
    /// does not list (§22.2 `queue`, §25.2 row 15; SF-08, interim behaviour:
    /// a compile error naming the job and the queue). `at` is the job's
    /// `queue` option, or its declaration when it takes the default queue.
    /// `None` when the queue is listed, and as the module documentation says
    /// (a library; `jobs.queues` or the kind bad).
    #[must_use]
    pub fn check_job_queue(&self, job: &str, queue: &str, at: Span) -> Option<Diagnostic> {
        if !self.is_app() {
            return None;
        }
        let jobs = self.jobs.as_ref()?;
        if jobs.concurrency(queue).is_some() {
            return None;
        }
        let mut d = Diagnostic::new(
            codes::CFG0215,
            at,
            format!("job `{job}` waits in the queue `{queue}`, which `jobs.queues` does not list"),
        );
        match jobs.queues_at {
            Some(listed) => d = d.with_related(listed, "the queues are listed here"),
            None => {
                d = d.with_hint(
                    "without `jobs.queues` in ryo.toml the only queue is `default`, with 10 runs \
                     at a time",
                );
            }
        }
        Some(d.with_hint(format!(
            "add `{} = 1` (how many of its runs an instance executes at once) to `queues` under \
             `[jobs]`",
            toml_key(queue)
        )))
    }
}
