//! What is shown of the errors of git. They are shown because nobody can
//! guess why a server says no; and they are not shown as they are, because
//! they can hold what the user has told nobody but git.
//!
//! - **An address** need not be that of any `ryo.toml`. The user's
//!   configuration can put another one in its place, with a password or a
//!   token in any part of it. Of an address the host is shown, and nothing if
//!   it is not certain which part of it is the host.
//! - **The programs that git runs**, a helper for credentials above all, can
//!   say anything. A shell that fails names the whole command, and that can
//!   have a password in it. So only lines are shown that begin as those of
//!   git, of `ssh` or of a server do. Who writes such a line on purpose is
//!   taken for git.
//! - **The server** knows the address that it was asked for, and may repeat it.
//!   One word of it that stands alone looks like any other, and is shown.
//! - **Paths and values** of the configuration are the user's own too.
//!
//! What a package is fetched from has been said before, so that nothing is
//! lost with an address.
//!
//! Rejected: *looking for what is secret*. Git leaves a password out itself,
//! unless it has a `/` or an `@` in it: whatever is looked for, there is
//! something that looks different.

/// How git begins its own lines, and what stands for it if it is not there.
const OF_GIT: [&str; 6] = [
    "fatal: ",
    "error: ",
    "warning: ",
    "hint: ",
    "git: '",
    "xcrun: error: ",
];

/// How a server begins its lines: by HTTP, where git marks them, and by `ssh`.
const OF_A_SERVER: [&str; 2] = ["remote:", "ERROR: "];

/// How lines begin in which `ssh` says why there is no connection.
const OF_SSH: [&str; 5] = [
    "ssh: ",
    "Host key verification failed",
    "Host key for ",
    "kex_exchange_identification: ",
    "Connection ",
];

/// How git is told to call `ssh`: it asks nobody anything, and does not wait
/// for ever. A shell that does not find it names all of it.
pub(super) const SSH: &str = "ssh -oBatchMode=yes -oConnectTimeout=20";

/// What is in a line of `ssh` about a server that nobody knows yet.
const UNKNOWN_HOST: &str = " host key is known for ";

/// The rest of what git says when `ssh` has failed.
const AFTER_SSH: [&str; 2] = [
    "Please make sure you have the correct access rights",
    "and the repository exists.",
];

/// What stands behind the user and the host in another line of `ssh`.
const DENIED: &str = "Permission denied (";

/// What git and its library for HTTP say before a path or a value of the
/// configuration that has no end which can be known.
const BEFORE_A_VALUE: [&str; 6] = [
    " in file ",
    " certificate file: ",
    " CAfile: ",
    " unsupported ssl version ",
    " unsupported proxy authentication method ",
    " Unsupported SSL backend ",
];

/// What git says before an address that has a reason behind it. The reason can
/// have a quotation too, so that the last `'` is not the end of the address.
const WITH_A_REASON: [&str; 3] = [
    " unable to access ",
    " could not read Username for ",
    " could not read Password for ",
];

/// Stands for what is left out.
const HIDDEN: &str = "…";

/// What can be shown of a line; `None` if nobody knows whose it is.
pub(super) fn shown(line: &str) -> Option<String> {
    let begins = |known: &[&str]| known.iter().any(|one| line.starts_with(one));
    if begins(&OF_GIT) {
        return Some(of_git(line));
    }
    let no_ssh = line
        .strip_prefix(SSH)
        .is_some_and(|line| line.starts_with(": "));
    let is_unknown = line.starts_with("No ") && line.contains(UNKNOWN_HOST);
    if begins(&OF_A_SERVER) || begins(&OF_SSH) || no_ssh || is_unknown {
        return Some(words(line));
    }
    if AFTER_SSH.contains(&line) {
        return Some(line.to_owned());
    }
    line.find(DENIED).map(|at| words(&line[at..]))
}

