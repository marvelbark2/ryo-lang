//! The sections of an image.

use core::fmt;

/// A part of an image. The numbers are part of the format.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Section {
    /// The names of the source files.
    Files = 1,
    /// The types.
    Types = 2,
    /// The functions.
    Functions = 3,
    /// The constants.
    Constants = 4,
    /// The top-level `let`s.
    Lets = 5,
    /// The contexts.
    Contexts = 6,
    /// The natives that the code calls.
    Natives = 7,
    /// The patterns of `re` literals.
    Patterns = 8,
    /// The plans.
    Plans = 9,
    /// What the program offers: routes, jobs, flags. Bytes that this crate's
    /// `image` does not look into, as are those of the rest.
    Surface = 10,
    /// The stored tables.
    Tables = 11,
    /// The `sql` literals.
    Sql = 12,
    /// The assets.
    Assets = 13,
}

impl Section {
    /// All of them, in the order in which a file has them.
    pub const ALL: [Section; 13] = [
        Section::Files,
        Section::Types,
        Section::Functions,
        Section::Constants,
        Section::Lets,
        Section::Contexts,
        Section::Natives,
        Section::Patterns,
        Section::Plans,
        Section::Surface,
        Section::Tables,
        Section::Sql,
        Section::Assets,
    ];

    /// The section of a number.
    pub fn from_number(n: u32) -> Option<Section> {
        Section::ALL.into_iter().find(|s| *s as u32 == n)
    }

    /// Its name, for messages.
    pub const fn name(self) -> &'static str {
        match self {
            Section::Files => "files",
            Section::Types => "types",
            Section::Functions => "functions",
            Section::Constants => "constants",
            Section::Lets => "lets",
            Section::Contexts => "contexts",
            Section::Natives => "natives",
            Section::Patterns => "patterns",
            Section::Plans => "plans",
            Section::Surface => "surface",
            Section::Tables => "tables",
            Section::Sql => "sql",
            Section::Assets => "assets",
        }
    }
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
