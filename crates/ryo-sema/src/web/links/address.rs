//! What an address in a program has to be (§13.5(1), (4)).
//!
//! Not chosen: to read the whole address here, by the grammar that `Url.parse`
//! follows. There would be two readers of addresses then, and a mistake that
//! they judge differently.

use super::text::Written;

/// The schemes whose address is one of a host.
const HOSTS: [&str; 2] = ["http://", "https://"];
/// The schemes behind which anything can stand.
const OTHERS: [&str; 2] = ["mailto:", "tel:"];

/// What is wrong with an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    /// It begins with none of the schemes.
    Scheme,
    /// Nothing stands behind this scheme that could be reached: no host, or
    /// nothing at all if it is one without.
    Nothing(&'static str),
    /// Its host has a hole in it, or right behind it.
    Host,
}

/// Whether one of the schemes begins with this text, or is it.
pub(super) fn begins_scheme(start: &str) -> bool {
    let mut all = HOSTS.iter().chain(&OTHERS);
    all.any(|scheme| scheme.starts_with(start))
}

/// Whether it begins with one of the schemes but for capitals in it.
pub(super) fn has_capitals(start: &str) -> bool {
    let mut all = HOSTS.iter().chain(&OTHERS);
    all.any(|scheme| {
        let own = start.get(..scheme.len());
        own.is_some_and(|own| own != *scheme && own.eq_ignore_ascii_case(scheme))
    })
}

/// What is wrong with it, if anything is.
pub(super) fn fault(written: &Written<'_>) -> Option<Fault> {
    let start = written.start();
    let find = |schemes: [&'static str; 2]| {
        let mut all = schemes.into_iter();
        all.find(|scheme| start.starts_with(scheme))
    };
    if let Some(scheme) = find(HOSTS) {
        let from = scheme.len();
        let rest = &written.text[from..];
        let to = from + rest.find(['/', '?', '#']).unwrap_or(rest.len());
        return if written.has_hole(from, to) {
            Some(Fault::Host)
        } else {
            (from == to).then_some(Fault::Nothing(scheme))
        };
    }
    let scheme = find(OTHERS).ok_or(Fault::Scheme);
    match scheme {
        Ok(scheme) => {
            let is_empty = written.text.len() == scheme.len() && written.holes.is_empty();
            is_empty.then_some(Fault::Nothing(scheme))
        }
        Err(fault) => Some(fault),
    }
}
