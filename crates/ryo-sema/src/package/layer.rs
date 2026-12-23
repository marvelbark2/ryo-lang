//! Where the files of a package come from.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::PathBuf;
use std::{fs, io};

/// Files below one root, each named by its path from there, with `/` between
/// the parts whatever the system writes.
pub trait FileLayer {
    /// The paths of the files, in any order and each once.
    ///
    /// `enter` is asked about every directory before anything in it is, by
    /// its path; one that it refuses is passed over whole, so that a large
    /// directory that nobody wants costs nothing.
    ///
    /// # Errors
    ///
    /// If a directory cannot be read.
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>>;

    /// What a file holds.
    ///
    /// # Errors
    ///
    /// If the file cannot be read; [`io::ErrorKind::NotFound`] if this layer
    /// has none with this path.
    fn read(&self, path: &str) -> io::Result<Vec<u8>>;
}

/// Files in memory: programs of tests, sources that a program carries within
/// itself, and the open buffers of an editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryLayer {
    files: BTreeMap<String, Vec<u8>>,
}

impl MemoryLayer {
    /// A layer without files.
    #[must_use]
    pub fn new() -> MemoryLayer {
        MemoryLayer::default()
    }

    /// Puts a file at a path, in place of the one that is there.
    pub fn insert(&mut self, path: impl Into<String>, bytes: impl Into<Vec<u8>>) {
        self.files.insert(path.into(), bytes.into());
    }

    /// Takes the file at a path away. Says whether there was one.
    pub fn remove(&mut self, path: &str) -> bool {
        self.files.remove(path).is_some()
    }
}

impl<P: Into<String>, B: Into<Vec<u8>>> FromIterator<(P, B)> for MemoryLayer {
    fn from_iter<I: IntoIterator<Item = (P, B)>>(files: I) -> MemoryLayer {
        let mut layer = MemoryLayer::new();
        for (path, bytes) in files {
            layer.insert(path, bytes);
        }
        layer
    }
}

impl FileLayer for MemoryLayer {
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        let mut entered: BTreeMap<&str, bool> = BTreeMap::new();
        let mut listed = Vec::new();
        for path in self.files.keys() {
            // Each directory on the way, from the outermost, until one is
            // refused.
            let mut on_the_way = path.match_indices('/').map(|(at, _)| &path[..at]);
            if on_the_way.all(|one| *entered.entry(one).or_insert_with(|| enter(one))) {
                listed.push(path.clone());
            }
        }
        Ok(listed)
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        let found = self.files.get(path).cloned();
        found.ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

/// A directory on disk.
///
/// A link in it is neither a file nor a directory: following one could leave
/// the package or run in a circle. The root itself may be reached through
/// one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskLayer {
    root: PathBuf,
}

impl DiskLayer {
    /// The files below `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> DiskLayer {
        DiskLayer { root: root.into() }
    }
}

impl FileLayer for DiskLayer {
    /// A name that is no UTF-8 is listed with U+FFFD where it is not, so
    /// that reading it fails: a source file with such a name is an error, and
    /// any other file with one does no harm.
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        let mut listed = Vec::new();
        let mut open = vec![(self.root.clone(), String::new())];
        while let Some((directory, prefix)) = open.pop() {
            for entry in fs::read_dir(&directory)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = format!("{prefix}{}", OsStr::to_string_lossy(&entry.file_name()));
                if kind.is_dir() {
                    if enter(&path) {
                        open.push((entry.path(), path + "/"));
                    }
                } else if kind.is_file() {
                    listed.push(path);
                }
            }
        }
        Ok(listed)
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        fs::read(self.root.join(path))
    }
}

/// One layer over another: a file of the upper one stands in place of the
/// one below with its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayLayer<Over, Below> {
    over: Over,
    below: Below,
}

impl<Over: FileLayer, Below: FileLayer> OverlayLayer<Over, Below> {
    /// `over` laid over `below`.
    #[must_use]
    pub const fn new(over: Over, below: Below) -> OverlayLayer<Over, Below> {
        OverlayLayer { over, below }
    }
}

impl<Over: FileLayer, Below: FileLayer> FileLayer for OverlayLayer<Over, Below> {
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        let mut listed: BTreeSet<String> = self.over.list(enter)?.into_iter().collect();
        listed.extend(self.below.list(enter)?);
        Ok(listed.into_iter().collect())
    }

    fn read(&self, path: &str) -> io::Result<Vec<u8>> {
        match self.over.read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => self.below.read(path),
            read => read,
        }
    }
}
