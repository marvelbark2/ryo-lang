//! The program of a case: the files of its package.

use std::collections::BTreeMap;

/// The `ryo.toml` given to a case whose `package/` has none, without a
/// database. Its exact text is part of the format (see `conformance/README.md`).
pub const DEFAULT_MANIFEST: &str = "\
[package]
name = \"case\"
edition = \"1\"

[app]
origin = \"http://case.test\"
secret = \"conformance-suite-secret-0123456789abcdef\"
";

/// What [`DEFAULT_MANIFEST`] gains when the case needs a database: the
/// driver puts the case's private database in `DATABASE_URL`.
pub const DEFAULT_MANIFEST_DATABASE: &str = "
[database]
url = \"env:DATABASE_URL\"
";

/// The files of a package (§25.1), in memory.
///
/// Paths are relative to the package root, use `/` and are compared by
/// bytes, so iteration order is deterministic. Contents are bytes: a case may
/// hold a source file that is not UTF-8 (§2.1(1)).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    files: BTreeMap<String, Vec<u8>>,
    manifest_supplied: bool,
}

impl Program {
    /// A program of the given files. If there is no `ryo.toml`, the default
    /// manifest is added (with its database section when `database` is set)
    /// and [`Program::manifest_supplied`] is true.
    #[must_use]
    pub fn new(mut files: BTreeMap<String, Vec<u8>>, database: bool) -> Program {
        let manifest_supplied = !files.contains_key("ryo.toml");
        if manifest_supplied {
            let mut text = DEFAULT_MANIFEST.to_owned();
            if database {
                text.push_str(DEFAULT_MANIFEST_DATABASE);
            }
            files.insert("ryo.toml".to_owned(), text.into_bytes());
        }
        Program {
            files,
            manifest_supplied,
        }
    }

    /// Every file, by path.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// The contents of the file at `path`, if there is one.
    #[must_use]
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Whether `ryo.toml` is the default one rather than the case's own.
    #[must_use]
    pub fn manifest_supplied(&self) -> bool {
        self.manifest_supplied
    }
}
