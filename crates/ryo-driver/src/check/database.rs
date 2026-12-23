//! The checks of a program against its database (§20.3, §20.4): their list,
//! which is the same for `ryo check --db` and for an application before it
//! serves (§11.2).
//!
//! Each check comes from a function that its author fills, in a crate of
//! theirs, and that says `None` until then, so the list stays as it is.
//!
//! No command connects to a database yet, so nothing runs the list, whatever
//! is in it, and `ryo check --db` refuses: who asks for these checks must not
//! take silence for a good answer. The connection goes where
//! [`command::run`](super::command::run) says so.
//!
//! The list only reads. What a starting application does to the runtime's own
//! tables comes before it, elsewhere.

use ryo_data::check::{DatabaseCheck, Expected, Finding};
use ryo_data::{schema, sqllit};
use ryo_pg::api::Database;

/// The checks, the first to run first. The tables come first, for a
/// literal cannot be right about a table that is not there.
#[must_use]
pub fn database_checks<D: Database>() -> Vec<DatabaseCheck<D>> {
    let all = [schema::database_check(), sqllit::database_check()];
    all.into_iter().flatten().collect()
}

/// Runs checks one after the other, whatever the ones before found.
pub async fn run<D: Database>(
    checks: &[DatabaseCheck<D>],
    expected: Expected<'_>,
    database: &D,
) -> Vec<Finding> {
    let mut found = Vec::new();
    for check in checks {
        found.extend((check.run)(expected, database).await);
    }
    found
}
