//! The forms the values of `ryo.toml` must take.
//!
//! Each function checks one form and returns the typed value, or the reason
//! the text is not of that form. A reason never quotes the text: the same
//! functions check values read from the environment at startup, which may be
//! secrets, and a diagnostic's primary range already shows a value written
//! in the file.
//!
//! Where §25.2 names a type and says nothing more ("string", "the address to
//! serve on"), the form chosen is the narrow one, so that a later resolution
//! of the specification can only widen it (plan ch. 19, interim behaviour);
//! the module documentation of `config` lists each such choice.

use super::model::{Engine, IpRange, Mailbox, Origin, SecretText};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The reserved words of §2.5(1), which cannot be names.
const RESERVED: &[&str] = &[
    "let", "var", "fn", "return", "if", "else", "for", "in", "while", "break", "continue", "match",
    "is", "true", "false", "null", "throw", "catch", "require", "defer", "parallel", "it",
];

/// The names `server.headers` may set: the headers of the table of §13.4,
/// in lower case and sorted. Row 10 of §25.2 gives the table the role of
/// replacing the runtime's own headers and says nothing of adding others,
/// so every other name is refused (SFI-32, the narrower reading).
pub(super) const RUNTIME_HEADERS: &[&str] = &[
    "allow",
    "cache-control",
    "referrer-policy",
    "retry-after",
    "strict-transport-security",
    "www-authenticate",
    "x-content-type-options",
    "x-frame-options",
    "x-ryo-request-id",
];

/// The names §13.2 says the runtime owns, which no part of a program sets.
const RUNTIME_OWNED: &[&str] = &[
    "connection",
    "content-length",
    "set-cookie",
    "transfer-encoding",
];

/// Why a name was refused in `server.headers`: the reason, which never
/// quotes the name, and a hint on what to write instead.
#[derive(Debug)]
pub(super) struct HeaderNameRefusal {
    /// What is wrong with the name.
    pub(super) reason: &'static str,
    /// What the author can do instead.
    pub(super) hint: String,
}

/// A `LOWER` name (§2.4) that can be used as a name: not `_` alone
/// (§2.4(1)) and not a reserved word (§2.5(1)).
pub(super) fn lower_name(text: &str) -> Result<(), String> {
    if text == "_" {
        return Err("`_` alone is the wildcard, not a name (§2.4(1))".to_owned());
    }
    let mut bytes = text.bytes();
    let first_ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_lowercase() || b == b'_');
    let rest_ok = bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !(first_ok && rest_ok) {
        return Err(
            "a name is lower-case ASCII letters, digits and `_`, not beginning with a digit \
             (a `LOWER`, §2.4)"
                .to_owned(),
        );
    }
    if RESERVED.contains(&text) {
        return Err("a reserved word cannot be a name (§2.5(1))".to_owned());
    }
    Ok(())
}

/// A database engine (§17.9): `"postgres"`, the one engine of this release.
pub(super) fn engine(text: &str) -> Result<Engine, String> {
    match text {
        "postgres" => Ok(Engine::Postgres),
        _ => Err(
            "1.0 supports one engine, \"postgres\" (§17.9); others are left to a later \
             release (§17.9(3))"
                .to_owned(),
        ),
    }
}

/// An origin (§12.11) in the serialised form a browser sends: `http://` or
/// `https://`, a lower-case host (a domain name, an IPv4 address, or an IPv6
/// address in brackets, in its canonical text), and a port only when it is
/// not the scheme's default. No path, query, fragment or user name.
pub(super) fn origin(text: &str) -> Result<Origin, String> {
    let (https, rest) = if let Some(rest) = text.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("an origin begins with `http://` or `https://`".to_owned());
    };
    if rest.contains(['/', '?', '#', '@', '\\']) {
        return Err(
            "an origin is a scheme, a host and a port only: no path (not even a final `/`), \
             query, fragment or user name"
                .to_owned(),
        );
    }
    let (host, port) = if let Some(after) = rest.strip_prefix('[') {
        let Some(close) = after.find(']') else {
            return Err("an IPv6 host is written in brackets, `[::1]`".to_owned());
        };
        let inside = &after[..close];
        let addr: Ipv6Addr = inside
            .parse()
            .map_err(|_| "the host in brackets is not an IPv6 address".to_owned())?;
        if addr.to_string() != inside {
            return Err(
                "an IPv6 host is written in its canonical form (RFC 5952), as browsers send it"
                    .to_owned(),
            );
        }
        let tail = &after[close + 1..];
        let port = match tail.strip_prefix(':') {
            Some(p) => Some(p),
            None if tail.is_empty() => None,
            None => return Err("only a port may follow the host, as `:8443`".to_owned()),
        };
        (None, port)
    } else {
        match rest.split_once(':') {
            Some((host, port)) => (Some(host), Some(port)),
            None => (Some(rest), None),
        }
    };
    if let Some(host) = host {
        host_name(host)?;
    }
    if let Some(port) = port {
        let n = port_number(port)?;
        if n == if https { 443 } else { 80 } {
            return Err(
                "leave out the scheme's default port: browsers do not send it in `Origin`"
                    .to_owned(),
            );
        }
    }
    Ok(Origin::new(text, https))
}

