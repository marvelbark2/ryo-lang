//! What a package holds: which files count, which paths are taken, how much
//! it may be, and the hash of it all (§25.5(2)). The rule is an interim one,
//! and it is the same for every kind of dependency.
//!
//! - **All files count but those of a few tools** ([`LEFT_OUT`]). So the hash
//!   says something of the assets and the migrations too, and nobody has to
//!   know what `ryo.toml` says to compute it.
//! - **A path is refused if some system is known to change it**, to mix it up
//!   with another one or to lead elsewhere with it ([`judge`]): a hash that is
//!   right on one machine and cannot be on another would be no use in a file
//!   that is shared. The list is not whole. Windows has names that it takes for
//!   devices, and some disks take two ways to write `é` for one name. A fetched
//!   package with such files fails there when it is stored, for what was
//!   written is read back and hashed.
//! - **The files are read once** ([`read`]). What is hashed is what
//!   everybody gets who asks for one of them later, whatever happens on the
//!   disk by then.
//!
//! Rejected: *the hash of git's tree*, which a directory does not have, and
//! which is SHA-1; *an archive of the files*, whose form would have to be
//! fixed to the byte; *only the source files*, for a library serves its
//! assets as well.

use super::sha256::{Digest, Sha256, sha256};
use crate::check::{FileLayer, MemoryLayer};
use std::cell::Cell;
use std::{error, fmt, io};

/// The most files that a package may hold.
pub const MAX_FILES: usize = 10_000;

/// The most bytes that the files of a package may hold together: 64 MiB.
pub const MAX_BYTES: u64 = 64 << 20;

/// The most bytes that the path of a file may have, from the root of its
/// package.
pub const MAX_PATH: usize = 1024;

/// The names that do not count, be it a file or a directory, at any depth.
pub const LEFT_OUT: [&str; 3] = [".git", ".ryo", ".DS_Store"];

/// The files of a package, and their hash.
#[derive(Debug)]
pub(super) struct Contents {
    pub(super) files: MemoryLayer,
    /// Their paths, in the order of the hash.
    pub(super) paths: Vec<String>,
    pub(super) hash: Digest,
}

/// Why the contents of a package are not taken.
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentsError {
    /// A path that not every system can hold, or not next to another one.
    Path {
        /// The path, from the root of the package.
        path: String,
        /// What is wrong with it, as the rest of a sentence about it.
        why: String,
    },
    /// There are too many files, too many bytes, or a path is too long. The
    /// text is a whole sentence without its end.
    Limit(String),
    /// The files cannot be listed, or one of them cannot be read.
    Read {
        /// Its path, unless it is about the list.
        path: Option<String>,
        /// Why.
        error: io::Error,
    },
}

impl fmt::Display for ContentsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // It may hold anything.
            ContentsError::Path { path, why } => write!(f, "`{}` {why}", path.escape_debug()),
            ContentsError::Limit(what) => f.write_str(what),
            ContentsError::Read { path: None, error } => {
                write!(f, "its files cannot be listed: {error}")
            }
            ContentsError::Read {
                path: Some(path),
                error,
            } => write!(f, "`{path}` cannot be read: {error}"),
        }
    }
}

