//! The passes over the checked program: their list, and what each is given.

use crate::config::Outline;
use crate::deps::LoadedPackage;
use crate::{assets, config, deps, literals, test};
use ryo_base::{Diagnostic, SourceDb};
use ryo_sema::decl::Answers;
use ryo_sema::hir::Program;
use ryo_sema::names::Names;
use ryo_sema::package::PackageFiles;
use ryo_sema::ty::DefId;

/// All passes, the first to run first.
///
/// The list is written once. Whoever owns a pass fills its function and
/// changes nothing here.
pub const PASSES: &[Pass] = &[
    Pass::new("literals", literals::check),
    Pass::new("assets", assets::check),
    Pass::new("the places of env", config::check_env),
    Pass::new("what the program needs of ryo.toml", config::check_needs),
    Pass::new("test doubles", test::doubles::check),
    Pass::new("requests of tests", test::request::check),
    Pass::new("databases of tests", test::db::check),
    Pass::new("what packages may declare", deps::check_declarations),
];

/// A pass over the checked program.
#[derive(Debug, Clone, Copy)]
pub struct Pass {
    /// What it looks at, in a few words.
    pub name: &'static str,
    /// Adds what is wrong to the diagnostics.
    pub run: fn(&View<'_>, &mut Vec<Diagnostic>),
}

impl Pass {
    /// The pass with this name.
    #[must_use]
    pub const fn new(name: &'static str, run: fn(&View<'_>, &mut Vec<Diagnostic>)) -> Pass {
        Pass { name, run }
    }
}

/// What a pass sees.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct View<'a> {
    /// The texts.
    pub sources: &'a SourceDb,
    /// What `ryo.toml` says.
    pub outline: &'a Outline,
    /// The package's files with their trees.
    pub files: &'a PackageFiles,
    /// The packages that it depends on, in their order in the program, which
    /// begins with the package itself.
    pub dependencies: &'a [LoadedPackage],
    /// What each name stands for.
    pub names: &'a Names,
    /// The program.
    pub program: &'a Program,
    /// What is known of types beside the program. A pass is silent about what
    /// an [incomplete](Answers::is_incomplete) declaration lacks.
    pub answers: &'a Answers,
}

impl View<'_> {
    /// Whether a declaration has a syntax error. A pass is silent about it
    /// then.
    #[must_use]
    pub fn unparsed(&self, def: DefId) -> bool {
        self.names.declaration(def).is_some_and(|one| one.unparsed)
    }
}