/// A host of an origin: a lower-case domain name or an IPv4 address.
fn host_name(host: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err("an origin needs a host".to_owned());
    }
    if host.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err("the host is written in lower case, as browsers send it".to_owned());
    }
    if host.len() > 253 {
        return Err("a host name is at most 253 characters".to_owned());
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last_is_numeric = labels
        .last()
        .is_some_and(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()));
    if last_is_numeric {
        return match host.parse::<Ipv4Addr>() {
            Ok(addr) if addr.to_string() == host => Ok(()),
            _ => Err("the host is neither a domain name nor an IPv4 address".to_owned()),
        };
    }
    for label in labels {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-');
        if !ok {
            return Err(
                "a host name is dot-separated labels of lower-case ASCII letters, digits and \
                 `-` (an internationalised name is written in its `xn--` form)"
                    .to_owned(),
            );
        }
    }
    Ok(())
}

/// A port: 1 to 65535, in decimal, without leading zeros.
fn port_number(text: &str) -> Result<u16, String> {
    let digits_ok = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && !(text.len() > 1 && text.starts_with('0'));
    match text.parse::<u16>() {
        Ok(n) if digits_ok && n != 0 => Ok(n),
        _ => Err("a port is a number from 1 to 65535, without leading zeros".to_owned()),
    }
}

/// An address to serve on: an IP address and a port, `0.0.0.0:8080` or
/// `[::]:8080`. A host name is not an address, and port 0 picks no fixed
/// port, so both are refused.
pub(super) fn listen(text: &str) -> Result<SocketAddr, String> {
    let Ok(addr) = text.parse::<SocketAddr>() else {
        return Err(
            "an address to serve on is an IP address and a port, as `0.0.0.0:8080` or \
             `[::]:8080`"
                .to_owned(),
        );
    };
    if addr.port() == 0 {
        return Err("port 0 is not a port to serve on".to_owned());
    }
    Ok(addr)
}

/// An address range: an IP address, optionally followed by `/` and the
/// number of fixed leading bits, with every other bit zero (`10.0.0.0/8`,
/// `fd00::/8`, `192.0.2.7`).
pub(super) fn ip_range(text: &str) -> Result<IpRange, String> {
    let (addr_text, prefix_text) = match text.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (text, None),
    };
    let addr: IpAddr = addr_text.parse().map_err(|_| {
        "an address range is an IP address, optionally followed by `/` and a prefix length, \
         as `10.0.0.0/8`"
            .to_owned()
    })?;
    let full: u8 = if addr.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix_text {
        None => full,
        Some(p) => {
            let digits_ok = !p.is_empty()
                && p.bytes().all(|b| b.is_ascii_digit())
                && !(p.len() > 1 && p.starts_with('0'));
            match p.parse::<u8>() {
                Ok(n) if digits_ok && n <= full => n,
                _ => {
                    return Err(format!(
                        "the prefix length is a number from 0 to {full}, without leading zeros"
                    ));
                }
            }
        }
    };
    let range = IpRange::new(addr, prefix);
    if first_address(addr, prefix) != addr {
        return Err("the bits after the prefix length must be zero".to_owned());
    }
    Ok(range)
}

fn first_address(addr: IpAddr, prefix: u8) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(u32::from(a) & mask))
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(u128::from(a) & mask))
        }
    }
}

