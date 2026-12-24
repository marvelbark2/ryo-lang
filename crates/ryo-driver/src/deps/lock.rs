//! `ryo.lock`: what each package of an application was when `ryo deps` looked
//! at it last (§25.5(2)). The form of the file is an interim one.
//!
//! It is read strictly. Whatever is in it that nobody can have written with
//! this version makes all of it useless: a key that is not known may say
//! something about the entry that has to be heeded. It is never taken for a
//! file that is not there, for then `ryo deps` would resolve everything anew,
//! and a mistake in one line would silently move every version.
//!
//! It is written whole, from the entries alone, and always in the same way. So
//! two people who resolve the same packages have the same bytes.

use super::sha256::Digest;
use super::source::{self, Pin, Source};
use ryo_base::{Diagnostic, FileId, Span, TextRange, codes};
use ryo_syntax::kinds::SyntaxKind;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::ops::Range;
use toml::Spanned;

/// The file of the lock, in the root of the application.
pub const LOCK_FILE: &str = "ryo.lock";

/// The version of its form.
const VERSION: i64 = 1;

const HEAD: &str = "# Written by `ryo deps`. Commit it, and do not edit it.\n";

/// What to do about a file that cannot be used.
const MEND: &str = "mend the file, as with the last version that was committed; or delete it, and \
     `ryo deps` resolves every dependency anew";

/// A package that was resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    /// Its own name.
    pub(super) name: String,
    pub(super) source: Source,
    /// The commit, if it is fetched.
    pub(super) revision: Option<String>,
    pub(super) hash: Digest,
}

/// The entries, sorted by name. No two have one name or one source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Lock {
    entries: Vec<Entry>,
}

impl Lock {
    /// The lock with these entries, no two of which have one name.
    pub(super) fn of(mut entries: Vec<Entry>) -> Lock {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Lock { entries }
    }

    pub(super) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(super) fn of_source(&self, source: &Source) -> Option<&Entry> {
        self.entries.iter().find(|one| one.source == *source)
    }

    pub(super) fn named(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|one| one.name == name)
    }

    /// The text of the file.
    pub(super) fn write(&self) -> String {
        let mut text = format!("{HEAD}version = {VERSION}\n");
        for one in &self.entries {
            text += "\n[[package]]\n";
            let mut line = |key: &str, value: &str| {
                // A path may hold anything but control characters, `\` and
                // `:`; the others have fewer characters still.
                let value = value.replace('"', "\\\"");
                writeln!(text, "{key} = \"{value}\"").expect("a string takes it");
            };
            line("name", &one.name);
            match &one.source {
                Source::Git { address, pin } => {
                    line("git", address);
                    match pin {
                        Pin::Tag(tag) => line("tag", tag),
                        Pin::Rev(rev) => line("rev", rev),
                    }
                }
                Source::Path(path) => line("path", path),
            }
            if let Some(revision) = &one.revision {
                line("revision", revision);
            }
            line("hash", &format!("{PREFIX}{}", one.hash));
        }
        text
    }

    /// Reads the text of the file.
    ///
    /// # Errors
    ///
    /// The one report about the first thing that is wrong with it.
    pub(super) fn read(text: &str, file: FileId) -> Result<Lock, Diagnostic> {
        read(text).map_err(|Wrong { at, why }| {
            let whole = text.len();
            let offset = |at: usize| u32::try_from(at.min(whole)).unwrap_or(u32::MAX);
            let range = TextRange::new(offset(at.start), offset(at.end.max(at.start)));
            unusable(Span::new(file, range), &why)
        })
    }
}

/// The report about a file that cannot be used.
pub(super) fn unusable(at: Span, why: &str) -> Diagnostic {
    let message = format!("`{LOCK_FILE}` cannot be used: {why}");
    Diagnostic::new(codes::DEP0008, at, message).with_hint(MEND)
}

const PREFIX: &str = "sha256:";

struct Wrong {
    at: Range<usize>,
    why: String,
}

impl Wrong {
    fn new(at: Range<usize>, why: impl Into<String>) -> Wrong {
        Wrong {
            at,
            why: why.into(),
        }
    }
}

