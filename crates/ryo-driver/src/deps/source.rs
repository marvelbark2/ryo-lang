//! Where a package comes from: the forms that an address, a tag, a revision
//! and a path have, and when two of them are one (§25.5(1)). All of it is an
//! interim reading, for the forms are not written down.
//!
//! What is taken is a list, and nothing else gets near `git`: it knows
//! addresses that run a program (`ext::`), and options that begin like an
//! address. Sources are compared as texts. That two addresses lead to one
//! repository is nothing that can be known without asking, and a server may
//! answer each in its own way.

use std::fmt;

/// The longest tag, in characters, all of which are ASCII.
pub const MAX_TAG: usize = 200;

/// The digits of a commit's id.
const REVISION: usize = 40;

/// A package as its users name it. It is the identity of a package: two
/// dependencies on one source are one package.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Source {
    /// It is fetched.
    Git {
        /// The address, as it is written.
        address: String,
        pin: Pin,
    },
    /// It lies in a directory, whose path from the application's root is this:
    /// some `..`, and then names.
    Path(String),
}

/// What of a repository is meant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Pin {
    Tag(String),
    Rev(String),
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Git { address, pin } => write!(f, "`{address}`, {pin}"),
            Source::Path(path) => write!(f, "`{}`", path.escape_debug()),
        }
    }
}

impl fmt::Display for Pin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Pin::Tag(tag) => write!(f, "tag `{tag}`"),
            Pin::Rev(rev) => write!(f, "rev `{}`", rev.escape_debug()),
        }
    }
}

/// Where an address leads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// To another machine, by `https` or `ssh`.
    Network,
    /// To a directory of this one.
    ThisMachine,
}

/// Says where an address leads, if it has one of the forms.
///
/// # Errors
///
/// What is wrong with it, as the rest of a sentence about it.
pub(super) fn address(text: &str) -> Result<Reach, &'static str> {
    let taken = |byte: u8| byte.is_ascii_graphic() && !br#"\"?#"#.contains(&byte);
    if !text.bytes().all(taken) {
        return Err("holds a character that an address cannot have");
    }
    let Some((scheme, rest)) = text.split_once("://") else {
        // `USER@HOST:PATH`
        let (from, path) = text.split_once(':').ok_or(NO_FORM)?;
        let (user, host) = from.split_once('@').ok_or(NO_FORM)?;
        return if is_name(user) && is_name(host) && is_path(path) {
            Ok(Reach::Network)
        } else {
            Err(NO_FORM)
        };
    };
    if scheme == "file" {
        let path = rest.strip_prefix('/').ok_or(NO_FORM)?;
        return is_path(path).then_some(Reach::ThisMachine).ok_or(NO_FORM);
    }
    let (from, path) = rest.split_once('/').ok_or(NO_FORM)?;
    let from = match (scheme, from.split_once('@')) {
        ("https", None) | ("ssh", None) => from,
        ("https", Some(_)) => return Err("has a user in it, and `https` takes none here"),
        ("ssh", Some((user, host))) if is_name(user) => host,
        _ => return Err(NO_FORM),
    };
    let host = match from.split_once(':') {
        Some((host, port)) if is_port(port) => host,
        Some(_) => return Err("has a port that is none"),
        None => from,
    };
    if is_name(host) && is_path(path) {
        Ok(Reach::Network)
    } else {
        Err(NO_FORM)
    }
}

const NO_FORM: &str = "has none of the forms that an address can have";

/// What to write in place of an address that is not taken.
pub(super) const ADDRESSES: &str = "write `https://HOST/PATH`, `ssh://USER@HOST/PATH`, \
     `USER@HOST:PATH` or `file:///PATH`; no part begins with `-`";

/// Whether this can be a user or a host.
fn is_name(text: &str) -> bool {
    let taken = |byte: u8| byte.is_ascii_alphanumeric() || b".-_".contains(&byte);
    !text.is_empty() && !text.starts_with('-') && text.bytes().all(taken)
}

fn is_path(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('-')
}

fn is_port(text: &str) -> bool {
    let digits = !text.starts_with('0') && text.bytes().all(|byte| byte.is_ascii_digit());
    digits && text.parse::<u16>().is_ok()
}

/// Why a tag is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BadTag {
    /// It has another form.
    Form(&'static str),
    /// Nothing is wrong with it but that it is longer than [`MAX_TAG`].
    Long,
}