/// A name of `server.headers`, returned in lower case: an RFC 9110 token
/// that, compared without case, is one of [`RUNTIME_HEADERS`].
pub(super) fn header_name(name: &str) -> Result<String, HeaderNameRefusal> {
    let allowed = || format!("the names it can set are {}", RUNTIME_HEADERS.join(", "));
    let is_tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    if name.is_empty() || !name.bytes().all(is_tchar) {
        return Err(HeaderNameRefusal {
            reason: "this is not a header name: a name is ASCII letters, digits and \
                     !#$%&'*+-.^_`|~ (RFC 9110)",
            hint: allowed(),
        });
    }
    let lower = name.to_ascii_lowercase();
    if RUNTIME_HEADERS.binary_search(&lower.as_str()).is_ok() {
        return Ok(lower);
    }
    let hint = if lower == "set-cookie" {
        "the runtime owns `set-cookie` (§13.2); a handler sets a cookie with `cookies.set` \
         (§13.3)"
            .to_owned()
    } else if RUNTIME_OWNED.contains(&lower.as_str()) {
        "the runtime owns this header (§13.2), so nothing in a program sets it".to_owned()
    } else {
        format!(
            "{}; a handler or middleware can add any other header with `r.with_header` (§13.2)",
            allowed()
        )
    };
    Err(HeaderNameRefusal {
        reason: "`server.headers` only replaces a header that the runtime adds (§13.4), \
                 and this is not one of them",
        hint,
    })
}

/// A response header's value: visible ASCII characters, with spaces and tabs
/// inside but not at either end, and not empty.
pub(super) fn header_value(value: &str) -> Result<String, String> {
    let chars_ok = value
        .bytes()
        .all(|b| b == b' ' || b == b'\t' || (0x21..=0x7e).contains(&b));
    let ends_ok = !value.starts_with([' ', '\t']) && !value.ends_with([' ', '\t']);
    if value.is_empty() || !chars_ok || !ends_ok {
        return Err(
            "a header value is visible ASCII characters, with spaces or tabs only between \
             them, and is not empty"
                .to_owned(),
        );
    }
    Ok(value.to_owned())
}

/// Whether `text` holds white space or a control character.
fn has_space_or_control(text: &str) -> bool {
    text.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A PostgreSQL connection URI, `postgres://…` or `postgresql://…`.
pub(super) fn database_url(text: &str) -> Result<SecretText, String> {
    let rest = text
        .strip_prefix("postgresql://")
        .or_else(|| text.strip_prefix("postgres://"));
    match rest {
        Some(_) if !has_space_or_control(text) => Ok(SecretText::new(text)),
        Some(_) => Err("a database URL holds no white space or control character".to_owned()),
        None => Err(
            "a database URL begins with `postgres://` or `postgresql://` (§17.9: the engine \
             is PostgreSQL)"
                .to_owned(),
        ),
    }
}

/// An SMTP address, `smtp://host…` or `smtps://host…`.
pub(super) fn mail_url(text: &str) -> Result<SecretText, String> {
    let rest = text
        .strip_prefix("smtps://")
        .or_else(|| text.strip_prefix("smtp://"));
    match rest {
        Some(rest) if !rest.is_empty() && !has_space_or_control(text) => Ok(SecretText::new(text)),
        Some(_) => Err(
            "an SMTP address names a host and holds no white space or control character".to_owned(),
        ),
        None => Err("an SMTP address begins with `smtp://` or `smtps://`".to_owned()),
    }
}

/// A mail sender: `local@domain`, or `Display Name <local@domain>`.
pub(super) fn mailbox(text: &str) -> Result<Mailbox, String> {
    let (display_name, address) = match (text.find('<'), text.strip_suffix('>')) {
        (Some(lt), Some(inner)) => {
            let name = text[..lt].trim_end();
            let name_ok = !name.starts_with(char::is_whitespace)
                && !name
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '<' | '>' | '"'));
            if !name_ok {
                return Err(
                    "a display name holds no control character, `<`, `>` or `\"`, and does not \
                     begin with a space"
                        .to_owned(),
                );
            }
            let name = (!name.is_empty()).then(|| name.to_owned());
            (name, &inner[lt + 1..])
        }
        (None, None) => (None, text),
        _ => {
            return Err("a sender is `address` or `Name <address>`".to_owned());
        }
    };
    let Some((local, domain)) = address.split_once('@') else {
        return Err("a mail address is `local@domain`".to_owned());
    };
    let local_ok = !local.is_empty()
        && local
            .bytes()
            .all(|b| (0x21..=0x7e).contains(&b) && !b"<>()[]\\,;:\"@".contains(&b));
    let domain_ok = !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        });
    if !local_ok || !domain_ok {
        return Err(
            "a mail address is `local@domain`: a local part of visible ASCII characters \
             other than ()<>[]\\,;:\"@, and a domain of dot-separated labels"
                .to_owned(),
        );
    }
    Ok(Mailbox {
        display_name,
        address: address.to_owned(),
    })
}

