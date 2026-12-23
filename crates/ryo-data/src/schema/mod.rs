//! Owned by T-DR-05 (Schema compatibility).

use crate::check::DatabaseCheck;
use ryo_pg::api::Database;

/// The check that the database has what a program declares (§20.4); `None` as
/// long as there is none.
#[must_use]
pub fn database_check<D: Database>() -> Option<DatabaseCheck<D>> {
    None
}