impl error::Error for ContentsError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            ContentsError::Read { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// The hash of a package's contents, as `ryo.lock` has it behind `sha256:`.
///
/// It is the SHA-256 of one line for each file: the SHA-256 of its bytes, two
/// blanks, its path and a line feed. The lines are sorted by the bytes of the
/// path. Files and directories that belong to a tool, `.git`, `.ryo` and
/// `.DS_Store`, do not count.
///
/// ```
/// use ryo_driver::check::MemoryLayer;
/// use ryo_driver::deps::contents_hash;
///
/// let mut package: MemoryLayer = [("a.ryo", "fn a() {}\n")].into_iter().collect();
/// let hash = contents_hash(&package).unwrap();
/// package.insert(".git/HEAD", "ref: refs/heads/main\n");
/// assert_eq!(contents_hash(&package).unwrap(), hash);
/// package.insert("b.ryo", "");
/// assert_ne!(contents_hash(&package).unwrap(), hash);
/// ```
///
/// # Errors
///
/// If a path is not taken, if it is too much, or if something cannot be read.
pub fn contents_hash(package: &dyn FileLayer) -> Result<Digest, ContentsError> {
    let paths = list(package)?;
    read(package, paths, &|_| None).map(|contents| contents.hash)
}

/// Whether what has this name counts, and what is in it if it is a directory.
pub(super) fn counts(name: &str) -> bool {
    !LEFT_OUT.contains(&name)
}

/// The paths of the files that count, sorted, each of which is taken.
pub(super) fn list(package: &dyn FileLayer) -> Result<Vec<String>, ContentsError> {
    let last_counts = |path: &str| counts(path.rsplit('/').next().unwrap_or(path));
    let listed = package.list(&mut |directory| last_counts(directory));
    let mut paths = listed.map_err(|error| ContentsError::Read { path: None, error })?;
    paths.retain(|path| last_counts(path));
    paths.sort_unstable();
    judge(&paths)?;
    Ok(paths)
}

/// Judges the paths of a package, which are sorted.
pub(super) fn judge(paths: &[String]) -> Result<(), ContentsError> {
    let refused = |path: &str, why: &str| ContentsError::Path {
        path: path.to_owned(),
        why: why.to_owned(),
    };
    for path in paths {
        judge_one(path).map_err(|why| refused(path, why))?;
    }
    // Two that differ only in case are one text here. `/` is the first of all
    // characters here, so that what is below a directory follows right behind
    // the file that has its name, and so that all that is below it stands
    // together, however each path writes the name.
    let fold = |one: char| match one {
        '/' => "\0".to_owned(),
        // Upper case first: `ſ` and `s` have one, and so have `ς` and `σ`.
        one => one.to_uppercase().flat_map(char::to_lowercase).collect(),
    };
    let folded = paths
        .iter()
        .map(|path| (path.chars().map(fold).collect(), path));
    let mut folded: Vec<(String, &String)> = folded.collect();
    folded.sort_unstable();
    for two in folded.windows(2) {
        let [(first, a), (second, b)] = two else {
            continue;
        };
        let why = match second.strip_prefix(first.as_str()) {
            Some("") if a == b => "is listed twice".to_owned(),
            Some("") => format!("differs only in case from `{}`", a.escape_debug()),
            Some(rest) if rest.starts_with('\0') => format!(
                "is in a directory whose name is that of the file `{}`",
                a.escape_debug()
            ),
            _ => match other_case((first, a), (second, b)) {
                Some(directory) => format!(
                    "is in a directory whose name differs only in case from `{}`",
                    directory.escape_debug()
                ),
                None => continue,
            },
        };
        return Err(refused(b, &why));
    }
    Ok(())
}

/// The first directory on the way to `a` that `b` writes in another case, if
/// there is one. Each path comes with what it is as one text whatever its
/// case. The two are not one path, and neither is a directory of the other.
fn other_case<'a>((first, a): (&str, &'a str), (second, b): (&str, &str)) -> Option<&'a str> {
    let mut end = 0;
    let same = first.split('\0').zip(second.split('\0'));
    let written = a.split('/').zip(b.split('/'));
    for ((first, second), (in_a, in_b)) in same.zip(written) {
        if first != second {
            return None;
        }
        end += in_a.len();
        if in_a != in_b {
            return Some(&a[..end]);
        }
        // The `/` behind it.
        end += 1;
    }
    None
}