/// Judges a tag. Whatever is taken is a valid name of a ref for git too, and
/// none of its parts can be read as an option.
pub(super) fn tag(text: &str) -> Result<(), BadTag> {
    let taken = |byte: u8| byte.is_ascii_alphanumeric() || b"._-+/".contains(&byte);
    if !text.bytes().all(taken) {
        return Err(BadTag::Form(
            "holds something else than letters, digits and `.`, `_`, `-`, `+`, `/`",
        ));
    }
    if text.contains("..") {
        return Err(BadTag::Form("has two dots in a row"));
    }
    for part in text.split('/') {
        if part.is_empty() {
            return Err(BadTag::Form("has an empty part"));
        }
        if part.starts_with(['.', '-']) {
            return Err(BadTag::Form("has a part that begins with `.` or `-`"));
        }
        if part.ends_with('.') || part.ends_with(".lock") {
            return Err(BadTag::Form("has a part that ends in `.` or `.lock`"));
        }
    }
    if text.len() > MAX_TAG {
        return Err(BadTag::Long);
    }
    Ok(())
}

/// Whether this is the whole id of a commit, as git writes it.
pub(super) fn is_revision(text: &str) -> bool {
    let digit = |byte: u8| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
    text.len() == REVISION && text.bytes().all(digit)
}

/// Why a path is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BadPath {
    /// It has another form.
    Form(&'static str),
    /// It leads to the application's root or to a directory around it.
    HoldsTheApplication,
}

/// The path from the application's root to what a package calls `path`, the
/// path of whose own directory is `from`: some `..`, and then names.
///
/// It is made of the texts alone. So it is the same on every machine, and a
/// link on the way does not give one directory two names. Where a link hides
/// that a directory holds the application, `ryo deps` finds out.
pub(super) fn join(from: &str, path: &str) -> Result<String, BadPath> {
    if path.contains(['\\', ':']) {
        return Err(BadPath::Form(r"holds a `\` or a `:`"));
    }
    if path.contains(char::is_control) {
        return Err(BadPath::Form("holds a control character"));
    }
    if path.starts_with('/') {
        return Err(BadPath::Form("does not start from here"));
    }
    if path.split('/').any(str::is_empty) {
        return Err(BadPath::Form("has an empty part"));
    }
    let mut names: Vec<&str> = Vec::new();
    let mut above = 0;
    let of_the_package = from.split('/').filter(|part| !part.is_empty());
    for part in of_the_package.chain(path.split('/')) {
        match part {
            "." => {}
            ".." => {
                if names.pop().is_none() {
                    above += 1;
                }
            }
            name => names.push(name),
        }
    }
    if names.is_empty() {
        return Err(BadPath::HoldsTheApplication);
    }
    let above = std::iter::repeat_n("..", above);
    let parts: Vec<&str> = above.chain(names).collect();
    Ok(parts.join("/"))
}