impl From<toml::de::Error> for Wrong {
    fn from(error: toml::de::Error) -> Wrong {
        let why = error.message().trim_end().replace('\n', ", ");
        Wrong::new(error.span().unwrap_or(0..0), why)
    }
}

/// What is read before anything else, for the rest depends on it.
#[derive(Deserialize)]
struct Versioned {
    version: Option<Spanned<toml::Value>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    #[serde(rename = "version")]
    _version: i64,
    #[serde(default)]
    package: Vec<Spanned<WrittenEntry>>,
}

type Text = Spanned<String>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenEntry {
    name: Text,
    git: Option<Text>,
    tag: Option<Text>,
    rev: Option<Text>,
    path: Option<Text>,
    revision: Option<Text>,
    hash: Text,
}

fn read(text: &str) -> Result<Lock, Wrong> {
    let Versioned { version } = toml::from_str(text)?;
    let Some(version) = version else {
        return Err(Wrong::new(0..0, "it does not say its `version`"));
    };
    if version.get_ref().as_integer() != Some(VERSION) {
        let why = format!("its version is not {VERSION}, the one that this `ryo` knows");
        return Err(Wrong::new(version.span(), why));
    }
    let written: Written = toml::from_str(text)?;
    let mut names = BTreeMap::new();
    let mut sources = BTreeMap::new();
    let mut entries = Vec::with_capacity(written.package.len());
    for one in written.package {
        let whole = one.span();
        let one = one.into_inner();
        let name_at = one.name.span();
        let entry = entry(one, &whole)?;
        if names.insert(entry.name.clone(), ()).is_some() {
            let why = format!("two entries have the name `{}`", entry.name);
            return Err(Wrong::new(name_at, why));
        }
        if sources.insert(entry.source.clone(), ()).is_some() {
            let why = format!("two entries are of {}", entry.source);
            return Err(Wrong::new(name_at, why));
        }
        entries.push(entry);
    }
    Ok(Lock::of(entries))
}

fn entry(one: WrittenEntry, whole: &Range<usize>) -> Result<Entry, Wrong> {
    /// The text, if it has its form.
    fn formed(text: Text, right: impl Fn(&str) -> bool, what: &str) -> Result<String, Wrong> {
        if right(text.get_ref()) {
            return Ok(text.into_inner());
        }
        Err(Wrong::new(text.span(), format!("this is no {what}")))
    }
    let name = formed(one.name, is_name, "name of a package")?;
    let revision = |text| formed(text, source::is_revision, "whole id of a commit");
    let (source, revision) = match (one.git, one.tag, one.rev, one.path, one.revision) {
        (Some(git), tag, rev, None, Some(commit)) => {
            let is_address = |text: &str| source::address(text).is_ok();
            let address = formed(git, is_address, "address that is taken")?;
            let pin = match (tag, rev) {
                (Some(tag), None) => {
                    let is_tag = |text: &str| source::tag(text).is_ok();
                    Pin::Tag(formed(tag, is_tag, "tag that is taken")?)
                }
                (None, Some(rev)) => Pin::Rev(revision(rev)?),
                _ => return Err(Wrong::new(whole.clone(), "an entry has a `tag` or a `rev`")),
            };
            (Source::Git { address, pin }, Some(revision(commit)?))
        }
        (None, None, None, Some(path), None) => {
            let is_joined = |text: &str| source::join("", text).as_deref() == Ok(text);
            let path = formed(path, is_joined, "path as `ryo deps` writes it")?;
            (Source::Path(path), None)
        }
        _ => {
            let why = "an entry has a `path`, or `git`, a `tag` or a `rev`, and `revision`";
            return Err(Wrong::new(whole.clone(), why));
        }
    };
    let digest = |text: &str| text.strip_prefix(PREFIX).and_then(Digest::parse);
    let hash_at = one.hash.span();
    let Some(hash) = digest(one.hash.get_ref()) else {
        let why = format!("a hash is `{PREFIX}` and 64 digits in lower case");
        return Err(Wrong::new(hash_at, why));
    };
    Ok(Entry {
        name,
        source,
        revision,
        hash,
    })
}

