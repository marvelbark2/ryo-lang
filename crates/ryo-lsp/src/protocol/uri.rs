//! Between the URIs of the editor and the paths of files.
//!
//! A path here is a string: absolute, with `/` between its names, without `.`,
//! `..`, empty names or a `/` at its end. So two spellings of a URI give one
//! path, and a path is below a directory if it begins with that and a `/`.
//! Links are not followed: the editor would not know the file again.
//!
//! Rejected: *the URI as the name of a document*. One editor writes `%C3%A9`
//! and the next `é`, and a file that is read from the disk has no URI at all.

/// The path that a URI names: one of a file on this machine. `None` if it
/// gives no absolute path in UTF-8 that a file can have. What stands behind a
/// `?` or `#` is not part of the path.
pub(crate) fn path(uri: &str) -> Option<String> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let path = match rest.strip_prefix("//") {
        None => rest,
        Some(rest) => {
            let (host, path) = rest.split_at(rest.find('/')?);
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return None;
            }
            path
        }
    };
    if !path.starts_with('/') {
        return None;
    }
    let path = decoded(path)?;
    if path.contains('\0') {
        return None;
    }
    let mut names: Vec<&str> = Vec::new();
    for name in path.split('/') {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            name => names.push(name),
        }
    }
    Some(format!("/{}", names.join("/")))
}

/// `text` without its percent-encoding. `None` if a `%` has no two digits
/// behind it, or the result is no UTF-8.
fn decoded(text: &str) -> Option<String> {
    let digit = |byte: Option<&u8>| char::from(*byte?).to_digit(16);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'%' {
            let (high, low) = (digit(bytes.get(at + 1))?, digit(bytes.get(at + 2))?);
            out.push(u8::try_from(high * 16 + low).ok()?);
            at += 3;
        } else {
            out.push(byte);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The URI of the file at `path`. Everything but letters, digits, `-`, `.`,
/// `_`, `~` and `/` is percent-encoded.
pub(crate) fn of(path: &str) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut uri = String::with_capacity("file://".len() + path.len());
    uri.push_str("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(DIGITS[usize::from(byte >> 4)]));
            uri.push(char::from(DIGITS[usize::from(byte & 15)]));
        }
    }
    uri
}

/// The path of a file from the directory `above`, which it is in or below.
pub(crate) fn below<'a>(above: &str, path: &'a str) -> Option<&'a str> {
    let rest = path.strip_prefix(above)?;
    let rest = if above == "/" {
        rest
    } else {
        rest.strip_prefix('/')?
    };
    (!rest.is_empty()).then_some(rest)
}

/// The path of what is called `name` in a directory.
pub(crate) fn within(directory: &str, name: &str) -> String {
    match directory {
        "/" => format!("/{name}"),
        directory => format!("{directory}/{name}"),
    }
}

/// The directory that a file or a directory is in. The root is in none.
pub(crate) fn parent(path: &str) -> Option<&str> {
    match path.rsplit_once('/')? {
        ("", "") => None,
        ("", _) => Some("/"),
        (above, _) => Some(above),
    }
}

#[cfg(test)]
mod tests {
    use super::{below, of, parent, path, within};

    #[track_caller]
    fn names(uri: &str, expected: &str) {
        assert_eq!(path(uri).as_deref(), Some(expected), "{uri}");
    }

    #[test]
    fn a_file_uri_gives_the_path_of_its_file() {
        names("file:///w/a.ryo", "/w/a.ryo");
        names("FILE:///w/a.ryo", "/w/a.ryo");
        names("file://localhost/w/a.ryo", "/w/a.ryo");
        names("file://LocalHost/w/a.ryo", "/w/a.ryo");
        names("file:/w/a.ryo", "/w/a.ryo");
        names("file:///", "/");
    }

    #[test]
    fn percent_encoding_is_taken_away() {
        names("file:///w/%61%2Eryo", "/w/a.ryo");
        names("file:///w/caf%C3%A9 1.ryo", "/w/café 1.ryo");
        names("file:///w/caf%c3%a9.ryo", "/w/café.ryo");
        names("file:///w%2Fa.ryo", "/w/a.ryo");
        names("file:///w/%25.ryo", "/w/%.ryo");
        names("file:///w/a%3Fb%23.ryo", "/w/a?b#.ryo");
    }

    #[test]
    fn dots_and_empty_names_are_taken_away() {
        names("file:///w/./b/../a.ryo", "/w/a.ryo");
        names("file:///w/b/%2e%2E/a.ryo", "/w/a.ryo");
        names("file:///../../w/a.ryo", "/w/a.ryo");
        names("file:///w//a.ryo", "/w/a.ryo");
        names("file:///w/b/", "/w/b");
        names("file:///w/...", "/w/...");
    }

    #[test]
    fn a_query_and_a_fragment_are_not_part_of_the_path() {
        names("file:///w/a.ryo?x=1#L3", "/w/a.ryo");
        names("file:///w/a.ryo#/b", "/w/a.ryo");
    }

    #[test]
    fn everything_else_names_no_file() {
        for uri in [
            "",
            "a.ryo",
            "/w/a.ryo",
            "untitled:Untitled-1",
            "untitled:/w/a.ryo",
            "https://localhost/w/a.ryo",
            "file:",
            "file:a.ryo",
            "file://",
            "file://localhost",
            "file://elsewhere/w/a.ryo",
            "file://localhost:80/w/a.ryo",
            "file:///w/%00.ryo",
            "file:///w/%FF.ryo",
            "file:///w/%4",
            "file:///w/%",
            "file:///w/%zz",
            "file:///w/%+1",
        ] {
            assert_eq!(path(uri), None, "{uri}");
        }
    }

    #[test]
    fn the_uri_of_a_path_encodes_all_but_a_few_characters() {
        assert_eq!(of("/w/a-b._~Z9.ryo"), "file:///w/a-b._~Z9.ryo");
        assert_eq!(
            of("/w/é (1)?#%.ryo"),
            "file:///w/%C3%A9%20%281%29%3F%23%25.ryo"
        );
        assert_eq!(of("/"), "file:///");
        let hard = "/w/\u{1F600}\n&+:@'.ryo";
        assert_eq!(path(&of(hard)).as_deref(), Some(hard));
    }

    #[test]
    fn a_path_is_below_the_directories_above_it() {
        assert_eq!(below("/w", "/w/b/a.ryo"), Some("b/a.ryo"));
        assert_eq!(below("/", "/w/a.ryo"), Some("w/a.ryo"));
        assert_eq!(below("/w", "/w"), None);
        assert_eq!(below("/", "/"), None);
        assert_eq!(below("/w", "/web/a.ryo"), None);
        assert_eq!(below("/w/b", "/w/a.ryo"), None);
        assert_eq!(within("/w", "ryo.toml"), "/w/ryo.toml");
        assert_eq!(within("/", "ryo.toml"), "/ryo.toml");
        assert_eq!(parent("/w/a.ryo"), Some("/w"));
        assert_eq!(parent("/w"), Some("/"));
        assert_eq!(parent("/"), None);
    }
}