/// Whether a path begins outside of the application.
pub(super) fn is_outside(path: &str) -> bool {
    path.split('/').next() == Some("..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_forms_of_an_address() {
        for text in [
            "https://git.example/icons.git",
            "https://git.example/a",
            "https://git.example:8443/a/b",
            "https://git.example:1/a",
            "https://git.example:65535/a",
            "https://git.example/~me/a-b_c%20d",
            "https://git.example/a/-b",
            "https://git.example//a",
            "https://1.2.3.4/a@b:c",
            "ssh://git.example/a",
            "ssh://git@git.example/a",
            "ssh://me_1.x-y@git.example:22/a",
            "git@git.example:team/icons.git",
            "git@git.example:/a",
            "git@git.example:22/a",
        ] {
            assert_eq!(address(text), Ok(Reach::Network), "{text}");
        }
        for text in ["file:///a", "file:///srv/git/icons.git", "file:////a"] {
            assert_eq!(address(text), Ok(Reach::ThisMachine), "{text}");
        }
        for text in [
            "",
            "icons",
            "../icons",
            "/srv/git/icons.git",
            "C:/icons",
            "http://git.example/a",
            "git://git.example/a",
            "ftp://git.example/a",
            "HTTPS://git.example/a",
            "ext::sh",
            "ext::sh@a:b",
            "ext::https://git.example/a",
            "git+ssh://git.example/a",
            "https:git.example/a",
            "https:/git.example/a",
            "https://git.example",
            "https://git.example/",
            "https:///a",
            "https://git.example/-a",
            "https://-git.example/a",
            "https://git.example:/a",
            "https://git.example:0/a",
            "https://git.example:080/a",
            "https://git.example:65536/a",
            "https://git.example:99999999999999999999/a",
            "https://git.example:+1/a",
            "https://git.example:x/a",
            "https://:1/a",
            "https://me@git.example/a",
            "https://me:secret@git.example/a",
            "https://@git.example/a",
            "https://git.exämple/a",
            "https://git.example/ä",
            "https://git.example/a b",
            "https://git.example/a\tb",
            "https://git.example/a\u{7f}",
            "https://git.example/a?b",
            "https://git.example/a#b",
            "https://git.example/a\\b",
            "https://git.example/a\"b",
            "https://[::1]/a",
            "https://git.example$x/a",
            "ssh://git.example",
            "ssh://-oProxyCommand=x/a",
            "ssh://-git.example/a",
            "ssh://-me@git.example/a",
            "ssh://me:secret@git.example/a",
            "ssh://@git.example/a",
            "ssh://a@b@git.example/a",
            "ssh://git.example/-a",
            "git.example:a",
            "git@git.example",
            "git@git.example:",
            "git@git.example:-a",
            "git@-git.example:a",
            "-git@git.example:a",
            "@git.example:a",
            "git@:a",
            "a/b@git.example:a",
            "file://a",
            "file://",
            "file:///",
            "file:///-a",
            "file://git.example/a",
            "file:/a",
            "file::a",
        ] {
            assert!(address(text).is_err(), "{text}");
        }
    }

    #[test]
    fn the_forms_of_a_tag() {
        let longest = "v".repeat(MAX_TAG);
        for text in [
            "v1.2.0", "1", "a/b/c", "v1+x_y-z", "a.b", "lock", "a.locks", &longest,
        ] {
            assert_eq!(tag(text), Ok(()), "{text}");
        }
        for text in [
            "", "/", "a/", "/a", "a//b", ".a", "a/.b", "-a", "a/-b", "a.", "a./b", "a.lock",
            "a.lock/b", "a..b", "a b", "a\nb", "a~1", "a^{}", "a:b", "a*", "a?", "a[b", "a\\b",
            "ä", "@{1}", "a@b",
        ] {
            assert!(matches!(tag(text), Err(BadTag::Form(_))), "{text}");
        }
        assert_eq!(tag(&format!("{longest}v")), Err(BadTag::Long));
        // Too long is said only of what is right otherwise.
        let both = tag(&format!("{longest}v."));
        assert!(matches!(both, Err(BadTag::Form(_))), "{both:?}");
    }

    #[test]
    fn a_revision_is_a_whole_id() {
        let whole = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_revision(whole));
        for text in ["", "3f9a0c1", &whole[1..], "HEAD", &whole.to_uppercase()] {
            assert!(!is_revision(text), "{text}");
        }
        assert!(!is_revision(&format!("{whole}8")));
        assert!(!is_revision(&whole.replace('a', "g")));
    }

    #[test]
    fn a_path_starts_from_the_root_of_the_application() {
        for (from, path, joined) in [
            ("", "vendor/ui", "vendor/ui"),
            ("", "./vendor/./ui", "vendor/ui"),
            ("", "../ui", "../ui"),
            ("", "../../a/ui", "../../a/ui"),
            ("", "a/../b", "b"),
            ("", "a/../../b", "../b"),
            ("", "..a/...", "..a/..."),
            ("", "ä b", "ä b"),
            ("vendor/ui", "../icons", "vendor/icons"),
            ("vendor/ui", "icons", "vendor/ui/icons"),
            ("vendor/ui", "../../../icons", "../icons"),
            ("../ui", "../icons", "../icons"),
            ("../ui", "../../icons", "../../icons"),
            ("../ui", ".", "../ui"),
        ] {
            assert_eq!(join(from, path).as_deref(), Ok(joined), "{from} {path}");
        }
        for (from, path) in [
            ("", "."),
            ("", ".."),
            ("", "../.."),
            ("", "a/.."),
            ("vendor/ui", "../.."),
            ("vendor/ui", "../../.."),
            ("../ui", ".."),
        ] {
            assert_eq!(
                join(from, path),
                Err(BadPath::HoldsTheApplication),
                "{path}"
            );
        }
        for path in [
            "",
            "/",
            "/a",
            "a/",
            "a//b",
            "//a",
            "a\\b",
            "C:/a",
            "a:b",
            "\\\\host\\a",
            "a\nb",
        ] {
            let joined = join("", path);
            assert!(
                matches!(joined, Err(BadPath::Form(_))),
                "{path}: {joined:?}"
            );
        }
        assert!(is_outside("../a") && !is_outside("..a/b") && !is_outside("a"));
    }
}
