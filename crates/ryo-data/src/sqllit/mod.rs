//! Owned by T-DA-08 (`sql` literals and other databases).

pub mod natives;

use crate::check::DatabaseCheck;
use ryo_pg::api::Database;

/// The check that the database can run each `sql` literal of a program as the
/// program means it (§20.3); `None` as long as there is none.
#[must_use]
pub fn database_check<D: Database>() -> Option<DatabaseCheck<D>> {
    None
}
