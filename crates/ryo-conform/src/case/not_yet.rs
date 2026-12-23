//! Cases that wait for a task.
//!
//! An answer is worth something only if somebody has looked. A check that
//! knows nothing of types accepts every program that is about them, and that
//! would count as a success. So a suite can name, in the file [`FILE`] in its
//! root, cases whose answers decide nothing for the time being:
//!
//! ```toml
//! "06-values/numbers" = "T-SE-04"
//! "25-config/toml/one-case" = "T-TL-06"
//! ```
//!
//! The key is the directory of a case or of several, the value the task that
//! makes the answer worth something. If two lines are about the same case, the
//! one with the longer path counts.
//!
//! * Such a case is run all the same. Its outcome is [`Outcome::NotYet`], with
//!   the task and what was answered, in place of passed or failed. The report
//!   shows how many reject cases among them already get their refusal.
//! * An outcome that is no answer stays: an operation or a database that this
//!   driver lacks, and a driver that breaks. Waiting excuses no crash.
//! * The file has to be right: a key without a directory and a value that is
//!   no task are errors, so that no line outlives what it is about.

use super::run::{CaseResult, Outcome};
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

/// The name of the file, in the root of a suite.
pub const FILE: &str = "not-yet.toml";

/// The directories of a suite whose cases wait, each with its task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotYet {
    parts: BTreeMap<String, String>,
}

/// What is wrong with the file, one sentence for each line that is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotYetError {
    /// The sentences.
    pub problems: Vec<String>,
}

impl fmt::Display for NotYetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{FILE}: {}", self.problems.join("; "))
    }
}

impl std::error::Error for NotYetError {}

impl NotYet {
    /// Reads the file of the suite at `root`. Without one, no case waits.
    ///
    /// # Errors
    ///
    /// If the file cannot be read, or anything in it is wrong.
    pub fn load(root: &Path) -> Result<NotYet, NotYetError> {
        let one = |problem: String| NotYetError {
            problems: vec![problem],
        };
        let text = match std::fs::read_to_string(root.join(FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(NotYet::default()),
            Err(e) => return Err(one(format!("it cannot be read: {e}"))),
        };
        let lines: toml::Table = text.parse().map_err(|e| one(format!("{e}")))?;
        let mut parts = BTreeMap::new();
        let mut problems = Vec::new();
        for (part, task) in lines {
            let plain = |name: &str| !name.is_empty() && !name.starts_with('.');
            // A link is no directory of a suite, as for the search for cases.
            let is_directory =
                || std::fs::symlink_metadata(root.join(&part)).is_ok_and(|it| it.is_dir());
            if !part.split('/').all(plain) || !is_directory() {
                problems.push(format!("`{part}` is not a directory of the suite"));
            }
            match task.as_str() {
                Some(task) if is_task(task) => {
                    parts.insert(part, task.to_owned());
                }
                _ => problems.push(format!(
                    "`{part}` does not name the task that it waits for, such as \"T-SE-04\""
                )),
            }
        }
        if problems.is_empty() {
            Ok(NotYet { parts })
        } else {
            Err(NotYetError { problems })
        }
    }

    /// The directories with their tasks, sorted.
    pub fn parts(&self) -> impl Iterator<Item = (&str, &str)> {
        self.parts.iter().map(|(a, b)| (a.as_str(), b.as_str()))
    }

    /// The task that a case waits for, by the longest path that leads to it;
    /// `None` if it does not wait.
    #[must_use]
    pub fn task_of(&self, case: &str) -> Option<&str> {
        let mut within = case;
        loop {
            if let Some(task) = self.parts.get(within) {
                return Some(task);
            }
            within = within.rsplit_once('/')?.0;
        }
    }

    /// Takes the verdict from every case that waits.
    pub fn settle(&self, results: &mut [CaseResult]) {
        for result in results {
            let Some(task) = self.task_of(&result.case) else {
                continue;
            };
            let modes = result.modes.iter_mut().map(|one| &mut one.outcome);
            for outcome in modes.chain([&mut result.check]) {
                if matches!(outcome, Outcome::Passed | Outcome::Failed(_)) {
                    let answer = std::mem::replace(outcome, Outcome::Passed);
                    *outcome = Outcome::NotYet {
                        task: task.to_owned(),
                        answer: Box::new(answer),
                    };
                }
            }
            result.divergence = None;
        }
    }
}

/// Whether a text looks like a task: `T-`, an area of two letters, `-`
/// and two digits.
fn is_task(text: &str) -> bool {
    matches!(
        text.as_bytes(),
        [
            b'T',
            b'-',
            b'A'..=b'Z',
            b'A'..=b'Z',
            b'-',
            b'0'..=b'9',
            b'0'..=b'9'
        ]
    )
}