/// Whether a package can have this name (§25.2): the reader of `ryo.toml`
/// takes the same ones, but keeps the function to itself.
fn is_name(text: &str) -> bool {
    let first = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
    let next = |byte: u8| first(byte) || byte.is_ascii_digit();
    let mut bytes = text.bytes();
    bytes.next().is_some_and(first)
        && bytes.all(next)
        && text != "_"
        && SyntaxKind::reserved_word(text).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_base::SourceDb;

    const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
    const HASH: &str = "sha256:28d3fb7f30846baa6fe0411b7a6b8bfeb9137e3e058074d29d5b53ccb5162ee1";

    fn icons() -> String {
        format!(
            "[[package]]\nname = \"icons\"\ngit = \"https://git.example/icons.git\"\n\
             tag = \"v1.2.0\"\nrevision = \"{REVISION}\"\nhash = \"{HASH}\"\n"
        )
    }

    fn ui() -> String {
        format!("[[package]]\nname = \"ui\"\npath = \"../ui\"\nhash = \"{HASH}\"\n")
    }

    /// What the report is about, and its message.
    fn refused(text: &str) -> (String, String) {
        let mut sources = SourceDb::new();
        let file = sources
            .load(LOCK_FILE, text.as_bytes().to_vec())
            .unwrap()
            .file;
        let report = Lock::read(sources.file(file).text(), file).expect_err(text);
        assert_eq!(report.rule(), "R-25.5-2");
        assert!(report.hints()[0].contains("delete it"), "{report:?}");
        let span = report.span();
        let range = TextRange::new(span.start(), span.end());
        let about = sources
            .file(file)
            .slice(range)
            .expect("a range of the text");
        (about.to_owned(), report.message().to_owned())
    }

    fn read_well(text: &str) -> Lock {
        let mut sources = SourceDb::new();
        let file = sources
            .load(LOCK_FILE, text.as_bytes().to_vec())
            .unwrap()
            .file;
        Lock::read(sources.file(file).text(), file).unwrap_or_else(|why| panic!("{text}: {why:?}"))
    }

    #[test]
    fn it_is_written_in_one_way() {
        let text = format!(
            "# Written by `ryo deps`. Commit it, and do not edit it.\nversion = 1\n\n{}\n{}",
            icons(),
            ui()
        );
        let lock = read_well(&text);
        assert_eq!(lock.write(), text);
        assert_eq!(
            lock.named("ui").unwrap().source,
            Source::Path("../ui".to_owned())
        );
        // The order of entries and keys does not matter for a reader.
        let turned = format!(
            "version = 1\r\n[[package]]\r\nhash = \"{HASH}\"\r\npath = \"../ui\"\r\n\
             name = \"ui\"\r\n{}",
            icons()
        );
        assert_eq!(read_well(&turned), lock);
        assert_eq!(
            Lock::default().write(),
            text[..text.find("\n\n").unwrap() + 1]
        );
        assert_eq!(read_well("version = 1\n"), Lock::default());
    }

    #[test]
    fn any_path_comes_back() {
        for path in ["a \"b\"", "ä/'c'", "../../x", "#=[]{},"] {
            let entry = Entry {
                name: "ui".to_owned(),
                source: Source::Path(path.to_owned()),
                revision: None,
                hash: Digest::parse(&HASH[7..]).unwrap(),
            };
            let lock = Lock::of(vec![entry]);
            assert_eq!(read_well(&lock.write()), lock, "{path}");
        }
    }

    #[test]
    fn another_version_is_not_read() {
        for (text, about) in [
            ("version = 2\n", "2"),
            ("version = \"1\"\n", "\"1\""),
            ("version = 1.0\n", "1.0"),
            ("", ""),
            ("# nothing\n", ""),
            // What this version does not know is no news then.
            ("version = 2\nnew = true\n", "2"),
        ] {
            let (at, message) = refused(text);
            assert_eq!(at, about, "{text}: {message}");
            assert!(message.contains("version"), "{text}: {message}");
        }
    }

    #[test]
    fn whatever_is_not_known_or_missing_or_twice_is_one_report() {
        let file = |entries: &str| format!("version = 1\n{entries}");
        let with = |from: &str, to: &str| {
            let whole = file(&format!("{}{}", icons(), ui()));
            assert!(whole.contains(from), "{from}");
            whole.replace(from, to)
        };
        let _ = read_well(&with("tag", "tag"));
        let rev = format!("rev = \"{REVISION}\"");
        let _ = read_well(&with("tag = \"v1.2.0\"", &rev));
        // Another revision is a matter of the dependency.
        let _ = read_well(&with("tag = \"v1.2.0\"", &rev.replace('0', "9")));
        for text in [
            "version = 1\n[[package]]\n".to_owned(),
            "version = 1\nversion = 1\n".to_owned(),
            "version = 1\npackage = 3\n".to_owned(),
            "version = 1\n[package]\nname = \"ui\"\n".to_owned(),
            "version = 1\nnew = 1\n".to_owned(),
            "version = 1\n[[package]\n".to_owned(),
            "version = \n".to_owned(),
            "<<<<<<< ours\nversion = 1\n".to_owned(),
            with("name = \"ui\"", "name = \"ui\"\nnew = 1"),
            with("name = \"ui\"", "name = 3"),
            with("name = \"ui\"\n", ""),
            with("name = \"ui\"", "name = \"icons\""),
            with("name = \"ui\"", "name = \"Ui\""),
            with("name = \"ui\"", "name = \"\""),
            with("name = \"ui\"", "name = \"_\""),
            with("name = \"ui\"", "name = \"fn\""),
            with("name = \"ui\"", "name = \"1a\""),
            with("name = \"ui\"", "name = \"a-b\""),
            with("path = \"../ui\"\n", ""),
            with("path = \"../ui\"", "path = \"./ui\""),
            with("path = \"../ui\"", "path = \"a/../ui\""),
            with("path = \"../ui\"", "path = \"..\""),
            with("path = \"../ui\"", "path = \"/ui\""),
            with("path = \"../ui\"", "path = \"a\\\\ui\""),
            with("path = \"../ui\"", "path = \"../ui\"\ntag = \"v1\""),
            with(
                "path = \"../ui\"",
                &format!("path = \"../ui\"\nrevision = \"{REVISION}\""),
            ),
            with("tag = \"v1.2.0\"\n", ""),
            with("tag = \"v1.2.0\"", "tag = \"v1..2\""),
            with(
                "tag = \"v1.2.0\"",
                &format!("tag = \"{}\"", "v".repeat(201)),
            ),
            with("tag = \"v1.2.0\"", "rev = \"3f9a0c1\""),
            with("tag = \"v1.2.0\"", &format!("tag = \"v1.2.0\"\n{rev}")),
            with("tag = \"v1.2.0\"", "tag = \"v1.2.0\"\npath = \"../icons\""),
            with(
                "https://git.example/icons.git",
                "http://git.example/icons.git",
            ),
            with(&format!("revision = \"{REVISION}\"\n"), ""),
            with(REVISION, "v1.2.0"),
            with(REVISION, &REVISION.to_uppercase()),
            with(REVISION, &REVISION[1..]),
            with(HASH, &HASH[7..]),
            with(HASH, &HASH[..70]),
            with(HASH, &HASH.to_uppercase()),
            with(HASH, &HASH.replace("sha256", "sha512")),
            with(HASH, &format!("{HASH}0")),
            file(&format!("{}{}", ui(), ui().replace("\"ui\"", "\"iu\""))),
            file(&format!(
                "{}{}",
                icons(),
                icons().replace("\"icons\"", "\"snoci\"")
            )),
        ] {
            let (_, message) = refused(&text);
            assert!(
                message.starts_with("`ryo.lock` cannot be used: "),
                "{message}"
            );
            assert!(!message.contains('\n'), "{message}");
        }
        let twice = file(&format!("{}{}", ui(), ui()));
        let (about, message) = refused(&twice);
        assert_eq!(about, "\"ui\"");
        assert!(
            message.contains("two entries have the name `ui`"),
            "{message}"
        );
    }
}
