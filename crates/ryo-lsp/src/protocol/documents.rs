//! The documents that the editor has open.
//!
//! A document is known by the path of its file, however its URI is spelled.
//! One whose URI names no file is known by the URI. It has no package, so no
//! check sees it; the requests about its text work like any other (an interim
//! reading).

use super::uri;
use std::collections::BTreeMap;
use std::sync::Arc;

/// An open document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Document {
    /// The URI that it was last opened with.
    pub(crate) uri: String,
    /// All of it, a byte order mark included.
    pub(crate) text: Arc<str>,
    /// Which text of it this is.
    pub(crate) stamp: Stamp,
}

/// Which text of a document one is. Editors count the versions of a document
/// from the beginning when they open it again, so a version alone says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    /// Which `didOpen` it was, of all that came.
    pub(crate) opened: u64,
    /// The number that the editor gave it.
    pub(crate) version: i64,
}

/// All open documents.
#[derive(Debug, Default)]
pub(crate) struct Documents {
    /// Those with a file, by their paths.
    files: BTreeMap<String, Document>,
    /// The others, by their URIs.
    others: BTreeMap<String, Document>,
    opened: u64,
}

/// The path of the file that a document is.
fn path(uri: &str) -> Option<String> {
    // The root is a directory, whatever else it may be called.
    uri::path(uri).filter(|path| path != "/")
}

impl Documents {
    /// Opens a document, in place of the one that is open. Gives its path.
    pub(crate) fn open(&mut self, uri: String, version: i64, text: String) -> Option<String> {
        self.opened += 1;
        let path = path(&uri);
        let (all, name) = match &path {
            Some(path) => (&mut self.files, path.clone()),
            None => (&mut self.others, uri.clone()),
        };
        let stamp = Stamp {
            opened: self.opened,
            version,
        };
        let text = text.into();
        all.insert(name, Document { uri, text, stamp });
        path
    }

    /// Gives a document another version, and another text if there is one.
    /// Gives its path; `None` if it has none or is not open.
    pub(crate) fn change(
        &mut self,
        uri: &str,
        version: i64,
        text: Option<String>,
    ) -> Option<String> {
        let path = path(uri);
        let document = match &path {
            Some(path) => self.files.get_mut(path),
            None => self.others.get_mut(uri),
        }?;
        document.stamp.version = version;
        if let Some(text) = text {
            document.text = text.into();
        }
        path
    }

    /// Closes a document. Gives its path; `None` if it has none or was not
    /// open.
    pub(crate) fn close(&mut self, uri: &str) -> Option<String> {
        let path = path(uri);
        match &path {
            Some(path) => self.files.remove(path),
            None => self.others.remove(uri),
        }?;
        path
    }

    /// The document that a URI names, if it is open.
    pub(crate) fn get(&self, uri: &str) -> Option<&Document> {
        match path(uri) {
            Some(path) => self.files.get(&path),
            None => self.others.get(uri),
        }
    }

    /// The document whose text is a source of Ryo, by its URI: its path ends in
    /// `.ryo`, or it has none (an interim reading).
    pub(crate) fn source(&self, uri: &str) -> Option<&Document> {
        let document = self.get(uri)?;
        let source = path(uri).is_none_or(|path| path.ends_with(".ryo"));
        source.then_some(document)
    }

    /// The document at a path.
    pub(crate) fn at(&self, path: &str) -> Option<&Document> {
        self.files.get(path)
    }

    /// The documents with a file, and their paths, by which they are sorted.
    pub(crate) fn files(&self) -> impl Iterator<Item = (&str, &Document)> {
        self.files.iter().map(|(path, one)| (path.as_str(), one))
    }
}

#[cfg(test)]
mod tests {
    use super::Documents;

    fn open(documents: &mut Documents, uri: &str, version: i64, text: &str) -> Option<String> {
        documents.open(uri.to_owned(), version, text.to_owned())
    }

    #[test]
    fn a_document_is_known_by_its_path() {
        let mut documents = Documents::default();
        let path = open(&mut documents, "file:///w/a%20b.ryo", 1, "one");
        assert_eq!(path.as_deref(), Some("/w/a b.ryo"));
        let same = "file://localhost/w/x/../a b.ryo";
        assert_eq!(&*documents.get(same).unwrap().text, "one");
        let path = documents.change(same, 7, Some("two".to_owned()));
        assert_eq!(path.as_deref(), Some("/w/a b.ryo"));
        let document = documents.at("/w/a b.ryo").unwrap();
        // The URI is that of the last `didOpen`.
        assert_eq!(document.uri, "file:///w/a%20b.ryo");
        assert_eq!((&*document.text, document.stamp.version), ("two", 7));
        assert_eq!(documents.close(same).as_deref(), Some("/w/a b.ryo"));
        assert_eq!(documents.files().count(), 0);
    }

    #[test]
    fn a_second_open_replaces_the_text() {
        let mut documents = Documents::default();
        open(&mut documents, "file:///w/a.ryo", 3, "one");
        let first = documents.at("/w/a.ryo").unwrap().stamp;
        open(&mut documents, "file:/w/a.ryo", 3, "two");
        assert_eq!(documents.files().count(), 1);
        let document = documents.at("/w/a.ryo").unwrap();
        assert_eq!((&*document.uri, &*document.text), ("file:/w/a.ryo", "two"));
        // The same number, and yet not the same text.
        assert_ne!(document.stamp, first);
    }

    #[test]
    fn what_is_not_open_is_neither_changed_nor_closed() {
        let mut documents = Documents::default();
        for uri in ["file:///w/a.ryo", "untitled:a"] {
            assert_eq!(documents.change(uri, 1, Some(String::new())), None);
            assert_eq!(documents.close(uri), None);
            assert!(documents.get(uri).is_none());
        }
    }

    #[test]
    fn a_change_without_a_text_keeps_the_old_one() {
        let mut documents = Documents::default();
        open(&mut documents, "file:///w/a.ryo", 1, "one");
        documents.change("file:///w/a.ryo", 2, None);
        let document = documents.at("/w/a.ryo").unwrap();
        assert_eq!((&*document.text, document.stamp.version), ("one", 2));
    }

    #[test]
    fn a_document_without_a_file_is_known_by_its_uri() {
        let mut documents = Documents::default();
        for uri in [
            "untitled:a",
            "file://elsewhere/a.ryo",
            "file:///w/%00.ryo",
            "file:///",
        ] {
            assert_eq!(open(&mut documents, uri, 1, uri), None);
            assert_eq!(&*documents.get(uri).unwrap().text, uri);
            // It has no name that could say that it is no source.
            assert!(documents.source(uri).is_some());
            assert_eq!(documents.change(uri, 2, Some("two".to_owned())), None);
            assert_eq!(&*documents.get(uri).unwrap().text, "two");
            assert_eq!(documents.close(uri), None);
            assert!(documents.get(uri).is_none());
        }
        assert_eq!(documents.files().count(), 0);
    }

    #[test]
    fn only_a_file_with_the_ending_is_a_source() {
        let mut documents = Documents::default();
        for (name, source) in [
            ("a.ryo", true),
            ("%61.%72yo", true),
            ("ryo.toml", false),
            ("a.RYO", false),
            ("a.ryo.txt", false),
            ("ryo", false),
        ] {
            let uri = format!("file:///w/{name}");
            open(&mut documents, &uri, 1, "");
            assert_eq!(documents.source(&uri).is_some(), source, "{name}");
        }
    }
}