/// A directory of the package, relative to the directory of `ryo.toml`:
/// `/`-separated names, none empty, `.` or `..`, with no `\`, `:` or control
/// character, so that it cannot leave the package.
pub(super) fn package_dir(text: &str) -> Result<String, String> {
    let ok = !text.is_empty()
        && !text.contains(['\\', ':'])
        && !text.chars().any(char::is_control)
        && text
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if ok {
        Ok(text.to_owned())
    } else {
        Err(
            "a directory of the package is written relative to `ryo.toml`, as `/`-separated \
             names, none of them empty, `.` or `..` (no leading or trailing `/`, no `\\` or \
             `:`)"
                .to_owned(),
        )
    }
}

/// A directory for stored files: any path, not empty, with no control
/// character.
pub(super) fn storage_dir(text: &str) -> Result<String, String> {
    if text.is_empty() || text.chars().any(char::is_control) {
        Err("a directory is not empty and holds no control character".to_owned())
    } else {
        Ok(text.to_owned())
    }
}

/// A queue's name: not empty, with no white space or control character.
pub(super) fn queue_name(text: &str) -> Result<(), String> {
    if text.is_empty() || has_space_or_control(text) {
        Err(
            "this is not a queue name: a name is not empty and holds no white space or control \
             character"
                .to_owned(),
        )
    } else {
        Ok(())
    }
}

/// One application secret: not empty. Its strength (§25.4(1)) is checked at
/// startup by the code that derives keys from it (task T-TL-06).
pub(super) fn secret(text: &str) -> Result<SecretText, String> {
    if text.is_empty() {
        Err("a secret is not empty".to_owned())
    } else {
        Ok(SecretText::new(text))
    }
}

