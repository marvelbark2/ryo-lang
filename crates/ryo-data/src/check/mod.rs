//! What a check of a program against its database is given and what it says
//! (§20.3, §20.4).
//!
//! Two modules write one check each: [`schema`](crate::schema) compares the
//! declared tables with those of the database, and [`sqllit`](crate::sqllit)
//! has the database describe each `sql` literal. Each has a function
//! `database_check`, which gives the check, or `None` as long as nobody has
//! written it. `ryo_driver::check::database` has the list of the two, which is
//! the same for `ryo check --db` and for a starting application.
//!
//! A check reads, and never writes. It does not stop at the first thing that
//! it finds.

use ryo_pg::api::Database;
use ryo_plan::common::Place;
use ryo_plan::literal::SqlLiteral;
use ryo_plan::table::Table;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

/// What a program expects of its database.
#[derive(Debug, Clone, Copy, Default)]
pub struct Expected<'a> {
    /// Its tables.
    pub tables: &'a [Table],
    /// Its `sql` literals.
    pub literals: &'a [SqlLiteral],
}

/// A point in which the database is not what the program expects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The declaration or the literal that it is about.
    pub place: Place,
    /// What is wrong, as a sentence.
    pub message: String,
    /// What would put it right, one line each, such as a statement.
    pub hints: Vec<String>,
}

/// The findings of a check, once the database has answered.
pub type Findings<'a> = Pin<Box<dyn Future<Output = Vec<Finding>> + 'a>>;

/// A check of a program against a database.
pub struct DatabaseCheck<D> {
    /// What it checks, in a few words.
    pub name: &'static str,
    /// Runs it.
    pub run: for<'a> fn(Expected<'a>, &'a D) -> Findings<'a>,
}

impl<D: Database> DatabaseCheck<D> {
    /// The check with this name.
    #[must_use]
    pub const fn new(
        name: &'static str,
        run: for<'a> fn(Expected<'a>, &'a D) -> Findings<'a>,
    ) -> DatabaseCheck<D> {
        DatabaseCheck { name, run }
    }
}

impl<D> Clone for DatabaseCheck<D> {
    fn clone(&self) -> DatabaseCheck<D> {
        *self
    }
}

impl<D> Copy for DatabaseCheck<D> {}

impl<D> fmt::Debug for DatabaseCheck<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DatabaseCheck").field(&self.name).finish()
    }
}