/// A line of git, which has at most one address that matters. It stands
/// between two `'`, or nothing but a known text comes after it.
fn of_git(line: &str) -> String {
    let address = line.find("://").unwrap_or(line.len());
    if let Some(at) = line[..address].find(" value '") {
        // The name of the setting says what to mend.
        let (before, value) = line.split_at(at + " value ".len());
        let name = value.rfind("' for '").map_or("", |at| &value[at..]);
        let name = if name.contains("://") { "" } else { name };
        return format!("{}'{HIDDEN}{}", text(before), text(name));
    }
    if address == line.len() {
        return text(line);
    }
    let is_of_a_scheme = |one: char| one.is_ascii_alphanumeric() || "+-.".contains(one);
    let before = line[..address].trim_end_matches(is_of_a_scheme);
    let scheme = &line[before.len()..address];
    let after = &line[address + 3..];
    let (before, quote, end) = if let Some(before) = before.strip_suffix('\'') {
        let has_a_reason = WITH_A_REASON.iter().any(|one| before.ends_with(one));
        let reason = after.rfind("': ").filter(|_| has_a_reason);
        (before, "'", reason.or_else(|| closing(after).last()))
    } else {
        (before, "", after.find(" not valid: "))
    };
    let (address, rest) = after.split_at(end.unwrap_or(after.len()));
    let before = text(before) + quote;
    let is_the_end = !rest.contains("://") && !rest.contains('@');
    let Some((host, more)) = host(address).filter(|_| is_the_end) else {
        // What comes behind it may be a part of it, or name one.
        return format!("{before}{scheme}://{HIDDEN}");
    };
    format!("{before}{scheme}://{host}{more}{}", reason(rest, host))
}

/// Why git could not reach a host. If this names another one, that is of the
/// configuration, or a part of a password that has a `/` in it.
fn reason(why: &str, host: &str) -> String {
    let (name, port) = host.split_once(':').unwrap_or((host, "443"));
    let both = format!("{name}:{port}");
    let why = text(why);
    let mut shown: Vec<&str> = Vec::new();
    for word in why.split(' ') {
        let plain = word.trim_end_matches([':', ',', ';']);
        let is_known = match shown[..] {
            [.., "connect" | "connection", "to"]
            | [.., "resolve", "host:" | "proxy:"]
            | [.., "via"] => [name, &both, "server"].contains(&plain),
            [.., "port"] => plain == port,
            _ => true,
        };
        shown.push(if is_known { word } else { HIDDEN });
    }
    shown.join(" ")
}

/// A text of git without what may be private. A quotation is shown if it can
/// be the name of a host, of a command or of a setting.
fn text(text: &str) -> String {
    let end = |one: &&str| text.find(one).map(|at| at + one.len());
    if let Some(end) = BEFORE_A_VALUE.iter().filter_map(end).min()
        && end < text.len()
    {
        return quotations(&text[..end]) + HIDDEN;
    }
    quotations(text)
}

fn quotations(text: &str) -> String {
    let mut shown = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(" '") {
        let (before, quoted) = rest.split_at(at + 2);
        shown += &words(before);
        let Some(end) = closing(quoted).next() else {
            return shown + HIDDEN;
        };
        let of_a_name = |byte| is_of_a_name(byte) || byte == b'*';
        let end = if quoted[..end].bytes().all(of_a_name) {
            shown += &quoted[..end];
            end
        } else {
            // It may have such a `'` in it itself.
            shown += HIDDEN;
            closing(quoted).last().unwrap_or(end)
        };
        rest = &quoted[end..];
    }
    shown + &words(rest)
}

/// Where the `'` stand that can close a quotation. One in the middle of a word
/// closes none.
fn closing(text: &str) -> impl Iterator<Item = usize> {
    let all = text.match_indices('\'').map(|(at, _)| at);
    all.filter(|at| {
        let next = text[at + 1..].chars().next();
        next.is_none_or(|next| !next.is_alphanumeric())
    })
}

/// A text without the words that hold an address, a path or a user.
fn words(text: &str) -> String {
    let word = |word: &str| -> String {
        if let Some((scheme, address)) = word.split_once("://")
            && !scheme.contains(['/', '\\', '@'])
        {
            let (host, more) = host(address).unwrap_or((HIDDEN, ""));
            return format!("{scheme}://{host}{more}");
        }
        let is_known = word.starts_with("refs/");
        if word.contains(['@', '\\']) || word.contains('/') && !is_known {
            return HIDDEN.to_owned();
        }
        word.to_owned()
    };
    let words: Vec<String> = text.split(' ').map(word).collect();
    words.join(" ")
}

/// The host in what follows `://`, with its port, and `/…` if there is more.
fn host(address: &str) -> Option<(&str, &'static str)> {
    let end = address.find(['/', '?', '#', '\\']).unwrap_or(address.len());
    let (from, others) = address.split_at(end);
    // The password may have a `/` in it, and then all before is a part of it.
    if others.contains('@') {
        return None;
    }
    let host = from.rsplit('@').next()?;
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    let is_port = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    if !name.bytes().all(is_of_a_name) || !is_port {
        return None;
    }
    Some((host, if others.is_empty() { "" } else { "/…" }))
}

