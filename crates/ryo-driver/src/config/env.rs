//! Reading `env:NAME` values at startup (§25.2(1)) through an environment
//! that the caller supplies.
//!
//! The environment is a trait so that nothing in the reader touches the
//! process's variables: tests pass a [`MapEnvironment`], the running program
//! a [`ProcessEnvironment`]. Task T-TL-06 reads the `env` calls of the
//! program (§25.3) through the same trait and merges their failures with
//! these into the one report of §25.3(3).

use super::forms;
use super::model::{Config, Located, Resolved, Setting};
use ryo_base::{Code, Diagnostic, Span, codes};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;

/// Where `env:` values are read from.
pub trait Environment {
    /// The value of the variable `name`, or `None` if it is not set. Any
    /// text may be asked for: [`Config::resolve`] asks only for an
    /// [`super::EnvName`], but the `env` calls of a program (§25.3, task
    /// T-TL-06) may name anything, so an implementation answers `None` for
    /// a name no variable can have (empty, or holding `=` or NUL) rather
    /// than failing.
    fn var_os(&self, name: &str) -> Option<OsString>;
}

impl<E: Environment + ?Sized> Environment for &E {
    fn var_os(&self, name: &str) -> Option<OsString> {
        (**self).var_os(name)
    }
}

/// The environment of the running process.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnvironment;

impl Environment for ProcessEnvironment {
    fn var_os(&self, name: &str) -> Option<OsString> {
        // `std::env::var_os` may panic on such a name; no variable can have
        // one, so it is simply not set.
        if name.is_empty() || name.contains(['=', '\0']) {
            return None;
        }
        std::env::var_os(name)
    }
}

/// An environment held in memory, for tests and for tools that run a
/// program with a chosen environment. Its `Debug` lists the variables'
/// names only: their values may be secrets.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct MapEnvironment {
    vars: BTreeMap<String, OsString>,
}

impl fmt::Debug for MapEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapEnvironment")
            .field("names", &self.vars.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl MapEnvironment {
    /// An environment with no variables.
    #[must_use]
    pub fn new() -> MapEnvironment {
        MapEnvironment::default()
    }

    /// Sets `name` to `value`.
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<OsString>) {
        self.vars.insert(name.into(), value.into());
    }

    /// This environment with `name` set to `value`.
    #[must_use]
    pub fn with(mut self, name: impl Into<String>, value: impl Into<OsString>) -> MapEnvironment {
        self.set(name, value);
        self
    }
}

impl Environment for MapEnvironment {
    fn var_os(&self, name: &str) -> Option<OsString> {
        self.vars.get(name).cloned()
    }
}

impl Config {
    /// Reads every `env:` value from `env` and validates what it holds, as
    /// the application starts (§25.2(1)).
    ///
    /// # Errors
    ///
    /// Every failure, not only the first: a variable that is not set
    /// (`CFG0006`), one that is not Unicode (`CFG0007`), and one whose text
    /// is not a valid value of its key (the key's own code, as if the text
    /// had been written in the file). Each runs from the key through the
    /// `"env:NAME"` value in `ryo.toml` ([`Located::report_span`]; for an
    /// item of a list, through the whole list, with the item marked), and no
    /// message quotes what a variable holds, since it may be a secret. They
    /// are sorted by position; T-TL-06 merges them with the failures of the
    /// program's `env` calls (§25.3(3)).
    pub fn resolve(&self, env: &dyn Environment) -> Result<Resolved, Vec<Diagnostic>> {
        let mut r = Resolver {
            config: self,
            env,
            diagnostics: Vec::new(),
        };

        let (origins, secrets) = match &self.app {
            Some(app) => {
                let origins = r.list("app.origin", &app.origins, codes::CFG0104, forms::origin);
                let origins =
                    origins.filter(|o| r.distinct("app.origin", codes::CFG0104, &app.origins, o));
                let secrets = r.list("app.secret", &app.secrets, codes::CFG0105, forms::secret);
                (origins, secrets)
            }
            None => (Some(Vec::new()), Some(Vec::new())),
        };

        let s = &self.server;
        let listen = r.get("server.listen", &s.listen, codes::CFG0107, forms::listen);

        let database_url = r.optional(
            "database.url",
            self.database.url.as_ref(),
            codes::CFG0112,
            forms::database_url,
        );
        let storage_dir = r.get(
            "storage.dir",
            &self.storage.dir,
            codes::CFG0117,
            forms::storage_dir,
        );
        let mail_url = r.optional(
            "mail.url",
            self.mail.url.as_ref(),
            codes::CFG0118,
            forms::mail_url,
        );
        let mail_from = r.optional(
            "mail.from",
            self.mail.from.as_ref(),
            codes::CFG0119,
            forms::mailbox,
        );

        let resolved = (|| {
            Some(Resolved {
                origins: origins?,
                secrets: secrets?,
                listen: listen?,
                // `env:` does not apply to these (the module documentation
                // of `config` says why): they are as the file gives them.
                trusted_proxies: s.trusted_proxies.iter().map(|p| p.value).collect(),
                shutdown_grace: s.shutdown_grace.value,
                headers: s
                    .headers
                    .iter()
                    .map(|h| (h.name.value.clone(), h.value.value.clone()))
                    .collect(),
                database_url: database_url?,
                events_retention: self.events.retention.value,
                storage_dir: storage_dir?,
                mail_url: mail_url?,
                mail_from: mail_from?,
            })
        })();
        match resolved {
            Some(resolved) if r.diagnostics.is_empty() => Ok(resolved),
            _ => {
                debug_assert!(!r.diagnostics.is_empty());
                let mut diagnostics = r.diagnostics;
                // Every span is in `ryo.toml`, so position, then code, then
                // message is the order `ryo_base::sort_diagnostics` gives.
                diagnostics.sort_by(|a, b| {
                    a.span()
                        .cmp(&b.span())
                        .then(a.code().cmp(&b.code()))
                        .then_with(|| a.message().cmp(b.message()))
                });
                Err(diagnostics)
            }
        }
    }
}

