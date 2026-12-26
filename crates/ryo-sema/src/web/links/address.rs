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
    /// Nothing stands behind this scheme that could be reached.
    Nothing(&'static str),
    /// Its host has a hole in it, or right behind it.
    Host,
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