fn is_of_a_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b".-_".contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_an_address_the_host_is_shown() {
        for (line, expected) in [
            (
                "unable to access 'https://git.example/a/b.git/': Couldn't connect to server",
                "unable to access 'https://git.example/…': Couldn't connect to server",
            ),
            (
                "repository 'https://git.example:8443/a.git/' not found",
                "repository 'https://git.example:8443/…' not found",
            ),
            (
                "https://git.example/a/info/refs not valid: is this a git repository?",
                "https://git.example/… not valid: is this a git repository?",
            ),
            (
                "redirecting to https://git.example",
                "redirecting to https://git.example",
            ),
            ("'file:///srv/S3CRET' is none", "'file:///…' is none"),
            // Whatever the password holds, and wherever a token is.
            (
                "unable to access 'https://S3CRET@git.example/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://me:S3CRET@git.example/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://me:a@S3CRET@git.example/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://me:a 'S3CRET\"@git.example/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://git.example/S3CRET/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://git.example/it's/S3CRET/a': no",
                "unable to access 'https://git.example/…': no",
            ),
            (
                "unable to access 'https://git.example/a?b=c S3CRET d&e=/a'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://git.example?S3CRET'",
                "unable to access 'https://git.example/…'",
            ),
            (
                "unable to access 'https://git.example#S3CRET'",
                "unable to access 'https://git.example/…'",
            ),
            // It is not certain what the host is, and the reason names it.
            (
                "unable to access 'https://git.example/me@S3CRET/': no",
                "unable to access 'https://…",
            ),
            (
                "unable to access 'https://git.example\\me@S3CRET/': no",
                "unable to access 'https://…",
            ),
            (
                "unable to access 'https://S3C/RET@git.example/': no S3C",
                "unable to access 'https://…",
            ),
            (
                "unable to access 'https://me:12/S3CRET@git.example/': no 12",
                "unable to access 'https://…",
            ),
            (
                "unable to access 'https://me:S3CRET",
                "unable to access 'https://…",
            ),
            (
                "of it: https://me:S3CRET%0a@git.example/a b S3CRET",
                "of it: https://git.example/…",
            ),
            (
                "from 'https://git.example/a' to 'https://S3CRET@b/a'",
                "from 'https://…",
            ),
            (
                "unable to access 'https://git.example/a': S3CRET@",
                "unable to access 'https://…",
            ),
            (
                "repository 'https://git.example/a': S3CRET 'b/a.git' not found",
                "repository 'https://git.example/…' not found",
            ),
            (
                "unable to access 'https://git.example/a': no trust. CAfile: /mine/a.pem CRLfile: none",
                "unable to access 'https://git.example/…': no trust. CAfile: …",
            ),
            // A reason can have a quotation, and name another host.
            (
                "unable to access 'https://git.example/it's/a': no name matches 'git.example'",
                "unable to access 'https://git.example/…': no name matches 'git.example'",
            ),
            (
                "unable to access 'https://git.example/a': name '*.example' is not 'git.example', no",
                "unable to access 'https://git.example/…': name '*.example' is not 'git.example', no",
            ),
            (
                "unable to access 'https://git.example/a': no syntax in 'me:S3CRET'",
                "unable to access 'https://git.example/…': no syntax in '…'",
            ),
            (
                "unable to access 'https://git.example/a': Failed to connect to git.example port 443: no",
                "unable to access 'https://git.example/…': Failed to connect to git.example port 443: no",
            ),
            (
                "unable to access 'https://git.example:44/a': Failed to connect to git.example port 44: no",
                "unable to access 'https://git.example:44/…': Failed to connect to git.example port 44: no",
            ),
            (
                "unable to access 'https://git.example/a': Failed to connect to S3CRET port 5353 via S3CRET x",
                "unable to access 'https://git.example/…': Failed to connect to … port … via … x",
            ),
            (
                "unable to access 'https://git.example/a': Could not resolve proxy: S3CRET",
                "unable to access 'https://git.example/…': Could not resolve proxy: …",
            ),
            (
                "unable to access 'https://git.example/a': no TLS in connection to git.example:443",
                "unable to access 'https://git.example/…': no TLS in connection to git.example:443",
            ),
            (
                "unable to access 'https://git.example/a': error setting certificate file: /my S3CRET a/b.pem",
                "unable to access 'https://git.example/…': error setting certificate file: …",
            ),
            // A path, a user and a value in the place of an address.
            (
                "'/srv/S3CRET it/a.git' does not exist",
                "'…' does not exist",
            ),
            ("no user me:S3CRET@git.example here", "no user … here"),
            ("no syntax in 'me:S3CRET@/'", "no syntax in '…'"),
            (
                "transport 'http' not allowed",
                "transport 'http' not allowed",
            ),
            (
                "bad numeric config value 'S3CRET' for 'http.postbuffer' in file /mine: no unit",
                "bad numeric config value '…' for 'http.postbuffer' in file …",
            ),
            (
                "bad boolean config value 'S3CRET' for 'remote.https://S3CRET/.prune'",
                "bad boolean config value '…",
            ),
            (
                "at /S3CRET bad config value 'S3CRET'",
                "at … bad config value '…",
            ),
            (
                "at /S3CRET 'https://git.example/a'",
                "at … 'https://git.example/…'",
            ),
            ("at C:\\S3CRET\\a.pem", "at …"),
            ("at 'C:\\S3CRET it' and 'more'", "at '…'"),
            ("at 'S3CRET without an end", "at '…"),
            ("me@S3CRET/https://git.example/a", "…https://git.example/…"),
            (
                "unsupported ssl version S3CRET: using default",
                "unsupported ssl version …",
            ),
            ("in 'a.b' and 'c.d' of 'e'", "in 'a.b' and 'c.d' of 'e'"),
            (
                "couldn't find remote ref refs/tags/v9",
                "couldn't find remote ref refs/tags/v9",
            ),
            ("://", "://"),
            ("", ""),
        ] {
            for of_git in OF_GIT.iter().filter(|one| one.ends_with(' ')) {
                let shown = shown(&format!("{of_git}{line}")).unwrap();
                assert_eq!(shown, format!("{of_git}{expected}"));
            }
        }
    }

    #[test]
    fn a_server_may_repeat_what_it_was_asked() {
        for (line, expected) in [
            ("Repository not found.", "Repository not found."),
            (
                "Repository https://git.example/S3CRET/a.git not found.",
                "Repository https://git.example/… not found.",
            ),
            ("nothing at /S3CRET/a.git, sorry", "nothing at … sorry"),
            (
                "ask <https://S3CRET@git.example/a>",
                "ask <https://git.example/…",
            ),
            ("ask https://a/S3CRET@git.example/a", "ask https://…"),
            ("you are me:S3CRET@git.example", "you are …"),
            ("at C:\\S3CRET and me@S3CRET://a", "at … and …"),
            ("  a  b", "  a  b"),
        ] {
            let shown = shown(&format!("remote: {line}")).unwrap();
            assert_eq!(shown, format!("remote: {expected}"));
        }
        let by_ssh = shown("ERROR: Repository not found.");
        assert_eq!(by_ssh.as_deref(), Some("ERROR: Repository not found."));
    }

    #[test]
    fn only_known_lines_are_shown() {
        for line in [
            "ssh: connect to host git.example port 22: Connection refused",
            "ssh -oBatchMode=yes -oConnectTimeout=20: 1: ssh: not found",
            "Host key verification failed.",
            "Host key for git.example has changed and you have requested strict checking.",
            "No ED25519 host key is known for git.example and you have requested more.",
            "git: 'remote-https' is not a git command.",
            "Connection closed by 192.0.2.1 port 22",
            "Permission denied (publickey).",
            "Please make sure you have the correct access rights",
            "and the repository exists.",
        ] {
            assert_eq!(shown(line).as_deref(), Some(line));
        }
        let denied = shown("me:S3CRET@git.example: Permission denied (publickey).");
        assert_eq!(denied.as_deref(), Some("Permission denied (publickey)."));
        for line in [
            "f() { echo username=me; echo password=S3CRET; nothing; }; f get: 1: nothing: not found",
            "helper --token=S3CRET get: 1: helper: not found",
            "ssh -oBatchMode=yes me@vault echo password=S3CRET get: 1: ssh: not found",
            "ssh -oBatchMode=yes -oConnectTimeout=20 S3CRET: 1: ssh: not found",
            "No host has S3CRET",
            "12:00:00.000000 common-main.c:56 start git-remote-https https://S3CRET@git.example",
            " fatal: S3CRET",
            "S3CRET",
            "",
        ] {
            assert_eq!(shown(line), None, "{line}");
        }
    }

    /// The line is as long as a server likes, and this looks at each part of
    /// it once.
    #[test]
    fn a_long_line_takes_no_longer_than_its_length() {
        let parts = [
            "://",
            "://a@",
            "' '",
            "'",
            "/",
            "@ ",
            "https://a ",
            " 'https://a/'",
        ];
        for of in ["remote: ", "fatal: ", "ssh: "] {
            for part in parts {
                let line = of.to_owned() + &part.repeat(1 << 17);
                assert!(shown(&line).is_some_and(|shown| shown.starts_with(of)));
            }
        }
    }
}