/// A field of a dependency (`git`, `tag`, `rev`, `path`): not empty, with no
/// control character. Their finer forms are checked by the code that fetches
/// and locks dependencies (task T-TL-16).
pub(super) fn dependency_field(text: &str) -> Result<String, String> {
    if text.is_empty() || text.chars().any(char::is_control) {
        Err("the value is not empty and holds no control character".to_owned())
    } else {
        Ok(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lower_names() {
        for ok in [
            "lantern", "my_app", "_private", "app2", "use", "table", "state",
        ] {
            assert_eq!(lower_name(ok), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "_",
            "Lantern",
            "my-app",
            "2app",
            "camelCase",
            "café",
            "let",
            "parallel",
            "it",
        ] {
            assert!(lower_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn origins() {
        for ok in [
            "https://lantern.example",
            "http://localhost:3000",
            "https://a.b-c.example:8443",
            "http://127.0.0.1:8080",
            "https://[::1]:8443",
            "https://xn--caf-dma.example",
        ] {
            let o = origin(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
            assert_eq!(o.as_str(), ok);
            assert_eq!(o.is_https(), ok.starts_with("https"));
        }
        for bad in [
            "lantern.example",
            "ftp://lantern.example",
            "https://lantern.example/",
            "https://lantern.example/app",
            "https://user@lantern.example",
            "https://Lantern.example",
            "https://lantern.example:443",
            "http://lantern.example:80",
            "https://lantern.example:0",
            "https://lantern.example:08443",
            "https://lantern.example:99999",
            "https://",
            "https://a..example",
            "https://-a.example",
            "https://café.example",
            "https://999.0.0.1",
            "https://[0:0:0:0:0:0:0:1]",
            "https://[::1",
            "https://[::1]x",
            "https://lantern.example?x",
        ] {
            assert!(origin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn listen_addresses() {
        assert_eq!(
            listen("0.0.0.0:8080").unwrap(),
            "0.0.0.0:8080".parse::<SocketAddr>().unwrap()
        );
        assert!(listen("[::]:8080").is_ok());
        for bad in [
            "localhost:8080",
            "0.0.0.0",
            ":8080",
            "0.0.0.0:0",
            "0.0.0.0:70000",
            "",
        ] {
            assert!(listen(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn address_ranges() {
        let r = ip_range("10.0.0.0/8").unwrap();
        assert!(r.contains("10.1.2.3".parse().unwrap()));
        assert!(!r.contains("11.0.0.1".parse().unwrap()));
        assert!(!r.contains("::1".parse().unwrap()));
        assert_eq!(r.to_string(), "10.0.0.0/8");
        let one = ip_range("192.0.2.7").unwrap();
        assert_eq!(one.prefix(), 32);
        assert!(one.contains("192.0.2.7".parse().unwrap()));
        assert!(!one.contains("192.0.2.8".parse().unwrap()));
        let v6 = ip_range("fd00::/8").unwrap();
        assert!(v6.contains("fd12::1".parse().unwrap()));
        assert!(
            ip_range("0.0.0.0/0")
                .unwrap()
                .contains("8.8.8.8".parse().unwrap())
        );
        for bad in [
            "10.0.0.1/8",
            "10.0.0.0/33",
            "10.0.0.0/08",
            "10.0.0.0/",
            "fd00::/129",
            "example.com",
            "10.0.0",
            "",
        ] {
            assert!(ip_range(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn headers() {
        assert!(RUNTIME_HEADERS.windows(2).all(|w| w[0] < w[1]), "sorted");
        for name in RUNTIME_HEADERS {
            assert_eq!(header_name(name).unwrap(), *name);
            assert_eq!(header_name(&name.to_ascii_uppercase()).unwrap(), *name);
        }
        assert_eq!(header_name("X-Frame-Options").unwrap(), "x-frame-options");
        for bad in [
            "",
            "x frame",
            "x:y",
            "Set-Cookie",
            "Content-Length",
            "content-security-policy",
            "connection",
            "Transfer-Encoding",
            "permissions-policy",
            "x-build",
            "vary",
        ] {
            let refusal = header_name(bad).unwrap_err();
            assert!(!refusal.hint.is_empty(), "{bad}");
        }
        assert!(
            header_name("set-cookie")
                .unwrap_err()
                .hint
                .contains("cookies.set")
        );
        assert!(
            header_name("content-security-policy")
                .unwrap_err()
                .hint
                .contains("r.with_header")
        );
        assert!(header_value("SAMEORIGIN").is_ok());
        assert!(header_value("default-src 'self'; img-src *").is_ok());
        for bad in ["", " x", "x ", "a\r\nb", "é"] {
            assert!(header_value(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn urls() {
        assert!(database_url("postgres://u:p@db:5432/app").is_ok());
        assert!(database_url("postgresql:///app?host=/tmp").is_ok());
        for bad in [
            "mysql://db/app",
            "host=db dbname=app",
            "postgres://db/a b",
            "",
        ] {
            assert!(database_url(bad).is_err(), "{bad}");
        }
        assert!(mail_url("smtp://mail.example:25").is_ok());
        assert!(mail_url("smtps://u:p@mail.example").is_ok());
        for bad in [
            "smtp://",
            "mail.example",
            "http://mail.example",
            "smtp://a b",
        ] {
            assert!(mail_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mailboxes() {
        let m = mailbox("Lantern <desk@lantern.example>").unwrap();
        assert_eq!(m.display_name.as_deref(), Some("Lantern"));
        assert_eq!(m.address, "desk@lantern.example");
        assert_eq!(m.to_string(), "Lantern <desk@lantern.example>");
        let bare = mailbox("desk@lantern.example").unwrap();
        assert_eq!(bare.display_name, None);
        assert_eq!(mailbox("<a@b.example>").unwrap().display_name, None);
        assert!(mailbox("Société Générale <a@b.example>").is_ok());
        for bad in [
            "",
            "lantern",
            "a@",
            "@b.example",
            "a@b@c",
            "Lantern <a@b.example",
            "Lantern a@b.example>",
            "\"Lantern\" <a@b.example>",
            "a b@c.example",
            "Tr\nacker <a@b.example>",
            "a@-b.example",
        ] {
            assert!(mailbox(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn directories() {
        for ok in ["assets", "web/assets", "public_files"] {
            assert!(package_dir(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/srv/assets",
            "assets/",
            "../assets",
            "a/./b",
            "a//b",
            "c:\\x",
            "a\\b",
        ] {
            assert!(package_dir(bad).is_err(), "{bad}");
        }
        assert!(storage_dir("/var/lib/app").is_ok());
        assert!(storage_dir("").is_err());
        assert!(storage_dir("a\0b").is_err());
    }

    #[test]
    fn queues_secrets_and_dependency_fields() {
        assert!(queue_name("mail").is_ok());
        assert!(queue_name("high-priority.v2").is_ok());
        for bad in ["", "two words", "tab\t"] {
            assert!(queue_name(bad).is_err(), "{bad:?}");
        }
        assert!(secret("x").is_ok());
        assert!(secret("").is_err());
        assert!(dependency_field("https://example.com/x.git").is_ok());
        assert!(dependency_field("").is_err());
    }

    #[test]
    fn reasons_never_quote_values_of_settings_read_from_the_environment() {
        let secretish = "s3cr3t-VALUE";
        let reasons = [
            origin(secretish).unwrap_err(),
            listen(secretish).unwrap_err(),
            ip_range(secretish).unwrap_err(),
            header_value("\u{1}s3cr3t-VALUE").unwrap_err(),
            database_url(secretish).unwrap_err(),
            mail_url(secretish).unwrap_err(),
            mailbox(secretish).unwrap_err(),
            storage_dir("").unwrap_err(),
        ];
        for reason in reasons {
            assert!(!reason.contains(secretish), "{reason}");
        }
    }
}
