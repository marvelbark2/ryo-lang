//! Checked programs written by hand, for the tests of this crate and of the
//! tasks that read a [`Program`].
//!
//! Each fixture has its sources. The headers are read from them, and the
//! bodies are built node by node along their text, so every span names what
//! it says. Between them the fixtures hold every kind of declaration, node,
//! pattern, type and slot at least once; the test `coverage` checks that.
//!
//! `all` gives the programs as the checker leaves them: slots are empty.
//! `complete` fills them as the later tasks do, through the interface that
//! these use.

mod complete;
mod facts;
mod flow;
mod harbour;
mod leftovers;
#[cfg(test)]
mod manifests;
mod pen;
mod read;
mod reading_room;
#[cfg(test)]
mod rules;

use super::{Program, ProgramBuilder};
use crate::ty::EntryRef;
use ryo_base::SourceDb;
use ryo_sig::Effects;

pub use complete::complete;

/// A program with its sources.
#[derive(Debug)]
pub struct Fixture {
    /// Its name, as in the names of the golden files.
    pub name: &'static str,
    /// The sources that its spans name. The first is the library's part, in
    /// a notation of the fixtures' own.
    pub sources: SourceDb,
    /// The program, as the checker leaves it.
    pub program: Program,
    /// What the library entries it uses can do.
    pub library: Vec<EntryFacts>,
    /// The files in its directory `assets`: the path of each below it, and
    /// what it holds.
    pub assets: &'static [(&'static str, &'static str)],
}

/// What a library entry can do, for a consumer that has no manifest. For a
/// `prelude` entry it is what a caller must assume while the program lacks
/// the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryFacts {
    /// The entry.
    pub entry: EntryRef,
    /// The errors it can throw by itself. What a function given to it does is
    /// not in any of these: the caller names that function, and has it from
    /// there (§9.8, §10.3).
    pub errors: super::ErrorSet,
    /// Its own effects.
    pub effects: Effects,
    /// Whether it can wait by itself.
    pub can_wait: bool,
    /// Whether only a test may call it.
    pub is_test: bool,
}

const LIBRARY: &str = include_str!("fixtures/library.ryo");

/// Computes the slots of any program from what its library does, as
/// [`complete`] does for a fixture.
#[cfg(test)]
pub(crate) fn fill_slots(program: &mut Program, library: &[EntryFacts]) {
    facts::fill(program, library);
}

/// A reading room that lends books: pages, forms, sessions, guards, tables
/// with every kind of relation and rule, jobs, a schedule and events.
#[must_use]
pub fn reading_room() -> Fixture {
    reading_room::build(ProgramBuilder::new())
}

/// The berths of a harbour: a JSON API, sockets, streams, topics, clients,
/// uploads, statements in SQL and programs that it runs.
#[must_use]
pub fn harbour() -> Fixture {
    harbour::build(ProgramBuilder::new())
}

/// A program with errors, and what no sensible program has.
#[must_use]
pub fn leftovers() -> Fixture {
    leftovers::build(ProgramBuilder::new())
}

/// Every fixture.
#[must_use]
pub fn all() -> Vec<Fixture> {
    all_from(&ProgramBuilder::new)
}

/// Every fixture, each built from what `start` gives: a builder whose type
/// table may already hold names and types, so that all ids differ.
#[must_use]
pub fn all_from(start: &dyn Fn() -> ProgramBuilder) -> Vec<Fixture> {
    [reading_room::build, harbour::build, leftovers::build]
        .map(|build| build(start()))
        .into()
}
