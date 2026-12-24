//! What `git ls-tree -r -l -z --full-tree` says, read as bytes. All of it is
//! made of names that somebody else chose.

use super::contents::{ContentsError, Sum, counts, judge, measure};

/// A file of a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Item {
    /// Its path from the root.
    pub(super) path: String,
    /// The id of its bytes.
    pub(super) id: String,
    pub(super) size: u64,
}

/// What is wrong with a listing.
#[derive(Debug)]
pub(super) enum Bad {
    /// This is not what git writes.
    Form,
    /// The contents are not taken.
    Contents(ContentsError),
}

/// Reads the listing of a commit. The files that count come back in the order
/// of their paths. Every path is one that is taken, and what they hold together
/// is within the limits, if `room` says that there is room for a package at
/// all; if there is none, nothing is held against them.
pub(super) fn read(listing: &[u8], room: bool) -> Result<Vec<Item>, Bad> {
    let mut items = Vec::new();
    let mut refused: Option<ContentsError> = None;
    let mut rest = listing;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == 0).ok_or(Bad::Form)?;
        let line = &rest[..end];
        rest = &rest[end + 1..];
        let tab = line
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or(Bad::Form)?;
        // What is no UTF-8 is refused by the mark that it leaves.
        let path = String::from_utf8_lossy(&line[tab + 1..]).into_owned();
        if !path.split('/').all(counts) {
            continue;
        }
        let about = str::from_utf8(&line[..tab]).map_err(|_| Bad::Form)?;
        let mut parts = about.split(' ').filter(|part| !part.is_empty());
        let mut part = || parts.next().ok_or(Bad::Form);
        let (mode, _kind, id, size) = (part()?, part()?, part()?, part()?);
        if parts.next().is_some() {
            return Err(Bad::Form);
        }
        let why = match mode {
            "100644" | "100755" => {
                let is_id = !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit());
                let size = size.parse().ok().filter(|_| is_id).ok_or(Bad::Form)?;
                let id = id.to_owned();
                items.push(Item { path, id, size });
                continue;
            }
            "120000" => "is a link",
            "160000" => "is a submodule",
            _ => "is neither a file nor a directory",
        };
        // The first one, whatever the order of the listing.
        if !matches!(&refused, Some(ContentsError::Path { path: one, .. }) if *one <= path) {
            let why = why.to_owned();
            refused = Some(ContentsError::Path { path, why });
        }
    }
    if let Some(refused) = refused {
        return Err(Bad::Contents(refused));
    }
    items.sort_by(|a, b| a.path.cmp(&b.path));
    let paths: Vec<String> = items.iter().map(|one| one.path.clone()).collect();
    judge(&paths).map_err(Bad::Contents)?;
    if room {
        measure(&paths).map_err(Bad::Contents)?;
        let mut sum = Sum::default();
        let mut sizes = items.iter().map(|one| one.size);
        sizes
            .try_for_each(|size| sum.add(size))
            .map_err(Bad::Contents)?;
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::super::contents::{MAX_BYTES, MAX_FILES, MAX_PATH};
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";

    fn file(path: &str, size: u64) -> Vec<u8> {
        format!("100644 blob {ID} {size:>7}\t{path}\0").into_bytes()
    }

    fn of(files: &[&str]) -> Vec<u8> {
        files.iter().flat_map(|path| file(path, 3)).collect()
    }

    /// The path that is refused, and why.
    fn refused(listing: &[u8]) -> (String, String) {
        match read(listing, true) {
            Err(Bad::Contents(ContentsError::Path { path, why })) => (path, why),
            other => panic!("{}: {other:?}", String::from_utf8_lossy(listing)),
        }
    }

    #[test]
    fn files_come_in_the_order_of_their_paths() {
        let listing = [
            of(&["forms/b.ryo", "forms-x.ryo"]),
            format!("100755 blob {ID} 12345678\ta b\tc\0").into_bytes(),
        ];
        let listing = listing.concat();
        // A tab is a control character, but it is a part of the path.
        assert_eq!(refused(&listing).0, "a b\tc");
        let read = |listing: &[u8]| read(listing, true).unwrap();
        let items = read(&of(&["forms/b.ryo", "forms-x.ryo"]));
        let paths: Vec<&str> = items.iter().map(|one| one.path.as_str()).collect();
        assert_eq!(paths, ["forms-x.ryo", "forms/b.ryo"]);
        assert_eq!((items[0].id.as_str(), items[0].size), (ID, 3));
        assert!(read(b"").is_empty());
    }

    #[test]
    fn links_and_submodules_are_refused() {
        let link = format!("120000 blob {ID}       4\tb/link\0").into_bytes();
        let module = format!("160000 commit {ID}       -\ta/module\0").into_bytes();
        let both = [link.clone(), of(&["c"]), module].concat();
        let (path, why) = refused(&both);
        assert_eq!(
            (path.as_str(), why.as_str()),
            ("a/module", "is a submodule")
        );
        let (path, why) = refused(&link);
        assert_eq!((path.as_str(), why.as_str()), ("b/link", "is a link"));
        let other = format!("100600 blob {ID} 4\tx\0").into_bytes();
        assert_eq!(refused(&other).0, "x");
        // What does not count may be anything.
        let link = format!("120000 blob {ID} 4\ta/.DS_Store\0").into_bytes();
        assert!(read(&link, true).unwrap().is_empty());
        let link = format!("120000 blob {ID} 4\t.ryo/deps/x\0").into_bytes();
        assert!(read(&link, true).unwrap().is_empty());
    }

    #[test]
    fn hostile_paths_are_refused() {
        for path in [
            "../a",
            "a/../../b",
            "/etc/passwd",
            "a//b",
            "C:/a",
            "a\\..\\b",
            "a\nb",
            ".GIT/config",
            "a.",
            "a ",
            "",
        ] {
            assert_eq!(refused(&of(&["ryo.toml", path])).0, path, "{path:?}");
        }
        refused(&of(&["a", "A"]));
        refused(&of(&["a", "a"]));
        refused(&of(&["a", "a/b"]));
        let mut no_text = format!("100644 blob {ID} 1\ta").into_bytes();
        no_text.extend([0xff, 0]);
        assert_eq!(refused(&no_text).1, "is no UTF-8");
    }

    #[test]
    fn a_listing_of_another_form_is_not_guessed_at() {
        let whole = file("a", 1);
        for listing in [
            &whole[..whole.len() - 1],
            b"\0",
            b"a\0",
            b"100644 blob\ta\0",
            b"\ta\0",
            b"100644 blob 01 -\ta\0",
            b"100644 blob 01 -1\ta\0",
            b"100644 blob 01 99999999999999999999\ta\0",
            b"100644 blob 01 1 1\ta\0",
            b"100644 blob x 1\ta\0",
            b"100644 blob \xff 1\ta\0",
        ] {
            let read = read(listing, true);
            assert!(matches!(read, Err(Bad::Form)), "{listing:?}: {read:?}");
        }
    }

    #[test]
    fn sizes_are_judged_before_anything_is_read() {
        let limited = |listing: &[u8]| match read(listing, true) {
            Err(Bad::Contents(ContentsError::Limit(_))) => {
                assert!(read(listing, false).is_ok());
                true
            }
            Ok(_) => false,
            Err(other) => panic!("{other:?}"),
        };
        assert!(!limited(&file("a", MAX_BYTES)));
        assert!(limited(&file("a", MAX_BYTES + 1)));
        assert!(limited(&[file("a", MAX_BYTES), file("b", 1)].concat()));
        assert!(limited(
            &[file("a", u64::MAX), file("b", u64::MAX)].concat()
        ));
        assert!(!limited(&file(&"a".repeat(MAX_PATH), 1)));
        assert!(limited(&file(&"a".repeat(MAX_PATH + 1), 1)));
        let many = |count: usize| -> Vec<u8> {
            (0..count)
                .flat_map(|nth| file(&nth.to_string(), 0))
                .collect()
        };
        assert!(!limited(&many(MAX_FILES)));
        assert!(limited(&many(MAX_FILES + 1)));
    }
}