fn judge_one(path: &str) -> Result<(), &'static str> {
    if path.contains(char::REPLACEMENT_CHARACTER) {
        return Err("is no UTF-8");
    }
    if path.contains(char::is_control) {
        return Err("holds a control character");
    }
    if path.contains(['\\', ':']) {
        return Err(r"holds a `\` or a `:`");
    }
    for part in path.split('/') {
        if ["", ".", ".."].contains(&part) {
            return Err("has an empty part, or one that is `.` or `..`");
        }
        if part.ends_with(['.', ' ']) {
            return Err("has a part with a dot or a blank at its end");
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err("has a part that is `.git` in other letters");
        }
    }
    Ok(())
}

/// Holds the number of files and the length of their paths against the limits.
pub(super) fn measure(paths: &[String]) -> Result<(), ContentsError> {
    if paths.len() > MAX_FILES {
        let files = paths.len();
        return Err(ContentsError::Limit(format!(
            "it holds {files} files, and {MAX_FILES} are the most"
        )));
    }
    match paths.iter().find(|path| path.len() > MAX_PATH) {
        None => Ok(()),
        Some(path) => {
            let start: String = path.chars().take(40).collect();
            let long = path.len();
            Err(ContentsError::Limit(format!(
                "the path of a file in it, `{start}…`, has {long} bytes, and {MAX_PATH} are the \
                 most"
            )))
        }
    }
}

/// Adds sizes up as long as they stay below the limit.
#[derive(Debug, Default)]
pub(super) struct Sum(u64);

impl Sum {
    pub(super) fn add(&mut self, bytes: u64) -> Result<(), ContentsError> {
        self.0 = self.0.saturating_add(bytes);
        if self.0 > MAX_BYTES {
            return Err(ContentsError::Limit(format!(
                "its files hold more than {MAX_BYTES} bytes, which are the most"
            )));
        }
        Ok(())
    }
}

/// Reads the files with these paths, which [`list`] gave.
///
/// `size` says how long a file is before it is read, if that is known, so that
/// a very large one is not read at all.
pub(super) fn read(
    package: &dyn FileLayer,
    paths: Vec<String>,
    size: &dyn Fn(&str) -> Option<u64>,
) -> Result<Contents, ContentsError> {
    measure(&paths)?;
    let mut sum = Sum::default();
    paths
        .iter()
        .filter_map(|path| size(path))
        .try_for_each(|bytes| sum.add(bytes))?;

    let mut sum = Sum::default();
    let mut files = MemoryLayer::new();
    let mut lines = Lines::default();
    for path in &paths {
        let bytes = package.read(path).map_err(|error| ContentsError::Read {
            path: Some(path.clone()),
            error,
        })?;
        sum.add(bytes.len() as u64)?;
        lines.add(path, &bytes);
        files.insert(path.clone(), bytes);
    }
    let hash = lines.finish();
    Ok(Contents { files, paths, hash })
}

/// The lines that are hashed. The files come in the order of their paths.
#[derive(Default)]
pub(super) struct Lines(Sha256);

impl Lines {
    pub(super) fn add(&mut self, path: &str, bytes: &[u8]) {
        self.0
            .update(format!("{}  {path}\n", sha256(bytes)).as_bytes());
    }

    pub(super) fn finish(self) -> Digest {
        self.0.finish()
    }
}

/// The files below one directory of a layer. Of the others nothing is asked
/// but what leads there.
pub(super) struct Below<'a> {
    layer: &'a dyn FileLayer,
    directory: &'a str,
    seen: Cell<bool>,
}

impl<'a> Below<'a> {
    /// What is below `directory`, whose path has no `.` or `..` in it.
    pub(super) fn new(layer: &'a dyn FileLayer, directory: &'a str) -> Below<'a> {
        Below {
            layer,
            directory,
            seen: Cell::new(false),
        }
    }

    /// Whether there is such a directory, as far as the last list showed.
    pub(super) fn is_there(&self) -> bool {
        self.seen.get()
    }
}

