//! How the name of a host is compared.

/// `host` without its port: without the last `:` and what follows it, if that
/// is digits or nothing. A colon inside the brackets of an IPv6 address is no
/// port's.
pub(super) fn without_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        // After a `]` there is none, so a bracket here is one after the colon.
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}