struct Resolver<'c> {
    config: &'c Config,
    env: &'c dyn Environment,
    diagnostics: Vec<Diagnostic>,
}

impl Resolver<'_> {
    fn span(&self, located: Option<Span>) -> Span {
        located.unwrap_or(Span::empty(self.config.file, 0))
    }

    /// Pushes `d`, about `setting`, marking the item when `setting` is one
    /// item of a list.
    fn push(&mut self, d: Diagnostic, setting: &Located<impl Sized>) {
        let d = match (setting.in_list, setting.span) {
            (true, Some(at)) => d.with_related(at, "this item"),
            _ => d,
        };
        self.diagnostics.push(d);
    }

    /// The value of one setting.
    fn get<T: Clone>(
        &mut self,
        path: &str,
        setting: &Located<Setting<T>>,
        code: Code,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<T> {
        let name = match &setting.value {
            Setting::Given(v) => return Some(v.clone()),
            Setting::Env(name) => name,
        };
        let span = self.span(setting.report_span());
        let Some(raw) = self.env.var_os(name.as_str()) else {
            let d = Diagnostic::new(
                codes::CFG0006,
                span,
                format!(
                    "the environment variable `{name}` is not set; `{path}` is read from it at \
                     startup"
                ),
            )
            .with_hint(format!(
                "set `{name}`, or write the value of `{path}` in ryo.toml"
            ));
            self.push(d, setting);
            return None;
        };
        let Ok(text) = raw.into_string() else {
            let d = Diagnostic::new(
                codes::CFG0007,
                span,
                format!(
                    "the environment variable `{name}`, read for `{path}`, is not valid Unicode"
                ),
            );
            self.push(d, setting);
            return None;
        };
        match parse(&text) {
            Ok(v) => Some(v),
            Err(reason) => {
                let d = Diagnostic::new(
                    code,
                    span,
                    format!(
                        "the environment variable `{name}` does not hold a valid `{path}`: \
                         {reason}"
                    ),
                );
                self.push(d, setting);
                None
            }
        }
    }

    fn optional<T: Clone>(
        &mut self,
        path: &str,
        setting: Option<&Located<Setting<T>>>,
        code: Code,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Option<T>> {
        match setting {
            None => Some(None),
            Some(s) => self.get(path, s, code, parse).map(Some),
        }
    }

    /// Every item of a list; all are read, so that every failure is
    /// reported.
    fn list<T: Clone>(
        &mut self,
        path: &str,
        items: &[Located<Setting<T>>],
        code: Code,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Option<Vec<T>> {
        let mut out = Some(Vec::with_capacity(items.len()));
        for item in items {
            match self.get(path, item, code, &parse) {
                Some(v) => {
                    if let Some(list) = out.as_mut() {
                        list.push(v);
                    }
                }
                None => out = None,
            }
        }
        out
    }

    /// Reports a value that repeats one listed before it. The reader has
    /// already refused two equal values written in the file, so a repeat
    /// here involves a variable.
    fn distinct<T: PartialEq>(
        &mut self,
        path: &str,
        code: Code,
        items: &[Located<Setting<T>>],
        values: &[T],
    ) -> bool {
        let mut ok = true;
        for (i, v) in values.iter().enumerate() {
            if values[..i].contains(v) {
                let span = self.span(items[i].report_span());
                let d = Diagnostic::new(
                    code,
                    span,
                    format!("`{path}` lists the same value twice once its variables are read"),
                );
                self.push(d, &items[i]);
                ok = false;
            }
        }
        ok
    }
}