impl FileLayer for Below<'_> {
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        let inside = format!("{}/", self.directory);
        self.seen.set(false);
        let mut listed = self
            .layer
            .list(&mut |path| match path.strip_prefix(&inside) {
                Some(below) => enter(below),
                None if path == self.directory => {
                    self.seen.set(true);
                    true
                }
                None => inside
                    .strip_prefix(path)
                    .is_some_and(|rest| rest.starts_with('/')),
            })?;
        listed.retain_mut(|path| match path.strip_prefix(&inside) {
            Some(below) => {
                *path = below.to_owned();
                true
            }
            None => false,
        });
        Ok(listed)
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        self.layer.read(&format!("{}/{path}", self.directory))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::DiskLayer;
    use std::fs;

    fn layer(files: &[(&str, &str)]) -> MemoryLayer {
        files.iter().copied().collect()
    }

    /// The example that the rule comes with.
    #[test]
    fn the_example_has_its_hash() {
        let package = layer(&[
            (".git/HEAD", "ref: refs/heads/main\n"),
            ("forms/b.ryo", ""),
            ("forms-x.ryo", "fn x() -> int { 1 }\r\n"),
            (
                "ryo.toml",
                "[package]\nname = \"ui\"\nedition = \"1\"\nkind = \"lib\"\n",
            ),
        ]);
        assert_eq!(
            contents_hash(&package).unwrap().to_string(),
            "28d3fb7f30846baa6fe0411b7a6b8bfeb9137e3e058074d29d5b53ccb5162ee1"
        );
        let listed = list(&package).unwrap();
        assert_eq!(listed, ["forms-x.ryo", "forms/b.ryo", "ryo.toml"]);
    }

    #[test]
    fn what_tools_leave_behind_does_not_count() {
        let bare = contents_hash(&layer(&[("a/b.ryo", "x")])).unwrap();
        let mut full = layer(&[("a/b.ryo", "x")]);
        for path in [
            ".git",
            "a/.git",
            ".ryo/deps/x",
            "a/.ryo/y",
            ".DS_Store",
            "a/.DS_Store",
            "c/.git/HEAD",
            // Not even judged.
            ".git/refs/a:b",
            ".ryo/A",
            ".ryo/a",
        ] {
            full.insert(path, "z");
        }
        assert_eq!(contents_hash(&full).unwrap(), bare);
        for path in [
            ".gitignore",
            "git",
            ".ryo.toml",
            ".ds_store",
            "ryo.lock",
            "a/.RYO",
        ] {
            let mut more = full.clone();
            more.insert(path, "z");
            assert_ne!(contents_hash(&more).unwrap(), bare, "{path}");
        }
    }

    #[test]
    fn a_path_that_not_every_system_holds_is_refused() {
        for path in [
            "a\u{fffd}",
            "a\nb",
            "a\u{7f}",
            "a\u{85}b",
            "a\0b",
            "a\\b",
            "a:b",
            "",
            "a//b",
            "/a",
            "a/",
            ".",
            "..",
            "./a",
            "a/../b",
            "a.",
            "a./b",
            "a ",
            "a /b",
            ".GIT/a",
            "a/.Git",
            ".giT",
        ] {
            let refused = list(&layer(&[("ryo.toml", ""), (path, "")]));
            assert!(
                matches!(&refused, Err(ContentsError::Path { path: of, .. }) if of == path),
                "{path:?}: {refused:?}"
            );
        }
        for path in [
            "ä ö.ryo",
            ".a",
            "...a",
            "a..b",
            " a",
            "-a",
            "a b/c",
            ".gitt",
            "con",
            "a*?",
        ] {
            let taken = list(&layer(&[("ryo.toml", ""), (path, "")]));
            assert_eq!(taken.unwrap().len(), 2, "{path}");
        }
    }

    #[test]
    fn two_paths_differ_in_more_than_case() {
        for two in [
            ["a.ryo", "A.ryo"],
            ["a/b/c", "a/B/c"],
            ["a", "A/b"],
            ["x/a", "x/A/b/c"],
            ["ä", "Ä"],
            ["straße", "STRASSE"],
            ["σ", "ς"],
            ["ſ", "s"],
            // No directory holds both.
            ["a", "a/b"],
            // Neither do two directories with names that differ only so.
            ["A/x", "a/y"],
            ["a/x", "A/y/z"],
            ["q/A/x", "q/a/y"],
            ["q/a/b/x", "q/a/B/y/z"],
            ["ß/x", "SS/y"],
        ] {
            // Something that sorts between them as text.
            for more in [&[][..], &["a-", "a!", "a!/z", "x/a-b", "q-", "q/a-/x"]] {
                let mut package = layer(&[(two[0], ""), (two[1], "")]);
                more.iter().for_each(|path| package.insert(*path, ""));
                let refused = list(&package);
                assert!(
                    matches!(refused, Err(ContentsError::Path { .. })),
                    "{two:?}: {refused:?}"
                );
            }
        }
        for two in [
            ["a", "ab"],
            ["a/b", "a-/b"],
            ["a/b", "ab"],
            ["a/b", "b/A"],
            ["a", "ä"],
            ["a/x", "a/y"],
            ["a/X", "a/y"],
            ["A/x", "Ab/x"],
            ["q/A/x", "p/a/y"],
            ["q/A", "q/ab/A"],
        ] {
            list(&layer(&[(two[0], ""), (two[1], "")])).unwrap();
        }
    }

    /// Every directory of every path is looked at, whatever stands between
    /// the two that clash.
    #[test]
    fn a_directory_has_one_way_to_be_written() {
        let of = |paths: &[&str]| {
            let mut paths: Vec<String> = paths.iter().map(|path| (*path).to_owned()).collect();
            paths.sort_unstable();
            match judge(&paths) {
                Ok(()) => None,
                Err(ContentsError::Path { path, why }) => Some(format!("{path} {why}")),
                Err(other) => panic!("{other}"),
            }
        };
        let why = "is in a directory whose name differs only in case from";
        assert_eq!(of(&["A/x", "a/y"]), Some(format!("a/y {why} `A`")));
        assert_eq!(of(&["Q/x/m", "Q/X/n"]), Some(format!("Q/X/n {why} `Q/x`")));
        // What lies between them agrees with the one or with the other.
        let many = ["a/b/1", "a/b/2", "a/b/c/3", "a/B/c/4", "a/b/d/5", "a/e"];
        assert_eq!(of(&many), Some(format!("a/B/c/4 {why} `a/b`")));
        // A character can become two, and the place in the path stays right.
        assert_eq!(of(&["ß/Ü/x", "ß/ü/y"]), Some(format!("ß/ü/y {why} `ß/Ü`")));
        assert_eq!(of(&["a/b/1", "a/b/2", "a/c/1", "b/b/1"]), None);
        assert_eq!(of(&["a", "a"]), Some("a is listed twice".to_owned()));
    }

    #[test]
    fn a_package_ends_somewhere() {
        let limited = |files: &[(String, usize)]| {
            let files = files
                .iter()
                .map(|(path, bytes)| (path.clone(), vec![0; *bytes]));
            let package: MemoryLayer = files.collect();
            match contents_hash(&package) {
                Ok(_) => false,
                Err(ContentsError::Limit(_)) => true,
                Err(other) => panic!("{other}"),
            }
        };
        let many = |count: usize| -> Vec<(String, usize)> {
            (0..count).map(|nth| (format!("{nth}"), 0)).collect()
        };
        assert!(!limited(&many(MAX_FILES)));
        assert!(limited(&many(MAX_FILES + 1)));
        assert!(!limited(&[("a".repeat(MAX_PATH), 0)]));
        assert!(limited(&[("a".repeat(MAX_PATH + 1), 0)]));
        // Bytes, not characters.
        assert!(limited(&[("ä".repeat(MAX_PATH / 2 + 1), 0)]));
        let half = usize::try_from(MAX_BYTES / 2).unwrap();
        assert!(!limited(&[("a".to_owned(), half), ("b".to_owned(), half)]));
        assert!(limited(&[
            ("a".to_owned(), half),
            ("b".to_owned(), half + 1)
        ]));
        // A path that is refused comes first.
        let mut both = layer(&[("a:b", "")]);
        both.insert("a".repeat(MAX_PATH + 1), "");
        let refused = contents_hash(&both);
        assert!(
            matches!(refused, Err(ContentsError::Path { .. })),
            "{refused:?}"
        );
    }

    /// If its size is known, what is too large is not read.
    #[test]
    fn a_size_that_is_known_saves_the_reading() {
        struct Unreadable;
        impl FileLayer for Unreadable {
            fn list(&self, _: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
                Ok(vec!["a".to_owned(), "b".to_owned()])
            }
            fn read(&self, path: &str) -> io::Result<Vec<u8>> {
                Err(io::Error::other(path.to_owned()))
            }
        }
        let paths = list(&Unreadable).unwrap();
        let refused = read(&Unreadable, paths.clone(), &|_| Some(MAX_BYTES / 2 + 1));
        assert!(
            matches!(refused, Err(ContentsError::Limit(_))),
            "{refused:?}"
        );
        let refused = read(&Unreadable, paths, &|_| Some(1));
        assert!(
            matches!(refused, Err(ContentsError::Read { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn a_directory_of_a_layer_is_a_layer() {
        let package = layer(&[
            ("ryo.toml", "outer"),
            ("vendor/ui/ryo.toml", "inner"),
            ("vendor/ui/a/b.ryo", ""),
            ("vendor/ui-kit/c.ryo", ""),
            ("vendor/d.ryo", ""),
            ("vend/ui/e.ryo", ""),
            ("file", ""),
        ]);
        /// Notes which directories are entered.
        struct Noted<'a>(&'a MemoryLayer, std::cell::RefCell<Vec<String>>);
        impl FileLayer for Noted<'_> {
            fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
                self.0.list(&mut |path| {
                    let entered = enter(path);
                    if entered {
                        self.1.borrow_mut().push(path.to_owned());
                    }
                    entered
                })
            }
            fn read(&self, path: &str) -> io::Result<Vec<u8>> {
                self.0.read(path)
            }
        }
        let noted = Noted(&package, Default::default());
        let below = Below::new(&noted, "vendor/ui");
        assert_eq!(list(&below).unwrap(), ["a/b.ryo", "ryo.toml"]);
        assert!(below.is_there());
        assert_eq!(below.read("ryo.toml").unwrap(), b"inner");
        assert_eq!(*noted.1.borrow(), ["vendor", "vendor/ui", "vendor/ui/a"]);
        for nothing in [
            "vendor/u",
            "vendor/ui/a/c",
            "elsewhere",
            "file",
            "vendor/d.ryo",
        ] {
            let below = Below::new(&package, nothing);
            assert!(list(&below).unwrap().is_empty(), "{nothing}");
            assert!(!below.is_there(), "{nothing}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_and_names_that_are_no_text_on_a_disk() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        fs::write(root.join("a.ryo"), "x").unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        let bare = contents_hash(&DiskLayer::new(root)).unwrap();
        assert_eq!(bare, contents_hash(&layer(&[("a.ryo", "x")])).unwrap());
        std::os::unix::fs::symlink("a.ryo", root.join("b.ryo")).unwrap();
        std::os::unix::fs::symlink("/", root.join("all")).unwrap();
        assert_eq!(contents_hash(&DiskLayer::new(root)).unwrap(), bare);
        // Not every system takes such a name.
        if fs::write(root.join(OsStr::from_bytes(b"a\xff")), "").is_ok() {
            let refused = contents_hash(&DiskLayer::new(root));
            assert!(
                matches!(refused, Err(ContentsError::Path { .. })),
                "{refused:?}"
            );
        }
    }
}
